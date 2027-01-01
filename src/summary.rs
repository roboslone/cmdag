//! TUI-only post-execution summary: the resolved graph (no outputs, no
//! failures) plus fail blocks in topsort order.
//!
//! The summary is built as ratatui text, rendered into a buffer, and serialized
//! to ANSI for printing after the TUI block is replaced (or after leaving the
//! alternate screen when `--alternate-screen` is used).

use std::io::{self, Write};

use indexmap::IndexMap;
use ratatui::buffer::{Buffer, Cell};
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::Widget;
use unicode_width::UnicodeWidthStr;

use crate::exec::{format_duration, CommandResult, TaskResult, TaskStatus};
use crate::tui::render::parse_ansi;

const SUMMARY_TIMER_WIDTH: usize = 16;

/// The summary shares one timer column for task and command lines when the
/// tree is shown. Command labels are truncated to 60 chars plus "...";
/// commands carry a four-column indent/marker prefix relative to task lines,
/// so the shared task width is the larger of the longest task name and the
/// longest command label plus 4.
fn marker(status: TaskStatus) -> &'static str {
    match status {
        TaskStatus::Succeeded => "✔",
        TaskStatus::Skipped => "\u{2013}",
        TaskStatus::Failed => "✗",
        TaskStatus::Running => "⣟",
        TaskStatus::Pending => "·",
    }
}

fn marker_color(status: TaskStatus) -> Color {
    match status {
        TaskStatus::Succeeded => Color::Green,
        TaskStatus::Skipped => Color::Yellow,
        TaskStatus::Failed => Color::Red,
        TaskStatus::Running => Color::Blue,
        TaskStatus::Pending => Color::DarkGray,
    }
}

fn command_label(raw: &str) -> String {
    const LIMIT: usize = 60;
    let mut chars = raw.chars();
    let head: String = chars.by_ref().take(LIMIT).collect();
    if chars.next().is_some() {
        format!("{head}...")
    } else {
        head
    }
}

fn gray(text: String) -> Span<'static> {
    Span::styled(text, Style::default().fg(Color::DarkGray))
}

fn task_counter(result: &TaskResult) -> Option<String> {
    let total = result.all_commands.len();
    if total == 0
        || !matches!(
            result.status,
            TaskStatus::Succeeded | TaskStatus::Failed | TaskStatus::Running
        )
    {
        return None;
    }
    let completed = match result.status {
        TaskStatus::Succeeded => total,
        TaskStatus::Failed | TaskStatus::Running => result
            .commands
            .iter()
            .filter(|command| command.code == 0)
            .count()
            .min(total),
        TaskStatus::Pending | TaskStatus::Skipped => 0,
    };
    Some(format!("{completed}/{total}"))
}

fn task_line(
    result: &TaskResult,
    name_pad_width: usize,
    counter_width: usize,
    failed_title: bool,
    timer_width: usize,
) -> Line<'static> {
    let (marker, color) = if failed_title {
        ("✗", Color::Red)
    } else {
        (marker(result.status), marker_color(result.status))
    };
    let mut spans = vec![
        Span::styled(marker.to_string(), Style::default().fg(color)),
        Span::raw(" "),
    ];
    let counter = task_counter(result);
    let padded_name = format!("{:<name_pad_width$}", result.name);
    spans.extend(parse_ansi(&padded_name));
    spans.push(Span::raw(" "));
    match counter {
        Some(counter) => {
            let pad = " ".repeat(counter_width.saturating_sub(counter.chars().count()));
            spans.push(Span::raw(pad));
            spans.push(gray(counter));
        }
        None => spans.push(Span::raw(" ".repeat(counter_width))),
    }
    let timer_text = format_duration(result.duration());
    // One column after the head/counter, then left-align the timer. Pad the
    // row to the full width so the line length stays stable while the timer's
    // right edge varies with its width.
    let timer_len = timer_text.chars().count();
    let tail = timer_width.saturating_sub(1 + timer_len);
    spans.push(Span::raw(" "));
    spans.push(gray(timer_text));
    spans.push(Span::raw(" ".repeat(tail)));
    Line::from(spans)
}

fn command_lines(
    result: &TaskResult,
    command_pad_width: usize,
    timer_width: usize,
) -> Vec<Line<'static>> {
    result
        .commands
        .iter()
        .map(|command| {
            let (marker, color) = if command.code == 0 {
                ("✔", Color::Green)
            } else {
                ("✗", Color::Red)
            };
            let mut spans = vec![
                Span::raw("    "),
                Span::styled(marker.to_string(), Style::default().fg(color)),
                Span::raw(" "),
            ];
            spans.extend(parse_ansi(&format!(
                "{:<command_pad_width$}",
                command_label(&command.raw)
            )));
            spans.push(Span::raw(" "));
            let timer_text = format_duration(command.duration);
            // One column after the command head, then left-align the timer.
            let timer_len = timer_text.chars().count();
            let tail = timer_width.saturating_sub(1 + timer_len);
            spans.push(Span::raw(" "));
            spans.push(gray(timer_text));
            spans.push(Span::raw(" ".repeat(tail)));
            Line::from(spans)
        })
        .collect()
}

fn fail_block_lines(command: &CommandResult, indent: usize) -> Vec<Line<'static>> {
    let pad = " ".repeat(indent);
    let mut command_line = vec![Span::raw(format!("{pad}Command: "))];
    command_line.extend(parse_ansi(&command.raw));
    let mut lines = vec![
        Line::from(command_line),
        Line::from(vec![Span::raw(format!("{pad}Code: {}", command.code))]),
        Line::from(vec![Span::raw(format!(
            "{pad}Log: {}",
            command.log.display()
        ))]),
    ];
    let label = if command.truncated {
        "Output (truncated):"
    } else {
        "Output:"
    };
    if !command.tail.is_empty() {
        lines.push(Line::from(vec![Span::raw(format!("{pad}{label}"))]));
        for tail in &command.tail {
            let plain = strip_ansi_escapes::strip_str(tail);
            let mut spans = vec![Span::raw(" ".repeat(indent + 4))];
            spans.push(Span::styled(plain, Style::default().fg(Color::White)));
            lines.push(Line::from(spans));
        }
    }
    lines
}

/// Layout shared by the summary and the live TUI's timer column: the header,
/// or the content plus the timer slot, whichever is wider. In tree mode
/// command labels count. `extra_commands` lets the live TUI include the
/// running command before it lands in `results`.
pub struct SummaryLayout {
    /// Total width: header or content plus the timer slot.
    pub width: usize,
    /// Padding for task names (after marker/space). Counters occupy their own
    /// right-aligned column immediately before the timer.
    pub name_pad_width: usize,
    /// Padding for command lines (after the indent/marker/space).
    pub command_pad_width: usize,
    /// Width of the `n/total` counter column on task lines (right-aligned
    /// before timers; blank for tasks without counters).
    pub counter_width: usize,
}

pub(crate) fn summary_layout(
    order: &[String],
    results: &IndexMap<String, TaskResult>,
    header: &str,
    show_tree: bool,
    extra_commands: &[String],
) -> SummaryLayout {
    let max_command_width = if show_tree {
        let mut max = results
            .values()
            .flat_map(|result| result.commands.iter())
            .map(|command| command_label(&command.raw).chars().count())
            .max()
            .unwrap_or(0);
        for raw in extra_commands {
            max = max.max(command_label(raw).chars().count());
        }
        max
    } else {
        0
    };
    let name_width = order
        .iter()
        .filter_map(|name| results.get(name))
        .map(|result| result.name.chars().count())
        .max()
        .unwrap_or(0);
    let counter_width = order
        .iter()
        .filter_map(|name| results.get(name).and_then(task_counter))
        .map(|counter| counter.chars().count())
        .max()
        .unwrap_or(0);
    let content_head_width = (counter_width + name_width + 3).max(max_command_width + 7);
    let width = header
        .chars()
        .count()
        .max(content_head_width + SUMMARY_TIMER_WIDTH);
    let head_width = width - SUMMARY_TIMER_WIDTH;
    SummaryLayout {
        width,
        name_pad_width: head_width - counter_width - 3,
        command_pad_width: head_width - 7,
        counter_width,
    }
}

fn build_summary(
    order: &[String],
    results: &IndexMap<String, TaskResult>,
    show_tree: bool,
    header: &str,
) -> Text<'static> {
    let layout = summary_layout(order, results, header, show_tree, &[]);
    let name_pad_width = layout.name_pad_width;
    let command_pad_width = layout.command_pad_width;
    let counter_width = layout.counter_width;
    let mut lines: Vec<Line<'static>> = Vec::new();
    if !header.is_empty() {
        lines.push(Line::from(Span::styled(
            header.to_string(),
            Style::default().fg(Color::DarkGray),
        )));
    }

    for name in order {
        let Some(result) = results.get(name) else {
            continue;
        };
        if result.status == TaskStatus::Failed {
            continue;
        }
        lines.push(task_line(
            result,
            name_pad_width,
            counter_width,
            false,
            SUMMARY_TIMER_WIDTH,
        ));
        if show_tree {
            lines.extend(command_lines(
                result,
                command_pad_width,
                SUMMARY_TIMER_WIDTH,
            ));
        }
    }

    let failed: Vec<&TaskResult> = order
        .iter()
        .filter_map(|name| results.get(name))
        .filter(|result| result.status == TaskStatus::Failed)
        .collect();

    if !failed.is_empty() {
        lines.push(Line::default());
        for result in failed {
            lines.push(task_line(
                result,
                name_pad_width,
                counter_width,
                true,
                SUMMARY_TIMER_WIDTH,
            ));
            if show_tree {
                lines.extend(command_lines(
                    result,
                    command_pad_width,
                    SUMMARY_TIMER_WIDTH,
                ));
                if let Some(failed_command) =
                    result.commands.iter().find(|command| command.code != 0)
                {
                    lines.extend(fail_block_lines(failed_command, 4));
                }
            } else if let Some(failed_command) =
                result.commands.iter().find(|command| command.code != 0)
            {
                lines.extend(fail_block_lines(failed_command, 4));
            }
        }
    }

    Text::from(lines)
}

/// Render `text` into a buffer sized to its widest line and serialize the
/// buffer to ANSI. Per-line widths keep shorter lines from gaining trailing
/// padding; wide characters occupy two buffer cells and are emitted once.
fn render_text_ansi(text: Text<'_>) -> String {
    let widths: Vec<usize> = text.lines.iter().map(|line| line.width()).collect();
    if widths.is_empty() {
        return String::new();
    }
    let width = widths.iter().copied().max().unwrap_or(0).max(1);
    let height = widths.len();
    let area = Rect::new(0, 0, width as u16, height as u16);
    let mut buffer = Buffer::empty(area);
    text.render(area, &mut buffer);

    let mut out = String::new();
    for (y, &line_width) in widths.iter().enumerate() {
        serialize_row(&buffer, y, line_width, &mut out);
        out.push('\n');
    }
    out
}

fn serialize_row(buffer: &Buffer, y: usize, width: usize, out: &mut String) {
    let mut x = 0;
    let mut current: Option<(Option<Color>, Modifier)> = Some((None, Modifier::empty()));
    while x < width {
        let Some(cell) = buffer.cell((x as u16, y as u16)) else {
            break;
        };
        let style = cell_style(cell);
        if current != Some(style) {
            write_sgr(out, style);
            current = Some(style);
        }
        let symbol = cell.symbol();
        if UnicodeWidthStr::width(symbol) == 2 {
            // Wide grapheme: the following cell is its continuation.
            out.push_str(symbol);
            x += 2;
            continue;
        }
        out.push_str(symbol);
        x += 1;
    }
    if let Some(style) = current {
        if style != (None, Modifier::empty()) {
            out.push_str("\x1b[0m");
        }
    }
}

fn cell_style(cell: &Cell) -> (Option<Color>, Modifier) {
    let fg = if matches!(cell.fg, Color::Reset) {
        None
    } else {
        Some(cell.fg)
    };
    (fg, cell.modifier)
}

fn write_sgr(out: &mut String, style: (Option<Color>, Modifier)) {
    let (fg, modifiers) = style;
    if fg.is_none() && modifiers.is_empty() {
        out.push_str("\x1b[0m");
        return;
    }
    let mut codes: Vec<&str> = Vec::new();
    if modifiers.contains(Modifier::BOLD) {
        codes.push("1");
    }
    if modifiers.contains(Modifier::DIM) {
        codes.push("2");
    }
    if modifiers.contains(Modifier::ITALIC) {
        codes.push("3");
    }
    if modifiers.contains(Modifier::UNDERLINED) {
        codes.push("4");
    }
    if let Some(fg) = fg {
        codes.push(fg_code(fg));
    }
    out.push_str("\x1b[");
    out.push_str(&codes.join(";"));
    out.push('m');
}

fn fg_code(color: Color) -> &'static str {
    match color {
        Color::Black => "30",
        Color::Red => "31",
        Color::Green => "32",
        Color::Yellow => "33",
        Color::Blue => "34",
        Color::Magenta => "35",
        Color::Cyan => "36",
        Color::White => "37",
        Color::DarkGray => "90",
        Color::LightRed => "91",
        Color::LightGreen => "92",
        Color::LightYellow => "93",
        Color::LightBlue => "94",
        Color::LightMagenta => "95",
        Color::LightCyan => "96",
        _ => "39",
    }
}

pub fn print_summary(
    order: &[String],
    results: &IndexMap<String, TaskResult>,
    show_tree: bool,
    header: &str,
    out: &mut impl Write,
) -> io::Result<()> {
    let text = build_summary(order, results, show_tree, header);
    let ansi = render_text_ansi(text);
    out.write_all(ansi.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::time::{Duration, Instant};

    fn command(code: i32, raw: &str, tail: &[&str]) -> CommandResult {
        CommandResult {
            index: 1,
            raw: raw.to_string(),
            code,
            duration: Duration::from_millis(10),
            log: PathBuf::from("/tmp/log"),
            tail: tail.iter().map(|line| line.to_string()).collect(),
            truncated: false,
        }
    }

    fn task(name: &str, status: TaskStatus, commands: Vec<CommandResult>) -> TaskResult {
        TaskResult {
            name: name.to_string(),
            status,
            start: Instant::now() - Duration::from_secs(1),
            end: Some(Instant::now()),
            conditions: Vec::new(),
            all_commands: commands.iter().map(|command| command.raw.clone()).collect(),
            commands,
        }
    }

    fn task_exact(
        name: &str,
        status: TaskStatus,
        commands: Vec<CommandResult>,
        duration: Duration,
    ) -> TaskResult {
        let start = Instant::now() - duration;
        let end = start + duration;
        TaskResult {
            name: name.to_string(),
            status,
            start,
            end: Some(end),
            conditions: Vec::new(),
            all_commands: commands.iter().map(|command| command.raw.clone()).collect(),
            commands,
        }
    }

    fn timer_column(line: &str) -> Option<usize> {
        let trimmed = line.trim_end();
        let timer = trimmed.rsplit(' ').next()?;
        let (number, unit) = timer.split_once('s')?;
        if !unit.is_empty() || number.is_empty() || !number.contains('.') {
            return None;
        }
        if !number.chars().all(|c| c.is_ascii_digit() || c == '.') {
            return None;
        }
        Some(trimmed.chars().count() - timer.chars().count())
    }

    #[test]
    fn fail_block_output_label_is_plain_and_output_is_white() {
        let mut results = IndexMap::new();
        results.insert(
            "bad".to_string(),
            task(
                "bad",
                TaskStatus::Failed,
                vec![command(1, "echo bad", &["bad-output"])],
            ),
        );
        let order = ["bad".to_string()];
        let mut out = Vec::new();
        print_summary(
            &order,
            &results,
            true,
            "[0/1] run-123 /tmp/spec.toml",
            &mut out,
        )
        .unwrap();
        let text = String::from_utf8(out).unwrap();

        assert!(text.contains("Output:"), "{text}");
        assert!(
            !text.contains("\x1b[90mOutput:"),
            "label should not be gray: {text}"
        );
        assert!(
            text.contains("\x1b[37mbad-output"),
            "output should be white: {text}"
        );
    }

    #[test]
    fn zinit_like_fail_block_output_is_white() {
        let tail = [
            "\x1b[32mok\x1b[0m step1",
            "\x1b[2Kstep2 \x1b[38;5;39mhappy\x1b[0m",
        ];
        let mut results = IndexMap::new();
        results.insert(
            "bad".to_string(),
            task(
                "bad",
                TaskStatus::Failed,
                vec![command(1, "printf zinit", &tail)],
            ),
        );
        let order = ["bad".to_string()];
        let mut out = Vec::new();
        print_summary(
            &order,
            &results,
            true,
            "[0/1] run-123 /tmp/spec.toml",
            &mut out,
        )
        .unwrap();
        let text = String::from_utf8(out).unwrap();
        assert!(
            !text.contains("\x1b[38;5;39m"),
            "zinit color should be stripped: {text}"
        );
        let line = text
            .lines()
            .find(|line| line.contains("happy"))
            .expect("happy output line");
        assert!(
            line.contains("\x1b[37m"),
            "output line should be white: {line:?}"
        );
        assert!(
            !line.contains("\x1b[90m"),
            "output line should not be gray: {line:?}"
        );
    }

    #[test]
    fn summary_starts_with_gray_header() {
        let header = "[1/1] run-123 /tmp/spec.toml";
        let mut results = IndexMap::new();
        results.insert("ok".to_string(), task("ok", TaskStatus::Succeeded, vec![]));
        let order = ["ok".to_string()];
        let mut out = Vec::new();
        print_summary(&order, &results, false, header, &mut out).unwrap();
        let text = String::from_utf8(out).unwrap();

        assert!(
            text.starts_with(&format!("\x1b[90m{header}\x1b[0m\n")),
            "{text:?}"
        );
        assert!(!text.contains("run run-123"), "{text:?}");
    }

    #[test]
    fn summary_renders_counters_for_succeeded_and_failed() {
        let header = "[3/5] run-123 /tmp/spec.toml";
        let mut results = IndexMap::new();
        results.insert(
            "ok".to_string(),
            task_exact(
                "ok",
                TaskStatus::Succeeded,
                vec![command(0, "echo one", &[]), command(0, "echo two", &[])],
                Duration::from_secs(1),
            ),
        );
        results.insert(
            "bad".to_string(),
            task_exact(
                "bad",
                TaskStatus::Failed,
                vec![command(0, "echo one", &[]), command(1, "echo two", &[])],
                Duration::from_secs(1),
            ),
        );
        results.insert(
            "skip".to_string(),
            task(
                "skip",
                TaskStatus::Skipped,
                vec![command(0, "echo skip", &[])],
            ),
        );
        results.insert(
            "worker".to_string(),
            task_exact(
                "worker",
                TaskStatus::Running,
                vec![command(0, "echo one", &[]), command(1, "echo two", &[])],
                Duration::from_secs(1),
            ),
        );
        results.insert(
            "pending".to_string(),
            task("pending", TaskStatus::Pending, vec![]),
        );
        let order = ["ok", "bad", "worker", "skip", "pending"]
            .iter()
            .map(|name| (*name).to_string())
            .collect::<Vec<_>>();
        let mut out = Vec::new();
        print_summary(&order, &results, false, header, &mut out).unwrap();
        let text = String::from_utf8(out).unwrap();
        let stripped: Vec<String> = text.lines().map(strip_ansi).collect();
        let line_for = |name: &str| {
            stripped
                .iter()
                .find(|line| line.contains(name))
                .expect("task line")
                .clone()
        };

        let ok = line_for("ok");
        let bad = line_for("bad");
        let skip = line_for("skip");
        let pending = line_for("pending");
        let worker = line_for("worker");
        assert!(ok.contains("2/2"), "ok: {ok:?}");
        assert!(bad.contains("1/2"), "bad: {bad:?}");
        assert!(worker.contains("1/2"), "worker: {worker:?}");
        assert!(!skip.contains('/'), "skip: {skip:?}");
        assert!(!pending.contains('/'), "pending: {pending:?}");
        assert!(text.contains("\x1b[90m2/2\x1b[0m"), "{text:?}");
        assert!(text.contains("\x1b[90m1/2\x1b[0m"), "{text:?}");
        // Counters sit in their own right column, after the name and before
        // the timer; skipped/pending tasks have no counter and keep their
        // name at the left edge (no counter-shaped indentation).
        assert!(
            ok.find("ok").unwrap() < ok.find("2/2").unwrap(),
            "counter should follow the name: {ok:?}"
        );
        assert!(
            ok.find("2/2").unwrap() < ok.find("1.0s").unwrap(),
            "counter should precede the timer: {ok:?}"
        );
        assert_eq!(
            ok.find("ok"),
            skip.find("skip"),
            "skipped name should align with counted names: {ok:?} vs {skip:?}"
        );
        assert_eq!(
            timer_column(&ok),
            timer_column(&skip),
            "timers should align across counted/skipped lines"
        );
    }

    #[test]
    fn summary_counters_share_width_without_brackets() {
        let mut many = task("many", TaskStatus::Running, vec![]);
        many.all_commands = (0..11).map(|i| format!("echo {i}")).collect();
        let mut few = task("few", TaskStatus::Running, vec![]);
        few.all_commands = vec!["echo one".to_string(), "echo two".to_string()];

        let mut results = IndexMap::new();
        results.insert("many".to_string(), many);
        results.insert("few".to_string(), few);
        let order = ["many", "few"]
            .iter()
            .map(|name| (*name).to_string())
            .collect::<Vec<_>>();
        let mut out = Vec::new();
        print_summary(&order, &results, false, "header", &mut out).unwrap();
        let text = String::from_utf8(out).unwrap();
        let plain = strip_ansi(&text);
        assert!(
            !plain.contains('['),
            "counters should not use brackets: {plain:?}"
        );

        let stripped: Vec<String> = plain.lines().map(|line| line.to_string()).collect();
        let many_line = stripped
            .iter()
            .find(|line| line.contains("many"))
            .expect("many line");
        let few_line = stripped
            .iter()
            .find(|line| line.contains("few"))
            .expect("few line");
        assert!(many_line.contains("0/11"), "many: {many_line:?}");
        assert!(few_line.contains("0/2"), "few: {few_line:?}");
        let many_end = many_line.find("0/11").unwrap() + "0/11".len();
        let few_end = few_line.find("0/2").unwrap() + "0/2".len();
        assert_eq!(
            many_end, few_end,
            "counters should share a right edge: {many_line:?} vs {few_line:?}"
        );
        assert_eq!(timer_column(many_line), timer_column(few_line));
    }

    #[test]
    fn summary_output_starts_with_header() {
        let mut results = IndexMap::new();
        results.insert(
            "a".to_string(),
            task("a", TaskStatus::Succeeded, vec![command(0, "echo", &[])]),
        );
        let order = ["a".to_string()];
        let mut out = Vec::new();
        print_summary(&order, &results, false, "[1/1] hdr", &mut out).unwrap();
        let text = String::from_utf8(out).unwrap();
        assert!(text.starts_with("\x1b[90m[1/1] hdr\x1b[0m"), "{text:?}");
        let stripped: Vec<String> = text.lines().map(strip_ansi).collect();
        assert_eq!(stripped.first().map(String::as_str), Some("[1/1] hdr"));
    }

    #[test]
    fn summary_timers_align_to_wide_header() {
        let header = format!("[1/2] {}", "u".repeat(80));
        let mut results = IndexMap::new();
        results.insert(
            "a".to_string(),
            task("a", TaskStatus::Succeeded, vec![command(0, "echo", &[])]),
        );
        let order = ["a".to_string()];
        let mut out = Vec::new();
        print_summary(&order, &results, false, &header, &mut out).unwrap();
        let text = String::from_utf8(out).unwrap();
        let stripped: Vec<String> = text.lines().map(strip_ansi).collect();

        let header_line = stripped.first().expect("header");
        let timer_lines: Vec<&String> = stripped
            .iter()
            .filter(|line| timer_column(line).is_some())
            .collect();
        assert!(!timer_lines.is_empty(), "{stripped:#?}");
        let width = header_line.chars().count();
        assert!(
            timer_lines.iter().all(|line| line.chars().count() == width),
            "{stripped:#?}"
        );
    }

    #[test]
    fn summary_timers_are_gray_and_start_in_one_column() {
        let long_command = "x".repeat(80);
        let mut results = IndexMap::new();
        results.insert(
            "a".to_string(),
            task_exact(
                "a",
                TaskStatus::Succeeded,
                vec![command(0, "echo one", &[]), command(0, &long_command, &[])],
                Duration::from_secs(1),
            ),
        );
        results.insert(
            "bad".to_string(),
            task_exact(
                "bad",
                TaskStatus::Failed,
                vec![command(1, "echo bad", &["bad-output"])],
                Duration::from_secs(1),
            ),
        );
        let order = ["a".to_string(), "bad".to_string()];
        let mut out = Vec::new();
        print_summary(
            &order,
            &results,
            true,
            "[0/1] run-123 /tmp/spec.toml",
            &mut out,
        )
        .unwrap();
        let text = String::from_utf8(out).unwrap();

        assert!(text.contains("\x1b[90m1.0s\x1b[0m"), "{text}");
        assert!(text.contains("\x1b[90m0.0s\x1b[0m"), "{text}");

        let stripped: Vec<String> = text.lines().map(strip_ansi).collect();
        let timer_lines: Vec<&String> = stripped
            .iter()
            .filter(|line| timer_column(line).is_some())
            .collect();
        assert!(timer_lines.len() >= 5, "{stripped:#?}");
        let starts: Vec<usize> = timer_lines
            .iter()
            .map(|line| timer_column(line).unwrap())
            .collect();
        assert!(
            starts.iter().all(|start| *start == starts[0]),
            "timers should start in one column: {stripped:#?}"
        );
        let width = timer_lines
            .iter()
            .map(|line| line.chars().count())
            .max()
            .unwrap_or(0);
        assert!(
            timer_lines.iter().all(|line| line.chars().count() == width),
            "timer lines should be padded to the summary width: {stripped:#?}"
        );

        let truncated = format!("{}...", "x".repeat(60));
        assert!(
            stripped.iter().any(|line| line.contains(&truncated)),
            "long command was not truncated to 60 chars plus '...': {stripped:#?}"
        );
        assert!(
            !stripped.iter().any(|line| line.contains(&long_command)),
            "long command should not be rendered in full: {stripped:#?}"
        );
    }

    fn strip_ansi(text: &str) -> String {
        let mut out = String::new();
        let mut chars = text.chars().peekable();
        while let Some(ch) = chars.next() {
            if ch == '\x1b' {
                if let Some(&next) = chars.peek() {
                    if next == '[' {
                        chars.next();
                        while let Some(&c) = chars.peek() {
                            chars.next();
                            if ('\u{40}'..='\u{7e}').contains(&c) {
                                break;
                            }
                        }
                    } else {
                        chars.next();
                    }
                }
            } else {
                out.push(ch);
            }
        }
        out
    }

    #[test]
    fn fail_block_omits_output_label_when_empty() {
        let mut results = IndexMap::new();
        results.insert(
            "bad".to_string(),
            task("bad", TaskStatus::Failed, vec![command(1, "exit 3", &[])]),
        );
        let order = ["bad".to_string()];
        let mut out = Vec::new();
        print_summary(
            &order,
            &results,
            true,
            "[0/1] run-123 /tmp/spec.toml",
            &mut out,
        )
        .unwrap();
        let text = String::from_utf8(out).unwrap();

        assert!(!text.contains("Output:"), "unexpected output label: {text}");
        assert!(text.contains("Code: 1"), "{text}");
        assert!(text.contains("exit 3"), "{text}");
    }
}

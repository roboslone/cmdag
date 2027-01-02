//! Shared graph rendering for the live TUI and the summary.
//!
//! One renderer builds task/command/output lines, counters, timers, padding,
//! markers, colors, and ordering. The live and the summary differ only through
//! [`GraphOptions`] (tree/output toggles, failed-output policy, command set)
//! and the fail-block text appended by the summary.

use std::time::Duration;

use indexmap::IndexMap;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::Widget;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::exec::{format_duration, CommandResult, LiveCommand, TaskResult, TaskStatus};
use crate::tui::render::parse_ansi;

pub(crate) const TIMER_WIDTH: usize = 16;
const TIMER_GAP: usize = 1;
const COMMAND_INDENT: usize = 4;
const COMMAND_LABEL_LIMIT: usize = 60;
const OUTPUT_INDENT: usize = 4;

/// Rows reserved for the live output tail inside the fixed block.
pub(crate) const OUTPUT_TAIL_LINES: usize = 4;
const FAIL_BLOCK_INDENT: usize = 4;

// 8-dot braille flux frames, clockwise (⣟ is one frame).
const SPINNER: [&str; 8] = ["⣾", "⣷", "⣯", "⣟", "⡿", "⢿", "⣽", "⣻"];

/// Whether failed-command output is part of the graph.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FailedOutputPolicy {
    /// Live: show failed output even when `show_output` is false.
    Always,
    /// Summary: no graph outputs; fail blocks carry the details.
    Never,
}

/// Which commands a tree view renders.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TreeCommands {
    /// Every declared command, including pending and the live command (live).
    All,
    /// Executed commands only (summary).
    Executed,
}

#[derive(Clone, Copy, Debug)]
pub struct GraphOptions {
    pub show_tree: bool,
    pub show_output: bool,
    pub include_failed: bool,
    pub spinner: Option<usize>,
    pub failed_output: FailedOutputPolicy,
    pub tree_commands: TreeCommands,
}

/// Shared layout fields. `width` is the final width; the pad widths are
/// derived from it so both callers truncate/pad consistently.
#[derive(Clone, Copy, Debug)]
pub struct GraphLayout {
    pub width: usize,
    pub name_pad_width: usize,
    pub command_pad_width: usize,
    pub counter_width: usize,
}

fn layout_metrics(
    order: &[String],
    results: &IndexMap<String, TaskResult>,
    show_tree: bool,
    extra_commands: &[String],
) -> (usize, usize, usize) {
    let max_command_width = if show_tree {
        let mut max = results
            .values()
            .flat_map(|result| result.commands.iter())
            .map(|command| plain_width(&command_label(&command.raw)))
            .max()
            .unwrap_or(0);
        for raw in extra_commands {
            max = max.max(plain_width(&command_label(raw)));
        }
        max
    } else {
        0
    };
    let name_width = order
        .iter()
        .filter_map(|name| results.get(name))
        .map(|result| plain_width(&result.name))
        .max()
        .unwrap_or(0);
    let counter_width = order
        .iter()
        .filter_map(|name| results.get(name))
        .filter_map(|result| task_counter(result, completed_command_count(result)))
        .map(|counter| UnicodeWidthStr::width(counter.as_str()))
        .max()
        .unwrap_or(0);
    (counter_width, name_width, max_command_width)
}

/// Natural width for the summary: header or content plus the timer slot.
pub fn graph_layout(
    order: &[String],
    results: &IndexMap<String, TaskResult>,
    header: &str,
    show_tree: bool,
    extra_commands: &[String],
) -> GraphLayout {
    let (counter_width, name_width, max_command_width) =
        layout_metrics(order, results, show_tree, extra_commands);
    let content_head_width = (counter_width + name_width + 3).max(max_command_width + 7);
    let width = plain_width(header).max(content_head_width + TIMER_WIDTH);
    GraphLayout {
        width,
        name_pad_width: width
            .saturating_sub(TIMER_WIDTH)
            .saturating_sub(counter_width + 3),
        command_pad_width: width.saturating_sub(TIMER_WIDTH).saturating_sub(7),
        counter_width,
    }
}

/// Layout for an already-chosen width (live width clamped to the terminal, and
/// the test wrappers that receive a precomputed width).
pub fn graph_layout_fixed(
    order: &[String],
    results: &IndexMap<String, TaskResult>,
    show_tree: bool,
    extra_commands: &[String],
    width: usize,
) -> GraphLayout {
    let (counter_width, _name_width, _max_command_width) =
        layout_metrics(order, results, show_tree, extra_commands);
    let head_width = width.saturating_sub(TIMER_WIDTH);
    GraphLayout {
        width,
        name_pad_width: head_width.saturating_sub(counter_width + 3),
        command_pad_width: head_width.saturating_sub(7),
        counter_width,
    }
}

/// Last column of the timer slot across the live graph, i.e. the width the
/// progress bar should use so it ends where the timers end. The timer starts
/// at `width - 15` for both task and command rows; the end depends on the
/// longest timer currently rendered. Outputs are excluded so a long output
/// line cannot widen the bar past the timer column.
pub fn timer_column_end(
    results: &IndexMap<String, TaskResult>,
    current: Option<&IndexMap<String, LiveCommand>>,
    layout: &GraphLayout,
    show_tree: bool,
) -> usize {
    let mut max_timer = 0usize;
    for result in results.values() {
        max_timer = max_timer.max(format_duration(result.duration()).chars().count());
        if show_tree {
            for command in &result.commands {
                max_timer = max_timer.max(format_duration(command.duration).chars().count());
            }
        }
    }
    if let Some(current) = current {
        for live in current.values() {
            max_timer = max_timer.max(format_duration(live.start.elapsed()).chars().count());
        }
    }
    let timer_start = layout.width.saturating_sub(15);
    timer_start
        .saturating_add(max_timer)
        .min(layout.width)
        .max(1)
}

pub(crate) fn plain_width(text: &str) -> usize {
    let plain = strip_ansi_escapes::strip_str(text);
    UnicodeWidthStr::width(plain.as_str())
}

fn command_label(raw: &str) -> String {
    let mut chars = raw.chars();
    let head: String = chars.by_ref().take(COMMAND_LABEL_LIMIT).collect();
    if chars.next().is_some() {
        format!("{head}...")
    } else {
        head
    }
}

fn completed_command_count(result: &TaskResult) -> usize {
    let total = result.all_commands.len();
    let completed = match result.status {
        TaskStatus::Pending | TaskStatus::Skipped => 0,
        TaskStatus::Succeeded => result.commands.len(),
        TaskStatus::Failed | TaskStatus::Running => result
            .commands
            .iter()
            .filter(|command| command.code == 0)
            .count(),
    };
    completed.min(total)
}

fn task_counter(result: &TaskResult, completed: usize) -> Option<String> {
    let total = result.all_commands.len();
    if total == 0
        || !matches!(
            result.status,
            TaskStatus::Succeeded | TaskStatus::Failed | TaskStatus::Running
        )
    {
        return None;
    }
    Some(format!("{}/{}", completed.min(total), total))
}

fn marker(status: TaskStatus, spinner: Option<usize>) -> &'static str {
    match status {
        TaskStatus::Succeeded => "✔",
        TaskStatus::Skipped => "–",
        TaskStatus::Failed => "✗",
        TaskStatus::Running => match spinner {
            Some(frame) => SPINNER[frame % SPINNER.len()],
            None => "⣟",
        },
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

fn spans_width(spans: &[Span<'_>]) -> usize {
    spans
        .iter()
        .map(|span| UnicodeWidthStr::width(span.content.as_ref()))
        .sum()
}

fn truncate_text(text: &str, width: usize) -> String {
    let mut out = String::new();
    let mut used = 0usize;
    for ch in text.chars() {
        let char_width = UnicodeWidthChar::width(ch).unwrap_or(0);
        if used + char_width > width {
            break;
        }
        out.push(ch);
        used += char_width;
    }
    out
}

fn truncate_spans<'a>(spans: &[Span<'a>], width: usize) -> Vec<Span<'a>> {
    let mut out = Vec::new();
    let mut remaining = width;
    for span in spans {
        if remaining == 0 {
            break;
        }
        let span_width = UnicodeWidthStr::width(span.content.as_ref());
        if span_width <= remaining {
            out.push(span.clone());
            remaining -= span_width;
        } else {
            let truncated = truncate_text(span.content.as_ref(), remaining);
            if !truncated.is_empty() {
                out.push(Span::styled(truncated, span.style));
            }
            remaining = 0;
        }
    }
    out
}

fn finish_line(spans: Vec<Span<'static>>, width: usize) -> Line<'static> {
    if width == 0 {
        return Line::default();
    }
    let mut spans = truncate_spans(&spans, width);
    let used = spans_width(&spans);
    if used < width {
        spans.push(Span::raw(" ".repeat(width - used)));
    }
    Line::from(spans)
}

fn padded_spans(text: &str, pad_width: usize) -> Vec<Span<'static>> {
    let mut spans = parse_ansi(text);
    let used: usize = spans
        .iter()
        .map(|span| UnicodeWidthStr::width(span.content.as_ref()))
        .sum();
    if used < pad_width {
        spans.push(Span::raw(" ".repeat(pad_width - used)));
    }
    spans
}

fn task_line(
    result: &TaskResult,
    spinner: Option<usize>,
    layout: &GraphLayout,
    completed: usize,
) -> Line<'static> {
    let glyph = marker(result.status, spinner);
    let color = marker_color(result.status);
    let counter = task_counter(result, completed);
    let timer = if result.status == TaskStatus::Pending {
        format_duration(Duration::ZERO)
    } else {
        format_duration(result.duration())
    };

    let mut spans: Vec<Span<'static>> = Vec::new();
    spans.push(Span::styled(glyph.to_string(), Style::default().fg(color)));
    spans.push(Span::raw(" "));
    spans.extend(padded_spans(&result.name, layout.name_pad_width));
    spans.push(Span::raw(" "));
    match counter {
        Some(counter) => {
            let counter_width = UnicodeWidthStr::width(counter.as_str());
            if layout.counter_width > counter_width {
                spans.push(Span::raw(" ".repeat(layout.counter_width - counter_width)));
            }
            spans.push(Span::styled(counter, Style::default().fg(Color::DarkGray)));
        }
        None => spans.push(Span::raw(" ".repeat(layout.counter_width))),
    }
    spans.push(Span::raw(" "));
    spans.push(Span::styled(timer, Style::default().fg(Color::DarkGray)));
    let used = spans_width(&spans);
    if used < layout.width {
        spans.push(Span::raw(" ".repeat(layout.width - used)));
    }
    finish_line(spans, layout.width)
}

fn command_row(
    glyph: Span<'static>,
    label: &str,
    timer: String,
    layout: &GraphLayout,
) -> Line<'static> {
    let mut spans: Vec<Span<'static>> =
        vec![Span::raw(" ".repeat(COMMAND_INDENT)), glyph, Span::raw(" ")];
    spans.extend(padded_spans(label, layout.command_pad_width));
    // Two columns after the label keep the timer aligned with task lines,
    // whose counter field is followed by one gap before the timer. The live
    // current command uses this same row; a single gap shifts it one column
    // left and shows up as a misaligned timer.
    spans.push(Span::raw(" "));
    spans.push(Span::raw(" "));
    spans.push(Span::styled(timer, Style::default().fg(Color::DarkGray)));
    let used = spans_width(&spans);
    if used < layout.width {
        spans.push(Span::raw(" ".repeat(layout.width - used)));
    }
    finish_line(spans, layout.width)
}

fn command_line(command: &CommandResult, layout: &GraphLayout) -> Line<'static> {
    let (glyph, color) = if command.code == 0 {
        ("✔", Color::Green)
    } else {
        ("✗", Color::Red)
    };
    command_row(
        Span::styled(glyph.to_string(), Style::default().fg(color)),
        &command_label(&command.raw),
        format_duration(command.duration),
        layout,
    )
}

fn pending_command_line(raw: &str, layout: &GraphLayout) -> Line<'static> {
    let label = command_label(raw);
    let mut spans: Vec<Span<'static>> = vec![
        Span::raw(" ".repeat(COMMAND_INDENT)),
        Span::styled("·", Style::default().fg(Color::DarkGray)),
        Span::raw(" "),
    ];
    spans.extend(padded_spans(&label, layout.command_pad_width));
    // Blank timer slot: one gap plus the remaining 15 columns.
    spans.push(Span::raw(" ".repeat(TIMER_WIDTH + TIMER_GAP)));
    finish_line(spans, layout.width)
}

fn live_command_line(
    live: &LiveCommand,
    spinner: Option<usize>,
    layout: &GraphLayout,
) -> Line<'static> {
    let glyph = match spinner {
        Some(frame) => SPINNER[frame % SPINNER.len()],
        None => "⣟",
    };
    command_row(
        Span::styled(glyph.to_string(), Style::default().fg(Color::Blue)),
        &command_label(&live.raw),
        format_duration(live.start.elapsed()),
        layout,
    )
}

fn output_lines(command: &CommandResult, indent: usize) -> Vec<Line<'static>> {
    command
        .tail
        .iter()
        .map(|line| {
            let plain = strip_ansi_escapes::strip_str(line);
            Line::from(vec![
                Span::raw(" ".repeat(indent)),
                Span::styled(plain, Style::default().fg(Color::DarkGray)),
            ])
        })
        .collect()
}

fn live_output_lines(tail: &[String], indent: usize) -> Vec<Line<'static>> {
    tail.iter()
        .map(|line| {
            let plain = strip_ansi_escapes::strip_str(line);
            Line::from(vec![
                Span::raw(" ".repeat(indent)),
                Span::styled(plain, Style::default().fg(Color::DarkGray)),
            ])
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
            lines.push(Line::from(vec![
                Span::raw(" ".repeat(indent + 4)),
                Span::styled(plain, Style::default().fg(Color::White)),
            ]));
        }
    }
    lines
}

/// Render the graph (tasks, optional tree commands/live current, optional
/// outputs) for the live TUI or the summary. `layout` carries the shared width
/// and padding; options carry the behavioral differences.
pub fn render_graph(
    order: &[String],
    results: &IndexMap<String, TaskResult>,
    current: Option<&IndexMap<String, LiveCommand>>,
    layout: &GraphLayout,
    options: GraphOptions,
) -> Text<'static> {
    let mut lines: Vec<Line<'static>> = Vec::new();
    for name in order {
        let Some(result) = results.get(name) else {
            continue;
        };
        if result.status == TaskStatus::Failed && !options.include_failed {
            continue;
        }
        let live = current
            .and_then(|map| map.get(name))
            .filter(|_| result.status == TaskStatus::Running);
        let completed = completed_command_count(result);
        lines.push(task_line(result, options.spinner, layout, completed));
        if options.show_tree && result.status == TaskStatus::Skipped {
            // Skipped tasks keep only their task line; the old live/summary
            // tree renderers did not emit pending command lines for them.
            continue;
        }

        if options.show_tree {
            let use_all = options.tree_commands == TreeCommands::All;
            let commands: Vec<&str> = if use_all {
                result.all_commands.iter().map(String::as_str).collect()
            } else {
                result
                    .commands
                    .iter()
                    .map(|command| command.raw.as_str())
                    .collect()
            };
            let executed = result.commands.len().min(result.all_commands.len());
            let live_index = live
                .as_ref()
                .filter(|_| executed < result.all_commands.len())
                .map(|_| executed);
            for (index, raw) in commands.iter().enumerate() {
                if index < executed {
                    let command = &result.commands[index];
                    lines.push(command_line(command, layout));
                    let is_last_executed = index + 1 == executed;
                    let show_command_output = match options.failed_output {
                        FailedOutputPolicy::Never => false,
                        FailedOutputPolicy::Always => {
                            command.code != 0
                                || (result.status == TaskStatus::Running
                                    && options.show_output
                                    && is_last_executed)
                        }
                    };
                    if show_command_output {
                        lines.extend(output_lines(command, OUTPUT_INDENT));
                    }
                } else if Some(index) == live_index {
                    let live = live.as_ref().expect("live command");
                    lines.push(live_command_line(live, options.spinner, layout));
                    if options.show_output {
                        let tail = live.tail_snapshot();
                        if !tail.is_empty() {
                            lines.extend(live_output_lines(&tail, OUTPUT_INDENT));
                        }
                    }
                } else {
                    lines.push(pending_command_line(raw, layout));
                }
            }
        } else if let Some(live) = live {
            lines.push(live_command_line(live, options.spinner, layout));
            if options.show_output {
                let tail = live.tail_snapshot();
                if !tail.is_empty() {
                    lines.extend(live_output_lines(&tail, OUTPUT_INDENT));
                }
            }
        } else if result.status == TaskStatus::Failed {
            if options.failed_output == FailedOutputPolicy::Always {
                if let Some(failed) = result.commands.iter().find(|command| command.code != 0) {
                    lines.extend(output_lines(failed, OUTPUT_INDENT));
                }
            }
        } else if result.status == TaskStatus::Running && options.show_output {
            // No live entry (final snapshot or a direct build): show the last
            // executed tail, matching the previous compact behavior.
            if let Some(last) = result.commands.last() {
                if !last.tail.is_empty() {
                    lines.extend(output_lines(last, OUTPUT_INDENT));
                }
            }
        }
    }
    Text::from(lines)
}

/// Render the fail blocks for every failed task, in order. The block keeps the
/// current full failed task line (the graph also contains it), tree command
/// lines when requested, and the Command/Code/Log/Output details.
pub fn render_fail_blocks(
    order: &[String],
    results: &IndexMap<String, TaskResult>,
    layout: &GraphLayout,
    show_tree: bool,
) -> Text<'static> {
    let mut lines: Vec<Line<'static>> = Vec::new();
    for name in order {
        let Some(result) = results.get(name) else {
            continue;
        };
        if result.status != TaskStatus::Failed {
            continue;
        }
        let completed = completed_command_count(result);
        lines.push(task_line(result, None, layout, completed));
        if show_tree {
            for command in &result.commands {
                lines.push(command_line(command, layout));
            }
        }
        if let Some(failed) = result.commands.iter().find(|command| command.code != 0) {
            lines.extend(fail_block_lines(failed, FAIL_BLOCK_INDENT));
        }
    }
    Text::from(lines)
}

/// Header, graph, then a blank line and the fail blocks when present.
pub fn render_frame(
    header: &str,
    graph: &Text<'static>,
    failures: &Text<'static>,
) -> Text<'static> {
    let mut lines: Vec<Line<'static>> = Vec::new();
    if !header.is_empty() {
        lines.push(Line::from(Span::styled(
            header.to_string(),
            Style::default().fg(Color::DarkGray),
        )));
    }
    lines.extend(graph.lines.iter().cloned());
    if !failures.lines.is_empty() {
        lines.push(Line::default());
        lines.extend(failures.lines.iter().cloned());
    }
    Text::from(lines)
}

/// Index of the live command line, used to keep it in view.
pub fn live_line_index(graph: &Text<'_>, current: &IndexMap<String, LiveCommand>) -> Option<usize> {
    let live = current.values().last()?;
    let label = command_label(&live.raw);
    graph.lines.iter().rposition(|line| {
        line.spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect::<String>()
            .contains(&label)
    })
}

/// Serialize a `Text` to ANSI, sizing the buffer to its widest line and
/// preserving per-cell styles. Wide graphemes are emitted once.
pub fn render_text_ansi(text: &Text<'_>) -> String {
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

/// Like [`render_text_ansi`] but without the trailing newline, one string per
/// line. Used by the compatibility wrappers around the shared renderer.
#[cfg(test)]
pub fn render_text_ansi_lines(text: &Text<'_>) -> Vec<String> {
    if text.lines.is_empty() {
        return Vec::new();
    }
    let ansi = render_text_ansi(text);
    ansi.strip_suffix('\n')
        .map(|line| line.split('\n').map(|part| part.to_string()).collect())
        .unwrap_or_else(|| vec![ansi])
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

fn cell_style(cell: &ratatui::buffer::Cell) -> (Option<Color>, Modifier) {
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
    let mut codes: Vec<String> = Vec::new();
    if modifiers.contains(Modifier::BOLD) {
        codes.push("1".to_string());
    }
    if modifiers.contains(Modifier::DIM) {
        codes.push("2".to_string());
    }
    if modifiers.contains(Modifier::ITALIC) {
        codes.push("3".to_string());
    }
    if modifiers.contains(Modifier::UNDERLINED) {
        codes.push("4".to_string());
    }
    if let Some(fg) = fg {
        codes.push(match fg {
            Color::Rgb(r, g, b) => format!("38;2;{r};{g};{b}"),
            Color::Indexed(index) => format!("38;5;{index}"),
            other => fg_code(other).to_string(),
        });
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

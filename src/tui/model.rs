//! Pure frame construction: turn engine snapshots and options into the lines
//! the TUI draws. No terminal or ratatui types live here.

use std::time::Duration;

use indexmap::IndexMap;

use crate::exec::{format_duration, LiveCommand, TaskResult, TaskStatus};

const GREEN: &str = "32";
const YELLOW: &str = "33";
const RED: &str = "31";
const BLUE: &str = "34";
const WHITE: &str = "37";
const DIM: &str = "90";

const SPINNER: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

/// Reserved width for the timer column. The timer is the only
/// element that changes width while running; keeping it in a fixed column
/// means its width changes cannot shift the task/command text or truncation.
/// The column ends at the summary width (`summary::summary_layout`), not at
/// the terminal edge, so live timers line up with the summary.
pub(crate) const TIMER_WIDTH: usize = 16;
/// Fixed gap between the head/counter column and the left-aligned timer.
const TIMER_GAP: usize = 1;
/// Maximum output lines rendered for one command (failed or live). The inline
/// block reserves this many rows when output is on and a task is running, so
/// the live tail is not pushed out of the fixed-height block.
pub(crate) const OUTPUT_TAIL_LINES: usize = 4;

fn marker(status: TaskStatus, spinner: Option<usize>) -> String {
    match status {
        TaskStatus::Succeeded => "✔".to_string(),
        TaskStatus::Skipped => "\u{2013}".to_string(),
        TaskStatus::Failed => "✗".to_string(),
        TaskStatus::Running => match spinner {
            Some(frame) => SPINNER[frame % SPINNER.len()].to_string(),
            None => "⣟".to_string(),
        },
        TaskStatus::Pending => "·".to_string(),
    }
}

fn marker_color(status: TaskStatus) -> &'static str {
    match status {
        TaskStatus::Succeeded => GREEN,
        TaskStatus::Skipped => YELLOW,
        TaskStatus::Failed => RED,
        TaskStatus::Running => BLUE,
        TaskStatus::Pending => WHITE,
    }
}

fn paint(color: &str, text: &str) -> String {
    format!("\x1b[{color}m{text}\x1b[0m")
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

/// Number of successfully completed commands. The running command and a failed
/// command are not completed; pending/skipped tasks have no completed commands.
fn completed_command_count(result: &TaskResult) -> usize {
    let total = result.all_commands.len();
    let completed = match result.status {
        TaskStatus::Pending | TaskStatus::Skipped => 0,
        TaskStatus::Running | TaskStatus::Succeeded => result.commands.len(),
        TaskStatus::Failed => result
            .commands
            .iter()
            .filter(|command| command.code == 0)
            .count(),
    };
    completed.min(total)
}

/// Counters are reserved for finished/failed/running tasks so the counter
/// column stays put when a task transitions; pending tasks have no counter.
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

fn task_line(
    result: &TaskResult,
    spinner: Option<usize>,
    width: usize,
    completed: usize,
    counter_width: usize,
    name_pad_width: usize,
) -> String {
    let timer = match result.status {
        TaskStatus::Pending => format_duration(Duration::ZERO),
        _ => format_duration(result.duration()),
    };
    let icon = paint(marker_color(result.status), &marker(result.status, spinner));
    // Same layout as the summary: name left, counter in its own right-aligned
    // column immediately before the timer (no brackets), blank column for
    // skipped/pending tasks.
    let counter = task_counter(result, completed);
    let counter_field = match &counter {
        Some(counter) => {
            let pad = " ".repeat(counter_width.saturating_sub(counter.chars().count()));
            format!("{pad}{}", paint(DIM, counter))
        }
        None => " ".repeat(counter_width),
    };
    let name = format!("{:<name_pad_width$}", result.name);
    let base = format!("{icon} {name} {counter_field}");
    with_timer(&base, &timer, width)
}

/// Build the header text: run id, finished/total counter, and the spec path
/// when it fits the terminal width. The terminal renders it in a grey span.
/// Finished tasks are succeeded or skipped; running, failed, and pending tasks
/// are not counted.
pub fn build_header(
    results: &IndexMap<String, TaskResult>,
    run_id: &str,
    spec_path: &str,
    width: usize,
) -> String {
    let finished = results
        .values()
        .filter(|result| matches!(result.status, TaskStatus::Succeeded | TaskStatus::Skipped))
        .count();
    let total = results.len();
    let mut header = format!("[{finished}/{total}] {run_id}");
    if visible_width(&header) > width {
        header = fit_line(&header, width);
    } else {
        let with_path = format!("{header} · {spec_path}");
        if visible_width(&with_path) <= width {
            header = with_path;
        }
    }
    header
}

fn command_line(command: &crate::exec::CommandResult, width: usize) -> String {
    let (marker, color) = if command.code == 0 {
        ("✔", GREEN)
    } else {
        ("✗", RED)
    };
    let label = command_label(&command.raw);
    let base = format!("    {} {}", paint(color, marker), label);
    with_timer(&base, &format_duration(command.duration), width)
}

fn pending_command_line(raw: &str, width: usize) -> String {
    let label = command_label(raw);
    let base = format!("    {} {}", paint(DIM, "·"), label);
    with_timer(&base, "", width)
}

fn output_lines(command: &crate::exec::CommandResult, indent: usize) -> Vec<String> {
    command
        .tail
        .iter()
        .map(|line| {
            let plain = strip_ansi_escapes::strip_str(line);
            format!("{}{}", " ".repeat(indent), paint(DIM, &plain))
        })
        .collect()
}

/// Build the full screen (without scrolling) for the current state.
#[cfg(test)]
pub fn build_lines(
    order: &[String],
    results: &IndexMap<String, TaskResult>,
    show_tree: bool,
    show_output: bool,
    width: usize,
) -> Vec<String> {
    render_lines(order, results, None, show_tree, show_output, None, width)
}

/// Number of list lines the active mode needs at rest, before output.
///
/// Used to size the fixed block: one header line plus this many. Output is
/// deliberately not counted because it scrolls/truncates inside the block.
/// Tree mode reserves every command line of non-skipped tasks (`all_commands`
/// is known at task creation); compact mode reserves one live command line per
/// running task. Skipped tasks contribute no command lines in tree mode and no
/// live line in compact mode, so this matches the current snapshot rather than
/// being a loose upper bound.
pub(crate) fn structural_max(
    order: &[String],
    results: &IndexMap<String, TaskResult>,
    show_tree: bool,
) -> usize {
    let mut lines = order.len();
    if show_tree {
        lines += results
            .values()
            .filter(|result| result.status != TaskStatus::Skipped)
            .map(|result| result.all_commands.len())
            .sum::<usize>();
    } else {
        lines += results
            .values()
            .filter(|result| result.status == TaskStatus::Running)
            .count();
    }
    lines
}

/// Build the screen including the command currently running for each task.
pub fn build_lines_with_current(
    order: &[String],
    results: &IndexMap<String, TaskResult>,
    current: &IndexMap<String, LiveCommand>,
    show_tree: bool,
    show_output: bool,
    spinner_frame: usize,
    timer_width: usize,
) -> Vec<String> {
    render_lines(
        order,
        results,
        Some(current),
        show_tree,
        show_output,
        Some(spinner_frame),
        timer_width,
    )
}

/// Visible width of a line, ignoring ANSI escape sequences.
///
/// Counts characters rather than terminal cells, so a wide or ambiguous
/// character (CJK, emoji) occupies two cells but counts once. Ratatui measures
/// display width, such a line can sit one cell off around the timer column.
/// ASCII specs are unaffected; this is the known wide-character difference,
/// not a regression from the previous renderer.
fn visible_width(text: &str) -> usize {
    let mut width = 0;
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
            width += 1;
        }
    }
    width
}

/// Append a timer one column after the head/counter, left-aligned, and pad
/// the row to `width` (the summary width). The timer start is fixed and the
/// head/content before it cannot shift when the timer width changes; the
/// timer's right edge varies with its width.
fn with_timer(base: &str, timer: &str, width: usize) -> String {
    if width <= TIMER_WIDTH {
        return fit_line(base, width);
    }
    let head_width = width - TIMER_WIDTH;
    let head = fit_line(base, head_width);
    let pad = " ".repeat(head_width - visible_width(&head));
    // One column after the head/counter, then left-align the timer. Pad the
    // row to `width` so the line length stays stable while the timer's right
    // edge varies with its width.
    let timer_len = visible_width(timer);
    let tail = TIMER_WIDTH.saturating_sub(TIMER_GAP + timer_len);
    let timer_col = format!("\x1b[90m{timer}\x1b[0m");
    format!(
        "{head}{pad}{}{timer_col}{}",
        " ".repeat(TIMER_GAP),
        " ".repeat(tail)
    )
}

fn render_lines(
    order: &[String],
    results: &IndexMap<String, TaskResult>,
    current: Option<&IndexMap<String, LiveCommand>>,
    show_tree: bool,
    show_output: bool,
    spinner: Option<usize>,
    timer_width: usize,
) -> Vec<String> {
    let counter_width = order
        .iter()
        .filter_map(|name| {
            results
                .get(name)
                .and_then(|result| task_counter(result, completed_command_count(result)))
        })
        .map(|counter| counter.chars().count())
        .max()
        .unwrap_or(0);
    let head_width = timer_width.saturating_sub(TIMER_WIDTH);
    let name_pad_width = head_width.saturating_sub(counter_width + 3);
    let mut lines = Vec::new();
    for name in order {
        let Some(result) = results.get(name) else {
            continue;
        };
        let live = current
            .and_then(|map| map.get(name))
            .filter(|_| result.status == TaskStatus::Running);
        let completed = completed_command_count(result);
        match result.status {
            TaskStatus::Skipped => {
                lines.push(task_line(
                    result,
                    spinner,
                    timer_width,
                    completed,
                    counter_width,
                    name_pad_width,
                ));
            }
            _ => {
                lines.push(task_line(
                    result,
                    spinner,
                    timer_width,
                    completed,
                    counter_width,
                    name_pad_width,
                ));
                if show_tree {
                    let total = result.all_commands.len();
                    let executed = result.commands.len().min(total);
                    let live_index = live.as_ref().filter(|_| executed < total).map(|_| executed);
                    for (index, raw) in result.all_commands.iter().enumerate() {
                        if index < executed {
                            let command = &result.commands[index];
                            lines.push(command_line(command, timer_width));
                            let is_last_executed = index + 1 == executed;
                            let show_output = command.code != 0
                                || (result.status == TaskStatus::Running
                                    && show_output
                                    && is_last_executed);
                            if show_output {
                                lines.extend(output_lines(command, OUTPUT_TAIL_LINES));
                            }
                        } else if Some(index) == live_index {
                            let live = live.as_ref().expect("live command");
                            lines.push(live_command_line(live, spinner, timer_width));
                            if show_output {
                                let tail = live.tail_snapshot();
                                if !tail.is_empty() {
                                    lines.extend(live_output_lines(&tail, OUTPUT_TAIL_LINES));
                                }
                            }
                        } else {
                            lines.push(pending_command_line(raw, timer_width));
                        }
                    }
                } else if let Some(live) = live {
                    lines.push(live_command_line(live, spinner, timer_width));
                    if show_output {
                        let tail = live.tail_snapshot();
                        if !tail.is_empty() {
                            lines.extend(live_output_lines(&tail, OUTPUT_TAIL_LINES));
                        }
                    }
                } else if let Some(failed) =
                    result.commands.iter().find(|command| command.code != 0)
                {
                    lines.extend(output_lines(failed, OUTPUT_TAIL_LINES));
                } else if result.status == TaskStatus::Running && show_output {
                    if let Some(last) = result.commands.last() {
                        if !last.tail.is_empty() {
                            lines.extend(output_lines(last, OUTPUT_TAIL_LINES));
                        }
                    }
                }
            }
        }
    }
    lines
}

fn live_command_line(live: &LiveCommand, spinner: Option<usize>, width: usize) -> String {
    let label = command_label(&live.raw);
    let glyph = match spinner {
        Some(frame) => SPINNER[frame % SPINNER.len()],
        None => "⣟",
    };
    let base = format!("    {} {}", paint(BLUE, glyph), label);
    with_timer(&base, &format_duration(live.start.elapsed()), width)
}

fn live_output_lines(tail: &[String], indent: usize) -> Vec<String> {
    tail.iter()
        .map(|line| {
            let plain = strip_ansi_escapes::strip_str(line);
            format!("{}{}", " ".repeat(indent), paint(DIM, &plain))
        })
        .collect()
}

/// Trim a pre-colored line to `width` visible cells, preserving ANSI escapes.
pub(crate) fn fit_line(line: &str, width: usize) -> String {
    if width == 0 {
        return String::new();
    }
    let mut out = String::new();
    let mut visible = 0usize;
    let mut truncated = false;
    let mut chars = line.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\x1b' {
            out.push(ch);
            if let Some(&next) = chars.peek() {
                if next == '[' {
                    out.push(next);
                    chars.next();
                    while let Some(&c) = chars.peek() {
                        out.push(c);
                        chars.next();
                        if ('\u{40}'..='\u{7e}').contains(&c) {
                            break;
                        }
                    }
                } else if let Some(c) = chars.next() {
                    out.push(c);
                }
            }
            continue;
        }
        if visible >= width {
            truncated = true;
            break;
        }
        out.push(ch);
        visible += 1;
    }
    if truncated {
        out.push_str("\x1b[0m");
    }
    out
}

/// Index of the live command line, used to keep it in view.
pub(crate) fn live_line_index(
    lines: &[String],
    current: &IndexMap<String, LiveCommand>,
) -> Option<usize> {
    let live = current.values().last()?;
    let label = command_label(&live.raw);
    lines.iter().rposition(|line| line.contains(&label))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exec::CommandResult;
    use std::path::PathBuf;
    use std::time::Instant;

    fn command(code: i32, raw: &str) -> CommandResult {
        CommandResult {
            index: 1,
            raw: raw.to_string(),
            code,
            duration: Duration::from_millis(10),
            log: PathBuf::from("/tmp/log"),
            tail: Vec::new(),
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

    fn strip_ansi(text: &str) -> String {
        strip_ansi_escapes::strip_str(text)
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
    fn live_task_counters_are_right_before_timers() {
        let mut results = IndexMap::new();
        results.insert(
            "ok".to_string(),
            task_exact(
                "ok",
                TaskStatus::Succeeded,
                vec![command(0, "echo one"), command(0, "echo two")],
                Duration::from_secs(1),
            ),
        );
        results.insert(
            "skip".to_string(),
            task("skip", TaskStatus::Skipped, vec![command(0, "echo skip")]),
        );
        let order = ["ok", "skip"]
            .iter()
            .map(|name| (*name).to_string())
            .collect::<Vec<_>>();
        let lines = build_lines(&order, &results, false, false, 80);
        let ok = lines
            .iter()
            .find(|line| line.contains("ok"))
            .expect("ok line");
        let skip = lines
            .iter()
            .find(|line| line.contains("skip"))
            .expect("skip line");
        let ok = strip_ansi(ok);
        let skip = strip_ansi(skip);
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
            "skipped name should align with counted names: {ok} vs {skip}"
        );
        assert_eq!(
            timer_column(&ok),
            timer_column(&skip),
            "timers should align across counted/skipped lines"
        );
        assert!(!skip.contains('/'), "skip: {skip}");
    }

    #[test]
    fn live_counters_share_width_without_brackets() {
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
        let lines = build_lines(&order, &results, false, false, 80);
        let many = lines
            .iter()
            .find(|line| line.contains("many"))
            .expect("many line");
        let few = lines
            .iter()
            .find(|line| line.contains("few"))
            .expect("few line");
        let many = strip_ansi(many);
        let few = strip_ansi(few);
        assert!(
            !many.contains('[') && !few.contains('['),
            "counters should not use brackets: {many} / {few}"
        );
        assert!(many.contains("0/11"), "many: {many}");
        assert!(few.contains("0/2"), "few: {few}");
        let many_end = many.find("0/11").unwrap() + "0/11".len();
        let few_end = few.find("0/2").unwrap() + "0/2".len();
        assert_eq!(
            many_end, few_end,
            "counters should share a right edge: {many} vs {few}"
        );
        assert_eq!(
            timer_column(&many),
            timer_column(&few),
            "timers should align"
        );
    }
}

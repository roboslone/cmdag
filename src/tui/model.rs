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

/// Reserved width for the right-aligned timer column. The timer is the only
/// element that changes width while running; keeping it in a fixed column means
/// its width changes cannot shift the task/command text or truncation.
pub(crate) const TIMER_WIDTH: usize = 16;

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
    Some(format!("[{}/{}]", completed.min(total), total))
}

fn task_line(
    result: &TaskResult,
    spinner: Option<usize>,
    width: usize,
    completed: usize,
) -> String {
    let timer = match result.status {
        TaskStatus::Pending => format_duration(Duration::ZERO),
        _ => format_duration(result.duration()),
    };
    let icon = paint(marker_color(result.status), &marker(result.status, spinner));
    let counter = task_counter(result, completed).map(|counter| paint(DIM, &counter));
    let base = match counter {
        Some(counter) => format!("{icon} {counter} {}", result.name),
        None => format!("{icon} {}", result.name),
    };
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

/// Build the screen including the command currently running for each task.
pub fn build_lines_with_current(
    order: &[String],
    results: &IndexMap<String, TaskResult>,
    current: &IndexMap<String, LiveCommand>,
    show_tree: bool,
    show_output: bool,
    spinner_frame: usize,
    width: usize,
) -> Vec<String> {
    render_lines(
        order,
        results,
        Some(current),
        show_tree,
        show_output,
        Some(spinner_frame),
        width,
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

/// Append a right-aligned timer in a fixed terminal-width column. The command
/// head is truncated/padded to the remaining width, so a timer changing from
/// "0.0s" to "10.0s" cannot move or re-truncate the text before it.
fn with_timer(base: &str, timer: &str, width: usize) -> String {
    if width <= TIMER_WIDTH {
        return fit_line(base, width);
    }
    let head_width = width - TIMER_WIDTH;
    let head = fit_line(base, head_width);
    let pad = " ".repeat(head_width - visible_width(&head));
    let timer_col = format!("\x1b[90m{timer:>TIMER_WIDTH$}\x1b[0m");
    format!("{head}{pad}{timer_col}")
}

fn render_lines(
    order: &[String],
    results: &IndexMap<String, TaskResult>,
    current: Option<&IndexMap<String, LiveCommand>>,
    show_tree: bool,
    show_output: bool,
    spinner: Option<usize>,
    width: usize,
) -> Vec<String> {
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
                lines.push(task_line(result, spinner, width, completed));
            }
            _ => {
                lines.push(task_line(result, spinner, width, completed));
                if show_tree {
                    let total = result.all_commands.len();
                    let executed = result.commands.len().min(total);
                    let live_index = live.as_ref().filter(|_| executed < total).map(|_| executed);
                    for (index, raw) in result.all_commands.iter().enumerate() {
                        if index < executed {
                            let command = &result.commands[index];
                            lines.push(command_line(command, width));
                            let is_last_executed = index + 1 == executed;
                            let show_output = command.code != 0
                                || (result.status == TaskStatus::Running
                                    && show_output
                                    && is_last_executed);
                            if show_output {
                                lines.extend(output_lines(command, 4));
                            }
                        } else if Some(index) == live_index {
                            let live = live.as_ref().expect("live command");
                            lines.push(live_command_line(live, spinner, width));
                            if show_output {
                                let tail = live.tail_snapshot();
                                if !tail.is_empty() {
                                    lines.extend(live_output_lines(&tail, 4));
                                }
                            }
                        } else {
                            lines.push(pending_command_line(raw, width));
                        }
                    }
                } else if let Some(live) = live {
                    lines.push(live_command_line(live, spinner, width));
                    if show_output {
                        let tail = live.tail_snapshot();
                        if !tail.is_empty() {
                            lines.extend(live_output_lines(&tail, 4));
                        }
                    }
                } else if let Some(failed) =
                    result.commands.iter().find(|command| command.code != 0)
                {
                    lines.extend(output_lines(failed, 4));
                } else if result.status == TaskStatus::Running && show_output {
                    if let Some(last) = result.commands.last() {
                        if !last.tail.is_empty() {
                            lines.extend(output_lines(last, 4));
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

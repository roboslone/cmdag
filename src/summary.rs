//! Post-execution summary: the resolved graph (no outputs, no failures) plus
//! fail blocks in topsort order.

use std::io::{self, Write};
use std::time::Duration;

use indexmap::IndexMap;

use crate::exec::{format_duration, CommandResult, TaskResult, TaskStatus};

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

fn marker_color(status: TaskStatus) -> &'static str {
    match status {
        TaskStatus::Succeeded => "32",
        TaskStatus::Skipped => "33",
        TaskStatus::Failed => "31",
        TaskStatus::Running => "34",
        TaskStatus::Pending => "90",
    }
}

fn paint(enabled: bool, color: &str, text: &str) -> String {
    if enabled {
        format!("\x1b[{color}m{text}\x1b[0m")
    } else {
        text.to_string()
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

pub fn print_summary(
    order: &[String],
    results: &IndexMap<String, TaskResult>,
    show_tree: bool,
    out: &mut impl Write,
) -> io::Result<()> {
    print_summary_impl(order, results, show_tree, false, out)
}

pub fn print_summary_colored(
    order: &[String],
    results: &IndexMap<String, TaskResult>,
    show_tree: bool,
    out: &mut impl Write,
) -> io::Result<()> {
    print_summary_impl(order, results, show_tree, true, out)
}

fn print_summary_impl(
    order: &[String],
    results: &IndexMap<String, TaskResult>,
    show_tree: bool,
    color: bool,
    out: &mut impl Write,
) -> io::Result<()> {
    let task_width = order
        .iter()
        .filter_map(|name| results.get(name))
        .map(|result| result.name.chars().count())
        .max()
        .unwrap_or(0);
    let max_command_width = if show_tree {
        results
            .values()
            .flat_map(|result| result.commands.iter())
            .map(|command| command_label(&command.raw).chars().count())
            .max()
            .unwrap_or(0)
    } else {
        0
    };
    let width = task_width.max(max_command_width + 4);
    let command_width = width - 4;
    let timer = |duration: Duration| -> String {
        let text = format_duration(duration);
        if color {
            paint(color, "90", &text)
        } else {
            text
        }
    };

    for name in order {
        let Some(result) = results.get(name) else {
            continue;
        };
        if result.status == TaskStatus::Failed {
            continue;
        }
        let marker = if color {
            paint(color, marker_color(result.status), marker(result.status))
        } else {
            marker(result.status).to_string()
        };
        writeln!(
            out,
            "{} {:<width$} {}",
            marker,
            result.name,
            timer(result.duration())
        )?;
        if show_tree {
            for command in &result.commands {
                let command_marker = if command.code == 0 { "✔" } else { "✗" };
                let command_marker = if color {
                    paint(
                        color,
                        if command.code == 0 { "32" } else { "31" },
                        command_marker,
                    )
                } else {
                    command_marker.to_string()
                };
                writeln!(
                    out,
                    "    {} {:<command_width$} {}",
                    command_marker,
                    command_label(&command.raw),
                    timer(command.duration)
                )?;
            }
        }
    }

    let failed: Vec<&TaskResult> = order
        .iter()
        .filter_map(|name| results.get(name))
        .filter(|result| result.status == TaskStatus::Failed)
        .collect();

    if failed.is_empty() {
        return Ok(());
    }

    writeln!(out)?;

    for result in failed {
        if show_tree {
            let title = if color {
                paint(color, "31", "✗")
            } else {
                "✗".to_string()
            };
            writeln!(
                out,
                "{} {:<width$} {}",
                title,
                result.name,
                timer(result.duration())
            )?;
            for command in &result.commands {
                let command_marker = if command.code == 0 { "✔" } else { "✗" };
                let command_marker = if color {
                    paint(
                        color,
                        if command.code == 0 { "32" } else { "31" },
                        command_marker,
                    )
                } else {
                    command_marker.to_string()
                };
                writeln!(
                    out,
                    "    {} {:<command_width$} {}",
                    command_marker,
                    command_label(&command.raw),
                    timer(command.duration)
                )?;
            }
            if let Some(failed_command) = result.commands.iter().find(|command| command.code != 0) {
                print_fail_block(out, failed_command, 4, color)?;
            }
        } else if let Some(failed_command) =
            result.commands.iter().find(|command| command.code != 0)
        {
            let title = if color {
                paint(color, "31", "✗")
            } else {
                "✗".to_string()
            };
            writeln!(
                out,
                "{} {:<width$} {}",
                title,
                result.name,
                timer(result.duration())
            )?;
            writeln!(out, "    Command: {}", failed_command.raw)?;
            writeln!(out, "    Code: {}", failed_command.code)?;
            writeln!(out, "    Log: {}", failed_command.log.display())?;
            print_output(out, failed_command, 4, color)?;
        }
    }

    Ok(())
}

fn print_fail_block(
    out: &mut impl Write,
    command: &CommandResult,
    indent: usize,
    color: bool,
) -> io::Result<()> {
    let pad = " ".repeat(indent);
    writeln!(out, "{pad}Command: {}", command.raw)?;
    writeln!(out, "{pad}Code: {}", command.code)?;
    writeln!(out, "{pad}Log: {}", command.log.display())?;
    print_output(out, command, indent, color)
}

fn print_output(
    out: &mut impl Write,
    command: &CommandResult,
    indent: usize,
    color: bool,
) -> io::Result<()> {
    if command.tail.is_empty() {
        return Ok(());
    }
    let label = if command.truncated {
        "Output (truncated):"
    } else {
        "Output:"
    };
    writeln!(out, "{}{}", " ".repeat(indent), label)?;
    for line in &command.tail {
        let line = if color {
            paint(color, "90", line)
        } else {
            line.clone()
        };
        writeln!(out, "{}{}", " ".repeat(indent + 4), line)?;
    }
    Ok(())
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
    fn fail_block_output_label_is_plain_and_output_is_gray() {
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
        print_summary_colored(&order, &results, true, &mut out).unwrap();
        let text = String::from_utf8(out).unwrap();

        assert!(text.contains("Output:"), "{text}");
        assert!(
            !text.contains("\x1b[90mOutput:"),
            "label should not be gray: {text}"
        );
        assert!(
            text.contains("\x1b[90mbad-output"),
            "output should be gray: {text}"
        );
    }

    #[test]
    fn summary_timers_are_gray_and_aligned_to_command_width() {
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
        print_summary_colored(&order, &results, true, &mut out).unwrap();
        let text = String::from_utf8(out).unwrap();

        assert!(text.contains("\x1b[90m1.0s\x1b[0m"), "{text}");
        assert!(text.contains("\x1b[90m0.0s\x1b[0m"), "{text}");

        let stripped: Vec<String> = text.lines().map(strip_ansi).collect();
        let columns: Vec<usize> = stripped
            .iter()
            .filter_map(|line| timer_column(line))
            .collect();
        assert!(columns.len() >= 5, "{stripped:#?}");
        assert!(
            columns.iter().all(|column| *column == columns[0]),
            "{stripped:#?}"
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
        print_summary_colored(&order, &results, true, &mut out).unwrap();
        let text = String::from_utf8(out).unwrap();

        assert!(!text.contains("Output:"), "unexpected output label: {text}");
        assert!(text.contains("Code: 1"), "{text}");
        assert!(text.contains("exit 3"), "{text}");
    }
}

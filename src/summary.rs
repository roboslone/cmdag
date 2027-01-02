//! TUI-only post-execution summary: the shared graph plus fail blocks.

use std::io::{self, Write};

use indexmap::IndexMap;

use crate::exec::{TaskResult, TaskStatus};
use crate::tui::graph::{self, FailedOutputPolicy, GraphOptions, TreeCommands};
use crate::tui::terminal::progress_line_with_status;
use ratatui::text::{Line, Text};

/// Render the final summary: header, graph (including failed tasks), blank
/// line, and fail blocks. The graph uses the shared renderer with the summary
/// policy (no graph outputs; executed tree command lines when the exit-time
/// toggle is on). Fail blocks keep their own details/output rendering.
pub fn print_summary(
    order: &[String],
    results: &IndexMap<String, TaskResult>,
    show_tree: bool,
    header: &str,
    show_progress: bool,
    out: &mut impl Write,
) -> io::Result<()> {
    let layout = graph::graph_layout(order, results, header, show_tree, &[], None);
    let graph = graph::render_graph(
        order,
        results,
        None,
        &layout,
        GraphOptions {
            show_tree,
            show_output: false,
            include_failed: true,
            spinner: None,
            failed_output: FailedOutputPolicy::Never,
            tree_commands: TreeCommands::Executed,
        },
    );
    let failures = graph::render_fail_blocks(order, results, &layout, show_tree);
    let frame = graph::render_frame(header, &graph, &failures);
    // Keep the filled progress bar under the header in the summary when the
    // live bar was enabled, so the graph/text stays at the same row instead of
    // jumping up when the bar is omitted. The summary bar is full and uses the
    // graph/header width (the wider of the two), so it spans the graph even
    // when the header is narrow; it turns red if any task failed.
    let mut lines: Vec<Line<'static>> = frame.lines.to_vec();
    if show_progress {
        let width = layout.width.max(1);
        let failed = results
            .values()
            .any(|result| result.status == TaskStatus::Failed);
        let (done, total) = crate::exec::command_progress(results);
        let bar = progress_line_with_status(done, total, width, failed);
        lines.insert(1, bar);
    }
    let text = Text::from(lines);
    let ansi = graph::render_text_ansi(&text);
    out.write_all(ansi.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exec::{CommandResult, TaskStatus};
    use crate::tui::graph::{self, FailedOutputPolicy, GraphOptions, TreeCommands};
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
            skip_reason: None,
            skip_dependency: None,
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
            skip_reason: None,
            skip_dependency: None,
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
            false,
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
            false,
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
        print_summary(&order, &results, false, header, false, &mut out).unwrap();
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
        print_summary(&order, &results, false, header, false, &mut out).unwrap();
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
        print_summary(&order, &results, false, "header", false, &mut out).unwrap();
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
    fn summary_includes_progress_bar_under_header() {
        let results = parity_results();
        let (done, total) = crate::exec::command_progress(&results);
        let order: Vec<String> = ["many", "few", "bad", "skip", "pending"]
            .iter()
            .map(|name| (*name).to_string())
            .collect();
        let header = format!("[{done}/{total}] run-123 /tmp/spec.toml");
        let mut out = Vec::new();
        print_summary(&order, &results, false, &header, true, &mut out).unwrap();
        let text = String::from_utf8(out).unwrap();
        let stripped: Vec<String> = text.lines().map(strip_ansi).collect();

        assert_eq!(stripped.first().map(String::as_str), Some(header.as_str()));
        let bar = stripped.get(1).expect("bar line");
        assert_eq!(bar.chars().count(), header.chars().count());
        assert!(
            bar.chars().all(|c| c == '―'),
            "bar should be filled characters: {bar:?}"
        );
        let bar_raw = text.lines().nth(1).expect("bar line");
        assert!(
            bar_raw.contains("\u{1b}[38;2;"),
            "partial bar should use the RGB gradient: {bar_raw:?}"
        );
        assert!(
            bar_raw.contains("\u{1b}[38;2;255;0;0"),
            "failed bar should be red: {bar_raw:?}"
        );
        assert!(
            bar_raw.contains("\u{1b}[90m"),
            "failed bar should have a dark-gray remainder: {bar_raw:?}"
        );
        assert!(
            stripped.get(2).is_some_and(|line| line.contains("many")),
            "graph should follow the bar: {stripped:#?}"
        );
    }

    #[test]
    fn summary_bar_spans_graph_when_header_is_narrower() {
        let mut results = IndexMap::new();
        results.insert(
            "a-very-long-task-name".to_string(),
            task(
                "a-very-long-task-name",
                TaskStatus::Succeeded,
                vec![command(0, "echo ok", &[])],
            ),
        );
        let order = vec!["a-very-long-task-name".to_string()];
        let header = "1/1 · run";
        let layout = graph::graph_layout(&order, &results, header, false, &[], None);
        assert!(
            layout.width > header.chars().count(),
            "test fixture should have a wider graph than header: {layout:?}"
        );

        let mut out = Vec::new();
        print_summary(&order, &results, false, header, true, &mut out).unwrap();
        let text = String::from_utf8(out).unwrap();
        let stripped: Vec<String> = text.lines().map(strip_ansi).collect();
        let bar = stripped.get(1).expect("bar line");
        assert!(
            bar.chars().all(|c| c == '―') && !bar.is_empty(),
            "summary bar should be filled: {bar:?}"
        );
        assert_eq!(
            bar.chars().count(),
            layout.width,
            "summary bar should span the wider graph/header width"
        );
        assert_eq!(
            bar.chars().count(),
            stripped
                .get(2)
                .map(|line| line.chars().count())
                .unwrap_or(0),
            "summary bar should match the graph width"
        );
    }

    #[test]
    fn summary_bar_is_red_when_any_task_failed() {
        let results = parity_results();
        let (done, total) = crate::exec::command_progress(&results);
        let order: Vec<String> = ["many", "few", "bad", "skip", "pending"]
            .iter()
            .map(|name| (*name).to_string())
            .collect();
        let header = format!("[{done}/{total}] run-123 /tmp/spec.toml");
        let mut out = Vec::new();
        print_summary(&order, &results, false, &header, true, &mut out).unwrap();
        let text = String::from_utf8(out).unwrap();
        assert!(
            text.contains("\u{1b}[38;2;255;0;0m"),
            "summary bar should be red when a task failed: {text:?}"
        );
        let stripped: Vec<String> = text.lines().map(strip_ansi).collect();
        let bar = stripped.get(1).expect("bar line");
        assert!(
            bar.chars().all(|c| c == '―') && !bar.is_empty(),
            "summary bar should still be present: {bar:?}"
        );
        let bar_raw = text.lines().nth(1).expect("bar line");
        assert!(
            bar_raw.contains("\u{1b}[38;2;255;0;0"),
            "failed bar should be red: {bar_raw:?}"
        );
        assert!(
            bar_raw.contains("\u{1b}[90m"),
            "failed bar should have a dark-gray remainder: {bar_raw:?}"
        );
    }

    #[test]
    fn summary_bar_is_gradient_without_failures() {
        let mut results = IndexMap::new();
        results.insert(
            "ok".to_string(),
            task(
                "ok",
                TaskStatus::Succeeded,
                vec![command(0, "echo ok", &[])],
            ),
        );
        let order = vec!["ok".to_string()];
        let header = "[1/1] run-123 /tmp/spec.toml";
        let mut out = Vec::new();
        print_summary(&order, &results, false, header, true, &mut out).unwrap();
        let text = String::from_utf8(out).unwrap();
        assert!(
            text.contains("\u{1b}[38;2;"),
            "summary bar should use the RGB gradient: {text:?}"
        );
        assert!(
            !text.contains("\u{1b}[38;2;255;0;0m"),
            "summary bar should not be red without failures: {text:?}"
        );
        let stripped: Vec<String> = text.lines().map(strip_ansi).collect();
        let bar = stripped.get(1).expect("bar line");
        assert!(
            bar.chars().all(|c| c == '―') && !bar.is_empty(),
            "summary bar should be filled: {bar:?}"
        );
    }

    #[test]
    fn summary_omits_progress_bar_when_disabled() {
        let results = parity_results();
        let order: Vec<String> = ["many", "few", "bad", "skip", "pending"]
            .iter()
            .map(|name| (*name).to_string())
            .collect();
        let header = "[2/5] run-123 /tmp/spec.toml";
        let mut out = Vec::new();
        print_summary(&order, &results, false, header, false, &mut out).unwrap();
        let stripped: Vec<String> = String::from_utf8(out)
            .unwrap()
            .lines()
            .map(strip_ansi)
            .collect();

        assert_eq!(stripped.first().map(String::as_str), Some(header));
        assert!(
            stripped.get(1).is_some_and(|line| line.contains("many")),
            "graph should follow the header without a bar: {stripped:#?}"
        );
        assert!(
            !stripped
                .iter()
                .any(|line| line.trim_end().chars().all(|c| c == '―') && !line.is_empty()),
            "summary should not contain a bar: {stripped:#?}"
        );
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
        print_summary(&order, &results, false, "[1/1] hdr", false, &mut out).unwrap();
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
        print_summary(&order, &results, false, &header, false, &mut out).unwrap();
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
    fn summary_counters_and_timers_rig_to_right_edge_with_two_space_gap() {
        let header = format!("[3/3] {}", "u".repeat(50));
        let mut results = IndexMap::new();
        results.insert(
            "brew".to_string(),
            task_exact(
                "brew",
                TaskStatus::Succeeded,
                vec![command(0, "echo one", &[]), command(0, "echo two", &[])],
                Duration::from_secs(8),
            ),
        );
        results.insert(
            "docker".to_string(),
            task_exact(
                "docker",
                TaskStatus::Succeeded,
                vec![command(0, "echo x", &[])],
                Duration::from_secs(0),
            ),
        );
        results.insert(
            "mas".to_string(),
            task_exact(
                "mas",
                TaskStatus::Succeeded,
                vec![command(0, "echo m", &[])],
                Duration::from_secs(10),
            ),
        );
        let order = ["brew", "docker", "mas"]
            .iter()
            .map(|name| (*name).to_string())
            .collect::<Vec<_>>();
        let mut out = Vec::new();
        print_summary(&order, &results, false, &header, false, &mut out).unwrap();
        let text = String::from_utf8(out).unwrap();
        let stripped: Vec<String> = text.lines().map(strip_ansi).collect();
        let width = header.chars().count();

        let brew = stripped
            .iter()
            .find(|line| line.contains("brew"))
            .expect("brew line");
        let docker = stripped
            .iter()
            .find(|line| line.contains("docker"))
            .expect("docker line");
        let brew_timer = timer_column(brew).expect("brew timer");
        let docker_timer = timer_column(docker).expect("docker timer");
        let mas = stripped
            .iter()
            .find(|line| line.contains("mas"))
            .expect("mas line");
        let mas_timer = timer_column(mas).expect("mas timer");
        assert_eq!(
            brew_timer, docker_timer,
            "timers should start in one column"
        );
        assert_eq!(brew_timer, mas_timer, "timers should start in one column");
        assert_eq!(
            brew_timer,
            width - 5,
            "timer column should be sized to the longest timer: {brew:?}"
        );

        let counter_byte = brew.find("2/2").expect("brew counter");
        let counter_char_start = brew[..counter_byte].chars().count();
        let counter_end = counter_char_start + "2/2".len();
        let gap: String = brew
            .chars()
            .skip(counter_end)
            .take(brew_timer - counter_end)
            .collect();
        assert_eq!(
            gap, "  ",
            "expected two spaces between counter and timer: {brew:?}"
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
            false,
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
            false,
            &mut out,
        )
        .unwrap();
        let text = String::from_utf8(out).unwrap();

        assert!(!text.contains("Output:"), "unexpected output label: {text}");
        assert!(text.contains("Code: 1"), "{text}");
        assert!(text.contains("exit 3"), "{text}");
    }
    fn parity_results() -> IndexMap<String, TaskResult> {
        let mut many = task(
            "many",
            TaskStatus::Running,
            vec![command(0, "echo one", &[]), command(0, "echo two", &[])],
        );
        many.all_commands = (0..11).map(|i| format!("echo {i}")).collect();
        let mut results = IndexMap::new();
        results.insert("many".to_string(), many);
        results.insert(
            "few".to_string(),
            task(
                "few",
                TaskStatus::Succeeded,
                vec![command(0, "echo one", &[]), command(0, "echo two", &[])],
            ),
        );
        results.insert(
            "bad".to_string(),
            task(
                "bad",
                TaskStatus::Failed,
                vec![
                    command(0, "echo one", &[]),
                    command(1, "echo bad", &["bad-output"]),
                ],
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
            "pending".to_string(),
            task("pending", TaskStatus::Pending, vec![]),
        );
        results
    }

    #[test]
    fn summary_compact_puts_failed_task_in_graph_and_fail_block() {
        let results = parity_results();
        let order = ["many", "few", "bad", "skip", "pending"]
            .iter()
            .map(|name| (*name).to_string())
            .collect::<Vec<_>>();
        let header = "[2/5] run-123 /tmp/spec.toml";
        let mut out = Vec::new();
        print_summary(&order, &results, false, header, true, &mut out).unwrap();
        let stripped: Vec<String> = String::from_utf8(out)
            .unwrap()
            .lines()
            .map(strip_ansi)
            .collect();
        let sep = stripped
            .iter()
            .position(|line| line.is_empty())
            .expect("blank line before fail blocks");
        let graph = &stripped[2..sep];
        let fail = &stripped[sep + 1..];

        assert!(
            graph
                .iter()
                .any(|line| line.contains("bad") && line.contains("1/2")),
            "failed task should be in the graph: {graph:#?}"
        );
        assert!(
            fail.iter()
                .any(|line| line.contains("bad") && line.contains("1/2")),
            "failed task should be repeated in the fail block: {fail:#?}"
        );
        assert!(
            fail.iter().any(|line| line.contains("Command: echo bad")),
            "fail block command missing: {fail:#?}"
        );
        assert!(
            fail.iter().any(|line| line.contains("Code: 1")),
            "fail block code missing"
        );
        assert!(
            fail.iter().any(|line| line.contains("Output:")),
            "fail block output label missing"
        );
        assert!(
            fail.iter().any(|line| line.contains("bad-output")),
            "fail block output missing"
        );
        assert!(
            !graph.iter().any(|line| line.contains("echo bad")),
            "compact graph should not include command lines: {graph:#?}"
        );
    }

    #[test]
    fn summary_tree_includes_failed_task_and_repeats_it_in_fail_block() {
        let mut results = IndexMap::new();
        results.insert(
            "bad".to_string(),
            task(
                "bad",
                TaskStatus::Failed,
                vec![
                    command(0, "echo one", &[]),
                    command(1, "echo bad", &["bad-output"]),
                ],
            ),
        );
        let order = vec!["bad".to_string()];
        let header = "[0/1] run-123 /tmp/spec.toml";
        let mut out = Vec::new();
        print_summary(&order, &results, true, header, true, &mut out).unwrap();
        let stripped: Vec<String> = String::from_utf8(out)
            .unwrap()
            .lines()
            .map(strip_ansi)
            .collect();
        let sep = stripped
            .iter()
            .position(|line| line.is_empty())
            .expect("blank line before fail blocks");
        let graph = &stripped[2..sep];
        let fail = &stripped[sep + 1..];

        assert!(
            graph
                .iter()
                .any(|line| line.contains("bad") && line.contains("1/2")),
            "failed task should be in the tree graph: {graph:#?}"
        );
        assert!(
            graph.iter().any(|line| line.contains("echo bad")),
            "tree graph should include the failed task command line: {graph:#?}"
        );
        assert!(
            fail.iter()
                .filter(|line| line.contains("bad") && line.contains("1/2"))
                .count()
                >= 1,
            "fail block should repeat the failed task line: {fail:#?}"
        );
        assert!(
            fail.iter().any(|line| line.contains("Command: echo bad")),
            "fail block command missing: {fail:#?}"
        );
        assert!(
            fail.iter().any(|line| line.contains("bad-output")),
            "fail block output missing: {fail:#?}"
        );
    }

    #[test]
    fn summary_graph_matches_shared_renderer_for_same_options() {
        let results = parity_results();
        let order = ["many", "few", "bad", "skip", "pending"]
            .iter()
            .map(|name| (*name).to_string())
            .collect::<Vec<_>>();
        let header = "[2/5] run-123 /tmp/spec.toml";
        let mut out = Vec::new();
        print_summary(&order, &results, false, header, true, &mut out).unwrap();
        let stripped: Vec<String> = String::from_utf8(out)
            .unwrap()
            .lines()
            .map(strip_ansi)
            .collect();
        let sep = stripped
            .iter()
            .position(|line| line.is_empty())
            .expect("blank line before fail blocks");
        let summary_graph = &stripped[2..sep];

        let layout = graph::graph_layout(&order, &results, header, false, &[], None);
        let rendered = graph::render_graph(
            &order,
            &results,
            None,
            &layout,
            GraphOptions {
                show_tree: false,
                show_output: false,
                include_failed: true,
                spinner: None,
                failed_output: FailedOutputPolicy::Never,
                tree_commands: TreeCommands::Executed,
            },
        );
        let direct: Vec<String> = graph::render_text_ansi(&rendered)
            .lines()
            .map(strip_ansi)
            .collect();
        assert_eq!(
            summary_graph,
            &direct[..],
            "summary graph diverged from shared renderer"
        );
    }

    #[test]
    fn live_policy_shows_failed_output_while_summary_graph_suppresses_it() {
        let mut results = IndexMap::new();
        results.insert(
            "bad".to_string(),
            task(
                "bad",
                TaskStatus::Failed,
                vec![
                    command(0, "echo one", &[]),
                    command(1, "echo bad", &["bad-output"]),
                ],
            ),
        );
        let order = vec!["bad".to_string()];
        let header = "[0/1] run-123 /tmp/spec.toml";
        let layout = graph::graph_layout(&order, &results, header, false, &[], None);

        let live = graph::render_graph(
            &order,
            &results,
            None,
            &layout,
            GraphOptions {
                show_tree: false,
                show_output: false,
                include_failed: true,
                spinner: None,
                failed_output: FailedOutputPolicy::Always,
                tree_commands: TreeCommands::All,
            },
        );
        let live_text = strip_ansi(&graph::render_text_ansi(&live));
        assert!(
            live_text.contains("bad-output"),
            "live graph should include failed output: {live_text}"
        );

        let summary = graph::render_graph(
            &order,
            &results,
            None,
            &layout,
            GraphOptions {
                show_tree: false,
                show_output: false,
                include_failed: true,
                spinner: None,
                failed_output: FailedOutputPolicy::Never,
                tree_commands: TreeCommands::Executed,
            },
        );
        let summary_text = strip_ansi(&graph::render_text_ansi(&summary));
        assert!(
            !summary_text.contains("bad-output"),
            "summary graph should suppress failed output: {summary_text}"
        );

        let failures = graph::render_fail_blocks(&order, &results, &layout, false);
        let fail_text = strip_ansi(&graph::render_text_ansi(&failures));
        assert!(
            fail_text.contains("bad-output"),
            "fail block should carry output: {fail_text}"
        );
        assert!(
            fail_text.contains("Command: echo bad"),
            "fail block should carry details: {fail_text}"
        );
    }
}

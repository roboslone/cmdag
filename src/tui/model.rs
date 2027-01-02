//! Live header and block geometry. The graph itself is rendered by
//! [`super::graph`] so the live TUI and the summary share one code path.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use indexmap::IndexMap;

use crate::exec::{command_progress, TaskResult, TaskStatus};
use crate::tui::graph;
#[cfg(test)]
use crate::tui::graph::{FailedOutputPolicy, GraphOptions, TreeCommands};

/// The command currently running for a task, with its live output tail.
#[derive(Debug, Clone)]
pub(crate) struct LiveCommand {
    pub raw: String,
    pub start: Instant,
    tail: Arc<Mutex<VecDeque<String>>>,
    tail_lines: usize,
}

impl LiveCommand {
    pub(crate) fn new(raw: &str, start: Instant, tail_lines: usize) -> Self {
        Self {
            raw: raw.to_string(),
            start,
            tail: Arc::new(Mutex::new(VecDeque::new())),
            tail_lines,
        }
    }

    pub(crate) fn append_output(&self, line: String) {
        let mut tail = self.tail.lock().unwrap_or_else(|e| e.into_inner());
        tail.push_back(line);
        while tail.len() > self.tail_lines {
            tail.pop_front();
        }
    }

    pub(crate) fn tail_snapshot(&self) -> Vec<String> {
        self.tail
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .cloned()
            .collect()
    }
}

#[cfg(test)]
impl LiveCommand {
    pub(crate) fn test_new(_task: &str, raw: &str) -> Self {
        Self::new(raw, Instant::now(), 5)
    }
}

/// Build the header text: run id, finished/total command counter, and the spec
/// path when it fits the terminal width. The terminal renders it in a grey span.
/// Done commands are commands that exited 0; pending/skipped tasks contribute
/// no done commands, and conditions are excluded. The total is all commands.
///
/// The counter is right-aligned to the total's digit width, so the `·`
/// separators stay in place as the numerator grows (e.g. ` 1/12` -> `12/12`).
pub fn build_header(
    results: &IndexMap<String, TaskResult>,
    run_id: &str,
    spec_path: &str,
    width: usize,
) -> String {
    let (finished, total) = command_progress(results);
    let counter_width = total.max(1).to_string().chars().count().max(1);
    let finished_text = finished.to_string();
    let padding = " ".repeat(counter_width.saturating_sub(finished_text.len()));
    let counter = format!("{padding}{finished_text}/{total}");
    let mut header = format!("{counter} · {run_id}");
    if graph::plain_width(&header) > width {
        header = fit_line(&header, width);
    } else {
        let with_path = format!("{header} · {spec_path}");
        if graph::plain_width(&with_path) <= width {
            header = with_path;
        }
    }
    header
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

/// Compatibility wrapper for tests: render the live-style graph (all commands
/// in tree mode, failed output always) to ANSI lines. The live loop itself uses
/// [`graph::render_graph`] directly.
#[cfg(test)]
pub fn build_lines(
    order: &[String],
    results: &IndexMap<String, TaskResult>,
    show_tree: bool,
    show_output: bool,
    width: usize,
) -> Vec<String> {
    let layout = graph::graph_layout_fixed(order, results, show_tree, &[], width, None);
    let graph = graph::render_graph(
        order,
        results,
        None,
        &layout,
        GraphOptions {
            show_tree,
            show_output,
            include_failed: true,
            spinner: None,
            failed_output: FailedOutputPolicy::Always,
            tree_commands: TreeCommands::All,
        },
    );
    graph::render_text_ansi_lines(&graph)
}

/// Compatibility wrapper for tests: the live graph with a current map.
#[cfg(test)]
pub fn build_lines_with_current(
    order: &[String],
    results: &IndexMap<String, TaskResult>,
    current: &IndexMap<String, LiveCommand>,
    show_tree: bool,
    show_output: bool,
    spinner_frame: usize,
    width: usize,
) -> Vec<String> {
    let layout = graph::graph_layout_fixed(order, results, show_tree, &[], width, None);
    let graph = graph::render_graph(
        order,
        results,
        Some(current),
        &layout,
        GraphOptions {
            show_tree,
            show_output,
            include_failed: true,
            spinner: Some(spinner_frame),
            failed_output: FailedOutputPolicy::Always,
            tree_commands: TreeCommands::All,
        },
    );
    graph::render_text_ansi_lines(&graph)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exec::CommandResult;
    use std::path::PathBuf;
    use std::time::Duration;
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
            "skipped name should align with counted names: {ok:?} vs {skip:?}"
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
            "counters should share a right edge: {many:?} vs {few:?}"
        );
        assert_eq!(
            timer_column(&many),
            timer_column(&few),
            "timers should align"
        );
    }
}

//! Unit and parity tests for the TUI model and renderer.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use indexmap::IndexMap;
use ratatui::layout::Rect;
use ratatui::style::Color;
use ratatui::text::{Line, Text};
use ratatui::widgets::Paragraph;
use ratatui::Terminal;

use super::graph::graph_layout_fixed;
use super::model::{
    build_header, build_lines, build_lines_with_current, fit_line, structural_max, LiveCommand,
};
use super::render::parse_ansi;
use super::terminal::resolve_inline_viewport;
use crate::exec::{command_progress, Engine, ExecutionOptions, TaskResult, TaskStatus};
use crate::select::select;
use crate::spec::{parse_spec, validate};

fn command(code: i32, raw: &str, tail: &[&str]) -> crate::exec::CommandResult {
    crate::exec::CommandResult {
        index: 1,
        raw: raw.to_string(),
        code,
        duration: Duration::from_millis(10),
        log: PathBuf::from("/tmp/log"),
        tail: tail.iter().map(|line| line.to_string()).collect(),
        truncated: false,
    }
}

fn command_timed(
    code: i32,
    raw: &str,
    tail: &[&str],
    duration: Duration,
) -> crate::exec::CommandResult {
    let mut command = command(code, raw, tail);
    command.duration = duration;
    command
}

fn task(name: &str, status: TaskStatus, commands: Vec<crate::exec::CommandResult>) -> TaskResult {
    TaskResult {
        name: name.to_string(),
        status,
        start: Instant::now() - Duration::from_secs(2),
        end: Some(Instant::now()),
        conditions: Vec::new(),
        all_commands: commands.iter().map(|command| command.raw.clone()).collect(),
        commands,
        skip_reason: None,
        skip_dependency: None,
    }
}

fn task_full(
    name: &str,
    status: TaskStatus,
    all_commands: &[&str],
    commands: Vec<crate::exec::CommandResult>,
) -> TaskResult {
    TaskResult {
        name: name.to_string(),
        status,
        start: Instant::now() - Duration::from_secs(2),
        end: Some(Instant::now()),
        conditions: Vec::new(),
        all_commands: all_commands.iter().map(|raw| (*raw).to_string()).collect(),
        commands,
        skip_reason: None,
        skip_dependency: None,
    }
}

fn assert_counter_after_name(line: &str, name: &str, counter: &str) {
    let name_pos = line.find(name).expect("name");
    let counter_pos = line.find(counter).expect("counter");
    let timer_start = line
        .trim_end()
        .rfind(' ')
        .map(|pos| pos + 1)
        .unwrap_or(line.len());
    assert!(
        name_pos < counter_pos && counter_pos < timer_start,
        "counter should sit between the name and the timer: {line}"
    );
}

fn timer_start(line: &str) -> usize {
    let trimmed = line.trim_end();
    let timer = trimmed.rsplit(' ').next().expect("timer");
    trimmed.chars().count() - timer.chars().count()
}

#[test]
fn live_current_command_timer_aligns_with_task_timer() {
    let mut results = IndexMap::new();
    results.insert(
        "run".to_string(),
        task_full(
            "run",
            TaskStatus::Running,
            &["echo one", "echo live"],
            vec![command(0, "echo one", &[])],
        ),
    );
    let mut current = IndexMap::new();
    current.insert("run".to_string(), LiveCommand::test_new("run", "echo live"));

    for show_tree in [false, true] {
        let lines = build_lines_with_current(
            &["run".to_string()],
            &results,
            &current,
            show_tree,
            false,
            0,
            80,
        );
        let stripped: Vec<String> = lines.iter().map(|line| strip_ansi(line)).collect();
        let task = stripped
            .iter()
            .find(|line| line.contains("run") && line.contains("1/2"))
            .expect("task line");
        let current_line = stripped
            .iter()
            .find(|line| line.contains("echo live"))
            .expect("live current line");
        assert_eq!(
            timer_start(task),
            timer_start(current_line),
            "live current timer should align with the task timer (tree={show_tree}): {task:?} vs {current_line:?}"
        );
    }
}

#[test]
fn zinit_like_output_splits_on_carriage_return_and_is_gray_in_tui() {
    let dir = std::env::temp_dir().join(format!(
        "cmdag-zinit-test-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let script = dir.join("zinit.sh");
    std::fs::write(
        &script,
        r"#!/bin/sh
printf '\033[32mok\033[0m step1\r\033[2Kstep2 \033[38;5;39mhappy\033[0m\n'
false
",
    )
    .unwrap();

    let spec_path = dir.join("tasks.toml");
    std::fs::write(
        &spec_path,
        format!("[tasks.zinit]\ncmd = [\"sh {}\"]\n", script.display()),
    )
    .unwrap();
    let spec = parse_spec(&spec_path, &std::fs::read_to_string(&spec_path).unwrap()).unwrap();
    validate(&spec).unwrap();
    let order = select(&spec, &["zinit".to_string()]).unwrap();
    let engine = Engine::new(
        &spec,
        &order,
        ExecutionOptions {
            log_dir: dir.join("logs"),
            run_id: "zinit-test".to_string(),
            tail_lines: 100,
            concurrency: 1,
            stdin_null: true,
            default_dir: None,
        },
    );
    let (tx, _rx) = std::sync::mpsc::channel::<crate::event::Event>();
    assert_eq!(engine.run(tx), 1, "command should fail after printing");

    let results = engine.snapshot();
    let result = results.get("zinit").expect("zinit task");
    let command = result.commands.first().expect("command");
    assert!(
        command.tail.iter().all(|line| !line.contains('\r')),
        "tail should split on CR: {:#?}",
        command.tail
    );
    assert!(
        command.tail.iter().any(|line| line.contains("happy")),
        "tail should contain happy: {:#?}",
        command.tail
    );

    let lines = build_lines(&["zinit".to_string()], &results, true, true, 120);
    let happy_line = lines
        .iter()
        .find(|line| line.contains("happy"))
        .expect("happy output line");
    let spans = parse_ansi(happy_line);
    let happy = spans
        .iter()
        .find(|span| span.content.contains("happy"))
        .expect("happy span");
    assert_eq!(
        happy.style.fg,
        Some(Color::DarkGray),
        "happy should be gray in TUI: {happy:?}"
    );
}

#[test]
fn tree_shows_commands_and_failed_output_but_not_successful_output() {
    let mut results = IndexMap::new();
    results.insert(
        "ok".to_string(),
        task(
            "ok",
            TaskStatus::Succeeded,
            vec![command(0, "echo ok", &["ok-output"])],
        ),
    );
    results.insert(
        "bad".to_string(),
        task(
            "bad",
            TaskStatus::Failed,
            vec![
                command(0, "echo good", &["good-output"]),
                command(1, "echo bad", &["bad-output"]),
            ],
        ),
    );

    let lines = build_lines(
        &["ok".to_string(), "bad".to_string()],
        &results,
        true,
        false,
        80,
    );
    let tree = |needle: &str| lines.iter().any(|line| line.contains(needle));

    assert!(tree("echo good"), "tree: {lines:#?}");
    assert!(tree("echo bad"), "tree: {lines:#?}");
    assert!(tree("bad-output"), "tree: {lines:#?}");
    assert!(
        !tree("ok-output"),
        "succeeded output should not render: {lines:#?}"
    );
    assert!(lines
        .iter()
        .any(|line| line.contains("echo good") && line.starts_with("    ")));
}

#[test]
fn plain_view_hides_commands_and_shows_failed_output() {
    let mut results = IndexMap::new();
    results.insert(
        "bad".to_string(),
        task(
            "bad",
            TaskStatus::Failed,
            vec![command(1, "echo bad", &["bad-output"])],
        ),
    );

    let lines = build_lines(&["bad".to_string()], &results, false, false, 80);
    assert!(!lines.iter().any(|line| line.contains("echo bad")));
    assert!(lines.iter().any(|line| line.contains("bad-output")));
    assert!(lines
        .iter()
        .any(|line| line.starts_with("    ") && line.contains("bad-output")));
}

#[test]
fn pending_and_skipped_commands_follow_status() {
    let mut results = IndexMap::new();
    results.insert(
        "pending".to_string(),
        task_full(
            "pending",
            TaskStatus::Pending,
            &["echo pending one", "echo pending two"],
            vec![],
        ),
    );
    results.insert(
        "skipped".to_string(),
        task_full(
            "skipped",
            TaskStatus::Skipped,
            &["echo skipped one", "echo skipped two"],
            vec![],
        ),
    );

    let lines = build_lines(
        &["pending".to_string(), "skipped".to_string()],
        &results,
        true,
        false,
        80,
    );
    let stripped: Vec<String> = lines.iter().map(|line| strip_ansi(line)).collect();

    let pending_task = stripped
        .iter()
        .find(|line| line.contains("pending"))
        .expect("pending task");
    assert!(
        !pending_task.contains('/'),
        "pending task should not have a counter: {pending_task:?}"
    );
    assert!(stripped
        .iter()
        .any(|line| line.contains("    · echo pending one")));
    assert!(stripped
        .iter()
        .any(|line| line.contains("    · echo pending two")));

    let skipped_task = stripped
        .iter()
        .find(|line| line.contains("skipped"))
        .expect("skipped task");
    assert!(
        !skipped_task.contains('/'),
        "skipped task should not have a counter: {skipped_task:?}"
    );
    assert!(!stripped
        .iter()
        .any(|line| line.contains("echo skipped one")));
    assert!(!stripped
        .iter()
        .any(|line| line.contains("echo skipped two")));
}

#[test]
fn tree_shows_pending_commands_and_completed_counter() {
    let mut results = IndexMap::new();
    results.insert(
        "run".to_string(),
        task_full(
            "run",
            TaskStatus::Running,
            &["echo one", "echo two", "echo three"],
            vec![command(0, "echo one", &[])],
        ),
    );
    let mut current = IndexMap::new();
    current.insert("run".to_string(), LiveCommand::test_new("run", "echo two"));

    let lines =
        build_lines_with_current(&["run".to_string()], &results, &current, true, false, 0, 80);
    let stripped: Vec<String> = lines.iter().map(|line| strip_ansi(line)).collect();

    let task = stripped
        .iter()
        .find(|line| line.contains("run"))
        .expect("task");
    assert_counter_after_name(task, "run", "1/3");

    let one = stripped
        .iter()
        .find(|line| line.contains("echo one"))
        .expect("one");
    assert!(one.starts_with("    ✔ echo one"), "one: {one:?}");

    let two = stripped
        .iter()
        .find(|line| line.contains("echo two"))
        .expect("two");
    assert!(two.starts_with("    ⣾ echo two"), "two: {two:?}");

    let three = stripped
        .iter()
        .find(|line| line.contains("echo three"))
        .expect("three");
    assert!(three.starts_with("    · echo three"), "three: {three:?}");
    assert!(
        !three.contains("0.0s"),
        "pending timer should be blank: {three:?}"
    );

    let raw_three = lines
        .iter()
        .find(|line| line.contains("echo three"))
        .expect("raw three");
    assert!(
        raw_three.contains("\u{1b}[90m·"),
        "pending marker should be dim: {raw_three:?}"
    );
}

#[test]
fn live_timer_column_uses_summary_width() {
    let mut results = IndexMap::new();
    results.insert("run".to_string(), task("run", TaskStatus::Running, vec![]));
    let mut current = IndexMap::new();
    current.insert("run".to_string(), LiveCommand::test_new("run", "echo hi"));
    let order = vec!["run".to_string()];

    // A 40-column summary width: the timer column is right-aligned to the
    // width and sized to the longest timer; counters sit two columns before it.
    let lines = build_lines_with_current(&order, &results, &current, false, false, 0, 40);
    let stripped: Vec<String> = lines.iter().map(|line| strip_ansi(line)).collect();
    let line = stripped
        .iter()
        .find(|line| line.contains("run"))
        .expect("task line");
    assert_eq!(
        line.chars().count(),
        40,
        "row should be padded to the summary width: {line:?}"
    );
    let trimmed = line.trim_end();
    let timer = trimmed.rsplit(' ').next().expect("timer");
    let timer_char_start = trimmed.chars().count() - timer.chars().count();
    let layout = graph_layout_fixed(&order, &results, false, &[], 40, None);
    assert_eq!(
        timer_char_start,
        40 - layout.timer_width,
        "timer start: {line:?}"
    );
    let timer_byte_start = line.rfind(timer).expect("timer");
    assert_eq!(
        &line[timer_byte_start - 2..timer_byte_start],
        "  ",
        "expected two-column gap before the timer: {line:?}"
    );
}

#[test]
fn tree_shows_remaining_commands_pending_after_failure() {
    let mut results = IndexMap::new();
    results.insert(
        "bad".to_string(),
        task_full(
            "bad",
            TaskStatus::Failed,
            &["echo one", "echo two", "echo three"],
            vec![
                command(0, "echo one", &[]),
                command(1, "echo two", &["bad-output"]),
            ],
        ),
    );

    let lines = build_lines(&["bad".to_string()], &results, true, false, 80);
    let stripped: Vec<String> = lines.iter().map(|line| strip_ansi(line)).collect();

    let task = stripped
        .iter()
        .find(|line| line.contains("bad"))
        .expect("task");
    assert_counter_after_name(task, "bad", "1/3");
    assert!(stripped
        .iter()
        .any(|line| line.starts_with("    ✔ echo one")));
    assert!(stripped
        .iter()
        .any(|line| line.starts_with("    ✗ echo two")));

    let three = stripped
        .iter()
        .find(|line| line.contains("echo three"))
        .expect("three");
    assert!(three.starts_with("    · echo three"), "three: {three:?}");
    assert!(
        !three.contains("0.0s"),
        "pending timer should be blank: {three:?}"
    );
}

#[test]
fn counters_reflect_completed_commands_and_zero_command_tasks() {
    let cases: Vec<(TaskStatus, &[&str], Vec<crate::exec::CommandResult>, &str)> = vec![
        (
            TaskStatus::Running,
            &["echo one", "echo two"],
            vec![command(0, "echo one", &[]), command(0, "echo two", &[])],
            "2/2",
        ),
        (
            TaskStatus::Failed,
            &["echo one", "echo two"],
            vec![command(0, "echo one", &[]), command(1, "echo two", &[])],
            "1/2",
        ),
        (
            TaskStatus::Failed,
            &["echo one", "echo two"],
            vec![command(1, "echo one", &[])],
            "0/2",
        ),
    ];

    for (status, all_commands, commands, expected) in cases {
        let mut results = IndexMap::new();
        results.insert(
            "t".to_string(),
            task_full("t", status, all_commands, commands),
        );
        let lines = build_lines(&["t".to_string()], &results, true, false, 80);
        let stripped: Vec<String> = lines.iter().map(|line| strip_ansi(line)).collect();
        let task = stripped
            .iter()
            .find(|line| line.contains("t"))
            .expect("task");
        assert!(task.contains(expected), "{status:?}: {task:?}");
    }

    let mut results = IndexMap::new();
    results.insert(
        "zero".to_string(),
        task("zero", TaskStatus::Running, vec![]),
    );
    let lines = build_lines(&["zero".to_string()], &results, true, false, 80);
    let stripped: Vec<String> = lines.iter().map(|line| strip_ansi(line)).collect();
    let task = stripped
        .iter()
        .find(|line| line.contains("zero"))
        .expect("task");
    assert!(
        !task.contains('/'),
        "zero-command task should not have a counter: {task:?}"
    );
    assert!(task.contains("zero"), "task: {task:?}");
}

#[test]
fn counters_keep_slots_for_succeeded_failed_and_running() {
    let mut results = IndexMap::new();
    results.insert(
        "ok".to_string(),
        task_full(
            "ok",
            TaskStatus::Succeeded,
            &["echo one", "echo two"],
            vec![command(0, "echo one", &[]), command(0, "echo two", &[])],
        ),
    );
    results.insert(
        "pending".to_string(),
        task_full(
            "pending",
            TaskStatus::Pending,
            &["echo one", "echo two"],
            vec![],
        ),
    );
    results.insert(
        "skipped".to_string(),
        task_full(
            "skipped",
            TaskStatus::Skipped,
            &["echo one", "echo two"],
            vec![],
        ),
    );
    results.insert(
        "run".to_string(),
        task_full(
            "run",
            TaskStatus::Running,
            &["echo one", "echo two"],
            vec![command(0, "echo one", &[]), command(0, "echo two", &[])],
        ),
    );
    results.insert(
        "bad".to_string(),
        task_full(
            "bad",
            TaskStatus::Failed,
            &["echo one", "echo two"],
            vec![command(0, "echo one", &[]), command(1, "echo two", &[])],
        ),
    );

    let order: Vec<String> = ["ok", "pending", "skipped", "run", "bad"]
        .iter()
        .map(|name| (*name).to_string())
        .collect();
    let lines = build_lines(&order, &results, true, false, 80);
    let stripped: Vec<String> = lines.iter().map(|line| strip_ansi(line)).collect();

    let pending = stripped
        .iter()
        .find(|line| line.contains("pending"))
        .expect("pending task");
    assert!(
        !pending.contains('/'),
        "pending task should not have a counter: {pending:?}"
    );

    let ok = stripped
        .iter()
        .find(|line| line.contains("ok"))
        .expect("ok task");
    assert_counter_after_name(ok, "ok", "2/2");

    let skipped = stripped
        .iter()
        .find(|line| line.contains("skipped"))
        .expect("skipped task");
    assert!(
        !skipped.contains('/'),
        "skipped task should not have a counter: {skipped:?}"
    );

    let run = stripped
        .iter()
        .find(|line| line.contains("run"))
        .expect("run task");
    assert_counter_after_name(run, "run", "2/2");

    let bad = stripped
        .iter()
        .find(|line| line.contains("bad"))
        .expect("bad task");
    assert_counter_after_name(bad, "bad", "1/2");
}

#[test]
fn counters_count_commands_not_conditions() {
    let mut result = task_full(
        "t",
        TaskStatus::Running,
        &["echo one", "echo two"],
        vec![command(0, "echo one", &[]), command(0, "echo two", &[])],
    );
    result.conditions.push(command(0, "check", &[]));

    let mut results = IndexMap::new();
    results.insert("t".to_string(), result);
    let lines = build_lines(&["t".to_string()], &results, true, false, 80);
    let stripped: Vec<String> = lines.iter().map(|line| strip_ansi(line)).collect();
    let task = stripped
        .iter()
        .find(|line| line.contains("t"))
        .expect("task");
    assert_counter_after_name(task, "t", "2/2");
    assert!(
        !task.contains("3/2"),
        "conditions should not be counted: {task:?}"
    );
}

#[test]
fn counters_appear_in_minimal_view_without_pending_commands() {
    let mut results = IndexMap::new();
    results.insert(
        "t".to_string(),
        task_full(
            "t",
            TaskStatus::Running,
            &["echo one", "echo two"],
            vec![command(0, "echo one", &[]), command(0, "echo two", &[])],
        ),
    );

    let lines = build_lines(&["t".to_string()], &results, false, false, 80);
    let stripped: Vec<String> = lines.iter().map(|line| strip_ansi(line)).collect();
    let task = stripped
        .iter()
        .find(|line| line.contains("t"))
        .expect("task");
    assert_counter_after_name(task, "t", "2/2");
    assert!(!lines.iter().any(|line| line.contains("echo one")));
    assert!(!lines.iter().any(|line| line.contains("echo two")));
}

#[test]
fn running_task_output_follows_show_output() {
    let mut results = IndexMap::new();
    results.insert(
        "run".to_string(),
        task(
            "run",
            TaskStatus::Running,
            vec![command(0, "echo running", &["running-output"])],
        ),
    );

    let hidden = build_lines(&["run".to_string()], &results, false, false, 80);
    assert!(!hidden.iter().any(|line| line.contains("running-output")));

    let shown = build_lines(&["run".to_string()], &results, false, true, 80);
    assert!(shown.iter().any(|line| line.contains("running-output")));
}

#[test]
fn running_marker_animates_across_frames() {
    let mut results = IndexMap::new();
    results.insert("run".to_string(), task("run", TaskStatus::Running, vec![]));
    let order = ["run".to_string()];
    let empty: IndexMap<String, LiveCommand> = IndexMap::new();

    let frames: Vec<String> = (0..12)
        .map(|frame| {
            build_lines_with_current(&order, &results, &empty, true, false, frame, 80).join("\n")
        })
        .collect();

    const FRAMES: [&str; 8] = ["⣾", "⣷", "⣯", "⣟", "⡿", "⢿", "⣽", "⣻"];
    for (index, frame) in FRAMES.iter().enumerate() {
        assert!(
            frames[index].contains(frame),
            "frame {index}: {}",
            frames[index]
        );
    }
    assert_eq!(frames[0], frames[8], "spinner should repeat after 8 frames");
    assert_ne!(frames[0], frames[1]);
}

#[test]
fn header_shows_run_id_counters_and_spec_path() {
    let mut results = IndexMap::new();
    results.insert(
        "ok".to_string(),
        task_full(
            "ok",
            TaskStatus::Succeeded,
            &["c1", "c2"],
            vec![command(0, "c1", &[]), command(0, "c2", &[])],
        ),
    );
    results.insert(
        "skip".to_string(),
        task_full("skip", TaskStatus::Skipped, &["c1"], vec![]),
    );
    results.insert(
        "run".to_string(),
        task_full(
            "run",
            TaskStatus::Running,
            &["c1", "c2", "c3"],
            vec![command(0, "c1", &[]), command(0, "c2", &[])],
        ),
    );
    results.insert(
        "bad".to_string(),
        task_full(
            "bad",
            TaskStatus::Failed,
            &["c1", "c2"],
            vec![command(0, "c1", &[]), command(1, "c2", &[])],
        ),
    );

    // Command-based: skipped contributes 1/1, running 2/3, failed 1/2.
    let header = build_header(&results, "run-123", "/tmp/spec.toml", 200);
    assert!(!header.contains('\x1b'), "{header:?}");
    assert!(header.contains("6/8 · run-123"), "{header:?}");
    assert!(!header.contains("run run-123"), "{header:?}");
    assert!(header.contains("/tmp/spec.toml"), "{header:?}");
}

#[test]
fn header_omits_spec_path_when_it_does_not_fit() {
    let mut results = IndexMap::new();
    results.insert(
        "ok".to_string(),
        task_full(
            "ok",
            TaskStatus::Succeeded,
            &["c1"],
            vec![command(0, "c1", &[])],
        ),
    );

    let header = build_header(&results, "run-123", "/tmp/a-much-longer-spec-path.toml", 40);
    assert!(!header.contains('\x1b'), "{header:?}");
    let plain = header;
    assert!(
        !plain.contains("/tmp/a-much-longer-spec-path.toml"),
        "{plain:?}"
    );
    assert!(plain.contains("1/1 · run-123"), "{plain:?}");
    assert!(!plain.contains("run run-123"), "{plain:?}");
    assert!(plain.chars().count() <= 40, "{plain:?}");
}

#[test]
fn header_counter_reserves_width_for_total() {
    fn results_with(finished: usize) -> IndexMap<String, TaskResult> {
        let mut results = IndexMap::new();
        for i in 0..12 {
            let name = format!("t{i}");
            let done = i < finished;
            let commands = if done {
                vec![command(0, "c0", &[])]
            } else {
                vec![]
            };
            results.insert(
                name.clone(),
                task_full(
                    &name,
                    if done {
                        TaskStatus::Succeeded
                    } else {
                        TaskStatus::Pending
                    },
                    &["c0"],
                    commands,
                ),
            );
        }
        results
    }

    let one = build_header(&results_with(1), "run-123", "/tmp/spec.toml", 200);
    let all = build_header(&results_with(12), "run-123", "/tmp/spec.toml", 200);
    assert_eq!(one, " 1/12 · run-123 · /tmp/spec.toml");
    assert_eq!(all, "12/12 · run-123 · /tmp/spec.toml");
    assert_eq!(one.chars().count(), all.chars().count());
    assert_eq!(one.find('·'), all.find('·'));
    assert!(!one.contains('[') && !one.contains(']'));
}

#[test]
fn command_progress_counts_commands_not_tasks() {
    let mut results = IndexMap::new();
    results.insert(
        "ok".to_string(),
        task_full(
            "ok",
            TaskStatus::Succeeded,
            &["c1", "c2"],
            vec![command(0, "c1", &[]), command(0, "c2", &[])],
        ),
    );
    results.insert(
        "running".to_string(),
        task_full(
            "running",
            TaskStatus::Running,
            &["c1", "c2", "c3"],
            vec![command(0, "c1", &[]), command(0, "c2", &[])],
        ),
    );
    results.insert(
        "pending".to_string(),
        task_full("pending", TaskStatus::Pending, &["c1"], vec![]),
    );
    results.insert(
        "failed".to_string(),
        task_full(
            "failed",
            TaskStatus::Failed,
            &["c1", "c2"],
            vec![command(0, "c1", &[]), command(1, "c2", &[])],
        ),
    );
    results.insert(
        "skipped".to_string(),
        task_full("skipped", TaskStatus::Skipped, &["c1", "c2"], vec![]),
    );
    results.insert(
        "zero".to_string(),
        task_full("zero", TaskStatus::Succeeded, &[], vec![]),
    );

    // Total: 2 + 3 + 1 + 2 + 2 + 0 = 10. Done: 2 + 2 + 0 + 1 + 2 + 0 = 7.
    // Skipped commands count as accounted for; pending commands do not.
    // Conditions are not part of all_commands.
    assert_eq!(command_progress(&results), (7, 10));
}

#[test]
fn command_progress_counts_skipped_commands_as_accounted() {
    let mut results = IndexMap::new();
    let done_commands: Vec<_> = (0..7)
        .map(|i| command(0, &format!("done-{i}"), &[]))
        .collect();
    results.insert(
        "done".to_string(),
        task_full(
            "done",
            TaskStatus::Succeeded,
            &[
                "done-0", "done-1", "done-2", "done-3", "done-4", "done-5", "done-6",
            ],
            done_commands,
        ),
    );
    let skipped_commands: Vec<String> = (0..5).map(|i| format!("skipped-{i}")).collect();
    let skipped_refs: Vec<&str> = skipped_commands.iter().map(String::as_str).collect();
    results.insert(
        "skipped".to_string(),
        task_full("skipped", TaskStatus::Skipped, &skipped_refs, vec![]),
    );

    // 7 executed + 5 skipped = 12/12; the run finished even though the
    // skipped task's commands never ran.
    assert_eq!(command_progress(&results), (12, 12));
}

#[test]
fn running_task_counter_is_gray() {
    let mut results = IndexMap::new();
    results.insert(
        "r".to_string(),
        task(
            "r",
            TaskStatus::Running,
            vec![command(0, "echo one", &[]), command(0, "echo two", &[])],
        ),
    );

    let lines = build_lines(&["r".to_string()], &results, true, false, 80);
    let line = lines
        .iter()
        .find(|line| line.contains("r"))
        .expect("running task");
    assert!(line.contains("\x1b[90m2/2\x1b[0m"), "{line:?}");
}

#[test]
fn pending_tasks_always_show_a_timer() {
    let mut results = IndexMap::new();
    results.insert("p".to_string(), task("p", TaskStatus::Pending, vec![]));

    let lines = build_lines(&["p".to_string()], &results, true, false, 80);
    let line = lines
        .iter()
        .find(|line| line.contains("p"))
        .expect("pending");
    assert!(line.contains("0.0s"), "{line:?}");
}

#[test]
fn tree_output_indent_is_four_spaces() {
    let mut results = IndexMap::new();
    results.insert(
        "bad".to_string(),
        task(
            "bad",
            TaskStatus::Failed,
            vec![command(1, "echo bad", &["bad-output"])],
        ),
    );

    let lines = build_lines(&["bad".to_string()], &results, true, false, 80);
    let output = lines
        .iter()
        .find(|line| line.contains("bad-output"))
        .expect("failed output");

    assert!(output.starts_with("    "), "{output:?}");
    assert!(!output.starts_with("        "), "{output:?}");
}

#[test]
fn tree_layout_uses_four_spaces_and_timers_after_a_one_column_gap() {
    let mut results = IndexMap::new();
    results.insert(
        "a".to_string(),
        task(
            "a",
            TaskStatus::Succeeded,
            vec![command(0, "echo one", &[]), command(0, "echo two", &[])],
        ),
    );
    results.insert(
        "c".to_string(),
        task(
            "c",
            TaskStatus::Failed,
            vec![command(1, "echo bad", &["bad-output"])],
        ),
    );

    let lines = build_lines(
        &["a".to_string(), "c".to_string()],
        &results,
        true,
        false,
        80,
    );
    let stripped: Vec<String> = lines.iter().map(|line| strip_ansi(line)).collect();

    let one = stripped
        .iter()
        .find(|line| line.contains("echo one"))
        .expect("echo one");
    assert!(one.starts_with("    ✔ echo one"), "echo one: {one:?}");
    assert_eq!(visible_width(one), 80);
    let timer_start = one.find("0.0s").expect("timer");
    assert_eq!(visible_width(one), 80);
    assert_eq!(
        &one[timer_start - 1..timer_start],
        " ",
        "expected one-column gap before the timer: {one:?}"
    );
    assert!(
        one[..timer_start - 1].trim_end().ends_with("echo one"),
        "head before the timer: {:?}",
        &one[..timer_start]
    );

    let bad = stripped
        .iter()
        .find(|line| line.contains("bad-output"))
        .expect("bad output");
    assert_eq!(bad, "    bad-output");

    let a = stripped
        .iter()
        .find(|line| line.starts_with("✔") && line.contains(" a "))
        .expect("task a");
    assert_counter_after_name(a, "a", "2/2");
    assert_eq!(visible_width(a), 80);
    let timer_start = a.find("2.0s").expect("task timer");
    assert_eq!(visible_width(a), 80);
    assert_eq!(
        &a[timer_start - 1..timer_start],
        " ",
        "expected one-column gap before the task timer: {a:?}"
    );
    assert!(
        a[..timer_start - 1].trim_end().ends_with("2/2"),
        "task head before the timer: {:?}",
        &a[..timer_start]
    );
}

#[test]
fn timers_rig_to_right_edge_with_two_space_gap() {
    let build = |duration: Duration| {
        let mut results = IndexMap::new();
        results.insert(
            "t".to_string(),
            task(
                "t",
                TaskStatus::Succeeded,
                vec![command_timed(0, "echo work", &[], duration)],
            ),
        );
        let lines = build_lines(&["t".to_string()], &results, true, false, 80);
        let line = lines
            .into_iter()
            .find(|line| line.contains("echo work"))
            .expect("command line");
        let layout = graph_layout_fixed(&["t".to_string()], &results, true, &[], 80, None);
        (strip_ansi(&line), layout)
    };

    let (short, short_layout) = build(Duration::from_millis(10));
    let (long, long_layout) = build(Duration::from_millis(12_300));

    assert_eq!(visible_width(&short), 80);
    assert_eq!(visible_width(&long), 80);
    let short_timer_start = short[..short.find("0.0s").expect("short timer")]
        .chars()
        .count();
    let long_timer_start = long[..long.find("12.3s").expect("long timer")]
        .chars()
        .count();
    assert_eq!(
        short_timer_start,
        80 - short_layout.timer_width,
        "short timer should right-align to the layout width"
    );
    assert_eq!(
        long_timer_start,
        80 - long_layout.timer_width,
        "long timer should right-align to the layout width"
    );
    let short_gap: String = short.chars().skip(short_timer_start - 2).take(2).collect();
    assert_eq!(short_gap, "  ", "expected two-column gap before the timer");
    let short_after: String = short.chars().skip(short_timer_start).collect();
    let long_after: String = long.chars().skip(long_timer_start).collect();
    assert!(short_after.starts_with("0.0s"), "{short_after:?}");
    assert!(long_after.starts_with("12.3s"), "{long_after:?}");
    assert!(short.starts_with("    ✔ echo work"));
    assert!(long.starts_with("    ✔ echo work"));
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
fn fit_line_truncates_visible_width_and_keeps_ansi() {
    let line = "\x1b[32mabcdef\x1b[0m";
    let fitted = fit_line(line, 4);

    assert_eq!(visible_width(&fitted), 4);
    assert!(fitted.starts_with("\x1b[32m"));
    assert!(fitted.contains("abcd"));
    assert!(!fitted.contains("ef"));
    assert!(fitted.ends_with("\x1b[0m"));
}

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

fn render_ratatui(lines: &[String], width: u16, height: u16) -> String {
    let backend = ratatui::backend::TestBackend::new(width, height);
    let mut terminal = ratatui::Terminal::new(backend).unwrap();
    let text: ratatui::text::Text = lines
        .iter()
        .map(|line| ratatui::text::Line::from(parse_ansi(line)))
        .collect();
    terminal
        .draw(|frame| {
            frame.render_widget(ratatui::widgets::Paragraph::new(text), frame.area());
        })
        .unwrap();
    let buffer = terminal.backend().buffer().clone();
    let mut out = String::new();
    for y in 0..height {
        for x in 0..width {
            out.push_str(buffer[(x, y)].symbol());
        }
        if y + 1 < height {
            out.push('\n');
        }
    }
    out
}

fn assert_frame_matches(lines: &[String], width: usize) {
    let height = 24u16;
    let mut expected: Vec<String> = lines
        .iter()
        .take(height as usize)
        .map(|line| {
            let fitted = fit_line(&strip_ansi(line), width);
            let pad = width - visible_width(&fitted);
            format!("{fitted}{}", " ".repeat(pad))
        })
        .collect();
    expected.resize(height as usize, " ".repeat(width));
    let actual = render_ratatui(lines, width as u16, height);
    assert_eq!(
        actual,
        expected.join("\n"),
        "frame mismatch at width {width}"
    );
}

#[test]
fn spike_ratatui_matches_current_frame_text() {
    let mut results = IndexMap::new();
    results.insert(
        "done".to_string(),
        task(
            "done",
            TaskStatus::Succeeded,
            vec![command(0, "echo done", &["done-output"])],
        ),
    );
    results.insert(
        "work".to_string(),
        task_full(
            "work",
            TaskStatus::Running,
            &["echo first", "sleep 5"],
            vec![command(0, "echo first", &["first-output"])],
        ),
    );
    let mut current = IndexMap::new();
    current.insert(
        "work".to_string(),
        LiveCommand::test_new("sleep 5", "sleep 5"),
    );
    let order = vec!["done".to_string(), "work".to_string()];

    for &width in &[40usize, 80, 120] {
        let lines = build_lines_with_current(&order, &results, &current, true, true, 0, width);
        assert_frame_matches(&lines, width);
    }
}

#[test]
fn spike_ratatui_matches_plain_failed_view() {
    let mut results = IndexMap::new();
    results.insert(
        "bad".to_string(),
        task(
            "bad",
            TaskStatus::Failed,
            vec![
                command(0, "echo good", &["good-output"]),
                command(1, "echo bad", &["bad-output"]),
            ],
        ),
    );
    let current = IndexMap::new();
    let order = vec!["bad".to_string()];

    for &width in &[40usize, 80, 120] {
        let lines = build_lines_with_current(&order, &results, &current, false, true, 0, width);
        assert_frame_matches(&lines, width);
    }
}

#[test]
fn spike_ratatui_preserves_sgr_colors() {
    use ratatui::backend::TestBackend;

    let line = "\x1b[32mgreen\x1b[0m \x1b[91mbright\x1b[0m";
    let backend = TestBackend::new(20, 1);
    let mut terminal = Terminal::new(backend).unwrap();
    let text: Text = Text::from(Line::from(parse_ansi(line)));
    terminal
        .draw(|frame| {
            frame.render_widget(Paragraph::new(text), frame.area());
        })
        .unwrap();
    let buffer = terminal.backend().buffer().clone();
    assert_eq!(buffer[(0, 0)].fg, Color::Green);
    assert_eq!(buffer[(6, 0)].fg, Color::LightRed);
}

#[test]
fn structural_max_tree_counts_commands_and_excludes_skipped() {
    let order = vec!["a".to_string(), "b".to_string(), "c".to_string()];
    let mut results = IndexMap::new();
    results.insert(
        "a".to_string(),
        task_full("a", TaskStatus::Pending, &["x", "y", "z"], vec![]),
    );
    results.insert(
        "b".to_string(),
        task_full("b", TaskStatus::Skipped, &["p", "q"], vec![]),
    );
    results.insert(
        "c".to_string(),
        task_full("c", TaskStatus::Running, &["r"], vec![]),
    );

    // 3 task lines + 3 (a) + 0 (skipped) + 1 (c) command lines.
    assert_eq!(structural_max(&order, &results, true), 7);
    // 3 task lines + 1 running task.
    assert_eq!(structural_max(&order, &results, false), 4);
}

#[test]
fn resolve_inline_viewport_fills_available_space() {
    // header + 3 structural lines, comfortably below the start.
    let (start, rect) = resolve_inline_viewport(5, 80, 24, 3);
    assert_eq!(start, 5);
    assert_eq!(rect, Rect::new(0, 5, 80, 4));
}

#[test]
fn resolve_inline_viewport_grows_without_scrolling_when_it_fits() {
    let (start, rect) = resolve_inline_viewport(16, 80, 30, 10);
    assert_eq!(start, 16);
    assert_eq!(rect, Rect::new(0, 16, 80, 11));
}

#[test]
fn resolve_inline_viewport_scrolls_up_when_blocked_by_bottom() {
    // header + 10 structural lines = 11 rows; only 4 rows below start 16 in a
    // 20-row terminal: scroll 7, block rows 9..19.
    let (start, rect) = resolve_inline_viewport(16, 80, 20, 10);
    assert_eq!(start, 9);
    assert_eq!(rect, Rect::new(0, 9, 80, 11));
}

#[test]
fn resolve_inline_viewport_caps_scroll_at_top() {
    // Not enough rows above to fully fit: scroll to row 0 and use the full
    // terminal height (20 rows) instead of an 11-row block.
    let (start, rect) = resolve_inline_viewport(3, 80, 20, 20);
    assert_eq!(start, 0);
    assert_eq!(rect, Rect::new(0, 0, 80, 20));
}

#[test]
fn resolve_inline_viewport_at_top_uses_full_screen() {
    let (start, rect) = resolve_inline_viewport(0, 80, 24, 30);
    assert_eq!(start, 0);
    assert_eq!(rect, Rect::new(0, 0, 80, 24));
}

//! Unit and parity tests for the TUI model and renderer.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use indexmap::IndexMap;
use ratatui::style::Color;
use ratatui::text::{Line, Text};
use ratatui::widgets::Paragraph;
use ratatui::Terminal;

use super::model::{build_header, build_lines, build_lines_with_current, fit_line, TIMER_WIDTH};
use super::render::parse_ansi;
use crate::exec::{Engine, ExecutionOptions, LiveCommand, TaskResult, TaskStatus};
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
        },
    );
    assert_eq!(engine.run(), 1, "command should fail after printing");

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
        !pending_task.contains('['),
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
        !skipped_task.contains('['),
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
    current.insert(
        "run".to_string(),
        crate::exec::LiveCommand::test_new("run", "echo two"),
    );

    let lines =
        build_lines_with_current(&["run".to_string()], &results, &current, true, false, 0, 80);
    let stripped: Vec<String> = lines.iter().map(|line| strip_ansi(line)).collect();

    let task = stripped
        .iter()
        .find(|line| line.contains("run"))
        .expect("task");
    assert!(task.contains("[1/3] run"), "task: {task:?}");

    let one = stripped
        .iter()
        .find(|line| line.contains("echo one"))
        .expect("one");
    assert!(one.starts_with("    ✔ echo one"), "one: {one:?}");

    let two = stripped
        .iter()
        .find(|line| line.contains("echo two"))
        .expect("two");
    assert!(two.starts_with("    ⠋ echo two"), "two: {two:?}");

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
    assert!(task.contains("[1/3] bad"), "task: {task:?}");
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
            "[2/2]",
        ),
        (
            TaskStatus::Failed,
            &["echo one", "echo two"],
            vec![command(0, "echo one", &[]), command(1, "echo two", &[])],
            "[1/2]",
        ),
        (
            TaskStatus::Failed,
            &["echo one", "echo two"],
            vec![command(1, "echo one", &[])],
            "[0/2]",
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
        !task.contains('['),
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
        !pending.contains('['),
        "pending task should not have a counter: {pending:?}"
    );

    let ok = stripped
        .iter()
        .find(|line| line.contains("ok"))
        .expect("ok task");
    assert!(ok.contains("[2/2] ok"), "ok: {ok:?}");

    let skipped = stripped
        .iter()
        .find(|line| line.contains("skipped"))
        .expect("skipped task");
    assert!(
        !skipped.contains('['),
        "skipped task should not have a counter: {skipped:?}"
    );

    let run = stripped
        .iter()
        .find(|line| line.contains("run"))
        .expect("run task");
    assert!(run.contains("[2/2] run"), "run: {run:?}");

    let bad = stripped
        .iter()
        .find(|line| line.contains("bad"))
        .expect("bad task");
    assert!(bad.contains("[1/2] bad"), "bad: {bad:?}");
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
    assert!(task.contains("[2/2] t"), "task: {task:?}");
    assert!(
        !task.contains("[3/2]"),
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
    assert!(task.contains("[2/2] t"), "task: {task:?}");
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

    assert!(frames[0].contains("⠋"), "frame 0: {}", frames[0]);
    assert!(frames[1].contains("⠙"), "frame 1: {}", frames[1]);
    assert_ne!(frames[0], frames[1]);
}

#[test]
fn header_shows_run_id_counters_and_spec_path() {
    let mut results = IndexMap::new();
    results.insert("ok".to_string(), task("ok", TaskStatus::Succeeded, vec![]));
    results.insert(
        "skip".to_string(),
        task("skip", TaskStatus::Skipped, vec![]),
    );
    results.insert("run".to_string(), task("run", TaskStatus::Running, vec![]));
    results.insert("bad".to_string(), task("bad", TaskStatus::Failed, vec![]));

    let header = build_header(&results, "run-123", "/tmp/spec.toml", 200);
    assert!(!header.contains('\x1b'), "{header:?}");
    assert!(header.contains("[2/4] run-123"), "{header:?}");
    assert!(!header.contains("run run-123"), "{header:?}");
    assert!(header.contains("/tmp/spec.toml"), "{header:?}");
}

#[test]
fn header_omits_spec_path_when_it_does_not_fit() {
    let mut results = IndexMap::new();
    results.insert("ok".to_string(), task("ok", TaskStatus::Succeeded, vec![]));

    let header = build_header(&results, "run-123", "/tmp/a-much-longer-spec-path.toml", 40);
    assert!(!header.contains('\x1b'), "{header:?}");
    let plain = header;
    assert!(
        !plain.contains("/tmp/a-much-longer-spec-path.toml"),
        "{plain:?}"
    );
    assert!(plain.contains("[1/1] run-123"), "{plain:?}");
    assert!(!plain.contains("run run-123"), "{plain:?}");
    assert!(plain.chars().count() <= 40, "{plain:?}");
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
    assert!(
        line.contains("\x1b[90m[") && line.contains("]\x1b[0m"),
        "{line:?}"
    );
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
fn tree_layout_uses_four_spaces_and_right_aligned_timers() {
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
    assert!(
        one.ends_with(&format!("{:>16}", "0.0s")),
        "timer not right-aligned: {one:?}"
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
    assert!(a.contains("[2/2] a"), "task line: {a:?}");
    assert_eq!(visible_width(a), 80);
    assert!(
        a.ends_with(&format!("{:>16}", "2.0s")),
        "task timer not right-aligned: {a:?}"
    );
}

#[test]
fn timers_are_right_aligned_and_do_not_shift_content() {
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
        lines
            .into_iter()
            .find(|line| line.contains("echo work"))
            .expect("command line")
    };

    let short = strip_ansi(&build(Duration::from_millis(10)));
    let long = strip_ansi(&build(Duration::from_millis(12_300)));

    assert_eq!(visible_width(&short), 80);
    assert_eq!(visible_width(&long), 80);
    assert_eq!(
        &short[..short.len() - TIMER_WIDTH],
        &long[..long.len() - TIMER_WIDTH],
        "timer width changed the head/content before it"
    );
    assert!(short.ends_with(&format!("{:>16}", "0.0s")));
    assert!(long.ends_with(&format!("{:>16}", "12.3s")));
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
        crate::exec::LiveCommand::test_new("sleep 5", "sleep 5"),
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

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use assert_cmd::Command;
use tempfile::TempDir;

fn bin() -> Command {
    Command::cargo_bin("cmdag").expect("cmdag binary")
}

struct Harness {
    dir: TempDir,
}

impl Harness {
    fn new(spec: &str) -> Self {
        let dir = tempfile::tempdir().expect("tempdir");
        fs::write(dir.path().join("tasks.toml"), spec).expect("write spec");
        fs::create_dir_all(dir.path().join("home")).expect("create home");
        Harness { dir }
    }

    fn logs(&self) -> PathBuf {
        self.dir.path().join("logs")
    }

    fn run(&self, args: &[&str]) -> std::process::Output {
        self.run_with(&[], args)
    }

    fn run_with(&self, envs: &[(&str, &str)], args: &[&str]) -> std::process::Output {
        let mut cmd = bin();
        cmd.current_dir(self.dir.path())
            .env("HOME", self.dir.path().join("home"))
            .arg("--spec")
            .arg("tasks.toml")
            .arg("--ui")
            .arg("json")
            .arg("--log-dir")
            .arg(self.logs());
        for (key, value) in envs {
            cmd.env(key, value);
        }
        cmd.args(args);
        cmd.output().expect("run cmdag")
    }

    fn run_without_default_log_dir(&self, args: &[&str]) -> std::process::Output {
        let mut cmd = bin();
        cmd.current_dir(self.dir.path())
            .env("HOME", self.dir.path().join("home"))
            .arg("--spec")
            .arg("tasks.toml")
            .arg("--ui")
            .arg("json")
            .args(args);
        cmd.output().expect("run cmdag")
    }

    fn run_auto(&self, args: &[&str]) -> std::process::Output {
        let mut cmd = bin();
        cmd.current_dir(self.dir.path())
            .env("HOME", self.dir.path().join("home"))
            .arg("--spec")
            .arg("tasks.toml")
            .arg("--log-dir")
            .arg(self.logs())
            .args(args);
        cmd.output().expect("run cmdag")
    }

    fn stdout(&self, output: &std::process::Output) -> String {
        String::from_utf8_lossy(&output.stdout).to_string()
    }

    fn stderr(&self, output: &std::process::Output) -> String {
        String::from_utf8_lossy(&output.stderr).to_string()
    }
}

fn events(output: &std::process::Output) -> Vec<serde_json::Value> {
    String::from_utf8(output.stdout.clone())
        .expect("stdout utf8")
        .lines()
        .map(|line| {
            serde_json::from_str(line)
                .unwrap_or_else(|err| panic!("invalid JSON line {line:?}: {err}"))
        })
        .collect()
}

fn events_of<'a>(
    events: &'a [serde_json::Value],
    kind: &'a str,
) -> impl Iterator<Item = &'a serde_json::Value> + use<'a> {
    events.iter().filter(move |event| event["type"] == kind)
}

fn one_event<'a>(events: &'a [serde_json::Value], kind: &'a str) -> &'a serde_json::Value {
    events_of(events, kind)
        .next()
        .unwrap_or_else(|| panic!("missing event {kind}"))
}

fn task_event<'a>(events: &'a [serde_json::Value], task: &str) -> Option<&'a serde_json::Value> {
    events_of(events, "task_completed").find(|event| event["task"] == task)
}

fn find_log(root: &Path, kind: &str, index: usize) -> PathBuf {
    fn walk(dir: &Path, kind: &str, index: usize, out: &mut Vec<PathBuf>) {
        let entries = match fs::read_dir(dir) {
            Ok(entries) => entries,
            Err(_) => return,
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, kind, index, out);
            } else if path
                .file_name()
                .map(|n| n.to_string_lossy() == format!("{index}.log"))
                .unwrap_or(false)
                && path
                    .parent()
                    .and_then(|parent| parent.file_name())
                    .map(|name| name.to_string_lossy() == kind)
                    .unwrap_or(false)
            {
                out.push(path);
            }
        }
    }

    let mut found = Vec::new();
    walk(root, kind, index, &mut found);
    assert_eq!(found.len(), 1, "expected one {kind} log #{index}");
    found.pop().expect("log exists")
}

fn find_first_log(root: &Path, kind: &str) -> PathBuf {
    fn walk(dir: &Path, kind: &str, out: &mut Vec<PathBuf>) {
        let entries = match fs::read_dir(dir) {
            Ok(entries) => entries,
            Err(_) => return,
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, kind, out);
            } else if path
                .parent()
                .and_then(|parent| parent.file_name())
                .map(|name| name.to_string_lossy() == kind)
                .unwrap_or(false)
            {
                out.push(path);
            }
        }
    }

    let mut found = Vec::new();
    walk(root, kind, &mut found);
    found.pop().expect("log exists")
}

fn read(path: &Path) -> String {
    fs::read_to_string(path).expect("read file")
}

fn out_line_count(path: &Path) -> usize {
    read(path)
        .lines()
        .filter(|line| line.starts_with("[out]"))
        .count()
}

fn wait_for_file(path: &Path, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    while !path.exists() {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for {}",
            path.display()
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn spawn_slow(harness: &Harness) -> std::process::Child {
    std::process::Command::new(env!("CARGO_BIN_EXE_cmdag"))
        .current_dir(harness.dir.path())
        .env("HOME", harness.dir.path().join("home"))
        .arg("--spec")
        .arg("tasks.toml")
        .arg("--ui")
        .arg("json")
        .arg("--log-dir")
        .arg(harness.logs())
        .arg("slow")
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("spawn cmdag")
}

#[test]
fn runs_task_writes_logs_and_messages() {
    let harness = Harness::new(
        r#"
[tasks.hello]
cmd = "echo hello"
"#,
    );

    let output = harness.run(&["hello"]);
    assert_eq!(output.status.code(), Some(0));
    assert!(!harness.stderr(&output).contains("error"));

    let stdout = harness.stdout(&output);
    let events = events(&output);
    assert!(
        events_of(&events, "task_started").any(|event| event["task"] == "hello"),
        "stdout: {stdout}"
    );
    let command = events_of(&events, "command_completed")
        .find(|event| event["task"] == "hello")
        .expect("command_completed");
    assert_eq!(command["code"], 0);
    assert!(command["tail"]
        .as_array()
        .unwrap()
        .iter()
        .any(|line| line.as_str().unwrap().contains("hello")));
    let finished = one_event(&events, "run_finished");
    assert_eq!(finished["exit_code"], 0);

    let log = find_log(&harness.logs(), "commands", 1);
    let content = read(&log);
    assert!(content.contains("[out] ["), "log: {content}");
    assert!(content.contains("hello"), "log: {content}");

    // <log-dir>/<run-id>/<sha1(task)>/commands/1.log
    assert_eq!(
        log.parent().and_then(|p| p.file_name()).unwrap(),
        "commands"
    );
    let sha1_dir = log.parent().and_then(|p| p.parent()).unwrap();
    assert_eq!(sha1_dir.file_name().unwrap().to_string_lossy().len(), 40);
    assert!(sha1_dir
        .file_name()
        .unwrap()
        .to_string_lossy()
        .chars()
        .all(|c| c.is_ascii_hexdigit()));
    let run_dir = sha1_dir.parent().unwrap();
    assert_eq!(run_dir.file_name().unwrap().to_string_lossy().len(), 36);
    assert_eq!(run_dir.parent().unwrap(), harness.logs());
}

#[test]
fn condition_failure_skips_task_and_dependents_but_not_independent_branches() {
    let harness = Harness::new(
        r#"
[tasks.cond]
condition = "test -f /definitely/missing"
cmd = "touch cond-ran"

[tasks.child]
dependencies = ["cond"]
cmd = "touch child-ran"

[tasks.other]
cmd = "touch other-ran"
"#,
    );

    let output = harness.run(&["*"]);
    assert_eq!(output.status.code(), Some(0));

    let stdout = harness.stdout(&output);
    let events = events(&output);
    let cond = task_event(&events, "cond").expect("cond completed");
    assert_eq!(cond["status"], "skipped");
    assert_eq!(cond["skip_reason"], "condition");
    let child = task_event(&events, "child").expect("child completed");
    assert_eq!(child["status"], "skipped");
    assert_eq!(child["skip_reason"], "dependency");
    assert_eq!(child["skip_dependency"], "cond");
    let other = task_event(&events, "other").expect("other completed");
    assert_eq!(other["status"], "succeeded");
    assert!(
        !stdout.contains("condition #1: finished"),
        "stdout: {stdout}"
    );
    assert!(
        !stdout.contains("task \"cond\": skipped in"),
        "stdout: {stdout}"
    );

    assert!(!harness.dir.path().join("cond-ran").exists());
    assert!(!harness.dir.path().join("child-ran").exists());
    assert!(harness.dir.path().join("other-ran").exists());
}

#[test]
fn command_failure_fails_task_keeps_independent_branch_and_exits_1() {
    let harness = Harness::new(
        r#"
[tasks.bad]
cmd = "echo boom >&2; exit 3"

[tasks.good]
cmd = "echo fine"
"#,
    );

    let output = harness.run(&["--concurrency", "1", "*"]);
    assert_eq!(output.status.code(), Some(1));

    let stdout = harness.stdout(&output);
    let events = events(&output);
    let bad = events_of(&events, "command_completed")
        .find(|event| event["task"] == "bad")
        .expect("bad command_completed");
    assert_eq!(bad["code"], 3);
    assert!(bad["tail"]
        .as_array()
        .unwrap()
        .iter()
        .any(|line| line.as_str().unwrap().contains("boom")));
    let good = task_event(&events, "good").expect("good completed");
    assert_eq!(good["status"], "succeeded");
    assert!(
        !stdout.contains("command #1: failed in"),
        "stdout: {stdout}"
    );
}

#[test]
fn conditions_run_before_commands_and_stop_at_first_failure() {
    let harness = Harness::new(
        r#"
[tasks.gated]
condition = ["touch cond1", "test -f cond-marker", "touch cond3"]
cmd = "touch cmd1"
"#,
    );

    let output = harness.run(&["gated"]);
    assert_eq!(output.status.code(), Some(0));
    assert!(harness.dir.path().join("cond1").exists());
    assert!(!harness.dir.path().join("cond3").exists());
    assert!(!harness.dir.path().join("cmd1").exists());
    let events = events(&output);
    let gated = task_event(&events, "gated").expect("gated completed");
    assert_eq!(gated["status"], "skipped");
    assert_eq!(gated["skip_reason"], "condition");
}

#[test]
fn commands_stop_at_first_failure() {
    let harness = Harness::new(
        r#"
[tasks.stops]
cmd = ["touch c1; exit 1", "touch c2"]
"#,
    );

    let output = harness.run(&["stops"]);
    assert_eq!(output.status.code(), Some(1));
    assert!(harness.dir.path().join("c1").exists());
    assert!(!harness.dir.path().join("c2").exists());
}

#[test]
fn env_and_dir_expansion_with_defaults_order_and_tilde() {
    let harness = Harness::new("[tasks.placeholder]\ncmd = \"true\"\n");
    let home = harness.dir.path().join("home");
    let relative_dir = harness.dir.path().join("relative-dir");
    fs::create_dir_all(home.join(".local/share/cmdag-test")).unwrap();
    fs::create_dir_all(&relative_dir).unwrap();

    let spec = format!(
        r#"
[options]
dir = "{home}/.local/share/cmdag-test"
env = {{ GREETING = "hi ${{CMDAG_TEST_UNSET:-default}}", EMPTY = "", COMBINED = "${{EMPTY}}-x" }}

[tasks.work]
env = {{ NAME = "world", BAR = "${{NAME}}-bar", AFTER = "${{BEFORE}}-after", BEFORE = "yes" }}
cmd = "printf '%s|%s|%s|%s|%s\\n' \"$GREETING\" \"$COMBINED\" \"$NAME\" \"$BAR\" \"$AFTER\" > out.txt"

[tasks.relative]
dir = "relative-dir"
cmd = "pwd > rel.txt"
"#,
        home = home.display()
    );

    fs::write(harness.dir.path().join("tasks.toml"), spec).unwrap();

    let output = harness.run(&["work", "relative"]);
    assert_eq!(
        output.status.code(),
        Some(0),
        "stderr: {}",
        harness.stderr(&output)
    );

    let out = read(
        &harness
            .dir
            .path()
            .join("home/.local/share/cmdag-test/out.txt"),
    );
    assert_eq!(
        out.trim(),
        "hi default|-x|world|world-bar|-after",
        "out: {out:?}"
    );

    let rel = read(&harness.dir.path().join("relative-dir/rel.txt"));
    // macOS exposes /var as a symlink to /private/var; the binary reports the
    // canonical path, so canonicalize the expectation.
    let expected = std::fs::canonicalize(&relative_dir).unwrap();
    assert_eq!(rel.trim(), expected.display().to_string());
}

#[test]
fn env_precedence_process_global_task() {
    let harness = Harness::new(
        r#"
[options]
env = { VALUE = "global" }

[tasks.t]
env = { VALUE = "task" }
cmd = "echo \"$VALUE\" > value.txt"
"#,
    );

    let output = harness.run_with(&[("VALUE", "process")], &["t"]);
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(read(&harness.dir.path().join("value.txt")).trim(), "task");
}

#[test]
fn concurrency_one_runs_in_toposorder() {
    let harness = Harness::new(
        r#"
[tasks.a]
cmd = "echo a >> order.txt"

[tasks.b]
cmd = "echo b >> order.txt"
dependencies = ["a"]

[tasks.c]
cmd = "echo c >> order.txt"
dependencies = ["a"]

[tasks.d]
cmd = "echo d >> order.txt"
dependencies = ["b", "c"]
"#,
    );

    let output = harness.run(&["--concurrency", "1", "*"]);
    assert_eq!(output.status.code(), Some(0));
    let order = read(&harness.dir.path().join("order.txt"));
    assert_eq!(order, "a\nb\nc\nd\n");
}

#[test]
fn concurrency_one_serializes_independent_tasks() {
    let harness = Harness::new(
        r#"
[tasks.a]
cmd = "echo start a >> seq.txt; echo end a >> seq.txt"

[tasks.b]
cmd = "echo start b >> seq.txt; echo end b >> seq.txt"

[tasks.c]
cmd = "echo start c >> seq.txt; echo end c >> seq.txt"
"#,
    );

    let output = harness.run(&["--concurrency", "1", "*"]);
    assert_eq!(output.status.code(), Some(0));
    let seq = read(&harness.dir.path().join("seq.txt"));
    assert_eq!(seq, "start a\nend a\nstart b\nend b\nstart c\nend c\n");
}

#[test]
fn concurrency_limit_allows_overlap() {
    let harness = Harness::new(
        r#"
[tasks.p1]
cmd = "echo start >> barrier.txt; touch start1; for i in $(seq 1 200); do [ $(ls start_* 2>/dev/null | wc -l) -ge 4 ] && break; sleep 0.01; done; echo end >> barrier.txt"

[tasks.p2]
cmd = "echo start >> barrier.txt; touch start2; for i in $(seq 1 200); do [ $(ls start_* 2>/dev/null | wc -l) -ge 4 ] && break; sleep 0.01; done; echo end >> barrier.txt"

[tasks.p3]
cmd = "echo start >> barrier.txt; touch start3; for i in $(seq 1 200); do [ $(ls start_* 2>/dev/null | wc -l) -ge 4 ] && break; sleep 0.01; done; echo end >> barrier.txt"

[tasks.p4]
cmd = "echo start >> barrier.txt; touch start4; for i in $(seq 1 200); do [ $(ls start_* 2>/dev/null | wc -l) -ge 4 ] && break; sleep 0.01; done; echo end >> barrier.txt"
"#,
    );

    let output = harness.run(&["--concurrency", "4", "*"]);
    assert_eq!(
        output.status.code(),
        Some(0),
        "stderr: {}",
        harness.stderr(&output)
    );
    let barrier = read(&harness.dir.path().join("barrier.txt"));
    let lines: Vec<&str> = barrier.lines().collect();
    assert_eq!(lines.len(), 8, "barrier: {barrier:?}");
    assert!(
        lines[..4].iter().all(|line| *line == "start"),
        "expected four starts before any end: {barrier:?}"
    );
    assert!(
        lines[4..].iter().all(|line| *line == "end"),
        "expected four ends after: {barrier:?}"
    );
}

#[test]
fn logs_conditions_and_invalid_utf8_are_handled() {
    let harness = Harness::new(
        r#"
[tasks.t]
condition = "printf 'cond-out\\n'"
cmd = "printf 'bad\\377byte\\n'; exit 1"
"#,
    );

    let output = harness.run(&["t"]);
    assert_eq!(output.status.code(), Some(1));

    let condition_log = read(&find_log(&harness.logs(), "conditions", 1));
    assert!(
        condition_log.contains("[out] ["),
        "condition log: {condition_log}"
    );
    assert!(
        condition_log.contains("cond-out"),
        "condition log: {condition_log}"
    );

    let command_log = read(&find_log(&harness.logs(), "commands", 1));
    assert!(
        command_log.contains("<invalid utf-8>"),
        "command log: {command_log}"
    );
    assert!(command_log.contains("bad"), "command log: {command_log}");
}

#[test]
fn tail_lines_controls_kept_lines() {
    let harness = Harness::new(
        r#"
[tasks.talk]
cmd = "seq 1 20; exit 1"
"#,
    );

    let output = harness.run(&["--tail-lines", "3", "talk"]);
    assert_eq!(output.status.code(), Some(1));

    let log = find_log(&harness.logs(), "commands", 1);
    assert_eq!(out_line_count(&log), 20, "log: {}", read(&log));

    let stdout = harness.stdout(&output);
    let events = events(&output);
    let outputs: Vec<&serde_json::Value> = events_of(&events, "output")
        .filter(|event| event["task"] == "talk")
        .collect();
    assert_eq!(outputs.len(), 20, "JSON should stream every line: {stdout}");
    assert!(
        outputs.iter().any(|event| event["line"] == "1")
            && outputs.iter().any(|event| event["line"] == "20")
    );
    let command = events_of(&events, "command_completed")
        .find(|event| event["task"] == "talk")
        .expect("command_completed");
    assert_eq!(command["truncated"], true);
    assert_eq!(
        command["tail"],
        serde_json::json!(["18", "19", "20"]),
        "tail-lines should still trim the retained tail: {stdout}"
    );
    assert!(!stdout.contains("command #1: failed"), "stdout: {stdout}");
}

#[test]
fn spec_accepts_kebab_case_option_keys() {
    let harness = Harness::new(
        r#"
[options]
log-dir = "kebab-logs"
tail-lines = 2

[tasks.talk]
cmd = "seq 1 20; exit 1"
"#,
    );

    let output = harness.run_without_default_log_dir(&["talk"]);
    assert_eq!(
        output.status.code(),
        Some(1),
        "stderr: {}",
        harness.stderr(&output)
    );

    assert!(harness.dir.path().join("kebab-logs").exists());
    let log = find_first_log(&harness.dir.path().join("kebab-logs"), "commands");
    assert_eq!(out_line_count(&log), 20, "log: {}", read(&log));

    let stdout = harness.stdout(&output);
    let events = events(&output);
    let command = events_of(&events, "command_completed")
        .find(|event| event["task"] == "talk")
        .expect("command_completed");
    assert_eq!(command["truncated"], true);
    assert_eq!(command["tail"], serde_json::json!(["19", "20"]));
    assert!(!stdout.contains("command #1: failed"), "stdout: {stdout}");
}

#[test]
fn condition_failure_reports_finished_and_truncated_output() {
    let harness = Harness::new(
        r#"
[tasks.gated]
condition = "printf 'line1\\nline2\\nline3\\n'; exit 1"
cmd = "touch should-not-run"
"#,
    );

    let output = harness.run(&["--tail-lines", "2", "gated"]);
    assert_eq!(output.status.code(), Some(0));

    let stdout = harness.stdout(&output);
    let events = events(&output);
    let condition = events_of(&events, "command_completed")
        .find(|event| event["task"] == "gated" && event["kind"] == "condition")
        .expect("condition_completed");
    assert_eq!(condition["code"], 1);
    assert_eq!(condition["truncated"], true);
    assert_eq!(condition["tail"], serde_json::json!(["line2", "line3"]));
    let outputs: Vec<&serde_json::Value> = events_of(&events, "output")
        .filter(|event| event["task"] == "gated" && event["kind"] == "condition")
        .collect();
    assert_eq!(
        outputs.len(),
        3,
        "JSON streams every condition line: {stdout}"
    );
    let gated = task_event(&events, "gated").expect("gated completed");
    assert_eq!(gated["status"], "skipped");
    assert_eq!(gated["skip_reason"], "condition");
    assert!(!stdout.contains("output (truncated):"), "stdout: {stdout}");
    assert!(!harness.dir.path().join("should-not-run").exists());
}

#[test]
fn alias_can_select_a_task() {
    let harness = Harness::new(
        r#"
[tasks.build]
alias = "b"
cmd = "echo built > built.txt"
"#,
    );

    let output = harness.run(&["b"]);
    assert_eq!(
        output.status.code(),
        Some(0),
        "stderr: {}",
        harness.stderr(&output)
    );
    assert!(harness.dir.path().join("built.txt").exists());
}

#[test]
fn log_dir_and_tail_lines_can_be_overridden_by_cli() {
    let harness = Harness::new(
        r#"
[options]
log_dir = "spec-logs"
tail_lines = 10

[tasks.talk]
cmd = "seq 1 20; exit 1"
"#,
    );

    let output = harness.run(&["--log-dir", "cli-logs", "--tail-lines", "2", "talk"]);
    assert_eq!(output.status.code(), Some(1));

    assert!(harness.dir.path().join("cli-logs").exists());
    assert!(!harness.dir.path().join("spec-logs").exists());

    let cli_log = find_first_log(&harness.dir.path().join("cli-logs"), "commands");
    assert_eq!(out_line_count(&cli_log), 20, "cli log: {}", read(&cli_log));

    let stdout = harness.stdout(&output);
    let events = events(&output);
    let outputs: Vec<&serde_json::Value> = events_of(&events, "output")
        .filter(|event| event["task"] == "talk")
        .collect();
    assert_eq!(outputs.len(), 20, "JSON streams every line: {stdout}");
    let command = events_of(&events, "command_completed")
        .find(|event| event["task"] == "talk")
        .expect("command_completed");
    assert_eq!(command["truncated"], true);
    assert_eq!(command["tail"], serde_json::json!(["19", "20"]));
    assert!(!stdout.contains("command #1: failed"), "stdout: {stdout}");
}

#[test]
fn shell_precedence_process_global_task() {
    let harness = Harness::new(
        r#"
[options]
env = { SHELL = "${GLOBAL_SHELL}" }

[tasks.t]
env = { SHELL = "${TASK_SHELL}" }
cmd = "echo ok"
"#,
    );

    let global_shell = harness.dir.path().join("global-shell.sh");
    let task_shell = harness.dir.path().join("task-shell.sh");
    let process_shell = harness.dir.path().join("process-shell.sh");

    for script in [&global_shell, &task_shell, &process_shell] {
        fs::write(
            script,
            "#!/bin/sh\necho \"$0\" >> \"$SHELL_LOG\"\nexec /bin/sh \"$@\"\n",
        )
        .unwrap();
        fs::set_permissions(script, fs::Permissions::from_mode(0o755)).unwrap();
    }

    let shell_log = harness.dir.path().join("shell.log");
    let output = harness.run_with(
        &[
            ("SHELL", process_shell.to_str().unwrap()),
            ("GLOBAL_SHELL", global_shell.to_str().unwrap()),
            ("TASK_SHELL", task_shell.to_str().unwrap()),
            ("SHELL_LOG", shell_log.to_str().unwrap()),
        ],
        &["t"],
    );

    assert_eq!(
        output.status.code(),
        Some(0),
        "stderr: {}",
        harness.stderr(&output)
    );
    let log = read(&shell_log);
    assert_eq!(log.trim(), task_shell.to_string_lossy(), "shell log: {log}");
}

#[test]
fn no_ansi_escape_in_plain_output() {
    let harness = Harness::new(
        r#"
[tasks.t]
cmd = "echo plain"
"#,
    );

    let output = harness.run(&["t"]);
    let stdout = harness.stdout(&output);
    assert!(
        !stdout.contains('\x1b'),
        "plain output must not contain ANSI: {stdout:?}"
    );
}

#[test]
fn exit_codes_for_success_failure_and_no_matches() {
    let ok = Harness::new("[tasks.ok]\ncmd = \"true\"\n");
    assert_eq!(ok.run(&["ok"]).status.code(), Some(0));

    let bad = Harness::new("[tasks.bad]\ncmd = \"exit 1\"\n");
    assert_eq!(bad.run(&["bad"]).status.code(), Some(1));

    let none = Harness::new("[tasks.ok]\ncmd = \"true\"\n");
    assert_eq!(none.run(&["nope"]).status.code(), Some(2));
}

#[test]
fn first_sigint_exits_1() {
    let harness = Harness::new(
        r#"
[tasks.slow]
cmd = "touch started; sleep 30"
"#,
    );

    let child = spawn_slow(&harness);

    wait_for_file(&harness.dir.path().join("started"), Duration::from_secs(10));

    unsafe {
        libc::kill(child.id() as i32, libc::SIGINT);
    }
    let output = child.wait_with_output().expect("wait for cmdag");
    assert_eq!(output.status.code(), Some(1));
    let stdout = String::from_utf8_lossy(&output.stdout);
    let events = events(&output);
    let finished = one_event(&events, "run_finished");
    assert_eq!(finished["exit_code"], 1);
    assert_eq!(finished["interrupted"], true);
    assert_eq!(
        events_of(&events, "task_completed")
            .find(|event| event["task"] == "slow")
            .unwrap()["status"],
        "failed"
    );
    assert!(
        !stdout.contains("task \"slow\": interrupted"),
        "stdout: {stdout}"
    );
}

#[test]
fn second_sigint_exits_130() {
    let harness = Harness::new(
        r#"
[tasks.slow]
cmd = "sh -c 'trap \"\" INT; touch started; while true; do sleep 0.2; done'"
"#,
    );

    let child = spawn_slow(&harness);

    wait_for_file(&harness.dir.path().join("started"), Duration::from_secs(10));

    unsafe {
        libc::kill(child.id() as i32, libc::SIGINT);
    }
    std::thread::sleep(Duration::from_millis(100));
    unsafe {
        libc::kill(child.id() as i32, libc::SIGINT);
    }
    let output = child.wait_with_output().expect("wait for cmdag");
    assert_eq!(output.status.code(), Some(130));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("second interrupt"), "stderr: {stderr}");
}

#[test]
fn auto_json_when_not_a_tty() {
    let harness = Harness::new(
        r#"
[tasks.t]
cmd = "echo hi"
"#,
    );

    let output = harness.run_auto(&["t"]);
    assert_eq!(output.status.code(), Some(0));
    let stdout = harness.stdout(&output);
    let events = events(&output);
    let finished = one_event(&events, "run_finished");
    assert_eq!(finished["exit_code"], 0);
    assert!(
        events_of(&events, "output").any(|event| event["line"] == "hi"),
        "JSON should stream output: {stdout}"
    );
    assert!(
        !stdout.contains('\x1b'),
        "JSON output must not contain ANSI: {stdout:?}"
    );
}

#[test]
fn explicit_tui_exits_4() {
    let harness = Harness::new(
        r#"
[tasks.t]
cmd = "echo hi"
"#,
    );

    let output = harness.run_auto(&["--ui", "tui", "t"]);
    assert_eq!(output.status.code(), Some(4));
    assert!(
        harness
            .stderr(&output)
            .contains("TUI requires an interactive terminal"),
        "stderr: {}",
        harness.stderr(&output)
    );
}

use std::fs;
use std::path::Path;

use assert_cmd::Command;

type Output = std::process::Output;

fn bin() -> Command {
    Command::cargo_bin("cmdag").expect("cmdag binary")
}

fn run_spec(dir: &Path, spec: &str, args: &[&str]) -> Output {
    fs::write(dir.join("tasks.toml"), spec).expect("write spec");
    let home = dir.join("home");
    fs::create_dir_all(&home).expect("create home");

    let mut cmd = bin();
    cmd.current_dir(dir)
        .env("HOME", &home)
        .arg("--spec")
        .arg("tasks.toml");
    cmd.args(args);
    cmd.output().expect("run cmdag")
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).to_string()
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).to_string()
}

const VALID: &str = r#"
[tasks.base]
cmd = "true"

[tasks.top]
cmd = "true"
dependencies = ["base"]
"#;

#[test]
fn valid_spec_lists_with_exit_0() {
    let dir = tempfile::tempdir().unwrap();
    let output = run_spec(dir.path(), VALID, &[]);

    assert!(output.status.success(), "stderr: {}", stderr(&output));
    assert!(stdout(&output).contains("    top"));
    assert!(stdout(&output).contains("    base"));
}

#[test]
fn valid_spec_with_alias_dependency_lists() {
    let spec = r#"
[tasks.base]
cmd = "true"
alias = ["b", "base-alt"]

[tasks.top]
cmd = "true"
dependencies = ["base-alt"]
"#;
    let dir = tempfile::tempdir().unwrap();
    let output = run_spec(dir.path(), spec, &[]);

    assert!(output.status.success(), "stderr: {}", stderr(&output));
}

#[test]
fn no_matches_exits_2() {
    let dir = tempfile::tempdir().unwrap();
    let output = run_spec(dir.path(), VALID, &["does-not-exist"]);

    assert_eq!(output.status.code(), Some(2));
    assert!(stdout(&output).is_empty());
}

#[test]
fn duplicate_alias_across_tasks_exits_4() {
    let spec = r#"
[tasks.a]
alias = "shared"

[tasks.b]
alias = "shared"
"#;
    let dir = tempfile::tempdir().unwrap();
    let output = run_spec(dir.path(), spec, &[]);

    assert_eq!(output.status.code(), Some(4));
    assert!(stderr(&output).contains("duplicate alias 'shared'"));
    assert!(stdout(&output).is_empty());
}

#[test]
fn duplicate_alias_within_task_exits_4() {
    let spec = r#"
[tasks.a]
alias = ["x", "x"]
"#;
    let dir = tempfile::tempdir().unwrap();
    let output = run_spec(dir.path(), spec, &[]);

    assert_eq!(output.status.code(), Some(4));
    assert!(stderr(&output).contains("duplicate alias 'x' in task 'a'"));
}

#[test]
fn alias_shadowing_task_name_exits_4() {
    let spec = r#"
[tasks.a]
cmd = "true"

[tasks.b]
alias = "a"
"#;
    let dir = tempfile::tempdir().unwrap();
    let output = run_spec(dir.path(), spec, &[]);

    assert_eq!(output.status.code(), Some(4));
    assert!(stderr(&output).contains("shadows task name 'a'"));
}

#[test]
fn direct_cycle_exits_4() {
    let spec = r#"
[tasks.a]
dependencies = ["b"]

[tasks.b]
dependencies = ["a"]
"#;
    let dir = tempfile::tempdir().unwrap();
    let output = run_spec(dir.path(), spec, &[]);

    assert_eq!(output.status.code(), Some(4));
    assert!(stderr(&output).contains("circular dependency"));
}

#[test]
fn indirect_cycle_exits_4() {
    let spec = r#"
[tasks.a]
dependencies = ["b"]

[tasks.b]
dependencies = ["c"]

[tasks.c]
dependencies = ["a"]
"#;
    let dir = tempfile::tempdir().unwrap();
    let output = run_spec(dir.path(), spec, &[]);

    assert_eq!(output.status.code(), Some(4));
    assert!(stderr(&output).contains("circular dependency"));
}

#[test]
fn missing_dependency_exits_4() {
    let spec = r#"
[tasks.a]
dependencies = ["nope"]
"#;
    let dir = tempfile::tempdir().unwrap();
    let output = run_spec(dir.path(), spec, &[]);

    assert_eq!(output.status.code(), Some(4));
    assert!(stderr(&output).contains("depends on unknown task or alias 'nope'"));
}

#[test]
fn missing_dependency_alias_exits_4() {
    let spec = r#"
[tasks.a]
alias = ["real"]

[tasks.b]
dependencies = ["missing-alias"]
"#;
    let dir = tempfile::tempdir().unwrap();
    let output = run_spec(dir.path(), spec, &[]);

    assert_eq!(output.status.code(), Some(4));
    assert!(stderr(&output).contains("unknown task or alias 'missing-alias'"));
}

#[test]
fn unknown_key_in_task_exits_4() {
    let spec = r#"
[tasks.a]
cmd = "true"
bogus = 1
"#;
    let dir = tempfile::tempdir().unwrap();
    let output = run_spec(dir.path(), spec, &[]);

    assert_eq!(output.status.code(), Some(4));
    assert!(stderr(&output).contains("unknown field"));
}

#[test]
fn unknown_key_in_options_exits_4() {
    let spec = r#"
[options]
bogus = 1
"#;
    let dir = tempfile::tempdir().unwrap();
    let output = run_spec(dir.path(), spec, &[]);

    assert_eq!(output.status.code(), Some(4));
    assert!(stderr(&output).contains("unknown field"));
}

#[test]
fn unknown_top_level_key_exits_4() {
    let spec = r#"
bogus = 1

[tasks.a]
cmd = "true"
"#;
    let dir = tempfile::tempdir().unwrap();
    let output = run_spec(dir.path(), spec, &[]);

    assert_eq!(output.status.code(), Some(4));
    assert!(stderr(&output).contains("unknown field"));
}

#[test]
fn invalid_ui_in_spec_exits_4() {
    let spec = r#"
[options]
ui = "fancy"

[tasks.a]
cmd = "true"
"#;
    let dir = tempfile::tempdir().unwrap();
    let output = run_spec(dir.path(), spec, &[]);

    assert_eq!(output.status.code(), Some(4));
    assert!(stderr(&output).contains("invalid ui value 'fancy'"));
}

#[test]
fn task_name_too_long_exits_4() {
    let long = "a".repeat(129);
    let spec = format!("[tasks.{long}]\ncmd = \"true\"\n");
    let dir = tempfile::tempdir().unwrap();
    let output = run_spec(dir.path(), &spec, &[]);

    assert_eq!(output.status.code(), Some(4));
    assert!(stderr(&output).contains("length 129 exceeds 128 symbols"));
}

#[test]
fn task_name_at_limit_is_valid() {
    let long = "a".repeat(128);
    let spec = format!("[tasks.{long}]\ncmd = \"true\"\n");
    let dir = tempfile::tempdir().unwrap();
    let output = run_spec(dir.path(), &spec, &[]);

    assert!(output.status.success(), "stderr: {}", stderr(&output));
}

#[test]
fn alias_too_long_exits_4() {
    let long = "a".repeat(129);
    let spec = format!("[tasks.a]\nalias = \"{long}\"\n");
    let dir = tempfile::tempdir().unwrap();
    let output = run_spec(dir.path(), &spec, &[]);

    assert_eq!(output.status.code(), Some(4));
    assert!(stderr(&output).contains("invalid alias"));
}

#[test]
fn name_with_glob_metacharacter_exits_4() {
    let spec = "[tasks.\"a*b\"]\ncmd = \"true\"\n";
    let dir = tempfile::tempdir().unwrap();
    let output = run_spec(dir.path(), spec, &[]);

    assert_eq!(output.status.code(), Some(4));
    assert!(stderr(&output).contains("glob metacharacter '*'"));
}

#[test]
fn alias_with_question_mark_exits_4() {
    let spec = r#"
[tasks.a]
alias = "x?y"
"#;
    let dir = tempfile::tempdir().unwrap();
    let output = run_spec(dir.path(), spec, &[]);

    assert_eq!(output.status.code(), Some(4));
    assert!(stderr(&output).contains("glob metacharacter '?'"));
}

#[test]
fn name_with_newline_exits_4() {
    let spec = "[tasks.a]\nalias = \"x\\ny\"\n";
    let dir = tempfile::tempdir().unwrap();
    let output = run_spec(dir.path(), spec, &[]);

    assert_eq!(output.status.code(), Some(4));
    assert!(stderr(&output).contains("control character"));
}

#[test]
fn validation_reports_multiple_problems() {
    let spec = r#"
[tasks.a]
alias = "x"

[tasks.b]
alias = "x"

[tasks.c]
dependencies = ["missing"]
"#;
    let dir = tempfile::tempdir().unwrap();
    let output = run_spec(dir.path(), spec, &[]);

    assert_eq!(output.status.code(), Some(4));
    let stderr = stderr(&output);
    assert!(stderr.contains("duplicate alias 'x'"));
    assert!(stderr.contains("unknown task or alias 'missing'"));
}

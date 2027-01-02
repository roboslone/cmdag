use std::fs;
use std::path::{Path, PathBuf};

use assert_cmd::Command;

fn bin() -> Command {
    Command::cargo_bin("cmdag").expect("cmdag binary")
}

fn write_spec(dir: &Path, name: &str, content: &str) -> PathBuf {
    let path = dir.join(name);
    fs::write(&path, content).expect("write spec");
    path
}

#[test]
fn help_exits_zero_and_shows_usage() {
    let output = bin().arg("--help").output().expect("run");

    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("Usage: cmdag [OPTIONS] [PATTERN]..."),
        "stdout: {stdout}"
    );
    assert!(stdout.contains("--spec"), "stdout: {stdout}");
    assert!(stdout.contains("--ui"), "stdout: {stdout}");
    assert!(stdout.contains("--concurrency"), "stdout: {stdout}");
}

#[test]
fn version_exits_zero() {
    let output = bin().arg("--version").output().expect("run");

    assert!(output.status.success());
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).trim(),
        format!("cmdag {}", env!("CARGO_PKG_VERSION"))
    );
}

#[test]
fn unknown_option_exits_4() {
    let output = bin().arg("--bogus").output().expect("run");

    assert_eq!(output.status.code(), Some(4));
    assert!(String::from_utf8_lossy(&output.stderr).contains("unknown option"));
}

#[test]
fn invalid_ui_value_exits_4() {
    let output = bin().arg("--ui").arg("fancy").output().expect("run");

    assert_eq!(output.status.code(), Some(4));
    assert!(String::from_utf8_lossy(&output.stderr).contains("--ui"));
}

#[test]
fn removed_plain_ui_is_rejected() {
    let output = bin().arg("--ui").arg("plain").output().expect("run");
    let stderr = String::from_utf8_lossy(&output.stderr);

    assert_eq!(output.status.code(), Some(4));
    assert!(
        stderr.contains("plain was removed") && stderr.contains("json"),
        "stderr: {stderr}"
    );
}

#[test]
fn spec_plain_ui_is_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let spec = write_spec(
        dir.path(),
        "tasks.toml",
        "[options]\nui = \"plain\"\n\n[tasks.hello]\ncmd = \"echo hi\"\n",
    );
    let output = bin()
        .arg("--spec")
        .arg(&spec)
        .arg("hello")
        .output()
        .expect("run");
    let stderr = String::from_utf8_lossy(&output.stderr);

    assert_eq!(output.status.code(), Some(4));
    assert!(
        stderr.contains("plain was removed") && stderr.contains("json"),
        "stderr: {stderr}"
    );
}

#[test]
fn invalid_boolean_exits_4() {
    let output = bin().arg("--show-tree").arg("yes").output().expect("run");

    assert_eq!(output.status.code(), Some(4));
}

#[test]
fn negative_concurrency_exits_4() {
    let output = bin().arg("--concurrency").arg("-1").output().expect("run");

    assert_eq!(output.status.code(), Some(4));
}

#[test]
fn missing_option_value_exits_4() {
    let output = bin().arg("--log-dir").output().expect("run");

    assert_eq!(output.status.code(), Some(4));
}

#[test]
fn missing_spec_exits_3() {
    let dir = tempfile::tempdir().unwrap();
    let output = bin()
        .current_dir(dir.path())
        .arg("--spec")
        .arg("does-not-exist.toml")
        .output()
        .expect("run");

    assert_eq!(output.status.code(), Some(3));
    assert!(!String::from_utf8_lossy(&output.stderr).is_empty());
}

#[test]
fn invalid_toml_exits_4() {
    let dir = tempfile::tempdir().unwrap();
    write_spec(dir.path(), "tasks.toml", "this is not toml [[[");

    let output = bin()
        .current_dir(dir.path())
        .arg("--spec")
        .arg("tasks.toml")
        .output()
        .expect("run");

    assert_eq!(output.status.code(), Some(4));
}

#[test]
fn unknown_toml_key_exits_4() {
    let dir = tempfile::tempdir().unwrap();
    write_spec(
        dir.path(),
        "tasks.toml",
        "[options]\nbogus = 1\n\n[tasks.a]\ncmd = \"true\"\n",
    );

    let output = bin()
        .current_dir(dir.path())
        .arg("--spec")
        .arg("tasks.toml")
        .output()
        .expect("run");

    assert_eq!(output.status.code(), Some(4));
}

#[test]
fn progress_flag_accepts_true_and_false() {
    let dir = tempfile::tempdir().unwrap();
    write_spec(dir.path(), "tasks.toml", "[tasks.a]\ncmd = \"true\"\n");

    for value in ["true", "false"] {
        let output = bin()
            .current_dir(dir.path())
            .arg("--spec")
            .arg("tasks.toml")
            .arg("--ui")
            .arg("json")
            .arg("--progress")
            .arg(value)
            .output()
            .expect("run");
        assert!(
            output.status.success(),
            "{value}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

#[test]
fn invalid_progress_exits_4() {
    let dir = tempfile::tempdir().unwrap();
    write_spec(dir.path(), "tasks.toml", "[tasks.a]\ncmd = \"true\"\n");

    let output = bin()
        .current_dir(dir.path())
        .arg("--spec")
        .arg("tasks.toml")
        .arg("--progress")
        .arg("maybe")
        .output()
        .expect("run");

    assert_eq!(output.status.code(), Some(4));
}

#[test]
fn spec_path_is_directory_exits_4() {
    let dir = tempfile::tempdir().unwrap();
    let output = bin().arg("--spec").arg(dir.path()).output().expect("run");

    assert_eq!(output.status.code(), Some(4));
}

#[test]
fn spec_directory_with_toml_sibling_exits_4() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join("dev")).unwrap();
    write_spec(dir.path(), "dev.toml", "[tasks.a]\ncmd = \"true\"\n");

    let output = bin()
        .arg("--dir")
        .arg(dir.path())
        .arg("--spec")
        .arg("dev")
        .output()
        .expect("run");

    assert_eq!(output.status.code(), Some(4));
}

#[test]
fn lists_tasks_alphabetically_with_descriptions() {
    let dir = tempfile::tempdir().unwrap();
    write_spec(
        dir.path(),
        "tasks.toml",
        r#"
[tasks.zeta]
desc = "last"

[tasks.alpha]
desc = "first"

[tasks.middle]
cmd = "true"
"#,
    );

    let spec = std::fs::canonicalize(dir.path().join("tasks.toml")).unwrap();

    let output = bin()
        .current_dir(dir.path())
        .arg("--spec")
        .arg(&spec)
        .output()
        .expect("run");

    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    // The explicit spec is canonical, so the header and expectation match
    // even though macOS exposes /var as a symlink to /private/var.
    let expected = format!(
        "Spec: {}\nAvailable tasks:\n    alpha: first\n    middle\n    zeta: last\n",
        spec.display()
    );
    assert_eq!(stdout, expected);
}

#[test]
fn relative_spec_path_is_printed_as_given() {
    let dir = tempfile::tempdir().unwrap();
    write_spec(dir.path(), "tasks.toml", "[tasks.a]\ncmd = \"true\"\n");

    let output = bin()
        .current_dir(dir.path())
        .arg("--spec")
        .arg("tasks.toml")
        .output()
        .expect("run");

    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("Spec: tasks.toml\n"), "stdout: {stdout}");
}

#[test]
fn no_patterns_do_not_execute_commands() {
    let dir = tempfile::tempdir().unwrap();
    write_spec(
        dir.path(),
        "tasks.toml",
        "[tasks.a]\ncmd = \"touch marker\"\n",
    );

    let output = bin()
        .current_dir(dir.path())
        .arg("--spec")
        .arg("tasks.toml")
        .output()
        .expect("run");

    assert!(output.status.success());
    assert!(!dir.path().join("marker").exists());
}

#[test]
fn discovers_spec_in_current_dir() {
    let dir = tempfile::tempdir().unwrap();
    write_spec(dir.path(), "tasks.toml", "[tasks.a]\ndesc = \"A\"\n");

    let output = bin().current_dir(dir.path()).output().expect("run");

    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("Spec:"));
    assert!(stdout.contains("    a: A"));
}

#[test]
fn dir_option_selects_spec_relative_to_it_and_sets_task_cwd() {
    let root = tempfile::tempdir().unwrap();
    let base = root.path().join("provision");
    fs::create_dir_all(&base).unwrap();
    write_spec(&base, "dev.toml", "[tasks.dev]\ncmd = \"pwd > pwd.txt\"\n");
    let cwd = root.path().join("cwd");
    fs::create_dir_all(&cwd).unwrap();
    write_spec(&cwd, "tasks.toml", "[tasks.decoy]\ncmd = \"echo decoy\"\n");

    let output = bin()
        .current_dir(&cwd)
        .arg("--dir")
        .arg(&base)
        .arg("--spec")
        .arg("dev")
        .arg("dev")
        .output()
        .expect("run");

    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let pwd = fs::read_to_string(base.join("pwd.txt")).expect("task cwd should be --dir");
    assert_eq!(
        pwd.trim(),
        base.canonicalize().unwrap().display().to_string()
    );
    assert!(
        !cwd.join("pwd.txt").exists(),
        "cwd decoy spec should not be used"
    );
}

#[test]
fn dir_option_sets_task_cwd_and_relative_dir_is_cwd_relative() {
    let root = tempfile::tempdir().unwrap();
    let specs = root.path().join("specs");
    fs::create_dir_all(&specs).unwrap();
    write_spec(&specs, "dev.toml", "[tasks.dev]\ncmd = \"pwd > pwd.txt\"\n");
    let work = root.path().join("work");
    fs::create_dir_all(&work).unwrap();
    let sub = work.join("sub");
    fs::create_dir_all(&sub).unwrap();

    let output = bin()
        .current_dir(&work)
        .arg("--dir")
        .arg("sub")
        .arg("--spec")
        .arg(specs.join("dev.toml"))
        .arg("dev")
        .output()
        .expect("run");

    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let pwd =
        fs::read_to_string(sub.join("pwd.txt")).expect("relative --dir should be cwd-relative");
    assert_eq!(
        pwd.trim(),
        sub.canonicalize().unwrap().display().to_string()
    );
    assert!(
        !specs.join("pwd.txt").exists(),
        "spec directory should not be the task cwd"
    );
}

#[test]
fn dir_option_overrides_spec_global_dir() {
    let root = tempfile::tempdir().unwrap();
    let specs = root.path().join("specs");
    fs::create_dir_all(&specs).unwrap();
    write_spec(
        &specs,
        "dev.toml",
        "[options]\ndir = \"spec-sub\"\n\n[tasks.dev]\ncmd = \"pwd > pwd.txt\"\n",
    );
    let work = root.path().join("work");
    fs::create_dir_all(&work).unwrap();
    let sub = work.join("sub");
    fs::create_dir_all(&sub).unwrap();

    let output = bin()
        .current_dir(&work)
        .arg("--dir")
        .arg("sub")
        .arg("--spec")
        .arg(specs.join("dev.toml"))
        .arg("dev")
        .output()
        .expect("run");

    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let pwd = fs::read_to_string(sub.join("pwd.txt")).expect("CLI --dir should override spec dir");
    assert_eq!(
        pwd.trim(),
        sub.canonicalize().unwrap().display().to_string()
    );
    assert!(
        !specs.join("spec-sub").join("pwd.txt").exists(),
        "spec global dir should not win over CLI --dir"
    );
}

#[test]
fn dir_option_defaults_spec_to_tasks_toml_in_dir() {
    let root = tempfile::tempdir().unwrap();
    let base = root.path().join("base");
    fs::create_dir_all(&base).unwrap();
    write_spec(
        &base,
        "tasks.toml",
        "[tasks.from-dir]\ndesc = \"from dir\"\n",
    );
    let cwd = root.path().join("cwd");
    fs::create_dir_all(&cwd).unwrap();
    write_spec(
        &cwd,
        "tasks.toml",
        "[tasks.from-cwd]\ndesc = \"from cwd\"\n",
    );

    let output = bin()
        .current_dir(&cwd)
        .arg("--dir")
        .arg(&base)
        .output()
        .expect("run");

    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("from-dir"), "stdout: {stdout}");
    assert!(!stdout.contains("from-cwd"), "stdout: {stdout}");
}

#[test]
fn explicit_spec_with_toml_extension_uses_dir() {
    let root = tempfile::tempdir().unwrap();
    let base = root.path().join("base");
    fs::create_dir_all(&base).unwrap();
    write_spec(&base, "dev.toml", "[tasks.dev]\ndesc = \"dev\"\n");

    let output = bin()
        .current_dir(root.path())
        .arg("--dir")
        .arg(&base)
        .arg("--spec")
        .arg("dev.toml")
        .output()
        .expect("run");

    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("dev: dev"), "stdout: {stdout}");
}

#[test]
fn dir_option_with_relative_spec_and_dir() {
    let root = tempfile::tempdir().unwrap();
    let work = root.path().join("work");
    let sub = work.join("sub");
    fs::create_dir_all(&sub).unwrap();
    write_spec(&sub, "dev.toml", "[tasks.dev]\ncmd = \"pwd > pwd.txt\"\n");

    let output = bin()
        .current_dir(&work)
        .arg("--dir")
        .arg("sub")
        .arg("--spec")
        .arg("dev")
        .arg("dev")
        .output()
        .expect("run");

    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let pwd = fs::read_to_string(sub.join("pwd.txt")).expect("spec and cwd should be under --dir");
    assert_eq!(
        pwd.trim(),
        sub.canonicalize().unwrap().display().to_string()
    );
    assert!(
        !work.join("pwd.txt").exists(),
        "cwd should not be the spec root"
    );
}

#[test]
fn missing_relative_spec_reports_dir() {
    let root = tempfile::tempdir().unwrap();
    let base = root.path().join("base");
    fs::create_dir_all(&base).unwrap();
    let cwd = root.path().join("cwd");
    fs::create_dir_all(&cwd).unwrap();
    write_spec(&cwd, "tasks.toml", "[tasks.decoy]\ncmd = \"true\"\n");

    let output = bin()
        .current_dir(&cwd)
        .arg("--dir")
        .arg(&base)
        .arg("--spec")
        .arg("nope")
        .output()
        .expect("run");

    assert_eq!(output.status.code(), Some(3));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("nope.toml"), "stderr: {stderr}");
    assert!(stderr.contains("base"), "stderr: {stderr}");
}

#[test]
fn discovery_ignores_home_dotfiles_and_parents() {
    let root = tempfile::tempdir().unwrap();
    let home = root.path().join("home");
    fs::create_dir_all(home.join(".config/cmdag")).unwrap();
    fs::create_dir_all(home.join(".config/dotfiles/cmdag")).unwrap();
    write_spec(
        &home,
        ".config/cmdag/tasks.toml",
        "[tasks.from-home]\ndesc = \"home\"\n",
    );
    write_spec(
        &home,
        ".config/dotfiles/cmdag/tasks.toml",
        "[tasks.from-dotfiles]\ndesc = \"dotfiles\"\n",
    );
    let upward = root.path().join("upward");
    fs::create_dir_all(upward.join("a/b")).unwrap();
    write_spec(
        &upward,
        "tasks.toml",
        "[tasks.from-parent]\ndesc = \"parent\"\n",
    );

    let output = bin()
        .current_dir(upward.join("a/b"))
        .env("HOME", &home)
        .output()
        .expect("run");

    assert_eq!(
        output.status.code(),
        Some(3),
        "home/dotfiles/parent specs should not be discovered: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn missing_spec_everywhere_exits_3() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    fs::create_dir_all(&home).unwrap();
    let nested = dir.path().join("x").join("y");
    fs::create_dir_all(&nested).unwrap();

    let output = bin()
        .current_dir(&nested)
        .env("HOME", &home)
        .output()
        .expect("run");

    assert_eq!(output.status.code(), Some(3));
}

#[test]
fn spec_without_tasks_lists_header_only() {
    let dir = tempfile::tempdir().unwrap();
    write_spec(dir.path(), "tasks.toml", "[options]\n");

    let output = bin()
        .current_dir(dir.path())
        .arg("--spec")
        .arg("tasks.toml")
        .output()
        .expect("run");

    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("Available tasks:"));
    assert!(!stdout.contains("    "));
}

#[test]
fn spec_with_empty_task_is_valid() {
    let dir = tempfile::tempdir().unwrap();
    write_spec(dir.path(), "tasks.toml", "[tasks.empty]\n");

    let output = bin()
        .current_dir(dir.path())
        .arg("--spec")
        .arg("tasks.toml")
        .output()
        .expect("run");

    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("    empty\n"));
}

#[test]
fn explicit_spec_skips_discovery() {
    let dir = tempfile::tempdir().unwrap();
    // Decoy specs in cwd and a parent that discovery would otherwise find.
    write_spec(
        dir.path(),
        "tasks.toml",
        "[tasks.from-cwd]\ndesc = \"cwd\"\n",
    );
    let nested = dir.path().join("a").join("b");
    fs::create_dir_all(&nested).unwrap();
    let explicit_dir = dir.path().join("explicit");
    fs::create_dir_all(&explicit_dir).unwrap();
    let explicit = write_spec(
        &explicit_dir,
        "tasks.toml",
        "[tasks.from-explicit]\ndesc = \"explicit\"\n",
    );
    let home = dir.path().join("home");
    fs::create_dir_all(&home).unwrap();

    let output = bin()
        .current_dir(&nested)
        .env("HOME", &home)
        .arg("--spec")
        .arg(&explicit)
        .output()
        .expect("run");

    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("from-explicit: explicit"),
        "stdout: {stdout}"
    );
    assert!(!stdout.contains("from-cwd"), "stdout: {stdout}");
}

use assert_cmd::Command;
use std::fs;
use tempfile::TempDir;

#[test]
fn plain_summary_omits_empty_output_label() {
    let dir = TempDir::new().unwrap();
    let spec = dir.path().join("tasks.toml");
    fs::write(
        &spec,
        "[options]\nshow-tree = true\n\n[tasks.fail]\ncmd = [\"exit 3\"]\n",
    )
    .unwrap();

    let output = Command::cargo_bin("cmdag")
        .expect("cmdag binary")
        .arg("--spec")
        .arg(&spec)
        .arg("--ui")
        .arg("plain")
        .arg("--log-dir")
        .arg(dir.path().join("logs"))
        .arg("fail")
        .output()
        .expect("run cmdag");

    assert_eq!(output.status.code(), Some(1));
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("Code: 3"), "{stdout}");
    assert!(
        !stdout.contains("Output:"),
        "empty output should not render a label: {stdout}"
    );
}

#[test]
fn plain_summary_tree_shows_completed_commands_and_compact_fail_block() {
    let dir = TempDir::new().unwrap();
    let spec = dir.path().join("tasks.toml");
    fs::write(
        &spec,
        "[options]\nshow-tree = true\n\n[tasks.ok]\ncmd = [\"echo ok-one\", \"echo ok-two\"]\n\n[tasks.bad]\ncmd = [\"echo bad-one\", \"echo bad-two; exit 3\"]\n",
    )
    .unwrap();

    let output = Command::cargo_bin("cmdag")
        .expect("cmdag binary")
        .arg("--spec")
        .arg(&spec)
        .arg("--ui")
        .arg("plain")
        .arg("--log-dir")
        .arg(dir.path().join("logs"))
        .arg("*")
        .output()
        .expect("run cmdag");

    assert_eq!(
        output.status.code(),
        Some(1),
        "stdout:\n{}",
        String::from_utf8_lossy(&output.stdout)
    );

    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("ok-one") && stdout.contains("ok-two"),
        "completed commands of a successful task missing:\n{stdout}"
    );
    assert!(
        stdout.contains("bad-one") && stdout.contains("bad-two"),
        "fail block commands missing:\n{stdout}"
    );

    let command_line = stdout
        .lines()
        .find(|line| line.trim().starts_with("Command:"))
        .expect("Command: line");
    assert!(
        command_line.starts_with("    "),
        "Command indent: {command_line:?}"
    );
    assert!(
        !command_line.starts_with("        "),
        "Command indent too deep: {command_line:?}"
    );

    let output_label_index = stdout
        .lines()
        .position(|line| line.trim() == "Output:")
        .expect("Output: line");
    let output_label = stdout.lines().nth(output_label_index).expect("label");
    assert!(
        output_label.starts_with("    "),
        "Output indent: {output_label:?}"
    );

    let output_line = stdout
        .lines()
        .skip(output_label_index + 1)
        .find(|line| line.contains("bad-two"))
        .expect("failing command output");
    assert!(
        output_line.starts_with("        "),
        "output indent: {output_line:?}"
    );
}

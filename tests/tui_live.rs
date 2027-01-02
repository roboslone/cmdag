use std::fs;
use std::io::Read;
use std::io::Write;
use std::mem::ManuallyDrop;
use std::os::unix::io::AsRawFd;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use pty::fork::{Fork, Master};
use tempfile::TempDir;

struct TuiSession {
    child_pid: i32,
    master: Master,
    output: Arc<Mutex<Vec<u8>>>,
    reader: Option<thread::JoinHandle<()>>,
    cols: u16,
    rows: u16,
}

impl TuiSession {
    fn spawn(spec: &Path, log_dir: &Path, task: &str) -> Self {
        Self::spawn_inner(
            spec,
            log_dir,
            Some(task),
            100,
            30,
            false,
            false,
            None,
            false,
            None,
            false,
        )
    }

    fn spawn_show_tree(spec: &Path, log_dir: &Path, task: &str) -> Self {
        Self::spawn_inner(
            spec,
            log_dir,
            Some(task),
            100,
            30,
            false,
            true,
            None,
            false,
            None,
            false,
        )
    }

    fn spawn_prelude(spec: &Path, log_dir: &Path, task: &str, prelude: &str) -> Self {
        Self::spawn_inner(
            spec,
            log_dir,
            Some(task),
            100,
            30,
            false,
            false,
            Some(prelude),
            false,
            None,
            false,
        )
    }

    fn spawn_alternate(spec: &Path, log_dir: &Path, task: &str) -> Self {
        Self::spawn_inner(
            spec,
            log_dir,
            Some(task),
            100,
            30,
            false,
            false,
            None,
            true,
            None,
            false,
        )
    }

    fn spawn_size(spec: &Path, log_dir: &Path, task: Option<&str>, cols: u16, rows: u16) -> Self {
        Self::spawn_inner(
            spec, log_dir, task, cols, rows, false, false, None, false, None, false,
        )
    }

    fn spawn_serial(spec: &Path, log_dir: &Path) -> Self {
        Self::spawn_inner(
            spec,
            log_dir,
            Some("*"),
            100,
            10,
            true,
            false,
            None,
            false,
            None,
            false,
        )
    }

    fn spawn_serial_size(spec: &Path, log_dir: &Path, rows: u16) -> Self {
        Self::spawn_inner(
            spec,
            log_dir,
            Some("*"),
            100,
            rows,
            true,
            false,
            None,
            false,
            None,
            false,
        )
    }

    fn spawn_with_home(spec: &Path, log_dir: &Path, task: &str, home: &Path) -> Self {
        Self::spawn_inner(
            spec,
            log_dir,
            Some(task),
            100,
            30,
            false,
            false,
            None,
            false,
            Some(home),
            false,
        )
    }

    fn spawn_progress(spec: &Path, log_dir: &Path, task: &str, progress: bool) -> Self {
        Self::spawn_inner(
            spec,
            log_dir,
            Some(task),
            100,
            30,
            false,
            false,
            None,
            false,
            None,
            progress,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn spawn_inner(
        spec: &Path,
        log_dir: &Path,
        task: Option<&str>,
        cols: u16,
        rows: u16,
        serial: bool,
        cli_show_tree: bool,
        prelude: Option<&str>,
        alternate_screen: bool,
        home: Option<&Path>,
        progress: bool,
    ) -> Self {
        let mut args = vec![
            env!("CARGO_BIN_EXE_cmdag").to_string(),
            "--ui".to_string(),
            "tui".to_string(),
            "--spec".to_string(),
            spec.display().to_string(),
            "--log-dir".to_string(),
            log_dir.display().to_string(),
        ];
        if progress {
            args.push("--progress".to_string());
            args.push("true".to_string());
        }
        if cli_show_tree {
            args.push("--show-tree".to_string());
            args.push("true".to_string());
        }
        if serial {
            args.push("--concurrency".to_string());
            args.push("1".to_string());
        }
        if alternate_screen {
            args.push("--alternate-screen".to_string());
        }
        if let Some(task) = task {
            args.push(task.to_string());
        }

        // Leak the pty owner: the test process keeps the master fd open for
        // the duration of the run, and the OS closes it when it exits.
        let fork = ManuallyDrop::new(Fork::from_ptmx().expect("fork pty"));
        match &*fork {
            Fork::Child(slave) => {
                let window = libc::winsize {
                    ws_row: rows,
                    ws_col: cols,
                    ws_xpixel: 0,
                    ws_ypixel: 0,
                };
                unsafe { libc::ioctl(slave.as_raw_fd(), libc::TIOCSWINSZ, &window) };
                let mut cmd = match prelude {
                    Some(prelude) => {
                        let mut cmd = Command::new("/bin/sh");
                        cmd.arg("-c")
                            .arg(format!("{prelude}; exec \"$0\" \"$@\""))
                            .arg(args[0].clone())
                            .args(args[1..].iter().cloned());
                        cmd
                    }
                    None => {
                        let mut cmd = Command::new(args[0].clone());
                        cmd.args(args[1..].iter().cloned());
                        cmd
                    }
                };
                cmd.env("TERM", "xterm-256color");
                if let Some(home) = home {
                    cmd.env("HOME", home);
                }
                let _ = cmd.exec();
                std::process::exit(127);
            }
            Fork::Parent(pid, master) => {
                let pid = *pid;
                let master = *master;
                let output = Arc::new(Mutex::new(Vec::new()));
                let reader_output = Arc::clone(&output);
                let reader = thread::spawn(move || {
                    let mut master = master;
                    let mut buffer = [0u8; 8192];
                    let mut parser = vt100::Parser::new(rows, cols, 0);
                    // The inline UI asks the terminal for its cursor position
                    // (DSR, ESC[6n). Answer it from the virtual screen so the
                    // block anchors below the prelude output in tests.
                    let mut pending_dsr: Vec<u8> = Vec::new();
                    loop {
                        match master.read(&mut buffer) {
                            Ok(0) | Err(_) => break,
                            Ok(count) => {
                                let chunk = &buffer[..count];
                                parser.process(chunk);
                                pending_dsr.extend_from_slice(chunk);
                                if let Some(pos) = pending_dsr
                                    .windows(4)
                                    .position(|window| window == b"\x1b[6n")
                                {
                                    let (row, col) = parser.screen().cursor_position();
                                    let response = format!("\x1b[{};{}R", row + 1, col + 1);
                                    let _ = master.write_all(response.as_bytes());
                                    pending_dsr.drain(..=pos + 3);
                                }
                                if pending_dsr.len() > 32 {
                                    pending_dsr.drain(0..pending_dsr.len() - 32);
                                }
                                reader_output.lock().unwrap().extend_from_slice(chunk);
                            }
                        }
                    }
                });
                Self {
                    child_pid: pid,
                    master,
                    output,
                    reader: Some(reader),
                    cols,
                    rows,
                }
            }
        }
    }

    fn bytes(&self) -> Vec<u8> {
        self.output.lock().unwrap().clone()
    }

    fn alive(&mut self) -> bool {
        let mut status = 0;
        let result = unsafe { libc::waitpid(self.child_pid, &mut status, libc::WNOHANG) };
        result == 0
    }

    /// Current screen contents, parsed from the captured PTY output.
    fn screen(&self) -> String {
        let mut parser = vt100::Parser::new(self.rows, self.cols, 0);
        parser.process(&self.bytes());
        parser.screen().contents()
    }

    /// Wait until all needles appear on the screen while the child is running.
    fn wait_for_live(&mut self, needles: &[&[u8]], timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let needles: Vec<String> = needles
            .iter()
            .map(|needle| String::from_utf8_lossy(needle).into_owned())
            .collect();
        loop {
            let screen = self.screen();
            if self.alive() && needles.iter().all(|needle| screen.contains(needle)) {
                return true;
            }
            if !self.alive() || Instant::now() >= deadline {
                return false;
            }
            thread::sleep(Duration::from_millis(20));
        }
    }

    /// Wait until the predicate holds on the current screen.
    fn wait_for_screen(&mut self, predicate: impl Fn(&str) -> bool, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        loop {
            let screen = self.screen();
            if predicate(&screen) {
                return true;
            }
            if !self.alive() || Instant::now() >= deadline {
                return false;
            }
            thread::sleep(Duration::from_millis(20));
        }
    }

    fn wait_exit(&mut self, timeout: Duration) -> Option<i32> {
        let deadline = Instant::now() + timeout;
        loop {
            let mut status = 0;
            let result = unsafe { libc::waitpid(self.child_pid, &mut status, libc::WNOHANG) };
            if result == self.child_pid {
                if libc::WIFEXITED(status) {
                    return Some(libc::WEXITSTATUS(status));
                }
                return None;
            }
            if Instant::now() >= deadline {
                return None;
            }
            thread::sleep(Duration::from_millis(20));
        }
    }

    fn resize(&mut self, cols: u16, rows: u16) {
        let window = libc::winsize {
            ws_row: rows,
            ws_col: cols,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        unsafe {
            libc::ioctl(self.master.as_raw_fd(), libc::TIOCSWINSZ, &window);
            libc::kill(self.child_pid, libc::SIGWINCH);
        }
    }

    fn send_bytes(&mut self, bytes: &[u8]) {
        self.master.write_all(bytes).expect("write to pty");
    }

    /// True when the PTY line discipline is back in canonical/echoed mode
    /// (raw mode disabled). Used to prove signal cleanup restored the tty.
    fn terminal_restored(&self) -> bool {
        let mut tattr: libc::termios = unsafe { std::mem::zeroed() };
        if unsafe { libc::tcgetattr(self.master.as_raw_fd(), &mut tattr) } != 0 {
            return false;
        }
        let flags = libc::ICANON | libc::ECHO | libc::ISIG;
        tattr.c_lflag & flags == flags
    }
}

impl Drop for TuiSession {
    fn drop(&mut self) {
        unsafe {
            libc::kill(self.child_pid, libc::SIGKILL);
            let mut status = 0;
            libc::waitpid(self.child_pid, &mut status, 0);
        }
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
    }
}

fn write_spec(dir: &TempDir, body: &str) -> PathBuf {
    let path = dir.path().join("tasks.toml");
    fs::write(&path, body).expect("write spec");
    path
}

fn dump(session: &TuiSession) -> String {
    String::from_utf8_lossy(&session.bytes()).replace("\r\n", "\n")
}

fn logs_contain(dir: &Path, needle: &str) -> bool {
    fn walk(dir: &Path, needle: &str, found: &mut bool) {
        if *found {
            return;
        }
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, needle, found);
            } else if path.extension().is_some_and(|ext| ext == "log")
                && fs::read_to_string(&path)
                    .map(|text| text.contains(needle))
                    .unwrap_or(false)
            {
                *found = true;
            }
        }
    }
    let mut found = false;
    walk(dir, needle, &mut found);
    found
}

#[test]
fn tui_live_eight_dot_spinner_animates() {
    let dir = TempDir::new().unwrap();
    let spec = write_spec(&dir, "[tasks.slow]\ncmd = \"sleep 5\"\n");
    let mut session = TuiSession::spawn(&spec, &dir.path().join("logs"), "slow");
    assert!(
        session.wait_for_live(&[b"slow"], Duration::from_secs(5)),
        "no live frame:\n{}",
        dump(&session)
    );
    let frames: Vec<char> = "⣾⣷⣯⣟⡿⢿⣽⣻".chars().collect();
    let start = Instant::now();
    let mut glyphs: Vec<char> = Vec::new();
    while start.elapsed() < Duration::from_secs(2) {
        let screen = session.screen();
        for ch in screen.chars() {
            if frames.contains(&ch) && !glyphs.contains(&ch) {
                glyphs.push(ch);
            }
        }
        if glyphs.len() > 1 {
            break;
        }
        thread::sleep(Duration::from_millis(100));
    }
    session.send_bytes(b"\x03");
    thread::sleep(Duration::from_millis(200));
    assert!(glyphs.len() > 1, "spinner stayed on one frame: {glyphs:?}");
}

#[test]
fn tui_live_header_shows_counters() {
    let dir = TempDir::new().unwrap();
    let spec = write_spec(
        &dir,
        "[options]\nshow-tree = false\nshow-output = false\n\n[tasks.fast]\ncmd = \"true\"\n\n[tasks.slow]\ndependencies = [\"fast\"]\ncmd = [\"true\", \"sleep 3\"]\n",
    );
    let mut session = TuiSession::spawn(&spec, &dir.path().join("logs"), "slow");
    // fast has one command and slow has two: after fast and slow's first
    // command the command-based header is 2/3 (task-based would show 1/2).
    assert!(
        session.wait_for_live(&[b"slow", b"[2/3]"], Duration::from_secs(5)),
        "header counters missing:\n{}",
        dump(&session)
    );
    session.send_bytes(b"\x03");
    thread::sleep(Duration::from_millis(200));
}

#[test]
fn tui_live_tree_shows_running_command_and_partial_output() {
    let dir = TempDir::new().unwrap();
    let spec = write_spec(
        &dir,
        "[options]\nshow-tree = true\nshow-output = true\n\n[tasks.work]\ncmd = [\"for i in 1 2 3 4 5; do echo line$i; sleep 0.3; done; sleep 2\"]\n",
    );
    let mut session = TuiSession::spawn(&spec, &dir.path().join("logs"), "work");

    assert!(
        session.wait_for_live(&[b"for i in", b"line3"], Duration::from_secs(8)),
        "live frame not seen:\n{}",
        dump(&session)
    );
    assert_eq!(session.wait_exit(Duration::from_secs(10)), Some(0));
}

#[test]
fn tui_live_non_tree_shows_running_command_and_partial_output() {
    let dir = TempDir::new().unwrap();
    let spec = write_spec(
        &dir,
        "[options]\nshow-tree = false\nshow-output = true\n\n[tasks.work]\ncmd = [\"for i in 1 2 3 4 5; do echo line$i; sleep 0.3; done; sleep 2\"]\n",
    );
    let mut session = TuiSession::spawn(&spec, &dir.path().join("logs"), "work");

    assert!(
        session.wait_for_live(&[b"for i in", b"line3"], Duration::from_secs(8)),
        "live frame not seen:\n{}",
        dump(&session)
    );
    assert_eq!(session.wait_exit(Duration::from_secs(10)), Some(0));
}

#[test]
fn tui_commands_do_not_inherit_the_terminal_stdin() {
    let dir = TempDir::new().unwrap();
    let spec = write_spec(
        &dir,
        "[options]\nshow-tree = false\nshow-output = false\n\n[tasks.read]\ncmd = \"read -r x; echo GOT:$x\"\n",
    );
    let mut session = TuiSession::spawn(&spec, &dir.path().join("logs"), "read");

    assert_eq!(
        session.wait_exit(Duration::from_secs(5)),
        Some(0),
        "TUI should finish instead of blocking on inherited terminal stdin:\n{}",
        dump(&session)
    );
    assert!(
        logs_contain(&dir.path().join("logs"), "GOT:"),
        "command should read EOF from /dev/null and print GOT:\n{}",
        dump(&session)
    );
}

#[test]
fn tui_tree_shows_completed_commands_before_running() {
    let dir = TempDir::new().unwrap();
    let spec = write_spec(
        &dir,
        "[options]\nshow-tree = true\nshow-output = true\n\n[tasks.work]\ncmd = [\"echo first-done\", \"for i in 1 2 3 4 5; do echo second$i; sleep 0.3; done; sleep 1\"]\n",
    );
    let mut session = TuiSession::spawn(&spec, &dir.path().join("logs"), "work");

    assert!(
        session.wait_for_live(&[b"echo first-done", b"second2"], Duration::from_secs(8)),
        "completed command not visible before completion:\n{}",
        dump(&session)
    );
    assert_eq!(session.wait_exit(Duration::from_secs(10)), Some(0));
}

#[test]
fn tui_live_survives_resize() {
    let dir = TempDir::new().unwrap();
    let spec = write_spec(
        &dir,
        "[options]\nshow-tree = true\nshow-output = true\n\n[tasks.work]\ncmd = [\"for i in 1 2 3 4 5; do echo line$i; sleep 0.3; done; sleep 3\"]\n",
    );
    let mut session = TuiSession::spawn(&spec, &dir.path().join("logs"), "work");

    assert!(
        session.wait_for_live(&[b"for i in", b"line3"], Duration::from_secs(8)),
        "live frame not seen before resize:\n{}",
        dump(&session)
    );
    session.resize(60, 20);
    thread::sleep(Duration::from_millis(300));
    assert_eq!(session.wait_exit(Duration::from_secs(10)), Some(0));
}

#[test]
fn tui_live_narrow_terminal_truncates_lines() {
    let dir = TempDir::new().unwrap();
    let spec = write_spec(
        &dir,
        "[options]\nshow-tree = false\nshow-output = true\n\n[tasks.work]\ncmd = [\"echo LIVE-NARROW; yes a | head -c 200; echo; for i in 1 2 3; do echo line$i; sleep 0.3; done; sleep 1\"]\n",
    );
    let mut session = TuiSession::spawn_size(&spec, &dir.path().join("logs"), Some("work"), 40, 20);

    assert!(
        session.wait_for_live(&[b"LIVE-NARROW", b"line2"], Duration::from_secs(8)),
        "live frame not seen at 40 columns:\n{}",
        dump(&session)
    );
    assert_eq!(session.wait_exit(Duration::from_secs(10)), Some(0));
}

#[test]
fn tui_live_follows_running_task_in_small_viewport() {
    let dir = TempDir::new().unwrap();
    let mut body = String::from("[options]\nshow-tree = true\nshow-output = true\n\n");
    for i in 1..=11 {
        body.push_str(&format!("[tasks.t{i}]\ncmd = [\"sleep 0.05\"]\n\n"));
    }
    body.push_str("[tasks.t12]\ncmd = [\"echo slow-marker; sleep 3\"]\n");
    let spec = write_spec(&dir, &body);
    let mut session = TuiSession::spawn_serial(&spec, &dir.path().join("logs"));

    assert!(
        session.wait_for_live(&[b"slow-marker"], Duration::from_secs(10)),
        "running task not kept in view:\n{}",
        dump(&session)
    );
    assert_eq!(session.wait_exit(Duration::from_secs(10)), Some(0));
}

#[test]
fn tui_tree_shows_completed_commands_of_finished_tasks() {
    let dir = TempDir::new().unwrap();
    let spec = write_spec(
        &dir,
        "[options]\nshow-tree = true\nshow-output = true\n\n[tasks.first]\ncmd = [\"echo first-one\", \"echo first-two\"]\n\n[tasks.second]\ncmd = [\"echo second-live; sleep 3\"]\n",
    );
    let mut session = TuiSession::spawn(&spec, &dir.path().join("logs"), "*");

    assert!(
        session.wait_for_live(&[b"first-two", b"second-live"], Duration::from_secs(8)),
        "completed commands of a finished task not visible:\n{}",
        dump(&session)
    );
    assert_eq!(session.wait_exit(Duration::from_secs(10)), Some(0));
}

#[test]
fn tui_ctrl_c_interrupts_run_and_prints_summary() {
    // /tmp keeps the spec path short enough for the 100-column header on
    // macOS, where TempDir's default path under /var/folders is long.
    let dir = TempDir::new_in("/tmp").unwrap();
    let spec = write_spec(
        &dir,
        "[options]\nshow-tree = true\nshow-output = true\n\n[tasks.work]\ncmd = [\"echo start; sleep 10\"]\n",
    );
    let mut session = TuiSession::spawn(&spec, &dir.path().join("logs"), "work");

    assert!(
        session.wait_for_live(&[b"sleep 10"], Duration::from_secs(8)),
        "live frame not seen before Ctrl+C:\n{}",
        dump(&session)
    );
    session.send_bytes(b"\x03");
    let code = session.wait_exit(Duration::from_secs(5));
    assert_eq!(code, Some(1), "output:\n{}", dump(&session));
    assert!(
        dump(&session).contains("work"),
        "summary missing interrupted task:\n{}",
        dump(&session)
    );
    let output = dump(&session);
    assert!(
        !output.contains("\x1b[?1049h") && !output.contains("\x1b[?1049l"),
        "default TUI path switched screens:\n{output}"
    );
    assert!(
        output.contains("[0/1]"),
        "summary header counter missing after TUI exit:\n{output}"
    );
    assert!(
        output.contains(&spec.display().to_string()),
        "summary header spec path missing after TUI exit:\n{output}"
    );
    assert!(
        output.contains("Code: ") && output.contains("Log: "),
        "summary fail block missing after TUI exit:\n{output}"
    );
}

#[test]
fn tui_default_prints_failure_summary_in_primary_output() {
    let dir = TempDir::new().unwrap();
    let spec = write_spec(&dir, "[tasks.fail]\ncmd = \"echo nope; exit 3\"\n");
    let mut session = TuiSession::spawn(&spec, &dir.path().join("logs"), "fail");

    assert_eq!(session.wait_exit(Duration::from_secs(10)), Some(1));
    let output = dump(&session);
    assert!(
        !output.contains("\x1b[?1049h") && !output.contains("\x1b[?1049l"),
        "default TUI path switched screens:\n{output}"
    );
    assert!(
        output.contains("Code: 3") && output.contains("Log: "),
        "failure summary missing from primary output:\n{output}"
    );
}

#[test]
fn tui_alternate_screen_opt_in_still_switches_screens() {
    // /tmp keeps the spec path short enough for the 100-column header on
    // macOS, where TempDir's default path under /var/folders is long.
    let dir = TempDir::new_in("/tmp").unwrap();
    let spec = write_spec(&dir, "[tasks.work]\ncmd = \"sleep 2\"\n");
    let mut session = TuiSession::spawn_alternate(&spec, &dir.path().join("logs"), "work");

    assert_eq!(session.wait_exit(Duration::from_secs(10)), Some(0));
    let output = dump(&session);
    assert!(
        output.contains("\x1b[?1049h") && output.contains("\x1b[?1049l"),
        "alternate-screen opt-in did not switch screens:\n{output}"
    );
    let tail = output.rsplit("\x1b[?1049l").next().unwrap_or(&output);
    assert!(
        tail.contains("[1/1]") && tail.contains(&spec.display().to_string()),
        "summary missing after leaving the alternate screen:\n{tail}"
    );
}

#[test]
fn tui_toggle_output_keeps_failed_output_visible() {
    let dir = TempDir::new().unwrap();
    let spec = write_spec(
        &dir,
        "[options]\nshow-tree = true\nshow-output = false\n\n[tasks.work]\ncmd = [\"echo ok\", \"echo EXPECTED-FAIL-OUTPUT; exit 3\"]\n\n[tasks.hold]\ncmd = \"sleep 4\"\n",
    );
    let mut session = TuiSession::spawn(&spec, &dir.path().join("logs"), "*");

    // Let the failing task finish while hold keeps the process alive.
    assert!(
        session.wait_for_live(&[b"sleep 4"], Duration::from_secs(8)),
        "hold task not visible:\n{}",
        session.screen()
    );
    thread::sleep(Duration::from_millis(1000));
    // Leave follow so the failed task at the top is visible even though the
    // block height is fixed and live output is toggled off.
    session.send_bytes(b"\x1b[H");
    assert!(
        session.wait_for_live(&[b"EXPECTED-FAIL-OUTPUT"], Duration::from_secs(3)),
        "failed output not visible with show-output=false:\n{}",
        session.screen()
    );

    // Toggling live output on/off must not hide failed-command output.
    session.send_bytes(b"o");
    thread::sleep(Duration::from_millis(200));
    session.send_bytes(b"o");
    thread::sleep(Duration::from_millis(200));
    let screen = session.screen();
    assert!(
        screen.contains("EXPECTED-FAIL-OUTPUT"),
        "failed output disappeared after o/O toggle:\n{screen}"
    );

    session.send_bytes(b"\x03");
    let _ = session.wait_exit(Duration::from_secs(5));
}

#[test]
fn tui_sigterm_cleans_up_without_summary() {
    let dir = TempDir::new().unwrap();
    let spec = write_spec(
        &dir,
        "[options]\nshow-tree = true\nshow-output = true\n\n[tasks.work]\ncmd = [\"echo start; sleep 30 # SIG-CANARY\"]\n",
    );
    let mut session = TuiSession::spawn_prelude(
        &spec,
        &dir.path().join("logs"),
        "work",
        "printf 'PRIOR-CONTENT\\n'",
    );

    assert!(
        session.wait_for_live(&[b"SIG-CANARY"], Duration::from_secs(8)),
        "live frame not seen before SIGTERM:\n{}",
        dump(&session)
    );

    assert_eq!(
        unsafe { libc::kill(session.child_pid, libc::SIGTERM) },
        0,
        "send SIGTERM"
    );
    assert_eq!(
        session.wait_exit(Duration::from_secs(10)),
        Some(143),
        "SIGTERM should exit 143 without a summary:\n{}",
        dump(&session)
    );

    let screen = session.screen();
    assert!(
        screen.contains("PRIOR-CONTENT"),
        "prior content lost on SIGTERM:\n{screen}"
    );
    assert!(
        !screen.contains("SIG-CANARY"),
        "TUI block not cleared on SIGTERM:\n{screen}"
    );
    assert!(
        session.terminal_restored(),
        "terminal not restored (raw mode still enabled) after SIGTERM"
    );
}

#[test]
fn tui_summary_replaces_inline_block() {
    let dir = TempDir::new().unwrap();
    let spec = write_spec(
        &dir,
        "[options]\nshow-tree = true\nshow-output = true\n\n[tasks.work]\ncmd = [\"echo one; sleep 1; echo two; exit 3\"]\n",
    );
    let mut session = TuiSession::spawn(&spec, &dir.path().join("logs"), "work");

    assert!(
        session.wait_for_live(&[b"echo one"], Duration::from_secs(8)),
        "live frame not seen:\n{}",
        dump(&session)
    );
    assert_eq!(session.wait_exit(Duration::from_secs(10)), Some(1));

    let screen = session.screen();
    assert!(
        !["⣾", "⣷", "⣯", "⣟", "⡿", "⢿", "⣽", "⣻"]
            .iter()
            .any(|glyph| screen.contains(glyph)),
        "stale live block/spinner left after summary:\n{screen}"
    );
    assert!(
        screen.contains("Code: 3") && screen.contains("Log:"),
        "summary not in place of the block:\n{screen}"
    );
}

#[test]
fn tui_double_ctrl_c_exits_130() {
    let dir = TempDir::new().unwrap();
    let spec = write_spec(
            &dir,
            "[options]\nshow-tree = true\nshow-output = true\n\n[tasks.work]\ncmd = [\"sh -c 'trap \\\"\\\" INT; while true; do sleep 0.2; done'\"]\n",
        );
    let mut session = TuiSession::spawn(&spec, &dir.path().join("logs"), "work");

    assert!(
        session.wait_for_live(&[b"while true"], Duration::from_secs(8)),
        "live frame not seen before Ctrl+C:\\n{}",
        dump(&session)
    );
    session.send_bytes(b"\x03");
    // The first interrupt prints the summary and exits 1; send the second while
    // that shutdown is still in flight so it is counted as a double interrupt.
    thread::sleep(Duration::from_millis(20));
    session.send_bytes(b"\x03");
    assert_eq!(
        session.wait_exit(Duration::from_secs(5)),
        Some(130),
        "output:\\n{}",
        dump(&session)
    );
}

#[test]
fn tui_six_task_dag_screen_has_completed_commands_and_compact_indent() {
    let dir = TempDir::new().unwrap();
    let spec = six_task_spec(&dir);
    let mut session = TuiSession::spawn_serial(&spec, &dir.path().join("logs"));

    assert!(
        session.wait_for_live(&[b"t6-2"], Duration::from_secs(10)),
        "t6 did not reach its second command:\n{}",
        dump(&session)
    );
    thread::sleep(Duration::from_millis(300));
    let screen = screen_contents(&session.bytes(), 10, 100);

    assert!(
        screen.contains("echo t6-1") && screen.contains("echo t6-2"),
        "running task commands not on screen:\n{screen}"
    );

    let t6_line = screen
        .lines()
        .find(|line| !line.starts_with(' ') && line.contains(" t6 "))
        .expect("t6 task line");
    assert!(!t6_line.starts_with(' '), "task line indented: {t6_line:?}");

    for needle in ["echo t6-1", "echo t6-2"] {
        let line = screen
            .lines()
            .find(|line| line.contains(needle))
            .unwrap_or_else(|| panic!("{needle} missing from screen:\n{screen}"));
        assert!(
            line.starts_with("    ") && !line.starts_with("        "),
            "{needle} indent: {line:?}"
        );
    }
    assert!(!screen.contains('\t'), "tab in screen:\n{screen}");
}

#[test]
fn tui_six_task_small_screen_keeps_running_task_block() {
    let dir = TempDir::new().unwrap();
    let spec = six_task_spec(&dir);
    let mut session = TuiSession::spawn_serial_size(&spec, &dir.path().join("logs"), 8);

    assert!(
        session.wait_for_live(&[b"t6-2"], Duration::from_secs(10)),
        "t6 did not reach its second command:\n{}",
        dump(&session)
    );
    thread::sleep(Duration::from_millis(300));
    let screen = screen_contents(&session.bytes(), 8, 100);

    assert!(
        screen.contains("echo t6-1") && screen.contains("echo t6-2"),
        "running task block not visible at 8 rows:\n{screen}"
    );
    let t6_line = screen
        .lines()
        .find(|line| !line.starts_with(' ') && line.contains(" t6 "))
        .expect("t6 task line");
    assert!(!t6_line.starts_with(' '), "task line indented: {t6_line:?}");
}

fn six_task_spec(dir: &TempDir) -> PathBuf {
    let mut body = String::from("[options]\nshow-tree = true\nshow-output = true\n\n");
    for i in 1..=6 {
        let tail = if i == 6 { "; sleep 2" } else { "" };
        body.push_str(&format!(
            "[tasks.t{i}]\ncmd = [\"echo t{i}-1\", \"echo t{i}-2{tail}\"]\n\n"
        ));
    }
    write_spec(dir, &body)
}

#[test]
fn tui_toggle_tree_shows_completed_commands() {
    let dir = TempDir::new().unwrap();
    let spec = write_spec(
        &dir,
        "[options]\nshow-tree = false\nshow-output = true\n\n[tasks.work]\ncmd = [\"echo done\", \"sleep 5\"]\n",
    );
    let mut session = TuiSession::spawn(&spec, &dir.path().join("logs"), "work");

    assert!(
        session.wait_for_live(&[b"sleep 5"], Duration::from_secs(5)),
        "no live command:\n{}",
        dump(&session)
    );
    session.send_bytes(b"t");
    thread::sleep(Duration::from_millis(300));

    let screen = screen_contents(&session.bytes(), 30, 100);
    assert!(
        screen.contains("echo done") && screen.contains("sleep 5"),
        "toggle did not show the completed command:\n{screen}"
    );
    let line = screen
        .lines()
        .find(|line| line.contains("echo done"))
        .expect("completed command line");
    assert!(
        line.starts_with("    ") && !line.starts_with("        "),
        "completed command indent: {line:?}\n{screen}"
    );
    assert!(!screen.contains('\t'), "tab in screen:\n{screen}");
}

#[test]
fn tui_cli_show_tree_shows_completed_commands_of_running_task() {
    let dir = TempDir::new().unwrap();
    let spec = write_spec(
        &dir,
        "[options]\nshow-tree = false\nshow-output = true\n\n[tasks.work]\ncmd = [\"echo done\", \"sleep 5\"]\n",
    );
    let mut session = TuiSession::spawn_show_tree(&spec, &dir.path().join("logs"), "work");

    assert!(
        session.wait_for_live(&[b"sleep 5"], Duration::from_secs(8)),
        "live frame not seen before checking the tree:\n{}",
        dump(&session)
    );
    thread::sleep(Duration::from_millis(300));
    let screen = screen_contents(&session.bytes(), 30, 100);

    assert!(
        screen.contains("echo done") && screen.contains("sleep 5"),
        "CLI --show-tree did not show the running task's completed command:\n{screen}"
    );
}

#[test]
fn tui_running_task_completed_commands_visible_in_small_screen() {
    let dir = TempDir::new().unwrap();
    let spec = write_spec(
        &dir,
        "[options]\nshow-tree = true\nshow-output = true\n\n[tasks.work]\ncmd = [\"echo c1\", \"echo c2\", \"echo c3\", \"echo c4\", \"echo c5; sleep 5\"]\n",
    );
    let mut session =
        TuiSession::spawn_size(&spec, &dir.path().join("logs"), Some("work"), 100, 12);

    assert!(
        session.wait_for_live(&[b"c5"], Duration::from_secs(8)),
        "live frame not seen before checking completed commands:\n{}",
        dump(&session)
    );
    thread::sleep(Duration::from_millis(300));
    let screen = screen_contents(&session.bytes(), 12, 100);

    assert!(
        screen.contains("echo c1") && screen.contains("echo c5"),
        "running task completed commands not visible:\n{screen}"
    );
}

#[test]
fn tui_toggle_tree_shrink_clears_stale_rows() {
    let dir = TempDir::new().unwrap();
    let spec = write_spec(
        &dir,
        "[options]\nshow-tree = true\nshow-output = false\n\n[tasks.t13]\ncmd = [\"echo bottom-done\", \"sleep 5\"]\n",
    );
    let mut session = TuiSession::spawn(&spec, &dir.path().join("logs"), "*");

    // The tree block is 4 rows (header + task + 2 commands). The second
    // command is live, so the task counter is 1/2.
    assert!(
        session.wait_for_live(&[b"1/2", b"sleep 5"], Duration::from_secs(10)),
        "no live frame:\n{}",
        dump(&session)
    );
    thread::sleep(Duration::from_millis(300));

    let before = session.screen();
    assert!(
        before.contains("echo bottom-done") && before.matches("sleep 5").count() == 1,
        "unexpected pre-toggle screen:\n{before}"
    );

    session.send_bytes(b"t");

    // After the toggle the non-tree graph is 3 rows: header, task, live
    // command. The old 4th row (the previous live command) must be cleared.
    wait_for_tui_screen(&session, Duration::from_secs(3), |screen| {
        let non_empty: Vec<&str> = screen
            .lines()
            .filter(|line| !line.trim().is_empty())
            .collect();
        let sleep_count = screen.matches("sleep 5").count();
        sleep_count == 1
            && non_empty.len() == 3
            && non_empty.iter().any(|line| line.contains("t13"))
            && non_empty.iter().any(|line| line.contains("sleep 5"))
            && !non_empty
                .iter()
                .any(|line| line.contains("echo bottom-done"))
    });

    session.send_bytes(b"\x03");
    let _ = session.wait_exit(Duration::from_secs(5));
}

#[test]
fn tui_toggle_large_tree_shrink_clears_stale_rows() {
    let dir = TempDir::new().unwrap();
    let mut body = String::from("[options]\nshow-tree = true\nshow-output = false\n\n");
    for i in 1..=12 {
        body.push_str(&format!(
            "[tasks.t{i}]\ncmd = [\"echo t{i}-c1\", \"echo t{i}-c2\", \"echo t{i}-c3\"]\n\n"
        ));
    }
    body.push_str("[tasks.t13]\ncmd = [\"echo bottom-done\", \"sleep 300\"]\n");
    let spec = write_spec(&dir, &body);
    let mut session = TuiSession::spawn(&spec, &dir.path().join("logs"), "*");

    // 13-task tree is tall; t13 is last and still running its second
    // command. 12 tasks x 3 commands plus t13's first command = 37/38.
    assert!(
        session.wait_for_live(&[b"[37/38]", b"1/2", b"sleep 300"], Duration::from_secs(20)),
        "no live frame:\n{}",
        dump(&session)
    );
    thread::sleep(Duration::from_millis(300));

    let before = session.screen();
    assert!(
        before.contains("echo bottom-done") && before.matches("sleep 300").count() == 1,
        "unexpected pre-toggle screen:\n{before}"
    );

    session.send_bytes(b"t");

    // The non-tree graph is 15 rows (header + 13 tasks + one live command);
    // the old rows below it must be cleared and the old live line must be gone.
    wait_for_tui_screen(&session, Duration::from_secs(3), |screen| {
        let non_empty: Vec<&str> = screen
            .lines()
            .filter(|line| !line.trim().is_empty())
            .collect();
        let sleep_count = screen.matches("sleep 300").count();
        sleep_count == 1
            && non_empty.len() == 15
            && screen.contains("[37/38]")
            && non_empty.iter().any(|line| line.contains("t13"))
            && !non_empty
                .iter()
                .any(|line| line.contains("echo bottom-done"))
    });

    session.send_bytes(b"\x03");
    let _ = session.wait_exit(Duration::from_secs(5));
}

#[test]
fn tui_output_toggle_shrink_clears_stale_rows() {
    let dir = TempDir::new().unwrap();
    let spec = write_spec(
        &dir,
        "[options]\nshow-tree = true\nshow-output = true\n\n[tasks.work]\ncmd = [\"echo OUTPUT\\\"\\\"MARKER; sleep 5\"]\n",
    );
    let mut session = TuiSession::spawn(&spec, &dir.path().join("logs"), "work");

    assert!(
        session.wait_for_live(&[b"OUTPUTMARKER"], Duration::from_secs(10)),
        "no live output:\n{}",
        dump(&session)
    );
    thread::sleep(Duration::from_millis(300));

    let before = session.screen();
    assert!(
        before.contains("OUTPUTMARKER"),
        "output tail not visible before toggle:\n{before}"
    );

    // Turning output off shrinks the block by the reserved output tail; the
    // old output row below the new viewport must be cleared.
    session.send_bytes(b"o");

    wait_for_tui_screen(&session, Duration::from_secs(3), |screen| {
        let non_empty: Vec<&str> = screen
            .lines()
            .filter(|line| !line.trim().is_empty())
            .collect();
        !screen.contains("OUTPUTMARKER")
            && non_empty.len() == 3
            && non_empty.iter().any(|line| line.contains("work"))
    });

    session.send_bytes(b"\x03");
    let _ = session.wait_exit(Duration::from_secs(5));
}

#[test]
fn tui_runs_in_a_pty_with_tree_view() {
    let dir = TempDir::new().unwrap();
    let spec = write_spec(
        &dir,
        "[options]\nshow-tree = true\n\n[tasks.slow]\ncmd = \"sleep 1\"\n\n[tasks.second]\ndependencies = [\"slow\"]\ncmd = \"echo second\"\n",
    );
    let mut session = TuiSession::spawn_alternate(&spec, &dir.path().join("logs"), "second");

    assert_eq!(session.wait_exit(Duration::from_secs(10)), Some(0));
    let output = dump(&session);
    assert!(
        output.contains("\x1b[?1049h"),
        "TUI alternate screen not used:\n{output}"
    );
    assert!(output.contains("echo second"), "stdout: {output}");
}

#[test]
fn tui_propagates_failure_exit_code() {
    let dir = TempDir::new().unwrap();
    let spec = write_spec(&dir, "[tasks.fail]\ncmd = \"echo nope; exit 3\"\n");
    let mut session = TuiSession::spawn_alternate(&spec, &dir.path().join("logs"), "fail");

    assert_eq!(session.wait_exit(Duration::from_secs(10)), Some(1));
    let output = dump(&session);
    assert!(output.contains("Command:"), "stdout: {output}");
}

#[test]
fn tui_header_uses_tilde_for_home_spec() {
    let dir = TempDir::new().unwrap();
    let home = TempDir::new().unwrap();
    let spec = write_spec(&home, "[tasks.work]\ncmd = \"sleep 5\"\n");
    let mut session =
        TuiSession::spawn_with_home(&spec, &dir.path().join("logs"), "work", home.path());

    assert!(
        session.wait_for_live(&[b"work"], Duration::from_secs(10)),
        "no live frame:\n{}",
        dump(&session)
    );
    let screen = session.screen();
    assert!(
        screen.contains("~/tasks.toml"),
        "home spec not shown with tilde:\n{screen}"
    );
    assert!(
        !screen.contains(&spec.display().to_string()),
        "absolute home spec path still shown:\n{screen}"
    );

    session.send_bytes(b"\x03");
    let _ = session.wait_exit(Duration::from_secs(5));
}

#[test]
fn tui_progress_bar_enabled_and_hidden_by_default() {
    let dir = TempDir::new().unwrap();
    let spec = write_spec(
        &dir,
        "[tasks.done]\ncmd = \"echo done\"\n[tasks.work]\ncmd = \"sleep 10\"\n",
    );
    let log_dir = dir.path().join("logs");

    let mut session = TuiSession::spawn_progress(&spec, &log_dir, "*", true);
    assert!(
        session.wait_for_live(&[b"done", b"[1/2]"], Duration::from_secs(10)),
        "no live frame:\n{}",
        dump(&session)
    );
    let screen = session.screen();
    let lines: Vec<&str> = screen.lines().collect();
    let header_idx = lines
        .iter()
        .position(|line| line.trim_start().starts_with('['))
        .expect("header line");
    let bar = lines[header_idx + 1].trim_end();
    let bar_width = bar.chars().filter(|c| *c == '―').count();
    let timer_line = lines
        .iter()
        .find(|line| line.contains("0.0s") && !line.trim_start().starts_with('['))
        .expect("timer line");
    let timer_width = timer_line.trim_end().chars().count();
    // The bar must stop at the timer column (33 here), not the header display
    // width (45) or the full header width (123). The old assertion used the
    // header width, which encoded the bug this fix addresses.
    assert_eq!(
        bar_width, timer_width,
        "bar should stop at the timer column, not the header:\n{screen}"
    );
    assert!(
        bar.chars().all(|c| c == '―'),
        "bar should use the horizontal bar character:\n{bar:?}"
    );

    let raw_bytes = session.bytes();
    let raw = String::from_utf8_lossy(&raw_bytes);
    assert!(
        raw.contains("38;2;"),
        "gradient RGB colors missing from progress bar:\n{raw}"
    );
    assert!(
        raw.contains('―') && !raw.contains('█') && !raw.contains('░'),
        "progress bar should use the horizontal bar character, not blocks:\n{raw}"
    );

    session.send_bytes(b"\x03");
    let _ = session.wait_exit(Duration::from_secs(5));

    let mut default = TuiSession::spawn(&spec, &log_dir, "*");
    assert!(
        default.wait_for_live(&[b"done"], Duration::from_secs(10)),
        "no live frame:\n{}",
        dump(&default)
    );
    let screen = default.screen();
    let has_bar = screen.lines().any(|line| {
        let line = line.trim_end();
        !line.is_empty() && line.chars().all(|c| c == '―')
    });
    assert!(!has_bar, "progress bar shown by default:\n{screen}");

    default.send_bytes(b"\x03");
    let _ = default.wait_exit(Duration::from_secs(5));
}

#[test]
fn progress_bar_toggle_p_p_controls_live_and_summary() {
    let dir = TempDir::new().unwrap();
    let spec = write_spec(
        &dir,
        "[tasks.done]\ncmd = \"echo done\"\n[tasks.work]\ncmd = \"sleep 10\"\n",
    );
    let log_dir = dir.path().join("logs");
    let has_bar = |screen: &str| {
        screen.lines().any(|line| {
            let line = line.trim_end();
            !line.is_empty() && line.chars().all(|c| c == '―')
        })
    };
    let live_frame = |session: &mut TuiSession| {
        session.wait_for_live(&[b"done", b"[1/2]"], Duration::from_secs(10))
    };

    // p: live bar appears, and the summary includes it at exit.
    let mut session = TuiSession::spawn(&spec, &log_dir, "*");
    assert!(
        live_frame(&mut session),
        "no live frame:\n{}",
        dump(&session)
    );
    assert!(
        !session.wait_for_screen(|s| has_bar(s), Duration::from_secs(1)),
        "bar should be hidden by default:\n{}",
        dump(&session)
    );
    session.send_bytes(b"p");
    assert!(
        session.wait_for_screen(|s| has_bar(s), Duration::from_secs(5)),
        "bar did not appear after p:\n{}",
        dump(&session)
    );
    session.send_bytes(b"\x03");
    assert_eq!(session.wait_exit(Duration::from_secs(10)), Some(1));
    let screen = session.screen();
    assert!(
        has_bar(&screen),
        "summary should include the bar after p:\n{screen}"
    );

    // P (uppercase) toggles the same way, and the summary includes it.
    let mut session = TuiSession::spawn(&spec, &log_dir, "*");
    assert!(
        live_frame(&mut session),
        "no live frame:\n{}",
        dump(&session)
    );
    assert!(
        !session.wait_for_screen(|s| has_bar(s), Duration::from_secs(1)),
        "bar should be hidden by default:\n{}",
        dump(&session)
    );
    session.send_bytes(b"P");
    assert!(
        session.wait_for_screen(|s| has_bar(s), Duration::from_secs(5)),
        "bar did not appear after P:\n{}",
        dump(&session)
    );
    session.send_bytes(b"\x03");
    assert_eq!(session.wait_exit(Duration::from_secs(10)), Some(1));
    let screen = session.screen();
    assert!(
        has_bar(&screen),
        "summary should include the bar after P:\n{screen}"
    );

    // p then P: off, summary omits it.
    let mut session = TuiSession::spawn(&spec, &log_dir, "*");
    assert!(
        live_frame(&mut session),
        "no live frame:\n{}",
        dump(&session)
    );
    assert!(
        !session.wait_for_screen(|s| has_bar(s), Duration::from_secs(1)),
        "bar should be hidden by default:\n{}",
        dump(&session)
    );
    session.send_bytes(b"p");
    assert!(
        session.wait_for_screen(|s| has_bar(s), Duration::from_secs(5)),
        "bar did not appear after p:\n{}",
        dump(&session)
    );
    session.send_bytes(b"P");
    assert!(
        session.wait_for_screen(|s| !has_bar(s), Duration::from_secs(5)),
        "bar did not disappear after P:\n{}",
        dump(&session)
    );
    session.send_bytes(b"\x03");
    assert_eq!(session.wait_exit(Duration::from_secs(10)), Some(1));
    let screen = session.screen();
    assert!(
        !has_bar(&screen),
        "summary should omit the bar after toggling off:\n{screen}"
    );
}

#[test]
fn progress_bar_turns_red_when_a_task_fails() {
    let dir = TempDir::new().unwrap();
    let spec = write_spec(
        &dir,
        "[tasks.fast]\ncmd = \"echo fast\"\n[tasks.bad]\ncmd = \"sleep 1; exit 1\"\n[tasks.work]\ncmd = \"sleep 5\"\n",
    );
    let log_dir = dir.path().join("logs");
    let mut session = TuiSession::spawn_progress(&spec, &log_dir, "*", true);

    // Poll the raw stream while the process is still alive: the summary is not
    // printed yet, so a red bar here can only be the live frame.
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut saw_red = false;
    while Instant::now() < deadline {
        let bytes = session.bytes();
        let raw = String::from_utf8_lossy(&bytes);
        if raw.contains("\u{1b}[38;2;255;0;0") {
            saw_red = true;
            break;
        }
        if !session.alive() {
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }
    assert!(
        saw_red,
        "bar should turn red while running:\n{}",
        String::from_utf8_lossy(&session.bytes())
    );

    session.send_bytes(b"\x03");
    let _ = session.wait_exit(Duration::from_secs(5));
}

#[test]
fn progress_bar_aligns_with_timer_column() {
    let dir = TempDir::new().unwrap();
    let spec_path = dir
        .path()
        .join("this-is-a-very-long-spec-file-name-for-the-tui-alignment-test.toml");
    std::fs::write(
        &spec_path,
        "[tasks.very-long-task-name]\ncmd = \"sleep 12\"\n[tasks.x]\ncmd = \"echo x\"\n[tasks.slow]\ncmd = \"sleep 30\"\n",
    )
    .unwrap();
    let log_dir = dir.path().join("logs");
    let mut session = TuiSession::spawn_progress(&spec_path, &log_dir, "*", true);

    // Capture the screen that matched, so a timer tick between the wait and
    // the assertions cannot drop the expected value (timers change every second).
    let screen = wait_for_tui_screen(&session, Duration::from_secs(40), |s| {
        s.contains("very-long-task-name") && s.contains('―') && s.contains("12.0s")
    });
    let lines: Vec<&str> = screen.lines().collect();
    let header_idx = lines
        .iter()
        .position(|line| line.trim_start().starts_with('['))
        .expect("header line");
    let bar = lines
        .iter()
        .skip(header_idx + 1)
        .find(|line| line.trim_end().chars().all(|c| c == '―'))
        .expect("all-dash bar line")
        .trim_end();
    // `char_indices` yields byte offsets, which are wrong for the
    // multibyte `―` bar; compare cell counts instead.
    let bar_end = bar.chars().count().saturating_sub(1);
    let timer_line = match lines
        .iter()
        .find(|line| line.contains("12.0s") && !line.trim_start().starts_with('['))
    {
        Some(line) => line,
        None => panic!("timer line:\n{screen}"),
    };
    let timer_end = timer_line.trim_end().chars().count().saturating_sub(1);
    assert_eq!(
        bar_end, timer_end,
        "bar should end at the timer column:\n{screen}"
    );
    assert_eq!(
        bar.chars().filter(|c| *c == '―').count(),
        timer_line.trim_end().chars().count(),
        "bar width should match the graph width:\n{screen}"
    );

    session.send_bytes(b"\x03");
    let _ = session.wait_exit(Duration::from_secs(5));
}

#[test]
fn summary_keeps_filled_progress_bar_under_header() {
    let dir = TempDir::new().unwrap();
    let spec = write_spec(&dir, "[tasks.done]\ncmd = \"echo done\"\n");
    let log_dir = dir.path().join("logs");
    let mut session = TuiSession::spawn_progress(&spec, &log_dir, "done", true);
    assert_eq!(session.wait_exit(Duration::from_secs(10)), Some(0));
    let screen = session.screen();
    let lines: Vec<&str> = screen.lines().collect();
    let header_idx = lines
        .iter()
        .position(|line| line.trim_start().starts_with('['))
        .expect("summary header line");
    let bar = lines
        .get(header_idx + 1)
        .expect("summary bar line")
        .trim_end();
    assert!(
        bar.chars().all(|c| c == '―') && !bar.is_empty(),
        "summary bar should be filled: {bar:?}\n{screen}"
    );
    assert_eq!(
        bar.chars().count(),
        lines[header_idx].chars().count(),
        "summary bar should match the header width:\n{screen}"
    );
    assert!(
        lines
            .iter()
            .skip(header_idx + 2)
            .any(|line| line.contains("done")),
        "summary graph should follow the bar:\n{screen}"
    );
}

fn screen_contents(bytes: &[u8], rows: u16, cols: u16) -> String {
    let mut parser = vt100::Parser::new(rows, cols, 0);
    parser.process(bytes);
    parser.screen().contents()
}

/// Poll the PTY screen until `ok` is true or the timeout passes.
fn wait_for_tui_screen(
    session: &TuiSession,
    timeout: Duration,
    ok: impl Fn(&str) -> bool,
) -> String {
    let deadline = Instant::now() + timeout;
    loop {
        let screen = session.screen();
        if ok(&screen) {
            return screen;
        }
        if Instant::now() >= deadline {
            panic!("condition not met within {timeout:?}:\n{screen}");
        }
        thread::sleep(Duration::from_millis(20));
    }
}

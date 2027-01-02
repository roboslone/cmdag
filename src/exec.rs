//! Execution engine: tasks as concurrent workers, conditions before commands,
//! logs, plain-mode progress messages, and failure/skip propagation.

use std::collections::VecDeque;
use std::fs::{self, File};
use std::io::{self, BufReader, Read, Write};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use indexmap::IndexMap;
use sha1::{Digest, Sha1};

use crate::env::{expand, expand_dir, resolve_task, ResolvedTask};
use crate::select::resolve_name;
use crate::spec::Spec;

static PLAIN_MODE: AtomicBool = AtomicBool::new(true);

pub fn set_plain(plain: bool) {
    PLAIN_MODE.store(plain, Ordering::SeqCst);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskStatus {
    Pending,
    Running,
    Succeeded,
    Failed,
    Skipped,
}

#[derive(Debug, Clone)]
pub struct CommandResult {
    pub index: usize,
    pub raw: String,
    pub code: i32,
    pub duration: Duration,
    pub log: PathBuf,
    pub tail: Vec<String>,
    pub truncated: bool,
}

#[derive(Debug, Clone)]
pub struct TaskResult {
    pub name: String,
    pub status: TaskStatus,
    pub start: Instant,
    pub end: Option<Instant>,
    pub conditions: Vec<CommandResult>,
    pub commands: Vec<CommandResult>,
    /// All commands declared for the task, in execution order (conditions excluded).
    pub all_commands: Vec<String>,
}

impl TaskResult {
    pub fn duration(&self) -> Duration {
        self.end
            .map(|end| end.duration_since(self.start))
            .unwrap_or_else(|| self.start.elapsed())
    }
}

/// Completed commands in a task, using the same semantics as the per-task
/// counters: succeeded tasks count all commands; failed/running tasks count
/// only commands that exited 0; pending tasks count 0; skipped tasks count all
/// their declared commands as accounted for (they did not execute).
pub(crate) fn completed_command_count(result: &TaskResult) -> usize {
    match result.status {
        TaskStatus::Succeeded => result.commands.len(),
        TaskStatus::Failed | TaskStatus::Running => result
            .commands
            .iter()
            .filter(|command| command.code == 0)
            .count(),
        TaskStatus::Skipped => result.all_commands.len(),
        TaskStatus::Pending => 0,
    }
}

/// Aggregate command progress across tasks: (done, total) where total counts
/// every declared command (conditions excluded) and done counts commands that
/// exited 0. A skipped task contributes all its commands to both done and
/// total, because the run has account for them; pending tasks contribute no
/// done commands. Skipped commands did not execute, but they are not pending.
pub(crate) fn command_progress(results: &IndexMap<String, TaskResult>) -> (usize, usize) {
    let mut done = 0;
    let mut total = 0;
    for result in results.values() {
        total += result.all_commands.len();
        done += completed_command_count(result);
    }
    (done, total)
}

/// The command currently running for a task, with its live log tail.
#[derive(Debug, Clone)]
pub struct LiveCommand {
    pub task: String,
    pub raw: String,
    pub start: Instant,
    tail: Arc<Mutex<VecDeque<String>>>,
}

impl LiveCommand {
    pub fn tail_snapshot(&self) -> Vec<String> {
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
    pub fn test_new(task: &str, raw: &str) -> Self {
        Self {
            task: task.to_string(),
            raw: raw.to_string(),
            start: Instant::now(),
            tail: Arc::new(Mutex::new(VecDeque::new())),
        }
    }
}

#[derive(Debug, Clone)]
pub struct ExecutionOptions {
    pub log_dir: PathBuf,
    pub run_id: String,
    pub tail_lines: usize,
    pub concurrency: usize,
    /// When true, commands do not inherit the controlling terminal as stdin.
    /// The TUI owns the terminal and runs commands in a background process
    /// group; inheriting stdin lets them block or get SIGTTIN/SIGTTOU.
    pub stdin_null: bool,
    /// Absolute default working directory for tasks (CLI `--dir`), overriding
    /// the spec's global `dir` and the spec file directory.
    pub default_dir: Option<PathBuf>,
}

struct Inner {
    results: IndexMap<String, TaskResult>,
    current: IndexMap<String, LiveCommand>,
    active: usize,
}

struct ExecState {
    inner: Mutex<Inner>,
}

struct InterruptState {
    interrupted: AtomicBool,
    double: AtomicBool,
    signals: AtomicUsize,
    children: Mutex<Vec<u32>>,
}

impl InterruptState {
    fn new() -> Arc<Self> {
        let state = Arc::new(Self {
            interrupted: AtomicBool::new(false),
            double: AtomicBool::new(false),
            signals: AtomicUsize::new(0),
            children: Mutex::new(Vec::new()),
        });

        let handler_state = Arc::clone(&state);
        let _ = ctrlc::set_handler(move || {
            let count = handler_state.signals.fetch_add(1, Ordering::SeqCst) + 1;
            let signal = if count == 1 {
                libc::SIGINT
            } else {
                libc::SIGKILL
            };
            let pids: Vec<u32> = handler_state
                .children
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            for pgid in pids {
                unsafe {
                    libc::kill(-(pgid as i32), signal);
                }
            }
            if count == 1 {
                handler_state.interrupted.store(true, Ordering::SeqCst);
            } else {
                handler_state.double.store(true, Ordering::SeqCst);
                eprintln!("cmdag: second interrupt; exiting without waiting for remaining tasks");
            }
        });

        state
    }
}

pub struct Engine {
    spec: Arc<Spec>,
    order: Vec<String>,
    runtimes: IndexMap<String, ResolvedTask>,
    options: ExecutionOptions,
    state: Arc<ExecState>,
    printer: Arc<Mutex<()>>,
    interrupt: Arc<InterruptState>,
}

impl Engine {
    pub fn new(spec: &Spec, order: &[String], options: ExecutionOptions) -> Self {
        let process_env = process_env();
        let spec_dir = absolute_spec_dir(spec);

        // Resolve the spec's global dir once with the merged base env so the
        // CLI default (absolute) can override it without re-expanding per task.
        let mut base_env = process_env.clone();
        for (key, value) in &spec.options.env {
            let expanded = expand(value, &base_env);
            base_env.insert(key.clone(), expanded);
        }
        let spec_global_dir = spec
            .options
            .dir
            .as_deref()
            .map(|dir| expand_dir(dir, &base_env, &spec_dir));
        let global_dir = options
            .default_dir
            .as_deref()
            .or(spec_global_dir.as_deref());

        let mut runtimes = IndexMap::new();
        for name in order {
            let task = &spec.tasks[name];
            let resolved =
                resolve_task(task, &process_env, &spec.options.env, global_dir, &spec_dir);
            runtimes.insert(name.clone(), resolved);
        }

        let mut results = IndexMap::new();
        for name in order {
            results.insert(
                name.clone(),
                TaskResult {
                    name: name.clone(),
                    status: TaskStatus::Pending,
                    start: Instant::now(),
                    end: None,
                    conditions: Vec::new(),
                    commands: Vec::new(),
                    all_commands: runtimes
                        .get(name)
                        .map(|runtime| runtime.task.cmds.clone())
                        .unwrap_or_default(),
                },
            );
        }

        let state = Arc::new(ExecState {
            inner: Mutex::new(Inner {
                results,
                current: IndexMap::new(),
                active: 0,
            }),
        });
        let interrupt = InterruptState::new();

        Engine {
            spec: Arc::new(spec.clone()),
            order: order.to_vec(),
            runtimes,
            options,
            state,
            printer: Arc::new(Mutex::new(())),
            interrupt,
        }
    }

    pub fn run(&self) -> i32 {
        let (tx, rx) = std::sync::mpsc::channel::<String>();
        let mut handles: Vec<thread::JoinHandle<()>> = Vec::new();

        loop {
            if self.interrupt.double.load(Ordering::SeqCst) {
                break;
            }
            if self.interrupt.interrupted.load(Ordering::SeqCst) {
                let running = {
                    let guard = self.state.inner.lock().unwrap_or_else(|e| e.into_inner());
                    guard.active
                };
                if running == 0 {
                    break;
                }
                if rx.recv().is_err() {
                    break;
                }
                continue;
            }

            let to_spawn: Vec<String> = {
                let mut guard = self.state.inner.lock().unwrap_or_else(|e| e.into_inner());

                // Mark tasks blocked by failed/skipped dependencies as skipped.
                loop {
                    let mut changed = false;
                    for name in &self.order {
                        let pending = guard
                            .results
                            .get(name)
                            .map(|result| result.status == TaskStatus::Pending)
                            .unwrap_or(false);
                        if pending && deps_blocking(&self.spec, &guard, name) {
                            let now = Instant::now();
                            let result = guard.results.get_mut(name).expect("task result");
                            result.status = TaskStatus::Skipped;
                            result.start = now;
                            result.end = Some(now);
                            drop(guard);
                            note(
                                &self.printer,
                                format!(
                                    "task \"{name}\": skipped in {}",
                                    format_duration(Duration::ZERO)
                                ),
                            );
                            guard = self.state.inner.lock().unwrap_or_else(|e| e.into_inner());
                            changed = true;
                        }
                    }
                    if !changed {
                        break;
                    }
                }

                // Spawn ready tasks in deterministic topsort order.
                let mut spawned = Vec::new();
                loop {
                    if self.options.concurrency > 0 && guard.active >= self.options.concurrency {
                        break;
                    }
                    let next = self.order.iter().find(|name| {
                        guard
                            .results
                            .get(*name)
                            .map(|result| result.status == TaskStatus::Pending)
                            .unwrap_or(false)
                            && deps_ready(&self.spec, &guard, name)
                    });
                    let Some(name) = next else { break };
                    guard.results.get_mut(name).expect("task result").status = TaskStatus::Running;
                    guard.active += 1;
                    spawned.push(name.clone());
                }
                spawned
            };

            for name in to_spawn {
                let runtime = self.runtimes.get(&name).expect("runtime").clone();
                let state = Arc::clone(&self.state);
                let printer = Arc::clone(&self.printer);
                let options = self.options.clone();
                let interrupt = Arc::clone(&self.interrupt);
                let name = name.clone();
                let sender = tx.clone();
                handles.push(thread::spawn(move || {
                    let task_name = name.clone();
                    let result =
                        run_task(&runtime, &options, &printer, &interrupt, &state, &task_name);
                    let mut guard = state.inner.lock().unwrap_or_else(|e| e.into_inner());
                    guard.results.insert(name.clone(), result);
                    guard.active -= 1;
                    drop(guard);
                    let _ = sender.send(name);
                }));
            }

            let all_terminal = {
                let guard = self.state.inner.lock().unwrap_or_else(|e| e.into_inner());
                !guard.results.values().any(|result| {
                    matches!(result.status, TaskStatus::Pending | TaskStatus::Running)
                })
            };
            if all_terminal {
                break;
            }

            let running = {
                let guard = self.state.inner.lock().unwrap_or_else(|e| e.into_inner());
                guard.active
            };
            if running == 0 {
                // Safety net: should not happen for a validated acyclic graph.
                break;
            }

            if rx.recv().is_err() {
                break;
            }
        }

        drop(tx);
        for handle in handles {
            let _ = handle.join();
        }

        let mut inner = self.state.inner.lock().unwrap_or_else(|e| e.into_inner());
        let interrupted = self.interrupt.interrupted.load(Ordering::SeqCst);
        let double = self.interrupt.double.load(Ordering::SeqCst);
        if interrupted || double {
            let now = Instant::now();
            for result in inner.results.values_mut() {
                if result.status == TaskStatus::Pending {
                    result.status = TaskStatus::Skipped;
                    result.start = now;
                    result.end = Some(now);
                }
            }
        }
        let failed = inner
            .results
            .values()
            .any(|result| result.status == TaskStatus::Failed);
        drop(inner);
        if double {
            return 130;
        }
        if interrupted {
            return 1;
        }
        if failed {
            1
        } else {
            0
        }
    }

    pub fn snapshot(&self) -> IndexMap<String, TaskResult> {
        self.state
            .inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .results
            .clone()
    }

    pub fn double_interrupt(&self) -> bool {
        self.interrupt.double.load(Ordering::SeqCst)
    }

    /// Stop the run after an external signal (SIGTERM/SIGHUP), terminating the
    /// process groups of running commands.
    pub fn interrupt_for_signal(&self, signal: libc::c_int) {
        let pids: Vec<u32> = self
            .interrupt
            .children
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        for pgid in pids {
            unsafe {
                libc::kill(-(pgid as i32), signal);
            }
        }
        self.interrupt.interrupted.store(true, Ordering::SeqCst);
    }

    pub fn snapshot_live(&self) -> (IndexMap<String, TaskResult>, IndexMap<String, LiveCommand>) {
        let guard = self.state.inner.lock().unwrap_or_else(|e| e.into_inner());
        (guard.results.clone(), guard.current.clone())
    }
}

fn deps_ready(spec: &Spec, results: &Inner, name: &str) -> bool {
    spec.tasks[name].deps.iter().all(|dep| {
        resolve_name(spec, dep)
            .and_then(|target| results.results.get(target.as_str()))
            .map(|result| matches!(result.status, TaskStatus::Succeeded | TaskStatus::Skipped))
            .unwrap_or(false)
    })
}

fn deps_blocking(spec: &Spec, results: &Inner, name: &str) -> bool {
    spec.tasks[name].deps.iter().any(|dep| {
        resolve_name(spec, dep)
            .and_then(|target| results.results.get(target.as_str()))
            .map(|result| matches!(result.status, TaskStatus::Failed | TaskStatus::Skipped))
            .unwrap_or(false)
    })
}

fn publish_partial(state: &Arc<ExecState>, name: &str, result: &TaskResult) {
    let mut guard = state.inner.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(existing) = guard.results.get_mut(name) {
        existing.status = TaskStatus::Running;
        existing.conditions = result.conditions.clone();
        existing.commands = result.commands.clone();
        existing.end = None;
    }
}

fn set_current(state: &Arc<ExecState>, live: LiveCommand) {
    let mut guard = state.inner.lock().unwrap_or_else(|e| e.into_inner());
    guard.current.insert(live.task.clone(), live);
}

fn clear_current(state: &Arc<ExecState>, task: &str) {
    let mut guard = state.inner.lock().unwrap_or_else(|e| e.into_inner());
    guard.current.shift_remove(task);
}

fn run_task(
    runtime: &ResolvedTask,
    options: &ExecutionOptions,
    printer: &Arc<Mutex<()>>,
    interrupt: &InterruptState,
    state: &Arc<ExecState>,
    name: &str,
) -> TaskResult {
    let start = Instant::now();
    let interrupted =
        || interrupt.interrupted.load(Ordering::SeqCst) || interrupt.double.load(Ordering::SeqCst);
    let mut result = TaskResult {
        name: runtime.task.name.clone(),
        status: TaskStatus::Pending,
        start,
        end: None,
        conditions: Vec::new(),
        commands: Vec::new(),
        all_commands: runtime.task.cmds.clone(),
    };

    note(printer, format!("task \"{}\": started", runtime.task.name));

    for (index, condition) in runtime.task.conditions.iter().enumerate() {
        note(
            printer,
            format!(
                "task \"{}\": condition #{}: started",
                runtime.task.name,
                index + 1
            ),
        );
        let command = run_command(
            state,
            &runtime.task.name,
            "conditions",
            index + 1,
            condition,
            &runtime.shell,
            &runtime.env,
            &runtime.dir,
            options,
            interrupt,
            false,
        );
        result.conditions.push(command.clone());
        publish_partial(state, name, &result);
        print_command_done(printer, &runtime.task.name, "condition", &command);
        if interrupted() {
            result.status = TaskStatus::Failed;
            result.end = Some(Instant::now());
            note(
                printer,
                format!("task \"{}\": interrupted", runtime.task.name),
            );
            return result;
        }

        if command.code != 0 {
            result.status = TaskStatus::Skipped;
            result.end = Some(Instant::now());
            note(
                printer,
                format!(
                    "task \"{}\": skipped in {}",
                    runtime.task.name,
                    format_duration(result.duration())
                ),
            );
            return result;
        }
    }

    for (index, command) in runtime.task.cmds.iter().enumerate() {
        note(
            printer,
            format!(
                "task \"{}\": command #{}: started",
                runtime.task.name,
                index + 1
            ),
        );
        let result_command = run_command(
            state,
            &runtime.task.name,
            "commands",
            index + 1,
            command,
            &runtime.shell,
            &runtime.env,
            &runtime.dir,
            options,
            interrupt,
            true,
        );
        result.commands.push(result_command.clone());
        publish_partial(state, name, &result);
        print_command_done(printer, &runtime.task.name, "command", &result_command);
        if interrupted() {
            result.status = TaskStatus::Failed;
            result.end = Some(Instant::now());
            note(
                printer,
                format!("task \"{}\": interrupted", runtime.task.name),
            );
            return result;
        }

        if result_command.code != 0 {
            result.status = TaskStatus::Failed;
            result.end = Some(Instant::now());
            note(
                printer,
                format!(
                    "task \"{}\": failed in {}",
                    runtime.task.name,
                    format_duration(result.duration())
                ),
            );
            return result;
        }
    }

    result.status = TaskStatus::Succeeded;
    result.end = Some(Instant::now());
    note(
        printer,
        format!(
            "task \"{}\": completed successfully in {}",
            runtime.task.name,
            format_duration(result.duration())
        ),
    );
    result
}

fn print_command_done(printer: &Arc<Mutex<()>>, task: &str, kind: &str, command: &CommandResult) {
    if !PLAIN_MODE.load(Ordering::SeqCst) {
        return;
    }

    let label = if command.truncated {
        "output (truncated):"
    } else {
        "output:"
    };

    let head = if command.code == 0 {
        format!(
            "task \"{task}\": {kind} #{}: finished in {}, code: 0, log: {}",
            command.index,
            format_duration(command.duration),
            command.log.display()
        )
    } else if kind == "condition" {
        format!(
            "task \"{task}\": {kind} #{}: finished in {}, code: {}, log: {}, {}",
            command.index,
            format_duration(command.duration),
            command.code,
            command.log.display(),
            label
        )
    } else {
        format!(
            "task \"{task}\": {kind} #{}: failed in {}, code: {}, log: {}, {}",
            command.index,
            format_duration(command.duration),
            command.code,
            command.log.display(),
            label
        )
    };

    let _guard = printer.lock().unwrap_or_else(|e| e.into_inner());
    println!("[{}] {head}", timestamp());
    if command.code != 0 {
        for line in &command.tail {
            println!("    {line}");
        }
    }
}

fn note(printer: &Arc<Mutex<()>>, message: String) {
    if !PLAIN_MODE.load(Ordering::SeqCst) {
        return;
    }
    let _guard = printer.lock().unwrap_or_else(|e| e.into_inner());
    println!("[{}] {message}", timestamp());
}

fn absolute_spec_dir(spec: &Spec) -> PathBuf {
    if spec.path.is_absolute() {
        return spec
            .path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."))
            .to_path_buf();
    }
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let parent = spec
        .path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    cwd.join(parent)
}

fn process_env() -> IndexMap<String, String> {
    std::env::vars_os()
        .map(|(key, value)| {
            (
                key.to_string_lossy().into_owned(),
                value.to_string_lossy().into_owned(),
            )
        })
        .collect()
}

fn timestamp() -> String {
    chrono::Utc::now()
        .format("%Y-%m-%dT%H:%M:%S%.3fZ")
        .to_string()
}

fn millis() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis())
        .unwrap_or(0)
}

pub fn format_duration(duration: Duration) -> String {
    format!("{:.1}s", duration.as_secs_f64())
}

fn sha1_hex(text: &str) -> String {
    let mut hasher = Sha1::new();
    hasher.update(text.as_bytes());
    hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

struct Logger {
    file: Mutex<File>,
    tail: Arc<Mutex<VecDeque<String>>>,
    total: AtomicUsize,
    tail_lines: usize,
}

impl Logger {
    fn new(
        path: &Path,
        tail_lines: usize,
        tail: Arc<Mutex<VecDeque<String>>>,
    ) -> io::Result<Arc<Self>> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let file = File::create(path)?;
        Ok(Arc::new(Self {
            file: Mutex::new(file),
            tail,
            total: AtomicUsize::new(0),
            tail_lines,
        }))
    }

    fn decode_log_line(bytes: &[u8]) -> String {
        let mut out = String::new();
        let mut rest = bytes;
        while !rest.is_empty() {
            match std::str::from_utf8(rest) {
                Ok(text) => {
                    out.push_str(text);
                    break;
                }
                Err(error) => {
                    let valid = error.valid_up_to();
                    out.push_str(&String::from_utf8_lossy(&rest[..valid]));
                    let error_len = error.error_len().unwrap_or(1);
                    out.push_str("<invalid utf-8>");
                    rest = &rest[valid + error_len..];
                }
            }
        }
        out
    }

    fn write(&self, stream: &str, line: &[u8]) {
        let text = Self::decode_log_line(line);
        let timestamp = millis();
        if let Ok(mut file) = self.file.lock() {
            let _ = writeln!(file, "[{stream}] [{timestamp}] {text}");
        }
        {
            let mut tail = self.tail.lock().unwrap_or_else(|e| e.into_inner());
            tail.push_back(text);
            while tail.len() > self.tail_lines {
                tail.pop_front();
            }
        }
        self.total.fetch_add(1, Ordering::Relaxed);
    }

    fn tail_snapshot(&self) -> Vec<String> {
        self.tail
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .cloned()
            .collect()
    }

    fn total_lines(&self) -> usize {
        self.total.load(Ordering::Relaxed)
    }
}

fn pump<R: Read + Send + 'static>(reader: R, stream: &'static str, logger: Arc<Logger>) {
    let mut reader = BufReader::new(reader);
    let mut buffer: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 8192];
    let mut pending_cr = false;
    loop {
        let read = match reader.read(&mut chunk) {
            Ok(0) => break,
            Ok(read) => read,
            Err(_) => break,
        };
        for &byte in &chunk[..read] {
            if pending_cr {
                pending_cr = false;
                if byte == b'\n' {
                    continue;
                }
            }
            match byte {
                b'\n' => {
                    logger.write(stream, &buffer);
                    buffer.clear();
                }
                b'\r' => {
                    logger.write(stream, &buffer);
                    buffer.clear();
                    pending_cr = true;
                }
                _ => buffer.push(byte),
            }
        }
    }
    if !buffer.is_empty() {
        logger.write(stream, &buffer);
    }
}

fn command_log_path(
    options: &ExecutionOptions,
    kind: &str,
    index: usize,
    task_name: &str,
) -> PathBuf {
    options
        .log_dir
        .join(&options.run_id)
        .join(sha1_hex(task_name))
        .join(kind)
        .join(format!("{index}.log"))
}

#[allow(clippy::too_many_arguments)]
fn run_command(
    state: &Arc<ExecState>,
    task_name: &str,
    kind: &str,
    index: usize,
    text: &str,
    shell: &str,
    env: &IndexMap<String, String>,
    dir: &Path,
    options: &ExecutionOptions,
    interrupt: &InterruptState,
    live: bool,
) -> CommandResult {
    let started = Instant::now();
    let log = command_log_path(options, kind, index, task_name);
    let tail = Arc::new(Mutex::new(VecDeque::new()));
    let logger = match Logger::new(&log, options.tail_lines, Arc::clone(&tail)) {
        Ok(logger) => logger,
        Err(err) => {
            return CommandResult {
                index,
                raw: text.to_string(),
                code: 1,
                duration: started.elapsed(),
                log: log.clone(),
                tail: vec![format!("failed to create log: {err}")],
                truncated: false,
            };
        }
    };

    if live {
        set_current(
            state,
            LiveCommand {
                task: task_name.to_string(),
                raw: text.to_string(),
                start: started,
                tail: Arc::clone(&tail),
            },
        );
    }

    let result = run_shell_command_inner(
        logger, started, log, shell, text, env, dir, options, index, interrupt,
    );
    if live {
        clear_current(state, task_name);
    }
    result
}

#[allow(clippy::too_many_arguments)]
fn run_shell_command_inner(
    logger: Arc<Logger>,
    started: Instant,
    log: PathBuf,
    shell: &str,
    text: &str,
    env: &IndexMap<String, String>,
    dir: &Path,
    options: &ExecutionOptions,
    index: usize,
    interrupt: &InterruptState,
) -> CommandResult {
    let child = Command::new(shell)
        .arg("-c")
        .arg(text)
        .current_dir(dir)
        .process_group(0)
        .env_clear()
        .envs(env.iter())
        .stdin(if options.stdin_null {
            Stdio::null()
        } else {
            Stdio::inherit()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn();

    let mut child = match child {
        Ok(child) => child,
        Err(err) => {
            logger.write("err", format!("failed to spawn {shell}: {err}").as_bytes());
            return CommandResult {
                index,
                raw: text.to_string(),
                code: 127,
                duration: started.elapsed(),
                log,
                tail: logger.tail_snapshot(),
                truncated: logger.total_lines() > options.tail_lines,
            };
        }
    };

    let pgid = child.id();
    interrupt
        .children
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(pgid);

    let stdout = child.stdout.take().expect("piped stdout");
    let stderr = child.stderr.take().expect("piped stderr");
    let out_logger = Arc::clone(&logger);
    let out_handle = thread::spawn(move || pump(stdout, "out", out_logger));
    let err_logger = Arc::clone(&logger);
    let err_handle = thread::spawn(move || pump(stderr, "err", err_logger));

    let status = child.wait();
    interrupt
        .children
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .retain(|&pid| pid != pgid);
    let _ = out_handle.join();
    let _ = err_handle.join();

    let code = match status {
        Ok(status) => status.code().unwrap_or(1),
        Err(_) => 1,
    };

    CommandResult {
        index,
        raw: text.to_string(),
        code,
        duration: started.elapsed(),
        log,
        tail: logger.tail_snapshot(),
        truncated: logger.total_lines() > options.tail_lines,
    }
}

#[cfg(test)]
mod partial_publish_tests {
    use super::*;
    use crate::select::select;
    use crate::spec::{parse_spec, validate};

    #[test]
    fn engine_publishes_partial_results_while_running() {
        let spec = parse_spec(
            Path::new("tasks.toml"),
            "[tasks.run]\ncmd = [\"echo first\", \"sleep 2\"]\n",
        )
        .unwrap();
        validate(&spec).unwrap();
        let order = select(&spec, &["run".to_string()]).unwrap();
        let engine = Arc::new(Engine::new(
            &spec,
            &order,
            ExecutionOptions {
                log_dir: std::env::temp_dir().join("cmdag-partial-test"),
                run_id: format!("partial-{}", std::process::id()),
                tail_lines: 5,
                concurrency: 0,
                stdin_null: false,
                default_dir: None,
            },
        ));
        let worker = {
            let engine = Arc::clone(&engine);
            thread::spawn(move || engine.run())
        };

        let deadline = Instant::now() + Duration::from_secs(5);
        let mut seen = None;
        while Instant::now() < deadline {
            let snapshot = engine.snapshot();
            if let Some(result) = snapshot.get("run") {
                if result.status == TaskStatus::Running && !result.commands.is_empty() {
                    seen = Some(result.commands.len());
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = worker.join();
        assert_eq!(
            seen,
            Some(1),
            "partial result not published: {:?}",
            engine
                .snapshot()
                .get("run")
                .map(|result| result.commands.len())
        );
    }
}

#[cfg(test)]
mod duration_tests {
    use super::*;

    #[test]
    fn format_duration_always_renders_one_decimal() {
        assert_eq!(format_duration(Duration::ZERO), "0.0s");
        assert_eq!(format_duration(Duration::from_secs(2)), "2.0s");
        assert_eq!(format_duration(Duration::from_millis(1500)), "1.5s");
        assert_eq!(format_duration(Duration::from_millis(12300)), "12.3s");
    }
}

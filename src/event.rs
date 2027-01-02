//! Events emitted by the execution engine and consumed by user interfaces.
//!
//! The JSON UI writes one event per line (JSON Lines) to stdout. The schema is
//! versioned with `v`; new event types and fields are additive. See
//! [json-ui.md](../docs/json-ui.md) for the full contract and examples.

use serde::{Deserialize, Serialize};

/// Current event schema version. Bump only for breaking changes.
pub const SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskStatus {
    Pending,
    Running,
    Succeeded,
    Failed,
    Skipped,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkipReason {
    Condition,
    Dependency,
    Interrupted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CommandKind {
    Condition,
    Command,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutputStream {
    Stdout,
    Stderr,
}

/// Every event carries the schema version, a global monotonic sequence number,
/// and an RFC 3339 UTC timestamp with milliseconds.
macro_rules! payload {
    ($name:ident: $($field:ident : $ty:ty),* $(,)?) => {
        #[derive(Debug, Clone, Serialize, Deserialize)]
        pub struct $name {
            pub v: u32,
            pub seq: u64,
            pub ts: String,
            $(pub $field: $ty,)*
        }
    }
}

payload! {
    RunStartedPayload:
        run_id: String,
        spec: String,
        log_dir: String,
        tail_lines: usize,
        tasks: Vec<TaskManifest>,
}

/// The selected task graph, in execution order. UIs can render pending tasks
/// and compute totals without access to the spec.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskManifest {
    pub name: String,
    pub dependencies: Vec<String>,
    pub commands: Vec<String>,
    pub conditions: Vec<String>,
}

payload! {
    TaskStartedPayload:
        task: String,
}

payload! {
    CommandStartedPayload:
        task: String,
        kind: CommandKind,
        index: usize,
        raw: String,
}

payload! {
    OutputPayload:
        task: String,
        kind: CommandKind,
        index: usize,
        stream: OutputStream,
        line: String,
}

payload! {
    CommandCompletedPayload:
        task: String,
        kind: CommandKind,
        index: usize,
        raw: String,
        code: i32,
        duration_ms: u128,
        log: String,
        tail: Vec<String>,
        truncated: bool,
}

payload! {
    TaskCompletedPayload:
        task: String,
        status: TaskStatus,
        duration_ms: u128,
        skip_reason: Option<SkipReason>,
        skip_dependency: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommandResultPayload {
    pub index: usize,
    pub raw: String,
    pub code: i32,
    pub duration_ms: u128,
    pub log: String,
    pub tail: Vec<String>,
    pub truncated: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskResultPayload {
    pub name: String,
    pub status: TaskStatus,
    pub duration_ms: u128,
    pub skip_reason: Option<SkipReason>,
    pub skip_dependency: Option<String>,
    pub conditions: Vec<CommandResultPayload>,
    pub commands: Vec<CommandResultPayload>,
    pub all_commands: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommandCounts {
    pub done: usize,
    pub total: usize,
}

payload! {
    RunFinishedPayload:
        exit_code: i32,
        interrupted: bool,
        double_interrupt: bool,
        command_counts: CommandCounts,
        results: Vec<TaskResultPayload>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    RunStarted(RunStartedPayload),
    TaskStarted(TaskStartedPayload),
    CommandStarted(CommandStartedPayload),
    Output(OutputPayload),
    CommandCompleted(CommandCompletedPayload),
    TaskCompleted(TaskCompletedPayload),
    RunFinished(RunFinishedPayload),
}

/// RFC 3339 UTC timestamp with milliseconds, matching the old log prefix.
pub fn timestamp() -> String {
    chrono::Utc::now()
        .format("%Y-%m-%dT%H:%M:%S%.3fZ")
        .to_string()
}

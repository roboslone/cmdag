//! Event-to-TUI state: the live graph and the final results.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use indexmap::IndexMap;

use crate::event::{
    CommandCompletedPayload, CommandKind, Event, TaskManifest, TaskResultPayload, TaskStatus,
};
use crate::exec::{CommandResult, TaskResult};
use crate::tui::model::LiveCommand;

pub struct TuiState {
    order: Vec<String>,
    results: IndexMap<String, TaskResult>,
    current: IndexMap<String, LiveCommand>,
    manifests: IndexMap<String, TaskManifest>,
    final_results: Option<IndexMap<String, TaskResult>>,
    exit_code: Option<i32>,
    finished: bool,
    tail_lines: usize,
}

impl TuiState {
    pub fn new(tail_lines: usize) -> Self {
        Self {
            order: Vec::new(),
            results: IndexMap::new(),
            current: IndexMap::new(),
            manifests: IndexMap::new(),
            final_results: None,
            exit_code: None,
            finished: false,
            tail_lines,
        }
    }

    pub fn order(&self) -> &[String] {
        &self.order
    }

    pub fn results(&self) -> &IndexMap<String, TaskResult> {
        &self.results
    }

    pub fn current(&self) -> &IndexMap<String, LiveCommand> {
        &self.current
    }

    pub fn final_results(&self) -> Option<&IndexMap<String, TaskResult>> {
        self.final_results.as_ref()
    }

    pub fn exit_code(&self) -> Option<i32> {
        self.exit_code
    }

    pub fn finished(&self) -> bool {
        self.finished
    }

    fn initialize(&mut self, tasks: Vec<TaskManifest>) {
        self.order = tasks.iter().map(|task| task.name.clone()).collect();
        self.manifests = tasks
            .iter()
            .map(|task| (task.name.clone(), task.clone()))
            .collect();
        self.results = tasks
            .into_iter()
            .map(|task| {
                let result = TaskResult {
                    name: task.name.clone(),
                    status: TaskStatus::Pending,
                    start: Instant::now(),
                    end: None,
                    conditions: Vec::new(),
                    commands: Vec::new(),
                    all_commands: task.commands,
                    skip_reason: None,
                    skip_dependency: None,
                };
                (result.name.clone(), result)
            })
            .collect();
        self.current.clear();
    }

    pub fn apply(&mut self, event: Event) {
        match event {
            Event::RunStarted(payload) => self.initialize(payload.tasks),
            Event::TaskStarted(payload) => {
                if let Some(result) = self.results.get_mut(&payload.task) {
                    if result.status == TaskStatus::Pending {
                        result.status = TaskStatus::Running;
                        result.start = Instant::now();
                        result.end = None;
                    }
                }
            }
            Event::CommandStarted(payload) => {
                if let Some(result) = self.results.get_mut(&payload.task) {
                    if result.status == TaskStatus::Pending {
                        result.status = TaskStatus::Running;
                        result.start = Instant::now();
                        result.end = None;
                    }
                }
                let live = LiveCommand::new(&payload.raw, Instant::now(), self.tail_lines);
                self.current.insert(payload.task, live);
            }
            Event::Output(payload) => {
                if let Some(live) = self.current.get_mut(&payload.task) {
                    live.append_output(payload.line);
                }
            }
            Event::CommandCompleted(payload) => {
                self.current.shift_remove(&payload.task);
                let Some(result) = self.results.get_mut(&payload.task) else {
                    return;
                };
                let command = command_from_completed(&payload);
                match payload.kind {
                    CommandKind::Condition => result.conditions.push(command),
                    CommandKind::Command => result.commands.push(command),
                }
            }
            Event::TaskCompleted(payload) => {
                let Some(result) = self.results.get_mut(&payload.task) else {
                    return;
                };
                let now = Instant::now();
                let duration =
                    Duration::from_millis(u64::try_from(payload.duration_ms).unwrap_or(u64::MAX));
                result.start = now.checked_sub(duration).unwrap_or(now);
                result.end = Some(now);
                result.status = payload.status;
                result.skip_reason = payload.skip_reason;
                result.skip_dependency = payload.skip_dependency;
                if result.all_commands.is_empty() {
                    if let Some(manifest) = self.manifests.get(&payload.task) {
                        result.all_commands = manifest.commands.clone();
                    }
                }
            }
            Event::RunFinished(payload) => {
                let results: IndexMap<String, TaskResult> = payload
                    .results
                    .iter()
                    .map(|task| (task.name.clone(), task_from_payload(task)))
                    .collect();
                self.results = results.clone();
                self.final_results = Some(results);
                self.exit_code = Some(payload.exit_code);
                self.finished = true;
            }
        }
    }
}

fn command_from_completed(payload: &CommandCompletedPayload) -> CommandResult {
    CommandResult {
        index: payload.index,
        raw: payload.raw.clone(),
        code: payload.code,
        duration: Duration::from_millis(u64::try_from(payload.duration_ms).unwrap_or(u64::MAX)),
        log: PathBuf::from(&payload.log),
        tail: payload.tail.clone(),
        truncated: payload.truncated,
    }
}

fn task_from_payload(payload: &TaskResultPayload) -> TaskResult {
    let now = Instant::now();
    let duration = Duration::from_millis(u64::try_from(payload.duration_ms).unwrap_or(u64::MAX));
    let start = now.checked_sub(duration).unwrap_or(now);
    TaskResult {
        name: payload.name.clone(),
        status: payload.status,
        start,
        end: Some(now),
        conditions: payload
            .conditions
            .iter()
            .map(command_result_from_payload)
            .collect(),
        commands: payload
            .commands
            .iter()
            .map(command_result_from_payload)
            .collect(),
        all_commands: payload.all_commands.clone(),
        skip_reason: payload.skip_reason,
        skip_dependency: payload.skip_dependency.clone(),
    }
}

fn command_result_from_payload(payload: &crate::event::CommandResultPayload) -> CommandResult {
    CommandResult {
        index: payload.index,
        raw: payload.raw.clone(),
        code: payload.code,
        duration: Duration::from_millis(u64::try_from(payload.duration_ms).unwrap_or(u64::MAX)),
        log: PathBuf::from(&payload.log),
        tail: payload.tail.clone(),
        truncated: payload.truncated,
    }
}

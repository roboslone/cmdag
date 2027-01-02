# Event stream and UIs

`cmdag` separates execution from presentation. The engine runs the DAG and emits
a newline-delimited JSON (JSONL) event stream. UI variants consume those events
and render them; they never execute tasks or decide task ordering.

There are two UIs today:

- `json` — writes the raw event stream to stdout, one JSON object per line. This
  is the non-interactive mode and the default when stdout/stdin are not both
  TTYs.
- `tui` — renders the live graph and prints a summary on exit. It consumes the
  same events and keeps its own live state; it does not read engine snapshots.

`plain` was removed. `--ui plain` or `ui = "plain"` exits 4 with a migration
hint pointing at `json`.

## Selecting one UI

Exactly one UI is active per process, chosen before execution:

1. `--ui tui` or `--ui json` on the CLI, if present.
2. Otherwise `ui` in `[options]` of the spec (`tui` or `json`).
3. Otherwise auto: TUI when stdin and stdout are both TTYs and `TERM` is not
   `dumb`; JSON otherwise.

`--ui tui` without a TTY exits 4. There is no fallback to another UI after the
run starts, and no UI is active concurrently with another.

## Event envelope

Every event has:

| Field | Type | Meaning |
| --- | --- | --- |
| `type` | string | Event name (below). |
| `v` | u8 | Schema version, currently `1`. |
| `seq` | u64 | Monotonic per run, starting at 0. Order is the emission order. |
| `ts` | string | RFC 3339 UTC timestamp with milliseconds, e.g. `2027-01-02T10:00:00.000Z`. |

Consumers should ignore unknown fields and treat `v` as the compatibility
boundary; a breaking change increments `v`.

## Events

### `run_started`

Emitted once before any task runs.

```json
{"type":"run_started","v":1,"seq":0,"ts":"...","run_id":"...","spec":"/abs/tasks.toml","log_dir":"/tmp/cmdag","tail_lines":5,"tasks":[{"name":"build","dependencies":["deps"],"commands":["cargo build"],"conditions":[]}]}
```

- `run_id`: UUID for the run.
- `spec`: absolute spec path.
- `log_dir`: absolute log directory.
- `tail_lines`: configured `--tail-lines`/spec value.
- `tasks`: tasks in deterministic execution order, with declared dependencies,
  commands, and conditions (commands/conditions are the declared strings).

### `task_started`

Emitted when a task begins executing (after its dependencies succeed). A task
that is skipped never emits `task_started`.

### `command_started`

Emitted before each condition or command runs.

| Field | Meaning |
| --- | --- |
| `task` | Task name. |
| `kind` | `"condition"` or `"command"`. |
| `index` | 1-based index within that kind. |
| `raw` | Declared command/condition text. |

Conditions run before commands, in order. A non-zero condition skips the task
and its dependents; independent branches continue.

### `output`

Emitted for every line written to a command/condition's stdout or stderr, as it
is produced.

| Field | Meaning |
| --- | --- |
| `task` | Task name. |
| `kind` | `"condition"` or `"command"`. |
| `index` | 1-based index within that kind. |
| `stream` | `"stdout"` or `"stderr"`. |
| `line` | One line without its trailing newline. |

The JSON UI prints every `output` event. The TUI does not print every line; it
keeps the recent tail per live command and renders that. Output lines are
not pre-truncated by `--tail-lines`; tail-lines only affects the retained
`tail` in `command_completed` and the log files.

### `command_completed`

Emitted when a condition or command finishes.

| Field | Meaning |
| --- | --- |
| `task`, `kind`, `index`, `raw` | Same as `command_started`. |
| `code` | Exit code (1 if the process was signaled or had no code). |
| `duration_ms` | Wall-clock duration. |
| `log` | Path to the full command log. |
| `tail` | Last `tail_lines` lines of the log. |
| `truncated` | True when the command produced more lines than `tail_lines`. |

Logs contain full output. `tail`/`truncated` are for display and failure tails;
they do not remove lines from the log or from `output` events.

### `task_completed`

Emitted when a task reaches a terminal state.

| Field | Meaning |
| --- | --- |
| `task` | Task name. |
| `status` | `"succeeded"`, `"failed"`, or `"skipped"`. |
| `duration_ms` | Task duration. |
| `skip_reason` | `"condition"`, `"dependency"`, or `"interrupted"` when skipped; otherwise `null`. |
| `skip_dependency` | Dependency task name when `skip_reason` is `"dependency"`; otherwise `null`. |

A failed task emits `task_completed` with `status: "failed"` after the failing
command. A task skipped by a condition or dependency emits its reason and the
blocking dependency (when applicable). On interrupt, pending tasks are skipped
with `"interrupted"`; the running task is marked failed.

### `run_finished`

Emitted once as the last event on normal completion, task failure, or a first/
second Ctrl+C while the consumer can still write.

| Field | Meaning |
| --- | --- |
| `exit_code` | Process exit code (0 success, 1 failure/single interrupt, 130 double interrupt). |
| `interrupted` | True when SIGINT initiated shutdown. |
| `double_interrupt` | True when the second SIGINT was received. |
| `command_counts` | `{"done": N, "total": M}` command progress. |
| `results` | Final per-task detail for every selected task. |

`command_counts` excludes conditions. Accounting follows the existing progress
rules: succeeded and skipped tasks count all their normal commands as done;
failed/running tasks count only successfully completed commands. A skipped task
therefore contributes its declared command count to `total` and `done`.

`results` entries contain:

- `name`, `status`, `duration_ms`, `skip_reason`, `skip_dependency`.
- `conditions`: full `CommandResult` objects for conditions that ran (index,
  raw, code, duration_ms, log, tail, truncated).
- `commands`: full `CommandResult` objects for normal commands that ran
  (including the failing command and any prior successes).
- `all_commands`: the declared normal command strings, in order.

Conditions are in `conditions`, not `commands`, and are excluded from
`command_counts`. A skipped task typically has empty `conditions`/`commands`
unless it was interrupted after running some work.

## JSON output details

- One compact JSON object per line on stdout; no pretty printing and no ANSI
  escapes in the event stream.
- Logs are separate files under `log_dir`; the event stream does not duplicate
  full logs, only the configured tail in completion events.
- CLI usage/spec errors and signal/status messages go to stderr; the event stream
  stays on stdout. If stdout is closed, the JSON UI stops the run and exits 1
  without emitting `run_finished`.
- SIGTERM/SIGHUP terminate without a `run_finished` event (exit 128+n), matching
  the TUI's no-summary behavior.
- The process exit code is the `exit_code` from `run_finished` when one is
  emitted; otherwise 1.

## Engine-side queue and backpressure

The engine sends events over an unbounded in-process queue. It never waits for a
UI consumer:

- A slow consumer retains unconsumed events in the queue; the engine continues.
- The JSON UI writes every event, so its consumer speed is stdout speed; a
  blocked stdout can slow the JSON process, but the engine thread is not waiting
  on it and the queue retains events.
- The TUI drains events on a timer (~10 fps) and updates live state/tails; it
  does not render every historical output line. Events already sent are retained
  in the queue until drained, and the UI never blocks the engine.

`seq` gives consumers a total order even though commands run concurrently. The
engine is the only emitter; UIs are pure consumers/renderers.

## Migration from plain

Plain printed timestamped system messages and per-task/command lines, with no
summary. JSON replaces it with machine-readable events:

- Use `run_finished` for the final exit/status instead of parsing text.
- Use `output` for every line; `command_completed.tail` plus
  `--tail-lines` for retained tails.
- Use `task_completed.skip_reason`/`skip_dependency` for skips.
- Conditions appear with `kind: "condition"` and are excluded from counters.
- The TUI remains available for interactive use and prints its own summary.

A minimal consumer can stream events, act on `command_completed`/`task_completed`
for progress, and use `run_finished.results` for the final report.
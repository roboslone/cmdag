> Status: DONE / HISTORICAL ONLY. Original name: `TODO.md`.
> This is the original TODO.md from the initial implementation. The work it describes is complete.
> This file is kept for history only and is not an active spec.

# Project description

`cmdag` is a simple tool for running tasks from a predefined graph. It's similar to `make` and `task` (taskfile.dev).
`cmdag` searches for its spec (options + graph definition) in a number of locations (in order: current dir, `$HOME/.config/cmdag`, upward search from current dir with max 10 hops), parses the file (`tasks.toml`) and either lists available tasks or executes specified subset of them. Example `tasks.toml`:

```toml
[options] # optional, defaults shown below; same names used by CLI for overrides (e.g. --ui, --show-output, --log-dir, etc.)
ui = "tui" # either "tui" or "plain"
show-tree = false # in ui=tui: toggles tree view (initial value)
show-output = false # in ui=tui: toggles output blocks for running commands/tasks (initial value)
concurrency = 0 # no limit by default; commands are executed sequentially within a task, so this limits concurrent tasks, which indirectly limits concurrent commands
log-dir = "/tmp/cmdag"
tail-lines = 5 # how many output lines to show
dir = "/whatever" # global dir setting, shared by all tasks; task value has priority; defaults to spec file location
env = { SHELL = "/bin/zsh" } # global env setting, shared by all tasks; priority (individual keys, not entire map) is process < global < task; can't be overriden by CLI flags

[tasks.wait]
desc = "description"
cmd = "sleep 5" # single command
alias = "sleep" # single alias
condition = "command -v sleep" # single condition
dir = "${HOME}/.config" # cwd can be overridden, env vars are auto expanded; relative dirs are resolved against spec file location; "~" is expanded to $HOME value

[tasks.wait.env] # env vars for specific task defined in a separate section
FOO = "foo"
BAR = "bar"

[tasks.update]
# multiple commands executed sequentially; execution stops if a command exits with non-zero code
cmd = [
    "apt-get update",
    "apt-get upgrade"
]

# multiple aliases
alias = [
    "up",
    "upgrade"
]

# multiple conditions, executed sequentially; task is not executed if any exits with non-zero code
condition = [
    "command -v apt",
    "test -d ${HOME}/.config"
]

# env vars set up inline
env.FOO = "foo"
env.BAR = "${FOO}-bar" # env vars are expanded, expansion is done in order they're defined in spec; to use FOO value in BAR, FOO must be defined before BAR, otherwise current env value is used

# DAG definition
dependencies = ["wait"] # can contain task names and aliases
```

All task fields are optional, empty task is valid (does nothing, can be used as flow control).
Task names and aliases are globally unique, same alias can't be specified for two tasks and alias can't shadow any task name (spec validation error otherwise).
Any valid UTF8 sequence is allowed for task names and aliases (except glob metacharacters, control characters and new lines), but length is capped at 128 symbols.

Path to spec can be passed explicitly via CLI option `--spec <path>`.
Each aspect of execution can be configured in spec.
Each option can be overridden with CLI flag, e.g. `--concurrency` or `--log-dir`. Flags mirror task file attributes. Boolean options accept `true/false` values.
Priority is: CLI flags > spec > default.

# DAG

Dependencies are resolved using task's `dependencies` attribute. Circular graphs, missing dependencies and all sort of parsing errors are printed plainly before `cmdag` exits with appropriate code.
Tasks are skipped if any condition is not met (exit code != 0).
Task conditions are executed before commands (sequentially, one by one, until one of them fails or all pass), so task can be selected by a user and later skipped because of the conditions; in such case dependant tasks are skipped as well.

If task dependency fails, task is skipped.
Independent branches keep executing even if some tasks failed.

User selects which tasks to run with CLI arguments, each one treated as a glob pattern, e.g. `cmdag 'update:*'` runs all tasks matched by `update:*` glob (for example `update:apt` and `update:brew`).
`*` is an easy way to run all defined tasks.
Patterns match both task names and aliases.
Task can only be selected once during a single execution, so if a task matches both by name and alias it's not ran twice. Same goes for dependencies – if task is explicitly selected and is also a dependency of another selected task, it's only ran once.
Complete graph is then built for selected tasks using topsort (ties sorted by name).

Tasks are executed concurrently, by default there's no in-flight limit (but it can be imposed via spec).
Commands and conditions within a task are executed sequentially.

When no patterns are passed to the CLI it just lists all available tasks (in alphabetical order) and exits with 0 code (just name if `desc` is not available):

```
Spec: <path>
Available tasks:
    <name>
    <name>: <description>
```

If patterns are passed and no tasks are selected by them, CLI exits with non-zero code.

# Execution

Commands and conditions are run as `<shell> -c <text>`, where `<shell>` is the task’s effective SHELL (priority: process < global < task), defaulting to the parent process $SHELL, then /bin/sh if empty/unset. The shell is resolved per task; conditions use the same shell.
Commands and conditions are evaluated sequentially, until the first failure; inherit `env` and `dir` from the task.

# Env vars

Env vars expansion syntax is `${NAME}`, and with optional default `${NAME:-default}` (e.g. `dir: ${HOME:-/root}`, default is applied only to unset variables, empty values are left untouched). Unset variables result in an empty string.
This expansion is spec-specific, it's not evaluated with any shell.
Expansion is applied to `dir` and `env`.
Global `env` is expanded first, then global `dir`, then task `env`-s, then task `dir`-s. Task `env` can reference global `env`, but not the other way around.

# Output

`cmdag` has configurable output, options are `plain` and `tui`. CLI accepts only those two values for `--ui` flag, other options result in error, same when parsing spec.
`cmdag` defaults to `tui` unless `plain` is appropriate (see below). Explicit value in CLI flags or spec has priority over auto selection.

## TUI

In TUI mode `cmdag` renders a TUI replicating behavior of `buildkit`:

- each task is rendered as a title (single line) and optional output box
- task title contains indicator symbol, task name and a timer (e.g. `[x] failed-task-name 3s`)
- task title is colored based on task status (done - green, skipped - yellow, running - blue, failed - red, pending - white)
- if task produces output (via its commands), it's printed in output box completely grayed out and truncated to 5 lines (or less, if terminal can't fit it; configured in spec), each line is trimmed to fit the screen (replicating buildkit behaviour)
- tasks are rendered in order (topsort + name, determined during DAG build)

TUI is interactive, it listens to following keys (lower and upper case):

`O` – toggles output blocks
`T` – toggles tree view

TUI reacts to terminal window changes, e.g. re-renders on resize.
When graph is higher than available screen, TUI allows scrolling with arrow keys and vim keys (`J` - down, `K` - up)

By default TUI doesn't render output blocks or nested commands (tree view). Minimalistic default view looks like this:

```
[❌] failed-task-name       3s
[⣟] running-task-name      5.1s
[–] skipped-task-name      0.1s
[✔] finished-task-name     1s
[·] pending-task-name
```

Tree view adds nested command list:

```
[❌] failed-task-name       3s
    [✔] done-command       1s
    [❌] failed-command     2s
[⣟] running-task-name      5.1s
    [✔] done-command       1s
    [⣟] running-command    4.1s
[–] skipped-task-name      0.1s
[✔] finished-task-name     1s
    [✔] done-command       0.2s
    [✔] done-command       0.5s
    [✔] done-command       0.3s
[·] pending-task-name
```

Output blocks are indented and shown under their commands/tasks (depending on tree view), but only if there's actual output and only for running/failed commands/tasks.
Failed commands/tasks always show truncated output (unless it's empty), independent of `--show-output`.

Without tree view:

```
[❌] failed-task-name       3s
    some output
    only shown for failed and running commands
    some more output (truncated to N last lines)
[⣟] running-task-name      5.1s
[–] skipped-task-name      0.1s
[✔] finished-task-name     1s
[·] pending-task-name
```

With tree view:

```
[❌] failed-task-name       3s
    [✔] done-command       1s
    [❌] failed-command     2s
        some output
        only shown for failed and running commands
        some more output (truncated to N last lines)
[⣟] running-task-name      5.1s
    [✔] done-command       1s
    [⣟] running-command    4.1s
[–] skipped-task-name      0.1s
[✔] finished-task-name     1s
    [✔] done-command       0.2s
    [✔] done-command       0.5s
    [✔] done-command       0.3s
[·] pending-task-name
```

Commands are printed raw, so env vars aren't expanded; commands aren't printed for pending/skipped tasks.
Conditions aren't printed.

## Plain output

Plain mode is automatically selected in appropriate cases (e.g. TERM=dumb or no TTY).
In plain mode `cmdag` only prints system messages (stdout, timestamped, milliseconds, ISO) during execution, like so:

```
[ts] task "will-fail": started
[ts] task "will-fail": condition #1: started
[ts] task "will-fail": condition #1: finished in 0.1s, code: 0, log: <path>
[ts] task "will-fail": command #1: started
[ts] task "will-fail": command #1: failed in 3s, code: 1, log: <path>, output (truncated):
    some output
[ts] task "will-fail": failed in 3s
[ts] task "will-be-skipped": started
[ts] task "will-be-skipped": condition #1: started
[ts] task "will-be-skipped": condition #1: finished in 0.1s, code: 1, log: <path>, output (truncated):
    command `apt` not found
[ts] task "will-be-skipped": skipped in 0.1s
[ts] task "will-succeed": started
[ts] task "will-succeed": command #1: started
[ts] task "will-succeed": command #1: finished in 3s, code: 0, log: <path>
[ts] task "will-succeed": completed successfully in 3s
```

After DAG execution is finished, summary is printed the same way as for `--ui=tui` (see below).

# Failed tasks

Independent of view mode, when DAG execution is finished, `cmdag` prints summary screen (stdout). It contains the graph (in whatever mode was configured, by default no tree view) with no outputs and no failed tasks (all other tasks are printed, including skipped ones), followed by fail blocks (they effectively contain failed tasks missing from the graph above; printed in topsort order).
Graph only shows resolved DAG (selected tasks and their dependencies), not everything available in spec.
A single fail block represents a single failed task.
Fail blocks show raw (unexpanded) command, code, log path and truncated output. Commands are executed sequentially until first failure, so there's at most one output block per fail block.

Without tree view:

```
[✔] finished-task-name     5.1s
[✔] finished-task-name     1s
[–] skipped-task-name      0.1s

[x] failed-task-name       3s
    Command: <raw command>
    Code: 1
    Log: /tmp/cmdag/...
    Output:
        some output
        only shown for failed and running commands
        some more output (truncated to N last lines)
```

With tree view:

```
[✔] finished-task-name     5.1s
[✔] finished-task-name     1s
[–] skipped-task-name      0.1s

[x] failed-task-name       3s
    [✔] done-command       1s
    [❌] failed-command     2s
        Command: <raw command>
        Code: 1
        Log: /tmp/cmdag/...
        Output:
            some output
            only shown for failed and running commands
            some more output (truncated to N last lines)
```

If failed command output was truncated, "Output:" label is switched with "Output (truncated):".

If `--ui=tui`, summary is colored, otherwise not.

# Logs

Each command and condition output is logged in tmp directory (<log-dir>/<run-id>/<task-name-sha1>/(commands|conditions)/<index>.log).
Run ID is UUIDv7, generated at the start of the execution, naturally sorted by time.
Index (1-based) is within the list of either commands or conditions, so they never collide.
Log file contains both stdout and stderr, each line is prefixed with `[out]` or `[err]`, followed by `[timestamp]` in milliseconds (e.g. `[out] [1798629396000] text`). Only valid text (UTF) is supported, everything else is replaced with a placeholder (`<invalid utf-8>`).
Logs are written as they are generated by the command, small buffer contains `tail-lines` truncated lines in memory, on-disk logs contain full output.

# Communication

Ctrl+C interrupts all running tasks and finishes `cmdag` normally.
Second interrupt signal causes main process to exit without waiting for any leftover tasks (orphan children). Before exiting it prints system message describing which commands were not awaited properly and the summary (interrupted tasks are considered failed).

`cmdag` exit code is derived from DAG execution:

    - all tasks completed/skipped, --help, --version -> 0
    - any task failed or single interrupt -> 1
    - no tasks were selected for execution -> 2
    - spec couldn't be found -> 3
    - spec couldn't be parsed or invalid CLI flags (including validation errors like duplicated aliases, circular dependencies, unknown TOML keys, etc.) -> 4
    - double interrupt -> 130

# Development

Project development is isolated to a devcontainer.
All required dependencies and tools are configured for the devcontainer, so contributing to the project is frictionless.
GitHub CI runs tests in the same devcontainer.

# Technology

Written in Rust.
Entire project compiles into a single binary.
Distribution/installation is trivial via `cargo`.
Unix/macOS only, Windows is not supported.

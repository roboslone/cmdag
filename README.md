# cmdag

Run named tasks from a declarative `tasks.toml` DAG: dependencies, glob selection,
env/dir expansion, per-command logs, concurrency, conditions, and either a TUI
summary or a JSON event stream. Single Rust binary, Unix/macOS only.

## Demo

[![cmdag demo](docs/cmdag-demo.gif)](https://asciinema.org/a/1277563)

[Watch the full recording on asciinema](https://asciinema.org/a/1277563)

## Install

Prebuilt binaries are published with GitHub releases. Install with
[cargo-binstall](https://github.com/cargo-bins/cargo-binstall), which downloads
the matching binary instead of compiling:

```sh
cargo install cargo-binstall --locked   # one-time; or use its standalone installer
cargo binstall cmdag
cmdag --version
```

If no prebuilt asset exists for your target, cargo-binstall falls back to
compiling from source. Manual downloads are available in the
[releases page](https://github.com/roboslone/cmdag/releases).

You can also build/install from source:

```sh
cargo install --locked cmdag
# or, from a checkout:
cargo install --path .
# or, using the repository directly:
cargo install --git https://github.com/roboslone/cmdag
```

Prebuilt binaries cover Linux x86_64/aarch64 and macOS arm64/x86_64.
Unix/macOS only; Windows unsupported.

## Usage

```sh
cmdag                                     # list tasks (exit 0)
cmdag 'update:*'                          # run tasks matching a glob (or alias)
cmdag --spec path/to/tasks.toml build test
cmdag --ui json --concurrency 4 --log-dir ./logs --tail-lines 20
cmdag --ui tui --show-tree 'failed:*'
```

Options: `--spec <path>`, `--ui tui|json`, `--concurrency <n>` (0 = unlimited),
`--log-dir <dir>`, `--tail-lines <n>`, `--show-tree`, `--show-output`,
`--progress <bool>`, `--dir <dir>`, and positional glob patterns. Spec options
use the same names in kebab-case (`log-dir`, `tail-lines`, `show-tree`,
`show-output`, `progress`, `concurrency`, `dir`, `env`, `ui`). CLI > spec > default.

`--dir` is the base directory for spec discovery/resolution (default: cwd) and
the default task working directory. A relative `--spec` resolves against `--dir`,
and a missing `.toml` suffix is inferred (`dev` → `dev.toml`, falling back to an
extension-less file). Without `--spec`, cmdag uses `<dir>/tasks.toml`; there are
no home-config or upward searches. The spec option `dir` remains the global task
working directory (resolved relative to the spec file); CLI `--dir` overrides it,
and a task's own `dir` wins over both.

Spec discovery: `--spec` path (relative to `--dir`, `.toml` inferred) or
`<dir>/tasks.toml` (default cwd). A directory passed as `--spec` is invalid
(exit 4); a missing spec exits 3.

## Spec example

```toml
[options]
ui = "json"              # tui | json; omitted = auto (TUI on a TTY, JSON otherwise)
show-tree = false
show-output = false
progress = false            # show the TUI progress bar
concurrency = 0           # 0 = no limit
log-dir = "/tmp/cmdag"
tail-lines = 5
dir = "${HOME}/projects"  # optional global cwd; CLI --dir overrides; task dir wins
env = { SHELL = "/bin/sh" }  # process < global < task, per key

[tasks.build]
desc = "Build the project"
cmd = ["cargo build", "cargo test"]
alias = "b"
dependencies = ["deps"]

[tasks.deps]
cmd = "cargo fetch"

[tasks.deploy]
condition = "test -d ${HOME}/.config"
cmd = "echo deploying"
env = { FOO = "bar", BAR = "${FOO}-baz" }
dir = "~/.local/share/cmdag"
```

Multiple `cmd`/`condition` values must be arrays; repeated TOML keys are parse
errors. All task fields are optional; an empty task is valid (flow control).

Names/aliases are globally unique, may not shadow a task name, may not contain
glob metacharacters or control characters, and are capped at 128 characters.

## Behavior

- Selection: patterns are OR'd, match names and aliases, close over dependencies,
  dedupe tasks, and order deterministically (topsort, ties by name). No match exits 2.
- Execution: conditions run before commands, in order, stopping at the first
  non-zero; a failed condition or dependency skips the task and its dependents
  while independent branches continue; commands stop at the first failure.
- Shell: the effective `SHELL` (process < global < task, default `/bin/sh`) runs
  `<shell> -c <text>`. Commands/conditions inherit the task env and dir.
- Env expansion: `${NAME}` and `${NAME:-default}`; defaults apply only when unset,
  empty-but-set is kept, unset without default is empty. Expansion is not shell
  evaluation. Order: process → global env → global dir → task env → task dir.
- Logs: written under `--log-dir`; the last `--tail-lines` lines feed the TUI
  summary/failure tails and the JSON `tail`/`truncated` fields. JSON writes the
  raw event stream to stdout (one object per line): lifecycle, every output
  line, command completion with log/tail/truncated, task completion with skip
  reason/dependency, and a final `run_finished` with full results. JSON does
  not print a TUI summary. The TUI renders the live graph and prints a summary
  on exit. `plain` was removed; use `json` for non-interactive output.
- Signals: the first SIGINT kills running process groups, stops new work, skips
  pending tasks, and exits 1 (TUI prints the summary; JSON emits
  `run_finished` with `interrupted: true`); a second SIGINT exits 130. SIGTERM/
  SIGHUP stop the run and exit 143/129 without a summary or `run_finished` (the
  TUI restores the terminal).

## Exit codes

| Code | Meaning |
| --- | --- |
| 0 | success, listing, `--help`, `--version` |
| 1 | a task failed or a single interrupt |
| 2 | no tasks selected |
| 3 | spec not found |
| 4 | invalid CLI/spec/unknown keys/cycles/unknown deps, or TUI started without a TTY |
| 130 | second interrupt |

## TUI

Use `--ui tui` (or let it auto-select on a TTY). `T` toggles the tree/completed
commands, `O` toggles output blocks, `p`/`P` toggle the progress bar, arrows/`j`/`k`/PageUp/PageDown/Home/End
scroll, and `g` returns to the live entry. The default view is minimal (task line
+ running command); tree view shows completed commands for running and finished
tasks plus pending commands as dim `·` with a blank timer. The progress bar is
off by default and enabled with `--progress true` or `[options] progress = true`.
It sits under the header as `―` dashes: a fixed per-position gradient (first dash
blue, last position green) over the filled prefix, DarkGray for the unfilled part,
and solid red when any task has failed. Its width follows the timer column, not
the header. Timers and counters right-align to the header/content edge; the
timer column is sized to the longest timer, with two columns between a counter
and its timer. The header and the bar share one aggregate: `[done/total]` commands
(conditions excluded), so they advance per command, not per task. The summary
includes the bar only when it was enabled (or toggled on) at exit; that bar uses
the same command counts and is full when every command completed (partial on
interrupt), and red on failure. TUI task titles
include a completed-command counter for running and failed tasks (`n/total`,
counting only successfully completed commands; the running command and any
failed command are not counted, and conditions are not counted). Pending,
skipped, and succeeded tasks omit the counter; zero-command tasks always omit
it. In the summary, counters share one width, carry no brackets, and are
right-aligned in their own column immediately before the timer; skipped/pending
tasks have no counter and keep their names left-aligned. The TUI summary's
non-tree fail block shows only the failing command; the tree summary includes
completed commands. Conditions aren't rendered. Output is
line-based; a partial line appears when it completes. Ctrl+C: the first press interrupts and exits 1 (TUI prints the summary; JSON
emits `run_finished` with `interrupted: true`); a second exits 130. `--ui tui`
without a TTY exits 4; non-TTY runs auto-select JSON and stream events without
a TUI summary. See [docs/event-system.md](docs/event-system.md) for the event
schema and UI selection rules.

By default the TUI runs on the normal screen: a fixed-height inline block
anchored at the cursor row, immediately after prior content (no blank
separator). On exit the summary replaces the block at the same row (no blank
line above the header; no alternate-screen swap);
`--alternate-screen` opts into the old full-screen alternate-screen TUI. The
block is capped by the rows below the cursor and reserves the running command's
output tail when output is on; when the terminal is too small it caps the block
and scrolls the list internally.
Ctrl+C: the first press interrupts and exits 1 with the summary; a second exits
130. SIGTERM/SIGHUP exit 143/129 without a summary and restore the terminal.

## License

MIT — see [LICENSE](LICENSE).
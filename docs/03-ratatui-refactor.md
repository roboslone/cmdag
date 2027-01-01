# Ratatui TUI refactor: proposal and work plan

> Status: DONE / HISTORICAL ONLY. The ratatui inline-TUI refactor described
> here is implemented. This file is kept for history only and is not a current
> plan; do not follow it as a todo. See
> [tui-normal-screen.md](tui-normal-screen.md) for the current spec and
> implementation notes.

Status: proposal only (original text, retained for history). No refactor code
has been started at the time this document was written. This document was the
handoff for a fresh session.

Current baseline: branch `main`, commit `e5233e3` ("Animate running marker at
~2.5 fps without row clears"). `Cargo.toml` uses `crossterm 0.28`; `src/tui.rs`
implements the TUI by hand. The full suite passes at this commit, but one earlier
full-suite run hit a flake in `tui_double_ctrl_c_exits_130` (exit `1` instead of
`130`); isolated runs of that test pass 3/3. Harden that test before relying on
the live suite.

## Goal and non-goals

Replace the hand-written crossterm renderer with ratatui, keeping the user-visible
behavior:

- animated 8-dot running marker (flux frames; `⣟` is one frame);
- task/command tree and compact/non-compact views;
- show/hide output (`o`/`O`) and tree (`t`/`T`), follow (`g`), scrolling
  (`j`/`k`, PageUp/PageDown, Home/End);
- right-aligned timers in a fixed-width column, truncation that does not shift
  text, compact 4-space command indentation;
- partial/live output, completed commands before running commands, pending/skipped
  commands, counters, failed output, final colored summary;
- first Ctrl+C interrupts and exits `1`, second exits `130`; TUI requires a TTY
  (exit `4` otherwise); commands must not inherit the terminal stdin;
- plain/non-TTY output unchanged; engine (`src/exec.rs`) behavior unchanged.

Non-goals for this refactor: changing task execution semantics, adding mouse
support, changing the summary output, or requiring a terminal that ratatui does
not support. The refactor should be a branch with an easy revert to `e5233e3`.

## What ratatui gives and what it does not

Ratatui renders into a `Buffer` and diffs the previous frame before handing a
`Backend` the changes (`Terminal::draw`). That is the right mechanism for a
spinner: only the changed cells/rows need to reach the terminal. It also supplies
layout, widgets, styles, and a terminal abstraction, so the project can drop the
manual ANSI string builder, `fit_line`, `plan_draw`, and the row/cell diffing
machinery.

Ratatui does **not** fix:

- SSH latency, link bandwidth, or a terminal that repaints slowly. It reduces
  bytes per frame when the diff is small, but the UX still depends on the
  terminal/transport and on how often the app chooses to redraw.
- Real terminal quirks. The devcontainer has PTY emulation, not a real xterm/
  Ghostty/SSH session. Keep PTY integration tests and manual/SSH smoke tests.
- Flaky timing tests. Live tests still need waits/retries designed carefully; do
  not treat "no `ESC[K` in a capture" as a universal pass/fail assertion.

The current running marker is an 8-dot braille flux animation
(`⣾ ⣷ ⣯ ⣟ ⡿ ⢿ ⣽ ⣻`); the tick drives it. The main work is preserving the current exact layout
and test expectations, not just replacing `execute!` calls with a widget.

## Current behavior to preserve

`src/tui.rs` (about 1,340 lines) currently:

1. Checks stdin/stdout are terminals; exits `4` with a message if not.
2. Runs `Engine` in a worker thread; `snapshot_live()` supplies task results and
   the running command; `snapshot()` supplies the final results.
3. Enables raw mode, enters the alternate screen, hides the cursor, and uses
   `stdout` directly.
4. Loops every 100 ms (`FRAME_INTERVAL`). The running marker cycles the 8-dot
   flux frames; the loop tick advances it. It builds a `Vec<String>` of ANSI-colored lines with
   `build_lines_with_current`, applies `fit_line`/width/truncation, a 16-column
   timer column (`TIMER_WIDTH`), and a 60-character command-label limit.
5. Computes a row diff with `plan_draw`: full redraw on first/resize, otherwise
   updated rows plus cleared leftovers. Rows are padded with trailing spaces and
   written with absolute `MoveTo`; there are no per-row `Clear(UntilNewLine)`
   calls. This was the flicker mitigation from `561b77e`/`e5233e3`.
6. Handles `t`/`T`, `o`/`O`, `g`, `j`/`k`, PageUp/PageDown, Home/End. Ctrl+C is
   delivered as a key in raw mode and re-raised as `SIGINT` so the engine's
   first/second interrupt logic and exit codes `1`/`130` apply.
7. On exit, leaves the alternate screen, shows the cursor, disables raw mode,
   prints the colored summary, joins the engine, and returns `130` for a double
   interrupt or the engine/TUI exit code otherwise.

Important details that easy refactors tend to lose:

- timer width/column behavior, including narrow widths (`width <= 16` truncates
  the head instead of adding a timer);
- tree indent (4 spaces per level), command indent (4 spaces), compact vs tree
  spacing, and counters only for running/failed tasks;
- ANSI-aware line truncation/padding for colored output;
- live output tail and the "last executed command" display rules;
- follow behavior: keep the live command in view, and do not let a transient
  empty snapshot wipe the screen;
- final summary is printed after leaving the alternate screen, not inside it.

## Proposed structure

Keep the engine and plain-output paths untouched. Split the TUI rather than
growing one file:

- `src/tui/model.rs` (or a module inside `src/tui.rs`): pure conversion from
  `Engine` snapshots + options + terminal size into a frame model. Prefer
  structured lines/spans over ANSI strings. Include metadata needed by scroll/
  follow (which line is the live command) rather than searching for a command
  substring with `rposition`/`contains`.
- `src/tui/render.rs`: ratatui widgets/layout. First choice: build `Vec<Line<'static>>`
  / `Text` and render with `Paragraph`, preserving the current flat scrolling
  model. Use `List`/`ListState` only if the interaction model changes; the current
  UI is a flat scrollable list, so a `Paragraph` is usually the smaller parity
  risk. Preserve truncation-vs-wrap semantics; ratatui's default wrapping is a
  likely behavior change.
- `src/tui/terminal.rs` or `loop.rs`: raw/alternate-screen setup/restore, event
  loop, resize, input, signals, spinner tick, draw/error handling, exit code.
- `src/tui/ansi.rs` (only if needed): command-log ANSI handling. Decide whether
  log ANSI is preserved, stripped, or converted to spans. Ratatui `Text` will
  show escape sequences literally if passed raw, so the current
  `paint`/`fit_line` behavior needs an explicit policy.
- Tests: `src/tui/render_tests.rs` or `tests/ratatui_render.rs` for `TestBackend`
  frames; keep/extend `tests/tui_live.rs` for PTY behavior.

Dependencies: add `ratatui` with a pinned compatible version. Ratatui's backend
uses crossterm; keep a single crossterm version in the lockfile. Decide whether
to use ratatui's re-export or keep the direct `crossterm` dependency for
`enable_raw_mode`, alternate screen, and events; either is fine, but verify the
version pair and MSRV against `rust-version = "1.101.0"`. A spike should run
`cargo add ratatui`/lock resolution before committing to a version.

## Rendering migration notes

- **ANSI/log output**: current command output is wrapped in DIM and passed through
  ANSI-aware truncation. Ratatui needs `Span`/`Style` or stripped text. Preserving
  command ANSI is the riskiest parity item; add a test with colored/ANSI output.
  If preserving ANSI is not required, stripping is simpler and more predictable;
  call this an explicit product decision.
- **Width/unicode**: the current `visible_width` counts chars, not display cells.
  Ratatui generally uses unicode width. Braille glyphs (including the 8-dot flux frames) are usually width 1, but emoji/wide characters in command output can change alignment/truncation.
  Add tests for wide/ambiguous characters if the specs allow them; otherwise note
  the behavior difference.
- **Timer column**: the fixed 16-column timer is the trickiest parity item.
  Preserve the rule: if width <= 16, truncate the head; otherwise pad/truncate
  the head and right-align the timer. A `Line` with a padding span can do this;
  do not let ratatui layout reflow the timer independently.
- **Tree/indent/counters**: keep the line-building rules in the model layer, not
  inside widget callbacks. The existing unit tests (`tree_shows_*`,
  `counters_*`, `plain_view_*`, etc.) are good parity tests; port them to the
  structured model and add ratatui buffer assertions for styles/spans.
- **Scroll/follow**: the current offset is a line index over the full rendered
  list, with follow adjusting to the live line. Keep that model; map it to
  `Paragraph::scroll((offset, 0))` or an equivalent list state. Replace the
  `live_line_index` substring heuristic with a model field/index. Test `g`,
  `j`/`k`, page keys, Home/End, resize while following, and the small-viewport
  cases.
- **Full redraw/resize**: first frame and resize need a full redraw; ratatui may
  handle autoresize, but verify. Do not rely on the old `plan_draw` semantics.
  Keep a full-redraw flag/terminal clear if needed; ratatui's diff should not
  blank rows on steady-state updates.
- **Running marker**: cycle the 8-dot braille flux frames
  (`⣾ ⣷ ⣯ ⣟ ⡿ ⢿ ⣽ ⣻`); `⣟` is one frame. Ratatui draws every loop or only
  when dirty; test that the glyph changes and that the rest of the frame is
  stable. A 10 fps timer and a 2.5 fps spinner can remain distinct concerns.

## Terminal lifecycle, input, and signals

- Use `ratatui::init`/`ratatui::restore` or manual
  `enable_raw_mode`/`EnterAlternateScreen`/`Hide`/`CrosstermBackend`/`Terminal`.
  Prefer a guard/cleanup path that restores the terminal on panic/error and on
  normal exit; verify the existing `run_tui` exit paths and the final summary
  printing order. `ratatui::init` convenience behavior is worth checking before
  adopting it, because the project has specific first/second Ctrl+C exit codes
  and summary behavior.
- Keep crossterm events/raw mode if ratatui does not cover them; avoid duplicate
  crossterm major versions. The TUI should still check TTY-ness and exit `4`.
- Keep Ctrl+C as a key -> `SIGINT` re-raise (or map to the same engine interrupt)
  so the existing first/second interrupt behavior is preserved. Do not let ratatui
  or the default signal handler bypass `double_interrupt`.
- Handle `Resize` by requesting an autoresize/full redraw and updating the
  viewport/offset. Test while following and while scrolled back.
- Keep `stdin_null: true` for commands and the "commands do not inherit terminal
  stdin" test. Ratatui must not move terminal input into command processes.
- On exit, leave alternate screen, show cursor, disable raw mode, print summary,
  join engine, return the right code. Add a panic/cleanup test if practical.

## Testing: live frames and what improves

Yes, ratatui should make frame-level testing better, but it does not replace real
terminal/SSH testing.

### Unit/frame tests with `TestBackend`

Use `ratatui::backend::TestBackend` plus `Terminal::new`/`draw` to render
deterministic frames with no PTY. Benefits:

- assert the full buffer/cells/spans, not raw escape substrings;
- run spinner/timer sequences deterministically (inject frame/time or call the
  render model directly);
- test narrow/normal/large sizes, resize targets, tree/compact views, counters,
  truncation, timer width, and scroll/follow without timing flakiness;
- snapshot screens/buffers if a snapshot crate is added (e.g. `insta`), or write
  focused cell/span assertions to avoid snapshot churn.

Limitations: `TestBackend` does not exercise crossterm/raw mode/alternate screen,
PTY window resizing, real terminal escape handling, or SSH. Keep PTY tests for
those.

### PTY/live tests

Keep `tests/tui_live.rs` and the existing `pty`/`vt100` harness. Upgrade it:

- use the existing `vt100` parser to assert **screen contents**, not raw bytes;
  current tests mostly search raw output for `b"for i in"`/`b"line3"`; ratatui
  may emit different diff/escape sequences, so raw-substring assertions are
  brittle. Add a `screen()` helper and line/region assertions; keep a few smoke
  tests for exit codes/summary.
- test first frame, live partial output, completed commands before running,
  small viewport/follow, resize, narrow truncation, toggles, Ctrl+C exit `1`,
  double Ctrl+C exit `130`, non-TTY exit `4`, command stdin isolation, and plain
  mode unchanged;
- add frame sampling/dump helpers (poll the PTY and print/dump the screen) for
  debugging; use generous timeouts and deterministic where possible;
- harden `tui_double_ctrl_c_exits_130`. The current test sends the second Ctrl+C
  20 ms after the first and expects the shutdown still to be in flight. That
  produced a full-suite flake (`1` instead of `130`) while isolated runs passed.
  Synchronize on a reliable observable (summary/first exit or a test hook) or
  make the second interrupt deterministic; do not just increase retries.
- test alternate-screen/raw-mode cleanup/exit behavior as far as the PTY allows;
  a real terminal emulator/SSH matrix is manual/CI-external.

### Flicker/performance

- Ratatui's diff should reduce full-row rewrites, but flicker is perceptual and
  transport-dependent. Measure before/after with an 8 s PTY capture: bytes,
  full-clear/`ESC[K` counts, frame timing, and screen samples; compare with the
  current build on the same spec/PTY size. Do not assert a specific byte count
  in unit tests; use benchmarks/manual measurements for the release note.
- Keep the 10 fps loop/2.5 fps spinner initially, then tune if ratatui's draw
  cadence allows. The goal is correct incremental frames, not a hard FPS target.
- Test over SSH/Ghostty manually; the devcontainer cannot reproduce network
  latency or a real terminal's repaint behavior.

## Devcontainer and CI limitations

Observed/current constraints:

- The devcontainer is `rust:1-bookworm` plus rustup `1.101.0` with rustfmt/clippy
  (`.devcontainer/Dockerfile`). It is a **Linux x86_64 container**; the workspace
  is bind-mounted and builds/tests run as root with
  `docker run --rm -v "$PWD":/workspace -w /workspace cmdag-dev:latest ...`.
  It is not a macOS environment and not an interactive host terminal.
- CI builds the devcontainer image and runs `cargo fmt --check`,
  `cargo clippy --all-targets -- -D warnings`, and `cargo test` in it. Release
  builds Linux x86_64 in the devcontainer and macOS/arm natively on their
  runners. The devcontainer therefore does **not** validate macOS/arm release
  binaries or macOS terminal behavior; the release matrix still needs those
  builds/smoke tests.
- `cargo build --offline` currently fails (`no matching package named 'chrono'`)
  because the needed crates/registry cache are not available offline. Ratatui
  adds more downloads/compile time. The first build after adding it needs network
  or a warmed image/vendor directory; update the image/CI or vendor dependencies
  if offline builds are required. `Cargo.lock` must be updated/committed.
- Clean release builds are slow (about 46 s observed for the current project;
  `cargo clean`/rebuilds add more). Ratatui will increase compile/download time;
  CI and iteration costs go up. The devcontainer image may be stale after a
  Dockerfile/toolchain change; rebuild `cmdag-dev` locally. CI builds its own
  image, so keep the Dockerfile/toolchain in sync.
- PTY tests run inside the container through the `pty` crate, with
  `TERM=xterm-256color`, explicit winsize, and `vt100` parsing. That works for
  ratatui's crossterm backend, but it is emulation: no real xterm/Ghostty/SSH,
  no network latency, no macOS terminal behavior, no GUI/visual inspection, and
  no guarantee about every terminal's clear/scroll/wide-character semantics.
  The agent/CI runs `docker run` non-interactively; the tests fork PTYs rather
  than relying on the outer TTY.
- Ratatui is pure Rust/ANSI and likely needs no new system packages, but verify
  in the image/CI (and for any backend/parser dependency). If a new system
  dependency or toolchain MSRV is needed, update `.devcontainer/Dockerfile`,
  CI, and the release toolchain matrix together.
- `cargo fmt --check`/clippy `-D warnings` are CI gates; ratatui code should meet
  them before commit. Keep the `rust-version`/MSRV check if ratatui's MSRV is
  higher than 1.101.0; otherwise pin an older ratatui or update the toolchain in
  all places (devcontainer, CI, release).
- Live TUI tests are timing-sensitive and the suite has a known double-Ctrl+C
  flake. The devcontainer does not make those more reliable; fix the test
  synchronization and run the live tests repeatedly/with the release build before
  calling the refactor done.

## Work plan

1. **Spike (no production behavior change)**
   - Branch from `e5233e3`; add ratatui, resolve versions/lock/MSRV, build.
   - Render the current screen model (or a minimal copy) with ratatui; compare
     `vt100` screen output/PTY behavior and timing against the current binary.
   - Decide: replace vs feature-flag; ANSI policy; `TestBackend`/PTY test split;
     ratatui version and backend/event approach.
   - Record build/test times and any dependency/toolchain issues.
2. **Terminal lifecycle/event loop**
   - Add terminal setup/restore/guard, event loop, resize, input, spinner tick,
     draw/error paths; keep the engine and plain output unchanged.
   - PTY smoke: startup, first frame, exit codes `0`/`1`/`130`, non-TTY `4`,
     summary after leaving alternate screen, command stdin isolation.
3. **Port rendering**
   - Build the structured frame model from engine snapshots; port line/tree/
     indent/timer/counter rules; add `TestBackend` parity tests.
   - Port ratatui widgets/layout; preserve truncation/wrapping/width behavior.
   - Add ANSI/wide-character tests or explicitly choose stripping.
   - Port/adjust existing unit tests; replace ANSI-string assertions with
     structured/spans/buffer assertions where appropriate.
4. **Live behavior and test harness**
   - Update `tests/tui_live.rs` to screen-level assertions; add live frames,
     resize, toggles, follow, Ctrl+C, non-TTY; fix the double-Ctrl+C flake.
   - Run the full suite repeatedly; add flicker/perf captures; compare bytes/
     clears/frame timing with the baseline.
5. **Cleanup/rollout**
   - Remove the old row/ANSI diff path (`plan_draw`, `pad_to_width`,
     ANSI-grid code if present) and dead helpers once parity is proven; keep
     crossterm only for what ratatui does not cover.
   - Update docs/changelog; run fmt/clippy/tests/release builds; manual/SSH smoke;
     release only after acceptance criteria.

## Acceptance criteria

- `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, and the full
  suite pass in the devcontainer/CI.
- All 15 live TUI tests pass (or the intended replacement) with screen-level
  assertions, including first frame, live partial output, resize/narrow/small
  viewport/follow, toggles, Ctrl+C `1`, double Ctrl+C `130`, non-TTY `4`, and
  command stdin isolation.
- The 8-dot spinner animates (including `⣟` as one frame); the rest of the frame
  does not visibly flicker on the same PTY/manual checks; incremental frame output
  is materially smaller than the current full-row approach in the flicker/perf capture.
- Task/tree/indent/timer/counter/compact-view behavior matches the current
  binary on representative specs, including ANSI/wide-character cases or an
  explicit documented difference.
- Release builds for all current targets succeed; macOS/arm smoke/manual checks
  are done because the devcontainer is Linux-only.
- No changes to engine execution semantics, plain output, log format, or exit
  codes outside the TUI.

## Open questions for the fresh session

- Ratatui version/backend and whether to keep a direct `crossterm` dependency
  or use ratatui's re-export; feature-flag vs replace.
- Preserve command-log ANSI, strip it, or convert it to spans.
- Flat `Paragraph` vs `List` for the scrollable task/command/output stream; how
  to preserve the exact timer column and truncation.
- Snapshot crate (insta vs custom) and how much live-test harness to rewrite.
- Whether to keep the old renderer behind a feature flag for rollback; I would
  avoid a dual backend unless the spike shows parity risk is too high.
- Offline/vendoring strategy and whether the devcontainer/CI needs rebuilding
  before the refactor starts.
- How to make the double-Ctrl+C test deterministic without weakening the
  first/second interrupt semantics.
- Performance/flicker acceptance threshold and how to report SSH/manual checks.
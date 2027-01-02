# TUI: normal screen by default (inline block, alternate screen opt-in)

Status: implemented and verified. This
is the current spec/implementation record, not a plan. Default: primary screen
with an inline live block; alternate screen is an explicit `--alternate-screen`
opt-in. Decisions are recorded below; there are no blocking open questions.
Implementation deviations and limits are under "## Implementation notes" before
References. The original proposal is kept at `docs/03-ratatui-refactor.md`
for history; it is done and superseded by this doc.

Output-mode status: `plain` was removed. `json` is the non-interactive UI and
the non-TTY default; this doc remains the TUI layout/behavior spec. See
`docs/event-system.md` for the event contract, JSONL output, and UI selection.

## Why

- The current TUI enters the alternate screen, runs full-screen, leaves it, and
  prints the summary. The desired default is the normal screen/scrollback with a
  buildx-style inline block and no screen swap/restore.
- Keep the alternate screen as an opt-in that reproduces the current
  full-screen behavior.
- This is **not a ratatui limitation**. The alternate screen is a terminal
  escape sequence the application opts into; ratatui renders cells to a backend
  and can render on the primary screen. What changes is the layout/anchor/geometry
  and the cleanup contract, not the rendering capability.

## Current baseline (verify before changing)

Entry point: `src/tui/terminal.rs::run_tui`.

- Requires stdin/stdout to be TTYs; exits `4` otherwise.
- Runs the engine in a worker thread; polls `snapshot_live()` every ~100 ms.
- Enables raw mode, enters the alternate screen, hides the cursor, creates a
  `ratatui::Terminal<CrosstermBackend<...>>`.
- Renders a full-screen header/list; handles `t`/`T` (tree), `o`/`O` (output),
  `g` (follow), arrows/j/k/PageUp/PageDown/Home/End, and Ctrl+C (re-raised as
  SIGINT; first exit 1, second 130).
- On exit: leaves the alternate screen, shows the cursor, disables raw mode, then
  prints the summary via `summary::print_summary`.
- The summary is TUI-only; plain mode prints system messages and does not print
  the summary. Execution/logging/exit-code behavior is separate.
- Presentation constraints to preserve: live TUI output is gray with child ANSI
  stripped; summary fail-block output is white; zinit-style CR line splitting and
  256/truecolor handling stay intact; counters/header/timer formatting stays
  intact.
- `src/tui/model.rs` / `render.rs` are the pure/render layers;
  `src/tui/tests.rs` has unit tests; `tests/tui_live.rs` is the PTY/vt100 live
  suite.
- `tests/tui_live.rs::tui_ctrl_c_interrupts_run_and_prints_summary` splits captured
  output on `\x1b[?1049l` to get the post-TUI summary; that must change.
- `tests/exec.rs` has a `script`-based test asserting `\x1b[?1049h` (around line
  861); it must target the `--alternate-screen` path or be split, or the default
  path will fail.

Repo state: branch `main`, based on `55a0850` (Release 0.1.10). This doc and
`docs/devcontainer-limitations.md` are part of the TUI work commit. The original
proposal is kept at `docs/03-ratatui-refactor.md` for history (it is done and
superseded by this doc; it describes the pre-port `src/tui.rs`). `TODO.md`
and `TASK.md` are restored as historical docs at `docs/01-todo.md` and
`docs/02-task.md`.

Build/test, verified at `55a0850` (devcontainer image `cmdag-dev:latest`):

```sh
# one-shot (rebuilds each run, no cache)
docker run --rm -v "$PWD":/workspace -w /workspace cmdag-dev:latest \
  bash -lc 'cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test'

# incremental (recommended): keep the build cache in a named volume
docker volume create cmdag-target   # once
docker run --rm \
  -v "$PWD":/workspace -w /workspace \
  -v cmdag-target:/tmp/target -e CARGO_TARGET_DIR=/tmp/target \
  cmdag-dev:latest \
  bash -lc 'cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test'
```

Never use `/workspace/target` for builds: it is bind-mounted from the macOS host,
so it would write Linux aarch64 artifacts into the host target directory (the
host `target/debug/cmdag` is already a Linux ELF). Use `CARGO_TARGET_DIR=/tmp/target`
plus the named volume. Full details/limitations:
`docs/devcontainer-limitations.md`. Baseline: fmt/clippy clean, 128 tests pass
(44 unit, 21 cli, 25 exec, 17 tui_live, 21 validate).

## Decisions (locked)

1. **Layout:** inline block on the primary screen (Option B), not full-screen.
   Keep the interactive features: header/counters, `t`/`T` tree, `o`/`O` live
   output, `g` follow, `j`/`k`/PgUp/PgDn/Home/End inside the block, timers,
   per-task counters, partial output, narrow/wide/resize, running/completed
   ordering. Output scrolls/truncates inside the block; full logs are on disk
   (`--log-dir`, `--tail-lines`, default 5), so the block need not retain
   everything.
2. **Terminal mode:** default primary/normal screen, no alternate screen.
   `--alternate-screen` (CLI flag only, no spec schema change) reproduces the
   current full-screen alt-screen TUI: enter, run, restore the prior screen on
   exit, print the summary after leaving. Non-TTY `--ui tui` still exits 4;
   non-TTY auto-selects plain.
3. **Start:** below the current cursor; do not clear/overwrite prior content. The
   block is top-anchored below the start offset. If the terminal must scroll to
   make room, prior content goes to scrollback (accepted). If the reserve does not
   fit, cap the block height and scroll the list internally (prior content
   stays); scrolling once at start to free rows and use the full height is an
   alternative, not the default.
4. **Geometry:** ratatui `Viewport::Fixed`, set once at TUI start.
   `R = min(structural_max(active mode) + header, rows available below the start
   offset)`. Structural max is an upper bound: header + 1 line per selected task +
   (tree: all `all_commands` lines per task; compact: one live command line if a
   task is running). `all_commands` is known at task creation (`exec.rs:207`);
   conditions are not rendered; skipped tasks only reduce the count. Output is
   **not** reserved — it scrolls/truncates inside the fixed block. If the terminal
   is too small, cap `R` and scroll the list internally (follow pins the running
   task); do not grow past the screen.
5. **Resizes:** `Fixed` does not autoresize, and `t`/`T` changes structure.
   Recompute `R` and resize once on `t`/`T` (clears/redraws the viewport, then
   diffs), and once on terminal resize. Grow downward or scroll first so the rect
   never overlaps prior content. No resize during execution for output (output
   scrolls inside the block). Summary: one final resize/full-area draw at exit if
   the summary does not fit; not per-frame.
6. **Diffing:** keep ratatui diffing. Fixed geometry during execution; output,
   scroll, and status are buffer changes and diff normally. The pre-diff versions
   flickered constantly; do not remove diffing. Ratatui 0.30.2; `Viewport::Inline`
   is unsuitable for the live block because its height is fixed per `Terminal`
   (resize keeps the height), so `Fixed` + `terminal.resize` is the mechanism.
   `Fixed` resize clears the viewport, so keep resizes to explicit state changes
   (start, `t`/`T`, terminal resize, summary).
7. **Summary:** replaces the final live block, not appended. Clear the visible
   block and draw the summary there; if the summary is taller, one final resize to
   the available height/full-area draw; if still taller, let it scroll. Do not
   try to clear scrolled-off rows. For `--alternate-screen`, keep the old behavior
   (summary after leaving the alt screen).
8. **Signals/cleanup:** first SIGINT -> exit 1 with summary; second -> 130;
   normal completion -> summary. Clean up raw mode/cursor/SGR on all TUI exit
   paths (guard; SIGKILL/closed PTY not guaranteed). On the normal path there is
   no prior-screen restore; the final block/summary is the contract.
9. **Preserved:** engine/plain/logging/execution/exit codes unchanged; plain
   prints no summary; exit codes 0/1/2/3/4/130. Live gray/child-ANSI-stripped,
   summary fail white, zinit CR splitting, 256/truecolor, counters/header/timer
   formatting. `o`/`O` toggles live/currently-running output; failed-command
   output is always shown (current behavior — confirm if you want `o`/`O` to hide
   it too).
10. **Process:** no push/tags/publish until the user says; local builds only;
    release/version/changelog only on request. Do not publish just to land this.

## Design / implementation outline

1. Terminal setup/teardown
   - TTY check -> exit 4; raw mode for keys; default: no alternate screen.
     `--alternate-screen` routes to the old full-screen alt path (enter, run,
     restore, summary after leave). Route the mode explicitly; normal must not
     require a flag.
   - Keep the crossterm backend/loop structure where possible. If using
     `ratatui::init()`/`restore()`, note that they default to alternate screen/raw
     mode; cmdag currently uses crossterm directly, so keep that or account for
     the alt screen explicitly.
   - Guard: disable raw mode/show cursor/reset SGR on panic/error/exit paths;
     print the summary only on the normal engine/TUI exit path and after cleanup.
     SIGKILL/terminal closure are not guaranteed.
2. Block layout and geometry
   - Compute the active-mode structural max at start (header + task lines + tree
     command lines or compact live command line). `R = min(max + header,
     available below the start offset)`. Create the `Fixed` viewport once,
     top-anchored below the start offset.
   - Header (counters/run id/spec path) + list. The list holds task lines; tree
     adds all command lines (completed/live/pending) plus output for failed
     commands and live output when `o`/`O` is on; compact adds the running
     command and its live output when `o`/`O` is on, plus failed-command output.
     Preserve current ordering, counters, timers, and truncation.
   - Output: append/scroll inside the fixed block; truncate to the block/tail;
     full logs on disk. `o`/`O` toggles live output; failed output stays. When the
     list exceeds `R`, scroll internally; follow pins the running task;
     `j`/`k`/PgUp/PgDn/Home/End scroll the list, not the terminal; `g` toggles
     follow.
   - Contract: the block owns the live view; the terminal scrollback holds prior
     content and any block lines that scroll off due to resize/scroll. App
     scrolling is the block's list; terminal scrolling during normal execution is
     not the primary navigation. If a resize grows the block and it would overlap
     prior content, scroll the terminal first (prior content to scrollback) and
     re-anchor, then resize.
3. Rendering/resizing
   - Ratatui diffing on a fixed buffer; no per-frame full redraws. On `t`/`T`:
     recompute `R` for the new mode, `terminal.resize(new_rect)` (clears the
     viewport), redraw; one deliberate clear, then diff. On terminal resize: same,
     capped to available; grow downward or scroll first. On summary: one final
     resize/full-area draw if needed.
   - Width: truncate lines to width (current behavior); do not let wrapping drive
     height changes. Preserve narrow/wide behavior and the fixed timer slot
     (its right edge sits at the summary width, matching the summary, not the
     terminal edge).
4. Summary/exit
   - After the loop and cleanup, clear the visible block and draw the summary in
     its place; if taller, resize once to the available height/full-area, then
     draw; allow scrolling if still taller. For the alt-screen path, leave the alt
     screen and print the summary after (old behavior).
   - Ctrl+C: first exits 1 with summary, second 130; keep the shutdown/double
     handling; assert the summary in primary-screen output (no `?1049l` split).
5. Signals/cleanup
   - First/second Ctrl+C, engine failure, draw error, and normal completion:
     usable terminal and summary where appropriate. No alt-screen restore on the
     normal path; accept SIGKILL/closure limitations. Consider
     SIGTERM/SIGHUP/terminal closure explicitly.
6. Tests
   - `tests/tui_live.rs`: remove the `\x1b[?1049l` split; assert no
     `\x1b[?1049h`/`\x1b[?1049l` in the default path; assert the summary in
     primary output; add start-below (prior content above), block geometry/reserve,
     cap/internal scroll on small terminals, `t`/`T` single resize, `o`/`O`
     live-output toggle with failed output always, output truncation/scroll,
     summary replaces block, follow, resize, narrow/wide, Ctrl+C/double, stdin
     isolation. Keep existing coverage.
   - `tests/exec.rs` (~line 861): the `\x1b[?1049h` assertion must use
     `--alternate-screen` or be split; the default path must not emit it.
   - vt100 models the current screen, not scrollback; add a scrollback-aware
     capture or manual tmux/screen/Ghostty/SSH checks for start-below/scrollback/
     summary. Do not over-assert scrollback in vt100.
   - Keep `src/tui/tests.rs` model/render unit tests; add testable
     summary/placement/geometry logic without a TTY. Plain/exec/validate remain
     green; fmt/clippy/test green.
7. Docs/release
   - Update the README TUI section: default normal/inline, `--alternate-screen`
     opt-in and its behavior, start-below, summary replaces block, output
     truncation/full logs, keys, Ctrl+C. Update any docs referencing alt-screen
     restore/summary-after-leave.
   - Behavior change; version/changelog on request; no publish just to land.
     Re-record `docs/cmdag-demo.gif` if it shows the alt screen/full screen.

## Risks / mitigations

- **Scrollback frames/duplication:** fixed block + diffing + no per-frame growth;
  block content scrolls within the buffer, not by re-emitting above the block.
  Resizes/scrolls can move block lines into scrollback — deliberate and rare;
  test. The old flicker risk was full redraws without diffing, which this avoids.
- **App scroll vs terminal scroll:** define the block-as-live-view contract; test
  keys and terminal scrollback; avoid two surprising scrollspaces.
- **Summary replacement:** ensure the summary is findable and not clipped; final
  resize/full-area; test tall summaries and small terminals.
- **Cleanup/signals:** guard/cleanup paths; test Ctrl+C/double/draw errors; accept
  SIGKILL/closure.
- **Resize/reflow:** `Fixed` does not autoresize; handle SIGWINCH, recompute `R`,
  cap, scroll-first; test.
- **Terminal/tmux/screen differences:** test Ghostty/SSH/tmux/screen; tmux may
  reduce usable height and has its own scrollback.
- **Test harness:** vt100 current-screen only; supplement for scrollback.
- **Scope creep:** engine/plain/logging/exit codes unchanged; presentation only.
  The structural max is an upper bound; skipped/failed counts only reduce it; if
  the estimate is wrong, cap/scroll, do not resize per frame.
- **Blank space:** per-mode reserve avoids large blank in the active mode; `t`/`T`
  resize changes geometry once (deliberate), not per frame.

## Acceptance criteria

- Default TUI on the primary screen; no `\x1b[?1049h`/`\x1b[?1049l` in the normal
  path; prior content stays above/visible; the block starts at the cursor row,
  immediately after prior content (no blank separator), and the summary prints
  at the same row with no blank line above the header.
- Block features: header/counters, `t`/`T`, `o`/`O` (live output; failed output
  always), `g` follow, `j`/`k`/PgUp/PgDn/Home/End inside the block, timers,
  counters, partial output, narrow/wide/resize, running/completed ordering.
- Geometry: Fixed viewport set at start; `R = min(structural max + header,
  available)`; output scrolls/truncates; no resize during execution for output;
  `t`/`T` and terminal resize are one deliberate resize each; summary replaces the
  block (one final resize if needed).
- Summary after exit on the primary screen; Ctrl+C 1 with summary / 130; cleanup
  usable; alt-screen opt-in still works and is documented.
- Plain/execution/validate unchanged; all suites green; fmt/clippy clean.
- Manual/SSH/tmux/screen smoke; docs/README updated; default normal, opt-in
  documented. No push/tags/publish unless asked.

## Assumptions to override (not blocking)

- Block is top-anchored. If you prefer bottom-anchored, the resize rule becomes
  "scroll first, then resize" and the start-offset logic changes.
- If the reserve does not fit, cap `R` and scroll internally. The alternative is a
  single start-time terminal scroll to free rows and use the full height (prior
  content to scrollback).
- `--alternate-screen` means the old full-screen alt-screen TUI, not an inline
  alt-screen variant.
- `o`/`O` toggles live output only; failed-command output always shows (current
  behavior). Say so if you want `o`/`O` to hide failure output too.

## Implementation notes (as built)

- Default inline block: `Viewport::Fixed` sized by `reserved_structural` plus
  the header, anchored at `cursor_row + 1`; ratatui only writes inside the
  viewport, so prior content above is untouched. `t`/`T` and SIGWINCH recompute
  `R` and resize once; a width shrink rebuilds the `Terminal` so the clear stays
  scoped to the block (ratatui's `resize` clears the whole screen when the width
  shrinks).
- Output: the model renders up to 4 live/failed output lines; the block reserves
  those 4 lines when output is on and a task is running. This deviates from the
  literal "output is not reserved" in decision 4 — without the reserve the fixed
  block was too short and pushed live output out of view. Older/failed output
  still scrolls inside the block.
- Timer columns: the live TUI and the summary share `summary::summary_layout`'s
  width (header or content plus the 16-column timer slot), so live timers end
  at the same column as the summary instead of the terminal edge. In tree mode
  the running command is included via `extra_commands` before it lands in
  results.
- Summary: clears the block (`Terminal::clear`, scoped to the viewport) and
  prints the existing ANSI summary at the block origin, allowing the terminal to
  scroll if the summary is taller. `--alternate-screen` still leaves the alt
  screen and prints after.
- Signals: SIGTERM/SIGHUP set an async-signal-safe flag, stop the engine and its
  child process groups, clear the block (or leave the alternate screen), restore
  the terminal, and exit 143/129 without a summary. SIGINT behavior is
  unchanged (1 with summary, 130 on a second press).
- Geometry/scrolling: the block starts at the cursor row (`start_y`), immediately
  after prior content (no blank separator). When the header plus structural
  height does not fit in the rows below it, the terminal scrolls up by the
  deficit (prior content to scrollback) and the block grows; if it cannot fit
  even at row 0 it uses the full terminal height. `t`/`T`, `o`/`O` and resizes
  recompute and scroll/grow/shrink. The scroll path clears the new viewport (and,
  when a large resize had clipped the old block, the row above it) so no stale
  block cells remain. If the initial scroll fails the setup falls back to capping
  at the bottom; a scroll/IO error during resize exits 1 like other draw errors.
  The old "last row = one header row" behavior is no longer the normal path.
  When the block did not scroll, the summary is printed at the same row (the
  block start), so its header has no blank line above it; a scrolled block keeps
  its origin.
- Summary counters: counted tasks show `n/total` (same width, no brackets) in
  their own right-aligned column immediately before the timer; skipped/pending
  tasks have no counter and keep their names left-aligned (no counter-shaped
  indentation).
- Tests: 144 total (55 unit / 21 cli / 25 exec / 22 tui_live / 21 validate),
  fmt/clippy clean. The `\x1b[?1049l` split in the Ctrl+C test is gone; the
  default path asserts no `?1049h`/`?1049l` and the summary in primary output.
  New coverage: start-at-cursor (block starts at the cursor row, immediately
  after prior content, no blank separator), default failure summary in primary
  output, SIGTERM cleanup (exit 143, block cleared, raw mode restored, prior
  content kept), summary replaces block, alternate-screen opt-in, `o`/failed
  output, the live-output reserve, the live timer column following the summary
  width, summary counter right-alignment with skipped names left-aligned, the
  summary header having no blank line above it (summary replaces the block at
  the cursor row), and `resolve_inline_viewport`
  fit/scroll-at-bottom/scroll-capped-at-top/full-screen cases. Manual tmux
  checks: block starting immediately after prior content with no blank
  separator, initial scroll in a 100x8 terminal, `o` toggle growing/scrolling to
  the 4-line output tail, resizing 20 -> 12/10/8 while running (block scrolls
  and stays clean), and a failing/skipped summary showing right-aligned, bracket-free counters
  with no blank line above the header. `tests/exec.rs` script TUI tests now pass
  `--alternate-screen`.
- Verification limits: vt100 models the current screen, not scrollback, so
  start-below/scrollback/summary-replacement beyond the current screen are not
  scrollback-asserted in CI; manual tmux/Ghostty/SSH checks remain. The
  scroll/full-screen geometry is covered by `resolve_inline_viewport` unit tests
  and manual tmux resize checks; the SIGTERM live test covers cleanup.

## References

- `docs/tui-summary-sharing.md` — design proposal for a shared live/summary
  graph renderer with separate fail blocks (not implemented; complements this
  doc).
- `src/tui/terminal.rs` — setup/loop/exit/alternate-screen code.
- `src/tui/model.rs` — `render_lines`; note the output rules at ~279-317
  (`o`/`O` gates live output; failed output is unconditional).
- `src/tui/render.rs`, `src/tui/tests.rs` — render helpers/unit tests.
- `tests/tui_live.rs` — PTY/vt100 live suite; `?1049l` split noted above.
- `tests/exec.rs` (~line 861) — `\x1b[?1049h` assertion noted above.
- `src/summary.rs` — summary generation/ANSI output.
- `docs/devcontainer-limitations.md` — build/run workflow, target volume,
  `/workspace/target` trap.
- `docs/03-ratatui-refactor.md` — historical proposal (DONE, kept for history
  only); superseded by this doc (the implementation is in
  `src/tui/terminal.rs`).
- `README.md` — user-facing TUI behavior (update after implementation).
- `docs/cmdag-demo.gif` — current demo; re-record if it shows the alt screen.
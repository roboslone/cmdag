# TUI summary: shared graph rendering + fail blocks

Status: **design proposal for a fresh session — not implemented.** The working
tree still has the duplicated live/summary renderers described below. This doc
complements `docs/tui-normal-screen.md` (current behavior/spec) and does not
replace it. The counter/layout fixes are committed, but no
graph-sharing refactor yet.

## 1. Goal and locked decisions

Goal: one graph-rendering path for the live TUI and the summary, so the graph
cannot diverge and there is no "watch for this during dev" tax. The summary is
**not** a captured frozen frame: it is re-rendered from the final engine
snapshot with the shared graph renderer, then fail blocks are appended with
their own renderer.

Locked decisions from the latest direction:

- **Keep failed tasks in the live last frame/summary graph.** This deliberately
  overrides the original TODO, which wanted them excluded. Fail blocks are
  additional detail, not a replacement for the failed task line.
- **The summary graph portion is compact:** outputs and tree view disabled. The
  live TUI keeps its `t`/`T` and `o`/`O` toggles and current behavior.
- The summary prints the graph (all tasks, including failed, in order) and then
  all fail blocks below. Fail blocks keep their own rendering logic (failing
  command details/output).
- "Same rendering logic" means shared task/command/output line construction,
  layout/width, counters/timers, styles, and ordering. It does not mean a
  byte-identical captured frame. For the same final results and the same compact
  options, the summary graph must equal the live compact graph.
- The header (`[finished/total] run_id · spec_path`) stays separate/shared via
  `build_header`. Its `[n/t]` is a task-count progress indicator, not a per-task
  command counter. Per-task command counters remain `n/total` (no brackets,
  shared width, right-aligned, flush before the timer).
- Do not change exit codes, signals, plain mode, log files, live toggles, or
  the fail block's white-output/ANSI-stripping rules in this refactor.

## 2. Why: the current duplication

There are two independent renderers that were manually kept in sync:

- `src/tui/model.rs` — live frame: `render_lines`, `task_line`, `command_line`,
  `pending_command_line`, `output_lines`, `live_command_line`,
  `live_output_lines`, plus inline `counter_width`/`name_pad_width` math,
  `with_timer`, `fit_line`, and ANSI strings.
- `src/summary.rs` — summary: `task_line`, `command_lines`, `fail_block_lines`,
  `summary_layout`, `build_summary`, `print_summary`, `render_text_ansi`, plus
  ratatui `Text`/buffer serialization.

What this costs:

- Every layout, counter, style, truncation, or ordering change must be made in
  both places (or kept in sync by hand).
- The summary excludes `Failed` from the graph and puts them in a separate fail
  section; the live includes every task in the main list. The failed task line
  therefore exists in two different places/forms.
- Summary tree mode duplicates the failed task line before the fail block; the
  compact summary does not show the failed task in the graph at all.
- The live's compact mode currently shows failed output even when `o`/`O` is
  off; the summary compact shows no graph outputs and puts the failed output in
  the fail block. Those output policies are encoded separately.
- Tests and PTY expectations encode both paths, so a "fix" in one renderer can
  silently break the other.

The earlier TODO wanted failed tasks excluded from the live last frame/summary
graph. The latest decision reverses that: keep failed tasks in the graph; fail
blocks are additive. Record this so a fresh session does not re-litigate it.

## 3. Current baseline (verify before changing)

Entry point: `src/tui/terminal.rs::run_tui`.

- The engine runs in a worker thread; the loop polls `snapshot_live()` every
  ~100 ms, builds a header, computes the summary width, and calls
  `build_lines_with_current(order, results, current, show_tree, show_output,
  spinner_frame, timer_width)`.
- `timer_width` is `summary::summary_layout(order, results, header, show_tree,
  live_raws).width.min(cols)`, so live timers line up with the summary width.
- On normal finish/Ctrl+C, the loop breaks; cleanup clears the block (inline)
  or leaves the alternate screen; then the code calls
  `summary::print_summary(order, &final_results, show_tree, &header, &mut out)`
  using the **final snapshot**, not the last rendered frame/current. SIGTERM/SIGHUP
  exits without a summary; plain mode never prints the TUI summary.
- `build_header` (model.rs) is shared by live and summary; it reports
  finished = Succeeded/Skipped over total tasks.

Live rendering (`model.rs::render_lines`/`build_lines_with_current`):

- Every task in order gets a task line. Failed tasks are present in the main
  list. Counters are `n/total` (no brackets), shared width, right-aligned before
  the 16-column timer slot; pending/skipped/zero-command tasks have no counter.
- Compact mode (`show_tree = false`): task line, plus the running task's current
  command/spinner and, when output is on, its tail. A failed task's first failed
  command output is shown unconditionally (current design), even if output is
  off. Pending/skipped have no current command.
- Tree mode (`show_tree = true`): task line plus every command line (executed,
  current, or pending `·` with a blank timer). Executed/failed command output is
  shown; the running task's last command output follows `o`/`O`. Output tails
  are gray with child ANSI stripped, max 4 lines.
- `structural_max` reserves the fixed block height; `o`/`T` toggles resize the
  block. The summary width is used for the timer column, not the terminal edge.

Summary rendering (`src/summary.rs::build_summary`/`print_summary`):

- Layout: `summary_layout(order, results, header, show_tree, &[])`. Width is
  header or content head + 16; `name_pad_width = head - counter_width - 3`;
  `command_pad_width = head - 7`; `counter_width` is the widest `n/total`.
- Header line (gray), then for each non-failed task in order: task line and,
  if `show_tree`, command lines. Failed tasks are **skipped here**.
- Then a blank line and, for each failed task in order: a task line with
  `failed_title = true` (red ✗), plus tree command lines if `show_tree`, plus
  `fail_block_lines(first non-zero command, indent 4)`. In compact mode the
  failed task appears only in this fail section (task line + details), not in
  the graph.
- `fail_block_lines` renders `Command:`, `Code:`, `Log:`, and `Output:` (or
  `Output (truncated):`) with the command tail; output is white, child ANSI is
  stripped, and an empty tail omits the output label. It uses the first
  non-zero command in the current implementation (one block per failed task,
  not all failed commands).
- `render_text_ansi` sizes a buffer to the widest line and serializes it; fail
  blocks can therefore make the summary wider than the graph/header width.

Current summary output for a failed task (compact, non-tree) is therefore:

```
[3/5] run-... spec.toml
✔ ok    2/2   1.0s
– skip          0.0s

✗ bad   1/2   1.0s
  Command: echo two; exit 1
  Code: 1
  Log: ...
  Output: ...
```

The failed task is not in the main graph; it appears only in the fail section.

## 4. Target architecture

One shared graph renderer plus a separate fail-block renderer, assembled by a
shared frame function. The live and the summary both call the graph renderer;
only the options and the appended fail blocks differ.

```
engine snapshot (final results; optional live current/spinner)
                |
                v
src/tui/graph.rs::render_graph(order, results, current, options) -> Text<'static>
  options: show_tree, show_output, include_failed, spinner, width,
           failed_output_policy, extra_commands (live only)
  -> task lines in order (including failed when include_failed)
  -> optional tree command lines / pending markers / live current+spinner
  -> optional graph outputs (live policy; summary compact = none)
                |
        +-------+--------+
        |                |
        v                v
live: render_frame(header, graph, [])       summary: render_graph(compact)
      draw(frame)                            + render_fail_blocks(final, order)
                                             + render_frame(header, graph, failures)
                                             + print ANSI
```

Recommended module/API (fresh session can adjust names, not the split):

```rust
pub struct GraphOptions {
    pub show_tree: bool,
    pub show_output: bool,
    pub include_failed: bool,
    pub spinner: Option<usize>,
    pub width: usize,
    pub failed_output: FailedOutputPolicy, // Live: Always; SummaryCompact: Never
    pub extra_commands: &[String],          // live running command not in results
}

pub fn render_graph(
    order: &[String],
    results: &IndexMap<String, TaskResult>,
    current: Option<&IndexMap<String, LiveCommand>>,
    options: GraphOptions,
) -> Text<'static>;

pub fn render_fail_blocks(order: &[String], results: &IndexMap<String, TaskResult>)
    -> Text<'static>; // existing fail_block_lines; own logic

pub fn render_frame(
    header: &str,
    graph: &Text<'_>,
    failures: &Text<'_>,
) -> Text<'static>; // header, graph, blank line + failures when non-empty
```

Sketch of the two call sites:

```rust
// Live loop, every frame:
let graph = render_graph(order, results, Some(current), GraphOptions {
    show_tree,
    show_output,
    include_failed: true,
    spinner: Some(spinner_frame),
    width: timer_width,
    failed_output: FailedOutputPolicy::Always, // current live behavior
    extra_commands: &live_raws,
});
let frame = render_frame(&header, &graph, &[]);
draw(frame);

// On normal exit / first Ctrl+C:
let final_results = engine.snapshot();
let graph = render_graph(order, &final_results, None, GraphOptions {
    show_tree: false,          // summary graph is compact by design
    show_output: false,        // no outputs in the graph
    include_failed: true,      // failed tasks stay in the graph
    spinner: None,
    width: summary_width,
    failed_output: FailedOutputPolicy::Never,
    extra_commands: &[],
});
let failures = render_fail_blocks(order, &final_results);
let summary = render_frame(&header, &graph, &failures);
print(summary);
```

Key rules:

- `render_graph` owns task/command/output line construction, counters, timers,
  name/command padding, markers/colors, ordering, and truncation. It must not
  know about fail blocks or the summary's extra sections.
- `render_fail_blocks` owns `fail_block_lines` and any heading/separator. It is
  called only by the summary (not the live).
- `render_frame` owns header + graph + blank line/fail blocks. The live passes
  empty failures; the summary passes the fail-block text. This is the one place
  that decides where the fail blocks start.
- The summary graph is always compact (`show_tree=false`, `show_output=false`,
  `include_failed=true`, no spinner/current). The live keeps the user's toggles,
  current command, and spinner. The shared renderer must express those as
  options rather than two code paths.
- The summary's width is the compact summary width (or a chosen min-terminal
  rule); the live uses its mode width (`min(cols, summary width)`). The shared
  layout function computes the same fields; the caller passes the width. Tree
  vs compact widths may differ by design; the task-line logic must not.

### Width/layout contract

Share the layout computation (currently `summary_layout` plus inline model math)
so both renderers derive the same fields:

- `counter_width` = widest `n/total` among counted tasks (no brackets).
- `head_width` = width - 16 (timer slot).
- `name_pad_width` = head_width - counter_width - 3 (the counter is flush before
  the timer; there is no extra space after the counter).
- `command_pad_width` = head_width - 7 (4-space indent + marker + space + label
  padding + space before the timer).
- Task line: marker + space + name padded + space + counter right-aligned in
  `counter_width` (blank column for pending/skipped/zero-command) + timer
  right-aligned in 16. No brackets. No space between the counter column and the
  timer slot.
- Tree command line: 4-space indent + marker + space + label padded to
  `command_pad_width` + space + timer. Pending: dim `·`, blank timer.
- Width: `max(header_width, content_head_width + 16)`; content head is
  `counter_width + name_width + 3` or `max_command_width + 7` in tree mode.
  The shared function must handle zero-command tasks, pending/skipped, failed
  tasks, wide characters, and the live's extra running command.
- Live width: `min(terminal cols, summary width)`. Summary width: current
  behavior is the summary width (fail blocks may widen the output); decide
  whether to min with the terminal. Do not let the two callers compute width
  differently for the same mode.

### Style/output policy

Use one style set in the shared renderer. Current inventory to reconcile:

- Markers: ✔ green, – yellow, ✗ red, running spinner/⣟ blue, pending ·
  (summary DarkGray vs live White — decide and unify; keep the intended
  semantic).
- Counters/timers/header: gray/dim (90). Live counters/timers use DIM; summary
  uses DarkGray; both SGR 90.
- Live graph output: gray/dim with child ANSI stripped, max 4 lines. Failed
  command output is currently unconditional in live compact/tree; summary
  compact has no graph outputs and the fail block carries the failed output.
- Fail block output: white (37), child ANSI stripped, `Output:` or
  `Output (truncated):`, omitted when empty. This is fail-block logic, not
  graph output; do not route it through the shared output policy.
- The shared renderer should return styled `Text` (recommended) so the summary
  and live cannot drift on colors/ANSI. If the live is kept as ANSI strings,
  the shared renderer must return ANSI strings and the summary must parse them
  consistently; that is a valid alternative but more friction. The live's
  `fit_line`/ANSI truncation should be replaced/shared, not duplicated.

## 5. What the summary should print

Target compact summary (failed task in the graph, then fail block details):

```
[3/5] run-... spec.toml
✔ ok    2/2   1.0s
✗ bad   1/2   1.0s
– skip          0.0s

Failure: bad
  Command: echo two; exit 1
  Code: 1
  Log: ...
  Output: ...
```

- The failed task line is in its normal graph position with the same marker,
  counter, timer, and styles as the live compact graph.
- The fail block below is separated by a blank line. It should identify the task
  (a small heading such as `Failure: bad` or a marker line) but **not repeat
  the full task line** (name/counter/timer), which is already in the graph.
  `fail_block_lines` keeps its own Command/Code/Log/Output rendering; add only
  the heading/separator in the summary assembler.
- The graph has no command lines and no outputs (compact). The fail block has
  the failing command's details/output. If a failed task has multiple non-zero
  commands, current behavior shows only the first; keep that unless a separate
  decision says to expand.
- The header stays first, gray, unchanged (`[finished/total] run_id · spec_path`).
- The summary no longer uses the exit-time tree toggle for the graph. The live
  TUI still supports tree/output during the run. If a tree summary is ever
  wanted, it should be a separate mode/renderer option, not the default.
- The fail blocks can widen the summary beyond the graph width (current
  `render_text_ansi` sizes to the widest line). Decide whether to fit them to
  the graph/summary width or let them widen; do not silently truncate output.

Before/after sketch for the current compact summary:

```
current:                            target:
✔ ok    2/2   1.0s                  ✔ ok    2/2   1.0s
– skip          0.0s                ✗ bad   1/2   1.0s
                                    – skip          0.0s
                                    (blank)
                                    Failure: bad
                                      Command: ...
```

## 6. Migration plan (suggested order)

1. **Add the shared module** `src/tui/graph.rs` (or move the pure helpers there).
   Introduce `GraphOptions`, `render_graph`, `render_fail_blocks`, and
   `render_frame`. Start with the line builders/layout copied from the current
   implementations, preserving behavior. Keep the old public functions as
   wrappers during the migration so existing tests compile.
2. **Live first:** rewrite `model.rs::render_lines`/`build_lines_with_current`
   to call `render_graph` with the live options (`current`, spinner, user
   toggles, `extra_commands`, live width). Keep `build_lines` for tests as a
   wrapper. Preserve the current live output policy (failed output always,
   live output gated by `o`/`O`, tree/pending/current/spinner behavior) and
   width/truncation. Run live unit/PTY tests.
3. **Summary graph:** change `build_summary`/`print_summary` to call
   `render_graph` with the compact options (`show_tree=false`,
   `show_output=false`, `include_failed=true`, no spinner/current, compact
   width). Remove the summary's duplicate `task_line`/`command_lines` or keep
   only `fail_block_lines`/serialization. The graph must include failed tasks.
4. **Fail blocks:** change the summary assembly to call
   `render_fail_blocks` after the graph, add the blank line/heading, and stop
   adding a duplicate failed task line. Keep the fail block content/scope
   (first non-zero command, white output, ANSI stripping, empty-output omission)
   unless separately decided.
5. **Terminal wiring:** update `run_tui`'s exit path to call the new summary
   builder with the final snapshot and compact options; stop passing the live
   `show_tree` toggle into the summary graph. Keep the cleanup/alternate-screen
  /exit-code/signal logic unchanged. The live loop still uses the toggles.
6. **Tests:** add parity/failed-in-graph/compact/fail-block tests; update any
   summary-tree expectations; run the full suite and manual tmux. See §7.
7. **Cleanup:** delete the now-duplicate line builders/layout math once callers
   and tests use the shared path; keep `fail_block_lines` separate. Update
   `docs/tui-normal-screen.md`/README to describe the new summary shape.

Alternatives considered:

- **Literal frozen frame:** capture the last rendered Text/ANSI and append fail
  blocks. Rejected for the requested design: it includes live toggles/spinner/
  current, can be unsettled, and still needs a shared renderer to avoid drift.
  Keep as a fallback only if a fresh session decides the exact last frame is
  required.
- **Shared ANSI strings instead of ratatui `Text`:** keeps the live pure-string
  architecture, but the summary must parse/re-render ANSI and styles; more
  friction for the fail-block/color rules. Recommend `Text`.

## 7. Tests and verification

Required coverage:

- **Parity:** for a dataset with succeeded/failed/running/pending/skipped tasks
  and 11 vs 2 commands, render the live compact graph
  (`show_tree=false`, `show_output=false`, `include_failed=true`, no spinner/
  current) and the summary graph with the same options; assert the graph text is
  identical (or the summary output's graph portion equals the live compact
  render). This is the regression guard for "paths can't diverge."
- **Failed in graph:** the summary graph contains the failed task line in its
  normal position/order, with the same counter/timer/styles as live; the fail
  block appears after a blank line and does not duplicate the full task line
  (or the agreed heading).
- **Compact summary:** no tree command lines and no graph outputs in the summary
  graph; the fail block still contains the failing command details/output
  (white, ANSI-stripped, truncated label, empty-output omission).
- **Counters/layout:** `n/total`, no brackets, shared width (e.g. `0/11` vs
  ` 0/2`), right-aligned, flush before the 16-column timer; skipped/pending no
  counter and names left-aligned; timers align; zero-command tasks no counter.
- **Live:** existing toggles (`t`/`T`, `o`/`O`), current command/spinner,
  pending commands, failed output policy, resize/alternate-screen, Ctrl+C
  first/second press, SIGTERM (no summary), plain mode unaffected.
- **PTY:** summary after exit contains the failed task in the graph and the fail
  block; default path stays on the primary screen (no `?1049h/l`); alternate
  screen still swaps; live tree/output behavior unchanged.
- **Manual:** tmux/Ghostty live with tree/output on, then summary after exit
  compact with the failed task in the graph and fail block; narrow/wide;
  11 vs 2 counters; failing/skipped summary.

Existing tests likely to touch:

- `src/summary.rs` counter/width/fail-block tests: the failed task now also
  appears in the graph; update assertions that assume it is only in the fail
  section, and any summary-tree command-line expectations (the summary graph is
  compact by design). The fail-block content tests should still pass if the
  fail block is preserved.
- `src/tui/tests.rs` and `tests/tui_live.rs`: live rendering/toggles should
  remain green; PTY summary assertions may need updates if they assert the old
  "failed only in fail section" shape or summary tree command lines.
- Add a parity test at the assembly level (not just two calls to the same
  private helper), e.g. a test-only summary graph extractor or a golden of the
  summary header+graph portion.

Build/test (from the repo root; use the devcontainer and the named target
volume, never `/workspace/target`):

```sh
docker volume create cmdag-target   # once
docker run --rm \
  -v "$PWD":/workspace -w /workspace \
  -v cmdag-target:/tmp/target -e CARGO_TARGET_DIR=/tmp/target \
  cmdag-dev:latest \
  bash -lc 'cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test'
```

Manual tmux checks remain useful for inline-block geometry, scroll, resize,
alternate screen, and the exact summary/fail-block layout; vt100 models the
current screen, not full scrollback.

## 8. Open decisions / risks

1. **Fail block heading/duplicate task line.** Recommend no full duplicate
   (the graph has the failed line) and a small heading/separator. Confirm.
2. **Fail block scope.** Current: one block per failed task, first non-zero
   command. Keep, or expand to all non-zero commands? The doc's target keeps
   current scope unless decided otherwise.
3. **Live failed output when `o`/`O` is off.** Current live shows it
   unconditionally; summary compact suppresses graph outputs and the fail block
   shows it. Preserve live behavior in this refactor, or make the live respect
   the toggle too? If the latter, that is a separate behavior change.
4. **Summary width/min-terminal and fail-block width.** Current summary can be
   wider than the terminal because fail blocks/log paths widen it. Decide:
   keep (widest line), fit graph+fail blocks to the terminal, or fit only the
   graph. The shared graph width must not depend on the fail-block choice.
5. **Header brackets.** The header's `[finished/total]` is a task-count progress
   indicator, not a per-task command counter. Leave it for this refactor (or
   make it bracketless separately). Per-task counters are already bracketless.
6. **Pending marker color.** Summary DarkGray vs live White. Unify in the
   shared renderer; pick the intended semantic.
7. **Literal last frame.** Recommended: final snapshot + shared renderer, not a
   captured frame. If the exact last frame (spinner/current/toggles) is later
   required, capture the rendered Text and append fail blocks; document that it
   is a frozen frame and may be unsettled.
8. **Summary tree mode.** Recommended: remove tree command lines from the
   summary (compact by design); live retains tree. If a tree summary is wanted,
   make it an explicit mode, not the default.

## 9. References

- Current behavior/spec: `docs/tui-normal-screen.md` (and historical
  `docs/03-ratatui-refactor.md`, done/superseded).
- Live loop/exit: `src/tui/terminal.rs::run_tui` (loop, width, cleanup,
  `print_summary` call).
- Live renderer: `src/tui/model.rs` (`render_lines`, `build_lines_with_current`,
  `task_line`, command/output helpers, `build_header`, `with_timer`,
  `fit_line`, `structural_max`).
- Summary renderer: `src/summary.rs` (`build_summary`, `print_summary`,
  `summary_layout`, `task_line`, `command_lines`, `fail_block_lines`,
  `render_text_ansi`).
- Shared helpers/types: `src/tui/render.rs` (`parse_ansi`), `src/exec`
  (`TaskResult`, `CommandResult`, `LiveCommand`, `TaskStatus`,
  `format_duration`).
- Tests: `src/tui/tests.rs`, `src/summary.rs` tests, `tests/tui_live.rs`,
  `tests/exec.rs`.
- Build/environment notes: `docs/devcontainer-limitations.md`; use the
  `cmdag-target` volume and `CARGO_TARGET_DIR=/tmp/target`.

Do not implement this by adding a third task-line renderer or by capturing the
last frame and calling it "shared." The point is one graph path, one fail-block
path, and one frame assembly.
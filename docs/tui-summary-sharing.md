# TUI summary: shared graph rendering + fail blocks

Status: **implemented in the working tree (uncommitted).** One graph renderer
(`src/tui/graph.rs`) serves the live TUI and the summary; fail blocks have a
separate renderer, and `render_frame` is the one assembly point. The full suite
is green (`cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`,
`cargo test`). This doc complements `docs/tui-normal-screen.md` (current
behavior/spec) and records the design and the decisions that were made.

## 1. Goal and locked decisions

Goal: one graph-rendering path for the live TUI and the summary, so the graph
cannot diverge and there is no "watch for this during dev" tax. The summary is
**not** a captured frozen frame: it is re-rendered from the final engine
snapshot with the shared graph renderer, then fail blocks are appended with
their own renderer.

Locked decisions:

- **Failed tasks stay in the graph.** The summary graph includes failed tasks
  with the same marker, counter, timer, and styles as the live graph. Fail
  blocks are printed below the graph and keep the full failed task line plus
  details, so a failed task is mentioned twice. There is no separate heading;
  the duplicate is the task line itself. This deliberately overrides the
  original TODO that wanted failed tasks excluded.
- **Live keeps its failed-output policy.** The live graph always shows the
  failed command's output (`FailedOutputPolicy::Always`) even when `o/O` is
  off. The summary graph has no graph outputs
  (`FailedOutputPolicy::Never`); the fail block carries the failed output.
- **The summary follows the exit-time tree toggle.** The summary graph is not
  always compact. It uses the live `t/T` value at exit for `show_tree`; the
  summary graph still has no outputs, and failed output stays in the fail
  block. The summary tree renders **executed** command lines (the current
  summary behavior); the live tree renders all commands including pending ones.
  The failed task line/styles match live; this command-scope difference is a
  deliberate summary policy, not a second renderer.
- **Parity is renderer-level plus policy tests.** The shared renderer is called
  twice with identical options (including "suppress failed output") and must
  produce identical text. Separate tests then assert the real live policy
  (failed output included) and the real summary policy (suppressed in the
  graph, present in the fail block). A full-text live-vs-summary comparison is
  not valid because the two real modes intentionally differ in outputs.
- **Do not change** exit codes, signals, plain mode, log files, live toggles,
  or the fail block's white-output/ANSI-stripping rules in this refactor.
- The header (`[finished/total] run_id · spec_path`) stays separate/shared via
  `build_header`. Its `[n/t]` is the aggregate command progress (done/total
  commands, conditions excluded), matching the progress bar; per-task counters
  remain command-based `n/total` (no brackets, shared width, right-aligned,
  flush before the timer).
- Pending marker color is unified to DarkGray in the shared renderer. The old
  summary used DarkGray and the live used White; DarkGray is the chosen
  semantic and both modes now share it.

## 2. Why the duplication existed (historical)

The pre-refactor tree had two independent renderers kept in sync by hand:

- `src/tui/model.rs` — live frame: task/command/pending/live line builders,
  inline counter/name padding math, `with_timer`, `fit_line`, ANSI strings.
- `src/summary.rs` — summary: `task_line`, `command_lines`, `fail_block_lines`,
  `summary_layout`, `build_summary`, `print_summary`, `render_text_ansi`, plus
  ratatui `Text`/buffer serialization.

What that cost:

- Every layout, counter, style, truncation, or ordering change had to be made
  in both places (or kept in sync by hand).
- The summary excluded `Failed` from the graph and put them in a separate fail
  section; the live included every task in the main list. The failed task line
  existed in two different places/forms.
- Summary tree mode duplicated the failed task line before the fail block; the
  compact summary did not show the failed task in the graph at all.
- Live compact showed failed output unconditionally when `o/O` was off; the
  summary compact showed no graph outputs and put the output in the fail
  block. Those output policies were encoded separately.
- Tests and PTY expectations encoded both paths, so a "fix" in one renderer
  could silently break the other.

Those renderers are now removed. `src/tui/model.rs` keeps only the shared
header, ANSI-aware header truncation, and structural height, plus `#[cfg(test)]`
wrappers that delegate to the graph renderer so the older behavioral tests can
stay. `src/summary.rs` keeps `print_summary` and its tests; the summary line
builders, layout math, and `build_summary` are gone. `src/tui/graph.rs` owns
the graph lines, layout, fail-block details, and ANSI serialization.

## 3. Current behavior after the refactor

Entry point: `src/tui/terminal.rs::run_tui`.

Live loop (every ~100 ms):

- Snapshot `snapshot_live()`, build the header, compute the layout with
  `graph::graph_layout` (or `graph_layout_fixed` clamped to the terminal), and
  call `graph::render_graph` with:
  - `show_tree` / `show_output` from the user's `t/T` and `o/O` toggles,
  - `include_failed: true`,
  - `spinner: Some(spinner_frame)`,
  - `failed_output: FailedOutputPolicy::Always` (current live behavior),
  - `tree_commands: TreeCommands::All` (live tree shows all commands, including
    pending).
- The visible window is drawn with `draw_frame`; the current command is kept in
  view with `live_line_index`. On normal finish/Ctrl+C, the loop breaks, the
  block is cleared (inline) or the alternate screen left, and
  `summary::print_summary(order, &final_results, show_tree, &header, &mut out)`
  runs on the **final snapshot**, not the last frame/current.
- SIGTERM/SIGHUP exits without a summary (exit 128+n); plain mode never prints
  the TUI summary.

Summary (`src/summary.rs::print_summary`):

- Computes the shared layout with `show_tree` from the exit-time toggle and an
  empty live-command list.
- Renders the graph with `show_output: false`, `include_failed: true`,
  `spinner: None`, `failed_output: Never`, and
  `tree_commands: TreeCommands::Executed` (executed command lines in tree
  mode; current summary behavior).
- Renders fail blocks with `graph::render_fail_blocks(order, results, &layout,
  show_tree)`; those blocks keep the full failed task line, tree command lines
  (executed) when the toggle is on, and the Command/Code/Log/Output details.
- Assembles header + graph + blank line + fail blocks with
  `graph::render_frame`, then serializes to ANSI with
  `graph::render_text_ansi`.
- The failed task therefore appears in the graph and again at the top of its
  fail block. In compact mode the fail block has the task line + details; in
  tree mode it also has the executed command lines before the details.

Compact summary for a failed task (the failed task is in the graph, then the
fail block repeats the full task line):

```
3/5 · run-... · spec.toml
✔ ok    2/2   1.0s
✗ bad   1/2   1.0s
– skip          0.0s

✗ bad   1/2   1.0s
  Command: echo two; exit 1
  Code: 1
  Log: ...
  Output: ...
```

Tree summary adds the executed command lines under each task in both the graph
and the fail block; the failed task line is still duplicated by design.

`src/tui/model.rs` now contains only:

- `build_header` (shared by live and summary),
- `fit_line` (ANSI-aware truncation for the header),
- `structural_max` (fixed-block height; tree counts all command lines for
  non-skipped tasks, compact counts running tasks; skipped excluded in tree),
- `#[cfg(test)]` wrappers `build_lines` / `build_lines_with_current` that
  delegate to `graph::render_graph` with the live options, for the older unit
  tests.

`src/summary.rs` contains only `print_summary` and its tests. The old summary
`task_line`/`command_lines`/`fail_block_lines`/`summary_layout`/`build_summary`
are gone; `fail_block_lines` lives in `graph.rs`.

## 4. Architecture and API

One shared graph renderer plus a separate fail-block renderer, assembled by a
shared frame function. The live and the summary both call the graph renderer;
only the options and the appended fail blocks differ.

```
engine snapshot (final results; optional live current/spinner)
                |
                v
src/tui/graph.rs::render_graph(order, results, current, &layout, GraphOptions)
  -> task lines in order (including failed when include_failed)
  -> optional tree command lines / pending markers / live current+spinner
  -> optional graph outputs (live policy; summary = none)
                |
        +-------+--------+
        |                |
        v                v
live: render_frame(header, graph, [])      summary: render_graph(..., FailedOutputPolicy::Never, Executed)
      draw(frame)                            + render_fail_blocks(...)
                                             + render_frame(header, graph, failures)
                                             + print ANSI
```

Actual API in `src/tui/graph.rs`:

```rust
pub struct GraphOptions {
    pub show_tree: bool,
    pub show_output: bool,
    pub include_failed: bool,
    pub spinner: Option<usize>,
    pub failed_output: FailedOutputPolicy, // Live: Always; Summary: Never
    pub tree_commands: TreeCommands,       // Live: All; Summary: Executed
}

pub fn graph_layout(
    order: &[String],
    results: &IndexMap<String, TaskResult>,
    header: &str,
    show_tree: bool,
    extra_commands: &[String],
) -> GraphLayout;

pub fn graph_layout_fixed(
    order: &[String],
    results: &IndexMap<String, TaskResult>,
    show_tree: bool,
    extra_commands: &[String],
    width: usize,
) -> GraphLayout;

pub fn render_graph(
    order: &[String],
    results: &IndexMap<String, TaskResult>,
    current: Option<&IndexMap<String, LiveCommand>>,
    layout: &GraphLayout,
    options: GraphOptions,
) -> Text<'static>;

pub fn render_fail_blocks(
    order: &[String],
    results: &IndexMap<String, TaskResult>,
    layout: &GraphLayout,
    show_tree: bool,
) -> Text<'static>;

pub fn render_frame(
    header: &str,
    graph: &Text<'static>,
    failures: &Text<'static>,
) -> Text<'static>;

pub fn render_text_ansi(text: &Text<'_>) -> String;
```

Call sites:

```rust
// Live loop, every frame:
let layout = graph::graph_layout(order, &results, &header, show_tree, &live_raws);
let layout = graph::graph_layout_fixed(
    order, &results, show_tree, &live_raws, layout.width.min(width),
);
let graph = graph::render_graph(order, &results, Some(&current), &layout,
    GraphOptions {
        show_tree,
        show_output,
        include_failed: true,
        spinner: Some(spinner_frame),
        failed_output: FailedOutputPolicy::Always,
        tree_commands: TreeCommands::All,
    });
draw_frame(&mut terminal, visible_window, &header);

// Summary, on the final snapshot:
let layout = graph::graph_layout(order, &results, header, show_tree, &[]);
let graph = graph::render_graph(order, &results, None, &layout,
    GraphOptions {
        show_tree,
        show_output: false,
        include_failed: true,
        spinner: None,
        failed_output: FailedOutputPolicy::Never,
        tree_commands: TreeCommands::Executed,
    });
let failures = graph::render_fail_blocks(order, &results, &layout, show_tree);
let text = graph::render_frame(header, &graph, &failures);
print(graph::render_text_ansi(&text));
```

Key rules:

- `render_graph` owns task/command/output line construction, counters, timers,
  name/command padding, markers/colors, ordering, and truncation. It must not
  know about fail blocks or the summary's extra sections.
- `render_fail_blocks` owns the full failed task line, tree command lines, and
  `fail_block_lines` (Command/Code/Log/Output). It is called only by the
  summary (not the live).
- `render_frame` owns header + graph + blank line/fail blocks. The live passes
  empty failures; the summary passes the fail-block text. This is the one place
  that decides where the fail blocks start.
- The summary graph follows the exit-time tree toggle but has no outputs; the
  live keeps the toggles, current command, spinner, and unconditional failed
  output. The shared renderer expresses these as options rather than two code
  paths.
- The summary tree uses `TreeCommands::Executed` (executed command lines, the
  current summary behavior); live uses `TreeCommands::All` (all commands,
  including pending). Both go through the same line builders.

### Width/layout contract

Share the layout computation (`layout_metrics` + `graph_layout` /
`graph_layout_fixed`) so both renderers derive the same fields:

- `counter_width` = widest `n/total` among counted tasks (no brackets).
- `timer_width` = width of the longest rendered timer (task/command/live), min 1.
- `name_pad_width` = width - counter_width - timer_width - 5
  (marker + space + name + space + counter + two-column gap).
- `command_pad_width` = width - timer_width - 8
  (4-space indent + marker + space + label padding + two-column gap).
- Task line: marker + space + name padded + space + counter right-aligned in
  `counter_width` (blank column for pending/skipped/zero-command) + two-column
  gap + timer left-aligned in the `timer_width` column; the timer column's right
  edge is `width`, so the longest timer ends at the header/content edge.
  No brackets. Shorter timers share the start column and end earlier.
- Tree command line: 4-space indent + marker + space + label padded to
  `command_pad_width` + two-column gap + timer. Pending: dim `·`, blank timer
  of `timer_width`. The live current command uses the same row/gap (it is not
  a separate layout), so its timer cannot drift from the task/command timers;
  pending rows reserve the same timer column with a blank timer.
- Width: `max(header_width, counter_width + name_width + timer_width + 5,
  max_command_width + timer_width + 8)`; handles zero-command tasks,
  pending/skipped, failed tasks, wide characters, and the live's extra
  running command.
- Live width: `min(terminal cols, summary width)`. Summary width: header or
  content + `timer_width`; fail blocks may make the serialized summary wider
  (current behavior, see §8). The shared layout function computes the same
  fields; the caller passes the width. Tree vs compact widths may differ by
  design; the task-line logic must not.
- `structural_max` sizes the fixed live block; it is separate from the graph
  width and deliberately not counted for output (output scrolls/truncates).

### Style/output policy

One style set in the shared renderer:

- Markers: ✔ green, – yellow, ✗ red, running spinner/⣟ blue, pending · dark
  gray (unified; was DarkGray in summary and White in live).
- Counters/timers/header: gray/dim (90). Live counters/timers use DIM; summary
  uses DarkGray; both SGR 90.
- Live graph output: gray/dim with child ANSI stripped, max 4 lines. Failed
  command output is unconditional in live compact/tree (`Always`); a running
  task's tail follows `o/O` when output is on; a running task with no live
  entry shows its last executed tail when output is on (final-snapshot
  behavior). The summary graph has no outputs.
- Fail block output: white (37), child ANSI stripped, `Output:` or
  `Output (truncated):`, omitted when empty. This is fail-block logic, not
  graph output; do not route it through the shared output policy.
- The renderer returns styled ratatui `Text`; the summary serializes the same
  `Text` to ANSI, so colors/ANSI cannot drift between live and summary.
- `fit_line` (header) and the graph's span truncation share the goal of
  ANSI/width correctness; the header's `fit_line` is used for the gray header
  and the graph truncates spans by display width.

## 5. What the summary should print

Compact summary (failed task in the graph, then the fail block repeats the full
task line and details):

```
3/5 · run-... · spec.toml
✔ ok    2/2   1.0s
✗ bad   1/2   1.0s
– skip          0.0s

✗ bad   1/2   1.0s
  Command: echo two; exit 1
  Code: 1
  Log: ...
  Output: ...
```

- The failed task line is in its normal graph position with the same marker,
  counter, timer, and styles as the live compact graph.
- The fail block below is separated by a blank line and keeps the full failed
  task line (no separate `Failure:` heading), then the Command/Code/Log/Output
  details. The duplicate task line is intentional per the decision.
- The graph has no command lines and no outputs (compact). The fail block has
  the failing command's details/output. If a failed task has multiple non-zero
  commands, current behavior shows only the first; keep that unless a separate
  decision says to expand.
- The header stays first, gray, unchanged
  (`[finished/total] run_id · spec_path`).
- With the exit-time tree toggle on, the graph includes the failed task line
  and its executed command lines; the fail block repeats the failed task line
  and its executed command lines before the details. The summary graph still
  has no graph outputs; failed output stays in the fail block.
- Fail blocks can widen the serialized summary beyond the graph width (current
  `render_text_ansi` sizes to the widest line). The graph width is independent;
  do not silently truncate output.

Before/after for the current compact summary (the failed task is now in the
graph, and the fail block repeats the line):

```
current:                            after:
✔ ok    2/2   1.0s                  ✔ ok    2/2   1.0s
– skip          0.0s                ✗ bad   1/2   1.0s
                                    – skip          0.0s
                                    (blank)
                                    ✗ bad   1/2   1.0s
                                      Command: ...
```

## 6. Implementation record / migration

1. **Added `src/tui/graph.rs`** with `GraphOptions`, `FailedOutputPolicy`,
   `TreeCommands`, `graph_layout`/`graph_layout_fixed`, `render_graph`,
   `render_fail_blocks`, `render_frame`, `live_line_index`,
   `render_text_ansi`, and the ANSI/serialization helpers. It owns the line
   builders and layout math; the old renderers were not copied as a third path.
2. **Live first:** `terminal.rs::run_tui` now calls `graph::render_graph` with
   the live options (toggles, current, spinner, `Always`, `All`). The live
   output policy (failed output always, live output gated by `o/O`, tree/pending/
   current/spinner) and width/truncation are preserved.
3. **Summary graph:** `print_summary` calls `graph::render_graph` with
   `show_tree` from the exit-time toggle, `show_output: false`,
   `include_failed: true`, `spinner: None`, `Never`, and `Executed`. The graph
   includes failed tasks.
4. **Fail blocks:** `print_summary` calls `graph::render_fail_blocks` and
   `render_frame`; the fail block keeps its full task line, executed tree
   command lines, and details/output. No duplicate-suppression logic remains.
5. **Terminal wiring:** the exit path still prints the summary from the final
   snapshot with the live `show_tree` toggle; cleanup, alternate-screen,
   exit-code, and signal logic are unchanged.
6. **Tests:** added renderer-level parity, failed-in-graph/duplicate (compact
   and tree), and live-vs-summary policy tests; updated/added summary tests for
   the failed-in-graph shape and the tree duplicate. The full suite is green.
7. **Cleanup:** removed the old summary line builders/layout math and the old
   live renderer; `model.rs` is header/geometry plus `#[cfg(test)]` wrappers
   that delegate to the graph. The remaining wrappers duplicate only test
   option setup, not rendering.

Alternatives considered and rejected:

- **Literal frozen frame:** capture the last rendered Text/ANSI and append fail
  blocks. Rejected: it includes live toggles/spinner/current, can be unsettled,
  and still needs a shared renderer to avoid drift. The summary is re-rendered
  from the final snapshot.
- **Shared ANSI strings instead of ratatui `Text`:** keeps the live pure-string
  architecture, but the summary must parse/re-render ANSI and styles; more
  friction for the fail-block/color rules. `Text` was chosen.
- **Removing the summary tree toggle:** rejected by the user; the summary keeps
  the exit-time tree toggle and follows live's tree/compact mode.

## 7. Tests and verification

Required coverage (actual tests):

- **Renderer-level parity:** `summary_graph_matches_shared_renderer_for_same_options`
  renders the summary graph and a direct shared graph with the same options
  (compact, no outputs, failed output suppressed, executed tree commands) and
  asserts the graph text is identical. This is the regression guard for "the
  renderer cannot diverge."
- **Policy separation:** `live_policy_shows_failed_output_while_summary_graph_suppresses_it`
  renders the live options (`Always`) and the summary options (`Never`) with
  the same dataset; asserts the live graph contains the failed output, the
  summary graph does not, and the fail block does. This covers the intentional
  real-mode difference.
- **Failed in graph / duplicate:** `summary_compact_puts_failed_task_in_graph_and_fail_block`
  and `summary_tree_includes_failed_task_and_repeats_it_in_fail_block` assert
  the failed task line is in the graph, repeated in the fail block, and that
  the fail block carries Command/Code/Output details (and the tree graph
  includes the failed command line).
- **Compact summary:** no tree command lines and no graph outputs in the
  summary graph; the fail block still has the failing command details/output
  (white, ANSI-stripped, truncated label, empty-output omission). Existing
  summary tests cover counters/width/timers/header/white output/zinit-style
  ANSI stripping.
- **Tree summary:** the tree test asserts the failed task line and its command
  line are in the graph, the fail block repeats the task line, and the details
  are present. Summary tree command scope is executed lines (current behavior).
- **Counters/layout:** `n/total`, no brackets, shared width (`0/11` vs ` 0/2`),
  right-aligned, two columns before the right-aligned timer column sized to
  the longest timer; skipped/pending no counter and names left-aligned; timers
  align; zero-command tasks no counter.
  Existing live/summary tests cover these.
- **Live:** existing toggles (`t/T`, `o/O`), current command/spinner, pending
  commands, failed output policy, resize/alternate-screen, Ctrl+C
  first/second press, SIGTERM (no summary), plain mode unaffected (PTY/unit).
- **PTY:** summary after exit contains the failed task in the graph and the
  fail block; default path stays on the primary screen (no `?1049h/l`);
  alternate screen still swaps; live tree/output behavior unchanged.
- **Manual:** tmux/Ghostty live with tree/output on, then summary after exit
  (compact or tree) with the failed task in the graph and fail block;
  narrow/wide; 11 vs 2 counters; failing/skipped summary.

Existing tests to be aware of:

- `src/summary.rs` tests: the failed task now appears in the graph; assertions
  that assumed failed-only-in-fail-section were updated/removed. The fail-block
  content tests still pass.
- `src/tui/tests.rs` and `tests/tui_live.rs`: live rendering/toggles remain
  green; the model wrappers delegate to the shared renderer, so the older
  behavioral tests exercise the shared path.
- Add a parity test at the assembly level (not just two calls to the same
  private helper): the summary graph portion is extracted from the printed
  summary and compared with a direct shared render using the same options.
  This is the test named above.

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

1. **Fail block heading/duplicate task line.** RESOLVED: no separate heading;
   the fail block keeps the full failed task line, so failed tasks are mentioned
   twice. This was the chosen behavior.
2. **Fail block scope.** Current: one block per failed task, first non-zero
   command. Keep, or expand to all non-zero commands? Kept at current scope
   unless a separate decision says otherwise.
3. **Live failed output when `o/O` is off.** RESOLVED: kept unconditional
   (`FailedOutputPolicy::Always`) per current behavior. The summary suppresses
   graph outputs and the fail block carries the output.
4. **Summary width/min-terminal and fail-block width.** Current summary can be
   wider than the terminal because fail blocks/log paths widen it. Kept:
   serialize to the widest line; the graph width is independent. Do not
   silently truncate output. If fitting to the terminal is wanted later, it is
   a separate change.
5. **Header brackets.** The header's `[finished/total]` is the aggregate command
   progress (done/total commands, conditions excluded), matching the progress
   bar; per-task counters are bracketless. Left unchanged.
6. **Pending marker color.** RESOLVED: unified to DarkGray in the shared
   renderer. The old live used White; DarkGray is the chosen semantic and both
   modes now share it.
7. **Literal last frame.** RESOLVED: final snapshot + shared renderer, not a
   captured frame. If the exact last frame (spinner/current/toggles) is later
   required, capture the rendered Text and append fail blocks; document that it
   is a frozen frame and may be unsettled.
8. **Summary tree mode.** RESOLVED: kept at the exit-time tree toggle (not
   removed). The summary graph follows live's tree/compact setting; it has no
   graph outputs and failed output stays in the fail block. Summary tree
   command lines are executed lines (current summary behavior); live tree
   shows all commands including pending. If full live-equivalent pending lines
   are wanted for the summary tree, change the summary's
   `tree_commands` to `TreeCommands::All` (one policy value); the failed task
   line/styles already match live.

Known risk: the summary tree command-scope difference (`Executed` vs live
`All`) is deliberate and documented, not an accident. The failed task line and
styles are shared; only pending command visibility differs.

## 9. References

- Current behavior/spec: `docs/tui-normal-screen.md` (and historical
  `docs/03-ratatui-refactor.md`, done/superseded).
- Live loop/exit: `src/tui/terminal.rs::run_tui` (loop, width, cleanup,
  `print_summary` call).
- Shared renderer: `src/tui/graph.rs` (`GraphOptions`,
  `FailedOutputPolicy`, `TreeCommands`, `graph_layout`/`graph_layout_fixed`,
  `render_graph`, `render_fail_blocks`, `render_frame`, `live_line_index`,
  `render_text_ansi`, ANSI helpers).
- Shared header/geometry: `src/tui/model.rs` (`build_header`, `fit_line`,
  `structural_max`, `#[cfg(test)]` wrappers).
- Summary entry/tests: `src/summary.rs` (`print_summary`, tests).
- Parsed ANSI: `src/tui/render.rs` (`parse_ansi`).
- Engine types: `src/exec` (`TaskResult`, `CommandResult`, `LiveCommand`,
  `TaskStatus`, `format_duration`).
- Tests: `src/tui/tests.rs`, `src/summary.rs` tests, `tests/tui_live.rs`,
  `tests/exec.rs`.
- Build/environment notes: `docs/devcontainer-limitations.md`; use the
  `cmdag-target` volume and `CARGO_TARGET_DIR=/tmp/target`.

Do not implement this by adding a third task-line renderer or by capturing the
last frame and calling it "shared." The point is one graph path, one fail-block
path, and one frame assembly.

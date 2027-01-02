# TUI progress bar — spec and implementation

Status: implemented and committed in `2551da1` on `main`.
Last release: `v0.2.2`.

## Intended behavior

- The bar is optional and sits under the TUI header. It is disabled by default;
  enable with `--progress true` or `[options] progress = true`. `p`/`P` toggle
  it in the live TUI.
- It is a horizontal bar of `―` (U+2015), not `–`, `█`, or `░`.
- The gradient is fixed per position across the full bar: dash `i` always uses
  the same filled color (first dash blue, last position green), independent of
  the fill percentage. The filled prefix uses those precomputed colors;
  unfilled cells are `Color::DarkGray`. Fill must not shift the gradient.
- When any task fails, the filled prefix is solid red and the fill percentage
  is unchanged; otherwise the gradient is used.
- The bar width is the wider of the header and graph/content width
  (`layout.width`), so it spans the graph when the header is narrower and does
  not end early when the graph is wider. The header display/full width and the
  graph/timer width can differ (header display 45, full header 123, graph/timer
  33); the bar uses the maximum, not a shortened header width.
- The summary bar is a separate case: filled, full width of the wider
  header/graph (`layout.width`), so it spans the graph when the header is
  narrower; gradient when nothing failed and red when any task failed. The
  summary includes the bar only when it was enabled (or toggled on) at exit.
- `p` and `P` toggle the same visibility (like `t`/`T` and `o`/`O`); the toggle
  also controls whether the summary prints the bar.

## Implementation

- `src/tui/graph.rs::graph_layout`/`graph_layout_fixed` compute a dynamic
  `timer_width` (longest rendered task/command/live timer, min 1) and a
  right-aligned timer column: the column occupies the last `timer_width`
  cells, so the longest timer ends at the layout width and shorter timers
  share its start column. Both bars use `layout.width`, the wider of the
  header and graph/content widths; the summary bar no longer uses only the
  header width. Outputs are excluded from the width so a long output line
  cannot widen the timer column. `run_tui` passes `layout.width` to
  `draw_frame`.
- `src/tui/terminal.rs::progress_line_with_status(done, total, width, failed)`
  builds the bar: filled cells use `Color::Rgb(255, 0, 0)` when `failed`,
  otherwise the fixed gradient; unfilled cells are `Color::DarkGray`. The fill
  calculation is unchanged. `draw_frame` takes `progress_width` and
  `progress_failed`; `run_tui` recomputes the bar width and `any_failed` each
  frame. `show_progress` is toggled by `p`/`P`; the structural layout and the
  summary receive the live value.
- `src/summary.rs::print_summary(..., show_progress, out)` inserts a full bar
  under the header only when `show_progress` is true, using the summary header
  width and the red/gradient rule. All callers pass the live value (the exit
  path passes the final `show_progress`).
- `src/tui/graph.rs::write_sgr` now emits `38;2;r;g;b` for `Color::Rgb` and
  `38;5;n` for `Color::Indexed`; previously those fell through to default
  foreground. This fixes the summary gradient/red being invisible in the ANSI
  summary output.

## Tests

- `progress_bar_aligns_with_timer_column` (live): waits for a stable frame with
  a long task name, locates the header, the first all-`―` line, and a timer
  line; asserts the bar ends at the timer line's last cell and the dash count
  equals the timer width.
- `tui_progress_bar_enabled_and_hidden_by_default` (live): with `--progress
  true`, asserts the bar width equals the timer width, the gradient RGB codes
  are present, and no bar appears by default.
- `progress_bar_toggle_p_p_controls_live_and_summary` (live): default has no
  bar; `p` shows it and the summary includes it; `P` shows it and the summary
  includes it; `p` then `P` hides it and the summary omits it.
- `progress_bar_turns_red_when_a_task_fails` (live): polls the raw stream while
  the process is alive and requires `38;2;255;0;0` before the summary is printed.
- `summary_bar_is_red_when_any_task_failed`, `summary_bar_is_gradient_without_failures`,
  and `summary_omits_progress_bar_when_disabled` (unit): the summary bar is
  full width, red on failure, gradient otherwise, and omitted when the toggle
  is off.

## Verification

- Devcontainer (`cmdag-dev:latest`, `CARGO_TARGET_DIR=/tmp/target`):
  `cargo fmt && cargo clippy --all-targets -- -D warnings && cargo test -q`
  → 82 unit + 32 cli + 23 exec + 33 tui_live + 21 validate = 191 passed,
  0 failed. No host `cargo` used for verification.
- The old `bar_width == header_width` assertion encoded the bug (header display
  45 / full 123 vs timer 33); it now asserts the timer width with a comment.
  The alignment test's byte offsets were fixed to `chars().count()` because
  `―` is multibyte.
- Released as `v0.2.2`.

## Notes

- The summary bar and the live bar both use `layout.width`, the wider of the
  header and graph/content width; the graph never extends past the bar. When
  content is wider than the header, the layout/bar widen with it. The timer
  column is sized to the longest timer and right-aligned to the layout width.
- The live bar width is the layout width (timer column end), sized to the
  longest timer; adding a task with a longer timer widens it, while long
  output lines do not.
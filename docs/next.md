# TUI progress bar — status

All items from the original note are implemented and committed in `2551da1`:

- Live bar width is the wider of the header and graph/layout width, so it
  spans a wider graph; `progress_bar_aligns_with_timer_column` covers the
  narrower-header case indirectly, and the summary test covers a narrow header
  with a wide graph.
- `p`/`P` toggle the same visibility (like `t`/`T`, `o`/`O`). The summary
  includes the bar only when it was enabled/toggled on at exit.
- The summary bar is retained: full width of the wider header/graph, gradient
  when nothing failed and red when any task failed.
- The bar turns red when any task fails, keeping the fill percentage.
- `render_text_ansi` now emits RGB/Indexed SGR codes so the summary gradient
  and red bar are actually colored (previously default foreground).

Verification: devcontainer `cargo fmt`, `cargo clippy --all-targets -- -D
warnings`, and `cargo test -q` are green (190 tests). `v0.2.1` is released.

See `docs/tui-progress-bar-spec.md` for the full spec and test list.
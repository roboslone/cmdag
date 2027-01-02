# TUI progress bar — status

All items from the original note are implemented and committed in `2551da1`:

- Live bar width is the timer column (graph width), not the full/header width;
  `progress_bar_aligns_with_timer_column` is the regression test.
- `p`/`P` toggle the same visibility (like `t`/`T`, `o`/`O`). The summary
  includes the bar only when it was enabled/toggled on at exit.
- The summary bar is retained: full width under the summary header, gradient
  when nothing failed and red when any task failed.
- The bar turns red when any task fails, keeping the fill percentage.
- `render_text_ansi` now emits RGB/Indexed SGR codes so the summary gradient
  and red bar are actually colored (previously default foreground).

Verification: devcontainer `cargo fmt`, `cargo clippy --all-targets -- -D
warnings`, and `cargo test -q` are green (168 tests). `0.1.16` is not released.

See `docs/tui-progress-bar-spec.md` for the full spec and test list.
# TUI tree toggle shrink: stale bottom lines

Status: fixed and verified; not released. The next patch would be 0.1.14.
Context: cmdag 0.1.13 (`ddfa285`) baseline; default inline TUI, Linux
devcontainer/PTY, 2027-01-01.

## Summary

In the default inline TUI, when a height-changing action makes the inline block
shorter, the rows below the new viewport keep stale cells from the old block.
This applies to `t`/`T` (tree <-> non-tree), `o`/`O` (output on/off), and
any resize/state change that makes the inline viewport shorter while the
terminal still shows the old rows.

The minimal case is one task with one completed command and one live command:
the tree block is 4 rows (header + task + 2 commands), the non-tree block is
3 (header + task + live command). After toggling, the old 4th row (the old
live command with its old timer) remains. Tall/capped graphs are a larger
version of the same bug, not a requirement; a 4->3 shrink reproduces it.

## Minimal repro (100x30 PTY, default inline)

```toml
[options]
show-tree = true
show-output = false

[tasks.t13]
cmd = ["echo bottom-done", "sleep 5"]
```

Wait until the task is running its second command (`1/2` and the live
`sleep 5`), press `t`.

BEFORE:

```text
[0/1] ...
⢿ t13                  1/2 0.5s
    ✔ echo bottom-done     0.0s
    ⢿ sleep 5              0.5s
```

AFTER (buggy):

```text
[0/1] ...
⣟ t13                  1/2 1.9s
    ⣟ sleep 5              1.9s
    ⢿ sleep 5              0.5s
```

The new non-tree graph is 3 rows; the old 4th row is outside it and remains.
The old completed-command row is overwritten by the new live row; the old
live row is not. The 13-task large spec (12 quick 3-command tasks plus t13
with `echo bottom-done`, `sleep 5`) also reproduces: header `[12/13]`, new
graph 15 rows, old duplicate at row 16 after `t9` (not adjacent to `t13`).
Use the minimal spec for the regression test; use the 13-task spec for the
large-shrink matrix case.

Expected after the fix: the new non-tree graph is fully visible, the old live
command appears once with the current timer, and rows below the new block are
blank/cleared.

## Root cause

`src/tui/terminal.rs::apply_resize` computes the new inline viewport. For a
height shrink with the same width and the same block top, it called
`terminal.resize(desired)`. ratatui 0.30.2's `Terminal::resize` clears only
the new viewport (`clear_viewport`), not the old block rows outside it. Those
rows kept stale cells. The width-shrink path already rebuilt/cleared, and the
scroll-up path rebuilt/cleared; the plain height-shrink path did not.

Fix: when the new inline viewport is shorter and neither the width-shrink nor
the scroll-up path applies, clear the old viewport rect (scoped to the block,
not the whole screen) before `terminal.resize(desired)`. This covers `t`/`T`,
`o`/`O`, and any other `apply_resize` height shrink (including a terminal
resize that recomputes a shorter viewport while the old rows remain on
screen). The width-shrink and scroll-up paths already clear/rebuild; the
alternate screen uses the full-screen viewport/diff and was not affected.

## Verification

- `tui_toggle_tree_shrink_clears_stale_rows` (minimal 4->3 shrink): failed
  before the fix with 2 `sleep 5` lines / 4 non-empty rows; passes after.
- `tui_toggle_large_tree_shrink_clears_stale_rows` (13-task 52->15 shrink):
  failed before with the old duplicate at row 16; passes after.
- `tui_output_toggle_shrink_clears_stale_rows` (`o` output-toggle 7->3
  shrink, terminal height unchanged): failed before with the old
  `OUTPUTMARKER` row; passes after.
- Devcontainer (`cmdag-dev:latest`, Linux):
  `cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test`
  passes, including all 25 `tui_live` tests and the three new shrink tests.

No release; commit to `main`.

## Matrix / notes

- Tall/short: minimal 4->3 and large 52->15 covered.
- Inline/alternate: inline fixed; alternate was already clean (full-screen
  viewport/diff); keep as a control.
- Tree->non-tree and non-tree->tree: the shrink path is fixed; the grow path
  (non-tree->tree) was already correct and is covered by the existing toggle
  test.
- Output on/off: the `o` shrink is covered; the output tail reserve changes
  the structural height.
- Terminal sizes around the viewport: the fix clears the old viewport rect
  whenever the computed viewport shrinks; the `t`/`o` tests cover block shrinks
  with the terminal unchanged, and the existing resize tests cover the
  no-shrink/grow paths.
- Follow/scrolled: the regression is follow mode; the follow logic keeps the
  live line in view. In manual-scroll mode the offset is preserved/clamped to
  the new max offset, not rebased to the live line (no jump). If a future
  change rebases offset, add a manual-scroll assertion.
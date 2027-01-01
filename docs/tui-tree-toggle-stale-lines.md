# TUI tree toggle shrink: stale bottom lines

Status: open investigation note for a fresh session. Not fixed.
Context: cmdag 0.1.13 (`ddfa285`), default inline TUI, Linux devcontainer/PTY,
2027-01-01.

## Summary

In the default inline TUI, if the tree graph is taller than the terminal (so the
inline block is capped/scrolled) and you press `t`/`T` to toggle to a shorter
non-tree graph, the bottom of the terminal can keep stale lines from the old
tree view. In the reproduced case an old live command line remained as a
duplicate with an old timer; the old completed command line happened to clear.
The bug needs a tall/scrolled graph; short graphs that fit did not reproduce.

## Repro

Spec (100x30 PTY, default inline view): 12 quick tasks `t1`-`t12`, each with
three `echo` commands, plus a long task:

```toml
[options]
show-tree = true
show-output = false

[tasks.t1]
cmd = ["echo t1-c1", "echo t1-c2", "echo t1-c3"]

# ... t2 through t12 follow the same pattern ...

[tasks.t13]
cmd = ["echo bottom-done", "sleep 5"]
```

Run the TUI (or the `TuiSession` harness at 100x30), wait for `sleep 5`, wait
~0.5s, press `t`, wait ~0.8s, capture the screen.

Observed BEFORE:

```text
[0/1] 01a2d223-... · /tmp/.../tasks.toml
⡿ t13                                              1/2 0.4s
    ✔ echo bottom-done                              0.0s
    ⡿ sleep 5                                       0.4s
```

Observed AFTER:

```text
[0/1] 01a2d223-... · /tmp/.../tasks.toml
⢿ t13                                              1/2 1.3s
    ⢿ sleep 5                                       1.3s
    ⢿ sleep 5                                       0.5s
```

The second `sleep 5 0.5s` line is stale: the new non-tree graph should have
only one live `sleep 5` (the 1.3s line). The old `bottom-done` line was cleared
in this run, so a regression test must not only check that completed commands
disappeared; it should check the duplicate/old live line (or compare the whole
bottom block).

Expected: after the toggle the graph is the non-tree graph; no rows from the old
tree view remain below/within the block; the live command appears once with the
current timer; any rows no longer part of the block are cleared.

## Suspected cause / leads

- `src/tui/terminal.rs::apply_resize` is called by the `t`/`T` handler (~565).
  It recomputes `reserved_structural` and the inline viewport. For an inline
  height shrink with the same width, the current path calls
  `terminal.resize(desired)` without an explicit clear (the width-shrink path
  clears/rebuilds; the scroll-up path rebuilds/clears). The large inline graph
  was taller than the terminal, so the viewport was capped/scrolled; the new
  structural-height shrink may not resize/rebase the visible window the way the
  small-graph case does.
- The loop computes `max_offset` from `graph_lines.len() - list_height`, clamps
  `offset`, and follows the live line. When the graph shrinks, `offset`/`max_offset`
  need rebasing; a stale offset/visible window can leave an old row in the
  rendered area. The duplicate old timer suggests the old row was still in the
  rendered/terminal area, not just a wrong offset.
- `draw_frame` renders only the new `visible` lines into the fixed viewport; if
  the viewport is taller than the new lines and the resize/diff path does not
  clear the remainder, old cells persist. The alternate-screen cases did not
  reproduce (the full-screen viewport/diff cleared them), so focus on the inline
  capped/scrolled path first, but test alternate as a control.
- `structural_max` (`src/tui/model.rs`) counts all commands in tree mode and
  running tasks in non-tree mode; that is why toggling tree off can shrink the
  block by many lines. `reserved_structural` also adds the 4-line output tail
  when a task is running and output is shown; test with output on/off.

Relevant files:

- `src/tui/terminal.rs`: `apply_resize`, `draw_frame`, `reserved_structural`,
  the `t`/`T` handler, and the viewport/offset/follow logic in `run_tui`.
- `src/tui/model.rs`: `structural_max`.
- `src/tui/graph.rs`: `render_graph` / line construction.
- `tests/tui_live.rs`: `TuiSession` harness (`spawn`, `spawn_alternate`,
  `screen`, `send_bytes`), `screen_contents`, and the existing
  `tui_toggle_tree_shows_completed_commands` test (non-tree -> tree grow; it
  does not cover tree -> non-tree shrink/stale rows). Temporary repro tests used
  for this note were removed; recreate a regression test.

## Next steps

1. Add a PTY regression test with the large inline spec (100x30): start tree,
   wait, press `t`, capture after; assert the live command appears once and the
   old timer/duplicate is gone (and ideally compare the bottom block to the
   expected non-tree graph). Keep short-graph and alternate-screen controls.
2. Instrument/log around the toggle: structural, viewport height/start, offset,
   `max_offset`, `graph_lines.len()`, `visible.len()`, and whether the old row is
   inside the new visible window or outside it. This distinguishes
   viewport-not-shrinking, offset/rebasing, and renderer-not-clearing.
3. Fix candidates: clear/rebuild the old inline viewport when shrinking height
   (scoped to the block, preserving scrollback/prior content), rebase
   `offset`/`max_offset` and force a full redraw on shrink, and ensure rows
   beyond `visible` are cleared. Check ratatui fixed-viewport `resize` semantics.
4. Matrix: tall/short, inline/alternate, tree->non-tree and non-tree->tree,
   output on/off, terminal sizes around the viewport, follow/scrolled. Run
   fmt/clippy/full suite; add a test that fails before and passes after. Do not
   release until fixed.

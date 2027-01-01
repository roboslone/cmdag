> Status: DONE / HISTORICAL ONLY. Original name: `TASK.md`.
> This is the original TASK.md from the initial implementation. The work it describes is complete.
> This file is kept for history only and is not an active spec.

# cmdag implementation task

Working directory: `/Users/roboslone/Documents/cmdag`. Implement the `cmdag` tool described in `/Users/roboslone/Documents/cmdag/TODO.md`. `TODO.md` is the authoritative behavioral specification; this file is operational. Read this file first, then `TODO.md` fully. Do not edit either file unless I ask. If they conflict, ask.

## Goal and scope

- Build a new Rust project/binary named `cmdag` in this directory. Target the full spec in `TODO.md`, not an MVP. If full completion is not achievable, stop at a coherent milestone and report exactly what remains; do not silently omit features or claim success.
- Prioritize: CLI listing/spec discovery/parse/validate → selection/topsort/dedup → execution (conditions before commands, env/dir, concurrency, failure/skip propagation, logs, plain output, exit codes) → TUI → signals/summary/polish. Core correctness first; TUI and signals are required for full scope.
- "One-shot" means one autonomous implementation run, with questions only for blockers; it does not mean "never ask."

## Deliverables

- Rust crate/binary `cmdag` (Cargo), source, and tests.
- `.devcontainer/devcontainer.json` + Dockerfile (reuse/fix if present) that provides Rust/cargo and build tools; it must build and run tests.
- `README.md` with usage, exit codes, assumptions, and limitations.
- `ASSUMPTIONS.md` for documented choices.
- Leave `TODO.md` and this file intact.

## Devcontainer contract

- Create/start the devcontainer before implementation. Pin the Rust toolchain/version (e.g. `rust-toolchain.toml`) and record the image/toolchain.
- All builds, tests, lints, and manual smoke checks MUST run inside the devcontainer. Do not use host `cargo`/`rustc` for verification; host-only checks do not count. Show the exact command and result in the final report.
- If Docker/devcontainer cannot be started, stop and ask; do not fall back to the host.

## Questions and assumptions

- Ask only when the answer changes behavior/acceptance or `TODO.md` is contradictory. For non-behavioral choices (crate versions, module layout, test framework, formatting, internal log naming), choose reasonable defaults and document them in `ASSUMPTIONS.md`.
- Ask in one consolidated batch, with context, recommended options, and impact; wait for answers, then continue. Do not ask dozens of small questions.
- If a test reveals a spec bug/ambiguity, ask/record before changing behavior.
- Precedence: `TODO.md` is behavioral authority; this file is operational; conflict = ask.

## Implementation order / chunks

Work in these chunks, test-first, and leave each green/committed before moving on:

1. Devcontainer, repo skeleton, `--help`/`--version`, `--spec`, `--ui`, listing, basic CLI validation.
2. Spec discovery (cwd, `$HOME/.config/cmdag`, upward max 10), TOML parse/validation (duplicates, alias shadowing, cycles, missing deps, unknown keys, names/aliases/length/control/glob rules), selection globs/dedup, topsort with name ties.
3. Execution core: conditions before commands, env/dir precedence/expansion order, concurrency, failure/skip propagation, logs, plain output, exit codes.
4. TUI (PTY-driven tests).
5. Signals (SIGINT/double SIGINT), summary integration, polish.

## Test strategy

- Build the binary and test external behavior through subprocess/CLI: stdout/stderr/exit codes/files/PTY. Avoid testing internals; unit tests only for pure logic if necessary, and not as primary coverage.
- Build a reusable harness: temp dirs, controlled `HOME`/`PATH`/`SHELL`/cwd, fake command scripts, no network/system commands (no `apt-get`), cleanup, unique dirs, parallel-safe tests. Use controlled start/finish via files/barriers, not sleeps, for concurrency/order.
- Normalize volatile output (UUIDv7, ISO timestamps, durations, log paths, hashes) via regex/snapshots; do not add undocumented production hooks unless approved.
- You may use `assert_cmd`, `predicates`, `tempfile`, `rstest`, `snapbox`/`trycmd`, `insta`, `wait-timeout`, `nix`/`subprocess`, and a PTY crate/`script`; choose what fits, but provide helpers.
- TUI: PTY with fixed size; feed `O`/`T`/resize/scroll; normalize ANSI; test pending/skipped/running/failed statuses, output blocks, tree view, truncation, and keys; no timing-based assertions.
- Signals: spawn in a process group; send SIGINT once, wait, assert exit/summary; send second SIGINT, assert 130/orphan message/timeouts/cleanup; do not kill the test runner.
- Concurrency: controlled start/finish scripts/barriers; test concurrency limit, failure propagation, independent branches, dedup/topsort, and conditions before commands; no sleep-based ordering.
- Logs: assert path/format/content/index/invalid UTF-8/prefixes; all logs kept; normalize run ID/timestamps.
- Coverage: every exit code, CLI flag, precedence, TUI key/status, log case, and validation error in an acceptance matrix—not line coverage, but behavior coverage. Keep tests fast; separate slow TUI/signal tests with timeouts; do not retry flaky tests to hide harness problems.

## TDD rules

- Write a test plan/matrix first, then chunk tests before code.
- For each chunk: write/freeze tests (commit), implement, run, fix code; repeat. If a test is inadequate, stop and rewrite it with a reason before implementing; if the code is wrong, fix code. Do not edit assertions to make failures pass.
- Each chunk must be green and committed before moving on. Do not leave half-finished chunks. Leave the repo buildable and clean.
- Final report: what was implemented, commands run inside the container and results, acceptance matrix status, assumptions, gaps/spec issues. If incomplete, state exactly what remains; do not claim success.

## Definition of done

- Devcontainer builds; `cargo build`/`cargo test` pass inside it; fmt/clippy pass if you add them.
- Acceptance matrix passes for the full spec (or a precise, reported subset if you hit a hard blocker).
- `README.md` and `ASSUMPTIONS.md` are accurate.
- No known spec contradictions were implemented silently.

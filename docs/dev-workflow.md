# Dev workflow and release

How to finish a feature and ship a release in this repo. This is the entry
point for future sessions/agents. The short version:

- Implement and verify in the devcontainer (Linux), with fmt/clippy/test clean.
- Commit, bump `Cargo.toml`/`Cargo.lock` if releasing, create an annotated
  `v*` tag, push `main` and the tag.
- CI does the heavy lifting: cross-target builds, crates.io publish, and the
  GitHub release assets/checksums. The agent's release job is the commit/tag/
  push and verification, not manual publishing.

If CI fails, fix the commit/workflow and re-run or cut a new version. Do not
manually publish or create the GitHub release as the first response.

## Devcontainer quick start

There is no `devcontainer` CLI or VS Code server here; use plain Docker with
the `cmdag-dev:latest` image (`rust:1-bookworm`, Rust 1.101.0, rustfmt/clippy,
`/workspace`).

One-shot, no state:

```sh
docker run --rm -v "$PWD":/workspace -w /workspace cmdag-dev:latest \
  bash -lc 'cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test'
```

Recommended for repeated work (named target volume):

```sh
docker volume create cmdag-target   # once

docker run --rm \
  -v "$PWD":/workspace -w /workspace \
  -v cmdag-target:/tmp/target -e CARGO_TARGET_DIR=/tmp/target \
  cmdag-dev:latest \
  bash -lc 'cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test'
```

- Never use `/workspace/target`: the container is Linux, and the bind-mounted
  host `target/` would receive Linux ELF binaries. Always set
  `CARGO_TARGET_DIR` outside the mount (the named volume above).
- Rebuild the image after changing `.devcontainer/Dockerfile`:
  `docker build -f .devcontainer/Dockerfile -t cmdag-dev .`
- Start/keep the Docker daemon running; if `docker run` cannot connect, start
  Docker Desktop and wait.
- Interactive TUI/shell work needs `-it`; headless tests drive their own PTY.
- The container is Linux; don't expect to run the resulting binary on macOS.
  macOS/arm release builds happen natively in CI.
- `--rm` removes the container, not the named volume; the volume can go stale.
  If behavior looks wrong, use a new volume name or remove it.
- Full Docker limitations (root/ownership, no devcontainer lifecycle, network,
  stale volumes, etc.): [devcontainer-limitations.md](devcontainer-limitations.md).
- Last verified: 190 tests (80 unit, 32 cli, 23 exec, 33 tui_live, 21
  validate) after the JSON/event-stream changes (plain removed). The canonical
  command is the source of truth; update this count when the suite changes.

## Finishing a feature

1. Read the task/spec and relevant docs; identify the behavior, files, and
   tests. Preserve locked behaviors (see the design docs; e.g., failed tasks
   in the graph, live failed-output policy, exit-time tree toggle).
2. Implement in the devcontainer. Add/update unit, integration, and PTY tests
   for behavior you touch; update user-facing docs if output/UX changes.
3. Run the canonical command until fmt, clippy (`-D warnings`), and all tests
   are clean. Do not use host `cargo`/`rustc` for verification; host-only
   checks do not count.
4. Review `git status`/`git diff --check`; remove stray artifacts/logs; make
   sure new files (including new modules) are staged/committed. The tag ships
   the commit, not the working tree.
5. Commit with a clear imperative message. Include code, tests, and docs; use
   a separate release commit if that matches the repo history. If the change
   is not being released yet, commit to `main` (the observed convention) or
   your branch/PR workflow.
6. If releasing, bump the version in `Cargo.toml` and `Cargo.lock` together.
   Check crates.io for the latest published version (it may lag behind git
   tags). Use patch for fixes, minor/major per semver. Update README/docs if
   they state a version. Verify `cargo metadata --locked` (or the canonical
   command) succeeds.
7. Create an annotated tag on the commit that has the version bump and all
   changes:
   ```sh
   git tag -a vX.Y.Z -m "Release X.Y.Z"
   ```
   The tag must be `v*` for the release workflow.
8. Push `main`, then the tag:
   ```sh
   git push origin main
   git push origin vX.Y.Z
   ```
   If you must move an unreleased tag (e.g., the workflow was wrong), delete
   and re-push it so GitHub starts a new run:
   ```sh
   git push origin :refs/tags/vX.Y.Z
   git push origin vX.Y.Z
   ```
   Do not move a tag that already has a GitHub release/crates.io publish; cut
   a new version instead.
9. Let CI run. The tag push triggers Release; the main push triggers CI. Do
   not run the release workflow manually for a normal release.
10. Verify: the Actions run succeeds, crates.io has the version, and the
    GitHub release has all assets plus `SHA256SUMS`. If it fails, read the run
    annotation/log, fix the workflow/commit, and re-run or cut a new version.

At the time of writing, `v0.1.13` is released; the next patch would be
`0.1.14`. Check `Cargo.toml`/crates.io before choosing a number.

## What CI does, and what the agent must not do

CI `Release` (on `v*` tags) does the heavy lifting:

- builds four targets: x86_64 Linux, aarch64 Linux, aarch64 macOS, x86_64
  macOS (Linux via the devcontainer, macOS native);
- packages tarballs and `SHA256SUMS`;
- publishes to crates.io with `CARGO_REGISTRY_TOKEN` (tag-gated);
- creates the GitHub release with the assets.

CI `CI` (on push/PR) runs fmt/clippy/test in the devcontainer.

The agent should not:

- run `cargo publish` manually or create the GitHub release as the first
  response to a CI failure;
- build all four targets locally or try to replace the release matrix;
- force-move a released tag/version.

If CI is blocked, diagnose the workflow first. Common causes:

- dirty checkout at publish (see below);
- `Cargo.toml`/`Cargo.lock` mismatch (`cargo publish --locked`);
- missing/untracked files in the tagged commit;
- `CARGO_REGISTRY_TOKEN` missing/invalid (only if the log shows an auth
  error, not the dirty-tree error);
- workflow order/asset path issues.

Then fix and re-run, or cut a new version if the tag was already published.

## Release workflow pitfalls (learned the hard way)

The first `v0.1.12` release failed because the release job downloaded the
build artifacts into `dist/` and wrote `SHA256SUMS` before running
`cargo publish --locked`; cargo saw five uncommitted files and refused
("pass `--allow-dirty`"). The token was not the problem. Fix: publish before
downloading artifacts so the checkout is clean; the current
`.github/workflows/release.yml` publishes to crates.io first, then downloads
the artifacts, combines checksums, and creates the GitHub release. Keep that
order (or download to `$RUNNER_TEMP` and keep the repo clean). Do not paper
over it with `--allow-dirty` if the artifacts could end up in the package.

Other pitfalls:

- Moving a tag after a release: avoid; cut a new patch. Moving an unreleased
  tag is acceptable if you delete/re-push to trigger a new run.
- Forgetting to commit a new file before tagging: the tag/CI build won't see
  it; check `git status` and the committed tree.
- Version bump in only one of `Cargo.toml`/`Cargo.lock`: `cargo publish
  --locked` fails.
- `workflow_dispatch` on a branch: the crates.io publish is tag-gated
  (`startsWith(github.ref, 'refs/tags/v')`), so it won't publish to crates.io;
  the GitHub release may still run. Use a `v*` tag for a normal release.
- A failed tag run doesn't change the tag. Fix the workflow/commit and re-run,
  or move an unreleased tag/re-cut.

## Current release workflow (reference)

`.github/workflows/release.yml`:

- build matrix: x86_64 Linux, aarch64 Linux, aarch64 macOS, x86_64 macOS;
- release job: checkout, toolchain, publish to crates.io (tag-gated) **before**
  downloading artifacts, then `download-artifact` into `dist`, combine
  `SHA256SUMS`, then `softprops/action-gh-release` with `dist/**/*`.

This order is deliberate: clean checkout for `cargo publish --locked`, then
assets for the GitHub release.

## Known issue

- [Tree toggle shrink leaves stale bottom lines](tui-tree-toggle-stale-lines.md) —
  reproduced in the default inline TUI with a tall tree graph; outlined for the
  next session, not fixed.

## References

- [devcontainer-limitations.md](devcontainer-limitations.md) — Docker details
  and limitations.
- `.devcontainer/Dockerfile`, `.devcontainer/devcontainer.json`.
- `.github/workflows/ci.yml`, `.github/workflows/release.yml`.
- `Cargo.toml`, `Cargo.lock`, git tags.
- Behavior/design docs: `docs/tui-normal-screen.md`,
  `docs/tui-summary-sharing.md`, `docs/02-task.md`.

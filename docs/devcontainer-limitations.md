# Running cmdag with Docker

The devcontainer is defined by `.devcontainer/devcontainer.json` and
`.devcontainer/Dockerfile` (`FROM rust:1-bookworm`, Rust 1.101.0 with rustfmt
and clippy, `WORKDIR /workspace`, image tag `cmdag-dev:latest`).

This environment has no `devcontainer` CLI and no VS Code server, so everything
is run with plain `docker` using that image.

For the end-to-end feature/release workflow (devcontainer, tests, commit,
version, tag, push, what CI does, and release pitfalls), see
[dev-workflow.md](dev-workflow.md). This file focuses on Docker-specific
limitations.

## Canonical commands

One-shot, no state:

```sh
docker run --rm -v "$PWD":/workspace -w /workspace cmdag-dev:latest \
  bash -lc 'cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test'
```

Recommended for repeated work: keep the build cache in a named volume instead of
the bind-mounted repo.

```sh
docker volume create cmdag-target   # once

docker run --rm \
  -v "$PWD":/workspace -w /workspace \
  -v cmdag-target:/tmp/target -e CARGO_TARGET_DIR=/tmp/target \
  cmdag-dev:latest \
  bash -lc 'cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test'
```

The first run compiles dependencies; later runs are incremental. Remove the
cache with `docker volume rm cmdag-target`.

Interactive use (manual TUI, shell) needs a TTY: add `-it`. Plain `docker run`
has no TTY.

After changing `.devcontainer/Dockerfile`, rebuild the image (build context is
the repo root, as the Dockerfile comment says):

```sh
docker build -f .devcontainer/Dockerfile -t cmdag-dev .
```

Verified baseline at `ecc721c` (current main): `cargo fmt --check`,
`cargo clippy --all-targets -- -D warnings`, and all 149 tests pass (60 unit,
21 cli, 25 exec, 22 tui_live, 21 validate) with the commands above.

## Limitations

1. **No devcontainer lifecycle.** There is no `devcontainer` CLI or VS Code
   server, so `postCreateCommand`, devcontainer `features`, port forwarding, and
   the `devcontainer.json` mounts do not apply. The image itself is the
   environment. In particular the `$HOME/.cargo/credentials.toml` read-only
   mount is absent; that is fine for public crates but would need to be passed
   explicitly (for example `-v "$HOME/.cargo/credentials.toml:/usr/local/cargo/credentials.toml:ro"`)
   if a private registry is added.

2. **Prebuilt image.** `docker run` does not rebuild and does not apply edits to
   the Dockerfile. Rebuild the image after changing it. The image's Rust 1.101.0
   satisfies `rust-toolchain.toml`; changing the pinned toolchain means rebuilding
   the image.

3. **Linux artifacts on a macOS host.** The container is linux/aarch64 while the
   host is Darwin/arm64, so builds produce Linux binaries that cannot run on the
   host. Never use the default `/workspace/target`: it is bind-mounted from the
   host, so it would write Linux ELF artifacts into the host target directory
   (the host `target/debug/cmdag` is already an aarch64 Linux ELF). Always set
   `CARGO_TARGET_DIR` outside the mount (`/tmp/target` plus the named volume
   above). A host `cargo build` would then see artifacts it cannot use.

4. **Runs as root.** The image has no `USER`, and `devcontainer.json` sets
   `remoteUser: root`. On macOS/Docker Desktop, files created in the bind mount
   still appear owned by the host user (verified: a root-created file showed as
   uid 501, gid 20). On a Linux host they would be root-owned; there, run with
   `--user "$(id -u):$(id -g)"` and give cargo a writable `CARGO_HOME`/target
   (the image's `/usr/local/cargo` is root-owned, so point `CARGO_HOME` at a
   writable volume or tmp directory).

5. **No TTY by default.** Headless runs work, and the TUI integration tests
   drive their own PTY through the `pty` crate, so they pass without a container
   TTY. Interactive TUI or shell work needs `-it`.

6. **`--rm` removes the container, not named volumes.** The target volume
   persists and can go stale after an image or toolchain change. Cargo normally
   rebuilds on a rustc change, but if behavior looks wrong, bump the volume name
   (for example `cmdag-target-2`) or remove it. Do not rely on a long-running
   container from an earlier session: it may be stale or have been replaced.
   `docker run --rm` per command is reproducible.

7. **Network for crates.** The image does not contain every crate in
   `Cargo.lock`; a fresh build downloads missing crates from crates.io (this
   happened with `thiserror`). The default bridge network provides access.
   `--offline` only works when the cache already has the crates.

8. **No devcontainer extras.** Port forwarding, attached container environment,
   and VS Code behaviors are not available. Irrelevant for build/test/lint, but
   do not expect the full devcontainer experience from `docker run`.

## Why not `/workspace/target`

The example in `.devcontainer/Dockerfile` builds with the default target
directory, which inside a devcontainer is fine but on macOS writes Linux
artifacts into the repository's `target/`. The commands above avoid that with
`CARGO_TARGET_DIR=/tmp/target` and a named volume, keeping the host tree clean
and the host `target/` untouched.
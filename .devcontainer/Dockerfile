# cmdev development container: Rust toolchain + build tools for the cmdag project.
#
# Build with:
#   docker build -f .devcontainer/Dockerfile -t cmdag-dev .
#
# Run everything (build/test/lint/smoke) inside it, e.g.:
#   docker run --rm -v "$PWD":/workspace -w /workspace cmdag-dev \
#     bash -lc 'cargo build && cargo test'

FROM rust:1-bookworm

RUN apt-get update \
    && apt-get install -y --no-install-recommends git ca-certificates \
    && rm -rf /var/lib/apt/lists/*

# Make the rustup toolchain available to login shells (which reset PATH).
RUN ln -sf /usr/local/cargo/bin/cargo /usr/local/bin/cargo \
    && ln -sf /usr/local/cargo/bin/rustc /usr/local/bin/rustc \
    && ln -sf /usr/local/cargo/bin/rustfmt /usr/local/bin/rustfmt \
    && ln -sf /usr/local/cargo/bin/clippy-driver /usr/local/bin/clippy-driver \
    && ln -sf /usr/local/cargo/bin/cargo-clippy /usr/local/bin/cargo-clippy

# Pin the project toolchain and install its fmt/clippy components; the base
# image's default toolchain is newer and lacks them.
RUN rustup toolchain install 1.101.0 \
    && rustup default 1.101.0 \
    && rustup component add rustfmt clippy

WORKDIR /workspace

CMD ["bash"]
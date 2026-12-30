#!/bin/bash
# Checks that Yonder compiles for Windows, in a throwaway container. It can't run it: that needs a real Windows.
# What is built stays in the Docker volume `yonder-windows`, for the next time.
set -euo pipefail
cd "$(dirname "$0")/.."
docker build -q -t yonder-check-windows - >/dev/null <<'IMAGE'
FROM rust:1.101-trixie
RUN apt-get update && apt-get install -y --no-install-recommends gcc-mingw-w64-x86-64 g++-mingw-w64-x86-64 cmake nasm \
    && rm -rf /var/lib/apt/lists/*
RUN rustup component add clippy && rustup target add x86_64-pc-windows-gnu
IMAGE
docker run --rm --init -v "$PWD:/src:ro" -v yonder-windows:/built -w /src -e CARGO_TARGET_DIR=/built/target \
    -e CARGO_HOME=/built/cargo yonder-check-windows \
    cargo clippy --workspace --lib --bins --locked --target x86_64-pc-windows-gnu -- -D warnings

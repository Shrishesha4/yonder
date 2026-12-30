#!/bin/bash
# Builds Yonder for Linux in a throwaway container, runs the tests there, and uses the real program on a screen that only
# exists in memory: presses keys, checks what happened to the files, and saves pictures to build/linux.
# The sources are mounted read-only. What is built stays in the Docker volume `yonder-linux`, for the next time.
set -euo pipefail
cd "$(dirname "$0")/.."
docker build -q -t yonder-test-linux - >/dev/null <<'IMAGE'
FROM rust:1.101-trixie
RUN apt-get update && apt-get install -y --no-install-recommends clang cmake libasound2-dev libfontconfig-dev \
    libwayland-dev libxkbcommon-x11-dev libx11-xcb-dev libxcb1-dev libssl-dev libzstd-dev \
    mesa-vulkan-drivers xvfb xauth openssh-client openssh-sftp-server sudo fonts-dejavu-core dbus && rm -rf /var/lib/apt/lists/*
RUN rustup component add clippy && useradd -m ada && echo 'ada ALL=(ALL) NOPASSWD: ALL' > /etc/sudoers.d/ada
RUN apt-get update && apt-get install -y --no-install-recommends xdotool imagemagick openbox dbus-x11
IMAGE
mkdir -p build/linux && rm -f build/linux/*.png
run() {
    docker run --rm --init -v "$PWD:/src:ro" -v yonder-linux:/built -v "$PWD/build/linux:/out" -w /src \
        -e CARGO_TARGET_DIR=/built/target -e CARGO_HOME=/built/cargo "$@"
}
run yonder-test-linux bash -euo pipefail -c '
    cargo clippy --workspace --all-targets --locked -- -D warnings
    cargo test --workspace --locked --lib --bins --no-run
    cargo build --locked -p yonder
    chown -R ada /built /out'
# Not as root, because root may read everything and some tests are about what may not be read.
# These two don't get in each other's way, so they run side by side.
run -u ada yonder-test-linux bash -euo pipefail -c '
    export HOME=/home/ada YONDER_HOME=$(mktemp -d)
    cargo test --workspace --locked --lib --bins' &
tests=$!
run -u ada yonder-test-linux bash packaging/use-linux.sh &
use=$!
failed=0
wait $tests || failed=1
wait $use || failed=1
exit $failed

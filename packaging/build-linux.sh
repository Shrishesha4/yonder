#!/bin/bash
# Builds the packages for Linux, for both kinds of processor, in a throwaway container. They end up in build/.
# It is an Ubuntu 22.04, because a program runs on systems that are as old as the one it was made on, or newer.
# The sources are mounted read-only. What is built stays in the Docker volume `yonder-packages`, for the next time.
set -euo pipefail
cd "$(dirname "$0")/.."
case "$(docker version -f '{{.Server.Arch}}')" in
    arm64) other=amd64 cross=x86-64-linux-gnu ours=http://ports.ubuntu.com/ubuntu-ports theirs=http://archive.ubuntu.com/ubuntu ;;
    amd64) other=arm64 cross=aarch64-linux-gnu ours=http://archive.ubuntu.com/ubuntu theirs=http://ports.ubuntu.com/ubuntu-ports ;;
    *) echo "Needs a computer with an ARM or x86 processor of 64 bits" >&2; exit 1 ;;
esac
docker build -q -t yonder-packages --build-arg OTHER=$other --build-arg CROSS=$cross --build-arg OURS=$ours \
    --build-arg THEIRS=$theirs - >/dev/null <<'IMAGE'
FROM rust:1.101-trixie AS rust
FROM ubuntu:22.04
ARG OTHER CROSS OURS THEIRS
ENV DEBIAN_FRONTEND=noninteractive RUSTUP_HOME=/usr/local/rustup PATH=/usr/local/cargo/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin
COPY --from=rust /usr/local/rustup /usr/local/rustup
COPY --from=rust /usr/local/cargo/bin /usr/local/cargo/bin
RUN us=$(dpkg --print-architecture) && dpkg --add-architecture $OTHER && for part in jammy jammy-updates jammy-security; do \
        echo "deb [arch=$us] $OURS $part main universe"; echo "deb [arch=$OTHER] $THEIRS $part main universe"; done > /etc/apt/sources.list \
 && libs="libfontconfig-dev libfreetype-dev libwayland-dev libxkbcommon-x11-dev libx11-xcb-dev libxcb1-dev" \
 && apt-get update && apt-get install -y --no-install-recommends ca-certificates build-essential clang cmake pkg-config python3 \
        dpkg-dev binutils xz-utils gcc-$CROSS g++-$CROSS $libs $(for l in $libs; do echo $l:$OTHER; done) \
 && rm -rf /var/lib/apt/lists/*
RUN rustup target add x86_64-unknown-linux-gnu aarch64-unknown-linux-gnu
IMAGE
mkdir -p build
# Leaves room for whatever else runs in Docker on this computer. Optimizing across the whole program at once (LTO=fat, as
# on a Mac) needs more memory than that.
docker run --rm --init --memory "${MEMORY:-3g}" -v "$PWD:/src:ro" -v "$PWD/build:/src/build" -v yonder-packages:/built -w /src \
    -e CARGO_TARGET_DIR=/built/target -e CARGO_HOME=/built/cargo -e PKG_CONFIG_ALLOW_CROSS=1 \
    -e CARGO_PROFILE_RELEASE_LTO="${LTO:-thin}" \
    -e CC_x86_64_unknown_linux_gnu=x86_64-linux-gnu-gcc -e CXX_x86_64_unknown_linux_gnu=x86_64-linux-gnu-g++ \
    -e CC_aarch64_unknown_linux_gnu=aarch64-linux-gnu-gcc -e CXX_aarch64_unknown_linux_gnu=aarch64-linux-gnu-g++ \
    -e CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER=x86_64-linux-gnu-gcc \
    -e CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER=aarch64-linux-gnu-gcc \
    yonder-packages bash -euo pipefail -c '
        for processor in ${1:-aarch64 x86_64}; do
            export PKG_CONFIG_LIBDIR=/usr/lib/$processor-linux-gnu/pkgconfig:/usr/share/pkgconfig
            packaging/build.sh $processor-unknown-linux-gnu
        done' bash "$@"

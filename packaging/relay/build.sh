#!/bin/bash
# Builds the relay server that comes with Yonder, for servers with either kind of processor, in a throwaway container.
# It is iroh-relay, unchanged. The packages take it from build/relay, so build this first. See docs/sharing.md.
set -euo pipefail
cd "$(dirname "$0")/../.."
# The same version as in Yonder itself, and exactly those bytes
read -r version sum < <(awk '$0 == "name = \"iroh-relay\"" { on = 1 } on && /^version/ { v = $3 } on && /^checksum/ { print v, $3; exit }' Cargo.lock | tr -d '"')
image=yonder-packages
docker image inspect $image >/dev/null 2>&1 || { echo "Run packaging/build-linux.sh once first. It makes the container for this." >&2; exit 1; }
mkdir -p build/relay
one() {
    local target=$1-unknown-linux-gnu tools=$2-linux-gnu
    docker run --rm --init --memory "${MEMORY:-3g}" -v "$PWD/packaging:/packaging:ro" -v "$PWD/build/relay:/out" \
        -v yonder-packages:/built -w /tmp -e CARGO_HOME=/built/cargo -e "CARGO_TARGET_DIR=/built/target-relay/$1" \
        -e CARGO_PROFILE_RELEASE_LTO=thin -e CARGO_PROFILE_RELEASE_STRIP=symbols -e CARGO_PROFILE_RELEASE_CODEGEN_UNITS=4 \
        -e "CC_${1}_unknown_linux_gnu=$tools-gcc" -e "CXX_${1}_unknown_linux_gnu=$tools-g++" \
        -e "CARGO_TARGET_$(tr a-z A-Z <<<"$1")_UNKNOWN_LINUX_GNU_LINKER=$tools-gcc" \
        -e "RUSTFLAGS=--remap-path-prefix=/built/cargo=/cargo --remap-path-prefix=/tmp=/relay" $image bash -euo pipefail -c '
            python3 -I -c "import sys, urllib.request; sys.stdout.buffer.write(urllib.request.urlopen(sys.argv[1]).read())" \
                "https://static.crates.io/crates/iroh-relay/iroh-relay-$1.crate" >relay.crate
            echo "$2  relay.crate" | sha256sum --check --quiet
            tar xzf relay.crate
            cd "iroh-relay-$1"
            cargo build --quiet --release --locked --features server --bin iroh-relay --target "$3"
            gzip -9 -n -c "$CARGO_TARGET_DIR/$3/release/iroh-relay" >"/out/iroh-relay-$4.gz"
            [ "$4" != x86_64 ] || python3 -I /packaging/notices.py "$3" "$PWD" iroh-relay --features server >/out/THIRD-PARTY.txt
        ' bash "$version" "$sum" "$target" "$1"
}
# One after the other: both at once would need all of the memory that Docker has.
one x86_64 x86_64
one aarch64 aarch64
echo "$version" >build/relay/VERSION
ls -l build/relay

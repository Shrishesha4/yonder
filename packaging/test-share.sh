#!/bin/bash
# Tests sharing between two computers that only exist in a container without any network: next to each other, behind
# two routers with a relay server between them, and behind routers that only let the relay through.
# What plays the internet there writes down everything that is sent to it, so this also proves that nobody is
# contacted who shouldn't be.
set -euo pipefail
cd "$(dirname "$0")/.."
relay=1.7.0
docker image inspect yonder-test-linux >/dev/null 2>&1 || { echo "Run mise run test-linux first" >&2; exit 1; }
docker build -q -t yonder-test-share - >/dev/null <<'IMAGE'
FROM debian:13-slim
RUN apt-get update && apt-get install -y --no-install-recommends iproute2 iptables tcpdump dnsmasq-base openssl \
    procps ca-certificates && rm -rf /var/lib/apt/lists/*
IMAGE
# The sources are only read. What is built stays in a volume for the next time.
docker run --rm --init -v "$PWD:/src:ro" -v yonder-linux:/built -w /src -e CARGO_TARGET_DIR=/built/target \
    -e CARGO_HOME=/built/cargo yonder-test-linux bash -euo pipefail -c "
    cargo build --release --locked -q -p yonder-share --example talk
    [ -x /built/relay-$relay/bin/iroh-relay ] ||
        cargo install -q --locked iroh-relay@$relay --features server --root /built/relay-$relay"
docker run --rm --init --network none --cap-add NET_ADMIN --cap-add SYS_ADMIN --security-opt apparmor=unconfined \
    -v "$PWD/packaging:/packaging:ro" -v yonder-linux:/built:ro \
    -e RELAY="/built/relay-$relay/bin/iroh-relay" -e TALK=/built/target/release/examples/talk \
    yonder-test-share bash /packaging/share-world.sh "$@"

#!/bin/bash
# Tests containers and S3 storage against throwaway ones that only this computer can reach.
# With `--window`, the walk through the window uses them instead.
# Uses its own names, its own made-up keys and its own home folder. Nobody's containers or storage are involved.
set -euo pipefail
cd "$(dirname "$0")/.."
room=$(cd "$(mktemp -d)" && pwd -P)
name="yonder-places-$$"
trap 'docker rm -f "$name-alpine" "$name-user" "$name-debian" "$name-none" "$name-s3" >/dev/null 2>&1; rm -rf "$room"' EXIT

docker run -d --init --name "$name-alpine" alpine:3 sleep 1d >/dev/null &
docker run -d --init --user 1000:1000 --name "$name-user" alpine:3 sleep 1d >/dev/null &
docker run -d --init --name "$name-debian" debian:13-slim sleep 1d >/dev/null &
# An image without a shell: this one holds nothing but one small program.
docker run -d --name "$name-none" registry.k8s.io/pause:3.10 >/dev/null &
key="yonder-test-key" secret="made-up-$(openssl rand -hex 12)"
docker run -d --name "$name-s3" -p 127.0.0.1::9000 -e RUSTFS_ACCESS_KEY="$key" -e RUSTFS_SECRET_KEY="$secret" \
    rustfs/rustfs:latest >/dev/null &
wait
port=$(docker port "$name-s3" 9000/tcp | head -1 | sed 's/.*://')
endpoint="http://127.0.0.1:$port"
for _ in $(seq 100); do
    curl -sf -o /dev/null -X PUT --aws-sigv4 aws:amz:us-east-1:s3 --user "$key:$secret" "$endpoint/lighthouse" && break
    sleep 0.2
done
mkdir -p "$room/home/.aws" "$room/tmp"
cat >"$room/home/.aws/credentials" <<KEYS
[default]
aws_access_key_id = $key
aws_secret_access_key = $secret
[wrong]
aws_access_key_id = $key
aws_secret_access_key = wrong
KEYS
export YONDER_TEST_ALPINE="$name-alpine" YONDER_TEST_DEBIAN="$name-debian" YONDER_TEST_SHELLLESS="$name-none"
export YONDER_TEST_S3="$endpoint" YONDER_TEST_USER="$name-user"
if [ "${1:-}" = --window ]; then
    YONDER_TEST_KEYS="$room/home/.aws/credentials" packaging/tour.sh "${2:-places}"
else
    YONDER_HOME="$room/home" TMPDIR="$room/tmp" cargo test -q -p yonder-core --test places "$@"
fi

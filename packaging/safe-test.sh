#!/bin/bash
# Runs the tests so that they can't write anywhere but a temporary folder.
# Yonder deletes files for a living, so a bug in it must not reach the ones of whoever is testing.
# Arguments go to `cargo test`, for example `-p yonder-core`. A name in ONLY picks single tests.
set -euo pipefail
cd "$(dirname "$0")/.."
if [ "$(uname)" != Darwin ]; then
    echo "Only macOS has this kind of sandbox. Run the tests in a container instead: packaging/test-linux.sh" >&2
    exit 1
fi
which=--workspace
case " $* " in *" -p "*) which= ;; esac
programs=$(cargo test $which --no-run --message-format=json "$@" |
    python3 -I -c 'import json, sys
for line in sys.stdin:
    m = json.loads(line)
    if m.get("executable") and m.get("profile", {}).get("test"): print(m["executable"])')
room=$(cd "$(mktemp -d)" && pwd -P)
trap 'rm -rf "$room"' EXIT
mkdir -p "$room/home" "$room/tmp"
export HOME="$room/home" YONDER_HOME="$room/home" TMPDIR="$room/tmp"
# Sockets go to a folder of ours in /tmp, because their paths have to be short.
rules="(version 1)(allow default)(deny file-write*)
(allow file-write* (subpath \"$room\") (subpath \"/private/tmp/yonder-$(id -u)\") (literal \"/dev/null\") (literal \"/dev/tty\"))"
failed=0
while read -r program; do
    # What they start mustn't read the rest of this list.
    (cd "$room" && sandbox-exec -p "$rules" "$program" ${ONLY:-} </dev/null) || failed=1
done <<<"$programs"
exit $failed

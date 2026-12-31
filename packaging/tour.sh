#!/bin/bash
# Walks through the real window off screen, checks what each key does, and saves pictures to build/tour.
# It uses made-up home folders, and can't write anywhere else. Names of groups (looking, views, viewing, editing,
# making, moving, working, settings, index, tools, large) run only those, and ONLY=name only the parts with that in their name.
set -euo pipefail
cd "$(dirname "$0")/.."
[ "$(uname)" = Darwin ] || { echo "Only on macOS, for now" >&2; exit 1; }
out="$PWD/build/tour"
mkdir -p "$out"
rm -f "$out"/failed-*.png
cargo build -p yonder --features tour --target-dir target/tour
room=$(cd "$(mktemp -d)" && pwd -P)
# The path to the made-up home folder can be seen in the pictures for the documentation.
if [ "${1:-}" = pictures ]; then rm -rf "$room"; room=/private/tmp/people; mkdir "$room"; fi
trap 'rm -rf "$room"' EXIT
# macOS keeps compiled shaders in its own cache folder.
caches=$(cd "$(getconf DARWIN_USER_CACHE_DIR)" && pwd -P)
rules="(version 1)(allow default)(deny file-write*)
(allow file-write* (subpath \"$room\") (subpath \"$out\") (subpath \"$caches/yonder\") (subpath \"/private/tmp/yonder-$(id -u)\") (literal \"/dev/null\") (literal \"/dev/tty\"))"

# The containers on this computer are nobody's business here, except the throwaway ones that a test started.
[ -n "${YONDER_TEST_ALPINE:-}" ] || export DOCKER_HOST="unix://$room/no-docker"

walk() {
    local home="$room/$1/home"
    [ "$1" != pictures ] || home="$room/ada"
    mkdir -p "$home" "$room/$1/tmp"
    HOME="$home" YONDER_HOME="$home" TMPDIR="$room/$1/tmp" YONDER_TOUR="$out" GROUP="$1" ONLY="${ONLY:-}" \
        sandbox-exec -p "$rules" "$PWD/target/tour/debug/yonder" >"$room/$1.txt" 2>&1
}
failed=0
jobs=()
if [ $# -gt 0 ]; then
    for group; do walk "$group" || failed=1; done
    cat "$room"/*.txt
    exit $failed
fi
for group in looking views viewing editing making sharing moving working settings index tools; do
    walk "$group" & jobs+=($!)
done
for job in "${jobs[@]}"; do wait "$job" || failed=1; done
# This one measures time, so it runs by itself.
walk large || failed=1
cat "$room"/*.txt
exit $failed

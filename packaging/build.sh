#!/bin/bash
# Builds the release package in build/, and installs nothing. Without an argument for this computer, or else for the
# target that is named. packaging/build-linux.sh uses it for both kinds of Linux.
set -euo pipefail
cd "$(dirname "$0")/.."
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
target=${1:-$(rustc -vV | sed -n 's/^host: //p')}
case "$target" in
    *-apple-darwin) name="yonder-$version-macos-${target%%-*}" ;;
    *-linux-*) name="yonder-$version-linux-${target%%-*}" ;;
    *) echo "This script packs for macOS and Linux. On Windows, cargo build --release -p yonder makes yonder.exe." >&2; exit 1 ;;
esac
name=${name/aarch64/arm64}
out="build/$name"

# Same result on every computer: no names of folders of the person who built it.
[ -f build/relay/VERSION ] || { echo "Build the relay server first: mise run package-relay" >&2; exit 1; }
[ "$(cat build/relay/VERSION)" = "$(sed -n '/^name = "iroh-relay"$/{n;s/^version = "\(.*\)"/\1/p;}' Cargo.lock)" ] \
    || { echo "build/relay holds another version than Yonder uses: mise run package-relay" >&2; exit 1; }
export RUSTFLAGS="--remap-path-prefix=${CARGO_HOME:-$HOME/.cargo}=/cargo --remap-path-prefix=$HOME=/home --remap-path-prefix=$PWD=/yonder"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$PWD/target}/package"
export MACOSX_DEPLOYMENT_TARGET=13.0
cargo build --release --locked -p yonder --target "$target"
program="$CARGO_TARGET_DIR/$target/release/yonder"

# The relay server that a person can put on a server of theirs, for both kinds of processor
relay() { mkdir -p "$1"; install -m 644 build/relay/{iroh-relay-aarch64.gz,iroh-relay-x86_64.gz,THIRD-PARTY.txt,VERSION} "$1/"; }

rm -rf "$out" "$out.zip" "$out.tar.gz" && mkdir -p "$out"
cp LICENSE "$out/"
python3 -I packaging/notices.py "$target" >"$out/THIRD-PARTY.txt"

if [ "$(uname)" = Darwin ]; then
    app="$out/Yonder.app"
    mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
    cp "$program" "$app/Contents/MacOS/yonder"
    cp assets/Yonder.icns "$app/Contents/Resources/"
    relay "$app/Contents/Resources/relay"
    sed "s/VERSION/${version%%-*}/; s/FULL/$version/" packaging/Info.plist >"$app/Contents/Info.plist"
    plutil -lint -s "$app/Contents/Info.plist"
    codesign --force --sign "${SIGN_AS:--}" --identifier fyi.shesha.yonder "$app" 2>/dev/null
    codesign --verify --deep --strict "$app"
    program="$app/Contents/MacOS/yonder"
else
    install -Dm755 "$program" "$out/bin/yonder"
    install -Dm644 packaging/yonder.desktop "$out/share/applications/yonder.desktop"
    install -Dm644 assets/icon.svg "$out/share/icons/hicolor/scalable/apps/yonder.svg"
    install -Dm644 assets/icon.png "$out/share/icons/hicolor/512x512/apps/yonder.png"
    relay "$out/share/yonder/relay"
fi
# /root, as in a container, names nobody, and is part of other addresses.
if [ "$HOME" != /root ] && strings -a "$program" | grep -F "$HOME/" >/dev/null; then
    echo "The program still names your home folder." >&2; exit 1
fi
if [ "$(uname)" = Darwin ]; then
    package="$out.zip"
    ditto -c -k --norsrc --keepParent "$out" "$package"
else
    package="$out.tar.gz"
    tar -C build --owner=0 --group=0 -czf "$package" "$name"
    packaging/deb.sh "$out" "$target" "$version"
fi
echo "packed $package ($(du -h "$package" | cut -f1 | tr -d ' '))"

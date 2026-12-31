#!/bin/bash
# Installs the Linux packages from build/ on clean systems, as a person would, and starts Yonder there.
# On this computer's own kind of processor it also uses the window. Arguments: only these systems.
set -euo pipefail
cd "$(dirname "$0")/.."
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
own=$(docker version -f '{{.Server.Arch}}')
failed=0
for system in ${*:-ubuntu:22.04 debian:12 debian:13}; do
    for arch in arm64 amd64; do
        deb="yonder-$version-linux-$arch.deb"
        [ -f "build/$deb" ] || { echo "NOT SO  build/$deb is missing"; failed=1; continue; }
        echo "$system, $arch"
        docker run --rm --init --platform "linux/$arch" -v "$PWD/build:/packages:ro" -v "$PWD/packaging:/packaging:ro" \
            -e DEBIAN_FRONTEND=noninteractive -e DEB="$deb" -e VERSION="$version" -e USE="$([ $arch = "$own" ] && echo 1)" \
            "$system" bash -euo pipefail -c '
            apt-get update -qq
            apt-get install -y -qq --no-install-recommends "/packages/$DEB" >/tmp/apt.txt 2>&1 || { cat /tmp/apt.txt; exit 1; }
            [ "$(yonder --version)" = "yonder $VERSION" ] && echo "ok      installed, and it is $VERSION"
            test -f /usr/share/applications/yonder.desktop -a -f /usr/share/icons/hicolor/scalable/apps/yonder.svg
            # The relay for servers is there and is a program for them. On this kind of processor it also runs.
            for processor in aarch64 x86_64; do
                gzip -dc /usr/share/yonder/relay/iroh-relay-$processor.gz >/tmp/relay-$processor
                [ "$(head -c 4 /tmp/relay-$processor | tail -c 3)" = ELF ] || { echo "NOT SO  relay for $processor"; exit 1; }
            done
            chmod 755 /tmp/relay-*
            [ "$(/tmp/relay-$(uname -m) --version)" = "iroh-relay $(cat /usr/share/yonder/relay/VERSION)" ] \
                && echo "ok      the relay server is there, and it runs"
            missing=$(ldd /usr/bin/yonder | grep "not found" || true)
            [ -z "$missing" ] || { echo "NOT SO  $missing"; exit 1; }
            if [ -n "$USE" ]; then
                # The software driver of Debian 12 leaves the window black. The one from its backports draws.
                if grep -q bookworm /etc/os-release; then
                    echo "deb http://deb.debian.org/debian bookworm-backports main" >/etc/apt/sources.list.d/backports.list
                    apt-get update -qq
                    apt-get install -y -qq -t bookworm-backports --no-install-recommends mesa-vulkan-drivers >/dev/null 2>&1
                fi
                apt-get install -y -qq --no-install-recommends mesa-vulkan-drivers xvfb xauth openssh-sftp-server sudo \
                    fonts-dejavu-core dbus-x11 xdotool imagemagick openbox >/tmp/apt.txt 2>&1 || { cat /tmp/apt.txt; exit 1; }
                useradd -m ada && echo "ada ALL=(ALL) NOPASSWD: ALL" >/etc/sudoers.d/ada && mkdir /out && chown ada /out
                su ada -s /bin/bash -c "PROGRAM=/usr/bin/yonder bash /packaging/use-linux.sh"
            fi
            apt-get remove -y -qq yonder >/dev/null 2>&1 && ! command -v yonder >/dev/null && echo "ok      removed again"' || failed=1
    done
done
exit $failed

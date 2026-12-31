#!/bin/bash
# Makes a .deb of what packaging/build.sh has put together. Needs dpkg-dev.
# Arguments: that folder, the target it was built for, and the version.
set -euo pipefail
cd "$(dirname "$0")/.."
from=$1 target=$2 version=$3
case "$target" in
    x86_64-*) arch=amd64 ;;
    aarch64-*) arch=arm64 ;;
    *) echo "No .deb for $target" >&2; exit 1 ;;
esac
package="build/yonder-$version-linux-$arch.deb"
room=$(mktemp -d)
trap 'rm -rf "$room"' EXIT
root="$room/root"
mkdir -p "$root/usr" "$root/DEBIAN" "$root/usr/share/doc/yonder" "$room/debian"
cp -r "$from/bin" "$from/share" "$root/usr/"
{ cat "$from/LICENSE"; echo; cat "$from/THIRD-PARTY.txt"; } >"$root/usr/share/doc/yonder/copyright"

# The libraries it is linked with. Those it looks for while it runs come after them.
printf 'Source: yonder\n\nPackage: yonder\nArchitecture: %s\n' "$arch" >"$room/debian/control"
needs=$(cd "$room" && DEB_HOST_ARCH=$arch dpkg-shlibdeps -O -e root/usr/bin/yonder 2>/dev/null | sed -n 's/^shlibs:Depends=//p')
[ -n "$needs" ] || { echo "Nothing found that it depends on, which can't be right." >&2; exit 1; }
# With a tilde, an alpha counts as older than the version it leads to.
cat >"$root/DEBIAN/control" <<CONTROL
Package: yonder
Version: ${version/-/\~}
Architecture: $arch
Maintainer: Shrishesha4 <Shrishesha4@users.noreply.github.com>
Installed-Size: $(du -sk "$root/usr" | cut -f1)
Depends: $needs, libvulkan1, libwayland-client0
Recommends: mesa-vulkan-drivers | vulkan-icd, openssh-client, git, sudo, xdg-utils
Suggests: ffmpeg
Section: utils
Priority: optional
Homepage: https://github.com/Shrishesha4/yonder
Description: fast file explorer for this computer and your servers
 Yonder shows the files on this computer, on servers over SSH, in containers
 and in S3 storage in the same way. It copies between them, searches inside
 files, compares folders and follows logs, all from the keyboard. It shows,
 edits and converts pictures, films and documents, and sends files straight
 to friends.
CONTROL
find "$root" -type d -exec chmod 755 {} +
dpkg-deb --root-owner-group -Zxz --build "$root" "$package" >/dev/null
echo "packed $package ($(du -h "$package" | cut -f1 | tr -d ' '))"

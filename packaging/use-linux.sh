#!/bin/bash
# Uses Yonder on Linux like a person would. packaging/test-linux.sh and test-packages.sh run this in a container.
set -euo pipefail
[ -f /.dockerenv ] || { echo "Only in the container of packaging/test-linux.sh" >&2; exit 1; }
export HOME=/home/ada YONDER_HOME=/home/ada DISPLAY=:7
mkdir -p ~/Documents/letters ~/Pictures ~/Projects/lighthouse/src
echo "Dear Sam" >~/Documents/letters/one.txt
printf '# Lighthouse\n\nTurns a lamp, slowly.\n' >~/Projects/lighthouse/README.md
printf 'fn main() {\n    println!("on");\n}\n' >~/Projects/lighthouse/src/main.rs
Xvfb :7 -screen 0 1240x800x24 >/dev/null 2>&1 &
for _ in $(seq 50); do xdotool getdisplaygeometry >/dev/null 2>&1 && break; sleep 0.1; done
eval "$(dbus-launch --sh-syntax)"
openbox >/dev/null 2>&1 &
start=$(date +%s%N)
"${PROGRAM:-/built/target/debug/yonder}" ~/Projects/lighthouse >/out/yonder.log 2>&1 &
program=$!
window=$(timeout 30 xdotool search --sync --onlyvisible --class yonder | head -1) || { cat /out/yonder.log; exit 1; }
echo "the window opened after $((($(date +%s%N) - start) / 1000000)) ms"
xdotool windowsize --sync "$window" 1240 800 windowmove "$window" 0 0 windowfocus --sync "$window"

failed=0
press() { for key; do xdotool key --clearmodifiers "$key"; sleep 0.25; done; }
picture() { sleep 0.8; import -window root "/out/$1.png"; }
check() {
    local what=$1; shift
    for _ in $(seq 30); do if "$@"; then echo "ok      $what"; return; fi; sleep 0.1; done
    echo "NOT SO  $what"; failed=1; picture "failed-${what// /-}"
}
sleep 1
picture list
press ctrl+shift+n; xdotool type "new things"; press Return
check "a folder was made" test -d ~/Projects/lighthouse/"new things"
press Escape; xdotool type "rea"; press space; picture quick-look; press space
press ctrl+c ctrl+l; xdotool type "~/Documents"; press Return; sleep 0.5; press ctrl+v
check "a file was copied" cmp -s ~/Projects/lighthouse/README.md ~/Documents/README.md
press Delete
check "it went to the trash" test ! -e ~/Documents/README.md
press ctrl+l; xdotool type "/root"; press Return; picture denied
press ctrl+shift+a; sleep 1.5
press ctrl+shift+n; xdotool type "made by yonder"; press Return
check "the administrator can write where others can't" sudo test -d "/root/made by yonder"
check "and it belongs to root" test "$(sudo stat -c %U '/root/made by yonder' 2>/dev/null)" = root
picture administrator
press ctrl+shift+a ctrl+comma; picture settings
check "still running" kill -0 $program
press Escape ctrl+q
check "quits" bash -c "! kill -0 $program 2>/dev/null"
exit $failed

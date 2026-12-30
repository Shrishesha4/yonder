#!/bin/bash
# Tests the server side against a real OpenSSH server in a throwaway container that only this computer can reach.
# With `--window`, the walk through the window uses that server instead, and `--window pictures` makes the pictures for
# the documentation.
# Uses its own key, its own SSH configuration and its own home folder. Nobody's servers are involved.
set -euo pipefail
cd "$(dirname "$0")/.."
room=$(cd "$(mktemp -d)" && pwd -P)
name="yonder-test-$$"
trap 'docker rm -f "$name" >/dev/null 2>&1; rm -rf "$room"' EXIT

ssh-keygen -q -t ed25519 -N '' -f "$room/key"
docker build -q -t yonder-test-ssh - >/dev/null <<'IMAGE'
FROM debian:13-slim
RUN apt-get update && apt-get install -y --no-install-recommends openssh-server sudo iproute2 git && rm -rf /var/lib/apt/lists/*
RUN mkdir -p /run/sshd && useradd -m -s /bin/bash ada && useradd -m -s /bin/bash bob && useradd -m -s /bin/bash eve \
 && echo 'ada:right password' | chpasswd && echo 'bob:x' | chpasswd && echo 'eve:x' | chpasswd \
 && echo 'ada ALL=(ALL) ALL' > /etc/sudoers.d/ada && echo 'bob ALL=(ALL) NOPASSWD: ALL' > /etc/sudoers.d/bob \
 && mkdir -p /srv/lighthouse/releases /srv/lighthouse/logs && cd /srv/lighthouse && echo 0.3.0 > VERSION \
 && printf '# Lighthouse\n\nWhat runs here.\n' > README.md && printf 'lamp = 12.0\nport = 8080\n' > settings.toml \
 && head -c 61000 /dev/urandom > lighthouse && head -c 2400 /dev/urandom > backup.tar.gz && chown -R bob: /srv/lighthouse \
 && mkdir /home/ada/.ssh /home/bob/.ssh /home/eve/.ssh
CMD ["/bin/sh", "-c", "for u in ada bob eve; do cp /key.pub /home/$u/.ssh/authorized_keys; chown -R $u: /home/$u/.ssh; done; exec /usr/sbin/sshd -D -e -o MaxStartups=100 -o MaxSessions=100"]
IMAGE
docker run -d --name "$name" --cap-add NET_ADMIN -p 127.0.0.1::22 -v "$room/key.pub:/key.pub:ro" yonder-test-ssh >/dev/null
port=$(docker port "$name" 22/tcp | head -1 | sed 's/.*://')
for _ in $(seq 50); do ssh-keyscan -p "$port" 127.0.0.1 2>/dev/null | grep -q ssh && break; sleep 0.1; done

mkdir -p "$room/home/.ssh"
ssh-keyscan -p "$port" 127.0.0.1 2>/dev/null >"$room/known"
cat >"$room/config" <<CONFIG
Host by-password
    PreferredAuthentications password
    PubkeyAuthentication no
Host stranger
    UserKnownHostsFile $room/strangers
Host bob harbor
    User bob
Host garden
    User bob
Host eve
    User eve
Host nowhere
    Port 1
Host *
    HostName 127.0.0.1
    Port $port
    User ada
    IdentityFile $room/key
    IdentitiesOnly yes
    IdentityAgent none
    UserKnownHostsFile $room/known
CONFIG
export YONDER_TEST_SSH="$room/config" YONDER_TEST_CONTAINER="$name"
if [ "${1:-}" = --window ]; then
    packaging/tour.sh "${2:-servers}"
else
    YONDER_HOME="$room/home" TMPDIR="$room" cargo test -q -p yonder-core --test server "$@"
fi

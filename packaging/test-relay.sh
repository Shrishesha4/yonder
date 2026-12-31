#!/bin/bash
# Sets up a relay server the way Yonder does for people: over SSH, on a throwaway server with systemd and a firewall in
# a container that only this computer can reach. Needs build/relay, see packaging/relay/build.sh.
set -euo pipefail
cd "$(dirname "$0")/.."
ls build/relay/iroh-relay-*.gz >/dev/null 2>&1 || { echo "Run packaging/relay/build.sh first" >&2; exit 1; }
room=$(cd "$(mktemp -d)" && pwd -P)
name="yonder-relay-test-$$"
trap 'docker rm -f "$name" >/dev/null 2>&1; rm -rf "$room"' EXIT
ssh-keygen -q -t ed25519 -N '' -f "$room/key"
docker build -q -t yonder-test-relay - >/dev/null <<'IMAGE'
FROM debian:13-slim
RUN apt-get update && apt-get install -y --no-install-recommends systemd systemd-sysv dbus openssh-server sudo iproute2 \
    iptables openssl curl ca-certificates && rm -rf /var/lib/apt/lists/*
RUN useradd -m -s /bin/bash ada && useradd -m -s /bin/bash bob \
 && echo 'ada:right password' | chpasswd && echo 'bob:x' | chpasswd \
 && echo 'ada ALL=(ALL) ALL' > /etc/sudoers.d/ada && echo 'bob ALL=(ALL) NOPASSWD: ALL' > /etc/sudoers.d/bob \
 && mkdir -p /home/ada/.ssh /home/bob/.ssh /etc/iptables && systemctl enable ssh
# Like the images of some companies: everything but SSH is turned away, and that comes back after a restart.
RUN printf '*filter\n:INPUT ACCEPT [0:0]\n:FORWARD ACCEPT [0:0]\n:OUTPUT ACCEPT [0:0]\n-A INPUT -m state --state RELATED,ESTABLISHED -j ACCEPT\n-A INPUT -i lo -j ACCEPT\n-A INPUT -p tcp -m state --state NEW -m tcp --dport 22 -j ACCEPT\n-A INPUT -j REJECT --reject-with icmp-host-prohibited\nCOMMIT\n' > /etc/iptables/rules.v4
# A certificate of its own
RUN mkdir -p /root/ca && cd /root/ca \
 && openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -days 3650 -keyout root.key -out root.pem -subj "/CN=Test" \
 && openssl req -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -keyout default.key -out relay.csr -subj "/CN=relay.example" \
 && printf 'subjectAltName=DNS:relay.example\nbasicConstraints=CA:FALSE\nextendedKeyUsage=serverAuth\n' > relay.ext \
 && openssl x509 -req -in relay.csr -CA root.pem -CAkey root.key -CAcreateserial -days 3650 -extfile relay.ext -out default.crt
CMD ["/sbin/init"]
IMAGE
docker run -d --name "$name" --privileged --cgroupns private --tmpfs /run --tmpfs /run/lock -p 127.0.0.1::22 yonder-test-relay >/dev/null
for user in ada bob; do
    docker cp -q "$room/key.pub" "$name:/home/$user/.ssh/authorized_keys"
    docker exec "$name" chown -R "$user:" "/home/$user/.ssh"
done
docker exec "$name" iptables-restore /etc/iptables/rules.v4
# Where Yonder asks people to put it. Not in the image, because systemd couldn't move the folder out of there.
docker exec "$name" sh -c 'mkdir /var/lib/yonder-relay && cp /root/ca/default.* /var/lib/yonder-relay/'
port=$(docker port "$name" 22/tcp | head -1 | sed 's/.*://')
for _ in $(seq 100); do ssh-keyscan -p "$port" 127.0.0.1 2>/dev/null | grep -q ssh && break; sleep 0.1; done
ssh-keyscan -p "$port" 127.0.0.1 2>/dev/null >"$room/known"
cat >"$room/config" <<CONFIG
Host bob
    User bob
Host *
    HostName 127.0.0.1
    Port $port
    User ada
    IdentityFile $room/key
    IdentitiesOnly yes
    IdentityAgent none
    UserKnownHostsFile $room/known
CONFIG
mkdir -p "$room/home"
export YONDER_TEST_RELAY="$room/config" YONDER_TEST_CONTAINER="$name" YONDER_RELAY="$PWD/build/relay"
YONDER_HOME="$room/home" TMPDIR="$room" cargo test -q -p yonder-core --test relay -- --nocapture "$@"

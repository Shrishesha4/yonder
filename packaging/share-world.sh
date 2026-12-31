#!/bin/bash
# The other half of test-share.sh, inside of the container: a small world with two homes, their routers, and an
# internet that consists of a relay server, a name server and someone who writes down everything.
set -euo pipefail
# Only this container's own world is changed with it.
mount -o remount,rw /proc/sys
room=$(mktemp -d)
cd "$room"
failed=0
say() { printf '%s\n' "$*"; }
check() { # what, then a command
    local what=$1
    shift
    if "$@"; then say "  ok      $what"; else say "  FAILED  $what"; failed=1; fi
}
wait_for() { # file, text, seconds
    for _ in $(seq $(($3 * 10))); do grep -q "$2" "$1" 2>/dev/null && return 0; sleep 0.1; done
    say "  FAILED  nothing about “$2” in $1:"
    tail -5 "$1" | cut -c1-200
    failed=1
}
home() { # name, address, bridge
    ip netns add "$1"
    ip link add "$1-out" type veth peer name eth0 netns "$1"
    ip link set "$1-out" master "$3" up
    ip -n "$1" link set lo up
    ip -n "$1" addr add "$2/24" dev eth0
    ip -n "$1" link set eth0 up
    ip -n "$1" route add default via "${2%.*}.1"
    ip -n "$1" route add 224.0.0.0/4 dev eth0
    mkdir -p "/etc/netns/$1" "$room/$1"
    echo "nameserver 203.0.113.254" >"/etc/netns/$1/resolv.conf"
}
router() { # name, address outside, address inside, bridge inside, more words for its rule
    ip netns add "$1"
    ip link add "$1-wan" type veth peer name wan netns "$1"
    ip link add "$1-lan" type veth peer name lan netns "$1"
    ip link set "$1-wan" master world up
    ip link set "$1-lan" master "$4" up
    ip -n "$1" addr add "$2/24" dev wan
    ip -n "$1" addr add "$3/24" dev lan
    ip -n "$1" link set wan up
    ip -n "$1" link set lan up
    ip -n "$1" route add default via 203.0.113.254
    ip netns exec "$1" sysctl -qw net.ipv4.ip_forward=1
    # Like the one at home: what wasn't asked for doesn't get in.
    ip netns exec "$1" iptables -t nat -A POSTROUTING -o wan -j MASQUERADE ${5:-}
    ip netns exec "$1" iptables -A INPUT -i wan -m conntrack ! --ctstate ESTABLISHED,RELATED -j DROP
    ip netns exec "$1" iptables -A FORWARD -i wan -m conntrack ! --ctstate ESTABLISHED,RELATED -j DROP
}
in_home() { local who=$1; shift; ip netns exec "$who" env HOME="$room/$who" "$@"; }

ip link set lo up
for bridge in world street-a street-b; do ip link add "$bridge" type bridge && ip link set "$bridge" up; done
ip addr add 203.0.113.254/24 dev world
ip addr add 192.168.7.1/24 dev street-a

# The internet: knows one name, answers nothing else, and writes down who wants what.
dnsmasq --no-daemon --no-resolv --no-hosts --log-queries --bind-interfaces --listen-address=203.0.113.254 \
    --address=/relay.example/203.0.113.10 --user=root >names.log 2>&1 &
tcpdump -i any -nn -l -w - 'not port 53' 2>/dev/null >seen.pcap &
sleep 0.5

head -c 200000000 /dev/urandom >big.bin
mkdir -p many && for i in $(seq 2000); do echo "file $i" >"many/$i.txt"; done
same() { cmp -s big.bin "$1/in/big.bin" && diff -r many "$1/in/many" >/dev/null; }

say "On the same network"
home near-a 192.168.7.2 street-a
home near-b 192.168.7.3 street-a
in_home near-a env TALK_NEAR=1 "$TALK" "$room/near-a" wait >near-a.log 2>&1 &
wait_for near-a.log ^invite 10
in_home near-b env TALK_NEAR=1 timeout 60 "$TALK" "$room/near-b" near big.bin many >near-b.log 2>&1 || cat near-b.log
check "they find each other and become friends" grep -q "^met .* true" near-b.log
stars() { sed -n 's/^question.*\(Some.*\)/\1/p' "$1"; }
check "both see the same stars: $(stars near-a.log)" [ "$(stars near-a.log)" = "$(stars near-b.log)" ]
wait_for near-a.log ^got 10
check "everything arrives as it was" same near-a
say "          $(tail -1 near-b.log | sed 's/.*: //')"
kill %3
sleep 0.5
: >names.before && cp names.log names.before
strangers=$(tcpdump -nn -r seen.pcap 'ip and not (dst net 192.168.7.2/31 or dst net 224.0.0.0/4 or src host 203.0.113.254)' 2>/dev/null | head -5 || true)
check "nobody else is contacted" [ -z "$strangers" ]
[ -z "$strangers" ] || say "$strangers"
check "no name is asked for" [ -z "$(grep 'query\[' names.log || true)" ]

# From here on there is a relay server.
ip netns add relay
ip link add relay-out type veth peer name eth0 netns relay
ip link set relay-out master world up
ip -n relay link set lo up
ip -n relay addr add 203.0.113.10/24 dev eth0
ip -n relay link set eth0 up
openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -days 30 -keyout root.key -out root.pem \
    -subj "/CN=A made-up root" -addext basicConstraints=critical,CA:TRUE 2>/dev/null
openssl req -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -keyout default.key -out relay.csr \
    -subj "/CN=relay.example" 2>/dev/null
printf 'subjectAltName=DNS:relay.example\nbasicConstraints=CA:FALSE\nextendedKeyUsage=serverAuth\n' >relay.ext
openssl x509 -req -in relay.csr -CA root.pem -CAkey root.key -CAcreateserial -days 30 -extfile relay.ext \
    -out default.crt 2>/dev/null
cat >relay.toml <<CONFIG
enable_quic_addr_discovery = true
enable_metrics = false
access.shared_token = ["made-up-word"]
[tls]
cert_mode = "Manual"
cert_dir = "$room"
CONFIG
# A cheap server: 200 Mbit/s. Between the homes it is faster.
tc qdisc add dev relay-out root tbf rate 200mbit burst 1mb latency 50ms
ip netns exec relay tc qdisc add dev eth0 root tbf rate 200mbit burst 1mb latency 50ms
ip netns exec relay "$RELAY" --config-path relay.toml >relay.log 2>&1 &
sleep 1

far() { # number, words for the routers, title, what else is wrong with the line, seconds without it
    say "$3"
    home "far-a$1" "10.$1.1.2" street-a
    home "far-b$1" "10.$1.2.2" street-b
    router "way-a$1" "203.0.113.$1" "10.$1.1.1" street-a "$2"
    router "way-b$1" "203.0.113.$(($1 + 1))" "10.$1.2.1" street-b "$2"
    local a="far-a$1" b="far-b$1" way
    for way in a b; do [ -z "${4:-}" ] || ip netns exec "way-$way$1" tc qdisc add dev wan root netem $4; done
    # Real packets, and no bundles of them, so that one that is lost is only one.
    for way in "$a eth0" "$b eth0" "way-a$1 wan" "way-a$1 lan" "way-b$1 wan" "way-b$1 lan"; do
        ip -n ${way% *} link set ${way#* } gso_max_segs 1
    done
    in_home "$a" env TALK_ROOT="$room/root.pem" TALK_PASS=made-up-word "$TALK" "$room/$a" wait relay.example \
        >"$a.log" 2>&1 &
    wait_for "$a.log" "server Reached" 15
    [ -z "${5:-}" ] || (
        while ! awk '$3 > 60000000 {found = 1} END {exit !found}' "$b.log" 2>/dev/null; do sleep 0.1; done
        ip -n "way-b$1" link set wan down
        sleep "$5"
        ip -n "way-b$1" link set wan up
        ip -n "way-b$1" route add default via 203.0.113.254
    ) &
    in_home "$b" env TALK_ROOT="$room/root.pem" TALK_PASS=made-up-word TALK_LOUD=1 timeout 100 "$TALK" "$room/$b" \
        send "$(grep -m1 ^invite "$a.log" | cut -d' ' -f2)" big.bin many >"$b.log" 2>&1 || tail -5 "$b.log"
    wait_for "$a.log" ^got 10
    check "everything arrives as it was" same "$a"
    say "          $(tail -1 "$b.log" | sed 's/.*: //')"
    return $failed
}
share_of() { # how much went over the relay, in percent
    local all relayed
    all=$(tcpdump -nn -r seen.pcap "udp and host 203.0.113.$1 and host 203.0.113.$(($1 + 1))" 2>/dev/null | awk '{s+=$NF} END {print s+0}')
    relayed=$(tcpdump -nn -r seen.pcap "tcp and host 203.0.113.$1 and host 203.0.113.10" 2>/dev/null | awk '{s+=$NF} END {print s+0}')
    echo $((relayed * 100 / (all + relayed + 1)))
}
far 20 "" "Behind two routers" || true
sleep 0.5
check "the way is direct, the relay only helps to find it ($(share_of 20) % went over it)" [ "$(share_of 20)" -lt 50 ]
far 30 "--random-fully" "Behind two routers that change everything" || true
sleep 0.5
check "it goes over the relay then ($(share_of 30) %)" [ "$(share_of 30)" -gt 50 ]

# These wait more than they work, so they can at the same time.
far 40 "" "On the other side of the world, 200 ms there and back" "delay 100ms rate 1gbit limit 100000" >40.txt &
lines=$!
far 50 "" "The same, and one packet in a thousand gets lost" "delay 100ms loss 0.05% rate 300mbit limit 100000" >50.txt &
lines="$lines $!"
far 60 "" "The line is gone for 40 seconds in the middle of it" "rate 400mbit" 40 >60.txt &
lines="$lines $!"
for line in $lines; do wait "$line" || failed=1; done
cat 40.txt 50.txt 60.txt
seconds() { sed -n 's/^sent.* bytes in \([0-9]*\).*/\1/p' "far-b$1.log"; }
check "far away, it isn't slow ($(seconds 40) s)" [ "$(seconds 40)" -lt 25 ]
check "a few lost packets don't slow it down ($(seconds 50) s)" [ "$(seconds 50)" -lt 40 ]

own='host 203.0.113.10 or net 203.0.113.20/31 or net 203.0.113.30/31 or net 203.0.113.40/31 or net 203.0.113.50/31 or net 203.0.113.60/31'
strangers=$(tcpdump -nn -r seen.pcap "ip and dst net 0.0.0.0/0 and not (net 10.0.0.0/8 or net 192.168.7.0/24 or dst net 224.0.0.0/4 or $own)" 2>/dev/null | head -5 || true)
check "nobody but the relay is contacted" [ -z "$strangers" ]
[ -z "$strangers" ] || say "$strangers"
names=$(grep -o 'query\[[A-Z]*\] [^ ]*' names.log | sed 's/.*\] //' | sort -u | tr '\n' ' ')
check "the only name anyone asks for is the relay's: $names" [ "$names" = "relay.example " ]
exit $failed

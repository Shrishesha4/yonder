# Sharing with friends

Yonder can send files straight to the Yonder of a friend: encrypted, without an account, and without a copy on anybody's server.
It is off until you turn it on, with the button with two people at the bottom left, <kbd>Cmd+Option+S</kbd> or
<kbd>Ctrl+Alt+S</kbd>. A Mac then asks whether Yonder may find devices on your network. Without that, it can't reach
friends there.

## Who you are

You are a star and a constellation, such as Vega Lyra. The name is picked at random, and you can have another one at any time.
Yonder never tells anyone your real name, or that of your computer. You can give your friends names of your own, which only you
see.

## Becoming friends

Nobody can send you anything before you are friends, and that takes a yes from both of you.

**Next to each other**, on the same network: switch on that people nearby can see you. That lasts ten minutes and then ends by
itself. Your friend finds your name in the list and clicks “Be friends”. Both screens now show the same three stars. Compare
them, by voice or phone. If they are the same, there is nobody between you, and both say yes.

**Anywhere else**: click “Invite a friend”. The invitation is a line of text on your clipboard. Send it to your friend, who pastes
it into the same place in their Yonder. It works once, for one day. When they use it, you are asked too. Whoever gets hold of
the line can use it, so send it in a way you trust. For friends in another network, first
[choose a relay server](#friends-in-other-networks).

## Sending

Select files and press <kbd>Cmd+Shift+S</kbd> or <kbd>Ctrl+Shift+S</kbd>, or drop them on a friend in the sidebar. This also works
with files on your servers, which go through your computer without being kept there.

Your friend is asked first and sees who wants to send what, and how much. Only then does anything get written. Files go to
Downloads, or to the folder in Settings → Sharing. Nothing that is there is ever replaced: a second `plan.txt` gets a
number. You can tell Yonder to always accept what a certain friend sends.

If the line breaks, both sides wait two minutes for each other and go on where they were. After that, send the same files again:
what has arrived already isn't sent twice. Until then it stays in a hidden folder, `.yonder-` and some letters, next to where it
belongs.

Links aren't sent, because they lead somewhere else on your friend's computer. Programs can be started after you received them, but
macOS asks first, as with every download.

## How fast

As fast as the network. Files go directly from one computer to the other wherever that is possible, and little files travel in
bundles.

| | |
|---|---|
| Between two programs on one Apple M4 | about 140 MB/s |
| 10,000 small files there | 0.6 s |
| 200 MB over a line of 1 Gbit/s with 200 ms there and back | 10 s, most of it to get up to speed |
| The same at 300 Mbit/s, with one packet in a thousand lost | about 15 s, now and then twice that |

The last two are measured with made-up lines in a container (`mise run test-share`). Between two real homes, the slower upload
usually decides.

## Friends in other networks

Two computers in different homes can't find each other by themselves, because their routers only let in what was asked for.
Someone has to introduce them: a relay server. After that, most transfers go directly from one to the other. Only if a router
doesn't allow that does everything go over the server, still encrypted.

Settings → Sharing has three choices. Your friends use the same server as you, because an invitation names it, and Yonder asks
them before it uses it.

| | |
|---|---|
| None | the usual. Sharing works inside of one network, or a VPN such as WireGuard |
| Yonder's | one server for everybody, run by Yonder's author |
| My own | a server of yours, or one of a friend |

**Yonder's** is a small machine without any promise: it can be slow, full or gone. What goes over it is limited to 2 MB/s for each
person. Transfers that find a direct way have no limit. [What it sees](#what-others-can-see) is little, but if you would
rather not show even that to someone you don't know, take your own.

## A relay server of your own

Any cheap machine with Linux, a public address and a name will do. While it runs, the program
([iroh-relay](https://github.com/n0-computer/iroh), the free counterpart to what is inside of Yonder) needs less than 15 MB of memory.
Three things have to be right around it:

- **The name** leads straight to the server. At Cloudflare, that means “DNS only”.
- **TCP 443** is open. The certificate comes over it too.
- **UDP 7842** is open. It tells both computers how they look from outside. Without it, everything goes over the server.

Many providers have a firewall of their own in front of the one on the server, and both have to let these two through.

### Let Yonder do it

Settings → Sharing → “My own” → “Set one up…”. Choose a server that you reach over SSH and may administrate, and enter its name.
Yonder brings the program along, for x86 and ARM, so the server downloads nothing.

- “Show what will be run” shows every line before it runs.
- It installs the program, its settings, a password and a service, which starts again with the server. If you leave that switched
  on, it also opens the two ports in the server's own firewall (`ufw`, `firewalld` or `iptables`).
- The certificate comes from Let's Encrypt and renews itself, or you take one that is already on the server.
- “Each person” limits what everybody can send over it. There is no limit for all of them together, so keep an eye on it if you
  pay for traffic.
- Run it again to change something or to bring a newer version. The server needs `systemd`.

Afterwards your Yonder uses it. Your friends get its name and password with your invitation.

To remove it, on the server:

    sudo systemctl disable --now yonder-relay
    sudo rm -r /etc/yonder-relay /etc/systemd/system/yonder-relay.service /usr/local/bin/iroh-relay

### By hand

Take the program out of Yonder: it is in `Yonder.app/Contents/Resources/relay` or `/usr/share/yonder/relay`, as `iroh-relay-x86_64.gz`
and `iroh-relay-aarch64.gz`. It needs glibc 2.35, so Ubuntu 22.04, Debian 12 or newer. Or build it, which takes more memory than the
smallest machines have:

    cargo install --locked iroh-relay@1.7.0 --features server

Put your name for the server and your address into [`relay.toml`](../packaging/relay/relay.toml), and copy it to the server together
with [`yonder-relay.service`](../packaging/relay/yonder-relay.service). Then, on the server:

    sudo install -m 755 iroh-relay /usr/local/bin/
    sudo install -D -m 644 relay.toml /etc/yonder-relay/relay.toml
    sudo install -m 644 yonder-relay.service /etc/systemd/system/
    echo "IROH_RELAY_ACCESS_TOKEN=$(openssl rand -hex 24)" | sudo install -m 600 /dev/stdin /etc/yonder-relay/password
    sudo systemctl daemon-reload
    sudo systemctl enable --now yonder-relay

It runs as a user of its own that can't do anything else. Without a password it doesn't start, so it can't be open to everyone by
mistake.

Then enter the name and the password (what is after the `=` in `/etc/yonder-relay/password`) in Settings → Sharing.

For a limit for each person, add this to `relay.toml`:

    [limits.client.rx]
    bytes_per_second = 2000000
    max_burst_bytes = 8000000

With `cert_mode = "Manual"`, it reads `default.crt` and `default.key` from `cert_dir` instead of asking Let's Encrypt. If you made
that certificate yourself, name its root in “Its certificate”.

Yonder's tests set a server up in a container this way, with a certificate of its own making. With Let's Encrypt, it was tried by
hand on a small Ubuntu 26.04 server: from a Mac in another network, 60 MB took 13 s over the relay, without a limit.

## What others can see

- **The relay server**, if you chose one, sees which keys are there, from which addresses, who talks to whom and how much goes over
  it. It can't see names of files or what is in them, nor your star's name. Yonder's only writes down errors, not who is there,
  but nobody can check that from outside.
- **People on the same network** see a name only while you let them. While you have friends, your Yonder does announce
  a key there, so that friends find each other. It is a long random number and not your name, but it stays the same, so
  someone who watches networks could recognize it. Without friends and with the switch off, nothing is announced.
- **Your friends** see your addresses, and whether you are there.
- **Nobody else** is contacted. Yonder's tests record everything that leaves two made-up computers and fail if there is
  anything more.

Your key, your friends and the relay's password are in `sharing.json` next to the settings, which only you can read. Whoever has
that file can pass for you. To begin afresh, turn sharing off, delete it and turn it on again.

Give the server an address with `https`. With `http://`, which Yonder accepts for trying things out, its password can be read on the way.

Turning it off, or closing Yonder, ends all of it at once. Friends can't reach you then.

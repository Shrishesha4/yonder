# Security

Yonder reads and deletes files, signs in to servers and can act as the administrator. Problems are taken seriously.

Please report them privately: open the repository's **Security** tab on GitHub and choose **Report a vulnerability**. Don't
open a public issue. Say what happens and how to repeat it, without real names, servers or keys. Only the newest release gets
fixes.

These are especially welcome:

- a file that is lost, overwritten or deleted without having been asked about
- a password that ends up in a file, a log, a list of processes, or with another program
- a server, or a file with a crafted name or content, that makes Yonder run something or write outside the chosen folder
- administrator rights that last longer than shown
- anything that changes on a server that is set to read-only
- a file that arrives without having been accepted, or anyone who becomes a friend without a yes from both

## What Yonder does

- **Servers.** It runs the `ssh` program of your system. That one checks host keys and uses your keys and agent. Yonder never
  reads a private key. It switches off agent, X11 and port forwarding for its connections.
- **The board with all servers** opens a connection to each server's SSH port while you look at it, to see whether it answers, and
  closes it again. Signing in takes a click. Then a script that only reads runs there for as long as you look. Nothing is installed.
  Servers that are turned off aren't contacted at all.
- **Passwords.** They go straight to `ssh` or `sudo`, and are wiped from Yonder's memory afterwards. They are never written
  down. Each connection may ask again.
- **Your SSH configuration** is only read after you switch that on.
- **Administrator mode** is always marked in the window. It runs the system's own `sftp-server` program with `sudo`, for the
  tab you switched it on in. The rest of Yonder keeps your usual rights.
- **Copies of server files.** Files you open from a server are kept in Yonder's cache folder, readable only by you, for a week
  or until you empty it.
- **Sharing** is off until you turn it on. Then Yonder waits for connections on one port. Everything is encrypted between the two
  computers, only friends can offer files, and nothing is written before you accept it, unless you said so for that friend.
  [What others can see](docs/sharing.md#what-others-can-see) has the rest.
- **Pictures, films, documents and web pages** are only read, never run: no macros, no scripts, nothing is loaded from the internet. On
  a Mac, the system reads some of them, and its WebKit draws web pages, with scripts off and without a way to the network. If `ffmpeg` is installed, it is started for films.
- **Relay server.** None is used before you choose one: the one that Yonder's author runs for everybody, or your own. If Yonder sets
  yours up, it shows what it will run there, and sends the program it brought along. The password for the shared one is part of
  Yonder and no secret. It only keeps other programs away.
- **The index** is off until you turn it on. It holds names and sizes, never contents, in a file that only you can read, and goes
  when you turn it off.
- **Internet.** Yonder contacts nothing by itself, apart from friends and the relay server you chose once sharing is on.
  Searching for themes asks open-vsx.org, also for the colours of what it finds, and only if you switch it on, GitHub is asked
  once a day for a new version. Neither is told anything about you. Themes are data: no code in them is run. Yonder never
  downloads or installs an update.
- **Keys for storage** are in the key store of your system, or stay in `~/.aws/credentials`. They are never written to Yonder's
  settings, and only used over HTTPS or to this computer itself.
- **Read-only** servers are guarded in the one place through which every change has to pass, not in single buttons.
- **Your own commands** come only from your settings. Names of files are handed to the shell as arguments and never become part
  of the line.
- **Archives and Git projects** from strangers are treated as such: nothing is unpacked outside its folder, and Git is kept from
  running programs that a project names.
- **Deleting** the root folder, your home folder and the system's folders is refused.

Yonder doesn't protect against other programs that run as you. Releases aren't notarized by Apple or signed for Windows.

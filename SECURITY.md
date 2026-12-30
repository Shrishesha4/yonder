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

## What Yonder does

- **Servers.** It runs the `ssh` program of your system. That one checks host keys and uses your keys and agent. Yonder never
  reads a private key. It switches off agent, X11 and port forwarding for its connections.
- **Passwords.** They go straight to `ssh` or `sudo`, and are wiped from Yonder's memory afterwards. They are never written
  down. Each connection may ask again.
- **Your SSH configuration** is only read after you switch that on.
- **Administrator mode** is always marked in the window. It runs the system's own `sftp-server` program with `sudo`, for the
  tab you switched it on in. The rest of Yonder keeps your usual rights.
- **Copies of server files.** Files you open from a server are kept in Yonder's cache folder, readable only by you, for a week
  or until you empty it.
- **Internet.** Yonder contacts nothing by itself. Only searching for themes asks open-vsx.org. Themes are data: no code in
  them is run.
- **Deleting** the root folder, your home folder and the system's folders is refused.

Yonder doesn't protect against other programs that run as you. Releases aren't notarized by Apple or signed for Windows.

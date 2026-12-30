# Servers

Yonder can show the files on any computer you reach with SSH, next to your own.

## Switching it on

Settings → Servers → **Show SSH servers**. Until then, Yonder doesn't look at your SSH configuration. After that it reads the
names in `~/.ssh/config`, with the files it includes, and lists them in the sidebar. Nothing connects until you open one.
Patterns such as `*.example.com` aren't listed.

You can also type a place in “Go to” (<kbd>Cmd+L</kbd> or <kbd>Ctrl+L</kbd>), whether it is in the list or not:

    harbor:                 the home folder on harbor
    harbor:/var/log         a folder there
    ssh://ada@harbor/etc    with another user

## Signing in

Yonder runs the `ssh` program of your system. So everything that works in your terminal works here in the same way: keys,
agents, hardware keys, jump hosts, ports and known hosts. When `ssh` asks for a password, a passphrase, a code or whether to
trust a new server, the question appears in the window. The answer goes to `ssh` and is not kept.

One connection serves for browsing and copying, so you sign in once. If a server allows only one session per connection, switch
off “One connection for everything”.

## What works there

The same as on your computer: tabs, two halves, filter, search below a folder, quick look, preview, saved views, copying,
moving, renaming, permissions. Some differences:

- **There is no trash.** Deleting is for good, so it always asks.
- **Copying** goes both ways, and between two servers through this computer. A copy within one server stays on it, if the
  server knows how (OpenSSH 9 and newer).
- **Editing.** <kbd>Cmd+E</kbd> or <kbd>Ctrl+E</kbd> fetches a copy and opens it in your editor. Each time you save, it goes
  back to the server. If the file has changed there in the meantime, Yonder asks instead of overwriting it.
- **Changes** made by others show up within ten seconds. How often Yonder looks is a setting.
- **Terminal.** “Open a terminal here” signs in with `ssh` and starts in that folder.

## Administrator mode

<kbd>Ctrl+Cmd+A</kbd> or <kbd>Ctrl+Shift+A</kbd> opens the same folder as root, here or on a server. The path gets a border in
the warning colour and says “Administrator” for as long as it lasts. Click that to give the rights back.

It runs the `sftp-server` program of that computer with `sudo`. It asks for the password if `sudo` does. What you may do is
decided by `sudo` there, not by Yonder. The rights belong to the tab, other tabs keep the usual ones. This needs `sudo`, so it
isn't available on Windows.

## If something doesn't work

Try `ssh name` in a terminal first. If that works and Yonder doesn't, please
[report it](https://github.com/Shrishesha4/yonder/issues) with the message in the window. A server needs the SFTP service,
which OpenSSH has switched on unless someone removed the `Subsystem sftp` line.

# Servers, containers and storage

Yonder can show the files on any computer you reach with SSH, next to your own. The same goes for running
[containers](#containers) and [S3 storage](#s3-and-r2-storage).

## Switching it on

Settings → Servers → **Show SSH servers**. Until then, Yonder doesn't look at your SSH configuration. After that it reads the
names in `~/.ssh/config`, with the files it includes, and lists them in the sidebar. Nothing connects until you open one.
Patterns such as `*.example.com` aren't listed.

You can also type a place in “Go to” (<kbd>Cmd+L</kbd> or <kbd>Ctrl+L</kbd>), whether it is in the list or not:

    harbor:                 the home folder on harbor
    harbor:/var/log         a folder there
    ssh://ada@harbor/etc    with another user

## What they do

Click the title **Servers** in the sidebar, or press <kbd>Cmd+Shift+O</kbd> or <kbd>Ctrl+Shift+O</kbd>. All servers, containers
and storages lie on a board without edges, in their groups. Drag the board to move it, and use two fingers, or the wheel with
<kbd>Cmd</kbd> or <kbd>Ctrl</kbd>, to come closer. Drag a card to put it somewhere else, or onto another group.

Each card says whether the server is connected, answers, or doesn't. To find out, Yonder only knocks at the port for SSH, every half
minute while the board is in sight. It doesn't sign in for that. Behind a jump host nobody can knock, so the card says so.

A click on a card signs in and shows, every few seconds: processor, memory, graphics card, network, disks, open files, who is signed
in, which processes are the busiest, and the containers there with their projects. A click on a container shows its ports and what it
uses, and follows its log. “This computer” shows the same about yours.

Nothing is installed on a server. Yonder runs a short script there that reads what the system knows anyway, for as long as you
look. The connection stays open for looking at the files there, until you disconnect or quit. It works on Linux and macOS.
Graphics cards show on Macs, and elsewhere if they come with `nvidia-smi` or an AMD driver. Of programs, Yonder reads the names,
but not what they were started with, since passwords can be in there. Containers need a user who may use `docker` or `podman`
there.

## Many servers

- **Groups.** Drag a server onto another group in the sidebar, or right-click it → “Put into a group…”. Right-click a group to rename it
  or to move it up and down. A click on its name folds it.
- **Hide.** A hidden one isn't in the sidebar. “2 hidden” below the others shows them for a while, and “Go to” always finds them.
- **Turn off.** Yonder doesn't connect to it in any way, nor knock, until you turn it on again.
- **The sidebar itself.** Right-click a title such as “Disks” to move or hide that whole part. Settings → Look brings it back.

Settings → Servers has all of them in one list.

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
- **Editing.** <kbd>Cmd+E</kbd> or <kbd>Ctrl+E</kbd> edits it in place. <kbd>Cmd+Shift+E</kbd> or <kbd>Ctrl+Shift+E</kbd> fetches
  a copy and opens it in your other editor. Each time you save, it goes
  back to the server. If the file has changed there in the meantime, Yonder asks instead of overwriting it.
- **Changes** made by others show up within ten seconds. How often Yonder looks is a setting.
- **Terminal.** “Open a terminal here” signs in with `ssh` and starts in that folder.

## Getting around

A server opens in your home folder there. Everything above it is open to you too, as far as your rights go: click the server's
name in front of the path for `/`, or any folder in the path bar below the files, or press <kbd>Cmd+Up</kbd> or
<kbd>Alt+Up</kbd> for the enclosing folder. <kbd>Cmd+Option+Up</kbd> or <kbd>Ctrl+Alt+Home</kbd> goes straight to the top.

## When you don't have the rights

If a server, a container or your own computer refuses something, Yonder asks whether to do it as administrator. That goes for
copying, moving, deleting, renaming, new files and folders, permissions, saving a file back, quick look, and opening a folder.
Nothing happens before you say yes, and then only what was refused is done again. If you say no to a copy, a move or a
deletion, the offer stays in the list of transfers.

- On servers and on your own computer, it uses `sudo`, which may ask for your password. The rights end about five
  minutes after the last step.
- In containers, it works as root.
- An administrator has no trash. What was meant for the trash is deleted for good, and the question says so.
- A [read-only](#read-only-servers) place stays read-only, and there is no offer.
- On a Mac, folders such as Documents can be closed to apps by the privacy settings. No administrator can change that from
  outside, so Yonder shows you the way to the settings instead.

[Your own commands](tools.md#your-own-commands) aren't covered by this. They run with the rights of the folder they start in.

## Administrator mode

To look around with those rights, switch the whole tab over. <kbd>Ctrl+Cmd+A</kbd> or <kbd>Ctrl+Shift+A</kbd> opens the same folder as root, here or on a server. The path gets a border in
the warning colour and a shield for as long as it lasts. Click the shield to give the rights back.

It runs the `sftp-server` program of that computer with `sudo`. It asks for the password if `sudo` does. What you may do is
decided by `sudo` there, not by Yonder. The rights belong to the tab, other tabs keep the usual ones. This needs `sudo`, so it
isn't available on Windows.

## Read-only servers

Right-click a server, container or storage in the sidebar and choose **Read-only**. From then on Yonder refuses to copy to it, to
rename, to delete, to change permissions and to run your own commands there, also as the administrator. The path says so for as
long as it lasts. Looking, searching and copying from it still work.

This keeps Yonder from changing anything. It doesn't change what you may do there in other ways, such as in a terminal.

## When the connection breaks

A copy to or from a server waits and goes on by itself when the server is back. If that takes too long, it stays in the list of
transfers with a **Continue** button, also after you quit Yonder. Large files go on where they stopped. Before that, Yonder
compares what is already there with the original.

## Containers

Settings → Servers → **Show Docker containers** lists the running ones, also Podman's. Open one to browse, copy both ways, edit,
search inside its files and follow its log. “Open a terminal here” starts a shell in it.

Yonder uses the `docker` program and the container's own `sh`, `stat` and `find`. An image without a shell can't be opened. What
you change in a container is gone when it is made anew, unless the folder is a volume.

## S3 and R2 storage

The + next to “Servers” in the sidebar adds a storage: Amazon S3, Cloudflare R2, or anything else that speaks S3, such as MinIO or
Backblaze. Yonder tries the key before it keeps it. You can enter one, which then goes into the key store of your system, or name a
profile in `~/.aws/credentials`.

Then it is a folder like others, with some differences that come from S3:

- There is no trash. If the bucket keeps old versions, it still does.
- Renaming or moving a folder copies every file in it, which takes a while.
- There are no permissions, no links, and nothing to run your own commands on.

## If something doesn't work

Try `ssh name` in a terminal first. If that works and Yonder doesn't, please
[report it](https://github.com/Shrishesha4/yonder/issues) with the message in the window. A server needs the SFTP service,
which OpenSSH has switched on unless someone removed the `Subsystem sftp` line.

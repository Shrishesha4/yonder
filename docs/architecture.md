# How it works

Two crates. `yonder-core` knows files and nothing about windows. `yonder` is the window, made with
[GPUI](https://crates.io/crates/gpui), which draws with the graphics card.

    crates/core       files here and on servers, sorting, searching, copying, themes, settings
    crates/app        the window
    packaging         scripts for tests and packages
    docs              what you are reading

## Files

[`fs.rs`](../crates/core/src/fs.rs) says what Yonder needs from a file system: list, read, write, rename, and so on. Three
things offer that: this computer (`local.rs`), a server (`sftp.rs`), and administrator mode, which is a server too, only that
it runs under `sudo`. Everything above works with any of them, so there is one way of copying and one list view.

A place is a [`Location`](../crates/core/src/place.rs): a source, which is this computer or a server, as yourself or as root,
and a path.

**Listing.** A folder becomes a [`Listing`](../crates/core/src/entry.rs): one block of text with all names, and a small
record per file. On macOS the system hands over names, sizes and dates of many files at once (`getattrlistbulk`). Elsewhere
several threads share the work.

**Copying, moving and deleting** is in [`ops.rs`](../crates/core/src/ops.rs), with three rules:

1. Nothing is overwritten unless the person said so.
2. A file only gets its name once it has arrived completely. Before that it is a hidden part file.
3. When moving, an original goes only after its copy is complete.

On the same disk, files are cloned where the file system can do that, so a copy takes no time and no space.

**Undo** moves things back, or puts a copy in the trash. On servers it asks first, since there is no trash. Replacing
can't be undone, and Yonder doesn't pretend it can.

## Servers

[`ssh.rs`](../crates/core/src/ssh.rs) starts the system's `ssh` with the `sftp` service and talks to it through a pipe. This
leaves keys, agents and host checks to the program that is made for them. [`sftp.rs`](../crates/core/src/sftp.rs) speaks the
protocol. It sends many questions without waiting for answers, which is what makes a distant server feel near.

When `ssh` needs an answer, it runs a helper program (`SSH_ASKPASS`). That is Yonder itself, started a second time, which
passes the question to the window through a private socket with a secret known only to the two. No password is ever written
down or put on a command line.

## The window

The thread that draws does nothing else. Reading, sorting large folders, searching, decoding pictures and copying happen on
others, and report back. If you open another folder before the first has arrived, the first is dropped.

- `state.rs`: what all windows share, such as settings, connections and themes
- `shell.rs`: one window, and what each command does in it
- `pane.rs`, `folder.rs`, `folder_view.rs`: a half of the window, an open folder, and how that looks
- `look.rs`: quick look and preview
- `palette.rs`: go to, find, and all commands
- `jobs.rs`: running copies, and undo
- `prefs.rs`: the settings
- `commands.rs`: every action with its name and keys. Menus, the command list and [the documentation](shortcuts.md) are made
  from it

Only what can be seen is laid out, so a folder with 100,000 files costs as much per frame as one with 30.

## Memory and disk

What Yonder keeps to be quick has a limit and shows in Settings → Storage: folder contents in memory, small pictures, and
copies of files from servers. The oldest go first. Everything can be emptied there at any time, except files you are working on.

The same page lists other programs' caches. Only folders that exist to be thrown away are offered: those of package managers,
and what is in the system's cache folders, without Apple's.

## Tests

- **Unit tests** are next to the code.
- **`packaging/test-ssh.sh`** starts a real SSH server in Docker, with users who need a password for signing in and for
  `sudo`. It also breaks connections, and slows them down.
- **The tour** (`crates/app/src/tour.rs`) opens the real window off screen, presses keys, checks what happened to the files,
  and saves pictures.
- **`packaging/test-linux.sh`** builds for Linux in a container and uses the program on a virtual screen.

On a Mac, tests run in a sandbox that can't write outside their own folder. `ops.rs` also refuses to delete the root folder,
home folders and the system's.

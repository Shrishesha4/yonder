# How it works

Four crates. `yonder-core` knows files, `yonder-media` knows what is inside of them, `yonder-share` knows friends, and none of
these knows anything about windows. `yonder` is the window, made with [GPUI](https://crates.io/crates/gpui), which draws with the
graphics card.

    crates/core       files here and on servers, sorting, searching, copying, editing text, themes, settings
    crates/media      pictures, films, PDFs, tables and Office documents: showing, changing and converting them
    crates/share      friends, and sending files straight to them
    crates/app        the window
    packaging         scripts for tests and packages
    docs              what you are reading

## Files

[`fs.rs`](../crates/core/src/fs.rs) says what Yonder needs from a file system: list, read, write, rename, and so on. This
computer offers that (`local.rs`), and so do servers (`sftp.rs`), containers (`docker.rs`) and storage (`s3.rs`). Administrator
mode is a server too, only that it runs under `sudo`. Everything above works with any of them, so there is one way of copying and
one list view.

A place is a [`Location`](../crates/core/src/place.rs): a source, such as this computer or a server, as yourself or as root, and
a path.

**Read-only.** Whoever asks for the files of a server, container or storage gets them through
[`guard.rs`](../crates/core/src/guard.rs), which refuses every change if that place is locked. So a new feature can't forget it.

**Too few rights.** An error that means “not allowed” carries the place that said so (`fs.rs`). The core never asks anyone:
[`ops.rs`](../crates/core/src/ops.rs) works out what is left to do and as whom, and the window asks the person. That way the
question is about the machine that refused, and nothing that already arrived is copied twice.

**Listing.** A folder becomes a [`Listing`](../crates/core/src/entry.rs): one block of text with all names, and a small
record per file. On macOS the system hands over names, sizes and dates of many files at once (`getattrlistbulk`). Elsewhere
several threads share the work.

**Copying, moving and deleting** is in [`ops.rs`](../crates/core/src/ops.rs), with three rules:

1. Nothing is overwritten unless the person said so.
2. A file only gets its name once it has arrived completely. Before that it is a hidden part file.
3. When moving, an original goes only after its copy is complete.

On the same disk, files are cloned where the file system can do that, so a copy takes no time and no space.

**Deleting** for good moves a folder out of sight first ([`away.rs`](../crates/core/src/away.rs)), which takes no time, and then
removes it with several threads in the background. If Yonder is closed in between, the rest goes at the next start.

**Undo** moves things back, or puts a copy in the trash. On servers it asks first, since there is no trash. Replacing
can't be undone, and Yonder doesn't pretend it can.

**Going on.** A copy that loses its connection waits and tries again. What is left of it is written to `state.json` every two
seconds while it runs, so it can go on after a new start. Before a part file is continued, its end is compared with the original.

## Views and the index

A folder has one listing, and seven ways to draw it ([`Layout`](../crates/core/src/config.rs)). A tree puts the listings of open folders
into one ([`tree.rs`](../crates/core/src/tree.rs)), so sorting, selecting and copying work as in any other view.

[`index`](../crates/core/src/index) is one thread that reads folders with the lowest priority, and keeps names, sizes and sums. On a
Mac, the system's file events say what changed, also since the last time. A folder that changes all the time, such as a browser's
cache, is read less and less often ([`pace.rs`](../crates/core/src/index/pace.rs)), so that it costs no battery. Elsewhere folders are looked at again now and then.
Folders ask it for sums, and `find.rs` for names. Where it doesn't know something, both read for themselves as they do without it.

## Tools

These are in the core, one file each, and know nothing about the window: `grep.rs` (search inside files), `git.rs`, `archive.rs`,
`rename.rs`, `tail.rs` (logs), `compare.rs`, `usage.rs` (what fills a folder), `dupes.rs`, `tags.rs` (colours and notes) and
`own.rs` (the person's own commands).

Where it saves a download, they run a small script on the server or in the container ([`script.rs`](../crates/core/src/script.rs)).
Names never become part of a script without being quoted, and a script ends when Yonder does. Where that isn't possible, the
files are read from here instead.

## Servers

[`ssh.rs`](../crates/core/src/ssh.rs) starts the system's `ssh` with the `sftp` service and talks to it through a pipe. This
leaves keys, agents and host checks to the program that is made for them. [`sftp.rs`](../crates/core/src/sftp.rs) speaks the
protocol. It sends many questions without waiting for answers, which is what makes a distant server feel near.

When `ssh` needs an answer, it runs a helper program (`SSH_ASKPASS`). That is Yonder itself, started a second time, which
passes the question to the window through a private socket with a secret known only to the two. No password is ever written
down or put on a command line.

**How a server is doing** ([`health.rs`](../crates/core/src/health.rs)) is a script that runs there for as long as somebody looks, and
writes a report every few seconds: `/proc` on Linux, the system's own small programs on a Mac. Before that, Yonder only opens a
connection to the port and closes it again.

## What is inside of files

[`crates/media`](../crates/media/src) reads everything itself, or lets the system do it where that is quicker: on a Mac, films,
HEIC, raw pictures and PDFs. `ffmpeg` is used as a separate program, if it is installed. Nothing in here changes an original: each step
writes a new file, and [`make.rs`](../crates/app/src/make.rs) gives it a free name.

Text is edited in a [`Buffer`](../crates/core/src/edit.rs), which remembers how the file was written, so that saving
changes only what the person changed. A `.csv` is the same buffer: [`cells.rs`](../crates/core/src/cells.rs) finds the cells in it, and
a new value replaces just those letters.

Markdown, notebooks and HTML become a document of paragraphs, tables and pictures ([`page.rs`](../crates/media/src/page.rs)), drawn by the
same code as a Word file. On a Mac, HTML and SVG with styles go to WebKit instead ([`web.rs`](../crates/app/src/web.rs)), which makes a PDF
of them, without scripts and without a network: every file it wants comes through Yonder.

## Sharing

[`crates/share`](../crates/share/src) uses [iroh](https://github.com/n0-computer/iroh): encrypted connections (QUIC) between two
keys, with a direct way found through routers where there is one. All of its usual helpers are off: its makers' relay and name
servers, public name servers, and opening ports at the router. `net.rs` has the only place where a connection starts, and knows the one address of the
relay that Yonder's author runs, which is only used if the person chose it.

- **A stranger** can say one small thing (4 kB), and only while the person wants to be seen, or with an invitation. Everything
  else needs a friend's key.
- **Three stars.** Both sides pick a number and show a seal of it first, then the number. The stars come from both numbers and
  both keys, so nobody between the two can make them match.
- **An offer** is a list, and what arrives has to be that list. The one who receives asks for each file, so a transfer goes
  on by asking for the rest. Little files come in bundles, because each question takes a round trip.
- **A relay of one's own** is set up by [`relay.rs`](../crates/core/src/relay.rs) in the core: it makes one script from a plan, which the
  window can show, and runs it as the administrator over SSH. `packaging/relay/build.sh` builds the program for it, unchanged.
- **Arriving files** get into a hidden folder first (`.yonder-…`), and to their real names at the end. Names are checked, and nothing
  can end up outside.

## The window

The thread that draws does nothing else. Reading, sorting large folders, searching, decoding pictures and copying happen on
others, and report back. If you open another folder before the first has arrived, the first is dropped.

- `state.rs`: what all windows share, such as settings, connections and themes
- `shell.rs`: one window, and what each command does in it
- `pane.rs`, `folder.rs`, `folder_view.rs`: a half of the window, an open folder, and how that looks
- `look.rs`: quick look and preview
- `palette.rs`: go to, find, and all commands
- `jobs.rs`: running copies, and undo
- `complaints.rs`: errors from the drawing libraries go to the terminal, more of them with `YONDER_LOG=info`
- `sheet.rs`: the frame for the larger tools, each in a file of its own: `contents.rs` (search inside files), `names.rs`,
  `log_view.rs`, `compare_view.rs`, `disk_map.rs`, `twins.rs`, `accounts.rs` (adding storage) and `welcome.rs`
- `views.rs`: the views besides the list and the grid
- `overview.rs`: the board with all servers, and a closer look at one. `servers.rs`: their groups and menus
- `select.rs`: selecting text with the mouse, wherever pages and documents are drawn
- `grid.rs`, `pages.rs`, `paper.rs`, `film_view.rs`, `photo_view.rs`: tables, PDFs, documents, films and pictures in quick look
- `written.rs`, `web.rs`, `beside.rs`: what Markdown and web pages look like, and showing that beside their text
- `editor.rs`, `cells.rs`, `retouch.rs`, `trim.rs`, `convert.rs`: changing text, tables, pictures and films, and turning them into
  something else
- `indexing.rs`: starts and ends the index as the settings say
- `sharing.rs`, `people.rs`, `relay.rs`: what friends want, the sheet with them, and the form for a relay server
- `prefs.rs`: the settings
- `commands.rs`: every action with its name and keys. Menus, the command list and [the documentation](shortcuts.md) are made
  from it

Lengths go through `ui.px()` in `style.rs`, so that they grow with the text. Fixed ones are for hairlines and scroll bars.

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
- **`packaging/test-places.sh`** does the same with containers and a storage server, all of them made for the test.
- **`packaging/test-share.sh`** sends files between made-up computers in a container without any network: next to each other,
  behind two kinds of routers, over long and bad lines. It records every packet, and fails if anyone else is contacted.
- **`packaging/test-relay.sh`** sets up a relay on a throwaway server with `systemd` and a firewall, twice, and also where it can't work.
- **The tour** (`crates/app/src/tour.rs`) opens the real window off screen, presses keys, checks what happened to the files,
  and saves pictures.
- **`packaging/test-linux.sh`** builds for Linux in a container and uses the program on a virtual screen.

On a Mac, tests run in a sandbox that can't write outside their own folder. `ops.rs` also refuses to delete the root folder,
home folders and the system's.

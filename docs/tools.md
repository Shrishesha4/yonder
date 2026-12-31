# Tools

Each of these is in the menu of a right click, in the command list (<kbd>Cmd+K</kbd> or <kbd>Ctrl+K</kbd>) and has a
[shortcut](shortcuts.md). They work here, on servers, in containers and, where it makes sense, in S3 storage. Quick look, editing
and converting have [a page of their own](files.md).

## Search inside files

<kbd>Cmd+Shift+F</kbd> or <kbd>Ctrl+Shift+F</kbd> looks for a text in all files below the open folder. <kbd>Enter</kbd> shows the
file at that line, and <kbd>Cmd+Enter</kbd> opens it in your editor. The results are still there when you come back.

On a server or in a container the search runs there, so nothing is downloaded. If that isn't possible, Yonder reads the files
one by one and leaves out those over 16 MB. Files that aren't text are always left out. The second field narrows it down:
`*.rs`, `-target`, `*.log, -old`.

## Git

In a project, files are marked: **M** changed, **S** ready to be committed, **N** new, **!** in conflict. What Git ignores is
dimmed. A folder shows what is going on inside it. The branch is in the path, and a click on it shows only what differs.
On a server, its own Git is asked. Settings → Files switches this off.

Yonder only looks. It never lets Git write or fetch, and never runs programs that a project's settings name.

## Archives

“Pack into an archive” makes a `.zip`, `.tar.gz` or `.tar`. “Unpack” takes those apart, and also `.tar.xz`, `.tar.zst`, `.7z` and
`.rar` if this computer or the server has a program for them. On servers, their own `tar` and `zip` do the work.

An archive is unpacked into a new folder of its own. Nothing in it can end up outside of that folder.

## Rename several at once

Select files and press <kbd>Cmd+Shift+R</kbd>, <kbd>Ctrl+Shift+R</kbd> or <kbd>F2</kbd>. Find and replace, a new name for all, a
number that counts up, the date, small or large letters. You see each new name before anything happens, and names that would
clash. One undo brings all of them back.

| Write | For |
|---|---|
| `{name}` | the name so far, after replacing |
| `{n}` | a number. Count from `001` for three digits |
| `{date}` | the day the file was changed |
| `{ext}` | the ending, which stays anyway |

## Follow a log live

<kbd>Cmd+Option+F</kbd> or <kbd>Ctrl+Alt+F</kbd> opens a file and shows new lines as they arrive. Warnings and errors have a
colour, and you can see only those, or only lines with a word in them. It goes on when the log starts afresh. For a container,
“Follow its log” is in its menu in the sidebar.

## Compare two folders

Open one folder in each half, or select two, and press <kbd>Cmd+Shift+C</kbd> or <kbd>Ctrl+Shift+C</kbd>. Each line says what will
happen to a file, and a click changes that.

| | |
|---|---|
| Update the right, or the left | copies what is new or newer. Removes nothing |
| Newest wins | copies in both directions |
| Mirror to the right | makes the right like the left. Also removes what is only there |

Before a newer file is replaced or anything is removed, Yonder asks. Files count as the same if size and date are. “Read the
contents” compares every byte instead.

## What fills a folder

<kbd>Cmd+Shift+M</kbd> or <kbd>Ctrl+Shift+M</kbd> draws a map: the larger the area, the more space it takes. Click a folder to mark
it, and again to look inside. What you mark can go to the trash from there.

## Duplicates

<kbd>Cmd+Shift+U</kbd> or <kbd>Ctrl+Shift+U</kbd> finds files with the same contents, whatever they are called. You mark what goes,
and one of each always stays. Before anything is removed, Yonder reads the files again and stops if one has changed.

Folders whose files belong together are left out: `.git`, `node_modules`, apps and photo libraries.

## Colours and notes

Give a file one of seven colours or a note, also on servers. They are in a file of Yonder's own (`tags.json`) and never touch
yours. They follow when you rename or move something in Yonder, but not when another program does. They aren't the Finder's
tags. The sidebar lists the colours you use, and the [filter](settings.md#filter) finds them: `tag:red`, `note:invoice`.

## Your own commands

Settings → Commands. A command is a line for the shell that runs on the selected files, where they are:

| Name | Command |
|---|---|
| Smaller pictures | `mkdir -p small && for f in "$@"; do sips -Z 1600 "$f" --out small; done` |
| Who writes here | `lsof "$@"` |
| Check the scripts | `for f in "$@"; do bash -n "$f" && echo "$f is fine"; done` |

`"$@"` stands for the files. Keep the quotes, then names with spaces are fine. With “Show what it writes” you can follow along and
stop it. A command can't ask you anything, so `sudo` only works where it needs no password.

Yonder only knows commands you wrote yourself, never any that come with a project.

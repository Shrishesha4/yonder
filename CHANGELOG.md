# Changes

## 0.2.0-alpha.2 (2026-12-31)

- If you don't have the rights for something, Yonder offers to do it as administrator: copying, moving, deleting, renaming, new
  files and folders, permissions, saving back, quick look and opening a folder. On servers and here with `sudo`, in containers
  as root. Only what was refused is done again. If the Mac's privacy settings are the reason, it leads you there instead
- A path bar below the files, all the way from the top. Click a folder in it to go there, or drop files on it
- `/` is one click away, here, on servers and in containers: in the path bar, on the server's name, in “Go to”, or with
  <kbd>Cmd+Option+Up</kbd> or <kbd>Ctrl+Alt+Home</kbd>
- Everything grows and shrinks with the size of the text, not only the letters
- Fixed: moving one slider in the settings moved the others too, and dragging one scroll bar scrolled other lists
- Fixed: in narrow halves, the path was covered by the filter
- Fixed: messages covered the last files of a list
- Fixed: going up twice quickly on a slow server went up only once

## 0.2.0-alpha.1 (2026-12-30)

New tools, more places, and packages to install.

- Search inside files. On a server it runs there, so nothing is downloaded
- Git: the branch, and marks on what is changed, new, staged or in conflict
- Pack and unpack archives, here and on servers
- Rename many files at once, with a preview and one undo for all
- Follow a log live, with a filter and colours for warnings and errors
- Compare two folders and make them alike, in one direction or both
- A map of what fills a folder, and a search for duplicates
- Colours and notes on files, also in filters and saved views: `tag:red`, `note:invoice`, `git:changed`
- Your own commands on the selected files, with shortcuts
- Docker containers, Amazon S3, Cloudflare R2 and other S3 storage open like folders
- Servers can be set to read-only
- Copies that break off go on where they stopped, also after a new start
- Homebrew for the Mac, `.deb` packages and ready-made programs for Linux, and a notice about new versions if you want one
- On a Mac, Yonder explains Full Disk Access at the first start, instead of leaving you with the system's questions
- Fixed: code that was open in quick look kept the old colours when the theme changed, and could be hard to read

## 0.1.0-alpha.1 (2026-12-30)

The first version.

- Lists, grids, tabs, two halves, quick look, preview, filter and search below a folder
- Servers over SSH, with copying both ways and between servers, editing in place, and administrator mode
- Saved views and favourites
- Every action by key, with your own shortcuts and Vim keys
- Themes: five of its own, any VS Code theme, single colours of your own
- Copy, move, trash and undo, with questions before anything is overwritten
- A page for caches, Yonder's own and other programs'

# Changes

## 0.5.0-alpha.1 (2027-01-01)

See what all of your servers do, copy text out of anything, and less work for the battery.

- All servers on a board without edges: click “Servers” in the sidebar, or press <kbd>Cmd+Shift+O</kbd> or <kbd>Ctrl+Shift+O</kbd>.
  Cards say which ones are connected, answer, or don't. A click shows processor, memory, graphics, disks, network, processes and
  containers, and a click on a container shows its state, ports and log. Your own computer is there too
- Servers can be put into groups, hidden, or turned off. The parts of the sidebar can be moved, folded and hidden
- Text can be selected and copied in quick look, in the preview and beside the editor: PDFs, Markdown, web pages, Word and PowerPoint
  files, notebooks and tables
- Deleting a huge folder, such as `node_modules`, takes it away at once. The rest happens in the background
- Yonder asks before it copies very much, such as after <kbd>Cmd+D</kbd> on a large project, and says what makes it so large.
  Settings → Files turns that off, or sets how much is too much
- Hold <kbd>Cmd</kbd> or <kbd>Ctrl</kbd> for a moment to see the keys of tabs and tools
- Themes on Open VSX show how they look before you add them
- Fixed: with the index on, folders that change all the time were read again and again, which used the battery. On the Mac where
  this was found, Yonder in the background went from half a processor core to less than 1 % of one
- Fixed: the corners of quick look were square and white with some files

## 0.4.0-alpha.1 (2026-12-31)

More ways to look at a folder, pages as they are meant to look, an index, and a relay server for everybody or of your own.

- Five more views besides the list and the grid: cards, names only, a tree, columns and a gallery. Pictures in the grid have four
  sizes
- `.csv` and `.tsv` open as a table, in quick look and in the editor. Cells, rows and columns can be changed, and everything you
  didn't touch is written back as it was
- Markdown, HTML, SVG and Jupyter notebooks are shown as pages in quick look, and next to their text while you edit. Nothing in
  them is run or loaded from the internet
- An index of your folders, if you switch it on: the sizes of all folders at once, and finding files by name without a wait.
  Settings → Index shows how far it is, and what to leave out
- Friends in other networks no longer need a server of their own: choose “Yonder's” in Settings → Sharing. No server is used
  before you choose one
- Or let Yonder set up a relay on a Linux server of yours. The program for it comes along
- <kbd>Cmd+W</kbd> or <kbd>Ctrl+W</kbd> closes what is in front, then the tab, and never a window with other tabs in it.
  <kbd>Cmd+Shift+W</kbd> or <kbd>Ctrl+Shift+W</kbd> closes the window
- Measuring a folder no longer fetches files that are only in the cloud

## 0.3.0-alpha.1 (2026-12-31)

Look into almost anything, change it in place, and send it to friends.

- Quick look for PDFs, films and sounds, spreadsheets and `.csv`, Word and PowerPoint files, and for more kinds of pictures. Films
  play, text in PDFs and cells in tables can be copied, and all of them can be made larger
- “Edit” now opens Yonder's own editors. <kbd>Cmd+Shift+E</kbd> or <kbd>Ctrl+Shift+E</kbd> opens your other program as before
  - for text and code, with colours, find and replace, also on servers and with administrator rights
  - for pictures: cut, turn, level, light and colours
  - for films and sounds: take a part out, without losing quality if you like
- Convert and compress pictures, films and sounds, many at once, also down to a size you name
- Sharing: send files straight to a friend's Yonder, encrypted. It is off until you turn it on
  - you are a random star and constellation, and people nearby only see you while you let them
  - friends are made with a yes from both, by comparing three stars or with an invitation
  - nothing is written before you accept it, and transfers that break off go on where they were
  - friends in other networks need a small relay server of your own. No company's servers are used
- On a Mac, WebM, MKV, MP3 and WAV need `ffmpeg`. On Linux, all films and sounds do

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

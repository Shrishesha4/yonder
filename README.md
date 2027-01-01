<p align="center"><img src="assets/icon.png" width="112" alt=""></p>
<h1 align="center">Yonder</h1>
<p align="center">A fast file explorer for this computer and your servers.</p>
<p align="center">
  <a href="https://github.com/Shrishesha4/yonder/releases"><img alt="Release" src="https://img.shields.io/github/v/release/Shrishesha4/yonder?include_prereleases&color=43c69b&labelColor=12303f"></a>
  <a href="LICENSE"><img alt="MIT licence" src="https://img.shields.io/badge/licence-MIT-43c69b?labelColor=12303f"></a>
  <img alt="macOS and Linux" src="https://img.shields.io/badge/macOS%20%C2%B7%20Linux-43c69b?labelColor=12303f">
</p>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/main-dark.png">
  <img alt="Two halves of a window: a project on this computer, and the same project on a server (sample data)" src="assets/main-light.png">
</picture>

Yonder is written in Rust and draws with the graphics card. There is no browser inside. A folder with 100,000 files opens in a
tenth of a second, and you can do everything without touching the mouse.

- **Servers like folders.** Yonder can list the servers in your SSH configuration, if you allow it. Browse them, look into
  files, copy both ways, edit in place. [More](docs/servers.md)
- **See how they are.** All servers on one board without edges: which ones are there, how busy each is, what runs on it, and its
  containers. Put them into groups, hide some, turn others off. [More](docs/servers.md#what-they-do)
- **Administrator mode.** Open a folder with `sudo`, here or on a server, clearly marked and only for that tab. If a single step
  needs more rights than you have, Yonder offers to do just that one as administrator.
- **Quick look.** <kbd>Space</kbd> shows pictures, PDFs, films, spreadsheets, Word and PowerPoint files, code in colour, archives
  and folders, also from a server. Markdown and web pages look as they should, and any text can be copied. [More](docs/files.md)
- **Change files where they are.** Edit text and code, `.csv` files as tables, and Markdown beside its page. Cut and correct
  pictures, take a part out of a film.
- **Seven views**: list, grid, cards, names only, a tree, columns and a gallery. [More](docs/files.md#views)
- **Convert and compress** pictures, films and sounds, many at once, or down to a size that fits.
- **Send files to friends**, straight from one Yonder to the other and encrypted. No account: you are a star, such as Vega Lyra.
  Nobody sees you before you allow it, and nothing arrives before you accept it. For friends far away, use Yonder's relay server or
  [let it set up one of your own](docs/sharing.md#a-relay-server-of-your-own). [More](docs/sharing.md)
- **Saved views.** Keep a folder with its filter, order and layout: `ext:log size:>1mb modified:<7d`
- **Find.** A few letters find any file below a folder, while it is still being read. [Search inside files](docs/tools.md) too,
  right on the server if that is where they are. With [an index](docs/settings.md#index), if you want one, all folders have
  their sizes at once.
- **Compare two folders** and make them alike, here or across servers. You see every step before it happens.
- **Git** at a glance: the branch, and what is changed or new, also on servers.
- **Containers and storage.** Docker containers, S3 and Cloudflare R2 open like any folder.
  [More](docs/servers.md#containers)
- **Tools for many files.** Rename them all at once, pack and unpack, find duplicates, see what fills a disk, follow a log live,
  or run [commands of your own](docs/tools.md#your-own-commands) on them.
- **Colours and notes** on any file, which saved views can use.
- **Themes.** Any VS Code theme works, from a `.vsix` file, your editor or [Open VSX](https://open-vsx.org).
  [More](docs/themes.md)
- **Careful with your files.** Nothing is overwritten without asking, half-copied files never get a real name, and most steps
  can be undone. A copy that breaks off goes on where it stopped. A server can be set to read-only, so that nothing in Yonder can
  change it. Before a slip of the finger copies a hundred thousand files, Yonder asks.
- **Caches in sight.** See what Yonder and other programs keep, and empty it.

> [!WARNING]
> This is an early alpha. It is tested on macOS 27, and on Linux in a container. For Windows it compiles, but nobody has
> tried it there yet. Have a backup of anything you can't lose.

## Install

**Mac** with Apple silicon and [Homebrew](https://brew.sh). It is built for macOS 13 and newer, but so far only tested on
macOS 27.

    brew install --cask shrishesha4/tap/yonder

Yonder isn't notarized, so Apple hasn't checked it, and macOS stops it the first time. Allow it in System Settings →
Privacy & Security → Open Anyway. Without Homebrew, take the `.zip` from the
[releases](https://github.com/Shrishesha4/yonder/releases).

**Ubuntu 22.04, Debian 12 and newer**, on x86 (`amd64`) or ARM (`arm64`):

    curl -LO https://github.com/Shrishesha4/yonder/releases/download/v0.5.0-alpha.1/yonder-0.5.0-alpha.1-linux-amd64.deb
    sudo apt install ./yonder-0.5.0-alpha.1-linux-amd64.deb

Films and sounds need `sudo apt install ffmpeg` on Linux. On a Mac, most of them [work without it](docs/files.md#ffmpeg).

**Other Linux** with glibc 2.35 or newer and a graphics driver for Vulkan. Take the `.tar.gz` that ends in `x86_64` or `arm64` from
the [releases](https://github.com/Shrishesha4/yonder/releases), and copy what is in it into `~/.local`:

    tar -xzf yonder-0.5.0-alpha.1-linux-x86_64.tar.gz
    cp -r yonder-0.5.0-alpha.1-linux-x86_64/{bin,share} ~/.local/

If the window stays black, the graphics driver is too old. On Debian 12 without a graphics card, such as in a virtual machine,
`sudo apt install -t bookworm-backports mesa-vulkan-drivers` helps, once
[backports](https://backports.debian.org/Instructions/) are switched on. `YONDER_LOG=info yonder` says which driver is used.

Or [build it yourself](CONTRIBUTING.md#build). Yonder can tell you about new versions, if you switch that on.

From a terminal:

    yonder ~/code              # open a folder
    yonder ssh://harbor/srv    # or one on a server

## Keys

| | Mac | Windows and Linux |
|---|---|---|
| Go to a folder or server | <kbd>Cmd+L</kbd> | <kbd>Ctrl+L</kbd> |
| Find files below this folder | <kbd>Cmd+P</kbd> | <kbd>Ctrl+P</kbd> |
| Search inside files | <kbd>Cmd+Shift+F</kbd> | <kbd>Ctrl+Shift+F</kbd> |
| Filter this folder | <kbd>Cmd+F</kbd> | <kbd>Ctrl+F</kbd> |
| All commands | <kbd>Cmd+K</kbd> | <kbd>Ctrl+K</kbd> |
| Quick look | <kbd>Space</kbd> | <kbd>Space</kbd> |
| Edit, also pictures and films | <kbd>Cmd+E</kbd> | <kbd>Ctrl+E</kbd> |
| Convert or compress | <kbd>Cmd+Option+K</kbd> | <kbd>Ctrl+Alt+K</kbd> |
| Send to a friend | <kbd>Cmd+Shift+S</kbd> | <kbd>Ctrl+Shift+S</kbd> |
| Split in two, and to the other half | <kbd>Cmd+\\</kbd> <kbd>Tab</kbd> | <kbd>Ctrl+\\</kbd> <kbd>Tab</kbd> |
| See what your servers do | <kbd>Cmd+Shift+O</kbd> | <kbd>Ctrl+Shift+O</kbd> |
| Compare the two halves | <kbd>Cmd+Shift+C</kbd> | <kbd>Ctrl+Shift+C</kbd> |
| Save this view | <kbd>Cmd+Shift+D</kbd> | <kbd>Ctrl+Shift+D</kbd> |
| Administrator mode | <kbd>Ctrl+Cmd+A</kbd> | <kbd>Ctrl+Shift+A</kbd> |

Hold <kbd>Cmd</kbd> or <kbd>Ctrl</kbd> for a moment to see the keys of tabs and tools. [All of them](docs/shortcuts.md) can be
changed, and there are Vim keys if you like those.

## Looks

| | |
|---|---|
| ![Quick look at a Rust file](assets/look.png) | ![A word found in the lines of a file](assets/search.png) |
| ![A board with all servers in their groups, and how each one is](assets/overview.png) | ![One server: processor, memory, graphics, network, disks, processes](assets/server.png) |
| ![A folder here compared with one on a server](assets/compare.png) | ![A map of what fills a folder](assets/map.png) |
| ![A picture being cut and corrected](assets/retouch.png) | ![Friends with names of stars, and one of them offers files](assets/sharing.png) |
| ![A table being edited, one cell selected](assets/table.png) | ![Markdown beside the page it makes](assets/beside.png) |
| ![Pictures in a grid, with a preview](assets/grid.png) | ![The same pictures as a gallery, one of them large](assets/gallery.png) |
| ![The page for the index in the settings](assets/index.png) | ![The page for themes in the settings](assets/themes.png) |

## Speed

Measured on an Apple M4 with files already in the system's memory. `mise run bench` repeats it on yours.

| | |
|---|---|
| List a folder of 100,000 files, with sizes and dates | 91 ms |
| Sort it by name | 8 ms |
| Filter it as you type | 0.5 to 3 ms |
| Read a tree of 50,000 files and search their names | 26 ms |
| Search inside those 50,000 small files | 0.4 s |
| Find duplicates among them | 0.5 s |
| Compare two such trees | 84 ms |
| Draw up what fills one | 22 ms |
| Start, until the window is there | 0.2 s |
| Memory with a folder open | about 70 MB |

## Private

No account, nothing measured, nothing sent. Yonder talks to the servers and storage you open, knocks at those in your list while
you look at the board with all of them, and talks to your friends and the relay server you choose if you turn on sharing, to
open-vsx.org if you search for a theme there, and to GitHub if you want to hear about new versions. [Security](SECURITY.md) has
the details.

## Support

Yonder is free, and stays free. If it saves you time, you can [buy me a coffee](https://buymeacoffee.com/shrishesha4). Thank you!

<a href="https://buymeacoffee.com/shrishesha4"><img alt="Buy me a coffee" src="https://img.shields.io/badge/Buy%20me%20a%20coffee-FFDD00?style=for-the-badge&logo=buymeacoffee&logoColor=black"></a>

## More

[Files](docs/files.md) · [Tools](docs/tools.md) · [Sharing](docs/sharing.md) · [Shortcuts](docs/shortcuts.md) · [Servers and storage](docs/servers.md) · [Themes](docs/themes.md) · [Settings](docs/settings.md) ·
[How it works](docs/architecture.md) · [Contributing](CONTRIBUTING.md) · [Changes](CHANGELOG.md) · [Security](SECURITY.md) ·
[Code of conduct](CODE_OF_CONDUCT.md)

Yonder is free software under the [MIT licence](LICENSE).

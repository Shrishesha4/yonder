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
  files, copy both ways, edit in your own editor. [More](docs/servers.md)
- **Administrator mode.** Open a folder with `sudo`, here or on a server, clearly marked and only for that tab.
- **Quick look.** <kbd>Space</kbd> shows code in colour, pictures, archives and folders, also from a server.
- **Saved views.** Keep a folder with its filter, order and layout: `ext:log size:>1mb modified:<7d`
- **Find.** A few letters find any file below a folder, while it is still being read.
- **Themes.** Any VS Code theme works, from a `.vsix` file, your editor or [Open VSX](https://open-vsx.org).
  [More](docs/themes.md)
- **Careful with your files.** Nothing is overwritten without asking, half-copied files never get a real name, and most steps
  can be undone.
- **Caches in sight.** See what Yonder and other programs keep, and empty it.

> [!WARNING]
> This is an early alpha. It is tested on macOS 27, and on Linux in a container. For Windows it compiles, but nobody has
> tried it there yet. Have a backup of anything you can't lose.

## Install

On a Mac with Apple silicon. It is built for macOS 13 and newer, but so far only tested on macOS 27.

    cd ~/Downloads
    curl -LO https://github.com/Shrishesha4/yonder/releases/download/v0.1.0-alpha.1/yonder-0.1.0-alpha.1-macos-arm64.zip
    ditto -x -k yonder-0.1.0-alpha.1-macos-arm64.zip .
    mkdir -p ~/Applications && mv yonder-0.1.0-alpha.1-macos-arm64/Yonder.app ~/Applications/

Yonder isn't notarized, so Apple hasn't checked it. If you download it with a browser, macOS stops it the first time: allow it
in System Settings → Privacy & Security.

On Linux, build it yourself. With [mise](https://mise.jdx.dev), which brings Rust:

    git clone https://github.com/Shrishesha4/yonder && cd yonder
    mise install
    mise run package

This makes a folder in `build/` with `bin` and `share` to copy into `~/.local`, and on a Mac it makes `Yonder.app`.
[Contributing](CONTRIBUTING.md#build) says what else is needed to build.

From a terminal (on a Mac the program is `~/Applications/Yonder.app/Contents/MacOS/yonder`):

    yonder ~/code              # open a folder
    yonder ssh://harbor/srv    # or one on a server

## Keys

| | Mac | Windows and Linux |
|---|---|---|
| Go to a folder or server | <kbd>Cmd+L</kbd> | <kbd>Ctrl+L</kbd> |
| Find files below this folder | <kbd>Cmd+P</kbd> | <kbd>Ctrl+P</kbd> |
| Filter this folder | <kbd>Cmd+F</kbd> | <kbd>Ctrl+F</kbd> |
| All commands | <kbd>Cmd+K</kbd> | <kbd>Ctrl+K</kbd> |
| Quick look | <kbd>Space</kbd> | <kbd>Space</kbd> |
| Edit | <kbd>Cmd+E</kbd> | <kbd>Ctrl+E</kbd> |
| Split in two, and to the other half | <kbd>Cmd+\\</kbd> <kbd>Tab</kbd> | <kbd>Ctrl+\\</kbd> <kbd>Tab</kbd> |
| Save this view | <kbd>Cmd+Shift+D</kbd> | <kbd>Ctrl+Shift+D</kbd> |
| Administrator mode | <kbd>Ctrl+Cmd+A</kbd> | <kbd>Ctrl+Shift+A</kbd> |

[All of them](docs/shortcuts.md) can be changed, and there are Vim keys if you like those.

## Looks

| | |
|---|---|
| ![Quick look at a Rust file](assets/look.png) | ![Pictures in a grid, with a preview](assets/grid.png) |
| ![The page for themes in the settings](assets/themes.png) | ![The page for caches in the settings](assets/storage.png) |

## Speed

Measured on an Apple M4 with files already in the system's memory. `mise run bench` repeats it on yours.

| | |
|---|---|
| List a folder of 100,000 files, with sizes and dates | 93 ms |
| Sort it by name | 9 ms |
| Filter it as you type | 0.5 to 3 ms |
| Read a tree of 50,000 files and search it | 27 ms |
| Add up the size of that tree | 20 ms |
| Start, until the window is there | 0.2 s |
| Memory with a folder open | about 70 MB |

## Private

No account, nothing measured, nothing sent. Yonder talks to the servers you open, and to open-vsx.org if you search for a
theme there. [Security](SECURITY.md) has the details.

## Support

Yonder is free, and stays free. If it saves you time, you can [buy me a coffee](https://buymeacoffee.com/shrishesha4). Thank you!

<a href="https://buymeacoffee.com/shrishesha4"><img alt="Buy me a coffee" src="https://img.shields.io/badge/Buy%20me%20a%20coffee-FFDD00?style=for-the-badge&logo=buymeacoffee&logoColor=black"></a>

## More

[Shortcuts](docs/shortcuts.md) · [Servers](docs/servers.md) · [Themes](docs/themes.md) · [Settings](docs/settings.md) ·
[How it works](docs/architecture.md) · [Contributing](CONTRIBUTING.md) · [Changes](CHANGELOG.md) · [Security](SECURITY.md) ·
[Code of conduct](CODE_OF_CONDUCT.md)

Yonder is free software under the [MIT licence](LICENSE).

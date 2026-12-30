# Settings

Everything can be set in the window (<kbd>Cmd+,</kbd> or <kbd>Ctrl+,</kbd>). It ends up in plain JSON files that you can also
edit yourself. Yonder notices, and applies changes at once. Comments and trailing commas are fine, but Yonder leaves out
comments when it writes the file itself.

| System | Folder |
|---|---|
| macOS | `~/Library/Application Support/yonder` |
| Linux | `~/.config/yonder` |
| Windows | `%APPDATA%\yonder` |

`settings.json` holds the settings, `places.json` the favourites and saved views, `state.json` what was open last, and
`themes/` the themes you added. A file may be a link into your dotfiles. With `YONDER_HOME` set to a folder, Yonder uses that
one instead of your home folder for everything.

## All settings, with their usual values

```jsonc
{
  "theme": {
    "mode": "system",          // system, light or dark
    "light": "Yonder Day",
    "dark": "Yonder Night",
    "colors": {},              // see docs/themes.md
    "see_through": false
  },
  "look": {
    "font": null,              // the system's own
    "mono_font": null,
    "font_size": 13.0,
    "density": "normal",       // compact, normal or roomy
    "radius": 7.0,
    "motion": "normal",        // off, quick or normal
    "colorful_icons": true
  },
  "files": {
    "show_hidden": false,
    "folders_first": true,
    "relative_dates": true,
    "confirm_trash": false,
    "folder_sizes": false,     // reads everything below a folder
    "thumbnails": true,
    "reopen_tabs": true
  },
  "ssh": {
    "enabled": false,          // read the names in your SSH configuration
    "config": null,            // another file than ~/.ssh/config
    "reuse": true,             // sign in once for browsing and copying
    "refresh_seconds": 10      // look for changes on servers, 0 is never
  },
  "cache": {
    "folders_mb": 64,
    "thumbnails_mb": 256,
    "server_files_mb": 1024,
    "server_files_days": 7
  },
  "apps": {
    "terminal": null,
    "editor": null
  },
  "keys": {},
  "vim_keys": false
}
```

Leave out whatever you don't want to change. A file with a mistake in it is not used and not overwritten: Yonder says where
the mistake is.

## Shortcuts

`keys` gives keys to actions. The names are in the [list of shortcuts](shortcuts.md):

```json
"keys": {
  "cmd-shift-x": "terminal",
  "g d": "add_favourite",
  "cmd-d": ""
}
```

Two keys after each other are written with a space. An empty name takes a key away. `cmd`, `ctrl`, `alt` and `shift` are the
modifiers. On Windows and Linux, use `ctrl` where a Mac has `cmd`.

## Filter

The filter box (<kbd>Cmd+F</kbd> or <kbd>Ctrl+F</kbd>) looks at the names in the open folder. Words are combined, and each can
be more than a piece of a name:

| Write | To see |
|---|---|
| `report 2026` | names with both words in them |
| `*.jpg`, `img_????.*` | names of that shape |
| `ext:pdf,docx` | files with one of these endings |
| `kind:image` | pictures. Also `folder`, `file`, `link`, `video`, `audio`, `code`, `archive`, … |
| `size:>1mb`, `size:10kb..2mb` | files of that size |
| `modified:<7d`, `modified:today` | what changed in the last seven days, or the last one. Also `min`, `h`, `w`, `mo`, `y` |
| `modified:2026-01-01..2026-03-31` | what changed on those days, or between them |
| `-draft`, `-ext:tmp` | everything else |

Save a folder with its filter, order and layout as a view (<kbd>Cmd+Shift+D</kbd>), and it is one click away.

# Settings

Everything can be set in the window (<kbd>Cmd+,</kbd> or <kbd>Ctrl+,</kbd>). It ends up in plain JSON files that you can also
edit yourself. Yonder notices, and applies changes at once. Comments and trailing commas are fine, but Yonder leaves out
comments when it writes the file itself.

| System | Folder |
|---|---|
| macOS | `~/Library/Application Support/yonder` |
| Linux | `~/.config/yonder` |
| Windows | `%APPDATA%\yonder` |

`settings.json` holds the settings, `places.json` the favourites and saved views, `tags.json` colours and notes, `state.json`
what was open last, and `themes/` the themes you added. A file may be a link into your dotfiles. With
`YONDER_HOME` set to a folder, Yonder uses that one instead of your home folder for everything.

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
    "colorful_icons": true,
    "path_bar": true           // the whole way to a folder, below its files
  },
  "files": {
    "show_hidden": false,
    "folders_first": true,
    "relative_dates": true,
    "confirm_trash": false,
    "folder_sizes": false,     // reads everything below a folder
    "thumbnails": true,
    "reopen_tabs": true,
    "git": true                // mark what Git finds changed, new or ignored
  },
  "ssh": {
    "enabled": false,          // read the names in your SSH configuration
    "config": null,            // another file than ~/.ssh/config
    "reuse": true,             // sign in once for browsing and copying
    "refresh_seconds": 10      // look for changes on servers, 0 is never
  },
  "docker": {
    "enabled": false           // show the running containers
  },
  "storage": [],               // S3, R2 and others, see docs/servers.md
  "read_only": [],             // places Yonder must not change, such as "ssh://harbor"
  "sharing": {
    "enabled": false,          // send files straight to friends, see docs/sharing.md
    "relay": null,             // your own relay server, for friends in other networks
    "certificate": null,       // a file, if that server has a certificate of its own making
    "folder": null             // where received files go, else Downloads
  },
  "cache": {
    "folders_mb": 64,
    "thumbnails_mb": 256,
    "server_files_mb": 1024,
    "server_files_days": 7
  },
  "apps": {
    "terminal": null,
    "editor": null,
    "edit_here": true          // texts, pictures and films open in Yonder's own editors
  },
  "commands": [],              // your own, see below
  "keys": {},
  "vim_keys": false,
  "look_for_updates": false    // ask GitHub once a day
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

## Your own commands

```json
"commands": [
  { "name": "Count lines", "run": "wc -l \"$@\"", "keys": "cmd-alt-1", "show": true }
]
```

`run` is a line for the shell. It starts in the folder of the selected files, on their server if they are on one, and `"$@"`
stands for them. `keys` can be left out. `show` opens a window with what the command writes. More in [Tools](tools.md#your-own-commands).

## Servers, containers and storage

`read_only` lists places that Yonder must not change: `"ssh://harbor"`, `"docker://lighthouse-db"`, `"s3://backups"`. It counts for
the whole server, also as the administrator. This computer can't be in the list.

```json
"storage": [
  {
    "name": "backups",
    "endpoint": "https://ACCOUNT.r2.cloudflarestorage.com",
    "region": "auto",
    "bucket": null,
    "profile": "backups"
  }
]
```

Without an `endpoint` it is Amazon S3. `bucket` is for a key that may only see that one. `profile` names a part of
`~/.aws/credentials`. Without it, the key comes from the system's key store, where the window puts it when you add a storage.
Keys are never in this file.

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
| `git:changed`, `git:any` | what Git says. Also `new` and `ignored` |
| `tag:red`, `tag:any` | files with that colour, or with any |
| `note:invoice`, `note:any` | files with that in their note, or with any note |
| `-draft`, `-ext:tmp` | everything else |

Save a folder with its filter, order and layout as a view (<kbd>Cmd+Shift+D</kbd>), and it is one click away.

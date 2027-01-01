# Themes

Settings → Look shows all themes there are, with a small picture of each. A light and a dark one are chosen separately, and
Yonder follows the system unless you say otherwise.

## Themes for VS Code

They work as they are, from four places:

- **Editors on this computer.** What is installed in VS Code, VSCodium, Cursor and their relatives is already in the list.
- **A `.vsix` file.** Choose “Add a .vsix file…” in the settings.
- **Open VSX.** Search in the settings, see how each one looks, and press Add. This asks [open-vsx.org](https://open-vsx.org), nothing else does.
- **A single `.json` file** in the `themes` folder next to your settings.

Only the colours are taken from an extension. None of its code is kept or run. Previews of code use the theme's own rules, so
code looks as it does in the editor. Where a theme leaves text too faint to read, Yonder moves it towards readable.

## Single colours

These go on top of whichever theme is chosen. Click one in the settings, or write it down:

```json
"theme": { "colors": { "accent": "#ff7a59", "folder": "#e5b567" } }
```

| Name | Where it is used |
|---|---|
| `accent` | Focus, switches and progress |
| `on_accent` | Text on the accent |
| `background` | Behind the files |
| `sidebar` | Behind the sidebar |
| `bar` | Behind tabs and tools |
| `raised` | Menus and dialogs |
| `field` | Behind text fields |
| `border` | Lines between areas |
| `text` | Names |
| `muted` | Dates, sizes and labels |
| `selection` | The selected file |
| `on_selection` | Text on the selected file |
| `selection_idle` | The selected file in the other half |
| `hover` | Under the pointer |
| `danger` | Errors and deleting |
| `warning` | Warnings and administrator mode |
| `success` | Finished work |
| `remote` | Servers |
| `folder` | Folders |
| `image` | Pictures |
| `media` | Video and sound |
| `code` | Code |
| `data` | Data |
| `document` | Documents |
| `archive` | Archives |

Colours are written as `#rgb`, `#rrggbb` or `#rrggbbaa`.

## Making one

A theme is a JSON file in VS Code's format. These are the keys Yonder looks at first:

```json
{
  "name": "Harbour",
  "type": "dark",
  "colors": {
    "editor.background": "#101820",
    "foreground": "#e8edf2",
    "sideBar.background": "#0c1219",
    "focusBorder": "#4cc2ff",
    "list.activeSelectionBackground": "#17405a",
    "yonder.folder": "#e5b567",
    "yonder.image": "#c79bff"
  },
  "tokenColors": []
}
```

Everything missing is worked out from what is there. The `yonder.` keys, `remote`, `folder`, `image`, `media`, `code`, `data`,
`document`, `archive`, `warning` and `success`, are only known to Yonder. Editors ignore them.

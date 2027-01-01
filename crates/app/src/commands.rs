//! Everything Yonder can do, with its names and keys. Menus, the command list, the settings and the documentation are all
//! made from this one table.

use gpui::{Action, App, KeyBinding, KeyBindingContextPredicate, NoAction, SharedString};
use std::rc::Rc;

pub struct Command {
    /// As written in the settings, such as `new_folder`
    pub name: &'static str,
    pub title: &'static str,
    /// Empty for those that only make sense as keys
    pub group: &'static str,
    context: &'static str,
    mac: &'static [&'static str],
    other: &'static [&'static str],
    pub build: fn() -> Box<dyn Action>,
}

macro_rules! commands {
    ($($name:ident $key:literal $group:literal $title:literal $context:ident [$($mac:literal)*] [$($other:literal)*],)*) => {
        gpui::actions!(yonder, [$($name,)*]);
        pub static COMMANDS: &[Command] = &[$(Command {
            name: $key,
            title: $title,
            group: $group,
            context: stringify!($context),
            mac: &[$($mac,)*],
            other: &[$($other,)*],
            build: || Box::new($name),
        },)*];
    };
}

// `Files` is only active while the list of files has the keyboard, `Yonder` always.
commands! {
    Open "open" "Files" "Open" Files ["enter" "cmd-down" "cmd-o"] ["enter"],
    OpenInTab "open_in_tab" "Files" "Open in a new tab" Files ["cmd-enter"] ["ctrl-enter"],
    QuickLook "quick_look" "Files" "Quick look" Files ["space"] ["space"],
    FullQuickLook "full_quick_look" "Files" "Quick look with the system's viewer" Files ["alt-space"] [],
    Edit "edit" "Files" "Edit" Files ["cmd-e" "f4"] ["ctrl-e" "f4"],
    EditOutside "edit_outside" "Files" "Edit in another program" Files ["cmd-shift-e"] ["ctrl-shift-e"],
    Rename "rename" "Files" "Rename" Files ["f2" "shift-enter"] ["f2"],
    RenameMany "rename_many" "Files" "Rename several at once" Files ["cmd-shift-r"] ["ctrl-shift-r"],
    NewFolder "new_folder" "Files" "New folder" Yonder ["cmd-shift-n"] ["ctrl-shift-n"],
    NewFile "new_file" "Files" "New file" Yonder ["cmd-alt-n"] ["ctrl-alt-n"],
    Copy "copy" "Files" "Copy" Files ["cmd-c"] ["ctrl-c"],
    Cut "cut" "Files" "Cut" Files ["cmd-x"] ["ctrl-x"],
    Paste "paste" "Files" "Paste" Files ["cmd-v"] ["ctrl-v"],
    MoveHere "move_here" "Files" "Move the copied files here" Files ["cmd-alt-v"] ["ctrl-alt-v"],
    CopyToOther "copy_to_other" "Files" "Copy to the other half" Files ["f5"] ["f6"],
    MoveToOther "move_to_other" "Files" "Move to the other half" Files ["f6"] ["shift-f6"],
    Duplicate "duplicate" "Files" "Duplicate" Files ["cmd-d"] ["ctrl-d"],
    CopyPath "copy_path" "Files" "Copy path" Files ["cmd-alt-c"] ["ctrl-alt-c"],
    Extract "extract" "Files" "Unpack" Files ["cmd-alt-e"] ["ctrl-alt-e"],
    Compress "compress" "Files" "Pack into an archive" Files ["cmd-alt-a"] ["ctrl-alt-a"],
    Convert "convert" "Files" "Convert or compress" Files ["cmd-alt-k"] ["ctrl-alt-k"],
    SendTo "send_to" "Files" "Send to a friend" Files ["cmd-shift-s"] ["ctrl-shift-s"],
    PickColour "colour" "Files" "Give a colour" Files ["cmd-alt-l"] ["ctrl-alt-l"],
    EditNote "note" "Files" "Write a note" Files ["cmd-alt-o"] ["ctrl-alt-o"],
    Trash "trash" "Files" "Move to the trash" Files ["cmd-backspace"] ["delete"],
    Delete "delete" "Files" "Delete for good" Files ["cmd-alt-backspace"] ["shift-delete"],
    Undo "undo" "Files" "Undo" Files ["cmd-z"] ["ctrl-z"],
    Info "info" "Files" "Information and permissions" Files ["cmd-i"] ["alt-enter"],
    Measure "measure" "Files" "Work out folder sizes" Files ["cmd-alt-m"] ["ctrl-alt-m"],
    Reveal "reveal" "Files" "Show in the system's file manager" Files ["cmd-alt-r"] ["ctrl-alt-r"],
    Terminal "terminal" "Files" "Open a terminal here" Yonder ["cmd-alt-t"] ["ctrl-alt-t"],
    SelectAll "select_all" "Files" "Select all" Files ["cmd-a"] ["ctrl-a"],
    InvertSelection "invert_selection" "Files" "Invert the selection" Files ["cmd-shift-a"] ["ctrl-shift-i"],

    Back "back" "Go" "Back" Yonder ["cmd-["] ["alt-left"],
    Forward "forward" "Go" "Forward" Yonder ["cmd-]"] ["alt-right"],
    Parent "parent" "Go" "Enclosing folder" Files ["cmd-up"] ["alt-up" "backspace"],
    Top "top" "Go" "Top of this disk or server" Files ["cmd-alt-up"] ["ctrl-alt-home"],
    GoTo "go_to" "Go" "Go to a folder or server" Yonder ["cmd-l" "cmd-shift-g"] ["ctrl-l"],
    Find "find" "Go" "Find files below this folder" Yonder ["cmd-p"] ["ctrl-p"],
    SearchInside "search_inside" "Go" "Search inside files" Yonder ["cmd-shift-f"] ["ctrl-shift-f"],
    FocusFilter "filter" "Go" "Filter this folder" Yonder ["cmd-f"] ["ctrl-f"],
    GoHome "home" "Go" "Home folder" Yonder ["cmd-shift-h"] ["alt-home"],
    Tagged "tagged" "Go" "Files with a colour or a note" Yonder [] [],
    Refresh "refresh" "Go" "Refresh" Yonder ["cmd-r"] ["ctrl-r" "f5"],
    Admin "admin" "Go" "Administrator mode" Yonder ["ctrl-cmd-a"] ["ctrl-shift-a"],
    ReadOnly "read_only" "Go" "Read-only here, or not" Yonder [] [],
    Disconnect "disconnect" "Go" "Disconnect" Yonder [] [],

    AsList "as_list" "View" "As a list" Yonder ["cmd-alt-1"] ["ctrl-alt-1"],
    AsGrid "as_grid" "View" "As a grid" Yonder ["cmd-alt-2"] ["ctrl-alt-2"],
    AsCards "as_cards" "View" "As cards" Yonder ["cmd-alt-3"] ["ctrl-alt-3"],
    AsCompact "as_compact" "View" "As names only" Yonder ["cmd-alt-4"] ["ctrl-alt-4"],
    AsTree "as_tree" "View" "As a tree" Yonder ["cmd-alt-5"] ["ctrl-alt-5"],
    AsColumns "as_columns" "View" "As columns" Yonder ["cmd-alt-6"] ["ctrl-alt-6"],
    AsGallery "as_gallery" "View" "As a gallery" Yonder ["cmd-alt-7"] ["ctrl-alt-7"],
    BiggerTiles "bigger_tiles" "View" "Bigger pictures in the grid" Yonder ["cmd-alt-="] ["ctrl-alt-="],
    SmallerTiles "smaller_tiles" "View" "Smaller pictures in the grid" Yonder ["cmd-alt--"] ["ctrl-alt--"],
    SortByName "sort_by_name" "View" "Sort by name" Yonder ["ctrl-cmd-1"] [],
    SortByModified "sort_by_modified" "View" "Sort by date" Yonder ["ctrl-cmd-2"] [],
    SortBySize "sort_by_size" "View" "Sort by size" Yonder ["ctrl-cmd-3"] [],
    SortByKind "sort_by_kind" "View" "Sort by kind" Yonder ["ctrl-cmd-4"] [],
    ToggleHidden "toggle_hidden" "View" "Show or hide hidden files" Yonder ["cmd-shift-."] ["ctrl-h"],
    ToggleSidebar "toggle_sidebar" "View" "Show or hide the sidebar" Yonder ["cmd-b"] ["ctrl-b"],
    TogglePreview "toggle_preview" "View" "Show or hide the preview" Yonder ["cmd-alt-p"] ["ctrl-alt-p"],
    ToggleSplit "toggle_split" "View" "Split in two, or not" Yonder ["cmd-\\"] ["ctrl-\\"],
    TogglePathBar "toggle_path_bar" "View" "Show or hide the path bar" Yonder [] [],
    ToggleTransfers "toggle_transfers" "View" "Show or hide transfers" Yonder ["cmd-j"] ["ctrl-j"],
    Bigger "bigger" "View" "Bigger text" Yonder ["cmd-=" "cmd-+"] ["ctrl-=" "ctrl-+"],
    Smaller "smaller" "View" "Smaller text" Yonder ["cmd--"] ["ctrl--"],
    UsualSize "usual_size" "View" "Usual text size" Yonder ["cmd-0"] ["ctrl-0"],
    FullScreen "full_screen" "View" "Full screen" Yonder ["ctrl-cmd-f"] ["f11"],

    Follow "follow" "Tools" "Follow a log live" Files ["cmd-alt-f"] ["ctrl-alt-f"],
    Compare "compare" "Tools" "Compare two folders" Yonder ["cmd-shift-c"] ["ctrl-shift-c"],
    DiskMap "disk_map" "Tools" "See what fills this folder" Yonder ["cmd-shift-m"] ["ctrl-shift-m"],
    Duplicates "duplicates" "Tools" "Find duplicates below this folder" Yonder ["cmd-shift-u"] ["ctrl-shift-u"],
    Overview "overview" "Tools" "Servers and what they do" Yonder ["cmd-shift-o"] ["ctrl-shift-o"],
    Friends "friends" "Tools" "Friends and sharing" Yonder ["cmd-alt-s"] ["ctrl-alt-s"],
    OwnCommands "own_commands" "Tools" "Your own commands" Yonder [] [],

    SaveView "save_view" "Places" "Save this view" Yonder ["cmd-shift-d"] ["ctrl-shift-d"],
    AddFavourite "add_favourite" "Places" "Add to favourites" Yonder ["ctrl-cmd-t"] ["ctrl-shift-b"],
    AddStorage "add_storage" "Places" "Add S3 or R2 storage" Yonder [] [],

    NewTab "new_tab" "Window" "New tab" Yonder ["cmd-t"] ["ctrl-t"],
    CloseTab "close_tab" "Window" "Close what is in front, or the tab" Yonder ["cmd-w"] ["ctrl-w"],
    CloseWindow "close_window" "Window" "Close window" Yonder ["cmd-shift-w"] ["ctrl-shift-w"],
    ReopenTab "reopen_tab" "Window" "Reopen the closed tab" Yonder ["cmd-shift-t"] ["ctrl-shift-t"],
    NextTab "next_tab" "Window" "Next tab" Yonder ["ctrl-tab" "cmd-shift-]"] ["ctrl-tab"],
    PreviousTab "previous_tab" "Window" "Previous tab" Yonder ["ctrl-shift-tab" "cmd-shift-["] ["ctrl-shift-tab"],
    OtherHalf "other_half" "Window" "Other half" Files ["tab"] ["tab"],
    NewWindow "new_window" "Window" "New window" Yonder ["cmd-n"] ["ctrl-n"],
    Commands "commands" "Window" "All commands" Yonder ["cmd-shift-p" "cmd-k"] ["ctrl-shift-p" "ctrl-k"],
    Settings "settings" "Window" "Settings" Yonder ["cmd-,"] ["ctrl-,"],
    SharingSettings "sharing_settings" "Window" "Sharing settings" Yonder [] [],
    Storage "storage" "Window" "Caches and storage" Yonder [] [],
    Shortcuts "shortcuts" "Window" "Keyboard shortcuts" Yonder ["cmd-/"] ["ctrl-/"],
    Welcome "welcome" "Window" "Access and new versions" Yonder [] [],
    LookForUpdates "look_for_updates" "Window" "Look for a new version" Yonder [] [],
    About "about" "Window" "About Yonder" Yonder [] [],
    Quit "quit" "Window" "Quit Yonder" Yonder ["cmd-q"] ["ctrl-q"],

    Cancel "cancel" "" "Cancel" Yonder ["escape"] ["escape"],
    Up "up" "" "Up" Files ["up"] ["up"],
    Down "down" "" "Down" Files ["down"] ["down"],
    Left "left" "" "Left, or the enclosing folder" Files ["left"] ["left"],
    Right "right" "" "Right, or into the folder" Files ["right"] ["right"],
    ExtendUp "extend_up" "" "Extend up" Files ["shift-up"] ["shift-up"],
    ExtendDown "extend_down" "" "Extend down" Files ["shift-down"] ["shift-down"],
    ExtendLeft "extend_left" "" "Extend left" Files ["shift-left"] ["shift-left"],
    ExtendRight "extend_right" "" "Extend right" Files ["shift-right"] ["shift-right"],
    First "first" "" "First" Files ["home" "alt-up"] ["home"],
    Last "last" "" "Last" Files ["end" "alt-down"] ["end"],
    ExtendFirst "extend_first" "" "Extend to the first" Files ["shift-home" "alt-shift-up"] ["shift-home"],
    ExtendLast "extend_last" "" "Extend to the last" Files ["shift-end" "alt-shift-down"] ["shift-end"],
    PageUp "page_up" "" "Page up" Files ["pageup"] ["pageup"],
    PageDown "page_down" "" "Page down" Files ["pagedown"] ["pagedown"],
    Mark "mark" "" "Add to the selection and go on" Files ["ctrl-space"] ["ctrl-space" "insert"],
}

/// Jumps to a tab by its place.
#[derive(Clone, PartialEq, Debug, Action)]
#[action(namespace = yonder, no_json)]
pub struct ToTab(pub usize);

/// Opens a web page of ours in the browser.
#[derive(Clone, PartialEq, Debug, Action)]
#[action(namespace = yonder, no_json)]
pub struct OpenPage(pub SharedString);

/// Turns on a server that was turned off, and goes there.
#[derive(Clone, PartialEq, Debug, Action)]
#[action(namespace = yonder, no_json)]
pub struct TurnOn(pub yonder_core::Location);

/// Runs one of the person's own commands on the selected files, by its place in the settings.
#[derive(Clone, PartialEq, Debug, Action)]
#[action(namespace = yonder, no_json)]
pub struct RunOwn(pub usize);

const VIM: &[(&str, &str)] = &[
    ("j", "down"),
    ("k", "up"),
    ("h", "left"),
    ("l", "right"),
    ("shift-j", "extend_down"),
    ("shift-k", "extend_up"),
    ("g g", "first"),
    ("shift-g", "last"),
    ("ctrl-d", "page_down"),
    ("ctrl-u", "page_up"),
    ("v", "mark"),
    ("y y", "copy"),
    ("d d", "cut"),
    ("p", "paste"),
    ("shift-d", "trash"),
    ("r", "rename"),
    ("u", "undo"),
    ("i", "info"),
    ("o", "open"),
    ("a", "new_file"),
    ("shift-a", "new_folder"),
    ("g h", "home"),
    ("g p", "parent"),
    ("ctrl-o", "back"),
    ("ctrl-i", "forward"),
];

pub fn find(name: &str) -> Option<&'static Command> {
    COMMANDS.iter().find(|c| c.name == name)
}

impl Command {
    pub fn keys(&self) -> &'static [&'static str] {
        if cfg!(target_os = "macos") { self.mac } else { self.other }
    }
}

/// A key for one of the editors, where the person can't change it
pub fn key(stroke: &str, action: Box<dyn Action>, context: &str, cx: &App) -> KeyBinding {
    let context = Rc::new(KeyBindingContextPredicate::parse(context).expect("a context"));
    KeyBinding::load(stroke, action, Some(context), false, None::<SharedString>, cx).expect("a key")
}

/// The keys that go to one of the first nine tabs
pub fn tab_key(at: usize) -> String {
    format!("{}-{}", if cfg!(target_os = "macos") { "cmd" } else { "alt" }, at + 1)
}

/// Whether keys are written so that they can be used.
pub fn is_shortcut(keys: &str, cx: &App) -> bool {
    KeyBinding::load(keys, Box::new(Cancel), None, false, None::<SharedString>, cx).is_ok()
}

/// Sets all keys. Tells which of the person's own can't be understood.
pub fn bind(settings: &yonder_core::config::Settings, cx: &mut App) -> Vec<String> {
    let (own, vim) = (&settings.keys, settings.vim_keys);
    let mut problems = Vec::new();
    let mut keys = crate::input::keys();
    keys.extend(crate::editor::keys(cx));
    keys.extend(crate::cells::keys(cx));
    keys.extend(crate::retouch::keys(cx));
    let context = |text: &str| Rc::new(KeyBindingContextPredicate::parse(text).expect("a context"));
    let mut add = |stroke: &str, action: Box<dyn Action>, place: &str, cx: &App| {
        let place: Rc<KeyBindingContextPredicate> = context(place);
        KeyBinding::load(stroke, action, Some(place), false, None::<SharedString>, cx).map(|k| keys.push(k)).is_ok()
    };
    for command in COMMANDS {
        for key in command.keys() {
            let fine = add(key, (command.build)(), command.context, cx);
            debug_assert!(fine, "{key}");
        }
    }
    for at in 0..9 {
        add(&tab_key(at), Box::new(ToTab(at)), "Yonder", cx);
    }
    if vim {
        for (key, name) in VIM {
            add(key, (find(name).expect("a command").build)(), "Files", cx);
        }
    }
    for (at, command) in settings.commands.iter().enumerate() {
        let Some(key) = command.keys.as_deref().filter(|k| !k.is_empty()) else { continue };
        if !add(key, Box::new(RunOwn(at)), "Files", cx) {
            problems.push(format!("{key}: {}", command.name));
        }
    }
    for (key, name) in own {
        let fine = match find(name) {
            Some(command) => {
                // A plain letter would otherwise make it impossible to type that letter.
                let plain = !["cmd-", "ctrl-", "alt-", "secondary-", "super-"].iter().any(|m| key.contains(m));
                let function = key.strip_prefix('f').is_some_and(|n| n.parse::<u8>().is_ok());
                let place = if plain && !function { "Files" } else { command.context };
                add(key, (command.build)(), place, cx)
            }
            None if name.is_empty() || name == "none" => {
                add(key, Box::new(NoAction), "Yonder", cx) && add(key, Box::new(NoAction), "Files", cx)
            }
            None => false,
        };
        if !fine {
            problems.push(format!("{key}: {name}"));
        }
    }
    cx.clear_key_bindings();
    cx.bind_keys(keys);
    problems
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;
    use std::fmt::Write;

    fn written(keys: &[&str], mac: bool) -> String {
        let one = |key: &&str| {
            // The last part is the key itself, and may be a minus.
            let (modifiers, key) = match key.strip_suffix("--") {
                Some(modifiers) => (modifiers, "-"),
                None => key.rsplit_once('-').unwrap_or(("", key)),
            };
            let mut parts: Vec<String> = Vec::new();
            for m in modifiers.split('-').filter(|m| !m.is_empty()) {
                parts.push(match m {
                    "cmd" => "Cmd".into(),
                    "ctrl" => "Ctrl".into(),
                    "alt" if mac => "Option".into(),
                    "alt" => "Alt".into(),
                    _ => "Shift".into(),
                });
            }
            let mut letters = key.chars();
            parts.push(match key {
                "pageup" => "Page Up".into(),
                "pagedown" => "Page Down".into(),
                "`" => "`` ` ``".into(),
                _ => letters.next().into_iter().flat_map(char::to_uppercase).chain(letters).collect(),
            });
            format!("<kbd>{}</kbd>", parts.join("+").replace('\\', "&#92;"))
        };
        keys.iter().map(one).collect::<Vec<_>>().join(" ")
    }

    /// Writes the page again with `UPDATE_DOCS=1`.
    #[test]
    fn the_list_of_shortcuts_is_up_to_date() {
        let mut page = String::from(
            "# Shortcuts\n\nMade from `crates/app/src/commands.rs` by a test, so it is never out of date. Change any of them in \
             Settings → Shortcuts,\nor in the [settings file](settings.md#shortcuts) with the name in the last column.\n",
        );
        let mut group = None;
        for c in COMMANDS {
            if group != Some(c.group) {
                group = Some(c.group);
                let title = if c.group.is_empty() { "Moving around" } else { c.group };
                write!(page, "\n## {title}\n\n| | Mac | Windows and Linux | Name |\n|---|---|---|---|\n").unwrap();
            }
            let (mac, other) = (written(c.mac, true), written(c.other, false));
            writeln!(page, "| {} | {mac} | {other} | `{}` |", c.title, c.name).unwrap();
        }
        page += "\n<kbd>Cmd+1</kbd> to <kbd>Cmd+9</kbd>, or with <kbd>Alt</kbd> on Windows and Linux, go to that tab. Hold \
                 <kbd>Cmd</kbd> or <kbd>Ctrl</kbd> for a moment\nto see the keys next to what they do. Typing letters in the list \
                 jumps to the first name that\nstarts with them.\n";
        page += "\n## Vim keys\n\nOff until you switch them on in Settings → Shortcuts. Then letters move instead of jumping to \
                 names.\n\n| Keys | |\n|---|---|\n";
        for (keys, name) in VIM {
            let keys: Vec<_> = keys.split(' ').map(|k| written(&[k], false)).collect();
            writeln!(page, "| {} | {} |", keys.join(" "), find(name).expect("a command").title).unwrap();
        }
        let file = concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/shortcuts.md");
        if std::env::var_os("UPDATE_DOCS").is_some() {
            std::fs::write(file, &page).unwrap();
        }
        let old = std::fs::read_to_string(file).unwrap_or_default().replace("\r\n", "\n");
        assert!(old == page, "Run: UPDATE_DOCS=1 cargo test -p yonder shortcuts");
    }

    #[test]
    fn no_key_does_two_things() {
        for (system, keys) in [("Mac", (|c| c.mac) as fn(&Command) -> &'static [&'static str]), ("other", |c| c.other)]
        {
            let mut seen = BTreeSet::new();
            for key in COMMANDS.iter().flat_map(keys) {
                assert!(seen.insert(key), "{key} is used twice ({system})");
            }
        }
        assert!(VIM.iter().all(|(_, name)| find(name).is_some()));
    }
}

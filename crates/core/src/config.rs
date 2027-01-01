//! Settings, saved views and what was open last. Plain JSON files that are easy to edit and to keep in git.

use crate::place::Location;
use crate::servers::Servers;
use crate::sort::Sort;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

/// `YONDER_HOME` replaces the home folder, so that tests never touch real settings.
pub(crate) fn replaced_home() -> Option<PathBuf> {
    std::env::var_os("YONDER_HOME").filter(|h| !h.is_empty()).map(PathBuf::from)
}

pub fn home() -> PathBuf {
    replaced_home().or_else(dirs::home_dir).unwrap_or_else(|| PathBuf::from("/"))
}

pub fn config_dir() -> PathBuf {
    match replaced_home() {
        Some(home) => home.join(".config/yonder"),
        None => dirs::config_dir().unwrap_or_else(|| home().join(".config")).join("yonder"),
    }
}

pub fn cache_dir() -> PathBuf {
    match replaced_home() {
        Some(home) => home.join(".cache/yonder"),
        None => dirs::cache_dir().unwrap_or_else(|| home().join(".cache")).join("yonder"),
    }
}

/// The user's SSH configuration, unless the settings name another.
pub fn ssh_config(settings: &Settings) -> PathBuf {
    settings.ssh.config.clone().unwrap_or_else(|| home().join(".ssh/config"))
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub theme: ThemeSettings,
    pub look: Look,
    pub files: Files,
    pub index: Indexing,
    pub ssh: Ssh,
    pub docker: Docker,
    /// Accounts at Amazon S3, Cloudflare R2 and others that speak the same. Their secret keys are never in here.
    pub storage: Vec<Storage>,
    /// Places where Yonder must not change anything, such as `ssh://harbor`.
    pub read_only: Vec<Location>,
    /// How servers, containers and storages are listed
    pub servers: Servers,
    /// The parts of the sidebar
    pub sidebar: Sidebar,
    pub sharing: Sharing,
    pub cache: Limits,
    pub apps: Apps,
    /// The person's own commands for the selected files.
    pub commands: Vec<OwnCommand>,
    /// Extra or changed shortcuts: keys such as `cmd-shift-n`, and the action's name.
    pub keys: BTreeMap<String, String>,
    /// Move with `h j k l`, `g g`, `G`, and use `y`, `d` and `p`.
    pub vim_keys: bool,
    /// Ask GitHub once a day whether there is a new version.
    pub look_for_updates: bool,
}

/// A part of the sidebar
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Part {
    Favourites,
    Views,
    Servers,
    Friends,
    Colours,
    Disks,
}

impl Part {
    pub const ALL: [Self; 6] =
        [Self::Favourites, Self::Views, Self::Servers, Self::Friends, Self::Colours, Self::Disks];

    pub fn label(self) -> &'static str {
        match self {
            Self::Favourites => "Favourites",
            Self::Views => "Saved views",
            Self::Servers => "Servers",
            Self::Friends => "Friends",
            Self::Colours => "Colours",
            Self::Disks => "Disks",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Sidebar {
    /// From top to bottom. What is missing here comes last.
    pub order: Vec<Part>,
    pub hidden: Vec<Part>,
}

impl Default for Sidebar {
    fn default() -> Self {
        Self { order: Part::ALL.to_vec(), hidden: Vec::new() }
    }
}

impl Sidebar {
    /// Every part once, in its order
    pub fn parts(&self) -> Vec<Part> {
        let mut out: Vec<Part> = Vec::new();
        for part in self.order.iter().copied().chain(Part::ALL) {
            if !out.contains(&part) {
                out.push(part);
            }
        }
        out
    }

    /// Moves a part past the next one that is shown.
    pub fn shift(&mut self, part: Part, by: isize) {
        let mut all = self.parts();
        let Some(at) = all.iter().position(|p| *p == part) else { return };
        let mut to = at.saturating_add_signed(by);
        while to > 0 && to + 1 < all.len() && self.hidden.contains(&all[to]) {
            to = to.saturating_add_signed(by);
        }
        all.remove(at);
        all.insert(to.min(all.len()), part);
        self.order = all;
    }

    pub fn hide(&mut self, part: Part, on: bool) {
        self.hidden.retain(|p| *p != part);
        if on {
            self.hidden.push(part);
        }
    }
}

/// Sending files straight to friends
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Sharing {
    /// Before this is on, Yonder neither listens nor looks for anyone.
    pub enabled: bool,
    /// For friends who aren't on the same network: the person's own relay server, or `yonder` for the one that Yonder's
    /// author runs. No other server is ever used, and none before it stands here.
    pub relay: Option<String>,
    /// A file with the certificate that vouches for that server, if it isn't from one of the usual companies
    pub certificate: Option<PathBuf>,
    /// Where received files go. None is the folder for downloads.
    pub folder: Option<PathBuf>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Docker {
    /// Offer the running containers in the sidebar.
    pub enabled: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Storage {
    /// As shown, and as in its address `s3://name/bucket/file`
    pub name: String,
    /// `https://…`. None is Amazon.
    pub endpoint: Option<String>,
    /// `auto` for Cloudflare R2
    pub region: String,
    /// For a key that may only see this one bucket
    pub bucket: Option<String>,
    /// Take the key from this part of `~/.aws/credentials`, instead of from the system's password store.
    pub profile: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct OwnCommand {
    pub name: String,
    /// A line for the shell. `"$@"` are the selected files, and it starts in their folder.
    pub run: String,
    pub keys: Option<String>,
    /// Show what it writes, while it runs.
    pub show: bool,
}

impl Settings {
    pub fn is_read_only(&self, place: &crate::Source) -> bool {
        self.read_only.iter().any(|p| p.source.same_machine(place))
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    #[default]
    System,
    Light,
    Dark,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ThemeSettings {
    pub mode: Mode,
    pub light: String,
    pub dark: String,
    /// Changes single colours in every theme, by name.
    pub colors: BTreeMap<String, String>,
    /// Lets what's behind the window shine through.
    pub see_through: bool,
}

impl Default for ThemeSettings {
    fn default() -> Self {
        Self {
            mode: Mode::System,
            light: "Yonder Day".into(),
            dark: "Yonder Night".into(),
            colors: BTreeMap::new(),
            see_through: false,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Density {
    Compact,
    #[default]
    Normal,
    Roomy,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Motion {
    Off,
    Quick,
    #[default]
    Normal,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Look {
    /// None is the system's own font.
    pub font: Option<String>,
    pub mono_font: Option<String>,
    pub font_size: f32,
    pub density: Density,
    pub radius: f32,
    pub motion: Motion,
    /// Icons in the colour of their kind, or all in the text's colour.
    pub colorful_icons: bool,
    /// The whole path below the files
    pub path_bar: bool,
    /// Keys next to what they do, while Cmd or Ctrl is held
    pub key_hints: bool,
    pub tiles: Tiles,
}

impl Default for Look {
    fn default() -> Self {
        Self {
            font: None,
            mono_font: None,
            font_size: 13.0,
            density: Density::Normal,
            radius: 7.0,
            motion: Motion::Normal,
            colorful_icons: true,
            path_bar: true,
            key_hints: true,
            tiles: Tiles::Medium,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Files {
    pub show_hidden: bool,
    pub folders_first: bool,
    pub relative_dates: bool,
    pub confirm_trash: bool,
    /// Measure folders in the list. Off by default, because it reads the whole tree.
    pub folder_sizes: bool,
    pub thumbnails: bool,
    pub reopen_tabs: bool,
    /// Ask before copying very much at once, in case it was a slip of the finger.
    pub ask_before_large: bool,
    /// What counts as very much: more files and folders than this,
    pub large_items: u32,
    /// or more gigabytes, where they have to be written anew.
    pub large_gb: u32,
    /// Show which files Git finds changed, new or ignored.
    pub git: bool,
}

impl Default for Files {
    fn default() -> Self {
        Self {
            show_hidden: false,
            folders_first: true,
            relative_dates: true,
            confirm_trash: false,
            folder_sizes: false,
            thumbnails: true,
            reopen_tabs: true,
            ask_before_large: true,
            large_items: 10_000,
            large_gb: 10,
            git: true,
        }
    }
}

/// What Yonder keeps in mind about the folders of this computer, to know their sizes and find files at once
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Indexing {
    pub enabled: bool,
    pub folders: Vec<PathBuf>,
    /// Not looked into at all: names such as `*.tmp`, or whole paths
    pub leave_out: Vec<String>,
    /// Only measured. What is in them isn't found by name.
    pub only_sizes: Vec<String>,
}

impl Default for Indexing {
    fn default() -> Self {
        let quiet =
            [".git", "node_modules", "target", ".venv", "__pycache__", ".cache", "Caches", "DerivedData", ".Trash"];
        Self {
            enabled: false,
            folders: vec!["~".into()],
            leave_out: Vec::new(),
            only_sizes: quiet.map(String::from).to_vec(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Ssh {
    /// Read the servers in the SSH configuration and offer them in the sidebar.
    pub enabled: bool,
    pub config: Option<PathBuf>,
    /// Copies use the connection that is already open.
    pub reuse: bool,
    /// How often to look for changes in an open folder on a server. 0 is never.
    pub refresh_seconds: u32,
}

impl Default for Ssh {
    fn default() -> Self {
        Self { enabled: false, config: None, reuse: true, refresh_seconds: 10 }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Limits {
    pub folders_mb: u32,
    pub thumbnails_mb: u32,
    pub server_files_mb: u32,
    /// Copies of server files are removed after this many days without use.
    pub server_files_days: u32,
}

impl Default for Limits {
    fn default() -> Self {
        Self { folders_mb: 64, thumbnails_mb: 256, server_files_mb: 1024, server_files_days: 7 }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Apps {
    /// None is the system's usual terminal.
    pub terminal: Option<String>,
    /// None is the app the system would use.
    pub editor: Option<String>,
    /// Texts, pictures and films open in Yonder's own editors.
    pub edit_here: bool,
}

impl Default for Apps {
    fn default() -> Self {
        Self { terminal: None, editor: None, edit_here: true }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Layout {
    #[default]
    List,
    Grid,
    /// A small picture with two lines beside it
    Cards,
    /// Only names, in as many columns as it takes
    Compact,
    /// A list whose folders open where they are
    Tree,
    /// The folders above on the left, and what is under the cursor on the right
    Columns,
    /// One file large, and all of them in a row below it
    Gallery,
}

impl Layout {
    pub const ALL: [Self; 7] =
        [Self::List, Self::Grid, Self::Cards, Self::Compact, Self::Tree, Self::Columns, Self::Gallery];
}

/// How large the pictures of a grid are
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Tiles {
    Small,
    #[default]
    Medium,
    Large,
    Huge,
}

impl Tiles {
    pub const ALL: [Self; 4] = [Self::Small, Self::Medium, Self::Large, Self::Huge];

    pub fn scale(self) -> f32 {
        match self {
            Self::Small => 0.78,
            Self::Medium => 1.,
            Self::Large => 1.5,
            Self::Huge => 2.2,
        }
    }

    /// The next larger or smaller one, if there is one
    pub fn step(self, by: isize) -> Self {
        let at = Self::ALL.iter().position(|t| *t == self).unwrap_or(1);
        Self::ALL[at.saturating_add_signed(by).min(Self::ALL.len() - 1)]
    }
}

/// A folder together with how to look at it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct View {
    pub name: String,
    pub place: Location,
    #[serde(default)]
    pub layout: Layout,
    #[serde(default)]
    pub sort: Sort,
    #[serde(default)]
    pub filter: String,
    #[serde(default)]
    pub hidden: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Places {
    pub favourites: Vec<Location>,
    pub views: Vec<View>,
}

impl Places {
    /// The folders most people have, if they are there.
    pub fn usual() -> Self {
        let usual = [
            Some(home()),
            dirs::desktop_dir(),
            dirs::document_dir(),
            dirs::download_dir(),
            dirs::picture_dir(),
            Some(home().join("dev")),
        ];
        let inside = |p: &PathBuf| replaced_home().is_none_or(|h| p.starts_with(h));
        let mut places = Self::default();
        for path in usual.into_iter().flatten().filter(|p| inside(p) && p.is_dir()) {
            places.favourites.push(Location::local(path));
        }
        places
    }
}

/// What to bring back at the next start.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    pub window: Option<[f32; 4]>,
    pub tabs: Vec<View>,
    pub active: usize,
    pub sidebar: Option<f32>,
    pub sidebar_hidden: bool,
    /// Parts of the sidebar and groups of servers that are closed
    pub folded: Vec<String>,
    /// Where the person put servers in the overview, if not where they were
    pub overview: BTreeMap<String, [f32; 2]>,
    pub recent: Vec<Location>,
    /// The first question, about access and new versions, was answered.
    pub welcomed: bool,
    /// The Mac gave access to the whole disk the last time Yonder looked.
    pub had_disk_access: bool,
    /// When Yonder last asked for a new version, and which one it has told about
    pub looked_for_updates: i64,
    pub told_about: String,
    /// Copies that were cut off and can go on
    pub unfinished: Vec<Unfinished>,
}

/// A copy that broke off. Parts of large files are still where they were going.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Unfinished {
    pub moving: bool,
    pub items: Vec<Location>,
    pub into: Location,
    /// Where each item goes, as far as that was decided
    #[serde(default)]
    pub targets: Vec<(Location, Location)>,
    /// Files that are incomplete
    #[serde(default)]
    pub parts: Vec<Location>,
    /// Without the folders that a tool can make again
    #[serde(default)]
    pub without_made: bool,
}

impl State {
    pub fn visited(&mut self, place: &Location) {
        self.recent.retain(|p| p != place);
        self.recent.insert(0, place.clone());
        self.recent.truncate(60);
    }
}

pub const SETTINGS: &str = "settings.json";
pub const PLACES: &str = "places.json";
pub const STATE: &str = "state.json";
pub const TAGS: &str = "tags.json";

/// None if there is no such file yet. A file that can't be read is an error, so that nobody saves over it.
pub fn load<T: DeserializeOwned>(name: &str) -> io::Result<Option<T>> {
    let path = config_dir().join(name);
    match std::fs::read_to_string(&path) {
        Ok(text) => crate::jsonc::parse(&text)
            .map(Some)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("{}: {e}", path.display()))),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(io::Error::new(e.kind(), format!("{}: {e}", path.display()))),
    }
}

pub fn save<T: Serialize>(name: &str, value: &T) -> io::Result<()> {
    write_whole(&config_dir().join(name), serde_json::to_string_pretty(value)?.as_bytes())
}

/// Writes a file so that it is either the old or the new one, even if the power fails.
pub fn write_whole(path: &Path, data: &[u8]) -> io::Result<()> {
    use std::io::Write;
    // Follow a link, so that settings kept in a dotfiles folder stay there.
    let path = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let dir = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    std::fs::create_dir_all(dir)?;
    let part = dir.join(format!(".{}.{}.part", path.file_name().unwrap_or_default().display(), std::process::id()));
    let mut file = std::fs::File::create(&part)?;
    file.write_all(data)?;
    file.sync_all()?;
    drop(file);
    std::fs::rename(&part, &path).inspect_err(|_| _ = std::fs::remove_file(&part))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_fill_in_what_is_missing() {
        let s: Settings = crate::jsonc::parse("{ // mine\n \"ssh\": {\"enabled\": true}, \"later\": 1, }").unwrap();
        assert!(s.ssh.enabled && s.ssh.reuse && s.files.folders_first);
        assert!(!Settings::default().ssh.enabled, "servers are only read once someone turns that on");
        let text = serde_json::to_string(&s).unwrap();
        assert_eq!(crate::jsonc::parse::<Settings>(&text).unwrap(), s);
    }

    #[test]
    fn the_documentation_shows_the_usual_values() {
        let page = include_str!("../../../docs/settings.md");
        let block = page.split("```jsonc").nth(1).unwrap().split("```").next().unwrap();
        let shown: serde_json::Value = crate::jsonc::parse(block).unwrap();
        assert_eq!(shown, serde_json::to_value(Settings::default()).unwrap());
    }

    #[test]
    fn views_read_back() {
        let view = View {
            name: "Big logs".into(),
            place: Location::new(crate::Source::ssh("harbor"), "/var/log"),
            layout: Layout::Grid,
            sort: Sort::default().by(crate::sort::SortKey::Size),
            filter: "ext:log size:>1mb".into(),
            hidden: true,
        };
        let text = serde_json::to_string(&view).unwrap();
        assert!(text.contains("ssh://harbor/var/log"));
        assert_eq!(serde_json::from_str::<View>(&text).unwrap(), view);
        let short: View = serde_json::from_str(r#"{"name":"x","place":"/tmp"}"#).unwrap();
        assert_eq!(short.sort, Sort::default());
    }

    #[test]
    fn whole_files_and_links() {
        let dir = tempfile::tempdir().unwrap();
        let (real, link) = (dir.path().join("real.json"), dir.path().join("link.json"));
        write_whole(&real, b"1").unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&real, &link).unwrap();
            write_whole(&link, b"2").unwrap();
            assert!(std::fs::symlink_metadata(&link).unwrap().is_symlink());
            assert_eq!(std::fs::read(&real).unwrap(), b"2");
        }
        let _ = link;
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), if cfg!(unix) { 2 } else { 1 });
    }

    #[test]
    fn recent_places_come_once() {
        let mut state = State::default();
        for path in ["/a", "/b", "/a"] {
            state.visited(&Location::local(path));
        }
        assert_eq!(state.recent, [Location::local("/a"), Location::local("/b")]);
    }
}

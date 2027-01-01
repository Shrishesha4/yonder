//! Colours. Yonder's own themes and VS Code's use the same file format, so any VS Code theme works here.

use serde::Deserialize;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

/// Red, green, blue and opacity, one byte each.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub struct Color(pub u32);

impl Color {
    pub const fn rgb(hex: u32) -> Self {
        Color(hex << 8 | 0xff)
    }

    /// `#rgb`, `#rgba`, `#rrggbb` or `#rrggbbaa`
    pub fn parse(text: &str) -> Option<Self> {
        let hex = text.trim().strip_prefix('#')?;
        if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let long = match hex.len() {
            3 | 4 => hex.chars().flat_map(|c| [c, c]).collect(),
            6 | 8 => hex.to_string(),
            _ => return None,
        };
        let value = u32::from_str_radix(&long, 16).ok()?;
        Some(if long.len() == 6 { Color::rgb(value) } else { Color(value) })
    }

    fn parts(self) -> [f32; 4] {
        self.0.to_be_bytes().map(|b| b as f32 / 255.0)
    }

    fn from_parts(p: [f32; 4]) -> Self {
        Color(u32::from_be_bytes(p.map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8)))
    }

    pub fn alpha(self, alpha: f32) -> Self {
        let [r, g, b, _] = self.parts();
        Self::from_parts([r, g, b, alpha])
    }

    /// `amount` of `other` mixed into this colour
    pub fn mix(self, other: Color, amount: f32) -> Self {
        let (a, b) = (self.parts(), other.parts());
        Self::from_parts(std::array::from_fn(|i| a[i] + (b[i] - a[i]) * amount))
    }

    /// How it looks on top of `back`, without see-through parts
    pub fn over(self, back: Color) -> Self {
        let alpha = self.parts()[3];
        back.mix(self.alpha(1.0), alpha).alpha(1.0)
    }

    fn luminance(self) -> f32 {
        let [r, g, b, _] = self.parts().map(|v| if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) });
        0.2126 * r + 0.7152 * g + 0.0722 * b
    }

    /// From 1, the same, to 21, black on white. Text needs about 4.5.
    pub fn contrast(self, other: Color) -> f32 {
        let (a, b) = (self.luminance(), other.luminance());
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    pub fn is_dark(self) -> bool {
        self.luminance() < 0.18
    }

    /// Moves it towards black or white until it can be read on `back`.
    pub fn readable_on(self, back: Color, contrast: f32) -> Self {
        let edge = if back.is_dark() { Color::rgb(0xffffff) } else { Color::rgb(0x000000) };
        (0..=10).map(|i| self.mix(edge, i as f32 / 10.0)).find(|c| c.contrast(back) >= contrast).unwrap_or(edge)
    }
}

impl std::fmt::Display for Color {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.0 & 0xff {
            0xff => write!(f, "#{:06x}", self.0 >> 8),
            _ => write!(f, "#{:08x}", self.0),
        }
    }
}

macro_rules! colors {
    ($($name:ident: $what:literal,)*) => {
        /// Every colour in the window.
        #[derive(Clone, Copy, Debug, PartialEq, Default)]
        pub struct Colors { $(pub $name: Color,)* }

        impl Colors {
            /// The names people can use in the settings, and what they are for.
            pub const NAMES: &[(&str, &str)] = &[$((stringify!($name), $what),)*];

            pub fn get(&self, name: &str) -> Option<Color> {
                match name { $(stringify!($name) => Some(self.$name),)* _ => None }
            }

            pub fn set(&mut self, name: &str, color: Color) -> bool {
                match name { $(stringify!($name) => self.$name = color,)* _ => return false }
                true
            }
        }
    };
}

colors! {
    accent: "Focus, switches and progress",
    on_accent: "Text on the accent",
    background: "Behind the files",
    sidebar: "Behind the sidebar",
    bar: "Behind tabs and tools",
    raised: "Menus and dialogs",
    field: "Behind text fields",
    border: "Lines between areas",
    text: "Names",
    muted: "Dates, sizes and labels",
    selection: "The selected file",
    on_selection: "Text on the selected file",
    selection_idle: "The selected file in the other half",
    hover: "Under the pointer",
    danger: "Errors and deleting",
    warning: "Warnings and administrator mode",
    success: "Finished work",
    remote: "Servers",
    folder: "Folders",
    image: "Pictures",
    media: "Video and sound",
    code: "Code",
    data: "Data",
    document: "Documents",
    archive: "Archives",
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct Rule {
    pub scope: String,
    pub color: Option<Color>,
    pub bold: bool,
    pub italic: bool,
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct Theme {
    pub name: String,
    pub dark: bool,
    pub colors: Colors,
    /// Text in previews
    pub code_text: Color,
    pub rules: Vec<Rule>,
}

/// A theme that can be chosen.
#[derive(Clone, Debug, PartialEq)]
pub struct Choice {
    pub name: String,
    pub dark: bool,
    /// Where it comes from, such as "Yonder", "VS Code" or an extension's name
    pub from: String,
    pub file: File,
}

#[derive(Clone, Debug, PartialEq)]
pub enum File {
    BuiltIn(&'static str),
    Path(PathBuf),
}

const BUILT_IN: [(&str, bool, &str); 5] = [
    ("Yonder Night", true, include_str!("../themes/yonder-night.json")),
    ("Yonder Day", false, include_str!("../themes/yonder-day.json")),
    ("Yonder Dusk", true, include_str!("../themes/yonder-dusk.json")),
    ("Yonder Paper", false, include_str!("../themes/yonder-paper.json")),
    ("Yonder Contrast", true, include_str!("../themes/yonder-contrast.json")),
];

impl Choice {
    pub fn load(&self) -> io::Result<Theme> {
        let mut raw = Raw::default();
        match &self.file {
            File::BuiltIn(text) => raw.add(text)?,
            File::Path(path) => raw.add_file(path, 0)?,
        }
        Ok(raw.theme(&self.name, self.dark))
    }
}

/// Yonder's themes, those added here, and those of the editors on this computer.
pub fn all() -> Vec<Choice> {
    let mut found: Vec<Choice> = BUILT_IN
        .iter()
        .map(|&(name, dark, text)| Choice { name: name.into(), dark, from: "Yonder".into(), file: File::BuiltIn(text) })
        .collect();
    let home = crate::config::home();
    let folders = [
        (themes_dir(), "Added"),
        (home.join(".vscode/extensions"), "VS Code"),
        (home.join(".vscode-insiders/extensions"), "VS Code Insiders"),
        (home.join(".vscode-oss/extensions"), "VSCodium"),
        (home.join(".cursor/extensions"), "Cursor"),
        (home.join(".windsurf/extensions"), "Windsurf"),
    ];
    for (folder, from) in folders {
        let mut some = Vec::new();
        for e in std::fs::read_dir(folder).into_iter().flatten().flatten() {
            let path = e.path();
            if path.is_dir() {
                some.extend(in_extension(&path, from));
            } else if path.extension().is_some_and(|x| x == "json") && from == "Added" {
                some.extend(single(&path));
            }
        }
        some.sort_by_key(|a| a.name.to_lowercase());
        for choice in some {
            if !found.iter().any(|c| c.name == choice.name) {
                found.push(choice);
            }
        }
    }
    found
}

pub fn themes_dir() -> PathBuf {
    crate::config::config_dir().join("themes")
}

fn single(path: &Path) -> Option<Choice> {
    let value: Value = crate::jsonc::parse(&std::fs::read_to_string(path).ok()?).ok()?;
    let name =
        value["name"].as_str().map(Into::into).or_else(|| Some(path.file_stem()?.to_string_lossy().into_owned()))?;
    let dark = match value["type"].as_str() {
        Some(kind) => !matches!(kind, "light" | "hcLight"),
        None => value["colors"]["editor.background"].as_str().and_then(Color::parse).is_none_or(Color::is_dark),
    };
    Some(Choice { name, dark, from: "Added".into(), file: File::Path(path.into()) })
}

#[derive(Deserialize, Default)]
struct Package {
    #[serde(default)]
    contributes: Contributes,
    #[serde(default)]
    name: String,
    #[serde(default)]
    publisher: String,
}

#[derive(Deserialize, Default)]
struct Contributes {
    #[serde(default)]
    themes: Vec<Contributed>,
}

#[derive(Deserialize)]
struct Contributed {
    label: Option<String>,
    id: Option<String>,
    #[serde(rename = "uiTheme")]
    ui: Option<String>,
    path: String,
}

impl Contributed {
    /// Its name, which can be a word that is explained in another file
    fn name(&self, words: &HashMap<String, Value>) -> Option<String> {
        let label = self.label.as_ref().or(self.id.as_ref())?;
        match label.strip_prefix('%').and_then(|l| l.strip_suffix('%')) {
            Some(key) => Some(words.get(key)?.as_str()?.to_string()),
            None => Some(label.clone()),
        }
    }

    fn dark(&self) -> bool {
        !matches!(self.ui.as_deref(), Some("vs" | "hc-light"))
    }
}

fn in_extension(dir: &Path, from: &str) -> Vec<Choice> {
    let read = |name: &str| std::fs::read_to_string(dir.join(name)).ok();
    // Most extensions have no themes. Don't take them apart to find out.
    let Some(text) = read("package.json").filter(|t| t.contains("\"themes\"")) else { return Vec::new() };
    let Ok(package) = crate::jsonc::parse::<Package>(&text) else { return Vec::new() };
    let words: HashMap<String, Value> =
        read("package.nls.json").and_then(|t| crate::jsonc::parse(&t).ok()).unwrap_or_default();
    let choice = |t: &Contributed| {
        let path = inside(dir, &t.path)?;
        let (name, dark) = (t.name(&words)?, t.dark());
        path.is_file().then(|| Choice { name, dark, from: from.into(), file: File::Path(path) })
    };
    package.contributes.themes.iter().filter_map(choice).collect()
}

/// A path from an extension, which must stay inside that extension.
fn inside(dir: &Path, path: &str) -> Option<PathBuf> {
    use std::path::Component;
    let mut out = dir.to_path_buf();
    for part in Path::new(path).components() {
        match part {
            Component::CurDir => {}
            Component::Normal(part) => out.push(part),
            _ => return None,
        }
    }
    Some(out)
}

/// The contents of a theme file, with those it builds on.
#[derive(Default)]
struct Raw {
    colors: BTreeMap<String, Color>,
    rules: Vec<Rule>,
}

impl Raw {
    fn add_file(&mut self, path: &Path, depth: usize) -> io::Result<()> {
        let bad = |e: serde_json::Error| io::Error::new(io::ErrorKind::InvalidData, format!("{}: {e}", path.display()));
        let text = std::fs::read_to_string(path)?;
        let value: Value = crate::jsonc::parse(&text).map_err(bad)?;
        if let Some(base) = value["include"].as_str()
            && depth < 8
            && let Some(dir) = path.parent()
        {
            self.add_file(&dir.join(base), depth + 1)?;
        }
        self.add_value(&value);
        Ok(())
    }

    /// The same for files that `read` gives
    fn add_with(&mut self, read: &dyn Fn(&str) -> io::Result<Vec<u8>>, path: &Path, depth: usize) -> io::Result<()> {
        let data = read(&path.to_string_lossy().replace('\\', "/"))?;
        let value: Value = crate::jsonc::parse(&String::from_utf8_lossy(&data))?;
        if let Some(base) = value["include"].as_str()
            && depth < 4
            && let Some(base) = path.parent().and_then(|dir| inside(dir, base))
        {
            self.add_with(read, &base, depth + 1)?;
        }
        self.add_value(&value);
        Ok(())
    }

    fn add(&mut self, text: &str) -> io::Result<()> {
        self.add_value(&crate::jsonc::parse(text)?);
        Ok(())
    }

    fn add_value(&mut self, value: &Value) {
        for (key, color) in value["colors"].as_object().into_iter().flatten() {
            if let Some(color) = color.as_str().and_then(Color::parse) {
                self.colors.insert(key.clone(), color);
            }
        }
        for rule in value["tokenColors"].as_array().into_iter().flatten() {
            let scope = match &rule["scope"] {
                Value::String(s) => s.clone(),
                Value::Array(list) => list.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(","),
                _ => String::new(),
            };
            let settings = &rule["settings"];
            let style = settings["fontStyle"].as_str().unwrap_or("");
            self.rules.push(Rule {
                scope,
                color: settings["foreground"].as_str().and_then(Color::parse),
                bold: style.contains("bold"),
                italic: style.contains("italic"),
            });
        }
    }

    /// Fills in every colour the window needs. Themes often leave some out, or pick ones that can't be read here.
    fn theme(&self, name: &str, dark: bool) -> Theme {
        let any = |keys: &[&str]| keys.iter().find_map(|k| self.colors.get(*k).copied());
        let (white, black) = (Color::rgb(0xffffff), Color::rgb(0x000000));
        let background = any(&["editor.background"]).unwrap_or(Color::rgb(if dark { 0x1e1e1e } else { 0xffffff }));
        let background = background.alpha(1.0);
        let solid = |c: Color| c.over(background);
        let edge = if dark { white } else { black };
        let text =
            any(&["foreground", "editor.foreground", "sideBar.foreground"]).unwrap_or(background.mix(edge, 0.85));
        let text = solid(text).readable_on(background, 7.0);
        let sidebar = any(&["sideBar.background", "activityBar.background"]).map_or(background.mix(edge, 0.03), solid);
        let bar = any(&["editorGroupHeader.tabsBackground", "titleBar.activeBackground"]).map_or(sidebar, solid);
        let raised =
            any(&["menu.background", "quickInput.background", "editorWidget.background", "dropdown.background"])
                .map_or(background.mix(edge, 0.05), solid);
        let accent = any(&[
            "yonder.accent",
            "button.background",
            "focusBorder",
            "activityBarBadge.background",
            "textLink.foreground",
        ])
        .map_or(Color::rgb(0x3d8bfd), solid);
        // An accent that can't be told from the background is no use.
        let accent = match accent.contrast(background) < 2.0 {
            true => any(&["textLink.foreground", "activityBarBadge.background", "editorCursor.foreground"])
                .map_or(accent, solid)
                .readable_on(background, 2.5),
            false => accent,
        };
        let border = any(&[
            "yonder.border",
            "sideBar.border",
            "panel.border",
            "editorGroup.border",
            "contrastBorder",
            "widget.border",
        ])
        .filter(|c| c.0 & 0xff > 0x10)
        .unwrap_or(background.mix(edge, 0.12));
        let selection = any(&["list.activeSelectionBackground", "list.focusBackground", "editor.selectionBackground"])
            .map_or(background.mix(accent, 0.35), solid);
        let selection = if selection == background { background.mix(accent, 0.35) } else { selection };
        let on_selection = any(&["list.activeSelectionForeground"]).map_or(text, solid).readable_on(selection, 4.5);
        let kind = |keys: &[&str], fallback: u32| {
            any(keys).map_or(Color::rgb(fallback), solid).readable_on(background, 3.0).readable_on(sidebar, 3.0)
        };
        let muted = any(&["yonder.muted", "descriptionForeground", "sideBar.foreground", "tab.inactiveForeground"])
            .map_or(background.mix(text, 0.65), solid);
        let muted = if muted == text { background.mix(text, 0.65) } else { muted };
        let colors = Colors {
            accent,
            on_accent: any(&["button.foreground"]).map_or(white, solid).readable_on(accent, 4.0),
            background,
            sidebar,
            bar,
            raised,
            field: any(&["input.background"]).map_or(background.mix(edge, 0.05), solid),
            border,
            text,
            muted: muted.readable_on(background, 4.5).readable_on(sidebar, 4.0),
            selection,
            on_selection,
            selection_idle: any(&["list.inactiveSelectionBackground"]).map_or(background.mix(edge, 0.1), solid),
            hover: any(&["list.hoverBackground"]).unwrap_or(edge.alpha(0.06)),
            danger: kind(&["errorForeground", "editorError.foreground", "terminal.ansiRed"], 0xe5484d),
            warning: kind(&["yonder.warning", "editorWarning.foreground", "terminal.ansiYellow"], 0xf5a524),
            success: kind(&["yonder.success", "terminal.ansiGreen", "gitDecoration.addedResourceForeground"], 0x30a46c),
            remote: kind(&["yonder.remote", "terminal.ansiBlue", "textLink.foreground"], 0x5b9dff),
            folder: kind(&["yonder.folder", "symbolIcon.folderForeground", "terminal.ansiBlue"], 0x5b9dff),
            image: kind(&["yonder.image", "terminal.ansiMagenta"], 0xb583ff),
            media: kind(&["yonder.media", "terminal.ansiRed"], 0xf0708a),
            code: kind(&["yonder.code", "terminal.ansiGreen"], 0x4cc38a),
            data: kind(&["yonder.data", "terminal.ansiYellow"], 0xd9a520),
            document: kind(&["yonder.document", "terminal.ansiCyan"], 0x45b8c9),
            archive: kind(&["yonder.archive", "terminal.ansiBrightYellow", "terminal.ansiYellow"], 0xc98a4b),
        };
        let code_text = any(&["editor.foreground", "foreground"]).map_or(text, solid).readable_on(background, 4.5);
        Theme { name: name.into(), dark, colors, code_text, rules: self.rules.clone() }
    }
}

/// Changes single colours, as the settings say. Unknown names and colours are left out.
pub fn with_changes(mut theme: Theme, changes: &BTreeMap<String, String>) -> Theme {
    for (name, color) in changes {
        if let Some(color) = Color::parse(color) {
            theme.colors.set(name, color);
        }
    }
    theme
}

/// A theme extension in the open registry that VSCodium and others use.
#[derive(Clone, Debug, Deserialize)]
pub struct Online {
    pub namespace: String,
    pub name: String,
    pub version: String,
    #[serde(default, rename = "displayName")]
    pub title: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default, rename = "downloadCount")]
    pub downloads: u64,
    #[serde(default)]
    files: BTreeMap<String, String>,
}

/// One of the themes in an extension that isn't here yet
#[derive(Clone, Debug)]
pub struct Preview {
    pub name: String,
    pub dark: bool,
    pub theme: Theme,
}

/// Themes to show of one extension. Some have dozens.
const PREVIEWS: usize = 6;

const REGISTRY: &str = "https://open-vsx.org";

pub(crate) fn fetch(url: &str, limit: u64) -> io::Result<Vec<u8>> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .https_only(true)
        .timeout_global(Some(std::time::Duration::from_secs(30)))
        .user_agent("yonder")
        .build()
        .into();
    let mut answer = agent.get(url).call().map_err(|e| {
        let host = url.split('/').nth(2).unwrap_or(url);
        io::Error::other(format!("{host}: {e}"))
    })?;
    answer.body_mut().with_config().limit(limit).read_to_vec().map_err(io::Error::other)
}

/// Looks for themes on open-vsx.org. Only when somebody opens that page.
pub fn search_online(text: &str) -> io::Result<Vec<Online>> {
    #[derive(Deserialize)]
    struct Answer {
        #[serde(default)]
        extensions: Vec<Online>,
    }
    let query: String = text
        .bytes()
        .map(|b| if b.is_ascii_alphanumeric() { (b as char).to_string() } else { format!("%{b:02X}") })
        .collect();
    let sort = if text.trim().is_empty() { "downloadCount" } else { "relevance" };
    let url = format!("{REGISTRY}/api/-/search?category=Themes&size=40&sortOrder=desc&sortBy={sort}&query={query}");
    Ok(serde_json::from_slice::<Answer>(&fetch(&url, 8 << 20)?)?.extensions)
}

impl Online {
    pub fn install(&self) -> io::Result<Vec<Choice>> {
        let url = self.files.get("download").ok_or(io::ErrorKind::NotFound)?;
        if !url.starts_with(REGISTRY) {
            return Err(io::Error::other("The registry pointed somewhere else"));
        }
        install(&fetch(url, 64 << 20)?)
    }

    pub fn id(&self) -> String {
        format!("{}.{}", self.namespace, self.name)
    }

    /// How its themes look. Reads only the files with the colours, and keeps none of them.
    pub fn previews(&self) -> io::Result<Vec<Preview>> {
        let plain = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_alphanumeric() || "-._".contains(c));
        if ![&self.namespace, &self.name, &self.version].into_iter().all(|s| plain(s)) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let top = format!("{REGISTRY}/vscode/unpkg/{}/{}/{}/extension", self.namespace, self.name, self.version);
        previews(&|path| fetch(&format!("{top}/{}", escaped(path)), 4 << 20))
    }

    /// For the tour, which never asks the registry
    pub fn made_up(namespace: &str, name: &str, title: &str, downloads: u64) -> Self {
        Self {
            namespace: namespace.into(),
            name: name.into(),
            version: "1.0.0".into(),
            title: Some(title.into()),
            description: None,
            downloads,
            files: BTreeMap::new(),
        }
    }
}

/// A path for an address. Slashes stay.
fn escaped(path: &str) -> String {
    let keep = |b: u8| b.is_ascii_alphanumeric() || b"-._~/".contains(&b);
    path.bytes().map(|b| if keep(b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

/// The first themes of an extension, of which `read` gives the files.
fn previews(read: &dyn Fn(&str) -> io::Result<Vec<u8>>) -> io::Result<Vec<Preview>> {
    let text = |path: &str| read(path).map(|d| String::from_utf8_lossy(&d).into_owned());
    let package: Package = crate::jsonc::parse(&text("package.json")?)?;
    let themes = &package.contributes.themes;
    if themes.is_empty() {
        return Err(io::Error::new(io::ErrorKind::Unsupported, "This extension has no colour themes"));
    }
    let coded = |t: &Contributed| t.label.as_ref().is_some_and(|l| l.starts_with('%'));
    let words: HashMap<String, Value> = match themes.iter().any(coded) {
        true => text("package.nls.json").ok().and_then(|t| crate::jsonc::parse(&t).ok()).unwrap_or_default(),
        false => HashMap::new(),
    };
    let mut out = Vec::new();
    for one in themes.iter().take(PREVIEWS) {
        let Some(name) = one.name(&words) else { continue };
        let Some(path) = inside(Path::new(""), &one.path) else { continue };
        let mut raw = Raw::default();
        // Some are written in other formats, such as TextMate's. They get no picture.
        if raw.add_with(read, &path, 0).is_ok() && !raw.colors.is_empty() {
            let theme = raw.theme(&name, one.dark());
            out.push(Preview { name, dark: one.dark(), theme });
        }
    }
    Ok(out)
}

/// Takes the themes out of a `.vsix` file. Nothing else in it is unpacked, and nothing is ever run.
pub fn install(vsix: &[u8]) -> io::Result<Vec<Choice>> {
    let bad = |e: zip::result::ZipError| io::Error::new(io::ErrorKind::InvalidData, format!("Not an extension: {e}"));
    let mut archive = zip::ZipArchive::new(io::Cursor::new(vsix)).map_err(bad)?;
    let mut read = |name: &str| -> io::Result<Vec<u8>> {
        let mut data = Vec::new();
        archive.by_name(name).map_err(bad)?.take(8 << 20).read_to_end(&mut data)?;
        Ok(data)
    };
    let package_text = read("extension/package.json")?;
    let package: Package = crate::jsonc::parse(&String::from_utf8_lossy(&package_text))?;
    if package.contributes.themes.is_empty() {
        return Err(io::Error::other("This extension has no colour themes"));
    }
    let name = format!("{}.{}", package.publisher, package.name);
    if name.len() > 200 || !name.chars().all(|c| c.is_alphanumeric() || "-._".contains(c)) || name.starts_with('.') {
        return Err(io::Error::other("The extension's name can't be used as a folder"));
    }
    let dir = themes_dir().join(&name);
    let mut files = vec![("package.json".to_string(), package_text)];
    for extra in ["package.nls.json", "LICENSE", "LICENSE.txt", "LICENSE.md"] {
        if let Ok(data) = read(&format!("extension/{extra}")) {
            files.push((extra.into(), data));
        }
    }
    let mut todo: Vec<String> = package.contributes.themes.iter().map(|t| t.path.clone()).collect();
    while let Some(path) = todo.pop() {
        let Some(clean) = inside(Path::new(""), &path).map(|p| p.to_string_lossy().replace('\\', "/")) else {
            continue;
        };
        if files.len() > 200 || files.iter().any(|(f, _)| *f == clean) {
            continue;
        }
        let Ok(data) = read(&format!("extension/{clean}")) else { continue };
        if let Ok(value) = crate::jsonc::parse::<Value>(&String::from_utf8_lossy(&data))
            && let Some(base) = value["include"].as_str()
        {
            let folder = clean.rsplit_once('/').map_or("", |(f, _)| f);
            todo.push(format!("{folder}/{base}").replace("/./", "/").trim_start_matches('/').to_string());
        }
        files.push((clean, data));
    }
    for (path, data) in files {
        let path = inside(&dir, &path).ok_or(io::ErrorKind::InvalidData)?;
        crate::config::write_whole(&path, &data)?;
    }
    Ok(in_extension(&dir, "Added"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colours() {
        assert_eq!(Color::parse("#fff"), Some(Color::rgb(0xffffff)));
        assert_eq!(Color::parse("#12345678"), Some(Color(0x12345678)));
        assert_eq!(Color::parse("#1234567"), None);
        assert_eq!(Color::parse("#+12345"), None);
        assert_eq!(Color::rgb(0x102030).to_string(), "#102030");
        assert!((Color::rgb(0).contrast(Color::rgb(0xffffff)) - 21.0).abs() < 0.1);
        assert_eq!(Color(0xffffff80).over(Color::rgb(0)), Color::rgb(0x808080));
    }

    /// Everything that is read must be readable, in every theme that comes with Yonder.
    #[test]
    fn built_in_themes_are_readable() {
        for choice in all().iter().filter(|c| c.from == "Yonder") {
            let t = choice.load().unwrap();
            let c = &t.colors;
            assert_eq!(c.background.is_dark(), choice.dark, "{}", t.name);
            assert!(t.rules.len() > 5, "{}", t.name);
            for (what, front, back, least) in [
                ("text", c.text, c.background, 7.0),
                ("text on the sidebar", c.text, c.sidebar, 7.0),
                ("text on menus", c.text, c.raised, 7.0),
                ("muted", c.muted, c.background, 4.5),
                ("muted on the sidebar", c.muted, c.sidebar, 4.5),
                ("muted on menus", c.muted, c.raised, 4.0),
                ("selection", c.on_selection, c.selection, 4.5),
                ("accent", c.on_accent, c.accent, 4.5),
                ("danger", c.danger, c.raised, 3.0),
                ("folder", c.folder, c.background, 3.0),
                ("remote", c.remote, c.sidebar, 3.0),
            ] {
                let got = front.contrast(back);
                assert!(got >= least, "{}: {what} has {got:.1}, needs {least}", t.name);
            }
        }
    }

    #[test]
    fn a_bare_theme_still_works() {
        let mut raw = Raw::default();
        raw.add(r##"{"colors": {"editor.background": "#101010", "list.activeSelectionBackground": "#ffffff22", "bad": 5}}"##).unwrap();
        let t = raw.theme("Bare", true);
        assert!(t.colors.text.contrast(t.colors.background) >= 7.0);
        assert!(t.colors.on_selection.contrast(t.colors.selection) >= 4.5);
        let changed =
            with_changes(t, &BTreeMap::from([("accent".into(), "#ff0000".into()), ("nope".into(), "#fff".into())]));
        assert_eq!(changed.colors.accent, Color::rgb(0xff0000));
        assert_eq!(Colors::NAMES.len(), 25);
    }

    #[test]
    fn previews_of_an_extension() {
        let files = HashMap::from([
            (
                "package.json",
                r#"{"contributes": {"themes": [
                {"label": "%night%", "uiTheme": "vs-dark", "path": "./themes/night one.json"},
                {"label": "Day", "uiTheme": "vs", "path": "./themes/day.json"},
                {"label": "Old", "uiTheme": "vs", "path": "./themes/old.tmTheme"},
                {"label": "Thief", "uiTheme": "vs", "path": "../../secrets.json"}]}}"#,
            ),
            ("package.nls.json", r#"{"night": "Night"}"#),
            ("themes/night one.json", r##"{"include": "./base.json", "colors": {"editor.background": "#101018"}}"##),
            ("themes/base.json", r##"{"colors": {"editor.background": "#000000", "sideBar.background": "#202028"}}"##),
            ("themes/day.json", r##"{"colors": {"editor.background": "#fafafa"}}"##),
            ("themes/old.tmTheme", "<plist></plist>"),
        ]);
        let read = |path: &str| {
            files.get(path).map(|t| t.as_bytes().to_vec()).ok_or_else(|| {
                assert!(!path.contains("secrets"), "{path}");
                io::ErrorKind::NotFound.into()
            })
        };
        let found = previews(&read).unwrap();
        let names: Vec<_> = found.iter().map(|p| (p.name.as_str(), p.dark)).collect();
        assert_eq!(names, [("Night", true), ("Day", false)]);
        assert_eq!(found[0].theme.colors.background, Color::rgb(0x101018));
        assert_eq!(found[0].theme.colors.sidebar, Color::rgb(0x202028));
        assert_eq!(escaped("themes/night one.json"), "themes/night%20one.json");
    }

    #[test]
    fn extension_paths_stay_inside() {
        let dir = Path::new("/ext");
        assert_eq!(inside(dir, "./themes/a.json"), Some("/ext/themes/a.json".into()));
        assert_eq!(inside(dir, "../../etc/passwd"), None);
        assert_eq!(inside(dir, "/etc/passwd"), None);
    }

    #[test]
    fn themes_from_an_extension_folder() {
        let dir = tempfile::tempdir().unwrap();
        let write = |name: &str, text: &str| {
            let path = dir.path().join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        write(
            "package.json",
            r#"{"contributes":{"themes":[
            {"label":"%night%","uiTheme":"vs-dark","path":"./themes/n.json"},
            {"label":"Gone","uiTheme":"vs","path":"./themes/gone.json"},
            {"label":"Out","uiTheme":"vs","path":"../out.json"}]}}"#,
        );
        write("package.nls.json", r#"{"night":"Deep Night"}"#);
        write("themes/base.json", r##"{"colors":{"editor.background":"#000011","focusBorder":"#00ff00"}}"##);
        write(
            "themes/n.json",
            r##"{"include":"./base.json","colors":{"foreground":"#eeeeee",},"tokenColors":[{"scope":["comment","string"],"settings":{"foreground":"#888","fontStyle":"italic"}}]}"##,
        );
        let found = in_extension(dir.path(), "Test");
        assert_eq!(found.len(), 1);
        assert_eq!((found[0].name.as_str(), found[0].dark), ("Deep Night", true));
        let theme = found[0].load().unwrap();
        assert_eq!(theme.colors.background, Color::rgb(0x000011));
        assert_eq!(theme.colors.accent, Color::rgb(0x00ff00));
        assert_eq!((theme.rules[0].scope.as_str(), theme.rules[0].italic), ("comment,string", true));
    }
}

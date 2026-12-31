//! A folder's contents, packed tightly: one block of text for all the names, and one small record per file.

use std::ffi::OsStr;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum Kind {
    Dir,
    File,
    Link,
    Other,
}

/// What a file is for, going by its extension.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum Class {
    Folder,
    Image,
    Video,
    Audio,
    Archive,
    Code,
    Data,
    Document,
    Pdf,
    Font,
    App,
    Disk,
    Key,
    Plain,
}

pub const HIDDEN: u8 = 1;
/// A link whose target is a folder.
pub const TO_DIR: u8 = 2;
/// A link whose target is missing.
pub const BROKEN: u8 = 4;
/// Its contents are only in the cloud. Reading it would download it.
pub const CLOUD: u8 = 8;

#[derive(Clone, Copy, Debug)]
pub struct Entry {
    name_at: u32,
    name_len: u16,
    pub kind: Kind,
    pub flags: u8,
    pub mode: u32,
    pub uid: u32,
    pub gid: u32,
    pub size: u64,
    /// Seconds since 1970.
    pub modified: i64,
}

impl Entry {
    /// Whether it opens like a folder.
    pub fn is_dir(&self) -> bool {
        self.kind == Kind::Dir || (self.kind == Kind::Link && self.flags & TO_DIR != 0)
    }

    pub fn is_hidden(&self) -> bool {
        self.flags & HIDDEN != 0
    }

    pub fn is_link(&self) -> bool {
        self.kind == Kind::Link
    }
}

#[derive(Clone, Debug, Default)]
pub struct Listing {
    names: Vec<u8>,
    pub entries: Vec<Entry>,
    /// Some names are paths, because folders are opened inside this one.
    deep: bool,
}

impl Listing {
    pub fn with_capacity(entries: usize) -> Self {
        Self { names: Vec::with_capacity(entries * 20), entries: Vec::with_capacity(entries), deep: false }
    }

    /// Adds a file. A name starting with a dot counts as hidden.
    pub fn push(&mut self, name: &OsStr, kind: Kind, size: u64, modified: i64) -> &mut Entry {
        let bytes = name.as_encoded_bytes();
        let entry = Entry {
            name_at: self.names.len() as u32,
            name_len: bytes.len() as u16,
            kind,
            flags: if bytes.starts_with(b".") { HIDDEN } else { 0 },
            mode: 0,
            uid: u32::MAX,
            gid: u32::MAX,
            size,
            modified,
        };
        self.names.extend_from_slice(bytes);
        self.entries.push(entry);
        self.entries.last_mut().unwrap()
    }

    /// Adds what another listing has, under a name that can be a path.
    pub fn push_like(&mut self, path: &OsStr, like: &Entry) -> &mut Entry {
        self.deep |= path.as_encoded_bytes().contains(&b'/');
        let flags = like.flags;
        let entry = self.push(path, like.kind, like.size, like.modified);
        *entry = Entry { name_at: entry.name_at, name_len: entry.name_len, flags, ..*like };
        entry
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether some of the names are paths
    pub fn is_deep(&self) -> bool {
        self.deep
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn name_bytes(&self, index: usize) -> &[u8] {
        let e = &self.entries[index];
        &self.names[e.name_at as usize..e.name_at as usize + e.name_len as usize]
    }

    pub fn name(&self, index: usize) -> &OsStr {
        // SAFETY: `push` is the only place that writes names, and it copies whole `OsStr`s.
        unsafe { OsStr::from_encoded_bytes_unchecked(self.name_bytes(index)) }
    }

    /// The name without the folders before it
    pub fn leaf_bytes(&self, index: usize) -> &[u8] {
        let name = self.name_bytes(index);
        if !self.deep {
            return name;
        }
        &name[name.iter().rposition(|b| *b == b'/').map_or(0, |at| at + 1)..]
    }

    pub fn leaf(&self, index: usize) -> &OsStr {
        // SAFETY: as for `name`, and it is only cut after a slash.
        unsafe { OsStr::from_encoded_bytes_unchecked(self.leaf_bytes(index)) }
    }

    /// In how many opened folders it is
    pub fn depth(&self, index: usize) -> usize {
        if self.deep { self.name_bytes(index).iter().filter(|b| **b == b'/').count() } else { 0 }
    }

    pub fn class(&self, index: usize) -> Class {
        let name = self.leaf_bytes(index);
        if self.entries[index].is_dir() {
            return if name.ends_with(b".app") { Class::App } else { Class::Folder };
        }
        class_of(name)
    }

    pub fn find(&self, name: &OsStr) -> Option<usize> {
        let name = name.as_encoded_bytes();
        (0..self.len()).find(|&i| self.name_bytes(i) == name)
    }

    /// Memory it takes, for the cache's limit.
    pub fn bytes(&self) -> usize {
        self.names.capacity() + self.entries.capacity() * size_of::<Entry>() + size_of::<Self>()
    }

    /// Whether both show the same files in the same state.
    pub fn same_as(&self, other: &Listing) -> bool {
        self.names == other.names
            && self.entries.len() == other.entries.len()
            && self.entries.iter().zip(&other.entries).all(|(a, b)| {
                (a.name_at, a.kind, a.flags, a.mode, a.uid, a.gid, a.size, a.modified)
                    == (b.name_at, b.kind, b.flags, b.mode, b.uid, b.gid, b.size, b.modified)
            })
    }
}

/// The extension, without the dot. A name that only starts with a dot has none.
pub fn extension(name: &[u8]) -> &[u8] {
    match name.iter().rposition(|&b| b == b'.') {
        Some(at) if at > 0 => &name[at + 1..],
        _ => b"",
    }
}

pub fn class_of(name: &[u8]) -> Class {
    let ext = extension(name);
    if ext.len() > 12 {
        return Class::Plain;
    }
    let mut lower = [0u8; 12];
    lower[..ext.len()].copy_from_slice(ext);
    lower.make_ascii_lowercase();
    match &lower[..ext.len()] {
        b"png" | b"jpg" | b"jpeg" | b"gif" | b"webp" | b"avif" | b"heic" | b"heif" | b"svg" | b"bmp" | b"tif"
        | b"tiff" | b"ico" | b"icns" | b"psd" | b"raw" | b"cr2" | b"nef" | b"dng" | b"jxl" => Class::Image,
        b"mp4" | b"mov" | b"mkv" | b"webm" | b"avi" | b"m4v" | b"mpg" | b"mpeg" | b"wmv" | b"flv" => Class::Video,
        b"mp3" | b"wav" | b"flac" | b"m4a" | b"aac" | b"ogg" | b"opus" | b"aiff" | b"wma" | b"mid" => Class::Audio,
        b"zip" | b"tar" | b"gz" | b"tgz" | b"bz2" | b"xz" | b"zst" | b"7z" | b"rar" | b"lz4" | b"jar" | b"vsix"
        | b"whl" | b"deb" | b"rpm" => Class::Archive,
        b"rs" | b"py" | b"js" | b"mjs" | b"cjs" | b"ts" | b"tsx" | b"jsx" | b"svelte" | b"vue" | b"go" | b"c"
        | b"h" | b"cc" | b"cpp" | b"hpp" | b"swift" | b"kt" | b"java" | b"dart" | b"rb" | b"php" | b"cs" | b"sh"
        | b"bash" | b"zsh" | b"fish" | b"ps1" | b"lua" | b"zig" | b"sql" | b"html" | b"htm" | b"css" | b"scss"
        | b"less" | b"ex" | b"exs" | b"hs" | b"scala" | b"pl" | b"r" | b"m" | b"mm" | b"nix" | b"tf" | b"proto"
        | b"graphql" => Class::Code,
        b"json" | b"jsonc" | b"yaml" | b"yml" | b"toml" | b"xml" | b"csv" | b"tsv" | b"ini" | b"conf" | b"cfg"
        | b"lock" | b"plist" | b"sqlite" | b"db" | b"parquet" | b"log" | b"env" | b"properties" => Class::Data,
        b"md" | b"txt" | b"rtf" | b"doc" | b"docx" | b"odt" | b"pages" | b"xls" | b"xlsx" | b"ods" | b"numbers"
        | b"ppt" | b"pptx" | b"key" | b"epub" | b"tex" | b"rst" | b"adoc" => Class::Document,
        b"pdf" => Class::Pdf,
        b"ttf" | b"otf" | b"woff" | b"woff2" | b"ttc" => Class::Font,
        b"app" | b"exe" | b"msi" | b"appimage" | b"apk" | b"ipa" | b"bin" => Class::App,
        b"dmg" | b"iso" | b"img" | b"qcow2" | b"vmdk" => Class::Disk,
        b"pem" | b"pub" | b"crt" | b"cer" | b"p12" | b"pfx" | b"gpg" | b"asc" => Class::Key,
        _ => Class::Plain,
    }
}

impl Class {
    pub fn parse(text: &str) -> Option<Class> {
        Some(match text {
            "folder" | "dir" => Class::Folder,
            "image" | "photo" | "picture" => Class::Image,
            "video" | "movie" => Class::Video,
            "audio" | "music" | "sound" => Class::Audio,
            "archive" | "zip" => Class::Archive,
            "code" => Class::Code,
            "data" => Class::Data,
            "document" | "doc" => Class::Document,
            "pdf" => Class::Pdf,
            "font" => Class::Font,
            "app" => Class::App,
            "disk" => Class::Disk,
            "key" => Class::Key,
            _ => return None,
        })
    }

    pub fn label(self) -> &'static str {
        match self {
            Class::Folder => "Folder",
            Class::Image => "Image",
            Class::Video => "Video",
            Class::Audio => "Audio",
            Class::Archive => "Archive",
            Class::Code => "Code",
            Class::Data => "Data",
            Class::Document => "Document",
            Class::Pdf => "PDF",
            Class::Font => "Font",
            Class::App => "App",
            Class::Disk => "Disk image",
            Class::Key => "Key",
            Class::Plain => "File",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_stay_small() {
        assert!(size_of::<Entry>() <= 40, "{}", size_of::<Entry>());
    }

    #[test]
    fn names_and_classes() {
        let mut l = Listing::default();
        l.push(OsStr::new("Photo.JPG"), Kind::File, 1, 0);
        l.push(OsStr::new(".env"), Kind::File, 1, 0);
        l.push(OsStr::new("src"), Kind::Dir, 0, 0);
        l.push(OsStr::new("Notes.app"), Kind::Dir, 0, 0);
        assert_eq!(l.name(0), "Photo.JPG");
        assert_eq!(l.class(0), Class::Image);
        assert!(l.entries[1].is_hidden());
        assert_eq!(extension(l.name_bytes(1)), b"");
        assert_eq!((l.class(2), l.class(3)), (Class::Folder, Class::App));
        assert_eq!(l.find(OsStr::new("src")), Some(2));
    }
}

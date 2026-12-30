//! Where a file is: on this computer or on a server, as the usual user or as the administrator.

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::ffi::{OsStr, OsString};
use std::fmt;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Source {
    Local { root: bool },
    Ssh { host: Arc<str>, root: bool },
}

impl Source {
    pub const LOCAL: Source = Source::Local { root: false };

    pub fn ssh(host: &str) -> Self {
        Source::Ssh { host: host.into(), root: false }
    }

    pub fn is_remote(&self) -> bool {
        matches!(self, Source::Ssh { .. })
    }

    /// Whether files are reached as the administrator, through sudo.
    pub fn is_root(&self) -> bool {
        matches!(self, Source::Local { root: true } | Source::Ssh { root: true, .. })
    }

    pub fn with_root(&self, root: bool) -> Self {
        match self {
            Source::Local { .. } => Source::Local { root },
            Source::Ssh { host, .. } => Source::Ssh { host: host.clone(), root },
        }
    }

    pub fn host(&self) -> Option<&str> {
        match self {
            Source::Ssh { host, .. } => Some(host),
            Source::Local { .. } => None,
        }
    }

    /// Whether both reach the same disk, whoever is asking.
    pub fn same_machine(&self, other: &Source) -> bool {
        self.host() == other.host()
    }

    pub fn label(&self) -> String {
        match self {
            Source::Local { .. } => "This computer".into(),
            Source::Ssh { host, .. } => host.to_string(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Location {
    pub source: Source,
    pub path: PathBuf,
}

impl Location {
    pub fn new(source: Source, path: impl Into<PathBuf>) -> Self {
        Self { source, path: path.into() }
    }

    pub fn local(path: impl Into<PathBuf>) -> Self {
        Self::new(Source::LOCAL, path)
    }

    pub fn join(&self, name: &OsStr) -> Self {
        Self { source: self.source.clone(), path: join(&self.source, &self.path, name) }
    }

    pub fn parent(&self) -> Option<Self> {
        // Above `~`, which a server hasn't looked up yet, nothing is known.
        let parent = self.path.parent().filter(|p| !p.as_os_str().is_empty())?;
        Some(Self { source: self.source.clone(), path: parent.to_path_buf() })
    }

    pub fn name(&self) -> String {
        match self.path.file_name() {
            Some(name) if !self.source.is_remote() || name != "~" => name.to_string_lossy().into_owned(),
            _ if self.source.is_remote() => self.source.label(),
            _ => self.path.to_string_lossy().into_owned(),
        }
    }

    /// Whether `self` is `other` or lies inside it, on the same machine.
    pub fn is_inside(&self, other: &Location) -> bool {
        self.source.same_machine(&other.source) && self.path.starts_with(&other.path)
    }

    /// Reads what [`Display`](fmt::Display) writes, and what people type: `~/dev`, `../up`, `host:/etc`, `ssh://host/etc`.
    /// `at` is the folder relative paths start from. `is_host` says which names before a colon are servers.
    pub fn parse(text: &str, at: Option<&Location>, home: &Path, is_host: impl Fn(&str) -> bool) -> Option<Self> {
        let text = text.trim();
        if text.is_empty() {
            return None;
        }
        for (prefix, root) in [("ssh://", false), ("sftp://", false), ("sudo+ssh://", true)] {
            if let Some(rest) = text.strip_prefix(prefix) {
                let (host, path) = match rest.find('/') {
                    Some(at) => (&rest[..at], &rest[at..]),
                    None => (rest, ""),
                };
                return valid_host(host)
                    .then(|| Self::new(Source::Ssh { host: host.into(), root }, clean_remote(path)));
            }
        }
        if let Some(path) = text.strip_prefix("sudo://") {
            return Some(Self::new(Source::Local { root: true }, clean(Path::new(path))));
        }
        if let Some(path) = text.strip_prefix("file://") {
            return Some(Self::local(clean(Path::new(&percent_decode(path)))));
        }
        if let Some((host, path)) = text.split_once(':')
            && is_host(host)
        {
            return Some(Self::new(Source::ssh(host), clean_remote(path)));
        }

        let source = at.map_or(Source::LOCAL, |l| l.source.clone());
        if source.is_remote() {
            let path = if text.starts_with('/') || text == "~" || text.starts_with("~/") {
                clean_remote(text)
            } else {
                clean_remote(&format!("{}/{text}", at.unwrap().path.to_string_lossy()))
            };
            return Some(Self::new(source, path));
        }
        let path = if text == "~" {
            home.to_path_buf()
        } else if let Some(rest) = text.strip_prefix("~/") {
            home.join(rest)
        } else {
            match at {
                Some(at) => at.path.join(text),
                None => home.join(text),
            }
        };
        Some(Self::new(source, clean(&path)))
    }
}

impl fmt::Display for Location {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let path = self.path.to_string_lossy();
        match &self.source {
            Source::Local { root: false } => write!(f, "{path}"),
            Source::Local { root: true } => write!(f, "sudo://{path}"),
            Source::Ssh { host, root } => {
                let scheme = if *root { "sudo+ssh" } else { "ssh" };
                let slash = if path.starts_with('/') { "" } else { "/" };
                write!(f, "{scheme}://{host}{slash}{path}")
            }
        }
    }
}

impl Serialize for Location {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Location {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let text = String::deserialize(d)?;
        let home = crate::config::home();
        Location::parse(&text, None, &home, |_| false).ok_or_else(|| serde::de::Error::custom("not a place"))
    }
}

/// A server's name goes on ssh's command line, so it must never look like an option or hold anything odd.
pub fn valid_host(host: &str) -> bool {
    !host.is_empty()
        && host.len() < 256
        && !host.starts_with('-')
        && host.chars().all(|c| c.is_alphanumeric() || "-._@:[]%+".contains(c))
}

/// Servers use `/`, whatever this computer uses.
pub fn join(source: &Source, dir: &Path, name: &OsStr) -> PathBuf {
    if !source.is_remote() {
        return dir.join(name);
    }
    let mut path = OsString::from(dir);
    if !path.as_encoded_bytes().ends_with(b"/") {
        path.push("/");
    }
    path.push(name);
    path.into()
}

/// Removes `.` and `..` by their text, as a person who types them expects.
fn clean(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            part => out.push(part),
        }
    }
    out
}

/// `~` stays in front, for the server to fill in. Everything else starts at `/`.
fn clean_remote(path: &str) -> PathBuf {
    if path.is_empty() || path == "~" || path == "~/" || path == "/~" {
        return PathBuf::from("~");
    }
    let (start, rest) = match path.strip_prefix("~/").or_else(|| path.strip_prefix("/~/")) {
        Some(rest) => ("~", rest),
        None => ("", path),
    };
    let mut parts: Vec<&str> = Vec::new();
    for part in rest.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            part => parts.push(part),
        }
    }
    if parts.is_empty() {
        return PathBuf::from(if start.is_empty() { "/" } else { start });
    }
    PathBuf::from(format!("{start}/{}", parts.join("/")))
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = (bytes[i] == b'%')
            .then(|| bytes.get(i + 1..i + 3))
            .flatten()
            .and_then(|h| std::str::from_utf8(h).ok())
            .and_then(|h| u8::from_str_radix(h, 16).ok());
        match hex {
            Some(byte) => {
                out.push(byte);
                i += 3;
            }
            None => {
                out.push(bytes[i]);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str, at: Option<&Location>) -> Option<Location> {
        Location::parse(text, at, Path::new("/home/ada"), |h| h == "harbor")
    }

    #[test]
    fn typed_places() {
        assert_eq!(parse("~/dev", None), Some(Location::local("/home/ada/dev")));
        assert_eq!(parse("/a/./b/../c", None), Some(Location::local("/a/c")));
        let at = Location::local("/srv/www");
        assert_eq!(parse("../logs", Some(&at)), Some(Location::local("/srv/logs")));
        assert_eq!(parse("harbor:/etc", None), Some(Location::new(Source::ssh("harbor"), "/etc")));
        assert_eq!(parse("harbor:", None), Some(Location::new(Source::ssh("harbor"), "~")));
        // Not a server, so it's a file name with a colon in it.
        assert_eq!(parse("notes: draft", Some(&at)), Some(Location::local("/srv/www/notes: draft")));
        let far = Location::new(Source::ssh("harbor"), "/var/log");
        assert_eq!(parse("../www", Some(&far)), Some(Location::new(Source::ssh("harbor"), "/var/www")));
        assert_eq!(parse("~/x", Some(&far)), Some(Location::new(Source::ssh("harbor"), "~/x")));
        assert_eq!(parse("file:///a%20b", None), Some(Location::local("/a b")));
    }

    #[test]
    fn written_places_read_back() {
        for place in [
            Location::local("/a b/c"),
            Location::new(Source::Local { root: true }, "/etc"),
            Location::new(Source::ssh("harbor"), "/var/log"),
            Location::new(Source::ssh("harbor"), "~"),
            Location::new(Source::Ssh { host: "ada@harbor".into(), root: true }, "/etc/x"),
        ] {
            assert_eq!(parse(&place.to_string(), None), Some(place));
        }
    }

    #[test]
    fn hosts_cannot_be_options() {
        assert!(valid_host("ada@harbor.example"));
        for bad in ["-oProxyCommand=x", "", "a b", "a;b", "a$(b)", "a\nb"] {
            assert!(!valid_host(bad), "{bad:?}");
        }
        assert_eq!(parse("ssh://-oProxyCommand=x/etc", None), None);
    }

    #[test]
    fn inside() {
        let a = Location::local("/a/b");
        assert!(Location::local("/a/b/c").is_inside(&a));
        assert!(a.is_inside(&a));
        assert!(!Location::local("/a/bc").is_inside(&a));
        assert!(!Location::new(Source::ssh("harbor"), "/a/b/c").is_inside(&a));
    }
}

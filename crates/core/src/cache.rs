//! What Yonder keeps to be quick, how much that is, and how to get rid of it. Also other programs' well-known caches.

use crate::entry::{Kind, Listing};
use crate::fs::Fs;
use crate::local::Local;
use crate::ops::Progress;
use crate::place::Location;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

/// Folders seen lately, so that going back shows them at once. The longest unused go first when it gets full.
pub struct Folders {
    limit: usize,
    bytes: usize,
    turn: u64,
    kept: HashMap<Location, (Arc<Listing>, u64)>,
    pub hits: u64,
    pub misses: u64,
}

impl Folders {
    pub fn new(limit: usize) -> Self {
        Self { limit, bytes: 0, turn: 0, kept: HashMap::new(), hits: 0, misses: 0 }
    }

    pub fn get(&mut self, place: &Location) -> Option<Arc<Listing>> {
        self.turn += 1;
        match self.kept.get_mut(place) {
            Some((listing, turn)) => {
                *turn = self.turn;
                self.hits += 1;
                Some(listing.clone())
            }
            None => {
                self.misses += 1;
                None
            }
        }
    }

    pub fn put(&mut self, place: Location, listing: Arc<Listing>) {
        self.turn += 1;
        self.bytes += listing.bytes();
        if let Some((old, _)) = self.kept.insert(place, (listing, self.turn)) {
            self.bytes -= old.bytes();
        }
        self.trim();
    }

    pub fn set_limit(&mut self, limit: usize) {
        self.limit = limit;
        self.trim();
    }

    fn trim(&mut self) {
        while self.bytes > self.limit {
            let Some(oldest) = self.kept.iter().min_by_key(|(_, (_, turn))| *turn).map(|(p, _)| p.clone()) else {
                return;
            };
            if let Some((listing, _)) = self.kept.remove(&oldest) {
                self.bytes -= listing.bytes();
            }
        }
    }

    pub fn clear(&mut self) {
        self.kept.clear();
        self.bytes = 0;
    }

    /// Forgets what belongs to a server, for when its connection ends.
    pub fn forget(&mut self, gone: impl Fn(&Location) -> bool) {
        self.kept.retain(|place, (listing, _)| {
            let keep = !gone(place);
            if !keep {
                self.bytes -= listing.bytes();
            }
            keep
        });
    }

    /// Bytes and folders
    pub fn used(&self) -> (usize, usize) {
        (self.bytes, self.kept.len())
    }
}

/// A folder of files that can be made again: thumbnails, or copies of server files.
#[derive(Clone, Debug)]
pub struct Shelf {
    pub dir: PathBuf,
}

impl Shelf {
    pub fn new(name: &str) -> Self {
        Self { dir: crate::config::cache_dir().join(name) }
    }

    /// Bytes and files
    pub fn used(&self) -> (u64, usize) {
        let files = self.files();
        (files.iter().map(|f| f.1).sum(), files.len())
    }

    /// Path, size and last use of every file
    fn files(&self) -> Vec<(PathBuf, u64, SystemTime)> {
        let mut found = Vec::new();
        let mut todo = vec![self.dir.clone()];
        while let Some(dir) = todo.pop() {
            for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
                match e.metadata() {
                    Ok(m) if m.is_dir() => todo.push(e.path()),
                    Ok(m) => found.push((e.path(), m.len(), m.modified().unwrap_or(SystemTime::UNIX_EPOCH))),
                    Err(_) => {}
                }
            }
        }
        found
    }

    /// Removes files older than `age`, then the oldest until the rest fits. Leaves the paths in `keep` alone.
    pub fn trim(&self, limit: u64, age: Option<Duration>, keep: &[PathBuf]) -> u64 {
        let mut files = self.files();
        files.sort_by_key(|f| f.2);
        let mut total: u64 = files.iter().map(|f| f.1).sum();
        let mut freed = 0;
        let now = SystemTime::now();
        for (path, size, used) in files {
            let old = age.is_some_and(|age| now.duration_since(used).is_ok_and(|d| d > age));
            if (total > limit || old) && !keep.contains(&path) && std::fs::remove_file(&path).is_ok() {
                total -= size;
                freed += size;
                // A server file has a folder to itself. This fails, as it should, if something else is in there.
                if let Some(dir) = path.parent().filter(|d| *d != self.dir) {
                    let _ = std::fs::remove_dir(dir);
                }
            }
        }
        freed
    }

    pub fn clear(&self, keep: &[PathBuf]) -> u64 {
        self.trim(0, Some(Duration::ZERO), keep)
    }

    /// A stable file name for something that is known by these parts.
    pub fn key(parts: &[&dyn DynHash]) -> String {
        // Two different starting values give 128 bits, so two things never share a name in practice.
        let mut out = String::new();
        for seed in [0u64, 0x9e37_79b9_7f4a_7c15] {
            let mut hasher = std::hash::DefaultHasher::new();
            seed.hash(&mut hasher);
            for part in parts {
                part.feed(&mut hasher);
            }
            out += &format!("{:016x}", hasher.finish());
        }
        out
    }
}

pub trait DynHash {
    fn feed(&self, hasher: &mut std::hash::DefaultHasher);
}

impl<T: Hash> DynHash for T {
    fn feed(&self, hasher: &mut std::hash::DefaultHasher) {
        self.hash(hasher);
    }
}

/// A cache of another program that it fills again by itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Known {
    pub name: String,
    pub path: PathBuf,
    /// What emptying it costs
    pub note: &'static str,
}

/// Well-known caches on this computer. Only folders whose whole purpose is to be thrown away.
pub fn known() -> Vec<Known> {
    let home = crate::config::home();
    let mut found = Vec::new();
    let mut add = |name: &str, path: PathBuf, note: &'static str| {
        let real = std::fs::symlink_metadata(&path).is_ok_and(|m| m.is_dir());
        if real && !found.iter().any(|k: &Known| k.path == path || path.starts_with(&k.path)) {
            found.push(Known { name: name.into(), path, note });
        }
    };
    const AGAIN: &str = "Downloaded again when needed";
    const BUILT: &str = "Built again when needed";
    for (name, path, note) in [
        ("npm", ".npm/_cacache", AGAIN),
        ("Bun", ".bun/install/cache", AGAIN),
        ("Cargo downloads", ".cargo/registry/cache", AGAIN),
        ("Cargo sources", ".cargo/registry/src", AGAIN),
        ("Gradle", ".gradle/caches", AGAIN),
        ("Xcode builds", "Library/Developer/Xcode/DerivedData", BUILT),
    ] {
        add(name, home.join(path), note);
    }
    // In these folders, every program has one of its own.
    let mut shared = vec![home.join(".cache")];
    if cfg!(target_os = "macos") {
        shared.push(home.join("Library/Caches"));
    }
    if cfg!(windows)
        && let Some(local) = dirs::data_local_dir()
    {
        add("Temporary files", local.join("Temp"), "Programs that are open may keep some");
        add("npm", local.join("npm-cache"), AGAIN);
        add("pip", local.join("pip/Cache"), AGAIN);
        add("Yarn", local.join("Yarn/Cache"), AGAIN);
    }
    let own = crate::config::cache_dir();
    for dir in shared {
        for e in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            let system = name.starts_with("com.apple.") || name.starts_with('.') || name == "CloudKit";
            if !system && e.path() != own {
                add(&name, e.path(), "Its program makes it again");
            }
        }
    }
    found
}

/// Empties a cache from [`known`], and keeps its folder. Refuses anything else.
pub fn empty(cache: &Known, progress: &Progress) -> io::Result<Vec<(PathBuf, io::Error)>> {
    if !known().contains(cache) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "Not a cache Yonder knows"));
    }
    empty_folder(&cache.path, progress)
}

fn empty_folder(dir: &Path, progress: &Progress) -> io::Result<Vec<(PathBuf, io::Error)>> {
    let listing = Local.list(dir)?;
    let mut problems = Vec::new();
    for i in 0..listing.len() {
        let path = dir.join(listing.name(i));
        match crate::ops::delete(&Local, &path, progress) {
            Ok(more) => problems.extend(more),
            Err(e) if crate::fs::is_stopped(&e) => return Err(e),
            Err(e) => problems.push((path, e)),
        }
    }
    Ok(problems)
}

/// Whether a file on this computer can be read without starting a download.
pub fn is_here(kind: Kind, flags: u8) -> bool {
    kind == Kind::File && flags & crate::entry::CLOUD == 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;

    fn listing(names: usize) -> Arc<Listing> {
        let mut l = Listing::default();
        for i in 0..names {
            l.push(OsStr::new(&format!("file {i}")), Kind::File, 1, 1);
        }
        Arc::new(l)
    }

    #[test]
    fn folders_stay_within_their_limit() {
        let one = listing(100).bytes();
        let mut folders = Folders::new(one * 2 + one / 2);
        let at = |n: usize| Location::local(format!("/{n}"));
        folders.put(at(1), listing(100));
        folders.put(at(2), listing(100));
        assert!(folders.get(&at(1)).is_some());
        folders.put(at(3), listing(100));
        assert!(folders.get(&at(2)).is_none(), "the longest unused goes first");
        assert!(folders.get(&at(1)).is_some() && folders.get(&at(3)).is_some());
        folders.put(at(1), listing(100));
        assert_eq!(folders.used(), (one * 2, 2));
        folders.forget(|p| *p == at(1));
        assert_eq!(folders.used(), (one, 1));
        folders.clear();
        assert_eq!(folders.used(), (0, 0));
    }

    #[test]
    fn shelves_drop_the_oldest() {
        let dir = tempfile::tempdir().unwrap();
        let shelf = Shelf { dir: dir.path().into() };
        assert_eq!(shelf.clear(&[]), 0);
        for (i, name) in ["old", "mid/file", "new"].iter().enumerate() {
            let path = dir.path().join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, vec![0; 100]).unwrap();
            Local.set_modified(&path, crate::text::now() - 1000 + i as i64 * 100).unwrap();
        }
        assert_eq!(shelf.used(), (300, 3));
        assert_eq!(shelf.trim(200, None, &[]), 100);
        assert!(!dir.path().join("old").exists());
        assert_eq!(shelf.trim(1000, Some(Duration::from_secs(850)), &[dir.path().join("mid/file")]), 0);
        assert_eq!(shelf.trim(1000, Some(Duration::from_secs(850)), &[]), 100);
        assert!(!dir.path().join("mid").exists());
        assert_eq!(shelf.clear(&[dir.path().join("new")]), 0);
        assert_eq!(shelf.clear(&[]), 100);
        assert!(dir.path().exists());
    }

    #[test]
    fn keys_differ() {
        assert_ne!(Shelf::key(&[&"a", &1]), Shelf::key(&[&"a", &2]));
        assert_eq!(Shelf::key(&[&"a", &1]), Shelf::key(&[&"a", &1]));
        assert_eq!(Shelf::key(&[&"a"]).len(), 32);
    }

    #[test]
    fn only_known_caches_are_emptied() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("precious"), "p").unwrap();
        let fake = Known { name: "x".into(), path: dir.path().into(), note: "" };
        assert!(empty(&fake, &Progress::default()).is_err());
        assert!(dir.path().join("precious").exists());

        std::fs::create_dir_all(dir.path().join("sub/deep")).unwrap();
        let other = tempfile::tempdir().unwrap();
        std::fs::write(other.path().join("precious"), "p").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(other.path(), dir.path().join("sub/link")).unwrap();
        assert!(empty_folder(dir.path(), &Progress::default()).unwrap().is_empty());
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
        assert!(other.path().join("precious").exists());
    }
}

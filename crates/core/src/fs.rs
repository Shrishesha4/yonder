//! What Yonder needs from a file system. This computer, a server and administrator mode all offer the same.

use crate::entry::{Kind, Listing};
use crate::place::Source;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Meta {
    pub kind: Kind,
    pub size: u64,
    pub modified: i64,
    pub mode: u32,
    pub uid: u32,
    pub gid: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Space {
    pub total: u64,
    pub free: u64,
}

/// Bytes done, and whether to stop. Shared between the work and whoever watches it.
#[derive(Default)]
pub struct Ticker {
    pub bytes: AtomicU64,
    pub stop: AtomicBool,
}

impl Ticker {
    /// Counts bytes, and fails if the work was stopped.
    pub fn add(&self, bytes: u64) -> io::Result<()> {
        self.bytes.fetch_add(bytes, Relaxed);
        self.check()
    }

    pub fn check(&self) -> io::Result<()> {
        if self.stop.load(Relaxed) { Err(stopped()) } else { Ok(()) }
    }
}

#[derive(Debug)]
struct Stopped;

impl std::fmt::Display for Stopped {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Stopped")
    }
}

impl std::error::Error for Stopped {}

/// Not `ErrorKind::Interrupted`: the standard library answers that one by trying again.
pub fn stopped() -> io::Error {
    io::Error::other(Stopped)
}

pub fn is_stopped(error: &io::Error) -> bool {
    error.get_ref().is_some_and(|e| e.is::<Stopped>())
}

/// Not let in, or not allowed to, with the place that said so.
#[derive(Debug)]
struct Refused {
    source: Source,
    text: String,
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.text)
    }
}

impl std::error::Error for Refused {}

/// Notes on a refusal which place it came from. Leaves other errors as they are.
pub fn from_place(e: io::Error, source: &Source) -> io::Error {
    if e.kind() != io::ErrorKind::PermissionDenied || refused_by(&e).is_some() {
        return e;
    }
    io::Error::new(e.kind(), Refused { source: source.clone(), text: e.to_string() })
}

/// The place where the person has too few rights for something, if that is what went wrong. This computer's own errors
/// come straight from the system, which numbers them.
pub fn refused_by(e: &io::Error) -> Option<Source> {
    if e.kind() != io::ErrorKind::PermissionDenied {
        return None;
    }
    match e.get_ref().and_then(|e| e.downcast_ref::<Refused>()) {
        Some(refused) => Some(refused.source.clone()),
        None => e.raw_os_error().map(|_| Source::LOCAL),
    }
}

/// The same error in other words.
pub fn reworded(e: io::Error, text: String) -> io::Error {
    match refused_by(&e) {
        Some(source) => io::Error::new(e.kind(), Refused { source, text }),
        None => io::Error::new(e.kind(), text),
    }
}

/// Whether macOS keeps Yonder out of a folder of the person's own. An administrator's rights don't change that, only a
/// switch in the system's settings does.
pub fn is_private(e: &io::Error, path: &Path) -> bool {
    cfg!(target_os = "macos")
        && e.raw_os_error() == Some(1)
        && (path.starts_with(crate::config::home()) || path.starts_with("/Volumes"))
}

/// An error in words, without the number.
pub fn plain(e: &io::Error, path: &Path) -> String {
    use io::ErrorKind::*;
    match e.kind() {
        PermissionDenied if is_private(e, path) => {
            "macOS doesn't let Yonder in here. You can allow it in System Settings, under Privacy & Security, Full Disk Access.".into()
        }
        PermissionDenied if e.raw_os_error().is_some() => "You don't have permission to do that".into(),
        NotFound if e.raw_os_error().is_some() => "That isn't there (any more)".into(),
        AlreadyExists if e.raw_os_error().is_some() => "Something with that name is already there".into(),
        _ => {
            let text = e.to_string();
            text.split(" (os error").next().unwrap_or(&text).to_string()
        }
    }
}

/// Takes a file's contents in order. Nothing counts as written until `finish` says so.
pub trait Sink: Send {
    fn write(&mut self, data: &[u8]) -> io::Result<()>;
    /// Waits until everything has arrived, and fails if anything didn't.
    fn finish(self: Box<Self>) -> io::Result<()>;
}

pub trait Fs: Send + Sync {
    fn source(&self) -> &Source;
    fn home(&self) -> PathBuf;
    /// Turns `~` into the home folder.
    fn resolve(&self, path: &Path) -> PathBuf {
        match path.strip_prefix("~") {
            Ok(rest) if rest.as_os_str().is_empty() => self.home(),
            Ok(rest) => crate::place::join(self.source(), &self.home(), rest.as_os_str()),
            Err(_) => path.to_path_buf(),
        }
    }

    fn list(&self, dir: &Path) -> io::Result<Listing>;
    fn stat(&self, path: &Path, follow: bool) -> io::Result<Meta>;
    fn read_link(&self, path: &Path) -> io::Result<PathBuf>;
    fn canonical(&self, path: &Path) -> io::Result<PathBuf>;
    fn space(&self, path: &Path) -> io::Result<Space>;

    /// Up to `len` bytes from `at`. Fewer only at the end of the file.
    fn read_range(&self, path: &Path, at: u64, len: usize) -> io::Result<Vec<u8>>;
    /// Reads on from `at` to the end.
    fn reader_at(&self, path: &Path, at: u64) -> io::Result<Box<dyn Read + Send>>;
    fn reader(&self, path: &Path) -> io::Result<Box<dyn Read + Send>> {
        self.reader_at(path, 0)
    }

    /// Fails if `path` exists.
    fn make_dir(&self, path: &Path) -> io::Result<()>;
    /// Makes a new file. Fails if `path` exists.
    fn writer(&self, path: &Path, mode: u32) -> io::Result<Box<dyn Sink>>;
    /// Writes into a file that is there, from its start, and keeps nothing of what was in it.
    fn overwrite(&self, path: &Path) -> io::Result<Box<dyn Sink>>;
    /// Goes on writing a file that is there, from `at`. What was in it after that is dropped.
    fn append(&self, _path: &Path, _at: u64) -> io::Result<Box<dyn Sink>> {
        Err(io::ErrorKind::Unsupported.into())
    }
    fn make_link(&self, target: &Path, link: &Path) -> io::Result<()>;
    /// Without `replace`, fails if `to` exists, and never overwrites it.
    fn rename(&self, from: &Path, to: &Path, replace: bool) -> io::Result<()>;
    fn remove_file(&self, path: &Path) -> io::Result<()>;
    /// Removes many files, and tells how each one went. A server gets them all at once.
    fn remove_files(&self, paths: &[PathBuf], each: &mut dyn FnMut(&Path, io::Result<()>)) {
        for path in paths {
            each(path, self.remove_file(path));
        }
    }
    /// Removes an empty folder.
    fn remove_dir(&self, path: &Path) -> io::Result<()>;
    fn set_mode(&self, path: &Path, mode: u32) -> io::Result<()>;
    fn set_modified(&self, path: &Path, modified: i64) -> io::Result<()>;

    /// Copies one file to a new path without moving its bytes through Yonder, if this file system can.
    fn copy_file(&self, _from: &Path, _to: &Path, _ticker: &Ticker) -> Option<io::Result<()>> {
        None
    }

    /// The names behind an owner and a group.
    fn owner(&self, uid: u32, gid: u32) -> (String, String) {
        (uid.to_string(), gid.to_string())
    }

    /// The last measured time for one question and its answer. None on this computer.
    fn latency(&self) -> Option<std::time::Duration> {
        None
    }

    /// Why the connection is gone, if it is.
    fn lost(&self) -> Option<String> {
        None
    }

    /// Whether the person said that nothing may be changed here.
    fn read_only(&self) -> bool {
        false
    }

    /// How many files to work on at once.
    fn parallel(&self) -> usize {
        8
    }

    fn exists(&self, path: &Path) -> bool {
        self.stat(path, false).is_ok()
    }
}

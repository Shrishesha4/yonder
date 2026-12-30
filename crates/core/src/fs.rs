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

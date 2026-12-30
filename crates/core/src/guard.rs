//! Keeps servers that are set to read-only from being changed, whatever part of Yonder tries to. Also notes on every
//! refusal which place it came from, so that Yonder can offer to do the same as administrator there.
//!
//! Every file system that isn't on this computer's own disks is reached through this. So a new feature can't forget it.

use crate::entry::Listing;
use crate::fs::{Fs, Meta, Sink, Space, Ticker, from_place};
use crate::place::Source;
use parking_lot::RwLock;
use std::collections::HashSet;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// The places where nothing may be changed. Administrator mode doesn't get around it.
#[derive(Clone, Default)]
pub struct Locks(Arc<RwLock<HashSet<Source>>>);

impl Locks {
    pub fn set(&self, sources: impl IntoIterator<Item = Source>) {
        *self.0.write() = sources.into_iter().map(|s| s.with_root(false)).collect();
    }

    pub fn has(&self, source: &Source) -> bool {
        self.0.read().contains(&source.with_root(false))
    }

    pub fn check(&self, source: &Source) -> io::Result<()> {
        if self.has(source) { Err(refused(source)) } else { Ok(()) }
    }
}

pub fn refused(source: &Source) -> io::Error {
    let text = format!("{} is set to read-only in Yonder, so nothing was changed there", source.label());
    io::Error::new(io::ErrorKind::ReadOnlyFilesystem, text)
}

pub struct Guarded {
    pub inner: Arc<dyn Fs>,
    pub locks: Locks,
}

impl Guarded {
    fn open(&self) -> io::Result<&dyn Fs> {
        // Looked up each time, so that it counts at once, also for work that is under way.
        self.locks.check(self.inner.source())?;
        Ok(&*self.inner)
    }

    fn told<T>(&self, result: io::Result<T>) -> io::Result<T> {
        result.map_err(|e| from_place(e, self.inner.source()))
    }
}

/// Some places only refuse once somebody starts to read.
struct GuardedReader {
    inner: Box<dyn Read + Send>,
    source: Source,
}

impl Read for GuardedReader {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.inner.read(buffer).map_err(|e| from_place(e, &self.source))
    }
}

/// Checks again with every piece of a file.
struct GuardedSink {
    inner: Box<dyn Sink>,
    source: Source,
    locks: Locks,
}

impl Sink for GuardedSink {
    fn write(&mut self, data: &[u8]) -> io::Result<()> {
        self.locks.check(&self.source)?;
        self.inner.write(data).map_err(|e| from_place(e, &self.source))
    }

    fn finish(self: Box<Self>) -> io::Result<()> {
        self.locks.check(&self.source)?;
        self.inner.finish().map_err(|e| from_place(e, &self.source))
    }
}

impl Guarded {
    fn sink(&self, inner: Box<dyn Sink>) -> Box<dyn Sink> {
        Box::new(GuardedSink { inner, source: self.inner.source().clone(), locks: self.locks.clone() })
    }
}

impl Fs for Guarded {
    fn source(&self) -> &Source {
        self.inner.source()
    }

    fn home(&self) -> PathBuf {
        self.inner.home()
    }

    fn list(&self, dir: &Path) -> io::Result<Listing> {
        self.told(self.inner.list(dir))
    }

    fn stat(&self, path: &Path, follow: bool) -> io::Result<Meta> {
        self.told(self.inner.stat(path, follow))
    }

    fn read_link(&self, path: &Path) -> io::Result<PathBuf> {
        self.told(self.inner.read_link(path))
    }

    fn canonical(&self, path: &Path) -> io::Result<PathBuf> {
        self.told(self.inner.canonical(path))
    }

    fn space(&self, path: &Path) -> io::Result<Space> {
        self.told(self.inner.space(path))
    }

    fn read_range(&self, path: &Path, at: u64, len: usize) -> io::Result<Vec<u8>> {
        self.told(self.inner.read_range(path, at, len))
    }

    fn reader_at(&self, path: &Path, at: u64) -> io::Result<Box<dyn Read + Send>> {
        let inner = self.told(self.inner.reader_at(path, at))?;
        Ok(Box::new(GuardedReader { inner, source: self.inner.source().clone() }))
    }

    fn make_dir(&self, path: &Path) -> io::Result<()> {
        self.told(self.open()?.make_dir(path))
    }

    fn writer(&self, path: &Path, mode: u32) -> io::Result<Box<dyn Sink>> {
        Ok(self.sink(self.told(self.open()?.writer(path, mode))?))
    }

    fn overwrite(&self, path: &Path) -> io::Result<Box<dyn Sink>> {
        Ok(self.sink(self.told(self.open()?.overwrite(path))?))
    }

    fn append(&self, path: &Path, at: u64) -> io::Result<Box<dyn Sink>> {
        Ok(self.sink(self.told(self.open()?.append(path, at))?))
    }

    fn make_link(&self, target: &Path, link: &Path) -> io::Result<()> {
        self.told(self.open()?.make_link(target, link))
    }

    fn rename(&self, from: &Path, to: &Path, replace: bool) -> io::Result<()> {
        self.told(self.open()?.rename(from, to, replace))
    }

    fn remove_file(&self, path: &Path) -> io::Result<()> {
        self.told(self.open()?.remove_file(path))
    }

    fn remove_files(&self, paths: &[PathBuf], each: &mut dyn FnMut(&Path, io::Result<()>)) {
        match self.open() {
            Ok(fs) => fs.remove_files(paths, &mut |path, result| each(path, self.told(result))),
            Err(_) => paths.iter().for_each(|p| each(p, Err(refused(self.source())))),
        }
    }

    fn remove_dir(&self, path: &Path) -> io::Result<()> {
        self.told(self.open()?.remove_dir(path))
    }

    fn set_mode(&self, path: &Path, mode: u32) -> io::Result<()> {
        self.told(self.open()?.set_mode(path, mode))
    }

    fn set_modified(&self, path: &Path, modified: i64) -> io::Result<()> {
        self.told(self.open()?.set_modified(path, modified))
    }

    fn copy_file(&self, from: &Path, to: &Path, ticker: &Ticker) -> Option<io::Result<()>> {
        match self.open() {
            Ok(fs) => fs.copy_file(from, to, ticker).map(|result| self.told(result)),
            Err(e) => Some(Err(e)),
        }
    }

    fn owner(&self, uid: u32, gid: u32) -> (String, String) {
        self.inner.owner(uid, gid)
    }

    fn latency(&self) -> Option<std::time::Duration> {
        self.inner.latency()
    }

    fn lost(&self) -> Option<String> {
        self.inner.lost()
    }

    fn read_only(&self) -> bool {
        self.locks.has(self.inner.source())
    }

    fn parallel(&self) -> usize {
        self.inner.parallel()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::local::Local;

    /// This computer's files, passed off as a server's.
    struct Posing(Source);

    impl Fs for Posing {
        fn source(&self) -> &Source {
            &self.0
        }
        fn home(&self) -> PathBuf {
            "/".into()
        }
        fn list(&self, dir: &Path) -> io::Result<Listing> {
            Local.list(dir)
        }
        fn stat(&self, path: &Path, follow: bool) -> io::Result<Meta> {
            Local.stat(path, follow)
        }
        fn read_link(&self, path: &Path) -> io::Result<PathBuf> {
            Local.read_link(path)
        }
        fn canonical(&self, path: &Path) -> io::Result<PathBuf> {
            Local.canonical(path)
        }
        fn space(&self, path: &Path) -> io::Result<Space> {
            Local.space(path)
        }
        fn read_range(&self, path: &Path, at: u64, len: usize) -> io::Result<Vec<u8>> {
            Local.read_range(path, at, len)
        }
        fn reader_at(&self, path: &Path, at: u64) -> io::Result<Box<dyn Read + Send>> {
            Local.reader_at(path, at)
        }
        fn make_dir(&self, path: &Path) -> io::Result<()> {
            Local.make_dir(path)
        }
        fn writer(&self, path: &Path, mode: u32) -> io::Result<Box<dyn Sink>> {
            Local.writer(path, mode)
        }
        fn overwrite(&self, path: &Path) -> io::Result<Box<dyn Sink>> {
            Local.overwrite(path)
        }
        fn append(&self, path: &Path, at: u64) -> io::Result<Box<dyn Sink>> {
            Local.append(path, at)
        }
        fn make_link(&self, target: &Path, link: &Path) -> io::Result<()> {
            Local.make_link(target, link)
        }
        fn rename(&self, from: &Path, to: &Path, replace: bool) -> io::Result<()> {
            Local.rename(from, to, replace)
        }
        fn remove_file(&self, path: &Path) -> io::Result<()> {
            Local.remove_file(path)
        }
        fn remove_dir(&self, path: &Path) -> io::Result<()> {
            Local.remove_dir(path)
        }
        fn set_mode(&self, path: &Path, mode: u32) -> io::Result<()> {
            Local.set_mode(path, mode)
        }
        fn set_modified(&self, path: &Path, modified: i64) -> io::Result<()> {
            Local.set_modified(path, modified)
        }
        fn copy_file(&self, from: &Path, to: &Path, ticker: &Ticker) -> Option<io::Result<()>> {
            Local.copy_file(from, to, ticker)
        }
    }

    #[test]
    fn a_locked_server_only_gives() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b, d) = (dir.path().join("a"), dir.path().join("b"), dir.path().join("d"));
        std::fs::write(&a, "text").unwrap();
        std::fs::create_dir(&d).unwrap();
        let locks = Locks::default();
        // As the administrator too: the lock is about the server, not about who asks.
        for root in [false, true] {
            let source = Source::ssh("harbor").with_root(root);
            let fs = Guarded { inner: Arc::new(Posing(source)), locks: locks.clone() };
            locks.set([Source::ssh("harbor")]);
            assert!(fs.read_only());
            assert_eq!(fs.read_range(&a, 0, 10).unwrap(), b"text");
            assert_eq!(fs.list(dir.path()).unwrap().len(), 2);
            let ticker = Ticker::default();
            let mut tries = vec![
                fs.make_dir(&b),
                fs.writer(&b, 0o600).map(drop),
                fs.overwrite(&a).map(drop),
                fs.append(&a, 0).map(drop),
                fs.make_link(&a, &b),
                fs.rename(&a, &b, true),
                fs.remove_file(&a),
                fs.remove_dir(&d),
                fs.set_mode(&a, 0o600),
                fs.set_modified(&a, 0),
                fs.copy_file(&a, &b, &ticker).unwrap(),
            ];
            fs.remove_files(std::slice::from_ref(&a), &mut |_, result| tries.push(result));
            assert_eq!(tries.len(), 12);
            for tried in tries {
                let e = tried.unwrap_err();
                assert_eq!(e.kind(), io::ErrorKind::ReadOnlyFilesystem);
                assert!(e.to_string().contains("harbor is set to read-only"), "{e}");
            }
            assert_eq!(std::fs::read(&a).unwrap(), b"text");
            assert!(d.is_dir() && !b.exists());

            // Locking counts at once, also for a file that is being written.
            locks.set([Source::ssh("other")]);
            let mut file = fs.writer(&b, 0o600).unwrap();
            file.write(b"one").unwrap();
            locks.set([Source::ssh("harbor")]);
            assert!(file.write(b"two").is_err() && file.finish().is_err());
            std::fs::remove_file(&b).unwrap();
        }
    }
}

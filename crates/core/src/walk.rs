//! Going through whole folder trees with several threads, on this computer or a server.

use crate::entry::{Kind, Listing};
use crate::fs::Fs;
use parking_lot::{Condvar, Mutex};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};

/// Calls `visit` for every folder under `root`, and goes into the subfolders `enter` agrees to. Never follows links.
/// Folders that can't be read go to `failed`.
pub fn walk(
    fs: &dyn Fs,
    root: &Path,
    stop: &AtomicBool,
    enter: &(dyn Fn(&Path, &Listing, usize) -> bool + Sync),
    visit: &(dyn Fn(&Path, &Listing) + Sync),
    failed: &(dyn Fn(&Path, io::Error) + Sync),
) {
    struct State {
        todo: Vec<PathBuf>,
        busy: usize,
    }
    let state = Mutex::new(State { todo: vec![root.to_path_buf()], busy: 0 });
    let more = Condvar::new();
    let work = || {
        loop {
            let dir = {
                let mut s = state.lock();
                loop {
                    if stop.load(Relaxed) {
                        s.todo.clear();
                    }
                    // The newest first keeps the list short.
                    if let Some(dir) = s.todo.pop() {
                        s.busy += 1;
                        break dir;
                    }
                    if s.busy == 0 {
                        more.notify_all();
                        return;
                    }
                    more.wait(&mut s);
                }
            };
            let mut found = Vec::new();
            match fs.list(&dir) {
                Ok(listing) => {
                    visit(&dir, &listing);
                    for (i, e) in listing.entries.iter().enumerate() {
                        if e.kind == Kind::Dir && enter(&dir, &listing, i) {
                            found.push(crate::place::join(fs.source(), &dir, listing.name(i)));
                        }
                    }
                }
                Err(e) => failed(&dir, e),
            }
            let mut s = state.lock();
            s.busy -= 1;
            s.todo.append(&mut found);
            more.notify_all();
        }
    };
    std::thread::scope(|scope| {
        for _ in 1..fs.parallel() {
            scope.spawn(work);
        }
        work();
    });
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Size {
    pub bytes: u64,
    pub files: u64,
    pub dirs: u64,
    /// Folders that couldn't be read, so the real size is larger.
    pub unread: u64,
}

/// Running totals, to look at while the work goes on.
#[derive(Default)]
pub struct Counting {
    pub bytes: AtomicU64,
    pub files: AtomicU64,
    pub dirs: AtomicU64,
    pub unread: AtomicU64,
}

impl Counting {
    pub fn get(&self) -> Size {
        Size {
            bytes: self.bytes.load(Relaxed),
            files: self.files.load(Relaxed),
            dirs: self.dirs.load(Relaxed),
            unread: self.unread.load(Relaxed),
        }
    }
}

/// Adds up everything in a folder.
pub fn measure(fs: &dyn Fs, root: &Path, stop: &AtomicBool, sum: &Counting) -> Size {
    // The same files again under another name, or not files at all.
    let skip: &[&str] = match fs.source().is_remote() || cfg!(target_os = "linux") {
        true => &["/proc", "/sys", "/dev"],
        false => &["/System/Volumes", "/Volumes", "/dev"],
    };
    let enter = |dir: &Path, listing: &Listing, i: usize| {
        // One that is only in the cloud would be fetched.
        listing.entries[i].flags & crate::entry::CLOUD == 0
            && (dir.parent().is_some_and(|p| p.parent().is_some())
                || !skip.iter().any(|s| crate::place::join(fs.source(), dir, listing.name(i)) == Path::new(s)))
    };
    let visit = |_: &Path, listing: &Listing| {
        let (mut bytes, mut files, mut dirs) = (0, 0, 0);
        for e in &listing.entries {
            match e.kind {
                Kind::Dir => dirs += 1,
                Kind::Link => files += 1,
                _ => {
                    files += 1;
                    bytes += e.size;
                }
            }
        }
        sum.bytes.fetch_add(bytes, Relaxed);
        sum.files.fetch_add(files, Relaxed);
        sum.dirs.fetch_add(dirs, Relaxed);
    };
    walk(fs, root, stop, &enter, &visit, &|_, _| _ = sum.unread.fetch_add(1, Relaxed));
    sum.get()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::local::Local;

    #[test]
    fn measures_a_tree_once() {
        let dir = tempfile::tempdir().unwrap();
        for i in 0..20 {
            let sub = dir.path().join(format!("d{i}/deep/er"));
            std::fs::create_dir_all(&sub).unwrap();
            std::fs::write(sub.join("f"), vec![0; 100]).unwrap();
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink(dir.path(), dir.path().join("loop")).unwrap();
        let size = measure(&Local, dir.path(), &AtomicBool::new(false), &Counting::default());
        assert_eq!((size.bytes, size.dirs, size.unread), (2000, 60, 0));
        let stopped = measure(&Local, dir.path(), &AtomicBool::new(true), &Counting::default());
        assert_eq!(stopped, Size::default());
    }
}

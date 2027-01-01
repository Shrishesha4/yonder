//! Deletes folders for good without making anyone wait for it.
//!
//! On this computer a folder first moves out of sight in one step, and what is in it is deleted from there. If that can't
//! be done completely, or the person stops it, what is left goes back to where it was. If Yonder ends meanwhile, the rest
//! is deleted at the next start. A server deletes by itself, instead of being told about each file.

use crate::entry::Kind;
use crate::local::{self, Local};
use crate::ops::{self, Progress};
use crate::place::{Location, Source};
use crate::ssh::{Hub, Lane, quote};
use std::io::{self, BufRead};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

/// Where folders wait for their end
pub fn room() -> PathBuf {
    crate::config::cache_dir().join("deleting")
}

/// Deletes a file, or a folder with everything in it. Tells what couldn't be deleted.
pub fn delete(hub: &Hub, item: &Location, progress: &Progress) -> io::Result<Vec<(PathBuf, io::Error)>> {
    hub.locks.check(&item.source)?;
    let fs = hub.fs(&item.source, Lane::Transfer)?;
    let whole = !ops::is_protected(&item.path, &fs.home())
        && fs.stat(&item.path, false).is_ok_and(|meta| meta.kind == Kind::Dir);
    if whole {
        *progress.current.lock() = item.name();
        if item.source == Source::LOCAL {
            if let Some(aside) = Aside::put(&item.path, &room()) {
                return aside.delete(progress);
            }
        } else if hub.runs_at_once(&item.source) && delete_there(hub, item, progress)? {
            return Ok(Vec::new());
        }
    }
    // File by file, which also tells for each what is wrong with it.
    ops::delete(&*fs, &item.path, progress)
}

/// Has the server delete a folder. False if anything of it may be left.
fn delete_there(hub: &Hub, item: &Location, progress: &Progress) -> io::Result<bool> {
    let Some(path) = item.path.to_str() else { return Ok(false) };
    // Something to hear now and then, or else nobody would notice that the person wants it to stop.
    let script = format!(
        "{{ while :; do echo .; sleep 1 >/dev/null 2>&1; done; }} & p=$!; rm -rf -- {} 2>/dev/null; s=$?; kill $p; \
         echo \"end $s\"",
        quote(path)
    );
    let Ok(mut running) = hub.script(&item.source, &script) else { return Ok(false) };
    *progress.note.lock() = Some(format!("{} is deleting it", item.source.label()));
    let mut line = String::new();
    let mut good = false;
    while running.read_line(&mut line).is_ok_and(|n| n > 0) {
        good = line.trim() == "end 0";
        if line.starts_with("end") || progress.ticker.check().is_err() {
            break;
        }
        line.clear();
    }
    *progress.note.lock() = None;
    drop(running);
    progress.ticker.check()?;
    Ok(good)
}

/// A folder that is out of sight already
struct Aside {
    was: PathBuf,
    now: PathBuf,
}

impl Aside {
    /// None if it can't go there in one step, such as from another disk.
    fn put(path: &Path, room: &Path) -> Option<Self> {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        if room.starts_with(path) || path.starts_with(room) || local::is_synced(path) {
            return None;
        }
        let own = room.join(format!("{}-{}", std::process::id(), NEXT.fetch_add(1, Relaxed)));
        std::fs::create_dir_all(&own).ok()?;
        let now = own.join(path.file_name()?);
        use crate::fs::Fs;
        match Local.rename(path, &now, false) {
            Ok(()) => Some(Self { was: path.into(), now }),
            Err(_) => {
                let _ = std::fs::remove_dir(&own);
                None
            }
        }
    }

    fn delete(self, progress: &Progress) -> io::Result<Vec<(PathBuf, io::Error)>> {
        let result = ops::delete(&Local, &self.now, progress);
        let whole = matches!(&result, Ok(problems) if problems.is_empty());
        if !whole && std::fs::symlink_metadata(&self.now).is_ok() {
            self.put_back()?;
        }
        let _ = self.now.parent().map(std::fs::remove_dir);
        // They are known by the names they had, and have again.
        let named = |path: PathBuf| match path.strip_prefix(&self.now) {
            Ok(rest) if rest.as_os_str().is_empty() => self.was.clone(),
            Ok(rest) => self.was.join(rest),
            Err(_) => path,
        };
        Ok(result?.into_iter().map(|(path, e)| (named(path), e)).collect())
    }

    fn put_back(&self) -> io::Result<()> {
        use crate::fs::Fs;
        match Local.rename(&self.now, &self.was, false) {
            // Something else has its name by now.
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                Local.rename(&self.now, &ops::free_name(&Local, &self.was, true)?, false)
            }
            other => other,
        }
    }
}

/// Deletes what an earlier Yonder didn't get to.
pub fn finish(room: &Path) {
    for entry in std::fs::read_dir(room).into_iter().flatten().flatten() {
        let name = entry.file_name();
        let owner = name.to_str().and_then(|n| n.split('-').next()?.parse().ok());
        if owner.is_some_and(|pid| !is_running(pid)) {
            let _ = ops::delete(&Local, &entry.path(), &Progress::default());
        }
    }
}

#[cfg(unix)]
fn is_running(pid: i32) -> bool {
    // SAFETY: signal 0 is never sent. It only tells whether there is such a program.
    pid > 0 && (unsafe { libc::kill(pid, 0) } == 0 || io::Error::last_os_error().raw_os_error() == Some(libc::EPERM))
}

#[cfg(not(unix))]
fn is_running(pid: i32) -> bool {
    pid == std::process::id() as i32
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn sample() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let top = dir.path().canonicalize().unwrap();
        for path in ["big/a/one", "big/a/b/two", "big/three", "near"] {
            fs::create_dir_all(top.join(path).parent().unwrap()).unwrap();
            fs::write(top.join(path), "x").unwrap();
        }
        let (big, room) = (top.join("big"), top.join("room"));
        (dir, big, room)
    }

    #[test]
    fn folders_leave_at_once() {
        let (_dir, big, room) = sample();
        let aside = Aside::put(&big, &room).unwrap();
        assert!(!big.exists() && aside.now.join("a/b/two").exists());
        let progress = Progress::default();
        assert!(aside.delete(&progress).unwrap().is_empty());
        assert_eq!(progress.files.load(Relaxed), 3);
        assert_eq!(fs::read_dir(&room).unwrap().count(), 0);
        assert!(big.parent().unwrap().join("near").exists());
        // Nothing that holds the room can go into it.
        assert!(Aside::put(big.parent().unwrap(), &room).is_none());
        assert!(Aside::put(&big, &room).is_none() && fs::read_dir(&room).unwrap().count() == 0);
    }

    #[test]
    fn what_was_stopped_comes_back() {
        let (_dir, big, room) = sample();
        let progress = Progress::default();
        let aside = Aside::put(&big, &room).unwrap();
        progress.ticker.stop.store(true, Relaxed);
        assert!(crate::fs::is_stopped(&aside.delete(&progress).unwrap_err()));
        assert!(big.join("a/b/two").exists() && fs::read_dir(&room).unwrap().count() == 0);
        // And next to what took its name
        let aside = Aside::put(&big, &room).unwrap();
        fs::write(&big, "new").unwrap();
        assert!(aside.delete(&progress).is_err());
        assert!(big.is_file() && big.with_file_name("big copy").join("three").exists());
    }

    #[cfg(unix)]
    #[test]
    fn what_refuses_is_known_by_its_old_name() {
        use std::os::unix::fs::PermissionsExt;
        if unsafe { libc::geteuid() } == 0 {
            return; // Nothing refuses the administrator.
        }
        let (_dir, big, room) = sample();
        let set = |mode| fs::set_permissions(big.join("a/b"), fs::Permissions::from_mode(mode)).unwrap();
        set(0o500);
        let problems = Aside::put(&big, &room).unwrap().delete(&Progress::default()).unwrap();
        assert_eq!(problems.iter().map(|p| &p.0).collect::<Vec<_>>(), [&big.join("a/b/two")]);
        assert_eq!(problems[0].1.kind(), io::ErrorKind::PermissionDenied);
        set(0o700);
        assert!(big.join("a/b/two").exists() && !big.join("three").exists());
    }

    #[test]
    fn the_next_start_finishes_it() {
        let (_dir, big, room) = sample();
        let (gone, mine) = (room.join("999999999-0"), room.join(format!("{}-7", std::process::id())));
        for dir in [&gone, &mine] {
            fs::create_dir_all(dir.join("half/way")).unwrap();
        }
        finish(&room);
        assert!(!gone.exists() && mine.join("half/way").exists() && big.exists());
        finish(&room.join("nowhere"));
    }
}

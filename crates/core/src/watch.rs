//! Notices when an open folder on this computer changes.

use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub struct Watch {
    watcher: RecommendedWatcher,
    /// Folders being watched, as they were asked for and as the system calls them
    on: Vec<(PathBuf, PathBuf)>,
}

/// Changes come in bursts. This long after the first, they are passed on together.
const PAUSE: Duration = Duration::from_millis(120);

impl Watch {
    /// `changed` gets the folders in which something changed, from another thread.
    pub fn new(changed: impl Fn(HashSet<PathBuf>) + Send + 'static) -> notify::Result<Self> {
        let (tx, rx) = crossbeam_channel::unbounded::<notify::Result<notify::Event>>();
        let watcher = notify::recommended_watcher(move |event| _ = tx.send(event))?;
        std::thread::Builder::new().name("watch".into()).spawn(move || {
            while let Ok(first) = rx.recv() {
                std::thread::sleep(PAUSE);
                let mut dirs = HashSet::new();
                for event in std::iter::once(first).chain(rx.try_iter()).flatten() {
                    if matches!(event.kind, EventKind::Access(_)) {
                        continue;
                    }
                    for path in event.paths {
                        // The folder itself may be what changed, or something in it.
                        if let Some(parent) = path.parent() {
                            dirs.insert(parent.to_path_buf());
                        }
                        dirs.insert(path);
                    }
                }
                if !dirs.is_empty() {
                    changed(dirs);
                }
            }
        })?;
        Ok(Self { watcher, on: Vec::new() })
    }

    /// Watches exactly these folders, and none that were watched before.
    pub fn set(&mut self, dirs: &[PathBuf]) {
        let watcher = &mut self.watcher;
        self.on.retain(|(asked, real)| {
            let keep = dirs.contains(asked);
            if !keep {
                let _ = watcher.unwatch(real);
            }
            keep
        });
        for dir in dirs {
            if self.on.iter().any(|(asked, _)| asked == dir) {
                continue;
            }
            // Events carry the real path, so a folder reached through a link has to be known by both.
            let real = dir.canonicalize().unwrap_or_else(|_| dir.clone());
            if self.watcher.watch(&real, RecursiveMode::NonRecursive).is_ok() {
                self.on.push((dir.clone(), real));
            }
        }
    }

    /// Whether `dir`, one of the watched folders, is among those that changed.
    pub fn concerns(&self, dir: &Path, changed: &HashSet<PathBuf>) -> bool {
        self.on.iter().any(|(asked, real)| asked == dir && (changed.contains(real) || changed.contains(asked)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notices_changes_in_watched_folders_only() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (dir.path().join("a"), dir.path().join("b"));
        std::fs::create_dir(&a).unwrap();
        std::fs::create_dir(&b).unwrap();
        std::thread::sleep(Duration::from_millis(300)); // So that making them isn't what is noticed
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut watch = Watch::new(move |dirs| _ = tx.send(dirs)).unwrap();
        watch.set(std::slice::from_ref(&a));
        let seen = |watch: &Watch, what: &Path| {
            let end = std::time::Instant::now() + Duration::from_secs(3);
            while let Ok(dirs) = rx.recv_deadline(end) {
                if watch.concerns(what, &dirs) {
                    return true;
                }
            }
            false
        };
        std::thread::sleep(Duration::from_millis(300));
        std::fs::write(a.join("new"), "x").unwrap();
        assert!(seen(&watch, &a));
        watch.set(std::slice::from_ref(&b));
        std::fs::write(b.join("new"), "x").unwrap();
        assert!(seen(&watch, &b));
        assert!(!watch.concerns(&a, &HashSet::from([a.canonicalize().unwrap()])));
    }
}

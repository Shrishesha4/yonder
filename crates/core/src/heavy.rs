//! Looks at how much a copy would be before it starts. Two keys are pressed quickly, and a folder of a web project can
//! hold a hundred thousand files that nobody thinks of.

use crate::entry::Kind;
use crate::fs::Fs;
use crate::place::join;
use parking_lot::Mutex;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::{Duration, Instant};

/// Nobody is kept waiting for longer than this.
pub const PATIENCE: Duration = Duration::from_millis(1200);

/// Folders that a tool fills and can fill again. The second is a file that has to be in them, for names that could mean
/// something else too.
const MADE: [(&str, Option<&str>); 13] = [
    ("node_modules", None),
    ("target", Some("CACHEDIR.TAG")),
    (".venv", None),
    ("venv", Some("pyvenv.cfg")),
    ("__pycache__", None),
    (".next", None),
    (".nuxt", None),
    (".svelte-kit", None),
    (".turbo", None),
    (".gradle", None),
    (".dart_tool", None),
    ("Pods", Some("Manifest.lock")),
    ("DerivedData", None),
];

/// Whether a folder is one that a tool can make again
pub fn is_made(fs: &dyn Fs, path: &Path) -> bool {
    let Some(name) = path.file_name() else { return false };
    let found = MADE.iter().find(|(n, _)| name == *n);
    found.is_some_and(|(_, sign)| sign.is_none_or(|s| fs.exists(&join(fs.source(), path, s.as_ref()))))
}

/// How much there is to copy
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Weight {
    /// Files and folders
    pub items: u64,
    pub bytes: u64,
    /// How many of the items are in folders that a tool can make again, by the names of these. The largest comes first.
    pub made: Vec<(String, u64)>,
    /// Counting took too long, so it is even more.
    pub more: bool,
}

impl Weight {
    /// Whether it is more than someone would copy without a thought. `free` is for copies that take no room.
    pub fn is_heavy(&self, items: u64, bytes: u64, free: bool) -> bool {
        self.items > items || (!free && self.bytes > bytes)
    }
}

/// Counts what is in these files and folders, for as long as `patience` lasts.
pub fn weigh(fs: &dyn Fs, items: &[PathBuf], patience: Duration) -> Weight {
    let (sum, made) = (Mutex::new(Weight::default()), Mutex::new(HashMap::<String, u64>::new()));
    let (stop, end) = (AtomicBool::new(false), Instant::now() + patience);
    // The folders that a tool has made, so that what is below them is counted for them
    let tops: Mutex<Vec<PathBuf>> = Mutex::default();
    for item in items {
        let Ok(meta) = fs.stat(item, false) else { continue };
        sum.lock().items += 1;
        if meta.kind != Kind::Dir {
            sum.lock().bytes += meta.size;
            continue;
        }
        crate::walk::walk(
            fs,
            item,
            &stop,
            &|dir, listing, i| {
                let path = join(fs.source(), dir, listing.name(i));
                let inside = tops.lock().iter().any(|t| dir.starts_with(t));
                if !inside && is_made(fs, &path) {
                    tops.lock().push(path);
                }
                true
            },
            &|dir, listing| {
                let files = listing.entries.iter().filter(|e| e.kind == Kind::File);
                let (items, bytes) = (listing.len() as u64, files.map(|e| e.size).sum::<u64>());
                {
                    let mut sum = sum.lock();
                    (sum.items, sum.bytes) = (sum.items + items, sum.bytes + bytes);
                }
                if let Some(top) = tops.lock().iter().find(|t| dir.starts_with(t)) {
                    let name = top.file_name().unwrap_or_default().to_string_lossy().into_owned();
                    *made.lock().entry(name).or_default() += items;
                }
                if Instant::now() > end {
                    stop.store(true, Relaxed);
                }
            },
            &|_, _| {},
        );
    }
    let mut weight = sum.into_inner();
    weight.more = stop.load(Relaxed);
    weight.made = made.into_inner().into_iter().collect();
    weight.made.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    weight
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::local::Local;
    use crate::ops::{Action, Progress, Task, run};
    use crate::place::Location;
    use crate::ssh::{Hub, Options};
    use std::fs;
    use std::sync::Arc;

    fn project() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let top = dir.path().canonicalize().unwrap();
        for path in [
            "shop/src/main.js",
            "shop/node_modules/a/one.js",
            "shop/node_modules/a/node_modules/b/two.js",
            "shop/back/target/CACHEDIR.TAG",
            "shop/back/target/debug/out",
            "shop/plans/target/groups.txt",
        ] {
            fs::create_dir_all(top.join(path).parent().unwrap()).unwrap();
            fs::write(top.join(path), "12345").unwrap();
        }
        (dir, top)
    }

    #[test]
    fn counts_and_knows_what_tools_made() {
        let (_dir, top) = project();
        let weight = weigh(&Local, &[top.join("shop"), top.join("gone")], PATIENCE);
        assert_eq!((weight.items, weight.bytes, weight.more), (17, 30, false));
        assert_eq!(weight.made, [("node_modules".to_string(), 5), ("target".to_string(), 3)]);
        assert!(weight.is_heavy(16, 100, false) && !weight.is_heavy(17, 30, false));
        assert!(weight.is_heavy(100, 29, false) && !weight.is_heavy(100, 29, true));
        let hasty = weigh(&Local, &[top.join("shop")], Duration::ZERO);
        assert!(hasty.more && hasty.items < 17);
    }

    #[test]
    fn copies_without_them() {
        let (_dir, top) = project();
        let hub = Hub::new(Options::default(), Arc::new(|_| None));
        let into = top.join("to");
        fs::create_dir(&into).unwrap();
        let order = Task::new(Action::Copy, vec![Location::local(top.join("shop"))], Some(Location::local(&into)));
        let out = run(&hub, &Task { without_made: true, ..order }, &Progress::default(), &|_| None);
        assert!(out.problems.is_empty() && out.done.len() == 1);
        let there = |path: &str| into.join("shop").join(path).exists();
        assert!(there("src/main.js") && there("plans/target/groups.txt") && there("back"));
        assert!(!there("node_modules") && !there("back/target"));
    }
}

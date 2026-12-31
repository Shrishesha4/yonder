//! Finding files by a few letters of their path, in a whole tree, while it is still being read.

use crate::entry::Listing;
use crate::fs::Fs;
use crate::index::Index;
use nucleo::pattern::{CaseMatching, Normalization};
use nucleo::{Config, Nucleo, Utf32String};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};

/// More than anyone looks through, and it bounds the memory.
const LIMIT: usize = 2_000_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    /// Below the folder where the search started
    pub path: Box<str>,
    pub dir: bool,
}

pub struct Finder {
    matcher: Nucleo<Found>,
    query: String,
    stop: Arc<AtomicBool>,
    reading: Arc<AtomicBool>,
    /// Whether the matcher still has files to look at
    matching: bool,
    pub root: PathBuf,
}

impl Finder {
    /// Starts reading, or takes the names from the index if they are in there. `wake` is called from other threads
    /// whenever there is something new to show.
    pub fn start(
        fs: Arc<dyn Fs>,
        root: PathBuf,
        hidden: bool,
        index: Option<Arc<Index>>,
        wake: Arc<dyn Fn() + Send + Sync>,
    ) -> Self {
        let threads = std::thread::available_parallelism().map_or(2, |n| n.get().div_ceil(2));
        let matcher = Nucleo::new(Config::DEFAULT.match_paths(), wake.clone(), Some(threads), 1);
        let injector = matcher.injector();
        let (stop, reading) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(true)));
        let (stop_, reading_, root_) = (stop.clone(), reading.clone(), root.clone());
        std::thread::spawn(move || {
            let count = AtomicUsize::new(0);
            let add = |path: String, dir: bool| {
                if count.fetch_add(1, Relaxed) >= LIMIT {
                    stop_.store(true, Relaxed);
                    return;
                }
                injector.push(Found { path: path.into(), dir }, |f, columns| columns[0] = Utf32String::from(&*f.path));
            };
            let local = fs.source() == &crate::place::Source::LOCAL;
            if let Some(index) = index.filter(|i| local && i.can_find(&root_)) {
                index.each(&root_, hidden, &mut |path, dir| {
                    add(path, dir);
                    !stop_.load(Relaxed)
                });
            } else if local {
                read_local(&root_, hidden, &stop_, &add);
            } else {
                read_any(&*fs, &root_, hidden, &stop_, &add);
            }
            reading_.store(false, Relaxed);
            wake();
        });
        Self { matcher, query: String::new(), stop, reading, matching: true, root }
    }

    pub fn search(&mut self, text: &str) {
        let more = text.starts_with(&self.query) && !text.ends_with('\\');
        self.matcher.pattern.reparse(0, text, CaseMatching::Smart, Normalization::Smart, more);
        self.query = text.to_string();
        self.matching = true;
    }

    /// Takes in what the other threads have done. Quick enough for every frame. Tells whether the results changed.
    pub fn update(&mut self) -> bool {
        let reading = self.reading.load(Relaxed);
        let status = self.matcher.tick(4);
        self.matching = status.running || reading;
        status.changed
    }

    /// Whether more results may come.
    pub fn is_busy(&self) -> bool {
        self.matching
    }

    /// Matches, and files looked at.
    pub fn counts(&self) -> (usize, usize) {
        let s = self.matcher.snapshot();
        (s.matched_item_count() as usize, s.item_count() as usize)
    }

    pub fn get(&self, range: std::ops::Range<usize>) -> Vec<Found> {
        let snapshot = self.matcher.snapshot();
        let end = range.end.min(snapshot.matched_item_count() as usize);
        if range.start >= end {
            return Vec::new();
        }
        snapshot.matched_items(range.start as u32..end as u32).map(|i| i.data.clone()).collect()
    }
}

impl Drop for Finder {
    fn drop(&mut self) {
        self.stop.store(true, Relaxed);
    }
}

/// Leaves out what `.gitignore` leaves out, as people expect in projects.
fn read_local(root: &Path, hidden: bool, stop: &AtomicBool, add: &(dyn Fn(String, bool) + Sync)) {
    let mut walk = ignore::WalkBuilder::new(root);
    walk.hidden(!hidden)
        .require_git(false)
        .filter_entry(|e| e.file_name() != ".git" && e.file_name() != "node_modules");
    walk.build_parallel().run(|| {
        Box::new(|entry| {
            if stop.load(Relaxed) {
                return ignore::WalkState::Quit;
            }
            if let Ok(entry) = entry
                && entry.depth() > 0
                && let Ok(path) = entry.path().strip_prefix(root)
            {
                add(path.to_string_lossy().into_owned(), entry.file_type().is_some_and(|t| t.is_dir()));
            }
            ignore::WalkState::Continue
        })
    });
}

fn read_any(fs: &dyn Fs, root: &Path, hidden: bool, stop: &AtomicBool, add: &(dyn Fn(String, bool) + Sync)) {
    let shown = |listing: &Listing, i: usize| hidden || !listing.entries[i].is_hidden();
    let enter = |dir: &Path, listing: &Listing, i: usize| {
        let name = listing.name_bytes(i);
        let system = dir.parent().is_none() && [&b"proc"[..], b"sys", b"dev"].contains(&name);
        shown(listing, i) && !system && name != b".git" && name != b"node_modules"
    };
    let visit = |dir: &Path, listing: &Listing| {
        let below = dir.strip_prefix(root).unwrap_or(dir).to_string_lossy().into_owned();
        for i in (0..listing.len()).filter(|&i| shown(listing, i)) {
            let name = listing.name(i).to_string_lossy();
            let path = if below.is_empty() { name.into_owned() } else { format!("{below}/{name}") };
            add(path, listing.entries[i].is_dir());
        }
    };
    crate::walk::walk(fs, root, stop, &enter, &visit, &|_, _| {});
}

/// Ranks a short list, such as commands or places, by how well they fit `text`. The best comes first.
pub fn rank<T>(items: impl IntoIterator<Item = T>, text: &str, name: impl Fn(&T) -> String) -> Vec<T> {
    use nucleo::pattern::Pattern;
    if text.trim().is_empty() {
        return items.into_iter().collect();
    }
    let mut matcher = nucleo::Matcher::new(Config::DEFAULT);
    let pattern = Pattern::parse(text, CaseMatching::Ignore, Normalization::Smart);
    let mut buffer = Vec::new();
    let mut scored: Vec<(u32, T)> = items
        .into_iter()
        .filter_map(|item| {
            let name = name(&item);
            let score = pattern.score(nucleo::Utf32Str::new(&name, &mut buffer), &mut matcher)?;
            Some((score, item))
        })
        .collect();
    scored.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
    scored.into_iter().map(|(_, item)| item).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::local::Local;
    use std::time::{Duration, Instant};

    fn all(mut finder: Finder, text: &str) -> Vec<String> {
        finder.search(text);
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(5) {
            finder.update();
            if !finder.is_busy() {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        finder.get(0..100).into_iter().map(|f| f.path.replace('\\', "/")).collect()
    }

    #[test]
    fn finds_by_letters_and_respects_gitignore() {
        let dir = tempfile::tempdir().unwrap();
        for file in
            ["src/settings.rs", "src/main.rs", "out/settings.rs", ".hidden/settings.rs", "node_modules/settings.js"]
        {
            let path = dir.path().join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "").unwrap();
        }
        std::fs::write(dir.path().join(".gitignore"), "out/\n").unwrap();
        let start = |hidden| Finder::start(Arc::new(Local), dir.path().into(), hidden, None, Arc::new(|| {}));
        assert_eq!(all(start(false), "setrs"), ["src/settings.rs"]);
        assert_eq!(all(start(true), "setrs").len(), 2);

        // The way servers are read, on local files
        let found = std::sync::Mutex::new(Vec::new());
        read_any(&Local, dir.path(), false, &AtomicBool::new(false), &|p, _| found.lock().unwrap().push(p));
        let mut found = found.into_inner().unwrap();
        found.sort();
        assert_eq!(found, ["node_modules", "out", "out/settings.rs", "src", "src/main.rs", "src/settings.rs"]);
    }

    #[test]
    fn ranking() {
        let items = ["Copy", "Copy path", "New folder", "Open terminal"];
        assert_eq!(rank(items, "nf", |s| s.to_string()), ["New folder"]);
        assert_eq!(rank(items, "copy", |s| s.to_string())[0], "Copy");
        assert_eq!(rank(items, "", |s| s.to_string()).len(), 4);
    }
}

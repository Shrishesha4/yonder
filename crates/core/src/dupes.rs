//! Finding files that have the same contents, whatever they are called.

use crate::entry::{CLOUD, Kind, Listing};
use crate::fs::{Fs, Ticker, stopped};
use crate::hash::{Hash, Part, hash};
use crate::place::{Location, join};
use crate::ssh::{Hub, Lane};
use parking_lot::Mutex;
use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Copy {
    pub path: PathBuf,
    pub modified: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Group {
    pub size: u64,
    pub hash: Hash,
    /// The one most likely to be the original comes first: the oldest, or else the one with the shortest path.
    pub files: Vec<Copy>,
}

impl Group {
    /// What would be free if only one stayed
    pub fn waste(&self) -> u64 {
        self.size * (self.files.len() as u64 - 1)
    }
}

/// How far the search is
#[derive(Default)]
pub struct Looking {
    pub ticker: Ticker,
    pub files: AtomicUsize,
    /// Bytes that may have to be read
    pub total: AtomicU64,
    pub unread: AtomicUsize,
}

/// Folders whose files belong to a program, which would break without them
fn is_closed(name: &[u8]) -> bool {
    const NAMES: [&[u8]; 4] = [b".git", b"node_modules", b".Trash", b".svn"];
    const ENDINGS: [&[u8]; 5] = [b".app", b".photoslibrary", b".framework", b".bundle", b".musiclibrary"];
    NAMES.contains(&name) || ENDINGS.iter().any(|e| name.ends_with(e))
}

/// Looks through a folder for files of at least `least` bytes that are there more than once.
pub fn find(hub: &Hub, root: &Location, least: u64, hidden: bool, looking: &Looking) -> io::Result<Vec<Group>> {
    let fs = hub.fs(&root.source, Lane::Transfer)?;
    let path = fs.resolve(&root.path);
    fs.list(&path)?; // Says at once if there is nothing to look at.
    let by_size: Mutex<HashMap<u64, Vec<Copy>>> = Mutex::default();
    let shown = |l: &Listing, i: usize| hidden || !l.entries[i].is_hidden();
    let visit = |dir: &Path, l: &Listing| {
        let mut found = Vec::new();
        for (i, e) in l.entries.iter().enumerate() {
            if e.kind == Kind::File && e.size >= least.max(1) && e.flags & CLOUD == 0 && shown(l, i) {
                found.push((e.size, Copy { path: join(fs.source(), dir, l.name(i)), modified: e.modified }));
            }
        }
        looking.files.fetch_add(found.len(), Relaxed);
        let mut all = by_size.lock();
        found.into_iter().for_each(|(size, copy)| all.entry(size).or_default().push(copy));
    };
    let system =
        |dir: &Path, name: &[u8]| dir.parent().is_none() && [&b"proc"[..], b"sys", b"dev", b"System"].contains(&name);
    let enter = |dir: &Path, l: &Listing, i: usize| {
        let name = l.name_bytes(i);
        shown(l, i) && !is_closed(name) && !system(dir, name)
    };
    crate::walk::walk(&*fs, &path, &looking.ticker.stop, &enter, &visit, &|_, _| {
        _ = looking.unread.fetch_add(1, Relaxed)
    });
    looking.ticker.check()?;

    // Each step only looks at what the one before couldn't tell apart.
    let mut same: Vec<(u64, Hash, Vec<Copy>)> = by_size
        .into_inner()
        .into_iter()
        .map(|(size, files)| (size, [0; 32], if root.source.is_remote() { files } else { without_links(files) }))
        .filter(|(_, _, files)| files.len() > 1)
        .collect();
    for part in [Part::Ends, Part::Whole] {
        if part == Part::Whole {
            let bytes = same.iter().map(|(size, _, files)| size * files.len() as u64).sum();
            looking.ticker.bytes.store(0, Relaxed);
            looking.total.store(bytes, Relaxed);
        }
        let files: Vec<(PathBuf, u64)> =
            same.iter().flat_map(|(size, _, files)| files.iter().map(|f| (f.path.clone(), *size))).collect();
        let hashes = Mutex::new(vec![None; files.len()]);
        hash(hub, &root.source, &files, part, &looking.ticker, &|i, result| match result {
            Ok(hash) => hashes.lock()[i] = Some(hash),
            Err(_) => _ = looking.unread.fetch_add(1, Relaxed),
        })?;
        let mut hashes = hashes.into_inner().into_iter();
        let mut next = Vec::new();
        for (size, _, files) in same {
            let mut groups: HashMap<Hash, Vec<Copy>> = HashMap::new();
            for file in files {
                if let Some(hash) = hashes.next().flatten() {
                    groups.entry(hash).or_default().push(file);
                }
            }
            next.extend(
                groups.into_iter().filter(|(_, files)| files.len() > 1).map(|(hash, files)| (size, hash, files)),
            );
        }
        same = next;
    }
    if looking.ticker.check().is_err() {
        return Err(stopped());
    }
    let mut groups: Vec<Group> = same
        .into_iter()
        .map(|(size, hash, mut files)| {
            files.sort_by(|a, b| {
                (a.modified, a.path.as_os_str().len(), &a.path).cmp(&(b.modified, b.path.as_os_str().len(), &b.path))
            });
            Group { size, hash, files }
        })
        .collect();
    groups.sort_by(|a, b| b.waste().cmp(&a.waste()).then_with(|| a.files[0].path.cmp(&b.files[0].path)));
    Ok(groups)
}

/// Several names of one and the same file take no extra space.
fn without_links(files: Vec<Copy>) -> Vec<Copy> {
    if files.len() < 2 {
        return files;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let mut seen = std::collections::HashSet::new();
        files
            .into_iter()
            .filter(|f| std::fs::symlink_metadata(&f.path).is_ok_and(|m| seen.insert((m.dev(), m.ino()))))
            .collect()
    }
    #[cfg(not(unix))]
    files
}

/// Makes sure, right before some of a group go away, that nothing changed since the search and that one of them stays.
/// `gone` are places in `group.files`.
pub fn is_safe(fs: &dyn Fs, group: &Group, gone: &[usize]) -> io::Result<()> {
    if (0..group.files.len()).all(|i| gone.contains(&i)) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "One of the copies has to stay"));
    }
    for copy in &group.files {
        let meta = fs.stat(&copy.path, false)?;
        if (meta.kind, meta.size, meta.modified) != (Kind::File, group.size, copy.modified) {
            let name = copy.path.file_name().unwrap_or_default().to_string_lossy().into_owned();
            return Err(io::Error::other(format!("{name} has changed in the meantime. Search again.")));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::local::Local;
    use std::sync::Arc;

    #[test]
    fn finds_the_same_contents() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let big = |last: u8| {
            let mut data = vec![7u8; 100_000];
            data[50_000] = last;
            data
        };
        for (name, data, date) in [
            ("a/photo.jpg", b"same words".to_vec(), 200),
            ("b/copy of photo.jpg", b"same words".to_vec(), 100),
            ("c.txt", b"other word".to_vec(), 100),
            // The same at both ends, and different in the middle
            ("big1", big(1), 300),
            ("big2", big(2), 300),
            ("big3", big(1), 300),
            ("empty1", vec![], 1),
            ("empty2", vec![], 1),
            ("node_modules/x", b"same words".to_vec(), 1),
            (".hidden", b"same words".to_vec(), 1),
        ] {
            std::fs::create_dir_all(root.join(name).parent().unwrap()).unwrap();
            std::fs::write(root.join(name), data).unwrap();
            Local.set_modified(&root.join(name), 1_600_000_000 + date).unwrap();
        }
        #[cfg(unix)]
        std::fs::hard_link(root.join("big1"), root.join("big1 again")).unwrap();
        let hub = Hub::new(Default::default(), Arc::new(|_| None));
        let groups = find(&hub, &Location::local(&root), 1, false, &Looking::default()).unwrap();
        let names = |g: &Group| -> Vec<String> {
            g.files.iter().map(|f| f.path.strip_prefix(&root).unwrap().to_string_lossy().into_owned()).collect()
        };
        assert_eq!(groups.len(), 2);
        // Either name of the linked file may be the one that is shown.
        assert_eq!((groups[0].files.len(), groups[0].waste()), (2, 100_000));
        assert_eq!(names(&groups[1]), ["b/copy of photo.jpg", "a/photo.jpg"], "the oldest first");

        assert!(is_safe(&Local, &groups[1], &[1]).is_ok());
        assert!(is_safe(&Local, &groups[1], &[0, 1]).unwrap_err().to_string().contains("stay"));
        std::fs::write(root.join("b/copy of photo.jpg"), "new").unwrap();
        assert!(is_safe(&Local, &groups[1], &[1]).unwrap_err().to_string().contains("changed"));
    }
}

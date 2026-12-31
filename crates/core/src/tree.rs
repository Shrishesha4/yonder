//! Folders opened inside a list: a listing whose names can be paths, such as `src/main.rs`, below the folder shown.

use crate::entry::{HIDDEN, Listing};
use crate::sort::{self, Sort};
use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::sync::Arc;

/// What is in the folders that are open, by their paths below the folder shown
pub type Branches = BTreeMap<OsString, Arc<Listing>>;

/// The path of something in an opened folder
pub fn below(folder: &OsStr, name: &OsStr) -> OsString {
    let mut path = OsString::with_capacity(folder.len() + name.len() + 1);
    path.push(folder);
    path.push("/");
    path.push(name);
    path
}

/// The opened folder that something is in, or none if it is in the folder shown
pub fn folder_of(path: &OsStr) -> Option<&OsStr> {
    let bytes = path.as_encoded_bytes();
    let at = bytes.iter().rposition(|b| *b == b'/')?;
    // SAFETY: it is cut at a slash, which is a letter of its own.
    Some(unsafe { OsStr::from_encoded_bytes_unchecked(&bytes[..at]) })
}

/// The name at the end of a path
pub fn leaf(path: &OsStr) -> &OsStr {
    let from = folder_of(path).map_or(0, |f| f.len() + 1);
    // SAFETY: it is cut after a slash.
    unsafe { OsStr::from_encoded_bytes_unchecked(&path.as_encoded_bytes()[from..]) }
}

/// Puts what is in the open folders below them. Folders that aren't there any more are left out.
pub fn graft(trunk: &Listing, branches: &Branches) -> Listing {
    let mut whole = Listing::with_capacity(trunk.len() + branches.values().map(|b| b.len()).sum::<usize>());
    // Which of the open folders are there, and whether they are hidden
    let mut there: HashMap<OsString, bool> = HashMap::new();
    let mut add = |folder: Option<&OsStr>, listing: &Listing| {
        let hidden = match folder.map(|f| there.get(f)) {
            None => false,
            Some(Some(hidden)) => *hidden,
            Some(None) => return,
        };
        for (i, entry) in listing.entries.iter().enumerate() {
            let name = listing.name(i);
            let path = folder.map_or(Cow::Borrowed(name), |f| Cow::Owned(below(f, name)));
            if path.len() > u16::MAX as usize {
                continue;
            }
            let new = whole.push_like(&path, entry);
            // What is in a hidden folder is hidden as well.
            new.flags |= if hidden { HIDDEN } else { 0 };
            if new.is_dir() && branches.contains_key(&*path) {
                there.insert(path.into_owned(), new.is_hidden());
            }
        }
    };
    add(None, trunk);
    // A folder's path sorts before the longer ones that start with it, so folders come before what is in them.
    for (folder, listing) in branches {
        add(Some(folder), listing);
    }
    whole
}

/// Everything in order, with what is in an open folder right below it
pub fn order(listing: &Listing, by: Sort, sizes: &(dyn Fn(u32) -> Option<u64> + Sync)) -> Vec<u32> {
    let mut all: Vec<u32> = (0..listing.len() as u32).collect();
    if !listing.is_deep() {
        sort::sort(listing, &mut all, by, sizes);
        return all;
    }
    let mut inside: HashMap<Option<&OsStr>, Vec<u32>> = HashMap::new();
    for i in all.drain(..) {
        inside.entry(folder_of(listing.name(i as usize))).or_default().push(i);
    }
    for part in inside.values_mut() {
        sort::sort(listing, part, by, sizes);
    }
    let mut open = vec![inside.remove(&None).unwrap_or_default().into_iter()];
    while let Some(folder) = open.last_mut() {
        match folder.next() {
            None => _ = open.pop(),
            Some(i) => {
                all.push(i);
                if let Some(part) = inside.remove(&Some(listing.name(i as usize))) {
                    open.push(part.into_iter());
                }
            }
        }
    }
    all
}

/// Adds the folders that what was picked is in, so that it doesn't hang in the air.
pub fn with_folders(listing: &Listing, sorted: &[u32], picked: Vec<u32>) -> Vec<u32> {
    if !listing.is_deep() || picked.len() == sorted.len() {
        return picked;
    }
    let mut keep = vec![false; listing.len()];
    let mut folders: HashSet<&OsStr> = HashSet::new();
    for i in picked {
        keep[i as usize] = true;
        let mut path = listing.name(i as usize);
        while let Some(folder) = folder_of(path).filter(|f| folders.insert(f)) {
            path = folder;
        }
    }
    sorted.iter().copied().filter(|&i| keep[i as usize] || folders.contains(listing.name(i as usize))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entry::Kind;
    use crate::sort::SortKey;

    fn listing(names: &[&str]) -> Arc<Listing> {
        let mut listing = Listing::default();
        for (at, name) in names.iter().enumerate() {
            let kind = if name.ends_with('/') { Kind::Dir } else { Kind::File };
            listing.push(OsStr::new(name.trim_end_matches('/')), kind, at as u64, 0);
        }
        Arc::new(listing)
    }

    fn names(listing: &Listing, order: &[u32]) -> Vec<String> {
        order.iter().map(|&i| listing.name(i as usize).to_str().unwrap().to_string()).collect()
    }

    fn garden() -> Listing {
        let trunk = listing(&["notes.txt", "beds/", ".shed/", "a.txt"]);
        let branches: Branches = [
            ("beds", listing(&["10.txt", "9.txt", "north/"])),
            ("beds/north", listing(&["rose.txt"])),
            (".shed", listing(&["rake"])),
            ("gone", listing(&["nothing"])),
        ]
        .map(|(f, l)| (f.into(), l))
        .into();
        graft(&trunk, &branches)
    }

    #[test]
    fn what_is_in_a_folder_comes_right_below_it() {
        let all = garden();
        assert!(all.is_deep());
        assert_eq!(all.len(), 4 + 3 + 1 + 1);
        let order = order(&all, Sort::default(), &|_| None);
        let wanted = [
            ".shed",
            ".shed/rake",
            "beds",
            "beds/north",
            "beds/north/rose.txt",
            "beds/9.txt",
            "beds/10.txt",
            "a.txt",
            "notes.txt",
        ];
        assert_eq!(names(&all, &order), wanted);
        let rose = all.find(OsStr::new("beds/north/rose.txt")).unwrap();
        assert_eq!((all.depth(rose), all.leaf(rose)), (2, OsStr::new("rose.txt")));
        assert_eq!(all.class(rose), crate::entry::class_of(b"rose.txt"));
        assert!(all.entries[all.find(OsStr::new(".shed/rake")).unwrap()].is_hidden(), "as its folder");
    }

    #[test]
    fn folders_stay_with_what_was_picked() {
        let all = garden();
        let order = order(&all, Sort { key: SortKey::Kind, ..Sort::default() }, &|_| None);
        let rose = all.find(OsStr::new("beds/north/rose.txt")).unwrap() as u32;
        assert_eq!(names(&all, &with_folders(&all, &order, vec![rose])), ["beds", "beds/north", "beds/north/rose.txt"]);
        assert!(with_folders(&all, &order, Vec::new()).is_empty());
    }

    #[test]
    fn paths() {
        assert_eq!(folder_of(OsStr::new("a/b/c")), Some(OsStr::new("a/b")));
        assert_eq!(folder_of(OsStr::new("a")), None);
        assert_eq!((leaf(OsStr::new("a/b")), leaf(OsStr::new("a"))), (OsStr::new("b"), OsStr::new("a")));
        assert_eq!(below(OsStr::new("a/b"), OsStr::new("c")), "a/b/c");
    }
}

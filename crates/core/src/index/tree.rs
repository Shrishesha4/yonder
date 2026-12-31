//! All folders below some others, with the sizes and the names of what is in them. Made to need little memory: a folder
//! takes about a hundred bytes, and a file only the letters of its name.

use super::{Rules, ignored};
use crate::entry::{CLOUD, Kind, Listing};
use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

pub type Id = u32;
const NONE: Id = Id::MAX;

/// What a folder holds, with everything below it
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Sum {
    pub bytes: u64,
    pub files: u64,
    pub dirs: u64,
    /// Folders in it that weren't looked into. If there are any, the real size is larger.
    pub holes: u64,
}

impl Sum {
    fn change(&mut self, less: Sum, more: Sum) {
        self.bytes = self.bytes.wrapping_sub(less.bytes).wrapping_add(more.bytes);
        self.files = self.files.wrapping_sub(less.files).wrapping_add(more.files);
        self.dirs = self.dirs.wrapping_sub(less.dirs).wrapping_add(more.dirs);
        self.holes = self.holes.wrapping_sub(less.holes).wrapping_add(more.holes);
    }
}

#[derive(Default)]
struct Folder {
    /// The whole path for those at the top
    name: Box<[u8]>,
    up: Id,
    down: Vec<Id>,
    /// Without what is in the folders below
    own: Sum,
    all: Sum,
    /// The names of its files, with a zero between two of them
    names: Box<[u8]>,
    /// Neither its names nor those below it are kept.
    quiet: bool,
    modified: i64,
}

#[derive(Default)]
pub struct Tree {
    folders: Vec<Folder>,
    free: Vec<Id>,
    tops: Vec<Id>,
}

fn name(bytes: &[u8]) -> &OsStr {
    // SAFETY: all names here come from `as_encoded_bytes`, or from a file that this program wrote out of such.
    unsafe { OsStr::from_encoded_bytes_unchecked(bytes) }
}

impl Tree {
    pub fn new(tops: &[PathBuf]) -> Self {
        let mut tree = Self::default();
        for top in tops {
            let id = tree.make(top.as_os_str().as_encoded_bytes(), NONE, false);
            tree.tops.push(id);
        }
        tree
    }

    pub fn tops(&self) -> &[Id] {
        &self.tops
    }

    fn make(&mut self, name: &[u8], up: Id, quiet: bool) -> Id {
        let folder = Folder { name: name.into(), up, quiet, ..Default::default() };
        match self.free.pop() {
            Some(id) => {
                self.folders[id as usize] = folder;
                id
            }
            None => {
                self.folders.push(folder);
                self.folders.len() as Id - 1
            }
        }
    }

    pub fn path(&self, id: Id) -> PathBuf {
        let mut way = Vec::new();
        let mut at = id;
        while at != NONE {
            way.push(at);
            at = self.folders[at as usize].up;
        }
        way.iter().rev().map(|i| name(&self.folders[*i as usize].name)).collect()
    }

    /// The folder with this path, or how far the way there is known: the last known one, and false.
    pub fn find(&self, path: &Path) -> Option<(Id, bool)> {
        let top = |id: &Id| Path::new(name(&self.folders[*id as usize].name));
        // The deepest, if one lies inside of another
        let mut at = *self
            .tops
            .iter()
            .filter(|id| path.starts_with(top(id)))
            .max_by_key(|id| self.folders[**id as usize].name.len())?;
        for part in path.strip_prefix(top(&at)).ok()?.components() {
            let wanted = part.as_os_str().as_encoded_bytes();
            let down = &self.folders[at as usize].down;
            match down.iter().find(|d| *self.folders[**d as usize].name == *wanted) {
                Some(next) => at = *next,
                None => return Some((at, false)),
            }
        }
        Some((at, true))
    }

    pub fn sum(&self, id: Id) -> Sum {
        self.folders[id as usize].all
    }

    pub fn whole(&self) -> Sum {
        let mut sum = Sum::default();
        self.tops.iter().for_each(|t| sum.change(Sum::default(), self.sum(*t)));
        sum
    }

    pub fn modified(&self, id: Id) -> i64 {
        self.folders[id as usize].modified
    }

    pub fn below(&self, id: Id) -> &[Id] {
        &self.folders[id as usize].down
    }

    pub fn memory(&self) -> usize {
        let one = |f: &Folder| f.name.len() + f.names.len() + f.down.capacity() * 4;
        self.folders.capacity() * size_of::<Folder>() + self.folders.iter().map(one).sum::<usize>()
    }

    /// Tells all folders above that something is different.
    fn pass_on(&mut self, from: Id, less: Sum, more: Sum) {
        let mut at = from;
        while at != NONE && less != more {
            let folder = &mut self.folders[at as usize];
            folder.all.change(less, more);
            at = folder.up;
        }
    }

    fn drop_below(&mut self, id: Id) {
        let mut rest = vec![id];
        while let Some(id) = rest.pop() {
            rest.append(&mut std::mem::take(&mut self.folders[id as usize]).down);
            self.free.push(id);
        }
    }

    /// Forgets a folder that is gone.
    pub fn remove(&mut self, id: Id) {
        let up = self.folders[id as usize].up;
        if up == NONE {
            // The ones at the top stay, even if they are empty for now.
            return self.leave(id, false);
        }
        let mut gone = self.sum(id);
        gone.dirs += 1;
        let above = &mut self.folders[up as usize];
        above.down.retain(|d| *d != id);
        above.own.dirs = above.own.dirs.saturating_sub(1);
        self.pass_on(up, gone, Sum::default());
        self.drop_below(id);
    }

    /// Empties a folder that can't be looked into.
    pub fn leave(&mut self, id: Id, hole: bool) {
        for down in std::mem::take(&mut self.folders[id as usize].down) {
            self.drop_below(down);
        }
        let folder = &mut self.folders[id as usize];
        folder.names = Box::default();
        folder.own = Sum { holes: hole.into(), ..Default::default() };
        let (old, new) = (std::mem::replace(&mut folder.all, folder.own), folder.own);
        let up = folder.up;
        self.pass_on(up, old, new);
    }

    /// Takes in what is in a folder now. Returns the folders in it that are new.
    pub fn take(&mut self, id: Id, dir: &Path, listing: &Listing, modified: i64, rules: &Rules) -> Vec<Id> {
        let quiet = self.folders[id as usize].quiet;
        let mut own = Sum::default();
        let mut names = Vec::new();
        let mut gone = std::mem::take(&mut self.folders[id as usize].down);
        let old: HashMap<Box<[u8]>, Id> = gone.iter().map(|d| (self.folders[*d as usize].name.clone(), *d)).collect();
        let (mut down, mut new) = (Vec::new(), Vec::new());
        for (i, e) in listing.entries.iter().enumerate() {
            if e.kind != Kind::Dir {
                own.files += 1;
                own.bytes += if e.kind == Kind::Link { 0 } else { e.size };
                if !quiet {
                    names.extend_from_slice(listing.name_bytes(i));
                    names.push(0);
                }
                continue;
            }
            let bytes = listing.name_bytes(i);
            own.dirs += 1;
            if e.flags & CLOUD != 0 || rules.is_system(dir, listing.name(i)) {
                // What is only in the cloud takes no room here, and asking for it would fetch it.
            } else if rules.leaves_out(dir, listing.name(i)) {
                own.holes += 1;
            } else if let Some(id) = old.get(bytes) {
                down.push(*id);
            } else {
                let id = self.make(bytes, id, quiet || rules.is_quiet(dir, listing.name(i)));
                down.push(id);
                new.push(id);
            }
        }
        let kept: HashSet<Id> = down.iter().copied().collect();
        gone.retain(|d| !kept.contains(d));
        let mut all = own;
        for d in &down {
            all.change(Sum::default(), self.sum(*d));
        }
        for d in gone {
            self.drop_below(d);
        }
        down.shrink_to_fit();
        let folder = &mut self.folders[id as usize];
        (folder.own, folder.names, folder.down, folder.modified) = (own, names.into(), down, modified);
        let (before, up) = (std::mem::replace(&mut folder.all, all), folder.up);
        self.pass_on(up, before, all);
        new
    }

    /// Whether the names in a folder are kept
    pub fn is_quiet(&self, id: Id) -> bool {
        self.folders[id as usize].quiet
    }

    /// Calls `add` with the path of everything below a folder, as seen from there, and whether it is a folder.
    /// `add` says when it is enough. Leaves out what `.gitignore` does.
    pub fn each(&self, id: Id, dir: &Path, hidden: bool, add: &mut dyn FnMut(String, bool) -> bool) {
        let mut rest = vec![(id, String::new(), ignored::above(dir))];
        while let Some((id, path, rules)) = rest.pop() {
            let folder = &self.folders[id as usize];
            let names = || folder.names.split(|b| *b == 0).filter(|n| !n.is_empty());
            let rules = match names().any(|n| ignored::FILES.iter().any(|f| f.as_bytes() == n)) {
                true => ignored::within(&dir.join(&path), &rules),
                false => rules,
            };
            // Its path from here, if it is to be shown
            let wanted = |n: &[u8], is_dir: bool| {
                if !hidden && n[0] == b'.' {
                    return None;
                }
                let n = String::from_utf8_lossy(n);
                let path = if path.is_empty() { n.into_owned() } else { format!("{path}/{n}") };
                (rules.is_none() || !ignored::leaves_out(&rules, &dir.join(&path), is_dir)).then_some(path)
            };
            for path in names().filter_map(|n| wanted(n, false)) {
                if !add(path, false) {
                    return;
                }
            }
            for id in &folder.down {
                let below = &self.folders[*id as usize];
                if below.quiet && !folder.quiet || [&b".git"[..], b"node_modules"].contains(&&*below.name) {
                    continue;
                }
                if let Some(path) = wanted(&below.name, true) {
                    if !add(path.clone(), true) {
                        return;
                    }
                    rest.push((*id, path, rules.clone()));
                }
            }
        }
    }

    // ── On the disk ──

    pub fn write(&self, out: &mut dyn Write) -> io::Result<()> {
        put(out, self.tops.len() as u64)?;
        let mut rest: Vec<Id> = self.tops.iter().rev().copied().collect();
        while let Some(id) = rest.pop() {
            let f = &self.folders[id as usize];
            put(out, f.name.len() as u64)?;
            out.write_all(&f.name)?;
            for n in [f.own.bytes, f.own.files, f.own.dirs, f.own.holes, f.quiet.into(), f.modified as u64] {
                put(out, n)?;
            }
            put(out, f.names.len() as u64)?;
            out.write_all(&f.names)?;
            put(out, f.down.len() as u64)?;
            rest.extend(f.down.iter().rev());
        }
        Ok(())
    }

    pub fn read(from: &mut dyn Read) -> io::Result<Self> {
        let mut tree = Self::default();
        let tops = get(from)?;
        // Which folder comes above the next ones, and for how many
        let mut open = vec![(NONE, tops)];
        while let Some((up, left)) = open.last_mut() {
            if *left == 0 {
                open.pop();
                continue;
            }
            *left -= 1;
            let up = *up;
            let name = bytes(from)?;
            let id = tree.make(&name, up, false);
            let own = Sum { bytes: get(from)?, files: get(from)?, dirs: get(from)?, holes: get(from)? };
            let (quiet, modified) = (get(from)? != 0, get(from)? as i64);
            let names = bytes(from)?;
            let count = get(from)?;
            let f = &mut tree.folders[id as usize];
            (f.own, f.all, f.quiet, f.modified, f.names) = (own, own, quiet, modified, names);
            match up {
                NONE => tree.tops.push(id),
                up => tree.folders[up as usize].down.push(id),
            }
            open.push((id, count));
        }
        // Those below always have higher numbers here, so one way back adds up everything.
        for id in (0..tree.folders.len()).rev() {
            let (all, up) = (tree.folders[id].all, tree.folders[id].up);
            if up != NONE {
                tree.folders[up as usize].all.change(Sum::default(), all);
            }
            tree.folders[id].down.shrink_to_fit();
        }
        Ok(tree)
    }
}

/// Small numbers take one byte, and large ones more.
pub fn put(out: &mut dyn Write, mut n: u64) -> io::Result<()> {
    let mut buffer = [0; 10];
    let mut len = 0;
    loop {
        buffer[len] = (n & 0x7f) as u8 | if n > 0x7f { 0x80 } else { 0 };
        (n, len) = (n >> 7, len + 1);
        if n == 0 {
            return out.write_all(&buffer[..len]);
        }
    }
}

pub fn get(from: &mut dyn Read) -> io::Result<u64> {
    let mut n = 0;
    for shift in (0..64).step_by(7) {
        let mut byte = [0];
        from.read_exact(&mut byte)?;
        n |= u64::from(byte[0] & 0x7f) << shift;
        if byte[0] < 0x80 {
            return Ok(n);
        }
    }
    Err(io::ErrorKind::InvalidData.into())
}

fn bytes(from: &mut dyn Read) -> io::Result<Box<[u8]>> {
    let len = get(from)?;
    let mut out = Vec::new();
    // A broken file mustn't make this ask for all of the memory at once.
    if from.take(len.min(1 << 30)).read_to_end(&mut out)? as u64 != len {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    Ok(out.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn listing(files: &[(&str, u64)], dirs: &[&str]) -> Listing {
        let mut l = Listing::default();
        files.iter().for_each(|(n, size)| _ = l.push(OsStr::new(n), Kind::File, *size, 0));
        dirs.iter().for_each(|n| _ = l.push(OsStr::new(n), Kind::Dir, 0, 0));
        l
    }

    fn names(tree: &Tree, path: &str, hidden: bool) -> Vec<String> {
        let mut out = Vec::new();
        let id = tree.find(Path::new(path)).unwrap().0;
        tree.each(id, Path::new(path), hidden, &mut |n, dir| {
            out.push(if dir { n + "/" } else { n });
            true
        });
        out.sort();
        out
    }

    fn sample() -> (Tree, Rules) {
        let rules = Rules::new(&["secret*".into(), "/top/b/gone".into()], &["node_modules".into()]);
        let mut tree = Tree::new(&["/top".into()]);
        let top = tree.tops()[0];
        let dirs = ["a", "b", "node_modules", "secrets"];
        let new = tree.take(top, Path::new("/top"), &listing(&[("x", 10), (".y", 5)], &dirs), 1, &rules);
        assert_eq!(new.len(), 3);
        tree.take(new[0], Path::new("/top/a"), &listing(&[("one", 100)], &[]), 2, &rules);
        let deep = tree.take(new[1], Path::new("/top/b"), &listing(&[("two", 200)], &["deep", "gone"]), 3, &rules);
        assert_eq!(deep.len(), 1);
        tree.take(deep[0], Path::new("/top/b/deep"), &listing(&[("three", 1000)], &[]), 4, &rules);
        tree.take(new[2], Path::new("/top/node_modules"), &listing(&[("js", 7)], &[]), 5, &rules);
        (tree, rules)
    }

    #[test]
    fn sizes_add_up_and_follow_changes() {
        let (mut tree, rules) = sample();
        let sum = |t: &Tree, p: &str| t.sum(t.find(Path::new(p)).unwrap().0);
        assert_eq!(sum(&tree, "/top"), Sum { bytes: 1322, files: 6, dirs: 6, holes: 2 });
        assert_eq!(sum(&tree, "/top/b"), Sum { bytes: 1200, files: 2, dirs: 2, holes: 1 });
        assert_eq!(tree.find(Path::new("/top/b/new/er")), Some((tree.find(Path::new("/top/b")).unwrap().0, false)));
        assert_eq!(tree.find(Path::new("/other")), None);

        let b = tree.find(Path::new("/top/b")).unwrap().0;
        assert_eq!(tree.path(b), Path::new("/top/b"));
        // One folder went and another came, and a file grew.
        let new = tree.take(b, Path::new("/top/b"), &listing(&[("two", 201)], &["fresh"]), 9, &rules);
        assert_eq!(new.len(), 1);
        assert_eq!(sum(&tree, "/top"), Sum { bytes: 323, files: 5, dirs: 5, holes: 1 });
        tree.leave(b, true);
        assert_eq!(sum(&tree, "/top"), Sum { bytes: 122, files: 4, dirs: 4, holes: 2 });
        tree.remove(b);
        assert_eq!(sum(&tree, "/top"), Sum { bytes: 122, files: 4, dirs: 3, holes: 1 });
        // Places of folders that are gone are used again.
        assert_eq!((tree.folders.len(), tree.free.len()), (6, 3));
    }

    #[test]
    fn names_leave_out_what_is_only_measured() {
        let (tree, _) = sample();
        assert_eq!(names(&tree, "/top", false), ["a/", "a/one", "b/", "b/deep/", "b/deep/three", "b/two", "x"]);
        assert!(names(&tree, "/top", true).contains(&".y".to_string()));
        assert_eq!(names(&tree, "/top/b", false), ["deep/", "deep/three", "two"]);
        assert!(names(&tree, "/top/node_modules", true).is_empty());
    }

    #[test]
    fn comes_back_from_the_disk_as_it_was() {
        let (tree, _) = sample();
        let mut data = Vec::new();
        tree.write(&mut data).unwrap();
        let back = Tree::read(&mut &data[..]).unwrap();
        assert_eq!((back.whole(), back.folders.len()), (tree.whole(), 5));
        assert_eq!(names(&back, "/top", true), names(&tree, "/top", true));
        let b = back.find(Path::new("/top/b")).unwrap().0;
        assert_eq!((back.sum(b).bytes, back.modified(b)), (1200, 3));
        for cut in 0..data.len() {
            assert!(Tree::read(&mut &data[..cut]).is_err());
        }
        let mut n = Vec::new();
        [0, 127, 128, u64::MAX].iter().for_each(|i| put(&mut n, *i).unwrap());
        let mut n = &n[..];
        assert_eq!([0; 4].map(|_: i32| get(&mut n).unwrap()), [0, 127, 128, u64::MAX]);
    }
}

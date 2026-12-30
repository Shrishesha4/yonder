//! What fills a folder, as a tree to look at and click through.

use crate::entry::{Kind, Listing};
use crate::fs::Fs;
use crate::walk::{Counting, walk};
use parking_lot::Mutex;
use std::collections::HashMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

/// Files shown by name in each folder. The rest is added up.
const NAMED: usize = 40;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Node {
    pub name: OsString,
    pub bytes: u64,
    pub files: u64,
    pub dir: bool,
    /// Many small files as one
    pub rest: bool,
    /// The largest first
    pub parts: Vec<Node>,
}

#[derive(Default)]
struct Found {
    named: Vec<(OsString, u64)>,
    rest: (u64, u64),
    dirs: Vec<OsString>,
}

/// Adds up a folder. `sum` can be watched meanwhile.
pub fn measure(fs: &dyn Fs, root: &Path, stop: &AtomicBool, sum: &Counting) -> Node {
    let skip: &[&str] = match fs.source().is_remote() || cfg!(target_os = "linux") {
        true => &["/proc", "/sys", "/dev"],
        false => &["/System/Volumes", "/Volumes", "/dev"],
    };
    let all: Mutex<HashMap<PathBuf, Found>> = Mutex::default();
    let here = !fs.source().is_remote();
    let skipped = |path: &Path| skip.iter().any(|s| path == Path::new(s));
    let enter = |dir: &Path, l: &Listing, i: usize| !skipped(&crate::place::join(fs.source(), dir, l.name(i)));
    let visit = |dir: &Path, l: &Listing| {
        let mut found = Found::default();
        let mut files: Vec<(usize, u64)> = Vec::new();
        for (i, e) in l.entries.iter().enumerate() {
            match e.kind {
                Kind::Dir if enter(dir, l, i) => found.dirs.push(l.name(i).into()),
                Kind::File => files.push((i, if here { on_disk(dir, l, i) } else { e.size })),
                _ => {}
            }
        }
        sum.files.fetch_add(files.len() as u64, Relaxed);
        sum.dirs.fetch_add(found.dirs.len() as u64, Relaxed);
        sum.bytes.fetch_add(files.iter().map(|f| f.1).sum(), Relaxed);
        if files.len() > NAMED {
            files.select_nth_unstable_by(NAMED, |a, b| b.1.cmp(&a.1));
            found.rest = files.drain(NAMED..).fold((0, 0), |(bytes, n), f| (bytes + f.1, n + 1));
        }
        found.named = files.into_iter().map(|(i, bytes)| (l.name(i).into(), bytes)).collect();
        all.lock().insert(dir.to_path_buf(), found);
    };
    walk(fs, root, stop, &enter, &visit, &|_, _| _ = sum.unread.fetch_add(1, Relaxed));
    let name = root.file_name().map_or_else(|| root.as_os_str().into(), |n| n.to_os_string());
    build(fs, root, name, &mut all.into_inner())
}

/// Files with holes, such as the disks of virtual machines, take less than their size says.
fn on_disk(dir: &Path, l: &Listing, i: usize) -> u64 {
    let size = l.entries[i].size;
    if size < 32 << 20 && l.entries[i].flags & crate::entry::CLOUD == 0 {
        return size;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        std::fs::symlink_metadata(dir.join(l.name(i))).map_or(size, |m| size.min(m.blocks() * 512))
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
        size
    }
}

fn build(fs: &dyn Fs, root: &Path, name: OsString, all: &mut HashMap<PathBuf, Found>) -> Node {
    // Without calling itself: folders can be nested deeper than the stack is.
    struct Open {
        path: PathBuf,
        node: Node,
        dirs: Vec<OsString>,
    }
    let mut open = |path: PathBuf, name: OsString| {
        let found = all.remove(&path).unwrap_or_default();
        let file = |(name, bytes)| Node { name, bytes, files: 1, ..Default::default() };
        let mut node =
            Node { name, dir: true, parts: found.named.into_iter().map(file).collect(), ..Default::default() };
        if found.rest.1 > 0 {
            node.parts.push(Node { bytes: found.rest.0, files: found.rest.1, rest: true, ..Default::default() });
        }
        Open { path, node, dirs: found.dirs }
    };
    let mut stack = vec![open(root.to_path_buf(), name)];
    loop {
        let top = stack.last_mut().expect("only the last one ends this");
        if let Some(name) = top.dirs.pop() {
            let path = crate::place::join(fs.source(), &top.path, &name);
            stack.push(open(path, name));
            continue;
        }
        let mut node = stack.pop().map(|o| o.node).unwrap_or_default();
        node.bytes = node.parts.iter().map(|p| p.bytes).sum();
        node.files = node.parts.iter().map(|p| p.files).sum();
        node.parts.sort_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.name.cmp(&b.name)));
        match stack.last_mut() {
            Some(above) => above.node.parts.push(node),
            None => return node,
        }
    }
}

impl Node {
    /// The part that a way of names leads to
    pub fn at<'a>(&self, names: impl IntoIterator<Item = &'a OsString>) -> Option<&Node> {
        names.into_iter().try_fold(self, |node, name| node.parts.iter().find(|p| p.name == *name && !p.rest))
    }

    /// Takes something out that is gone, and corrects the sums above it.
    pub fn remove(&mut self, names: &[OsString]) -> Option<(u64, u64)> {
        let (first, more) = names.split_first()?;
        let i = self.parts.iter().position(|p| p.name == *first && !p.rest)?;
        let gone = if more.is_empty() {
            let node = self.parts.remove(i);
            (node.bytes, node.files)
        } else {
            self.parts[i].remove(more)?
        };
        self.bytes -= gone.0;
        self.files -= gone.1;
        Some(gone)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

/// Fills an area with one rectangle for each weight, as close to squares as they get. Weights come largest first.
pub fn squares(weights: &[f64], area: Rect) -> Vec<Rect> {
    let mut out = Vec::with_capacity(weights.len());
    let total: f64 = weights.iter().sum();
    let mut free = area;
    let mut scale = area.w as f64 * area.h as f64 / total;
    if !scale.is_finite() || scale <= 0.0 {
        return vec![Rect { x: area.x, y: area.y, ..Default::default() }; weights.len()];
    }
    let (mut at, mut left) = (0, total);
    while at < weights.len() {
        let side = free.w.min(free.h) as f64;
        // The longest side of the worst rectangle, if these go into one row
        let worst = |sum: f64, large: f64, small: f64| {
            let (s, side) = (sum * sum, side * side);
            (side * large / s).max(s / (side * small))
        };
        let (mut sum, mut end) = (weights[at] * scale, at + 1);
        let large = sum;
        while end < weights.len() {
            let next = (weights[end] * scale).max(1e-9);
            if worst(sum + next, large, next) > worst(sum, large, (weights[end - 1] * scale).max(1e-9)) {
                break;
            }
            sum += next;
            end += 1;
        }
        let thick = if side > 0.0 { (sum / side) as f32 } else { 0.0 };
        let mut along = 0.0;
        for w in &weights[at..end] {
            let long = if sum > 0.0 { (w * scale / sum * side) as f32 } else { 0.0 };
            out.push(if free.w >= free.h {
                Rect { x: free.x, y: free.y + along, w: thick, h: long }
            } else {
                Rect { x: free.x + along, y: free.y, w: long, h: thick }
            });
            along += long;
        }
        if free.w >= free.h {
            free.x += thick;
            free.w = (free.w - thick).max(0.0);
        } else {
            free.y += thick;
            free.h = (free.h - thick).max(0.0);
        }
        left -= weights[at..end].iter().sum::<f64>();
        at = end;
        // Small errors must not add up over thousands of them.
        if left > 0.0 {
            scale = free.w as f64 * free.h as f64 / left;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::local::Local;

    #[test]
    fn adds_up_a_tree() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        std::fs::create_dir_all(root.join("a/deep")).unwrap();
        std::fs::write(root.join("a/deep/x"), vec![0; 5000]).unwrap();
        std::fs::write(root.join("a/y"), vec![0; 300]).unwrap();
        for i in 0..100 {
            std::fs::write(root.join(format!("f{i}")), vec![0; i]).unwrap();
        }
        let sum = Counting::default();
        let mut tree = measure(&Local, &root, &AtomicBool::new(false), &sum);
        assert_eq!((tree.bytes, tree.files), (5300 + 4950, 102));
        assert_eq!((sum.get().bytes, sum.get().files), (tree.bytes, 102));
        assert_eq!((&*tree.parts[0].name, tree.parts[0].bytes), (std::ffi::OsStr::new("a"), 5300));
        assert_eq!(tree.parts.len(), 1 + NAMED + 1);
        assert!(tree.parts[1].rest && tree.parts[1].files == 60);
        let way = [OsString::from("a"), "deep".into()];
        assert_eq!(tree.at(&way).unwrap().bytes, 5000);
        assert_eq!(tree.remove(&way), Some((5000, 1)));
        assert_eq!((tree.bytes, tree.at(&way[..1]).unwrap().bytes, tree.files), (300 + 4950, 300, 101));
        assert!(tree.remove(&way).is_none());
    }

    #[test]
    fn fills_the_area() {
        let area = Rect { x: 10.0, y: 20.0, w: 600.0, h: 400.0 };
        for weights in
            [vec![6.0, 6.0, 4.0, 3.0, 2.0, 2.0, 1.0], vec![1.0], (1..500).rev().map(|i| (i * i) as f64).collect()]
        {
            let rects = squares(&weights, area);
            assert_eq!(rects.len(), weights.len());
            let total: f64 = weights.iter().sum();
            for (r, w) in rects.iter().zip(&weights) {
                let wanted = w / total * 240_000.0;
                assert!(((r.w * r.h) as f64 - wanted).abs() < wanted * 0.02 + 0.5, "{r:?} {wanted}");
                assert!(r.x >= 9.9 && r.y >= 19.9 && r.x + r.w <= 610.5 && r.y + r.h <= 420.5, "{r:?}");
            }
            let long = rects.iter().take(5).map(|r| (r.w / r.h).max(r.h / r.w)).fold(0.0, f32::max);
            assert!(long < 4.0, "close to squares: {long}");
        }
        assert_eq!(squares(&[0.0, 0.0], area).len(), 2);
        assert!(squares(&[], area).is_empty());
        assert!(squares(&[1.0, 0.0], area).iter().all(|r| r.w.is_finite() && r.h.is_finite()));
    }
}

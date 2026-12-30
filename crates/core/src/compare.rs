//! Comparing two folders, wherever they are, and working out what to copy so that they become alike.

use crate::entry::{Kind, Listing};
use crate::fs::Fs;
use crate::hash::{Part, hash};
use crate::ops::{Action, Task};
use crate::place::{Location, join};
use crate::ssh::{Hub, Lane};
use crate::walk::{Counting, walk};
use parking_lot::Mutex;
use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

/// Disks and servers round dates differently.
const SLACK: i64 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Side {
    pub kind: Kind,
    pub size: u64,
    pub modified: i64,
    /// Files in it, for a folder that is only on one side
    pub files: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum State {
    OnlyLeft,
    OnlyRight,
    LeftNewer,
    RightNewer,
    /// Different contents, and the dates don't tell which is newer
    Differ,
    /// A file here and a folder there. Nobody can tell what that should become.
    Clash,
    Same,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    /// Below both folders, with `/` between its parts
    pub path: String,
    pub left: Option<Side>,
    pub right: Option<Side>,
    pub state: State,
}

/// What should happen to a row
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Way {
    #[default]
    Leave,
    ToRight,
    ToLeft,
    RemoveLeft,
    RemoveRight,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Plan {
    /// Copy what is missing or older on the right. Removes nothing.
    UpdateRight,
    UpdateLeft,
    /// The newer one wins, both ways. Removes nothing.
    Both,
    /// Make the right exactly like the left, which also removes things.
    MirrorRight,
    Nothing,
}

impl Plan {
    pub fn way(self, state: State) -> Way {
        use {Plan::*, State::*, Way::*};
        match (self, state) {
            (_, Same | Clash) | (Nothing, _) => Leave,
            (UpdateRight, OnlyLeft | LeftNewer) => ToRight,
            (UpdateLeft, OnlyRight | RightNewer) => ToLeft,
            (Both, OnlyLeft | LeftNewer) => ToRight,
            (Both, OnlyRight | RightNewer) => ToLeft,
            (MirrorRight, OnlyRight) => RemoveRight,
            (MirrorRight, _) => ToRight,
            // Two different files of the same age: nobody but the person can tell.
            _ => Leave,
        }
    }
}

impl Way {
    /// Whether this can be done with such a row
    pub fn fits(self, state: State) -> bool {
        use State::*;
        match self {
            Way::Leave => true,
            Way::ToRight => !matches!(state, OnlyRight | Clash | Same),
            Way::ToLeft => !matches!(state, OnlyLeft | Clash | Same),
            Way::RemoveLeft => state == OnlyLeft,
            Way::RemoveRight => state == OnlyRight,
        }
    }

    /// The next one that fits, for switching with one key
    pub fn next(self, state: State) -> Way {
        const ALL: [Way; 5] = [Way::Leave, Way::ToRight, Way::ToLeft, Way::RemoveLeft, Way::RemoveRight];
        let at = ALL.iter().position(|w| *w == self).unwrap_or(0);
        (1..=5).map(|n| ALL[(at + n) % 5]).find(|w| w.fits(state)).unwrap_or(Way::Leave)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Options {
    /// Read files of the same size, instead of trusting their dates.
    pub contents: bool,
    /// Names that are left out, such as `.git, *.tmp`
    pub without: String,
}

impl Default for Options {
    fn default() -> Self {
        Self { contents: false, without: ".DS_Store, Thumbs.db".into() }
    }
}

/// How far it is
#[derive(Default)]
pub struct Looking {
    pub ticker: crate::fs::Ticker,
    pub sum: Counting,
    /// Bytes to read, when contents are compared
    pub total: std::sync::atomic::AtomicU64,
    pub unread: AtomicUsize,
}

type Tree = HashMap<String, Side>;

fn read(fs: &dyn Fs, root: &Path, options: &Options, looking: &Looking) -> io::Result<Tree> {
    fs.list(root)?; // Says so at once if there is nothing to read.
    let without: Vec<String> =
        options.without.split([',', ' ']).filter(|w| !w.is_empty()).map(str::to_lowercase).collect();
    let wanted = |l: &Listing, i: usize| {
        let name = String::from_utf8_lossy(l.name_bytes(i)).to_lowercase();
        // Copies on their way are nobody's files yet.
        !without.iter().any(|w| crate::filter::glob(w, &name))
            && !(name.starts_with(".yonder-") && name.ends_with(".part"))
    };
    let tree: Mutex<Tree> = Mutex::default();
    let visit = |dir: &Path, l: &Listing| {
        let below = below(root, dir);
        let mut found = Vec::with_capacity(l.len());
        for (i, e) in l.entries.iter().enumerate().filter(|(i, _)| wanted(l, *i)) {
            let name = l.name(i).to_string_lossy();
            let path = if below.is_empty() { name.into_owned() } else { format!("{below}/{name}") };
            let size = if e.kind == Kind::File { e.size } else { 0 };
            found.push((path, Side { kind: e.kind, size, modified: e.modified, files: 0 }));
        }
        looking.sum.files.fetch_add(found.iter().filter(|f| f.1.kind != Kind::Dir).count() as u64, Relaxed);
        tree.lock().extend(found);
    };
    walk(fs, root, &looking.ticker.stop, &|_, l, i| wanted(l, i), &visit, &|_, _| {
        looking.unread.fetch_add(1, Relaxed);
    });
    looking.ticker.check()?;
    Ok(tree.into_inner())
}

fn below(root: &Path, dir: &Path) -> String {
    let below = dir.strip_prefix(root).unwrap_or(dir).to_string_lossy().into_owned();
    if cfg!(windows) { below.replace('\\', "/") } else { below }
}

/// Compares two folders. A folder that is only on one side is one row, whatever is in it.
pub fn compare(
    hub: &Hub,
    left: &Location,
    right: &Location,
    options: &Options,
    looking: &Looking,
) -> io::Result<Vec<Row>> {
    let (a, b) = (hub.fs(&left.source, Lane::Transfer)?, hub.fs(&right.source, Lane::Transfer)?);
    let (at_a, at_b) = (a.resolve(&left.path), b.resolve(&right.path));
    let (one, two) = std::thread::scope(|scope| {
        let other = scope.spawn(|| read(&*b, &at_b, options, looking));
        (read(&*a, &at_a, options, looking), other.join().unwrap())
    });
    let (one, mut two) = (one?, two?);
    if looking.unread.load(Relaxed) > 0 {
        // What can't be seen would look as if it were missing.
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Some folders couldn't be read, so comparing them wouldn't be reliable",
        ));
    }
    let storage = (left.source.is_storage(), right.source.is_storage());
    let mut rows: Vec<Row> = one
        .into_iter()
        .map(|(path, l)| {
            let right = two.remove(&path);
            let state = right.map_or(State::OnlyLeft, |r| judge(&l, &r, storage));
            Row { path, left: Some(l), right, state }
        })
        .collect();
    rows.extend(two.into_iter().map(|(path, r)| Row { path, left: None, right: Some(r), state: State::OnlyRight }));
    // With a slash counting as the smallest, a folder is followed by what is in it.
    rows.sort_by(|x, y| x.path.split('/').cmp(y.path.split('/')));

    by_contents(hub, left, &at_a, right, &at_b, &mut rows, options, looking)?;
    let mut out: Vec<Row> = Vec::with_capacity(rows.len());
    for row in rows {
        if let Some(top) = out.last_mut()
            && matches!(top.state, State::OnlyLeft | State::OnlyRight | State::Clash)
            && row.path.strip_prefix(&*top.path).is_some_and(|r| r.starts_with('/'))
        {
            let side = [&mut top.left, &mut top.right].into_iter().flatten().find(|s| s.kind == Kind::Dir);
            let Some((whole, part)) = side.zip(row.left.or(row.right)) else { continue };
            whole.size += part.size;
            whole.files += (part.kind != Kind::Dir) as u64;
            continue;
        }
        let folders = [row.left, row.right].iter().flatten().all(|s| s.kind == Kind::Dir);
        if row.state == State::Same && folders {
            continue; // What matters is in it.
        }
        out.push(row);
    }
    Ok(out)
}

fn judge(l: &Side, r: &Side, storage: (bool, bool)) -> State {
    match (l.kind, r.kind) {
        (Kind::Dir, Kind::Dir) => return State::Same,
        (Kind::Dir, _) | (_, Kind::Dir) => return State::Clash,
        (Kind::Link, Kind::Link) => return State::Same,
        _ => {}
    }
    let newer = l.modified - r.modified;
    if l.size == r.size {
        // Storage gives a file the date it arrived there.
        let same = match storage {
            (false, false) => newer.abs() <= SLACK,
            (true, true) => true,
            (true, false) => newer >= -SLACK,
            (false, true) => newer <= SLACK,
        };
        if same {
            return State::Same;
        }
    }
    match newer {
        n if n > SLACK => State::LeftNewer,
        n if n < -SLACK => State::RightNewer,
        _ => State::Differ,
    }
}

/// Reads files of the same size and says which are the same, whatever their dates.
#[allow(clippy::too_many_arguments)]
fn by_contents(
    hub: &Hub,
    left: &Location,
    at_a: &Path,
    right: &Location,
    at_b: &Path,
    rows: &mut [Row],
    options: &Options,
    looking: &Looking,
) -> io::Result<()> {
    if !options.contents {
        return Ok(());
    }
    let pick: Vec<usize> = (0..rows.len())
        .filter(|&i| match (rows[i].left, rows[i].right) {
            (Some(l), Some(r)) => l.kind == Kind::File && r.kind == Kind::File && l.size == r.size && l.size > 0,
            _ => false,
        })
        .collect();
    let list = |fs_root: &Path, source| -> Vec<(PathBuf, u64)> {
        let path = |row: &Row| row.path.split('/').fold(fs_root.to_path_buf(), |p, n| join(source, &p, n.as_ref()));
        pick.iter().map(|&i| (path(&rows[i]), rows[i].left.map_or(0, |l| l.size))).collect()
    };
    let (one, two) = (list(at_a, &left.source), list(at_b, &right.source));
    looking.total.store(2 * one.iter().map(|f| f.1).sum::<u64>(), Relaxed);
    let (hashes_a, hashes_b) = (Mutex::new(vec![None; one.len()]), Mutex::new(vec![None; two.len()]));
    std::thread::scope(|scope| {
        let ticker = &looking.ticker;
        let (hashes_b, two) = (&hashes_b, &two);
        let other = scope
            .spawn(move || hash(hub, &right.source, two, Part::Whole, ticker, &|i, h| hashes_b.lock()[i] = h.ok()));
        let result = hash(hub, &left.source, &one, Part::Whole, ticker, &|i, h| hashes_a.lock()[i] = h.ok());
        result.and(other.join().unwrap())
    })?;
    for ((&i, a), b) in pick.iter().zip(hashes_a.into_inner()).zip(hashes_b.into_inner()) {
        let row = &mut rows[i];
        row.state = match (a, b, row.state) {
            (Some(a), Some(b), _) if a == b => State::Same,
            // One that can't be read isn't the same as anything.
            (_, _, State::Same) => State::Differ,
            (_, _, state) => state,
        };
    }
    Ok(())
}

/// The work that brings it about. Copies come first, so that nothing is removed if they fail.
pub fn tasks(left: &Location, right: &Location, rows: &[(&Row, Way)]) -> Vec<Task> {
    let at = |root: &Location, path: &str| path.split('/').fold(root.clone(), |l, n| l.join(n.as_ref()));
    let mut out = Vec::new();
    for (way, from, to) in [(Way::ToRight, left, right), (Way::ToLeft, right, left)] {
        let targets: Vec<(Location, Location)> = rows
            .iter()
            .filter(|(row, w)| *w == way && way.fits(row.state))
            .map(|(row, _)| (at(from, &row.path), at(to, &row.path)))
            .collect();
        if !targets.is_empty() {
            let items = targets.iter().map(|(from, _)| from.clone()).collect();
            out.push(Task { targets, ..Task::new(Action::Copy, items, Some(to.clone())) });
        }
    }
    for (way, root) in [(Way::RemoveLeft, left), (Way::RemoveRight, right)] {
        let items: Vec<Location> = rows
            .iter()
            .filter(|(row, w)| *w == way && way.fits(row.state))
            .map(|(row, _)| at(root, &row.path))
            .collect();
        if !items.is_empty() {
            let action = if root.source.is_remote() || root.source.is_root() { Action::Delete } else { Action::Trash };
            out.push(Task::new(action, items, None));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::local::Local;
    use crate::ops::{Choice, Progress, run};
    use std::sync::Arc;

    const T: i64 = 1_700_000_000;

    fn write(path: &Path, text: &str, modified: i64) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
        Local.set_modified(path, modified).unwrap();
    }

    #[test]
    fn compares_and_makes_alike() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let (l, r) = (root.join("l"), root.join("r"));
        write(&l.join("same"), "same", T);
        write(&r.join("same"), "same", T + 1);
        write(&l.join("sub/newer here"), "2", T + 100);
        write(&r.join("sub/newer here"), "1", T);
        write(&l.join("sub/newer there"), "1", T);
        write(&r.join("sub/newer there"), "22", T + 100);
        write(&l.join("differ"), "1", T);
        write(&r.join("differ"), "22", T);
        write(&l.join("touched"), "same words", T);
        write(&r.join("touched"), "same words", T + 500);
        write(&l.join("only/here/a"), "aa", T);
        write(&l.join("only/here/b"), "bb", T);
        write(&r.join("sub/only there"), "x", T);
        write(&l.join("clash"), "file", T);
        write(&r.join("clash/inside"), "folder", T);
        write(&r.join(".DS_Store"), "x", T);
        let hub = Hub::new(Default::default(), Arc::new(|_| None));
        let (left, right) = (Location::local(&l), Location::local(&r));
        let look = |contents| {
            let options = Options { contents, ..Default::default() };
            compare(&hub, &left, &right, &options, &Looking::default()).unwrap()
        };
        let states = |rows: &[Row]| rows.iter().map(|r| (r.path.clone(), r.state)).collect::<HashMap<_, _>>();
        let rows = look(false);
        let s = states(&rows);
        use State::*;
        let wanted = [
            ("same", Same),
            ("sub/newer here", LeftNewer),
            ("sub/newer there", RightNewer),
            ("differ", Differ),
            ("touched", RightNewer),
            ("only", OnlyLeft),
            ("sub/only there", OnlyRight),
            ("clash", Clash),
        ];
        assert_eq!(s, wanted.map(|(p, s)| (p.to_string(), s)).into());
        let only = rows.iter().find(|r| r.path == "only").unwrap().left.unwrap();
        assert_eq!((only.files, only.size), (2, 4));
        assert_eq!(states(&look(true))["touched"], Same);

        // Bringing the right up to date removes nothing there.
        let go = |plan: Plan| {
            let rows = look(true);
            let ways: Vec<(&Row, Way)> = rows.iter().map(|r| (r, plan.way(r.state))).collect();
            for task in tasks(&left, &right, &ways) {
                let out = run(&hub, &task, &Progress::default(), &|_| Some((Choice::Replace, true)));
                assert!(out.problems.is_empty(), "{:?}", out.problems);
            }
        };
        let read = |p: PathBuf| std::fs::read_to_string(p).unwrap();
        go(Plan::UpdateRight);
        assert_eq!((read(r.join("sub/newer here")), read(r.join("only/here/b"))), ("2".into(), "bb".into()));
        assert_eq!((read(r.join("sub/newer there")), read(r.join("sub/only there"))), ("22".into(), "x".into()));
        go(Plan::Both);
        assert_eq!((read(l.join("sub/newer there")), read(l.join("sub/only there"))), ("22".into(), "x".into()));
        write(&r.join("extra"), "x", T);
        std::fs::remove_file(l.join("clash")).unwrap();
        // No trash of the person's may be touched here, so this only looks at what would be done.
        let rows = look(true);
        let ways: Vec<(&Row, Way)> = rows.iter().map(|r| (r, Plan::MirrorRight.way(r.state))).collect();
        let tasks = tasks(&left, &right, &ways);
        assert_eq!(tasks.iter().map(|t| t.action).collect::<Vec<_>>(), [Action::Copy, Action::Trash]);
        assert_eq!(tasks[1].items, [Location::local(r.join("clash")), Location::local(r.join("extra"))]);
    }

    #[test]
    fn storage_has_its_own_dates() {
        let side = |modified| Side { kind: Kind::File, size: 5, modified, files: 0 };
        assert_eq!(judge(&side(T), &side(T + 900), (false, true)), State::Same);
        assert_eq!(judge(&side(T + 900), &side(T), (false, true)), State::LeftNewer);
        assert_eq!(judge(&side(T + 900), &side(T), (true, false)), State::Same);
        assert_eq!(judge(&side(T), &side(T + 900), (false, false)), State::RightNewer);
    }

    #[test]
    fn ways_that_fit() {
        assert_eq!(Way::Leave.next(State::OnlyRight), Way::ToLeft);
        assert_eq!(Way::ToLeft.next(State::OnlyRight), Way::RemoveRight);
        assert_eq!(Way::RemoveRight.next(State::OnlyRight), Way::Leave);
        assert_eq!(Way::Leave.next(State::Clash), Way::Leave);
        assert!(!Way::RemoveLeft.fits(State::LeftNewer), "only what is on one side alone can go");
    }
}

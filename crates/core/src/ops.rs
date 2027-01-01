//! Copying, moving and deleting.
//!
//! Three rules keep files safe. Nothing is overwritten unless the person said so. A file only gets its name once it has
//! arrived completely. And when moving, an original is removed only after its copy is complete.
//!
//! A connection that breaks doesn't end a copy. It connects again, and a large file goes on where it stopped. If that
//! doesn't help, [`Outcome::unfinished`] holds what is needed to go on another time.

use crate::config::Unfinished;
use crate::entry::{Kind, extension};
use crate::fs::{Fs, Meta, Ticker, is_stopped, plain, refused_by, stopped};
use crate::place::{Location, Source, join};
use crate::ssh::{Hub, Lane};
use parking_lot::Mutex;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::Relaxed};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Copy,
    Move,
    /// To this computer's trash
    Trash,
    /// For good
    Delete,
    /// Many at once, all in one folder. The new names are in [`Task::targets`].
    Rename,
    Extract,
    /// Into one new archive called [`Task::name`]
    Compress(crate::archive::Format),
}

#[derive(Clone, Debug)]
pub struct Task {
    pub action: Action,
    pub items: Vec<Location>,
    /// The folder to copy or move into
    pub into: Option<Location>,
    /// A copy that broke off earlier, to go on with
    pub again: Option<Unfinished>,
    /// Where items go, for those that don't simply go into `into`
    pub targets: Vec<(Location, Location)>,
    /// What to call a new archive, without its ending
    pub name: String,
    /// Copies without the folders that a tool can make again, see [`crate::heavy::is_made`]
    pub without_made: bool,
    /// The second try, as administrator
    pub raised: bool,
}

impl Task {
    pub fn new(action: Action, items: Vec<Location>, into: Option<Location>) -> Self {
        Self {
            action,
            items,
            into,
            again: None,
            targets: Vec::new(),
            name: String::new(),
            without_made: false,
            raised: false,
        }
    }

    /// Goes on with a copy that broke off.
    pub fn again(from: Unfinished) -> Self {
        let action = if from.moving { Action::Move } else { Action::Copy };
        let without_made = from.without_made;
        Self { again: Some(from.clone()), without_made, ..Self::new(action, from.items, Some(from.into)) }
    }

    /// What is left to do because rights were missing, as the administrator of the places that refused. None if that
    /// isn't what went wrong. There is no trash for an administrator, so what was meant for it is deleted for good.
    pub fn as_admin(&self, out: &Outcome, progress: &Progress) -> Option<Self> {
        if self.raised || out.refused.is_empty() || out.stopped || out.unfinished.is_some() {
            return None;
        }
        let up =
            |l: &Location| l.with_root(l.source.is_root() || out.refused.iter().any(|r| r.same_machine(&l.source)));
        let pairs = |all: &[(Location, Location)]| all.iter().map(|(a, b)| (up(a), up(b))).collect::<Vec<_>>();
        let left = self.items.iter().filter(|i| !out.done.iter().any(|(done, _)| done == *i));
        let items: Vec<Location> = left.map(up).collect();
        let into = self.into.as_ref().map(up);
        let action = if self.action == Action::Trash { Action::Delete } else { self.action };
        // What has arrived already isn't copied a second time, and nobody is asked again where it goes.
        let again = match (action, &into) {
            (Action::Copy | Action::Move, Some(into)) => Some(Unfinished {
                moving: action == Action::Move,
                items: items.clone(),
                into: into.clone(),
                targets: pairs(&progress.targets.lock()),
                parts: Vec::new(),
                without_made: self.without_made,
            }),
            _ => None,
        };
        let targets = pairs(&self.targets);
        let (name, without_made) = (self.name.clone(), self.without_made);
        Some(Self { action, items, into, again, targets, name, without_made, raised: true })
    }
}

#[derive(Default)]
pub struct Progress {
    pub ticker: Ticker,
    pub total_bytes: AtomicU64,
    pub files: AtomicU64,
    pub total_files: AtomicU64,
    /// Whether the totals are still growing
    pub counting: AtomicBool,
    pub current: Mutex<String>,
    /// Said instead of the usual, such as while the connection is gone
    pub note: Mutex<Option<String>>,
    /// Files that are being written, and not complete yet
    pub parts: Mutex<HashSet<Location>>,
    /// Where each item goes, once that is decided
    pub targets: Mutex<Vec<(Location, Location)>>,
}

impl Progress {
    /// Back to nothing done, for another try.
    pub fn reset(&self) {
        for number in [&self.ticker.bytes, &self.total_bytes, &self.files, &self.total_files] {
            number.store(0, Relaxed);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Choice {
    /// Put the new file in the old one's place. For two folders: put the contents together.
    Replace,
    KeepBoth,
    Skip,
}

/// Something is already there.
#[derive(Clone, Debug)]
pub struct Clash {
    pub from: Location,
    pub to: Location,
    pub new: Meta,
    pub old: Meta,
}

impl Clash {
    pub fn both_folders(&self) -> bool {
        self.new.kind == Kind::Dir && self.old.kind == Kind::Dir
    }

    /// A folder never gives way to a file, nor a file to a folder. That would delete more than anyone expects.
    pub fn can_replace(&self) -> bool {
        (self.new.kind == Kind::Dir) == (self.old.kind == Kind::Dir)
    }
}

/// Decides what happens on a clash, and whether that goes for the rest too. None stops everything.
pub type Judge<'a> = &'a (dyn Fn(&Clash) -> Option<(Choice, bool)> + Sync);

#[derive(Debug, Default)]
pub struct Outcome {
    /// Where each item went. For the trash, where it is there, if the system says.
    pub done: Vec<(Location, Option<Location>)>,
    /// How many of those replaced something or were put together with a folder that was there. That can't be undone.
    pub mixed: usize,
    pub problems: Vec<(Location, String)>,
    /// Places where the person has too few rights, and an administrator may have enough
    pub refused: BTreeSet<Source>,
    pub skipped: usize,
    pub stopped: bool,
    /// The connection broke, and this is how to go on.
    pub unfinished: Option<Unfinished>,
}

impl Outcome {
    fn failed(&mut self, place: &Location, e: &io::Error) {
        self.refused.extend(helped_by_admin(e, &place.path));
        self.problems.push((place.clone(), plain(e, &place.path)));
    }

    /// Adds what the second try, as administrator, has done. It went through everything that hadn't worked.
    pub fn then(&mut self, second: Outcome) {
        self.done.extend(second.done);
        self.mixed += second.mixed;
        self.skipped += second.skipped;
        (self.problems, self.refused) = (second.problems, second.refused);
        (self.stopped, self.unfinished) = (second.stopped, second.unfinished);
    }
}

/// The place whose administrator could do what just failed, if there is one.
pub fn helped_by_admin(e: &io::Error, path: &Path) -> Option<Source> {
    refused_by(e).filter(|source| source.can_be_root() && !crate::fs::is_private(e, path))
}

/// Does something with the files of `source`. If the person has too few rights for it, `may` asks whether to do it as
/// administrator. Also tells as who it was done.
pub fn with_rights<T>(
    hub: &Hub,
    source: &Source,
    lane: Lane,
    path: &Path,
    may: impl FnOnce(&Source) -> bool,
    work: impl Fn(&dyn Fs) -> io::Result<T>,
) -> (io::Result<T>, Source) {
    let first = hub.fs(source, lane).and_then(|fs| work(&*fs));
    // A refusal by this computer, while it reads what is to be saved on a server, isn't the server's.
    let refused = first.as_ref().err().and_then(|e| helped_by_admin(e, path)).filter(|r| r == source);
    let Some(refused) = refused else { return (first, source.clone()) };
    if !may(&refused) {
        return (Err(stopped()), source.clone());
    }
    let root = source.with_root(true);
    (hub.fs(&root, lane).and_then(|fs| work(&*fs)), root)
}

/// Whether an error means that the connection is gone, and not that something is wrong with the file.
fn is_break(e: &io::Error) -> bool {
    use io::ErrorKind::*;
    matches!(
        e.kind(),
        ConnectionAborted | ConnectionReset | TimedOut | HostUnreachable | NetworkUnreachable | NetworkDown
    )
}

/// How long to wait before each new try, in seconds. Together about two minutes.
const WAITS: [u64; 7] = [1, 2, 5, 10, 20, 30, 45];

/// Copies from one place, and goes on when the connection comes back.
fn transfer(
    hub: &Hub,
    task: &Task,
    source: &Source,
    into: &Location,
    progress: &Progress,
    judge: Judge,
    out: &mut Outcome,
) {
    let moving = task.action == Action::Move;
    let mut items: Vec<&Location> = task.items.iter().filter(|i| i.source == *source).collect();
    let kept = Mutex::new(Kept { again: task.again.is_some(), ..Default::default() });
    progress.parts.lock().clear();
    kept.lock().targets.extend(task.targets.iter().map(|(from, to)| (from.path.clone(), to.path.clone())));
    if let Some(earlier) = &task.again {
        progress.parts.lock().extend(earlier.parts.iter().cloned());
        let mut kept = kept.lock();
        kept.targets.extend(earlier.targets.iter().map(|(from, to)| (from.path.clone(), to.path.clone())));
    }
    let mut why = String::new();
    for wait in WAITS.iter().map(Some).chain([None]) {
        let ends = hub.fs(source, Lane::Transfer).and_then(|a| Ok((a, hub.fs(&into.source, Lane::Transfer)?)));
        let first = !kept.lock().again;
        match ends {
            Ok((from, to)) => {
                *progress.note.lock() = None;
                let work = Transfer::new(&*from, &*to, task, progress, judge, &kept);
                let before = out.done.len();
                work.run(&items, into, out);
                let Some(broke) = work.broken.into_inner() else {
                    // What broke off in between has arrived by now, or was removed.
                    return progress.parts.lock().clear();
                };
                why = broke;
                items.retain(|i| !out.done[before..].iter().any(|(done, _)| done == *i));
            }
            // Never got in at all, or isn't let in: waiting doesn't help.
            Err(e) if first || e.kind() == io::ErrorKind::PermissionDenied => {
                items.iter().for_each(|i| out.failed(i, &e));
                // Not let in as administrator either: that isn't a copy which broke off.
                if first || task.raised {
                    return;
                }
                break;
            }
            Err(e) => why = e.to_string(),
        }
        kept.lock().again = true;
        let Some(wait) = wait else { break };
        for left in (1..=*wait).rev() {
            *progress.note.lock() = Some(format!("The connection broke. Trying again in {left} s"));
            for _ in 0..10 {
                if progress.ticker.check().is_err() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
        }
        if progress.ticker.check().is_err() {
            break;
        }
        *progress.note.lock() = Some("Connecting again…".into());
    }
    *progress.note.lock() = None;
    if !out.problems.iter().any(|(p, _)| items.contains(&p)) && progress.ticker.check().is_ok() {
        out.problems.extend(items.first().map(|i| ((*i).clone(), why)));
    }
    let rest: Vec<Location> = items.into_iter().cloned().collect();
    if rest.is_empty() {
        return;
    }
    let mut targets = progress.targets.lock().clone();
    targets.retain(|(from, _)| rest.contains(from));
    let parts = progress.parts.lock().iter().cloned().collect();
    let more = Unfinished { moving, items: rest, into: into.clone(), targets, parts, without_made: task.without_made };
    match &mut out.unfinished {
        // Items can come from several servers.
        Some(all) => {
            all.items.extend(more.items);
            all.targets.extend(more.targets);
            all.parts.extend(more.parts);
        }
        None => out.unfinished = Some(more),
    }
}

/// Removes the incomplete files of a copy that nobody wants to go on with.
pub fn forget(hub: &Hub, unfinished: &Unfinished) -> io::Result<()> {
    for part in &unfinished.parts {
        // Only what has our own kind of name. A small file has its real one, and may be something else by now.
        if part.path.file_name().is_some_and(is_part) {
            match hub.fs(&part.source, Lane::Transfer)?.remove_file(&part.path) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
                _ => {}
            }
        }
    }
    Ok(())
}

pub fn run(hub: &Hub, task: &Task, progress: &Progress, judge: Judge) -> Outcome {
    let mut out = Outcome::default();
    progress.counting.store(true, Relaxed);
    match task.action {
        Action::Copy | Action::Move => {
            let Some(into) = &task.into else { return out };
            // Items can come from several places.
            let mut sources: Vec<Source> = task.items.iter().map(|i| i.source.clone()).collect();
            sources.sort();
            sources.dedup();
            for source in sources {
                // Says so at once, instead of for each file, or after the copy when only the originals are left to remove.
                let fine = hub.locks.check(&into.source).and_then(|()| match task.action {
                    Action::Move => hub.locks.check(&source),
                    _ => Ok(()),
                });
                match fine {
                    Ok(()) => transfer(hub, task, &source, into, progress, judge, &mut out),
                    Err(e) => {
                        task.items.iter().filter(|i| i.source == source).for_each(|i| out.failed(i, &e));
                    }
                }
            }
        }
        Action::Trash => {
            progress.total_files.store(task.items.len() as u64, Relaxed);
            for item in &task.items {
                if progress.ticker.check().is_err() {
                    break;
                }
                *progress.current.lock() = item.name();
                if item.source != Source::LOCAL {
                    out.problems.push((item.clone(), "Only files on this computer can go to the trash".into()));
                    continue;
                }
                match crate::local::trash(&item.path) {
                    Ok(went) => out.done.push((item.clone(), went.map(Location::local))),
                    Err(e) => out.failed(item, &e),
                }
                progress.files.fetch_add(1, Relaxed);
            }
        }
        Action::Delete => {
            for item in &task.items {
                match crate::away::delete(hub, item, progress) {
                    Ok(problems) if problems.is_empty() => out.done.push((item.clone(), None)),
                    Ok(problems) => {
                        let at = |path| Location::new(item.source.clone(), path);
                        problems.into_iter().for_each(|(path, e)| out.failed(&at(path), &e));
                    }
                    Err(e) if is_stopped(&e) => break,
                    Err(e) => out.failed(item, &e),
                }
            }
        }
        Action::Rename => {
            let result = rename(hub, task, progress);
            match result {
                Ok(()) => out.done.extend(task.targets.iter().map(|(from, to)| (from.clone(), Some(to.clone())))),
                Err(e) => settle_all(&mut out, &task.items, e),
            }
        }
        Action::Extract => {
            let Some(into) = &task.into else { return out };
            progress.counting.store(false, Relaxed);
            for item in &task.items {
                match crate::archive::extract(hub, item, into, progress) {
                    Ok(made) => out.done.push((item.clone(), Some(made))),
                    Err(e) if is_stopped(&e) => break,
                    Err(e) => out.failed(item, &e),
                }
            }
        }
        Action::Compress(format) => {
            let Some(into) = &task.into else { return out };
            progress.counting.store(false, Relaxed);
            match crate::archive::compress(hub, &task.items, into, &task.name, format, progress) {
                Ok(made) => out.done.extend(task.items.first().map(|i| (i.clone(), Some(made)))),
                Err(e) => settle_all(&mut out, &task.items, e),
            }
        }
    }
    progress.counting.store(false, Relaxed);
    out.stopped = progress.ticker.check().is_err();
    out
}

/// One problem for the work as a whole
fn settle_all(out: &mut Outcome, items: &[Location], e: io::Error) {
    if let Some(first) = items.first().filter(|_| !is_stopped(&e)) {
        out.failed(first, &e);
    }
}

fn rename(hub: &Hub, task: &Task, progress: &Progress) -> io::Result<()> {
    let bad = || io::Error::new(io::ErrorKind::InvalidInput, "Only things in one folder can be renamed together");
    let dir = task.items.first().and_then(Location::parent).ok_or_else(bad)?;
    hub.locks.check(&dir.source)?;
    let mut pairs = Vec::with_capacity(task.targets.len());
    for (from, to) in &task.targets {
        let names = from.path.file_name().zip(to.path.file_name()).ok_or_else(bad)?;
        if from.parent().as_ref() != Some(&dir) || to.parent().as_ref() != Some(&dir) {
            return Err(bad());
        }
        pairs.push((names.0.to_os_string(), names.1.to_os_string()));
    }
    crate::rename::apply(&*hub.fs(&dir.source, Lane::Transfer)?, &dir.path, &pairs, progress)
}

/// What became of a copy that was changed here and belongs back on its server.
#[derive(Debug, PartialEq)]
pub enum SavedBack {
    Saved(Meta),
    /// The original was changed too, in the meantime. Nothing was written.
    Changed(Meta),
}

/// Puts a changed copy back into the file it came from. Writes into the file instead of replacing it, so that it keeps
/// its owner, its rights and its other names. The copy stays, so nothing is lost if the connection breaks halfway.
pub fn save_back(copy: &Path, fs: &dyn Fs, path: &Path, seen: Option<&Meta>) -> io::Result<SavedBack> {
    let now = fs.stat(path, true)?;
    if seen.is_some_and(|seen| (seen.size, seen.modified) != (now.size, now.modified)) {
        return Ok(SavedBack::Changed(now));
    }
    let mut from = std::fs::File::open(copy)?;
    let mut to = fs.overwrite(path)?;
    let mut buffer = vec![0; 256 * 1024];
    let mut size = 0;
    loop {
        match from.read(&mut buffer)? {
            0 => break,
            n => {
                to.write(&buffer[..n])?;
                size += n as u64;
            }
        }
    }
    to.finish()?;
    let after = fs.stat(path, true)?;
    if after.size != size {
        return Err(io::Error::other(format!("Only {} of {} bytes arrived", after.size, size)));
    }
    Ok(SavedBack::Saved(after))
}

/// Runs `work` on every item with as many threads as the file system likes.
fn in_parallel<T: Sync>(items: &[T], threads: usize, work: impl Fn(&T) + Sync) {
    let next = AtomicUsize::new(0);
    let run = || {
        while let Some(item) = items.get(next.fetch_add(1, Relaxed)) {
            work(item);
        }
    };
    std::thread::scope(|scope| {
        for _ in 1..threads.min(items.len()) {
            scope.spawn(run);
        }
        run();
    });
}

/// Whether deleting `path` would be a disaster: the whole disk, the home folder or one above it, or a system folder.
/// Only looks at the text of the path, so that it can be checked without going near a real folder.
pub fn is_protected(path: &Path, home: &Path) -> bool {
    use std::path::Component;
    const SYSTEM: [&str; 28] = [
        "applications",
        "bin",
        "boot",
        "cores",
        "dev",
        "etc",
        "home",
        "lib",
        "lib32",
        "lib64",
        "library",
        "opt",
        "private",
        "proc",
        "program files",
        "program files (x86)",
        "programdata",
        "root",
        "run",
        "sbin",
        "srv",
        "sys",
        "system",
        "users",
        "usr",
        "var",
        "volumes",
        "windows",
    ];
    let mut names = Vec::new();
    for part in path.components() {
        match part {
            Component::Normal(name) => names.push(name.to_string_lossy().to_lowercase()),
            // Where `..` leads can't be told from the text.
            Component::ParentDir | Component::CurDir => return true,
            Component::RootDir | Component::Prefix(_) => {}
        }
    }
    !path.has_root()
        || names.is_empty()
        || (names.len() == 1 && SYSTEM.contains(&names[0].as_str()))
        || home.starts_with(path)
}

/// Deletes a file, or a folder with everything in it. Links are removed, never followed.
pub fn delete(fs: &dyn Fs, path: &Path, progress: &Progress) -> io::Result<Vec<(PathBuf, io::Error)>> {
    if is_protected(path, &fs.home()) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "Yonder won't delete this folder as a whole"));
    }
    progress.ticker.check()?;
    *progress.current.lock() = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
    if fs.stat(path, false)?.kind != Kind::Dir {
        progress.total_files.fetch_add(1, Relaxed);
        fs.remove_file(path)?;
        progress.files.fetch_add(1, Relaxed);
        return Ok(Vec::new());
    }
    let (files, dirs, problems) = (Mutex::new(Vec::new()), Mutex::new(Vec::new()), Mutex::new(Vec::new()));
    crate::walk::walk(
        fs,
        path,
        &progress.ticker.stop,
        &|_, _, _| true,
        &|dir, listing| {
            let found: Vec<PathBuf> = (0..listing.len())
                .filter(|&i| listing.entries[i].kind != Kind::Dir)
                .map(|i| join(fs.source(), dir, listing.name(i)))
                .collect();
            progress.total_files.fetch_add(found.len() as u64, Relaxed);
            files.lock().extend(found);
            dirs.lock().push(dir.to_path_buf());
        },
        &|dir, e| problems.lock().push((dir.to_path_buf(), e)),
    );
    let settle = |path: &Path, file: bool, result: io::Result<()>| match result {
        Ok(()) => _ = progress.files.fetch_add(file as u64, Relaxed),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {} // Someone else was quicker.
        Err(e) => problems.lock().push((path.to_path_buf(), e)),
    };
    let files = files.into_inner();
    let batches: Vec<&[PathBuf]> = files.chunks(64).collect();
    in_parallel(&batches, fs.parallel(), |batch| {
        if progress.ticker.check().is_ok() {
            fs.remove_files(batch, &mut |path, result| settle(path, true, result));
        }
    });
    // The deepest folders first, one level at a time
    if problems.lock().is_empty() {
        let mut dirs = dirs.into_inner();
        let depth = |p: &PathBuf| p.components().count();
        dirs.sort_by_key(|p| std::cmp::Reverse(depth(p)));
        for level in dirs.chunk_by(|a, b| depth(a) == depth(b)) {
            in_parallel(level, fs.parallel(), |path| {
                if progress.ticker.check().is_ok() {
                    settle(path, false, fs.remove_dir(path));
                }
            });
        }
    }
    progress.ticker.check()?;
    Ok(problems.into_inner())
}

/// `report.pdf` becomes `report copy.pdf`, then `report copy 2.pdf`.
pub fn copy_name(name: &OsStr, n: usize, dir: bool) -> OsString {
    let bytes = name.as_encoded_bytes();
    let ext = if dir { 0 } else { extension(bytes).len() };
    // `archive.tar.gz` keeps both parts.
    let tail = match ext {
        0 => 0,
        _ if bytes[..bytes.len() - ext - 1].ends_with(b".tar") => ext + 5,
        _ => ext + 1,
    };
    let (stem, tail) = bytes.split_at(bytes.len() - tail);
    let middle = if n == 1 { " copy".to_string() } else { format!(" copy {n}") };
    let whole = [stem, middle.as_bytes(), tail].concat();
    // SAFETY: the cuts are next to a dot, and what is added is plain text.
    unsafe { OsString::from_encoded_bytes_unchecked(whole) }
}

/// A name for a file that hasn't arrived completely.
pub(crate) fn part_name() -> OsString {
    use std::hash::{BuildHasher, Hasher};
    let n = std::collections::hash_map::RandomState::new().build_hasher().finish();
    format!(".yonder-{n:016x}.part").into()
}

/// The same name each time for the same file on its way to the same place, so that it is found again.
fn steady_name(from: &Location, meta: &Meta, to: &Path) -> OsString {
    let to = to.to_string_lossy();
    let key = crate::cache::Shelf::key(&[&from.to_string(), &meta.size, &meta.modified, &&*to]);
    format!(".yonder-{}.part", &key[..16]).into()
}

fn is_part(name: &OsStr) -> bool {
    let name = name.to_string_lossy();
    name.strip_prefix(".yonder-")
        .and_then(|n| n.strip_suffix(".part"))
        .is_some_and(|n| n.len() == 16 && n.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// Files up to this size are written under their own name at once, which saves a question to the server.
const SMALL: u64 = 256 * 1024;

#[derive(Clone, Copy, PartialEq, Eq)]
enum How {
    New,
    Replace,
    /// It arrived before the connection broke.
    Arrived,
}

struct FileJob {
    from: PathBuf,
    to: PathBuf,
    meta: Meta,
    how: How,
}

/// What to do about one name in the target folder
enum Way {
    Free(PathBuf),
    Replace(PathBuf),
    Merge(PathBuf),
    Arrived(PathBuf),
    Skip,
}

/// What is remembered when a connection breaks and the work starts again.
#[derive(Default)]
struct Kept {
    /// This isn't the first try.
    again: bool,
    /// Where items go that were started
    targets: HashMap<PathBuf, PathBuf>,
    /// Files that are in the totals, and those that are done. Only a number for each, because there can be millions.
    counted: HashSet<u64>,
    finished: HashSet<u64>,
    /// Folders this copy made, which still have to get their dates
    made: HashSet<PathBuf>,
    /// The choice that goes for the rest
    always: Option<Choice>,
}

fn number(path: &Path) -> u64 {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut hasher = DefaultHasher::new();
    path.hash(&mut hasher);
    hasher.finish()
}

struct Transfer<'a> {
    from: &'a dyn Fs,
    to: &'a dyn Fs,
    moving: bool,
    without_made: bool,
    progress: &'a Progress,
    judge: Judge<'a>,
    kept: &'a Mutex<Kept>,
    /// Whether this goes on with something, and whether there is a connection that could break
    again: bool,
    far: bool,
    /// Why the connection is gone, if it is
    broken: Mutex<Option<String>>,
    problems: Mutex<Vec<(Location, io::Error)>>,
    skipped: AtomicUsize,
}

impl<'a> Transfer<'a> {
    fn new(
        from: &'a dyn Fs,
        to: &'a dyn Fs,
        task: &'a Task,
        progress: &'a Progress,
        judge: Judge<'a>,
        kept: &'a Mutex<Kept>,
    ) -> Self {
        Self {
            from,
            to,
            moving: task.action == Action::Move,
            // Moving would leave them behind in a folder that is otherwise gone.
            without_made: task.without_made && task.action == Action::Copy,
            progress,
            judge,
            kept,
            again: kept.lock().again,
            far: from.source().is_remote() || to.source().is_remote(),
            broken: Mutex::default(),
            problems: Mutex::default(),
            skipped: AtomicUsize::new(0),
        }
    }

    fn problem(&self, path: &Path, e: io::Error) {
        if self.far && is_break(&e) {
            self.broken.lock().get_or_insert_with(|| e.to_string());
        } else if !is_stopped(&e) {
            self.problems.lock().push((Location::new(self.from.source().clone(), path), e));
        }
    }

    /// Whether there is no point in going on, for now or for good.
    fn over(&self) -> bool {
        self.progress.ticker.check().is_err() || self.broken.lock().is_some()
    }

    fn same_source(&self) -> bool {
        self.from.source() == self.to.source()
    }

    fn run(&self, items: &[&Location], into: &Location, out: &mut Outcome) {
        let into = self.to.resolve(&into.path);
        let there = |path: PathBuf| Location::new(self.to.source().clone(), path);
        let mut todo = Vec::new();
        for item in items {
            match self.start(&item.path, &into) {
                Ok(Some((target, way, true))) => {
                    out.mixed += !matches!(way, Way::Free(_) | Way::Arrived(_)) as usize;
                    self.progress.total_files.fetch_add(1, Relaxed);
                    self.progress.files.fetch_add(1, Relaxed);
                    out.done.push(((*item).clone(), Some(there(target))));
                }
                Ok(Some((target, way, false))) => {
                    let known = self.kept.lock().targets.insert(item.path.clone(), target.clone()).is_some();
                    if !known || self.progress.targets.lock().iter().all(|(from, _)| from != *item) {
                        self.progress.targets.lock().push(((*item).clone(), there(target.clone())));
                    }
                    todo.push(((*item).clone(), target, way))
                }
                Ok(None) => _ = self.skipped.fetch_add(1, Relaxed),
                Err(e) if is_stopped(&e) => break,
                Err(e) => self.problem(&item.path, e),
            }
            if self.over() {
                break;
            }
        }

        // One thread goes through the folders and makes them, the others copy files as they turn up.
        let (tx, rx) = crossbeam_channel::bounded::<FileJob>(4096);
        let threads = self.from.parallel().max(self.to.parallel());
        let mut dirs = Vec::new();
        std::thread::scope(|scope| {
            for _ in 0..threads {
                let rx = rx.clone();
                scope.spawn(move || {
                    for job in rx {
                        if self.over() {
                            continue; // Empties the queue, so that nobody waits for it.
                        }
                        match self.file(&job) {
                            Ok(()) => {
                                if !self.far || self.kept.lock().finished.insert(number(&job.from)) {
                                    self.progress.files.fetch_add(1, Relaxed);
                                    if job.how == How::Arrived {
                                        self.progress.ticker.bytes.fetch_add(job.meta.size, Relaxed);
                                    }
                                }
                            }
                            Err(e) => self.problem(&job.from, e),
                        }
                    }
                });
            }
            for (item, target, way) in &todo {
                self.tree(&item.path, target, way, &tx, &mut dirs);
            }
            drop(tx);
            self.progress.counting.store(false, Relaxed);
        });

        // Folders get their dates last, because putting files in changes them. The deepest come last in the list.
        let failed = !self.problems.lock().is_empty() || self.over();
        for (from, to, meta, fresh) in dirs.iter().rev() {
            if self.broken.lock().is_some() {
                break;
            }
            if *fresh {
                let _ = self.dress(to, meta);
            }
            // Only works on empty folders, so whatever was skipped or failed stays where it is.
            if self.moving && !failed {
                let _ = self.from.remove_dir(from);
            }
        }
        let problems = std::mem::take(&mut *self.problems.lock());
        for (item, target, way) in todo {
            if !failed && !problems.iter().any(|(p, _)| p.is_inside(&item)) {
                out.mixed += !matches!(way, Way::Free(_) | Way::Arrived(_)) as usize;
                out.done.push((item, Some(there(target))));
            }
        }
        problems.iter().for_each(|(place, e)| out.failed(place, e));
        out.skipped += self.skipped.load(Relaxed);
    }

    /// Decides where an item goes, and moves it right away if that is only a new name on the same disk.
    /// Gives its target and whether that was all, or none if it is skipped.
    fn start(&self, from: &Path, into: &Path) -> io::Result<Option<(PathBuf, Way, bool)>> {
        self.progress.ticker.check()?;
        let name = from.file_name().ok_or(io::ErrorKind::InvalidInput)?;
        let meta = self.from.stat(from, false)?;
        let to = join(self.to.source(), into, name);
        if meta.kind == Kind::Dir && self.from.source().same_machine(self.to.source()) {
            // Links can hide that a folder would end up inside itself.
            let real = self.from.canonical(from)?;
            if self.to.canonical(into)?.starts_with(&real) {
                let what = if self.moving { "moved" } else { "copied" };
                return Err(io::Error::other(format!("A folder can't be {what} into itself")));
            }
        }
        let known = self.kept.lock().targets.get(from).cloned();
        let way = match &known {
            // Decided before the connection broke. The folder that is there now is the one this copy made.
            Some(to) => self.way(from, to, &meta, true)?,
            None => self.way(from, &to, &meta, false)?,
        };
        let target = match &way {
            Way::Skip => return Ok(None),
            Way::Free(to) | Way::Replace(to) | Way::Merge(to) | Way::Arrived(to) => to.clone(),
        };
        if self.moving && self.same_source() && matches!(way, Way::Free(_) | Way::Replace(_)) {
            match self.from.rename(from, &target, matches!(way, Way::Replace(_))) {
                Ok(()) => return Ok(Some((target, way, true))),
                // Another disk. Servers don't say so, only that it failed.
                Err(e) if matches!(e.kind(), io::ErrorKind::CrossesDevices | io::ErrorKind::Other) => {}
                Err(e) => return Err(e),
            }
        }
        Ok(Some((target, way, false)))
    }

    /// Whether a file is what an earlier try of this copy has left there.
    fn has_arrived(&self, new: &Meta, old: &Meta) -> bool {
        let same = new.kind == Kind::File && old.kind == Kind::File && new.size == old.size;
        // Storage puts its own date on everything.
        let date =
            if self.to.source().is_storage() { old.modified >= new.modified } else { old.modified == new.modified };
        same && date
    }

    /// `nested` is for files inside a folder the person already agreed to put together with another.
    fn way(&self, from: &Path, to: &Path, new: &Meta, nested: bool) -> io::Result<Way> {
        let old = match self.to.stat(to, false) {
            Ok(old) => old,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Way::Free(to.to_path_buf())),
            Err(e) => return Err(e),
        };
        if self.from.source().same_machine(self.to.source()) && self.is_same(from, to) {
            return if self.moving { Ok(Way::Skip) } else { self.free(to, new) };
        }
        if self.again && nested {
            if self.has_arrived(new, &old) {
                return Ok(Way::Arrived(to.to_path_buf()));
            }
            // A small file that was cut off in the middle, under its own name
            if self.progress.parts.lock().contains(&Location::new(self.to.source().clone(), to)) {
                return Ok(Way::Replace(to.to_path_buf()));
            }
        }
        let clash = Clash {
            from: Location::new(self.from.source().clone(), from),
            to: Location::new(self.to.source().clone(), to),
            new: *new,
            old,
        };
        if nested && clash.both_folders() {
            return Ok(Way::Merge(to.to_path_buf()));
        }
        let choice = {
            // One question at a time, and an answer for all also counts for those who waited.
            let mut kept = self.kept.lock();
            match kept.always {
                Some(choice) if choice != Choice::Replace || clash.can_replace() => choice,
                _ => {
                    self.progress.ticker.check()?;
                    let Some((choice, all)) = (self.judge)(&clash) else {
                        self.progress.ticker.stop.store(true, Relaxed);
                        return Err(stopped());
                    };
                    if all {
                        kept.always = Some(choice);
                    }
                    choice
                }
            }
        };
        match choice {
            Choice::Skip => Ok(Way::Skip),
            Choice::KeepBoth => self.free(to, new),
            Choice::Replace if !clash.can_replace() => {
                Err(io::Error::new(io::ErrorKind::AlreadyExists, "A file and a folder can't replace each other"))
            }
            Choice::Replace if clash.both_folders() => Ok(Way::Merge(to.to_path_buf())),
            Choice::Replace => Ok(Way::Replace(to.to_path_buf())),
        }
    }

    fn is_same(&self, a: &Path, b: &Path) -> bool {
        let real = |fs: &dyn Fs, p: &Path| -> Option<PathBuf> {
            Some(join(fs.source(), &fs.canonical(p.parent()?).ok()?, p.file_name()?))
        };
        a == b || matches!((real(self.from, a), real(self.to, b)), (Some(a), Some(b)) if a == b)
    }

    fn free(&self, to: &Path, meta: &Meta) -> io::Result<Way> {
        free_name(self.to, to, meta.kind == Kind::Dir).map(Way::Free)
    }

    /// Goes through an item, makes its folders, and hands its files to the threads that copy.
    fn tree(
        &self,
        from: &Path,
        to: &Path,
        way: &Way,
        files: &crossbeam_channel::Sender<FileJob>,
        dirs: &mut Vec<(PathBuf, PathBuf, Meta, bool)>,
    ) {
        let file = |from: PathBuf, to: PathBuf, meta: Meta, how: How| {
            if !self.far || self.kept.lock().counted.insert(number(&from)) {
                self.progress.total_files.fetch_add(1, Relaxed);
                if meta.kind == Kind::File {
                    self.progress.total_bytes.fetch_add(meta.size, Relaxed);
                }
            }
            let _ = files.send(FileJob { from, to, meta, how });
        };
        let meta = match self.from.stat(from, false) {
            Ok(meta) => meta,
            Err(e) => return self.problem(from, e),
        };
        if meta.kind != Kind::Dir {
            let how = match way {
                Way::Replace(_) => How::Replace,
                Way::Arrived(_) => How::Arrived,
                _ => How::New,
            };
            return file(from.into(), to.into(), meta, how);
        }
        let mut todo = vec![(from.to_path_buf(), to.to_path_buf(), meta, matches!(way, Way::Free(_)))];
        while let Some((from, to, meta, fresh)) = todo.pop() {
            if self.over() {
                return;
            }
            let made = if fresh { self.make_dir(&to, &meta) } else { Ok(()) };
            let listing = match made.and_then(|()| self.from.list(&from)) {
                Ok(listing) => listing,
                Err(e) => {
                    self.problem(&from, e);
                    continue;
                }
            };
            let ours = fresh || (self.far && self.kept.lock().made.contains(&to));
            dirs.push((from.clone(), to.clone(), meta, ours));
            for (i, e) in listing.entries.iter().enumerate() {
                let name = listing.name(i);
                let (from, target) = (join(self.from.source(), &from, name), join(self.to.source(), &to, name));
                if self.without_made && e.kind == Kind::Dir && crate::heavy::is_made(self.from, &from) {
                    continue;
                }
                let meta =
                    Meta { kind: e.kind, size: e.size, modified: e.modified, mode: e.mode, uid: e.uid, gid: e.gid };
                // In a folder that was just made, every name is free.
                let way = if fresh { Ok(Way::Free(target)) } else { self.way(&from, &target, &meta, true) };
                match (way, e.kind) {
                    (Ok(Way::Skip), _) => _ = self.skipped.fetch_add(1, Relaxed),
                    (Ok(Way::Free(to)), Kind::Dir) => todo.push((from, to, meta, true)),
                    (Ok(Way::Merge(to) | Way::Replace(to) | Way::Arrived(to)), Kind::Dir) => {
                        todo.push((from, to, meta, false))
                    }
                    (Ok(Way::Free(to)), _) => file(from, to, meta, How::New),
                    (Ok(Way::Arrived(to)), _) => file(from, to, meta, How::Arrived),
                    (Ok(Way::Replace(to) | Way::Merge(to)), _) => file(from, to, meta, How::Replace),
                    (Err(e), _) if is_stopped(&e) => return,
                    (Err(e), _) => self.problem(&from, e),
                }
                if self.over() {
                    return;
                }
            }
        }
    }

    fn make_dir(&self, to: &Path, meta: &Meta) -> io::Result<()> {
        self.to.make_dir(to)?;
        if self.far {
            self.kept.lock().made.insert(to.to_path_buf());
            // The rest comes at the end. But if it never gets there, a closed folder must not stay open to others.
            if meta.mode & 0o077 != 0o055 && !self.from.source().is_storage() {
                let _ = self.to.set_mode(to, meta.mode & 0o777 | 0o700);
            }
        }
        Ok(())
    }

    fn file(&self, job: &FileJob) -> io::Result<()> {
        self.progress.ticker.check()?;
        if let Some(name) = job.from.file_name() {
            *self.progress.current.lock() = name.to_string_lossy().into_owned();
        }
        if job.how != How::Arrived {
            self.write(job)?;
        }
        if self.moving {
            self.from.remove_file(&job.from)?;
        }
        Ok(())
    }

    fn write(&self, job: &FileJob) -> io::Result<()> {
        let there = |path: &Path| Location::new(self.to.source().clone(), path);
        // Storage shows an object only once it is complete, so it needs no other name meanwhile.
        let storage = self.to.source().is_storage();
        let small = job.meta.size <= SMALL || job.meta.kind != Kind::File;
        let direct = storage || (job.how == How::New && small);
        let dir = job.to.parent().unwrap_or(Path::new("/"));
        let from = Location::new(self.from.source().clone(), &job.from);
        // Copies within one place don't break off, and are quicker from the start than to go on with.
        let steady = self.far && !direct && !small && !self.same_source();
        let mut target = match (direct, steady) {
            (true, _) => job.to.clone(),
            (_, true) => join(self.to.source(), dir, &steady_name(&from, &job.meta, &job.to)),
            _ => join(self.to.source(), dir, &part_name()),
        };
        let mut start = None;
        if steady {
            match self.go_on(job, &target) {
                Ok(at) => start = at,
                // Somebody else is writing it right now.
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                    target = join(self.to.source(), dir, &part_name())
                }
                Err(e) => return Err(e),
            }
        }
        let mut made = start.is_some();
        let mut bytes = 0;
        if self.far && !storage {
            self.progress.parts.lock().insert(there(&target));
        }
        let result = self.fill(job, &target, start, &mut made, &mut bytes).and_then(|()| {
            if !direct {
                self.to.rename(&target, &job.to, job.how == How::Replace)?;
            }
            Ok(())
        });
        if let Err(e) = result {
            self.progress.ticker.bytes.fetch_sub(bytes, Relaxed);
            // A large file waits for the connection to come back.
            if self.far && is_break(&e) && (steady || self.to.lost().is_some()) {
                return Err(e);
            }
            // Only what this copy made itself. Something else may have taken the name in the meantime.
            if made {
                let _ = self.to.remove_file(&target);
            }
            self.progress.parts.lock().remove(&there(&target));
            return Err(e);
        }
        if self.far {
            self.progress.parts.lock().remove(&there(&target));
        }
        Ok(())
    }

    /// Where to go on with a large file, if a part of it is there already. None if not.
    fn go_on(&self, job: &FileJob, part: &Path) -> io::Result<Option<u64>> {
        const CHECK: u64 = 256 * 1024;
        let there = match self.to.stat(part, false) {
            Ok(meta) if meta.kind == Kind::File => meta,
            Ok(_) => return Err(io::ErrorKind::AlreadyExists.into()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
        };
        let ours = self.progress.parts.lock().contains(&Location::new(self.to.source().clone(), part));
        // Not from this copy, but fresh: another window is at it.
        if !ours && (crate::text::now() - there.modified).abs() < 120 {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
        let size = there.size.min(job.meta.size);
        if there.size > job.meta.size || size == 0 {
            return Ok(Some(0));
        }
        // The name says that it's the same file. Its last piece shows that it is whole up to here.
        let n = size.min(CHECK);
        let old = self.to.read_range(part, size - n, n as usize)?;
        let new = self.from.read_range(&job.from, size - n, n as usize)?;
        Ok(Some(if old == new && old.len() as u64 == n { size } else { 0 }))
    }

    /// Makes `target`, a new file, with the same contents, permissions and date. Or goes on with it from `start`.
    fn fill(
        &self,
        job: &FileJob,
        target: &Path,
        start: Option<u64>,
        made: &mut bool,
        counted: &mut u64,
    ) -> io::Result<()> {
        match job.meta.kind {
            Kind::File => {}
            Kind::Link => {
                let to = self.from.read_link(&job.from)?;
                self.to.make_link(&to, target)?;
                *made = true;
                return Ok(());
            }
            _ => return Err(io::Error::new(io::ErrorKind::Unsupported, "Not a file, folder or link")),
        }
        let ticker = &self.progress.ticker;
        let replaces = job.how == How::Replace && self.to.source().is_storage();
        if self.same_source()
            && !replaces
            && let Some(result) = self.from.copy_file(&job.from, target, ticker)
        {
            *made = !matches!(&result, Err(e) if e.kind() == io::ErrorKind::AlreadyExists);
            result?;
            if self.from.source() != &Source::LOCAL {
                self.to.set_modified(target, job.meta.modified)?;
            }
            return Ok(());
        }
        let at = start.unwrap_or(0);
        let mut reader = self.from.reader_at(&job.from, at)?;
        // Readable by the owner alone until it's complete
        let mut writer = match start {
            Some(at) => self.to.append(target, at)?,
            None if replaces => self.to.overwrite(target)?,
            None => self.to.writer(target, 0o600)?,
        };
        *made = !replaces;
        let mut buffer = vec![0; 256 * 1024];
        let mut bytes = at;
        *counted = at;
        ticker.add(at)?;
        loop {
            let n = match reader.read(&mut buffer) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            };
            writer.write(&buffer[..n])?;
            bytes += n as u64;
            *counted = bytes;
            ticker.add(n as u64)?;
        }
        writer.finish()?;
        let arrived = self.to.stat(target, false)?.size;
        if arrived != bytes {
            return Err(io::Error::other(format!("Only {arrived} of {bytes} bytes arrived")));
        }
        self.dress(target, &job.meta)
    }

    /// Gives a copy the permissions and the date of its original.
    fn dress(&self, target: &Path, meta: &Meta) -> io::Result<()> {
        // Storage knows no permissions, so its files get the usual ones.
        let mode = match (self.from.source().is_storage(), meta.kind) {
            (false, _) => meta.mode & 0o777,
            (_, Kind::Dir) => 0o755,
            _ => 0o644,
        };
        self.to.set_mode(target, mode)?;
        // Nor does it know when a folder was changed.
        if meta.modified == 0 { Ok(()) } else { self.to.set_modified(target, meta.modified) }
    }
}

/// The first name like `path` that isn't taken: `report copy.pdf`, `report copy 2.pdf` and so on.
pub fn free_name(fs: &dyn Fs, path: &Path, is_dir: bool) -> io::Result<PathBuf> {
    let (dir, name) = (path.parent().unwrap_or(path), path.file_name().unwrap_or_default());
    for n in 1..10_000 {
        let path = join(fs.source(), dir, &copy_name(name, n, is_dir));
        match fs.stat(&path, false) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(path),
            Err(e) => return Err(e),
            Ok(_) => {}
        }
    }
    Err(io::ErrorKind::AlreadyExists.into())
}

/// For the window: a judge that asks through a channel, so the question can wait for the person.
pub type ClashAnswer = Option<(Choice, bool)>;
pub type AskClash = Arc<dyn Fn(Clash) -> ClashAnswer + Send + Sync>;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ssh::Options;
    use std::fs;

    struct Room {
        dir: tempfile::TempDir,
        hub: Hub,
    }

    impl Room {
        fn new(files: &[(&str, &str)]) -> Self {
            let room =
                Room { dir: tempfile::tempdir().unwrap(), hub: Hub::new(Options::default(), Arc::new(|_| None)) };
            for (path, text) in files {
                let path = room.at(path);
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                fs::write(path, text).unwrap();
            }
            room
        }

        fn at(&self, path: &str) -> PathBuf {
            self.dir.path().canonicalize().unwrap().join(path)
        }

        fn read(&self, path: &str) -> Option<String> {
            fs::read_to_string(self.at(path)).ok()
        }

        fn run(&self, action: Action, items: &[&str], into: &str, judge: Judge) -> Outcome {
            let items = items.iter().map(|i| Location::local(self.at(i))).collect();
            let task = Task::new(action, items, Some(Location::local(self.at(into))));
            run(&self.hub, &task, &Progress::default(), judge)
        }

        /// No half-written files are left anywhere.
        fn is_tidy(&self) -> bool {
            let parts = AtomicUsize::new(0);
            let visit = |_: &Path, l: &crate::Listing| {
                let n = (0..l.len()).filter(|&i| l.name_bytes(i).ends_with(b".part")).count();
                parts.fetch_add(n, Relaxed);
            };
            crate::walk::walk(
                &crate::local::Local,
                &self.at(""),
                &AtomicBool::new(false),
                &|_, _, _| true,
                &visit,
                &|_, _| {},
            );
            parts.load(Relaxed) == 0
        }
    }

    const NEVER: Judge = &|clash| panic!("asked about {clash:?}");

    #[test]
    fn copies_a_tree() {
        let room = Room::new(&[("a/x.txt", "x"), ("a/b/c/y.txt", "y"), ("a/.hidden", "h"), ("to/other", "o")]);
        #[cfg(unix)]
        std::os::unix::fs::symlink("x.txt", room.at("a/link")).unwrap();
        crate::local::Local.set_modified(&room.at("a/b"), 1_000_000_000).unwrap();
        let out = room.run(Action::Copy, &["a"], "to", NEVER);
        assert!(out.problems.is_empty(), "{:?}", out.problems);
        assert_eq!(out.done.len(), 1);
        assert_eq!(
            (room.read("to/a/b/c/y.txt").unwrap(), room.read("to/a/.hidden").unwrap()),
            ("y".into(), "h".into())
        );
        assert_eq!(room.read("a/x.txt").unwrap(), "x");
        #[cfg(unix)]
        assert_eq!(fs::read_link(room.at("to/a/link")).unwrap(), Path::new("x.txt"));
        assert_eq!(crate::local::Local.stat(&room.at("to/a/b"), false).unwrap().modified, 1_000_000_000);
        assert!(room.is_tidy());
    }

    #[test]
    fn asks_before_it_replaces() {
        let files = [("n/a", "new a"), ("n/b", "new b"), ("to/a", "old a"), ("to/b", "old b")];
        let room = Room::new(&files);
        let out = room.run(Action::Copy, &["n/a", "n/b"], "to", &|_| Some((Choice::Skip, true)));
        assert_eq!((out.skipped, out.done.len()), (2, 0));
        assert_eq!(room.read("to/a").unwrap(), "old a");

        let out = room.run(Action::Copy, &["n/a"], "to", &|_| Some((Choice::KeepBoth, false)));
        assert_eq!(out.done.len(), 1);
        assert_eq!((room.read("to/a").unwrap(), room.read("to/a copy").unwrap()), ("old a".into(), "new a".into()));

        let asked = AtomicUsize::new(0);
        let judge = |_: &Clash| {
            asked.fetch_add(1, Relaxed);
            Some((Choice::Replace, true))
        };
        let out = room.run(Action::Move, &["n/a", "n/b"], "to", &judge);
        assert_eq!((out.done.len(), asked.load(Relaxed)), (2, 1));
        assert_eq!((room.read("to/a").unwrap(), room.read("to/b").unwrap()), ("new a".into(), "new b".into()));
        assert_eq!(room.read("n/a"), None);

        let room = Room::new(&files);
        let out = room.run(Action::Copy, &["n/a", "n/b"], "to", &|_| None);
        assert!(out.stopped && out.done.is_empty());
        assert_eq!(room.read("to/a").unwrap(), "old a");
    }

    #[test]
    fn puts_folders_together() {
        let room =
            Room::new(&[("n/d/same", "new"), ("n/d/s/deep", "deep"), ("to/d/same", "old"), ("to/d/s/kept", "kept")]);
        let judge = |clash: &Clash| Some((if clash.both_folders() { Choice::Replace } else { Choice::Skip }, false));
        let out = room.run(Action::Move, &["n/d"], "to", &judge);
        assert!(out.problems.is_empty() && out.skipped == 1);
        assert_eq!(room.read("to/d/same").unwrap(), "old");
        assert_eq!((room.read("to/d/s/deep"), room.read("to/d/s/kept")), (Some("deep".into()), Some("kept".into())));
        // What was skipped is still where it was.
        assert_eq!(room.read("n/d/same").unwrap(), "new");
        assert!(!room.at("n/d/s").exists());
    }

    #[test]
    fn folders_and_files_never_replace_each_other() {
        let room = Room::new(&[("n/x", "file"), ("to/x/precious", "p")]);
        let out = room.run(Action::Copy, &["n/x"], "to", &|_| Some((Choice::Replace, true)));
        assert_eq!(out.problems.len(), 1);
        assert_eq!(room.read("to/x/precious").unwrap(), "p");
    }

    #[test]
    fn the_same_place() {
        let room = Room::new(&[("d/a.tar.gz", "a"), ("d/s/b", "b")]);
        let out = room.run(Action::Copy, &["d/a.tar.gz"], "d", NEVER);
        assert_eq!(out.done.len(), 1);
        assert_eq!(room.read("d/a copy.tar.gz").unwrap(), "a");
        room.run(Action::Copy, &["d/a.tar.gz"], "d", NEVER);
        assert_eq!(room.read("d/a copy 2.tar.gz").unwrap(), "a");
        // Moving something to where it is changes nothing.
        let out = room.run(Action::Move, &["d/a.tar.gz"], "d", NEVER);
        assert!(out.problems.is_empty() && room.read("d/a.tar.gz").is_some());
        // Into itself, also by way of a link
        assert_eq!(room.run(Action::Move, &["d"], "d/s", NEVER).problems.len(), 1);
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(room.at("d/s"), room.at("way")).unwrap();
            assert_eq!(room.run(Action::Copy, &["d"], "way", NEVER).problems.len(), 1);
        }
        assert_eq!(room.read("d/s/b").unwrap(), "b");
    }

    #[test]
    #[cfg(unix)]
    fn failures_keep_the_original() {
        use std::os::unix::fs::PermissionsExt;
        if unsafe { libc::getuid() } == 0 {
            return;
        }
        let room = Room::new(&[("n/d/ok", "ok"), ("n/d/secret", "s"), ("to/d/x", "")]);
        fs::set_permissions(room.at("n/d/secret"), fs::Permissions::from_mode(0o000)).unwrap();
        // Putting two folders together copies file by file, and one can't be read.
        let out = room.run(Action::Move, &["n/d"], "to", &|_| Some((Choice::Replace, true)));
        assert_eq!((out.problems.len(), out.done.len()), (1, 0));
        assert!(room.at("n/d/secret").exists() && room.read("to/d/ok").is_some());
        assert!(room.is_tidy());
    }

    #[test]
    fn deleting_never_follows_links() {
        let room = Room::new(&[("keep/precious", "p"), ("d/a", "a"), ("d/b/c", "c")]);
        #[cfg(unix)]
        for (target, link) in [("keep", "d/link"), ("keep/precious", "d/b/file-link")] {
            std::os::unix::fs::symlink(room.at(target), room.at(link)).unwrap();
        }
        let out = room.run(Action::Delete, &["d"], "", NEVER);
        assert!(out.problems.is_empty(), "{:?}", out.problems);
        assert!(!room.at("d").exists());
        assert_eq!(room.read("keep/precious").unwrap(), "p");
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(room.at("keep"), room.at("link")).unwrap();
            room.run(Action::Delete, &["link"], "", NEVER);
            assert!(!room.at("link").exists() && room.read("keep/precious").is_some());
        }
    }

    /// Asks the rule only. A test must never call `delete` on a folder that matters.
    #[test]
    fn some_folders_are_protected() {
        let home = Path::new("/home/ada");
        for path in
            ["/", "/home", "/home/ada", "/home/ada/..", "/home/ada/x/../..", "/etc", "/Users", "/usr", "", "x", "~"]
        {
            assert!(is_protected(Path::new(path), home), "{path:?}");
        }
        for path in ["/home/ada/x", "/home/bob", "/etc/x", "/backup", "/tmp/a"] {
            assert!(!is_protected(Path::new(path), home), "{path:?}");
        }
    }

    #[test]
    fn tells_what_cannot_be_undone() {
        let room = Room::new(&[("a", "new"), ("b", "b"), ("to/a", "old")]);
        let out = room.run(Action::Copy, &["a", "b"], "to", &|_| Some((Choice::Replace, false)));
        assert_eq!((out.done.len(), out.mixed), (2, 1));
        let room = Room::new(&[("a", "new"), ("b", "b"), ("to/a", "old")]);
        let out = room.run(Action::Move, &["a", "b"], "to", &|_| Some((Choice::Replace, false)));
        assert_eq!((out.done.len(), out.mixed), (2, 1));
    }

    #[test]
    fn saves_back_only_what_is_safe() {
        use crate::local::Local;
        let room = Room::new(&[("copy", "changed here"), ("original", "a longer original text")]);
        Local.set_mode(&room.at("original"), 0o640).unwrap();
        let seen = Local.stat(&room.at("original"), true).unwrap();
        let after = save_back(&room.at("copy"), &Local, &room.at("original"), Some(&seen)).unwrap();
        assert!(matches!(after, SavedBack::Saved(m) if m.size == 12 && m.mode == seen.mode));
        assert_eq!(room.read("original").unwrap(), "changed here");
        let again = save_back(&room.at("copy"), &Local, &room.at("original"), Some(&seen)).unwrap();
        assert!(matches!(again, SavedBack::Changed(_)));
        assert!(save_back(&room.at("copy"), &Local, &room.at("gone"), None).is_err());
        assert!(room.read("gone").is_none());
    }

    #[test]
    #[cfg(unix)]
    fn asks_for_more_rights_where_they_help() {
        use std::os::unix::fs::PermissionsExt;
        let room = Room::new(&[("a", "a"), ("tree/b", "b"), ("shut/kept", "k")]);
        let rights = |mode| fs::set_permissions(room.at("shut"), fs::Permissions::from_mode(mode)).unwrap();
        rights(0o555);
        if fs::write(room.at("shut/x"), "").is_ok() {
            return; // Root is never refused.
        }
        let root = Source::Local { root: true };
        let items = vec![Location::local(room.at("a")), Location::local(room.at("tree"))];
        let task = Task::new(Action::Copy, items, Some(Location::local(room.at("shut"))));
        let progress = Progress::default();
        let out = run(&room.hub, &task, &progress, NEVER);
        assert_eq!((out.done.len(), out.problems.len()), (0, 2), "{:?}", out.problems);
        assert_eq!(out.problems[0].1, "You don't have permission to do that");
        let more = task.as_admin(&out, &progress).unwrap();
        assert!(more.raised && more.items.iter().all(|i| i.source == root));
        assert_eq!(more.into, Some(Location::new(root.clone(), room.at("shut"))));
        assert_eq!(more.again.as_ref().unwrap().targets[0].1.path, room.at("shut/a"), "nobody is asked again");
        assert!(more.as_admin(&out, &progress).is_none(), "there is nobody above the administrator");

        let trash = Task::new(Action::Trash, vec![Location::local(room.at("shut/kept"))], None);
        let out = Outcome { refused: [Source::LOCAL].into(), ..Default::default() };
        assert_eq!(trash.as_admin(&out, &progress).unwrap().action, Action::Delete);
        let fine = Outcome { done: vec![(trash.items[0].clone(), None)], ..Default::default() };
        assert!(trash.as_admin(&fine, &progress).is_none());

        let make = |may: bool| {
            let path = room.at("shut/new");
            let work = |fs: &dyn Fs| fs.make_dir(&path);
            with_rights(&room.hub, &Source::LOCAL, Lane::Browse, &path, |_| may, work)
        };
        assert!(is_stopped(&make(false).0.unwrap_err()));
        let far = Source::docker("lamp");
        let elsewhere = |_: &dyn Fs| Err::<(), _>(crate::fs::from_place(io::ErrorKind::PermissionDenied.into(), &far));
        let ask = |_: &Source| panic!("asked for the rights of another place");
        assert!(with_rights(&room.hub, &Source::LOCAL, Lane::Browse, Path::new("/"), ask, elsewhere).0.is_err());
        rights(0o755);
        let (made, by) = make(false);
        assert!(made.is_ok() && by == Source::LOCAL, "nobody is asked if it works");
    }

    #[test]
    fn stopping_leaves_no_half_files() {
        let big = "x".repeat(3_000_000);
        let room = Room::new(&[("n/a", &big), ("n/b", &big), ("to/a", "old")]);
        let items = vec![Location::local(room.at("n/a")), Location::local(room.at("n/b"))];
        let task = Task::new(Action::Copy, items, Some(Location::local(room.at("to"))));
        let progress = Progress::default();
        let out = run(&room.hub, &task, &progress, &|_| {
            progress.ticker.stop.store(true, Relaxed);
            Some((Choice::Replace, true))
        });
        assert!(out.stopped && out.problems.is_empty());
        assert_eq!(room.read("to/a").unwrap(), "old");
        assert!(room.is_tidy());
    }

    #[test]
    fn names_for_copies() {
        let name = |n: &str, i, dir| copy_name(OsStr::new(n), i, dir).into_string().unwrap();
        assert_eq!(name("a.pdf", 1, false), "a copy.pdf");
        assert_eq!(name("a.pdf", 2, false), "a copy 2.pdf");
        assert_eq!(name("x.tar.gz", 1, false), "x copy.tar.gz");
        assert_eq!(name(".env", 1, false), ".env copy");
        assert_eq!(name("v1.2", 1, true), "v1.2 copy");
    }
}

//! Copying, moving and deleting.
//!
//! Three rules keep files safe. Nothing is overwritten unless the person said so. A file only gets its name once it has
//! arrived completely. And when moving, an original is removed only after its copy is complete.

use crate::entry::{Kind, extension};
use crate::fs::{Fs, Meta, Ticker, is_stopped, stopped};
use crate::place::{Location, Source, join};
use crate::ssh::{Hub, Lane};
use parking_lot::Mutex;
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
}

#[derive(Clone, Debug)]
pub struct Task {
    pub action: Action,
    pub items: Vec<Location>,
    /// The folder to copy or move into
    pub into: Option<Location>,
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
    pub skipped: usize,
    pub stopped: bool,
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
                let items: Vec<&Location> = task.items.iter().filter(|i| i.source == source).collect();
                let ends = hub.fs(&source, Lane::Transfer).and_then(|a| Ok((a, hub.fs(&into.source, Lane::Transfer)?)));
                match ends {
                    Ok((from, to)) => {
                        let moving = task.action == Action::Move;
                        let work = Transfer::new(&*from, &*to, moving, progress, judge);
                        work.run(&items, into, &mut out);
                    }
                    Err(e) => out.problems.extend(items.iter().map(|i| ((*i).clone(), e.to_string()))),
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
                    Err(e) => out.problems.push((item.clone(), e.to_string())),
                }
                progress.files.fetch_add(1, Relaxed);
            }
        }
        Action::Delete => {
            for item in &task.items {
                let result = hub.fs(&item.source, Lane::Transfer).and_then(|fs| delete(&*fs, &item.path, progress));
                match result {
                    Ok(problems) if problems.is_empty() => out.done.push((item.clone(), None)),
                    Ok(problems) => {
                        let at = |path| Location::new(item.source.clone(), path);
                        out.problems.extend(problems.into_iter().map(|(path, e)| (at(path), e.to_string())));
                    }
                    Err(e) if is_stopped(&e) => break,
                    Err(e) => out.problems.push((item.clone(), e.to_string())),
                }
            }
        }
    }
    progress.counting.store(false, Relaxed);
    out.stopped = progress.ticker.check().is_err();
    out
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
fn part_name() -> OsString {
    use std::hash::{BuildHasher, Hasher};
    let n = std::collections::hash_map::RandomState::new().build_hasher().finish();
    format!(".yonder-{n:016x}.part").into()
}

/// Files up to this size are written under their own name at once, which saves a question to the server.
const SMALL: u64 = 256 * 1024;

struct FileJob {
    from: PathBuf,
    to: PathBuf,
    meta: Meta,
    replace: bool,
}

/// What to do about one name in the target folder
enum Way {
    Free(PathBuf),
    Replace(PathBuf),
    Merge(PathBuf),
    Skip,
}

struct Transfer<'a> {
    from: &'a dyn Fs,
    to: &'a dyn Fs,
    moving: bool,
    progress: &'a Progress,
    judge: Judge<'a>,
    /// The choice that goes for the rest
    always: Mutex<Option<Choice>>,
    problems: Mutex<Vec<(Location, String)>>,
    skipped: AtomicUsize,
}

impl<'a> Transfer<'a> {
    fn new(from: &'a dyn Fs, to: &'a dyn Fs, moving: bool, progress: &'a Progress, judge: Judge<'a>) -> Self {
        Self {
            from,
            to,
            moving,
            progress,
            judge,
            always: Mutex::new(None),
            problems: Mutex::default(),
            skipped: AtomicUsize::new(0),
        }
    }

    fn problem(&self, path: &Path, e: io::Error) {
        if !is_stopped(&e) {
            self.problems.lock().push((Location::new(self.from.source().clone(), path), e.to_string()));
        }
    }

    fn same_source(&self) -> bool {
        self.from.source() == self.to.source()
    }

    fn run(&self, items: &[&Location], into: &Location, out: &mut Outcome) {
        let into = self.to.resolve(&into.path);
        let mut todo = Vec::new();
        for item in items {
            match self.start(&item.path, &into) {
                Ok(Some((target, way, true))) => {
                    out.mixed += !matches!(way, Way::Free(_)) as usize;
                    self.progress.total_files.fetch_add(1, Relaxed);
                    self.progress.files.fetch_add(1, Relaxed);
                    out.done.push(((*item).clone(), Some(Location::new(self.to.source().clone(), target))));
                }
                Ok(Some((target, way, false))) => todo.push(((*item).clone(), target, way)),
                Ok(None) => _ = self.skipped.fetch_add(1, Relaxed),
                Err(e) if is_stopped(&e) => break,
                Err(e) => self.problem(&item.path, e),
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
                        if self.progress.ticker.check().is_err() {
                            continue; // Empties the queue, so that nobody waits for it.
                        }
                        match self.file(&job) {
                            Ok(()) => _ = self.progress.files.fetch_add(1, Relaxed),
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
        let failed = !self.problems.lock().is_empty() || self.progress.ticker.check().is_err();
        for (from, to, meta, fresh) in dirs.iter().rev() {
            if *fresh {
                let _ = self.to.set_mode(to, meta.mode & 0o777);
                let _ = self.to.set_modified(to, meta.modified);
            }
            // Only works on empty folders, so whatever was skipped or failed stays where it is.
            if self.moving && !failed {
                let _ = self.from.remove_dir(from);
            }
        }
        let problems = std::mem::take(&mut *self.problems.lock());
        for (item, target, way) in todo {
            if !failed && !problems.iter().any(|(p, _)| p.is_inside(&item)) {
                out.mixed += !matches!(way, Way::Free(_)) as usize;
                out.done.push((item, Some(Location::new(self.to.source().clone(), target))));
            }
        }
        out.problems.extend(problems);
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
        let way = self.way(from, &to, &meta, false)?;
        let target = match &way {
            Way::Skip => return Ok(None),
            Way::Free(to) | Way::Replace(to) | Way::Merge(to) => to.clone(),
        };
        if self.moving && self.same_source() && !matches!(way, Way::Merge(_)) {
            match self.from.rename(from, &target, matches!(way, Way::Replace(_))) {
                Ok(()) => return Ok(Some((target, way, true))),
                // Another disk. Servers don't say so, only that it failed.
                Err(e) if matches!(e.kind(), io::ErrorKind::CrossesDevices | io::ErrorKind::Other) => {}
                Err(e) => return Err(e),
            }
        }
        Ok(Some((target, way, false)))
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
            let mut always = self.always.lock();
            match *always {
                Some(choice) if choice != Choice::Replace || clash.can_replace() => choice,
                _ => {
                    self.progress.ticker.check()?;
                    let Some((choice, all)) = (self.judge)(&clash) else {
                        self.progress.ticker.stop.store(true, Relaxed);
                        return Err(stopped());
                    };
                    if all {
                        *always = Some(choice);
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
        let (dir, name) = (to.parent().unwrap_or(to), to.file_name().unwrap_or_default());
        for n in 1..10_000 {
            let path = join(self.to.source(), dir, &copy_name(name, n, meta.kind == Kind::Dir));
            match self.to.stat(&path, false) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Way::Free(path)),
                Err(e) => return Err(e),
                Ok(_) => {}
            }
        }
        Err(io::ErrorKind::AlreadyExists.into())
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
        let file = |from: PathBuf, to: PathBuf, meta: Meta, replace: bool| {
            self.progress.total_files.fetch_add(1, Relaxed);
            if meta.kind == Kind::File {
                self.progress.total_bytes.fetch_add(meta.size, Relaxed);
            }
            let _ = files.send(FileJob { from, to, meta, replace });
        };
        let meta = match self.from.stat(from, false) {
            Ok(meta) => meta,
            Err(e) => return self.problem(from, e),
        };
        if meta.kind != Kind::Dir {
            return file(from.into(), to.into(), meta, matches!(way, Way::Replace(_)));
        }
        let mut todo = vec![(from.to_path_buf(), to.to_path_buf(), meta, matches!(way, Way::Free(_)))];
        while let Some((from, to, meta, fresh)) = todo.pop() {
            if self.progress.ticker.check().is_err() {
                return;
            }
            let made = if fresh { self.to.make_dir(&to) } else { Ok(()) };
            let listing = match made.and_then(|()| self.from.list(&from)) {
                Ok(listing) => listing,
                Err(e) => {
                    self.problem(&from, e);
                    continue;
                }
            };
            dirs.push((from.clone(), to.clone(), meta, fresh));
            for (i, e) in listing.entries.iter().enumerate() {
                let name = listing.name(i);
                let (from, target) = (join(self.from.source(), &from, name), join(self.to.source(), &to, name));
                let meta =
                    Meta { kind: e.kind, size: e.size, modified: e.modified, mode: e.mode, uid: e.uid, gid: e.gid };
                // In a folder that was just made, every name is free.
                let way = if fresh { Ok(Way::Free(target)) } else { self.way(&from, &target, &meta, true) };
                match (way, e.kind) {
                    (Ok(Way::Skip), _) => _ = self.skipped.fetch_add(1, Relaxed),
                    (Ok(Way::Free(to)), Kind::Dir) => todo.push((from, to, meta, true)),
                    (Ok(Way::Merge(to) | Way::Replace(to)), Kind::Dir) => todo.push((from, to, meta, false)),
                    (Ok(Way::Free(to)), _) => file(from, to, meta, false),
                    (Ok(Way::Replace(to) | Way::Merge(to)), _) => file(from, to, meta, true),
                    (Err(e), _) if is_stopped(&e) => return,
                    (Err(e), _) => self.problem(&from, e),
                }
            }
        }
    }

    fn file(&self, job: &FileJob) -> io::Result<()> {
        self.progress.ticker.check()?;
        if let Some(name) = job.from.file_name() {
            *self.progress.current.lock() = name.to_string_lossy().into_owned();
        }
        let direct = !job.replace && (job.meta.size <= SMALL || job.meta.kind != Kind::File);
        let target = match direct {
            true => job.to.clone(),
            false => join(self.to.source(), job.to.parent().unwrap_or(Path::new("/")), &part_name()),
        };
        let mut made = false;
        let result = self.fill(job, &target, &mut made).and_then(|()| {
            if !direct {
                self.to.rename(&target, &job.to, job.replace)?;
            }
            Ok(())
        });
        if let Err(e) = result {
            // Only what this copy made itself. Something else may have taken the name in the meantime.
            if made {
                let _ = self.to.remove_file(&target);
            }
            return Err(e);
        }
        if self.moving {
            self.from.remove_file(&job.from)?;
        }
        Ok(())
    }

    /// Makes `target`, a new file, with the same contents, permissions and date.
    fn fill(&self, job: &FileJob, target: &Path, made: &mut bool) -> io::Result<()> {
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
        if self.same_source()
            && let Some(result) = self.from.copy_file(&job.from, target, ticker)
        {
            *made = !matches!(&result, Err(e) if e.kind() == io::ErrorKind::AlreadyExists);
            result?;
            if self.from.source() != &Source::LOCAL {
                self.to.set_modified(target, job.meta.modified)?;
            }
            return Ok(());
        }
        let mut reader = self.from.reader(&job.from)?;
        // Readable by the owner alone until it's complete
        let mut writer = self.to.writer(target, 0o600)?;
        *made = true;
        let mut buffer = vec![0; 256 * 1024];
        let mut bytes = 0;
        loop {
            let n = match reader.read(&mut buffer) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            };
            writer.write(&buffer[..n])?;
            bytes += n as u64;
            ticker.add(n as u64)?;
        }
        writer.finish()?;
        let arrived = self.to.stat(target, false)?.size;
        if arrived != bytes {
            return Err(io::Error::other(format!("Only {arrived} of {bytes} bytes arrived")));
        }
        self.to.set_mode(target, job.meta.mode & 0o777)?;
        self.to.set_modified(target, job.meta.modified)
    }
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
            let task = Task {
                action,
                items: items.iter().map(|i| Location::local(self.at(i))).collect(),
                into: Some(Location::local(self.at(into))),
            };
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
    fn stopping_leaves_no_half_files() {
        let big = "x".repeat(3_000_000);
        let room = Room::new(&[("n/a", &big), ("n/b", &big), ("to/a", "old")]);
        let task = Task {
            action: Action::Copy,
            items: vec![Location::local(room.at("n/a")), Location::local(room.at("n/b"))],
            into: Some(Location::local(room.at("to"))),
        };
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

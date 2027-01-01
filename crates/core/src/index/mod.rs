//! An index of the folders on this computer: how much is in each, and what the files are called. One thread reads them
//! with the lowest priority, and afterwards only what changed. Switched off until the person wants it.

#[cfg(target_os = "macos")]
mod events;
mod ignored;
#[cfg(any(target_os = "macos", test))]
mod pace;
mod tree;

pub use tree::Sum;

use crate::config::{self, Indexing};
use crate::entry::Listing;
use crate::fs::Fs;
use crate::local::Local;
use crossbeam_channel::{Receiver, RecvTimeoutError, Sender, unbounded};
use globset::{GlobBuilder, GlobSet, GlobSetBuilder};
#[cfg(target_os = "macos")]
use pace::Pace;
use parking_lot::{Mutex, RwLock};
use std::ffi::OsStr;
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use tree::{Id, Tree, get, put};

/// The first letters of the file, with the number of its form
const MAGIC: &[u8] = b"yonder index 1\n";
/// How often the window hears of news
const NEWS: Duration = Duration::from_millis(400);
/// Everything is read again after this long, in case something was missed.
const FULL_AGAIN: i64 = if cfg!(target_os = "macos") { 45 * 86_400 } else { 86_400 };
/// Where nobody tells of changes, folders are asked this often whether something came or went.
const LOOK_AGAIN: Duration = Duration::from_secs(30 * 60);
/// Changed folders are read together, not one by one as they come.
#[cfg(target_os = "macos")]
const TOGETHER: Duration = Duration::from_secs(5);
/// It is written this long after a change. What isn't written yet is found again by itself.
const WRITE_AFTER: Duration = Duration::from_secs(2 * 3600);

/// Which folders are left out
#[derive(Default)]
pub struct Rules {
    out: Names,
    quiet: Names,
    /// The same files again under another name, or not files at all
    system: Names,
}

/// Names with `*` and `?`, and whole paths
#[derive(Default)]
struct Names {
    names: GlobSet,
    paths: Vec<PathBuf>,
}

/// `~` is the home folder.
pub fn whole_path(text: &str) -> PathBuf {
    match text.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with(['/', '\\']) => {
            config::home().join(rest.trim_start_matches(['/', '\\']))
        }
        _ => text.into(),
    }
}

impl Names {
    fn new(all: &[String]) -> Self {
        let mut names = GlobSetBuilder::new();
        let mut paths = Vec::new();
        for text in all.iter().map(|t| t.trim()).filter(|t| !t.is_empty()) {
            if text.contains(['/', '\\']) || text.starts_with('~') {
                let path = whole_path(text);
                paths.extend(path.canonicalize().ok().filter(|real| *real != path));
                paths.push(path);
            } else if let Ok(glob) = GlobBuilder::new(text).case_insensitive(true).build() {
                names.add(glob);
            }
        }
        Self { names: names.build().unwrap_or_default(), paths }
    }

    fn has(&self, dir: &Path, name: &OsStr) -> bool {
        self.names.is_match(name) || self.paths.iter().any(|p| p.file_name() == Some(name) && p.parent() == Some(dir))
    }
}

impl Rules {
    pub fn new(out: &[String], quiet: &[String]) -> Self {
        let system: &[&str] = if cfg!(target_os = "macos") {
            &["/System/Volumes", "/Volumes", "/dev"]
        } else {
            &["/proc", "/sys", "/dev", "/run"]
        };
        let mut paths: Vec<PathBuf> = system.iter().map(PathBuf::from).collect();
        // What is there is about to be gone.
        paths.push(crate::away::room());
        let system = Names { paths, ..Default::default() };
        Self { out: Names::new(out), quiet: Names::new(quiet), system }
    }

    /// Whether the person doesn't want it to be looked into
    fn leaves_out(&self, dir: &Path, name: &OsStr) -> bool {
        self.out.has(dir, name)
    }

    fn is_system(&self, dir: &Path, name: &OsStr) -> bool {
        self.system.has(dir, name)
    }

    fn is_quiet(&self, dir: &Path, name: &OsStr) -> bool {
        self.quiet.has(dir, name)
    }
}

pub(crate) enum Order {
    /// Folders in which something changed. The second is true if everything below them has to be read.
    #[cfg(target_os = "macos")]
    Changed {
        dirs: Vec<(PathBuf, bool)>,
        upto: u64,
    },
    /// What is in a folder, from someone who just read it
    Seen(PathBuf, Arc<Listing>),
    Pause(bool),
    Again,
    Write(Sender<()>),
    End,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Doing {
    #[default]
    Starting,
    /// Everything is read, for the first time or once more.
    Reading,
    /// Only what changes is read.
    Resting,
    Paused,
}

#[derive(Clone, Debug, Default)]
pub struct Status {
    pub doing: Doing,
    /// How much of the reading is done, from 0 to 1
    pub part: f32,
    /// The folder that is read now
    pub now: PathBuf,
    /// Everything that is known so far
    pub sum: Sum,
    /// When everything was last read, in seconds since 1970. 0 is never.
    pub full: i64,
    /// How long that took
    pub took: Duration,
    /// Folders that this program may not read
    pub refused: Vec<PathBuf>,
    pub memory: usize,
    pub on_disk: u64,
}

struct Shared {
    tree: RwLock<Tree>,
    status: Mutex<Status>,
    end: AtomicBool,
    pause: AtomicBool,
    /// Counts changes, so that others know when to look again
    turn: AtomicU64,
    wake: Arc<dyn Fn() + Send + Sync>,
}

pub struct Index {
    shared: Arc<Shared>,
    orders: Sender<Order>,
    tops: Vec<PathBuf>,
    worker: Option<JoinHandle<()>>,
}

/// Where the index is kept
pub fn file() -> PathBuf {
    config::cache_dir().join("index")
}

impl Index {
    /// Starts to read what is there already, and then what is missing. `wake` is called from another thread, now and
    /// then, when there is news. If there was one `before`, that ends first.
    pub fn start(
        options: &Indexing,
        file: PathBuf,
        wake: Arc<dyn Fn() + Send + Sync>,
        before: Option<Arc<Index>>,
    ) -> Self {
        let mut tops: Vec<PathBuf> = Vec::new();
        for folder in &options.folders {
            let path = whole_path(&folder.to_string_lossy());
            let path = path.canonicalize().unwrap_or(path);
            if !tops.contains(&path) {
                tops.push(path);
            }
        }
        // One that lies in another one is read with it.
        let all = tops.clone();
        tops.retain(|t| !all.iter().any(|o| o != t && t.starts_with(o)));
        let (orders, coming) = unbounded();
        let shared = Arc::new(Shared {
            tree: RwLock::new(Tree::new(&tops)),
            status: Mutex::default(),
            end: AtomicBool::new(false),
            pause: AtomicBool::new(false),
            turn: AtomicU64::new(0),
            wake,
        });
        let mut worker = Worker {
            shared: shared.clone(),
            rules: Rules::new(&options.leave_out, &options.only_sizes),
            about: format!("{tops:?} {:?} {:?}", options.leave_out, options.only_sizes),
            tops: tops.clone(),
            file,
            coming,
            #[cfg(target_os = "macos")]
            orders: orders.clone(),
            later: Vec::new(),
            upto: 0,
            #[cfg(target_os = "macos")]
            pace: Pace::default(),
            weighed: None,
            changed: None,
            told: Instant::now(),
            #[cfg(target_os = "macos")]
            events: None,
        };
        let start = move || {
            if let Some(before) = before {
                before.end();
            }
            worker.work();
        };
        let worker = std::thread::Builder::new().name("index".into()).spawn(start).ok();
        Self { shared, orders, tops, worker }
    }

    pub fn status(&self) -> Status {
        self.shared.status.lock().clone()
    }

    /// A number that changes whenever a size may have changed
    pub fn turn(&self) -> u64 {
        self.shared.turn.load(Relaxed)
    }

    pub fn covers(&self, dir: &Path) -> bool {
        self.tops.iter().any(|t| dir.starts_with(t))
    }

    /// How much is in a folder, if that is known
    pub fn sum(&self, dir: &Path) -> Option<Sum> {
        let tree = self.shared.tree.read_recursive();
        let (id, exact) = tree.find(dir)?;
        // While it is read for the first time, half of it would look like all of it.
        (exact && tree.modified(id) != 0 && self.is_whole()).then(|| tree.sum(id))
    }

    fn is_whole(&self) -> bool {
        self.shared.status.lock().full != 0
    }

    /// Whether what is in a folder can be found by name
    pub fn can_find(&self, dir: &Path) -> bool {
        let tree = self.shared.tree.read_recursive();
        tree.find(dir).is_some_and(|(id, exact)| exact && !tree.is_quiet(id)) && self.is_whole()
    }

    /// Calls `add` with everything below a folder, until that says that it is enough. Leaves out what `.gitignore` does.
    pub fn each(&self, dir: &Path, hidden: bool, add: &mut dyn FnMut(String, bool) -> bool) {
        let tree = self.shared.tree.read_recursive();
        if let Some((id, true)) = tree.find(dir) {
            tree.each(id, dir, hidden, add);
        }
    }

    /// Takes in what someone else just read, so that it is right at once.
    pub fn seen(&self, dir: &Path, listing: &Arc<Listing>) {
        if self.covers(dir) {
            let _ = self.orders.send(Order::Seen(dir.into(), listing.clone()));
        }
    }

    pub fn pause(&self, pause: bool) {
        self.shared.pause.store(pause, Relaxed);
        let _ = self.orders.send(Order::Pause(pause));
    }

    /// Reads everything once more.
    pub fn again(&self) {
        let _ = self.orders.send(Order::Again);
    }

    /// Writes what isn't written yet, before the program ends. Doesn't wait for long, and not at all while it reads.
    pub fn write(&self) {
        if self.status().doing != Doing::Resting {
            return;
        }
        let (done, wait) = crossbeam_channel::bounded(1);
        if self.orders.send(Order::Write(done)).is_ok() {
            let _ = wait.recv_timeout(Duration::from_secs(2));
        }
    }
}

impl Index {
    fn stop(&self) {
        self.shared.end.store(true, Relaxed);
        let _ = self.orders.send(Order::End);
    }

    /// Ends it, and waits until it has ended. After this it writes nothing any more.
    pub fn end(&self) {
        self.stop();
        while self.worker.as_ref().is_some_and(|w| !w.is_finished()) {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

impl Drop for Index {
    fn drop(&mut self) {
        self.stop();
    }
}

struct Worker {
    shared: Arc<Shared>,
    rules: Rules,
    /// The settings that it was made with. An index that was made with others is of no use.
    about: String,
    tops: Vec<PathBuf>,
    file: PathBuf,
    coming: Receiver<Order>,
    #[cfg(target_os = "macos")]
    orders: Sender<Order>,
    /// What came while everything was read
    later: Vec<Order>,
    /// The number of the last change that was heard of
    upto: u64,
    #[cfg(target_os = "macos")]
    pace: Pace,
    /// When it was last counted how much memory it takes
    weighed: Option<Instant>,
    /// Since when there is something that isn't written yet
    changed: Option<Instant>,
    told: Instant,
    #[cfg(target_os = "macos")]
    events: Option<events::Events>,
}

/// Folders of one folder that still have to be read. `share` is what each is worth of the whole work.
struct Open {
    dirs: Vec<Id>,
    share: f64,
}

/// Lets everything else go first: other programs, and other reading and writing.
fn step_back() {
    #[cfg(target_os = "macos")]
    // SAFETY: only concerns this thread.
    unsafe {
        libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_UTILITY, 0);
    }
    #[cfg(target_os = "linux")]
    // SAFETY: only concerns this thread. The second sets reading and writing to "when nobody else does".
    unsafe {
        libc::setpriority(libc::PRIO_PROCESS, 0, 15);
        libc::syscall(libc::SYS_ioprio_set, 1, 0, 3 << 13);
    }
    #[cfg(windows)]
    // SAFETY: only concerns this thread.
    unsafe {
        use windows_sys::Win32::System::Threading::{
            GetCurrentThread, SetThreadPriority, THREAD_MODE_BACKGROUND_BEGIN,
        };
        SetThreadPriority(GetCurrentThread(), THREAD_MODE_BACKGROUND_BEGIN);
    }
}

/// Whether the person wants the battery to last. Changes can wait then.
#[cfg(target_os = "macos")]
pub fn saves_power() -> bool {
    objc2_foundation::NSProcessInfo::processInfo().isLowPowerModeEnabled()
}

/// When a folder last changed, and on which disk it is
fn look(dir: &Path) -> io::Result<(i64, u64)> {
    let meta = std::fs::symlink_metadata(dir)?;
    if !meta.is_dir() {
        return Err(io::ErrorKind::NotADirectory.into());
    }
    let when = meta.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok());
    // Never zero, which stands for folders that weren't read yet
    let when = when.map_or(1, |d| d.as_nanos() as i64).max(1);
    #[cfg(unix)]
    let disk = std::os::unix::fs::MetadataExt::dev(&meta);
    #[cfg(not(unix))]
    let disk = 0;
    Ok((when, disk))
}

impl Worker {
    fn work(&mut self) {
        step_back();
        let known = self.load();
        #[cfg(target_os = "macos")]
        self.listen(known);
        let old = crate::text::now() - self.shared.status.lock().full > FULL_AGAIN;
        if !known || old {
            self.read_all();
        }
        self.rest();
        let mut looked = Instant::now();
        while !self.ends() {
            let order = match self.later.is_empty() {
                true => self.coming.recv_timeout(self.patience()),
                false => Ok(self.later.remove(0)),
            };
            match order {
                #[cfg(target_os = "macos")]
                Ok(Order::Changed { dirs, upto }) => {
                    let now = Instant::now();
                    for (dir, deep) in dirs {
                        // Writing the index is a change as well, but not one to write it for.
                        if self.file.parent() != Some(&dir) {
                            self.pace.changed(dir, deep, self.upto, now);
                        }
                    }
                    self.upto = self.upto.max(upto);
                }
                Ok(Order::Seen(dir, listing)) => {
                    self.saw(&dir, &listing);
                    self.rest();
                }
                Ok(Order::Again) => {
                    self.read_all();
                    self.rest();
                }
                Ok(Order::Pause(on)) => self.pause(on),
                Ok(Order::Write(done)) => {
                    // Where changes are remembered by the system, an old one is nearly as good.
                    let fresh = cfg!(target_os = "macos")
                        && self.changed.is_none_or(|c| c.elapsed() < Duration::from_secs(600))
                        && self.shared.status.lock().on_disk > 0;
                    if !fresh {
                        self.save();
                    }
                    let _ = done.send(());
                }
                Ok(Order::End) | Err(RecvTimeoutError::Disconnected) => break,
                Err(RecvTimeoutError::Timeout) => {}
            }
            #[cfg(target_os = "macos")]
            self.read_changed();
            if self.changed.is_some_and(|c| c.elapsed() > WRITE_AFTER) {
                self.save();
            }
            let paused = self.shared.pause.load(Relaxed);
            if !cfg!(target_os = "macos") && !paused && looked.elapsed() > LOOK_AGAIN {
                if crate::text::now() - self.shared.status.lock().full > FULL_AGAIN {
                    self.read_all();
                } else {
                    self.look_again();
                }
                self.rest();
                looked = Instant::now();
            }
        }
    }

    fn ends(&self) -> bool {
        self.shared.end.load(Relaxed)
    }

    /// Starts to hear of changes: from the last known one on, or from now on.
    #[cfg(target_os = "macos")]
    fn listen(&mut self, known: bool) {
        if !known {
            self.upto = events::now();
        }
        self.events = events::Events::start(&self.tops, Some(self.upto), self.orders.clone());
    }

    /// How long to wait for the next order
    fn patience(&self) -> Duration {
        #[cfg(target_os = "macos")]
        if let Some(next) = self.pace.next().filter(|_| !saves_power() && !self.shared.pause.load(Relaxed)) {
            return next.saturating_duration_since(Instant::now()).clamp(TOGETHER, Duration::from_secs(60));
        }
        Duration::from_secs(60)
    }

    /// Reads the folders in which something changed, as far as it is their turn.
    #[cfg(target_os = "macos")]
    fn read_changed(&mut self) {
        if saves_power() || self.shared.pause.load(Relaxed) || !self.later.is_empty() {
            return;
        }
        let due = self.pace.due(Instant::now());
        for (dir, deep) in &due {
            if self.ends() {
                return;
            }
            let start = Instant::now();
            let quiet = self.changed_in(dir, *deep);
            self.pace.was_read(dir, start.elapsed(), quiet, Instant::now());
        }
        if !due.is_empty() {
            self.rest();
        }
    }

    /// What says that the numbers of changes still mean the same
    fn record(&self) -> String {
        #[cfg(target_os = "macos")]
        return self.tops.iter().map(|t| events::record(t).unwrap_or_default()).collect::<Vec<_>>().join(" ");
        #[cfg(not(target_os = "macos"))]
        String::new()
    }

    fn news(&mut self, change: impl FnOnce(&mut Status)) {
        change(&mut self.shared.status.lock());
        self.shared.turn.fetch_add(1, Relaxed);
        (self.shared.wake)();
        self.told = Instant::now();
    }

    /// Says that nothing is to do for now.
    fn rest(&mut self) {
        let sum = self.shared.tree.read().whole();
        let doing = if self.shared.pause.load(Relaxed) { Doing::Paused } else { Doing::Resting };
        // Adding it up goes through all folders, so not each time.
        let memory = self.weighed.is_none_or(|w| w.elapsed() > Duration::from_secs(300)).then(|| {
            self.weighed = Some(Instant::now());
            self.shared.tree.read().memory()
        });
        let same = {
            let s = self.shared.status.lock();
            (s.sum, s.doing) == (sum, doing) && s.now.as_os_str().is_empty() && memory.is_none()
        };
        if !same {
            self.news(|s| {
                (s.doing, s.sum, s.now) = (doing, sum, PathBuf::new());
                s.memory = memory.unwrap_or(s.memory);
            });
        }
    }

    fn pause(&mut self, on: bool) {
        #[cfg(target_os = "macos")]
        if on {
            self.events = None;
        } else if self.events.is_none() {
            // The system tells what happened meanwhile.
            self.listen(true);
        }
        let _ = on;
        self.rest();
    }

    /// Reads one folder. Returns the folders in it: all, or only those that are new.
    fn read(&mut self, id: Id, dir: &Path, disk: u64, all: bool) -> Vec<Id> {
        let read = look(dir).and_then(|(when, on)| match on == disk {
            true => Ok(Some((when, Local.list(dir)?))),
            // Another disk, or a server that looks like a folder
            false => Ok(None),
        });
        let mut tree = self.shared.tree.write();
        match read {
            Ok(Some((when, listing))) => {
                let new = tree.take(id, dir, &listing, when, &self.rules);
                if all { tree.below(id).to_vec() } else { new }
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                tree.remove(id);
                Vec::new()
            }
            other => {
                // Another program wouldn't get to know more about those that are refused.
                tree.leave(id, other.is_ok());
                drop(tree);
                if other.is_err() {
                    let mut status = self.shared.status.lock();
                    if status.refused.len() < 50 && !status.refused.iter().any(|r| r == dir) {
                        status.refused.push(dir.into());
                    }
                }
                Vec::new()
            }
        }
    }

    /// Reads these folders and what is below them. False if it was ended before that was done.
    fn read_below(&mut self, first: Vec<Id>, disk: u64, all: bool, tell: bool, from: f64, part: f64) -> bool {
        let share = part / first.len().max(1) as f64;
        let (mut open, mut done) = (vec![Open { dirs: first, share }], from);
        while let Some(last) = open.last_mut() {
            let Some(id) = last.dirs.pop() else {
                open.pop();
                continue;
            };
            let share = last.share;
            if !self.may_go_on() {
                return false;
            }
            let dir = self.shared.tree.read().path(id);
            let dirs = self.read(id, &dir, disk, all);
            if dirs.is_empty() {
                done += share;
            } else {
                open.push(Open { share: share / dirs.len() as f64, dirs });
            }
            if tell && self.told.elapsed() > NEWS {
                let sum = self.shared.tree.read().whole();
                self.news(|s| (s.part, s.now, s.sum) = (done as f32, dir, sum));
            }
        }
        true
    }

    /// Waits while it is paused. False if it is to end.
    fn may_go_on(&mut self) -> bool {
        while let Ok(order) = self.coming.try_recv() {
            self.later.push(order);
        }
        let mut told = false;
        while self.shared.pause.load(Relaxed) && !self.ends() {
            if !told {
                self.news(|s| s.doing = Doing::Paused);
                told = true;
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        if told {
            self.news(|s| s.doing = Doing::Reading);
        }
        !self.ends()
    }

    fn read_all(&mut self) {
        let start = Instant::now();
        self.news(|s| {
            (s.doing, s.part) = (Doing::Reading, 0.);
            s.refused.clear();
        });
        // What is heard while it reads belongs to it, so nothing has to be read twice after a restart.
        #[cfg(target_os = "macos")]
        let from = events::now();
        let tops = self.shared.tree.read().tops().to_vec();
        let part = 1. / tops.len().max(1) as f64;
        for (n, (id, dir)) in tops.into_iter().zip(self.tops.clone()).enumerate() {
            let disk = look(&dir).map_or(0, |l| l.1);
            if !self.read_below(vec![id], disk, true, true, n as f64 * part, part) {
                return;
            }
        }
        #[cfg(target_os = "macos")]
        {
            self.upto = self.upto.max(from);
            self.pace.clear();
        }
        let took = start.elapsed();
        self.news(|s| (s.full, s.took, s.part) = (crate::text::now(), took, 1.));
        self.save();
    }

    /// Reads a folder in which something changed. Says whether its names aren't of interest.
    #[cfg(any(target_os = "macos", test))]
    fn changed_in(&mut self, dir: &Path, deep: bool) -> bool {
        let Some((id, exact)) = self.shared.tree.read().find(dir) else { return true };
        let above = if exact { dir.to_path_buf() } else { self.shared.tree.read().path(id) };
        // Folders that are left out aren't in the tree. What happens in them isn't of interest.
        if !exact {
            let next = dir.strip_prefix(&above).ok().and_then(|r| r.components().next());
            let out = |name| self.rules.leaves_out(&above, name) || self.rules.is_system(&above, name);
            if next.is_some_and(|n| out(n.as_os_str())) {
                return true;
            }
        }
        let (disk, quiet) = (self.disk_of(&above), self.shared.tree.read().is_quiet(id));
        let new = self.read(id, &above, disk, deep);
        self.read_below(new, disk, deep, false, 0., 0.);
        self.changed.get_or_insert_with(Instant::now);
        quiet
    }

    fn disk_of(&self, dir: &Path) -> u64 {
        let top = self.tops.iter().find(|t| dir.starts_with(t));
        top.and_then(|t| look(t).ok()).map_or(0, |l| l.1)
    }

    fn saw(&mut self, dir: &Path, listing: &Listing) {
        let dir = &dir.canonicalize().unwrap_or_else(|_| dir.into());
        let Some((id, true)) = self.shared.tree.read().find(dir) else { return };
        let Ok((when, _)) = look(dir) else { return };
        let new = self.shared.tree.write().take(id, dir, listing, when, &self.rules);
        let disk = self.disk_of(dir);
        self.read_below(new, disk, false, false, 0., 0.);
        self.changed.get_or_insert_with(Instant::now);
    }

    /// Asks every folder when it last changed, and reads those that did since. Files that only grew aren't noticed.
    fn look_again(&mut self) {
        let tops = self.shared.tree.read().tops().to_vec();
        for (id, top) in tops.into_iter().zip(self.tops.clone()) {
            let disk = look(&top).map_or(0, |l| l.1);
            let mut rest = vec![id];
            while let Some(id) = rest.pop() {
                if !self.may_go_on() {
                    return;
                }
                let (dir, then) = {
                    let tree = self.shared.tree.read();
                    (tree.path(id), tree.modified(id))
                };
                if look(&dir).is_ok_and(|(now, _)| now == then) {
                    rest.extend(self.shared.tree.read().below(id));
                } else {
                    rest.extend(self.read(id, &dir, disk, true));
                    self.changed.get_or_insert_with(Instant::now);
                }
            }
        }
    }

    // ── On the disk ──

    fn save(&mut self) {
        self.changed = None;
        let (full, took) = {
            let status = self.shared.status.lock();
            (status.full, status.took)
        };
        if full == 0 || self.ends() {
            return;
        }
        let new = self.file.with_extension("new");
        let write = || -> io::Result<u64> {
            std::fs::create_dir_all(self.file.parent().unwrap_or(Path::new("/")))?;
            let mut options = std::fs::OpenOptions::new();
            options.write(true).create(true).truncate(true);
            // It holds the names of all files, so nobody else may read it.
            #[cfg(unix)]
            std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
            let mut out = BufWriter::new(options.open(&new)?);
            out.write_all(MAGIC)?;
            let mut out = flate2::write::DeflateEncoder::new(out, flate2::Compression::fast());
            for text in [&self.about, &self.record()] {
                put(&mut out, text.len() as u64)?;
                out.write_all(text.as_bytes())?;
            }
            #[cfg(target_os = "macos")]
            let upto = self.pace.upto(self.upto);
            #[cfg(not(target_os = "macos"))]
            let upto = self.upto;
            for n in [upto, full as u64, took.as_millis() as u64] {
                put(&mut out, n)?;
            }
            // Into memory first, so that nobody waits for the disk.
            let mut data = Vec::new();
            self.shared.tree.read().write(&mut data)?;
            out.write_all(&data)?;
            out.finish()?.flush()?;
            std::fs::rename(&new, &self.file)?;
            Ok(self.file.metadata()?.len())
        };
        match write() {
            Ok(size) => self.shared.status.lock().on_disk = size,
            Err(_) => _ = std::fs::remove_file(&new),
        }
    }

    /// Takes the index from the last time, if it was made in the same way.
    fn load(&mut self) -> bool {
        let read = || -> io::Result<(Tree, u64, i64, Duration, u64)> {
            let mut from = BufReader::new(std::fs::File::open(&self.file)?);
            let size = from.get_ref().metadata()?.len();
            let mut magic = [0; MAGIC.len()];
            from.read_exact(&mut magic)?;
            let mut from = BufReader::new(flate2::read::DeflateDecoder::new(from));
            for wanted in [&self.about, &self.record()] {
                let len = get(&mut from)?;
                let mut text = String::new();
                (&mut from).take(len.min(1 << 20)).read_to_string(&mut text)?;
                if magic != MAGIC || text != *wanted {
                    return Err(io::ErrorKind::InvalidData.into());
                }
            }
            let (upto, full, took) = (get(&mut from)?, get(&mut from)?, get(&mut from)?);
            Ok((Tree::read(&mut from)?, upto, full as i64, Duration::from_millis(took), size))
        };
        let Ok((tree, upto, full, took, size)) = read() else { return false };
        *self.shared.tree.write() = tree;
        self.upto = upto;
        let mut status = self.shared.status.lock();
        (status.full, status.took, status.on_disk) = (full, took, size);
        true
    }
}

/// Removes the index from the disk.
pub fn forget() -> io::Result<()> {
    match std::fs::remove_file(file()) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn wait(index: &Index, what: &str, done: impl Fn(&Index) -> bool) {
        let end = Instant::now() + Duration::from_secs(25);
        while !done(index) {
            assert!(Instant::now() < end, "{what}: {:?}", index.status());
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn rests(index: &Index) -> bool {
        index.status().doing == Doing::Resting && index.status().full != 0
    }

    fn sample() -> (tempfile::TempDir, PathBuf, Indexing) {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().canonicalize().unwrap().join("home");
        for (path, size) in [("a/one", 100), ("a/deep/er/two", 200), ("node_modules/x/js", 50), ("left/out", 1000)] {
            let path = home.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, vec![0; size]).unwrap();
        }
        let options = Indexing {
            enabled: true,
            folders: vec![home.clone()],
            leave_out: vec!["LEFT".into()],
            ..Default::default()
        };
        (dir, home, options)
    }

    #[test]
    fn reads_everything_and_keeps_it() {
        let (dir, home, options) = sample();
        let file = dir.path().join("index");
        let index = Index::start(&options, file.clone(), Arc::new(|| {}), None);
        wait(&index, "reads", rests);
        let sum = index.sum(&home).unwrap();
        assert_eq!((sum.bytes, sum.files, sum.dirs, sum.holes), (350, 3, 6, 1));
        assert_eq!(index.sum(&home.join("a/deep")).unwrap().bytes, 200);
        assert_eq!(index.sum(&home.join("left")), None);
        assert_eq!(index.sum(Path::new("/elsewhere")), None);
        let mut names = Vec::new();
        index.each(&home, false, &mut |n, _| {
            names.push(n.replace('\\', "/"));
            true
        });
        names.sort();
        assert_eq!(names, ["a", "a/deep", "a/deep/er", "a/deep/er/two", "a/one"]);
        assert!(index.status().on_disk > 0 && index.status().memory > 0);

        // What someone else read is taken in at once.
        fs::write(home.join("a/three"), vec![0; 7]).unwrap();
        index.seen(&home.join("a"), &Arc::new(Local.list(&home.join("a")).unwrap()));
        wait(&index, "takes in", |i| i.sum(&home).unwrap().bytes == 357);
        index.write();
        drop(index);

        // The next one starts with all of it, unless it is to look at other folders.
        let index = Index::start(&options, file.clone(), Arc::new(|| {}), None);
        wait(&index, "loads", rests);
        assert!(index.sum(&home).unwrap().bytes >= 350);
        // One with other settings takes over.
        let other = Indexing { leave_out: Vec::new(), ..options };
        let index = Index::start(&other, file.clone(), Arc::new(|| {}), Some(Arc::new(index)));
        wait(&index, "reads again", rests);
        assert_eq!(index.sum(&home).unwrap().bytes, 1357);
        drop(index);
        fs::write(&file, "not an index").unwrap();
        let index = Index::start(&other, file, Arc::new(|| {}), None);
        wait(&index, "doesn't mind a broken one", rests);
        assert_eq!(index.sum(&home).unwrap().holes, 0);
    }

    #[test]
    fn finds_the_same_as_without_it() {
        use crate::find::Finder;
        let (dir, home, _) = sample();
        for (path, text) in [
            ("a/.gitignore", "*.log\nbuild/\n!keep.log\n"),
            ("a/x.log", ""),
            ("a/keep.log", ""),
            ("a/build/out", ""),
            ("a/deep/.gitignore", "!y.log"),
            ("a/deep/y.log", ""),
            ("a/deep/er/z.log", ""),
            (".hidden/file", ""),
            (".git/config", ""),
            ("umlaut/ä b", ""),
        ] {
            fs::create_dir_all(home.join(path).parent().unwrap()).unwrap();
            fs::write(home.join(path), text).unwrap();
        }
        let options = Indexing { enabled: true, folders: vec![home.clone()], ..Default::default() };
        let index = Arc::new(Index::start(&options, dir.path().join("index"), Arc::new(|| {}), None));
        wait(&index, "reads", rests);
        let find = |root: &Path, hidden, index| {
            let mut finder = Finder::start(Arc::new(Local), root.into(), hidden, index, Arc::new(|| {}));
            finder.search("");
            while finder.is_busy() {
                finder.update();
                std::thread::sleep(Duration::from_millis(1));
            }
            let mut all: Vec<_> = finder.get(0..100).into_iter().map(|f| (f.path, f.dir)).collect();
            all.sort();
            all
        };
        for root in [home.clone(), home.join("a"), home.join("a/deep")] {
            for hidden in [false, true] {
                let with = find(&root, hidden, Some(index.clone()));
                assert_eq!(with, find(&root, hidden, None), "{root:?} {hidden}");
                assert!(with.len() > 2);
            }
        }
        assert!(index.can_find(&home) && !index.can_find(&home.join("node_modules")));
        // A folder whose names aren't kept is read instead.
        assert_eq!(find(&home.join("node_modules"), false, Some(index)).len(), 2);
    }

    #[test]
    fn pauses_and_goes_on() {
        let (dir, home, options) = sample();
        let index = Index::start(&options, dir.path().join("index"), Arc::new(|| {}), None);
        wait(&index, "reads", rests);
        index.pause(true);
        wait(&index, "pauses", |i| i.status().doing == Doing::Paused);
        fs::remove_dir_all(home.join("a/deep")).unwrap();
        index.pause(false);
        index.again();
        wait(&index, "goes on", |i| rests(i) && i.sum(&home).unwrap().bytes == 150);
    }

    #[test]
    fn looks_again_where_nobody_tells() {
        let (dir, home, options) = sample();
        let (_orders, coming) = unbounded();
        let shared = Arc::new(Shared {
            tree: RwLock::new(Tree::new(std::slice::from_ref(&home))),
            status: Mutex::default(),
            end: AtomicBool::new(false),
            pause: AtomicBool::new(false),
            turn: AtomicU64::new(0),
            wake: Arc::new(|| {}),
        });
        let mut worker = Worker {
            shared: shared.clone(),
            rules: Rules::new(&options.leave_out, &options.only_sizes),
            about: String::new(),
            tops: vec![home.clone()],
            file: dir.path().join("index"),
            coming,
            #[cfg(target_os = "macos")]
            orders: _orders,
            later: Vec::new(),
            upto: 0,
            #[cfg(target_os = "macos")]
            pace: Pace::default(),
            weighed: None,
            changed: None,
            told: Instant::now(),
            #[cfg(target_os = "macos")]
            events: None,
        };
        worker.read_all();
        std::thread::sleep(Duration::from_millis(20));
        fs::create_dir_all(home.join("a/deep/new")).unwrap();
        fs::write(home.join("a/deep/new/file"), vec![0; 9]).unwrap();
        fs::remove_file(home.join("a/one")).unwrap();
        worker.look_again();
        assert_eq!(shared.tree.read().whole().bytes, 259);
        // The same through the other way of hearing about it
        fs::remove_dir_all(home.join("a/deep")).unwrap();
        worker.changed_in(&home.join("a/deep/new"), false);
        worker.changed_in(&home.join("a"), false);
        worker.changed_in(&home.join("left/x"), false);
        assert_eq!(shared.tree.read().whole().bytes, 50);
    }

    /// Only the Mac remembers changes. The sandbox of the tests lets it tell of them.
    #[cfg(target_os = "macos")]
    #[test]
    fn hears_of_changes_also_from_before() {
        let (dir, home, options) = sample();
        let file = dir.path().join("index");
        let index = Index::start(&options, file.clone(), Arc::new(|| {}), None);
        wait(&index, "reads", rests);
        fs::write(home.join("a/deep/er/three"), vec![0; 1000]).unwrap();
        wait(&index, "hears", |i| i.sum(&home).unwrap().bytes == 1350);
        drop(index);
        fs::write(home.join("a/four"), vec![0; 5000]).unwrap();
        std::thread::sleep(Duration::from_millis(1500));
        let index = Index::start(&options, file, Arc::new(|| {}), None);
        wait(&index, "hears later", |i| rests(i) && i.sum(&home).is_some_and(|s| s.bytes == 6350));
    }
}

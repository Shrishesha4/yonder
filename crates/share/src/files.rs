//! Sending and taking files. The one who takes them asks for each file, from the place on that is still missing, so a
//! transfer that broke off goes on where it was.

use crate::names::Name;
use crate::net::{Event, Inner, Share, Waiting, finish, hold, refusal, soon};
use crate::wire::{self, Ask, Get, Item, No, Offer, PART, Reply, SMALL, Top, What, lost, read, write};
use iroh::EndpointId;
use iroh::endpoint::{Connection, ConnectionError, ReadError, RecvStream, SendStream};
use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::{Semaphore, mpsc, oneshot};
use tokio::task::{JoinSet, spawn_blocking};
use yonder_core::fs::is_stopped;
use yonder_core::ops::{Progress, copy_name};
use yonder_core::ssh::{Hub, Lane};
use yonder_core::{Fs, Kind, Location, Source};

/// So long is waited for a friend who suddenly isn't there any more.
const BACK_SOON: Duration = Duration::from_secs(if cfg!(test) { 20 } else { 120 });
/// So long is waited for the friend to say yes.
const THINKING: Duration = Duration::from_secs(600);
/// So many large files, or bundles of little ones, are on their way together.
const TOGETHER: usize = 24;
/// Files up to this size come in bundles. To a friend across an ocean, every question takes a quarter of a second.
const LITTLE: u64 = 256 << 10;
/// A bundle never holds more than this.
const BUNDLE: u64 = 8 << 20;
/// Files up to this size are written in one go.
const ONE_GO: u64 = 1 << 20;
const PIECE: usize = 512 << 10;
const MOST_ITEMS: u64 = 5_000_000;
/// What the sum of a list is for
const LIST: &str = "yonder 2026 a list of files";

/// An offer with the line it came over
pub(crate) struct Link {
    pub connection: Connection,
    pub to: SendStream,
    pub from: RecvStream,
    pub offer: Offer,
}

#[derive(Debug, Default)]
pub struct Sent {
    pub files: u64,
    pub problems: Vec<(Location, String)>,
    /// Links, which aren't sent
    pub links: u64,
}

#[derive(Debug, Default)]
pub struct Received {
    /// What is new in the folder
    pub places: Vec<PathBuf>,
    pub files: u64,
    pub problems: Vec<(String, String)>,
}

struct Packed {
    items: Vec<Item>,
    places: Vec<Location>,
    offer: Offer,
}

/// Waits until the person stops it.
async fn stopped(progress: &Progress) -> io::Error {
    loop {
        if let Err(e) = progress.ticker.check() {
            return e;
        }
        tokio::time::sleep(Duration::from_millis(80)).await;
    }
}

/// Ends the connection in every case, and tells the other side whether that was meant.
struct Ending {
    connection: Connection,
    fine: bool,
}

impl Drop for Ending {
    fn drop(&mut self) {
        self.connection.close(if self.fine { wire::DONE } else { wire::STOPPED }.into(), b"");
    }
}

/// Whether the line broke, and not one of the two people ended it
fn broke(connection: &Connection) -> bool {
    match connection.close_reason() {
        None => false,
        // Whoever closes Yonder ends the connection without saying one of these.
        Some(ConnectionError::ApplicationClosed(c)) => {
            ![wire::DONE, wire::STOPPED].iter().any(|own| c.error_code == (*own).into())
        }
        Some(_) => true,
    }
}

fn was_stopped(connection: &Connection) -> bool {
    matches!(connection.close_reason(), Some(ConnectionError::ApplicationClosed(c)) if c.error_code == wire::STOPPED.into())
}

fn turned_off() -> io::Error {
    io::Error::other("Sharing was turned off")
}

fn note(progress: &Progress, text: Option<String>) {
    *progress.note.lock() = text;
}

/// Finds everything there is to send.
fn pack(hub: &Hub, items: &[Location], name: Name, progress: &Progress, sent: &mut Sent) -> io::Result<Packed> {
    let (mut all, mut places, mut tops, mut top_count) = (Vec::new(), Vec::new(), Vec::new(), 0);
    let mut names = HashMap::<String, usize>::new();
    progress.counting.store(true, Relaxed);
    for place in items {
        let found = hub.fs(&place.source, Lane::Transfer).and_then(|fs| Ok((fs.stat(&place.path, true)?, fs)));
        let (meta, fs) = match found {
            Ok(found) => found,
            Err(e) => {
                sent.problems.push((place.clone(), e.to_string()));
                continue;
            }
        };
        // Things from different folders can have the same name.
        let file_name = place.path.file_name().unwrap_or(OsStr::new("files"));
        let mut own = file_name.to_string_lossy().replace('/', "_");
        let count = names.entry(own.clone()).or_default();
        *count += 1;
        if *count > 1 {
            own = copy_name(file_name, *count - 1, meta.kind == Kind::Dir).to_string_lossy().into_owned();
        }
        let before = progress.total_bytes.load(Relaxed);
        let mut open = vec![(own.clone(), place.path.clone(), meta.kind, meta.size, meta.modified, meta.mode)];
        while let Some((path, at, kind, size, modified, mode)) = open.pop() {
            progress.ticker.check()?;
            if all.len() as u64 >= MOST_ITEMS {
                return Err(io::Error::other("These are too many files at once"));
            }
            match kind {
                Kind::Dir => {
                    all.push(Item { path: path.clone(), what: What::Dir });
                    places.push(Location::new(place.source.clone(), &at));
                    let list = match fs.list(&at) {
                        Ok(list) => list,
                        Err(e) => {
                            sent.problems.push((Location::new(place.source.clone(), &at), e.to_string()));
                            continue;
                        }
                    };
                    for (i, entry) in list.entries.iter().enumerate() {
                        let name = list.name(i);
                        let path = format!("{path}/{}", name.to_string_lossy());
                        let at = yonder_core::place::join(&place.source, &at, name);
                        open.push((path, at, entry.kind, entry.size, entry.modified, entry.mode));
                    }
                }
                Kind::File => {
                    all.push(Item { path, what: What::File { size, modified, runs: mode & 0o111 != 0 } });
                    places.push(Location::new(place.source.clone(), &at));
                    progress.total_bytes.fetch_add(size, Relaxed);
                    progress.total_files.fetch_add(1, Relaxed);
                }
                // A link leads to somewhere else on the friend's computer, or to nothing.
                Kind::Link => sent.links += 1,
                _ => {}
            }
        }
        top_count += 1;
        if tops.len() < 40 {
            let size = progress.total_bytes.load(Relaxed) - before;
            tops.push(Top { name: own, is_dir: meta.kind == Kind::Dir, size });
        }
    }
    progress.counting.store(false, Relaxed);
    let mut sum = blake3::Hasher::new_derive_key(LIST);
    for part in parts(&all) {
        sum.update(&postcard::to_stdvec(part).map_err(io::Error::other)?);
    }
    let offer = Offer {
        name,
        token: *sum.finalize().as_bytes().first_chunk().expect("32 bytes"),
        files: progress.total_files.load(Relaxed),
        bytes: progress.total_bytes.load(Relaxed),
        tops,
        top_count,
    };
    Ok(Packed { items: all, places, offer })
}

/// So much of the list is sent at once.
fn parts(items: &[Item]) -> impl Iterator<Item = &[Item]> {
    items.chunks(2000)
}

impl Share {
    /// Offers files to a friend, and sends them if the friend wants them. Returns when that is over.
    pub fn send(&self, to: EndpointId, hub: &Hub, items: &[Location], progress: &Arc<Progress>) -> io::Result<Sent> {
        let mut sent = Sent::default();
        let packed = pack(hub, items, self.name(), progress, &mut sent)?;
        if packed.items.is_empty() {
            return Ok(sent);
        }
        let mut open = HashMap::new();
        for place in items {
            if !open.contains_key(&place.source) {
                open.insert(place.source.clone(), hub.fs(&place.source, Lane::Transfer)?);
            }
        }
        let work = Arc::new(Sending { packed, open, progress: progress.clone(), problems: Mutex::default() });
        let name = hold(&self.inner.book).friend(&to).map(|f| f.shown()).unwrap_or_default();
        sent.files = self.runtime().block_on(async {
            let mut agreed = false;
            let mut last = Instant::now();
            loop {
                let connection = tokio::select! {
                    done = self.inner.connect(to) => done,
                    e = stopped(progress) => return Err(e),
                };
                let error = match connection {
                    Err(e) => e,
                    Ok(connection) => {
                        let mut ending = Ending { connection: connection.clone(), fine: false };
                        let result = tokio::select! {
                            result = work.run(&connection, &name, &mut agreed) => result,
                            e = stopped(progress) => return Err(e),
                        };
                        match result {
                            Ok(files) => {
                                ending.fine = true;
                                return Ok(files);
                            }
                            Err(_) if was_stopped(&connection) => {
                                let text = if agreed { "stopped it" } else { "said no" };
                                return Err(io::Error::other(format!("{name} {text}")));
                            }
                            Err(_) if self.is_off(&connection) => return Err(turned_off()),
                            Err(e) if !broke(&connection) => return Err(e),
                            Err(e) => {
                                last = Instant::now();
                                e
                            }
                        }
                    }
                };
                // Before anything was agreed to, nothing is lost.
                if self.inner.endpoint.is_closed() {
                    return Err(turned_off());
                }
                if !agreed || last.elapsed() > BACK_SOON {
                    return Err(error);
                }
                note(progress, Some(format!("{name} is gone. Waiting for them to come back…")));
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
        })?;
        sent.problems.append(&mut hold(&work.problems));
        Ok(sent)
    }

    /// Doesn't take what a friend offers.
    pub fn decline(&self, number: u64) {
        if let Some(link) = take_offer(&self.inner, number) {
            self.refuse(link, No::Declined);
        }
    }

    /// Takes what a friend offers into a folder on this computer. Nothing that is there is replaced. Returns when all
    /// of it is there.
    pub fn receive(&self, number: u64, hub: &Hub, into: &Path, progress: &Arc<Progress>) -> io::Result<Received> {
        let fs = hub.fs(&Source::LOCAL, Lane::Transfer)?;
        let Some(link) = take_offer(&self.inner, number) else {
            return Err(io::Error::other("They took it back"));
        };
        let (id, token) = (link.connection.remote_id(), link.offer.token);
        let name = hold(&self.inner.book).friend(&id).map(|f| f.shown()).unwrap_or_default();
        progress.total_bytes.store(link.offer.bytes, Relaxed);
        progress.total_files.store(link.offer.files, Relaxed);
        let here = Claimed::new(&self.inner.claimed, into, &id, &token);
        let work = Arc::new(Taking {
            into: into.to_path_buf(),
            here: here.path.clone(),
            fs,
            mark: self.inner.mark,
            progress: progress.clone(),
            done: Mutex::default(),
            problems: Mutex::default(),
            is_whole: AtomicBool::new(false),
        });
        // Room for what isn't there yet from an earlier try
        let room = std::fs::create_dir_all(into).and_then(|_| work.fs.space(into)).map(|s| s.free);
        if room.is_ok_and(|free| free < link.offer.bytes.saturating_sub(work.size_here())) {
            self.refuse(link, No::Room);
            return Err(io::Error::from(io::ErrorKind::StorageFull));
        }
        let result = self.runtime().block_on(async {
            let mut link = link;
            loop {
                let connection = link.connection.clone();
                let mut ending = Ending { connection: connection.clone(), fine: false };
                let result = tokio::select! {
                    result = work.clone().run(link) => result,
                    e = stopped(progress) => Err(e),
                };
                match result {
                    Ok(received) => {
                        ending.fine = true;
                        return Ok(received);
                    }
                    Err(e) if is_stopped(&e) => return Err((e, false)),
                    Err(_) if self.is_off(&connection) => return Err((turned_off(), true)),
                    Err(_) if was_stopped(&connection) => {
                        return Err((io::Error::other(format!("{name} stopped it")), false));
                    }
                    Err(e) if !broke(&connection) => return Err((e, false)),
                    Err(_) => {}
                }
                drop(ending);
                note(progress, Some(format!("{name} is gone. Waiting for them to come back…")));
                let (to, back) = oneshot::channel();
                hold(&self.inner.broken).insert((id, token), to);
                let next = tokio::select! {
                    back = back => back.map_err(|_| (lost("they didn't come back"), true)),
                    e = stopped(progress) => Err((e, false)),
                    _ = self.inner.endpoint.closed() => Err((turned_off(), true)),
                    _ = tokio::time::sleep(BACK_SOON) => {
                        let text = format!("{name} didn't come back. If they send it again, it goes on from here");
                        Err((io::Error::other(text), true))
                    }
                };
                hold(&self.inner.broken).remove(&(id, token));
                link = next?;
            }
        });
        note(progress, None);
        result.map_err(|(e, keep)| {
            if work.is_whole.load(Relaxed) {
                return io::Error::new(e.kind(), format!("{e}. All of it is in {}", work.here.display()));
            }
            // Pieces that were on their way to the disk may still make files while the folder is emptied.
            for _ in 0..if keep { 0 } else { 20 } {
                match std::fs::remove_dir_all(&work.here) {
                    Err(e) if e.kind() != io::ErrorKind::NotFound => std::thread::sleep(Duration::from_millis(50)),
                    _ => break,
                }
            }
            e
        })
    }

    /// Whether it ended because sharing did. Nothing here ends a connection before the work on it is over.
    fn is_off(&self, connection: &Connection) -> bool {
        let here = matches!(connection.close_reason(), Some(ConnectionError::LocallyClosed));
        here || self.inner.endpoint.is_closed()
    }

    fn refuse(&self, mut link: Link, no: No) {
        self.runtime().spawn(async move {
            let _ = write(&mut link.to, &Reply::<()>::Err(no)).await;
            finish(link.to).await;
            link.connection.close(wire::DONE.into(), b"");
        });
    }
}

fn take_offer(inner: &Inner, number: u64) -> Option<Link> {
    let mut waiting = hold(&inner.waiting);
    if !matches!(waiting.get(&number), Some(Waiting::Offer { .. })) {
        return None;
    }
    let Some(Waiting::Offer { link, .. }) = waiting.remove(&number) else { return None };
    drop(waiting);
    inner.say(Event::Over(number));
    Some(*link)
}

/// Puts what is missing into bundles: large files each for themselves, and little ones together, but in enough bundles
/// to keep all lines busy.
fn bundles(items: &[Item], is_there: impl Fn(u32) -> bool) -> impl Iterator<Item = Vec<u32>> {
    let size = move |n: u32| match items[n as usize].what {
        What::File { size, .. } if !is_there(n) => Some(size),
        _ => None,
    };
    let all = 0..items.len() as u32;
    let little = all.clone().filter(|n| size(*n).is_some_and(|s| s <= LITTLE)).count();
    let most = (little / (2 * TOGETHER)).clamp(16, 500);
    let mut numbers = all;
    let (mut bundle, mut bytes) = (Vec::new(), 0);
    std::iter::from_fn(move || {
        for number in numbers.by_ref() {
            match size(number) {
                None => {}
                Some(size) if size > LITTLE => return Some(vec![number]),
                Some(size) => {
                    if bytes + size > BUNDLE {
                        bytes = size;
                        return Some(std::mem::replace(&mut bundle, vec![number]));
                    }
                    bytes += size;
                    bundle.push(number);
                    if bundle.len() >= most {
                        bytes = 0;
                        return Some(std::mem::take(&mut bundle));
                    }
                }
            }
        }
        (!bundle.is_empty()).then(|| std::mem::take(&mut bundle))
    })
}

fn changed() -> io::Error {
    io::Error::other("It changed while it was sent")
}

fn unreadable() -> io::Error {
    io::Error::other("It can't be read there")
}

/// The hidden folder of one transfer. The same friend finds the same one again, unless it is in use right now.
struct Claimed<'a> {
    all: &'a Mutex<HashSet<PathBuf>>,
    path: PathBuf,
}

impl<'a> Claimed<'a> {
    fn new(all: &'a Mutex<HashSet<PathBuf>>, into: &Path, from: &EndpointId, token: &[u8; 16]) -> Self {
        let mut used = hold(all);
        for n in 0_u64.. {
            let mut sum = blake3::Hasher::new_derive_key("yonder 2026 a transfer");
            sum.update(from.as_bytes()).update(token).update(&n.to_le_bytes());
            let path = into.join(format!(".yonder-{}", &sum.finalize().to_hex()[..24]));
            if used.insert(path.clone()) {
                return Self { all, path };
            }
        }
        unreachable!("one of them is free")
    }
}

impl Drop for Claimed<'_> {
    fn drop(&mut self) {
        hold(self.all).remove(&self.path);
    }
}

struct Sending {
    packed: Packed,
    open: HashMap<Source, Arc<dyn Fs>>,
    progress: Arc<Progress>,
    problems: Mutex<Vec<(Location, String)>>,
}

impl Sending {
    async fn run(self: &Arc<Self>, connection: &Connection, name: &str, agreed: &mut bool) -> io::Result<u64> {
        let (mut to, mut from) = connection.open_bi().await.map_err(lost)?;
        write(&mut to, &Ask::Offer(self.packed.offer.clone())).await?;
        note(&self.progress, Some(format!("Waiting for {name} to say yes")));
        let reply = tokio::time::timeout(THINKING, read::<Reply<()>>(&mut from, SMALL)).await;
        reply.map_err(|_| io::Error::other(format!("{name} didn't answer")))??.map_err(|no| refusal(no, name))?;
        *agreed = true;
        note(&self.progress, None);
        for part in parts(&self.packed.items) {
            write(&mut to, &part).await?;
        }
        write(&mut to, &Vec::<Item>::new()).await?;
        // How much of it is there already
        let have: u64 = read(&mut from, SMALL).await?;
        self.progress.ticker.bytes.store(have, Relaxed);
        self.progress.files.store(0, Relaxed);
        let mut given = JoinSet::new();
        let mut end = std::pin::pin!(read::<u64>(&mut from, SMALL));
        loop {
            tokio::select! {
                files = &mut end => return files,
                next = connection.accept_bi() => match next {
                    Ok((to, from)) => _ = given.spawn(self.clone().give(to, from)),
                    // The last word may have come together with the end of the connection.
                    Err(_) => return end.await,
                },
                Some(_) = given.join_next() => {}
            }
        }
    }

    /// Sends one file, or a bundle of little ones.
    async fn give(self: Arc<Self>, mut to: SendStream, mut from: RecvStream) {
        let given = match soon(read(&mut from, SMALL)).await {
            Ok(Get::One { item, at }) => self.give_one(&mut to, item, at).await,
            Ok(Get::Little(items)) => self.give_little(&mut to, items).await,
            Err(e) => Err(e),
        };
        let _ = match given {
            Ok(()) => to.finish(),
            Err(_) => to.reset(wire::STOPPED.into()),
        };
    }

    /// Where a file is, and how large it was when it was offered. Nothing else can be asked for.
    fn file(&self, item: u32) -> io::Result<(&Location, u64)> {
        match (self.packed.places.get(item as usize), self.packed.items.get(item as usize).map(|i| i.what)) {
            (Some(place), Some(What::File { size, .. })) => Ok((place, size)),
            _ => Err(io::ErrorKind::InvalidInput.into()),
        }
    }

    fn failed(&self, place: &Location, why: String) {
        hold(&self.problems).push((place.clone(), why));
    }

    async fn give_little(self: &Arc<Self>, to: &mut SendStream, items: Vec<u32>) -> io::Result<()> {
        if items.iter().any(|i| self.file(*i).map_or(true, |(_, size)| size > LITTLE)) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let (tx, mut pieces) = mpsc::channel(3);
        let this = self.clone();
        spawn_blocking(move || {
            let (mut piece, mut files, mut bytes) = (Vec::new(), 0, 0);
            for (at, item) in items.iter().enumerate() {
                let Ok((place, size)) = this.file(*item) else { return };
                let start = piece.len();
                piece.push(wire::HERE);
                let file = this.open[&place.source].reader_at(&place.path, 0);
                let (word, why) = match file.and_then(|f| f.take(size).read_to_end(&mut piece)) {
                    Ok(got) if got as u64 == size => (wire::HERE, None),
                    Ok(_) => (wire::CHANGED, Some(changed())),
                    Err(e) => (wire::UNREADABLE, Some(e)),
                };
                match why {
                    None => bytes += size,
                    Some(why) => {
                        piece.truncate(start);
                        piece.push(word);
                        this.failed(place, why.to_string());
                    }
                }
                files += 1;
                if piece.len() >= PIECE || at + 1 == items.len() {
                    if tx.blocking_send((std::mem::take(&mut piece), files, bytes)).is_err() {
                        return;
                    }
                    (files, bytes) = (0, 0);
                }
            }
        });
        while let Some((piece, files, bytes)) = pieces.recv().await {
            to.write_chunk(piece.into()).await.map_err(lost)?;
            self.progress.ticker.bytes.fetch_add(bytes, Relaxed);
            self.progress.files.fetch_add(files, Relaxed);
        }
        Ok(())
    }

    async fn give_one(self: &Arc<Self>, to: &mut SendStream, item: u32, at: u64) -> io::Result<()> {
        let (place, size) = self.file(item)?;
        let (tx, mut pieces) = mpsc::channel::<io::Result<Vec<u8>>>(3);
        let (fs, path) = (self.open[&place.source].clone(), place.path.clone());
        spawn_blocking(move || {
            let send = |e| _ = tx.blocking_send(Err(e));
            // Nothing more than was offered, even if the file has grown.
            let mut file = match fs.reader_at(&path, at) {
                Ok(file) => file.take(size.saturating_sub(at)),
                Err(e) => return send(e),
            };
            loop {
                let mut piece = Vec::with_capacity(PIECE.min(file.limit() as usize));
                match file.by_ref().take(PIECE as u64).read_to_end(&mut piece) {
                    Ok(0) => return,
                    Ok(_) if tx.blocking_send(Ok(piece)).is_ok() => {}
                    Ok(_) => return,
                    Err(e) => return send(e),
                }
            }
        });
        while let Some(piece) = pieces.recv().await {
            let piece = piece.inspect_err(|e| self.failed(place, e.to_string()))?;
            let size = piece.len() as u64;
            to.write_chunk(piece.into()).await.map_err(lost)?;
            self.progress.ticker.bytes.fetch_add(size, Relaxed);
        }
        self.progress.files.fetch_add(1, Relaxed);
        Ok(())
    }
}

/// Everything first gets into a folder of its own next to where it belongs, with complete files under `files` and
/// the others under `parts`. The same offer finds it again, so it can go on even after Yonder was closed.
struct Taking {
    into: PathBuf,
    here: PathBuf,
    fs: Arc<dyn Fs>,
    mark: fn(&Path),
    progress: Arc<Progress>,
    /// Which files are complete, and how large they are
    done: Mutex<HashMap<u32, u64>>,
    problems: Mutex<Vec<(String, String)>>,
    /// Everything has come, so nothing of it may be thrown away any more.
    is_whole: AtomicBool,
}

/// The path without anything that leads out of the folder. None if there is.
fn inside(path: &str) -> Option<Vec<&str>> {
    let parts: Vec<&str> = path.split('/').collect();
    let fine = |p: &&str| {
        let bad = |c: char| c == '\0' || cfg!(windows) && (c < ' ' || "\\:*?\"<>|".contains(c));
        !p.is_empty()
            && *p != "."
            && *p != ".."
            && p.len() <= 255
            && !p.contains(bad)
            && !(cfg!(windows) && is_device(p))
    };
    (parts.len() <= 200 && parts.iter().all(fine)).then_some(parts)
}

/// Names that mean something else on Windows, whatever comes after them
fn is_device(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or_default().trim_end().to_uppercase();
    let numbered =
        |start: &str| stem.strip_prefix(start).is_some_and(|n| n.len() == 1 && n.as_bytes()[0].is_ascii_digit());
    ["CON", "PRN", "AUX", "NUL"].contains(&&stem[..])
        || numbered("COM")
        || numbered("LPT")
        || name.ends_with(['.', ' '])
}

impl Taking {
    async fn run(self: Arc<Self>, mut link: Link) -> io::Result<Received> {
        write(&mut link.to, &Reply::Ok(())).await?;
        let items = Arc::new(self.read_list(&mut link).await?);
        let have = {
            let (this, items) = (self.clone(), items.clone());
            spawn_blocking(move || this.prepare(&items)).await.map_err(io::Error::other)??
        };
        note(&self.progress, None);
        self.progress.ticker.bytes.store(have, Relaxed);
        self.progress.files.store(hold(&self.done).len() as u64, Relaxed);
        write(&mut link.to, &have).await?;
        let (room, mut taken) = (Arc::new(Semaphore::new(TOGETHER)), JoinSet::<io::Result<()>>::new());
        let there: HashSet<u32> = hold(&self.done).keys().copied().collect();
        for bundle in bundles(&items, |n| there.contains(&n)) {
            let place = loop {
                tokio::select! {
                    place = room.clone().acquire_owned() => break place.map_err(io::Error::other)?,
                    Some(one) = taken.join_next() => one.map_err(io::Error::other)??,
                }
            };
            let (this, items, connection) = (self.clone(), items.clone(), link.connection.clone());
            taken.spawn(async move {
                let _place = place;
                let item = &items[bundle[0] as usize];
                if matches!(item.what, What::File { size, .. } if size <= LITTLE) {
                    return this.take_little(&connection, bundle, items).await;
                }
                match this.take(&connection, bundle[0], item).await {
                    Err(e) if connection.close_reason().is_some() => Err(e),
                    got => this.over(bundle[0], item, got),
                }
            });
        }
        while let Some(one) = taken.join_next().await {
            one.map_err(io::Error::other)??;
        }
        self.is_whole.store(true, Relaxed);
        let this = self.clone();
        let received = spawn_blocking(move || this.move_out()).await.map_err(io::Error::other)??;
        // All of it is there, so it doesn't matter any more whether the friend hears of it.
        if write(&mut link.to, &received.files).await.is_ok() {
            finish(link.to).await;
        }
        Ok(received)
    }

    async fn read_list(&self, link: &mut Link) -> io::Result<Vec<Item>> {
        let (mut items, mut sum) = (Vec::new(), blake3::Hasher::new_derive_key(LIST));
        loop {
            let part: Vec<Item> = read(&mut link.from, PART).await?;
            if part.is_empty() {
                break;
            }
            sum.update(&postcard::to_stdvec(&part).map_err(io::Error::other)?);
            items.extend(part);
            if items.len() as u64 > MOST_ITEMS {
                return Err(io::Error::other("These are too many files at once"));
            }
        }
        // It has to be what was offered, and what the person agreed to.
        let (mut files, mut bytes) = (0, 0_u64);
        for item in &items {
            if let What::File { size, .. } = item.what {
                files += 1;
                bytes = bytes.saturating_add(size);
            }
        }
        let same = sum.finalize().as_bytes()[..16] == link.offer.token;
        if !same || files != link.offer.files || bytes != link.offer.bytes {
            return Err(io::Error::other("What came is not what was offered"));
        }
        if items.iter().any(|i| inside(&i.path).is_none()) {
            return Err(io::Error::other("Some of the names in it can't be used here"));
        }
        Ok(items)
    }

    /// Makes the folders, and tells how many bytes are there already.
    fn prepare(&self, items: &[Item]) -> io::Result<u64> {
        private_dir(&self.here)?;
        private_dir(&self.here.join("files"))?;
        private_dir(&self.here.join("parts"))?;
        for item in items.iter().filter(|i| i.what == What::Dir) {
            match std::fs::create_dir(self.path(&item.path)?) {
                Err(e) if e.kind() != io::ErrorKind::AlreadyExists => return Err(e),
                _ => {}
            }
        }
        let (mut have, mut seen) = (0, HashSet::new());
        let mut done = hold(&self.done);
        for (number, item) in items.iter().enumerate() {
            let (number, What::File { size, .. }) = (number as u32, item.what) else { continue };
            if let Some(size) = done.get(&number) {
                have += size;
                continue;
            }
            match std::fs::symlink_metadata(self.path(&item.path)?) {
                // `Name` and `name` are the same file on many disks, and that one only counts once.
                Ok(there) if there.is_file() && there.len() == size && seen.insert(file_id(&there, number)) => {
                    done.insert(number, size);
                    have += size;
                }
                _ if size > ONE_GO => {
                    have += std::fs::symlink_metadata(self.part(number)).map_or(0, |m| m.len().min(size));
                }
                _ => {}
            }
        }
        Ok(have)
    }

    /// Gives everything its place. What has the name of something that is there gets a number.
    fn move_out(&self) -> io::Result<Received> {
        let problems = std::mem::take(&mut *hold(&self.problems));
        let files = hold(&self.done).len() as u64 - problems.len() as u64;
        let mut received = Received { places: Vec::new(), files, problems };
        for entry in std::fs::read_dir(self.here.join("files"))? {
            let (from, name) = entry.map(|e| (e.path(), e.file_name()))?;
            let is_dir = from.is_dir();
            received.places.push(self.free(&from, &self.into, &name, is_dir)?);
        }
        received.places.sort();
        let _ = std::fs::remove_dir_all(&self.here);
        Ok(received)
    }

    /// Moves something under the first name that is free.
    fn free(&self, from: &Path, dir: &Path, name: &OsStr, is_dir: bool) -> io::Result<PathBuf> {
        for n in 0..10_000 {
            let to = if n == 0 { dir.join(name) } else { dir.join(copy_name(name, n, is_dir)) };
            match self.fs.rename(from, &to, false) {
                Ok(()) => return Ok(to),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e),
            }
        }
        Err(io::ErrorKind::AlreadyExists.into())
    }

    fn path(&self, path: &str) -> io::Result<PathBuf> {
        let mut out = self.here.join("files");
        out.extend(inside(path).ok_or(io::ErrorKind::InvalidInput)?);
        Ok(out)
    }

    fn part(&self, number: u32) -> PathBuf {
        self.here.join("parts").join(number.to_string())
    }

    /// How much of it an earlier try has left here
    fn size_here(&self) -> u64 {
        let (stop, sum) = Default::default();
        yonder_core::walk::measure(&*self.fs, &self.here, &stop, &sum).bytes
    }

    /// A file is there, or can't be had. That doesn't end the rest, but a full disk does.
    fn over(&self, number: u32, item: &Item, got: io::Result<u64>) -> io::Result<()> {
        let size = match got {
            Ok(size) => size,
            Err(e) if e.kind() == io::ErrorKind::StorageFull => return Err(e),
            Err(e) => {
                let _ = std::fs::remove_file(self.part(number));
                hold(&self.problems).push((item.path.clone(), e.to_string()));
                0
            }
        };
        hold(&self.done).insert(number, size);
        self.progress.files.fetch_add(1, Relaxed);
        Ok(())
    }

    async fn take_little(
        self: Arc<Self>,
        connection: &Connection,
        numbers: Vec<u32>,
        items: Arc<Vec<Item>>,
    ) -> io::Result<()> {
        let (mut to, mut from) = connection.open_bi().await.map_err(lost)?;
        write(&mut to, &Get::Little(numbers.clone())).await?;
        let _ = to.finish();
        // One thread writes them all, so that reading never waits for the disk.
        let (tx, mut files) = mpsc::channel::<(u32, io::Result<Vec<u8>>)>(4);
        let (this, all) = (self.clone(), items.clone());
        let writer = spawn_blocking(move || {
            while let Some((number, data)) = files.blocking_recv() {
                let item = &all[number as usize];
                this.over(number, item, data.and_then(|d| this.write_little(number, item, &d)))?;
            }
            io::Result::Ok(())
        });
        let read = async {
            for number in numbers {
                let What::File { size, .. } = items[number as usize].what else { continue };
                let mut word = [0];
                from.read_exact(&mut word).await.map_err(lost)?;
                let data = match word[0] {
                    wire::HERE => {
                        let mut data = vec![0; size as usize];
                        from.read_exact(&mut data).await.map_err(lost)?;
                        self.progress.ticker.bytes.fetch_add(size, Relaxed);
                        Ok(data)
                    }
                    wire::CHANGED => Err(changed()),
                    _ => Err(unreadable()),
                };
                // The writer ends early only if the disk doesn't take any more, and says so below.
                if tx.send((number, data)).await.is_err() {
                    break;
                }
            }
            io::Result::Ok(())
        };
        let read = read.await;
        drop(tx);
        writer.await.map_err(io::Error::other)??;
        read
    }

    fn write_little(&self, number: u32, item: &Item, data: &[u8]) -> io::Result<u64> {
        let What::File { size, modified, runs } = item.what else { return Ok(0) };
        let part = self.part(number);
        self.open_part(&part, 0)?.write_all(data)?;
        self.settle(&part, &item.path, modified, runs)?;
        Ok(size)
    }

    async fn take(self: &Arc<Self>, connection: &Connection, number: u32, item: &Item) -> io::Result<u64> {
        let What::File { size, modified, runs } = item.what else { return Ok(0) };
        let part = self.part(number);
        let at = match size > ONE_GO {
            true => tokio::fs::symlink_metadata(&part).await.map_or(0, |m| m.len().min(size)),
            false => 0,
        };
        let (mut to, mut from) = connection.open_bi().await.map_err(lost)?;
        write(&mut to, &Get::One { item: number, at }).await?;
        let _ = to.finish();
        let failed = |e: ReadError| match e {
            ReadError::Reset(_) => unreadable(),
            e => lost(e),
        };
        // Pieces go to a thread that writes them, so that reading never waits for the disk.
        let (tx, mut pieces) = mpsc::channel::<Vec<u8>>(4);
        let writer = {
            let (this, path) = (self.clone(), item.path.clone());
            move || {
                let mut file = None;
                while let Some(piece) = pieces.blocking_recv() {
                    let file = match &mut file {
                        Some(file) => file,
                        None => file.insert(this.open_part(&part, at)?),
                    };
                    file.write_all(&piece)?;
                }
                io::Result::Ok(move |complete: bool| {
                    if !complete {
                        return Ok(());
                    }
                    if file.is_none() {
                        this.open_part(&part, at)?;
                    }
                    drop(file);
                    this.settle(&part, &path, modified, runs)
                })
            }
        };
        let writer = spawn_blocking(writer);
        let (bytes, mut got) = (&self.progress.ticker.bytes, at);
        let read = loop {
            let mut piece = vec![0; PIECE.min((size - got) as usize + 1)];
            let mut filled = 0;
            let end = loop {
                if filled == piece.len() {
                    break Ok(false);
                }
                match from.read(&mut piece[filled..]).await {
                    Ok(Some(n)) => {
                        filled += n;
                        bytes.fetch_add(n as u64, Relaxed);
                    }
                    Ok(None) => break Ok(true),
                    Err(e) => break Err(failed(e)),
                }
            };
            got += filled as u64;
            if got > size {
                break Err(changed());
            }
            piece.truncate(filled);
            // The writer ends early only if the disk doesn't take any more, and says so below.
            if filled > 0 && tx.send(piece).await.is_err() {
                break Ok(());
            }
            match end {
                Ok(false) => {}
                Ok(true) => break Ok(()),
                Err(e) => break Err(e),
            }
        };
        drop(tx);
        let settle = writer.await.map_err(io::Error::other)??;
        read?;
        if got != size {
            return Err(changed());
        }
        spawn_blocking(move || settle(true)).await.map_err(io::Error::other)??;
        Ok(size)
    }

    fn open_part(&self, part: &Path, at: u64) -> io::Result<std::fs::File> {
        if at > 0 {
            let mut file = std::fs::OpenOptions::new().write(true).open(part)?;
            file.seek(SeekFrom::Start(at))?;
            return Ok(file);
        }
        let _ = std::fs::remove_file(part);
        std::fs::File::create_new(part)
    }

    /// Everything of it is there, so it gets its name.
    fn settle(&self, part: &Path, path: &str, modified: i64, runs: bool) -> io::Result<()> {
        if runs {
            let mode = self.fs.stat(part, false)?.mode & 0o777;
            // Whoever can read it can run it.
            self.fs.set_mode(part, mode | (mode & 0o444) >> 2)?;
        }
        let _ = self.fs.set_modified(part, modified);
        (self.mark)(part);
        let to = self.path(path)?;
        let (Some(dir), Some(name)) = (to.parent(), to.file_name()) else {
            return Err(io::ErrorKind::InvalidInput.into());
        };
        self.free(part, dir, name, false).map(drop)
    }
}

/// Makes a folder that only this user gets into. One that is there has to be a folder, and not a link to one.
fn private_dir(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    let made = std::os::unix::fs::DirBuilderExt::mode(&mut std::fs::DirBuilder::new(), 0o700).create(path);
    #[cfg(not(unix))]
    let made = std::fs::create_dir(path);
    match made {
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists && std::fs::symlink_metadata(path)?.is_dir() => Ok(()),
        done => done,
    }
}

#[cfg(unix)]
fn file_id(there: &std::fs::Metadata, _: u32) -> u64 {
    std::os::unix::fs::MetadataExt::ino(there)
}

#[cfg(not(unix))]
fn file_id(_: &std::fs::Metadata, number: u32) -> u64 {
    number as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn everything_is_in_one_bundle() {
        let file = |size| Item { path: String::new(), what: What::File { size, modified: 0, runs: false } };
        let mut items: Vec<Item> = (0..5000).map(|i| file(i * 97 % 3000)).collect();
        items.insert(7, Item { path: String::new(), what: What::Dir });
        items.extend([file(LITTLE), file(LITTLE + 1), file(9 << 30)]);
        items.extend((0..100).map(|_| file(LITTLE)));
        let all: Vec<Vec<u32>> = bundles(&items, |n| n == 9).collect();
        let mut numbers: Vec<u32> = all.concat();
        numbers.sort_unstable();
        assert_eq!(numbers, (0..items.len() as u32).filter(|n| ![7, 9].contains(n)).collect::<Vec<_>>());
        let size = |n: &u32| match items[*n as usize].what {
            What::File { size, .. } => size,
            What::Dir => 0,
        };
        for bundle in &all {
            assert!(bundle.len() == 1 || bundle.iter().all(|n| size(n) <= LITTLE));
            assert!(bundle.len() == 1 || bundle.iter().map(size).sum::<u64>() <= BUNDLE);
            let asked = postcard::to_stdvec(&wire::Get::Little(bundle.clone())).unwrap();
            assert!(asked.len() <= SMALL);
        }
        // Enough of them for all lines, and far fewer than files
        assert!((TOGETHER..200).contains(&all.len()), "{}", all.len());
        assert_eq!(bundles(&[], |_| false).count(), 0);
    }
}

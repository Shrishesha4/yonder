//! A client for SFTP version 3, the protocol OpenSSH servers speak.
//!
//! Questions are sent without waiting for earlier answers. On a server 50 ms away, that is the difference between
//! listing a big folder in five seconds and in a fifth of one. Many threads can use a connection at once.

use crate::entry::{BROKEN, Kind, Listing, TO_DIR};
use crate::fs::{Fs, Meta, Sink, Space, Ticker};
use crate::place::Source;
use crossbeam_channel::{Receiver, Sender, bounded, unbounded};
use parking_lot::Mutex;
use std::collections::{HashMap, HashSet, VecDeque};
use std::ffi::{OsStr, OsString};
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::Relaxed};
use std::time::{Duration, Instant};

const INIT: u8 = 1;
const VERSION: u8 = 2;
const OPEN: u8 = 3;
const CLOSE: u8 = 4;
const READ: u8 = 5;
const WRITE: u8 = 6;
const LSTAT: u8 = 7;
const SETSTAT: u8 = 9;
const FSETSTAT: u8 = 10;
const OPENDIR: u8 = 11;
const READDIR: u8 = 12;
const REMOVE: u8 = 13;
const MKDIR: u8 = 14;
const RMDIR: u8 = 15;
const REALPATH: u8 = 16;
const STAT: u8 = 17;
const RENAME: u8 = 18;
const READLINK: u8 = 19;
const SYMLINK: u8 = 20;
const STATUS: u8 = 101;
const HANDLE: u8 = 102;
const DATA: u8 = 103;
const NAME: u8 = 104;
const ATTRS: u8 = 105;
const EXTENDED: u8 = 200;
const EXTENDED_REPLY: u8 = 201;

const OPEN_READ: u32 = 1;
const OPEN_WRITE: u32 = 2;
const OPEN_WRITE_NEW: u32 = 2 | 8 | 32;
const OPEN_OVERWRITE: u32 = 2 | 8 | 16;

/// No answer we ask for is larger. A server that announces more is broken or up to something.
const MAX_PACKET: usize = 4 << 20;
/// Chunks of a file under way at once, at most.
const WINDOW: usize = 32;

struct Packet {
    kind: u8,
    body: Vec<u8>,
}

#[derive(Default)]
struct Waiting {
    by_id: HashMap<u32, Sender<Packet>>,
    lost: Option<String>,
}

struct Shared {
    out: Sender<Vec<u8>>,
    waiting: Mutex<Waiting>,
    next: AtomicU32,
    latency: AtomicU64,
}

impl Shared {
    fn lose(&self, why: &str) {
        let mut waiting = self.waiting.lock();
        if waiting.lost.is_none() {
            waiting.lost = Some(why.to_string());
        }
        waiting.by_id.clear(); // Wakes everyone who waits.
    }

    fn lost_error(&self) -> io::Error {
        let why = self.waiting.lock().lost.clone();
        io::Error::new(io::ErrorKind::ConnectionAborted, why.unwrap_or_else(|| "The connection was closed".into()))
    }

    fn send(&self, message: Message) -> io::Result<Answer<'_>> {
        let id = message.id;
        let (tx, rx) = bounded(1);
        {
            let mut waiting = self.waiting.lock();
            if waiting.lost.is_some() {
                drop(waiting);
                return Err(self.lost_error());
            }
            waiting.by_id.insert(id, tx);
        }
        self.out.send(message.done()).map_err(|_| self.lost_error())?;
        Ok(Answer { shared: self, rx })
    }
}

/// An answer that is on its way.
struct Answer<'a> {
    shared: &'a Shared,
    rx: Receiver<Packet>,
}

impl Answer<'_> {
    fn packet(self) -> io::Result<Packet> {
        self.rx.recv().map_err(|_| self.shared.lost_error())
    }

    /// For questions that are only answered with "done" or an error.
    fn done(self) -> io::Result<()> {
        let packet = self.packet()?;
        if packet.kind == STATUS { status(&packet.body) } else { Err(odd()) }
    }

    fn expect(self, kind: u8) -> io::Result<Vec<u8>> {
        let packet = self.packet()?;
        if packet.kind == kind {
            Ok(packet.body)
        } else if packet.kind == STATUS {
            status(&packet.body)?;
            Err(odd())
        } else {
            Err(odd())
        }
    }
}

fn odd() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "The server sent something unexpected")
}

fn status(body: &[u8]) -> io::Result<()> {
    let mut body = In(body);
    let code = body.u32()?;
    let text = body.bytes().map(|b| String::from_utf8_lossy(b).into_owned()).unwrap_or_default();
    let kind = match code {
        0 => return Ok(()),
        1 => io::ErrorKind::UnexpectedEof,
        2 => return Err(io::Error::new(io::ErrorKind::NotFound, "No such file or folder on the server")),
        3 => return Err(io::Error::new(io::ErrorKind::PermissionDenied, "The server refused permission")),
        8 => io::ErrorKind::Unsupported,
        _ => io::ErrorKind::Other,
    };
    let text = if text.is_empty() || text == "Failure" { "The server couldn't do that".into() } else { text };
    Err(io::Error::new(kind, text))
}

fn is_eof(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::UnexpectedEof
}

/// A question being written.
struct Message {
    id: u32,
    data: Vec<u8>,
}

impl Message {
    fn u32(mut self, v: u32) -> Self {
        self.data.extend_from_slice(&v.to_be_bytes());
        self
    }

    fn u64(mut self, v: u64) -> Self {
        self.data.extend_from_slice(&v.to_be_bytes());
        self
    }

    fn bytes(mut self, v: &[u8]) -> Self {
        self.data.extend_from_slice(&(v.len() as u32).to_be_bytes());
        self.data.extend_from_slice(v);
        self
    }

    fn path(self, path: &Path) -> Self {
        self.bytes(path.as_os_str().as_encoded_bytes())
    }

    fn done(mut self) -> Vec<u8> {
        let length = (self.data.len() - 4) as u32;
        self.data[..4].copy_from_slice(&length.to_be_bytes());
        self.data
    }
}

/// An answer being read. Every step checks that there is enough left.
struct In<'a>(&'a [u8]);

impl<'a> In<'a> {
    fn take(&mut self, n: usize) -> io::Result<&'a [u8]> {
        if self.0.len() < n {
            return Err(odd());
        }
        let (a, b) = self.0.split_at(n);
        self.0 = b;
        Ok(a)
    }

    fn u32(&mut self) -> io::Result<u32> {
        Ok(u32::from_be_bytes(self.take(4)?.try_into().unwrap()))
    }

    fn u64(&mut self) -> io::Result<u64> {
        Ok(u64::from_be_bytes(self.take(8)?.try_into().unwrap()))
    }

    fn bytes(&mut self) -> io::Result<&'a [u8]> {
        let n = self.u32()? as usize;
        self.take(n)
    }

    fn attrs(&mut self) -> io::Result<Meta> {
        let flags = self.u32()?;
        let size = if flags & 1 != 0 { self.u64()? } else { 0 };
        let (uid, gid) = if flags & 2 != 0 { (self.u32()?, self.u32()?) } else { (u32::MAX, u32::MAX) };
        let mode = if flags & 4 != 0 { self.u32()? } else { 0 };
        let modified = if flags & 8 != 0 {
            self.u32()?;
            self.u32()? as i64
        } else {
            0
        };
        if flags & 0x8000_0000 != 0 {
            for _ in 0..self.u32()? {
                self.bytes()?;
                self.bytes()?;
            }
        }
        let kind = match mode & 0o170000 {
            0o040000 => Kind::Dir,
            0o120000 => Kind::Link,
            0o100000 | 0 => Kind::File,
            _ => Kind::Other,
        };
        Ok(Meta { kind, size, modified, mode: mode & 0o7777, uid, gid })
    }
}

/// Names come from the server. One with a slash in it could lead anywhere, so it never gets in.
pub(crate) fn safe_name(name: &[u8]) -> Option<OsString> {
    if name.is_empty() || name == b"." || name == b".." || name.contains(&b'/') || name.contains(&0) {
        return None;
    }
    if cfg!(windows) && name.contains(&b'\\') {
        return None;
    }
    Some(os_string(name))
}

pub(crate) fn os_string(bytes: &[u8]) -> OsString {
    #[cfg(unix)]
    return std::os::unix::ffi::OsStringExt::from_vec(bytes.to_vec());
    #[cfg(not(unix))]
    String::from_utf8_lossy(bytes).into_owned().into()
}

pub struct Sftp {
    shared: Arc<Shared>,
    source: Source,
    home: PathBuf,
    offers: HashSet<String>,
    max_read: u32,
    max_write: usize,
    owners: Mutex<HashMap<(u32, u32), (String, String)>>,
    /// Ends the connection's program when the last user lets go.
    _keep: Box<dyn Send + Sync>,
}

impl Sftp {
    /// Starts a conversation over the two ends of a running server program. `why` explains a connection that broke.
    pub fn connect(
        source: Source,
        input: impl Read + Send + 'static,
        output: impl Write + Send + 'static,
        why: impl Fn() -> String + Send + Sync + 'static,
        keep: Box<dyn Send + Sync>,
    ) -> io::Result<Self> {
        let (tx, rx) = unbounded::<Vec<u8>>();
        let shared = Arc::new(Shared {
            out: tx,
            waiting: Mutex::default(),
            next: AtomicU32::new(1),
            latency: AtomicU64::new(0),
        });
        let mut input = BufReader::with_capacity(512 * 1024, input);
        let mut output = BufWriter::with_capacity(512 * 1024, output);

        output.write_all(&[0, 0, 0, 5, INIT, 0, 0, 0, 3])?;
        output.flush().map_err(|e| io::Error::new(e.kind(), why()))?;
        let hello = read_packet(&mut input).map_err(|e| match e.kind() {
            // Some servers print a greeting first, which can't be told from an answer.
            io::ErrorKind::InvalidData => {
                io::Error::new(e.kind(), "The server's login prints text, so SFTP can't start")
            }
            kind => io::Error::new(kind, why()),
        })?;
        if hello.kind != VERSION {
            return Err(odd());
        }
        let mut offers = HashSet::new();
        let mut body = In(&hello.body);
        body.u32()?;
        while !body.0.is_empty() {
            offers.insert(String::from_utf8_lossy(body.bytes()?).into_owned());
            body.bytes()?;
        }

        std::thread::Builder::new().name("sftp-out".into()).spawn(move || {
            while let Ok(message) = rx.recv() {
                if output.write_all(&message).is_err() {
                    return;
                }
                // Send several questions in one go if they are there, but never let one wait.
                while let Ok(message) = rx.try_recv() {
                    if output.write_all(&message).is_err() {
                        return;
                    }
                }
                if output.flush().is_err() {
                    return;
                }
            }
        })?;
        let weak = Arc::downgrade(&shared);
        std::thread::Builder::new().name("sftp-in".into()).spawn(move || {
            loop {
                let packet = read_packet(&mut input).and_then(|mut p| {
                    let id = In(&p.body).u32()?;
                    p.body.drain(..4);
                    Ok((id, p))
                });
                let Some(shared) = weak.upgrade() else { return };
                match packet {
                    Ok((id, packet)) => {
                        let sender = shared.waiting.lock().by_id.remove(&id);
                        if let Some(sender) = sender {
                            let _ = sender.send(packet);
                        }
                    }
                    Err(_) => return shared.lose(&why()),
                }
            }
        })?;

        let mut sftp = Sftp {
            shared,
            source,
            home: PathBuf::from("/"),
            offers,
            max_read: 32 * 1024,
            max_write: 32 * 1024,
            owners: Mutex::default(),
            _keep: keep,
        };
        let start = Instant::now();
        let home = sftp.shared.send(sftp.message(REALPATH).bytes(b"."))?.expect(NAME)?;
        sftp.shared.latency.store(start.elapsed().as_micros() as u64, Relaxed);
        sftp.home = first_name(&home)?;
        if sftp.offers.contains("limits@openssh.com") {
            let limits = sftp.extended("limits@openssh.com", |m| m)?.expect(EXTENDED_REPLY)?;
            let mut limits = In(&limits);
            limits.u64()?;
            let (read, write) = (limits.u64()?, limits.u64()?);
            if read > 0 {
                sftp.max_read = read.clamp(1024, 256 * 1024) as u32;
            }
            if write > 0 {
                sftp.max_write = write.clamp(1024, 256 * 1024) as usize;
            }
        }
        Ok(sftp)
    }

    fn message(&self, kind: u8) -> Message {
        let id = self.shared.next.fetch_add(1, Relaxed);
        let mut data = Vec::with_capacity(64);
        data.extend_from_slice(&[0, 0, 0, 0, kind]);
        data.extend_from_slice(&id.to_be_bytes());
        Message { id, data }
    }

    fn extended(&self, name: &str, fill: impl FnOnce(Message) -> Message) -> io::Result<Answer<'_>> {
        self.shared.send(fill(self.message(EXTENDED).bytes(name.as_bytes())))
    }

    fn sink(&self, handle: Handle, at: u64) -> Box<dyn Sink> {
        Box::new(Writer {
            handle: Some(handle),
            chunk: self.max_write,
            at,
            buffer: Vec::with_capacity(self.max_write),
            queue: VecDeque::new(),
        })
    }

    fn open(&self, path: &Path, flags: u32, mode: Option<u32>) -> io::Result<Handle> {
        let message = self.message(OPEN).path(path).u32(flags);
        let message = match mode {
            Some(mode) => message.u32(4).u32(mode & 0o7777),
            None => message.u32(0),
        };
        let raw = self.shared.send(message)?.expect(HANDLE)?;
        Ok(Handle { shared: self.shared.clone(), raw: In(&raw).bytes()?.to_vec(), open: true })
    }

    /// OpenSSH says "Failure" when something is already there, so look whether that's why.
    fn if_exists(&self, path: &Path, error: io::Error) -> io::Error {
        if error.kind() == io::ErrorKind::Other && self.exists(path) {
            io::Error::new(io::ErrorKind::AlreadyExists, "Something with this name is already there")
        } else {
            error
        }
    }
}

fn read_packet(input: &mut impl Read) -> io::Result<Packet> {
    let mut head = [0; 5];
    input.read_exact(&mut head)?;
    let length = u32::from_be_bytes(head[..4].try_into().unwrap()) as usize;
    if length == 0 || length > MAX_PACKET {
        return Err(odd());
    }
    let mut body = vec![0; length - 1];
    input.read_exact(&mut body)?;
    Ok(Packet { kind: head[4], body })
}

fn first_name(body: &[u8]) -> io::Result<PathBuf> {
    let mut body = In(body);
    if body.u32()? == 0 {
        return Err(odd());
    }
    Ok(os_string(body.bytes()?).into())
}

/// An open file or folder on the server. Closes itself.
struct Handle {
    shared: Arc<Shared>,
    raw: Vec<u8>,
    open: bool,
}

impl Handle {
    fn message(&self, kind: u8) -> Message {
        let id = self.shared.next.fetch_add(1, Relaxed);
        let mut data = Vec::with_capacity(64);
        data.extend_from_slice(&[0, 0, 0, 0, kind]);
        data.extend_from_slice(&id.to_be_bytes());
        Message { id, data }.bytes(&self.raw)
    }

    fn close(mut self) -> io::Result<()> {
        self.open = false;
        self.shared.send(self.message(CLOSE))?.done()
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        if self.open {
            let _ = self.shared.send(self.message(CLOSE)); // Nobody needs the answer.
        }
    }
}

/// Reads a file in order, and asks for the next parts before they are needed.
struct Reader {
    handle: Handle,
    chunk: u32,
    /// Where the next question starts.
    ask_at: u64,
    ahead: usize,
    queue: VecDeque<(u64, u32, Receiver<Packet>)>,
    ready: Vec<u8>,
    ready_at: usize,
    ended: bool,
}

impl Reader {
    fn ask(&mut self, at: u64, len: u32, first: bool) -> io::Result<()> {
        let answer = self.handle.shared.send(self.handle.message(READ).u64(at).u32(len))?;
        let item = (at, len, answer.rx);
        if first {
            self.queue.push_front(item)
        } else {
            self.queue.push_back(item)
        }
        Ok(())
    }
}

impl Read for Reader {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        while self.ready_at == self.ready.len() && !self.ended {
            while self.queue.len() < self.ahead {
                self.ask(self.ask_at, self.chunk, false)?;
                self.ask_at += self.chunk as u64;
            }
            // Small files are done after the first answer. Large ones soon use the whole window.
            self.ahead = (self.ahead * 2).min(WINDOW);
            let (at, asked, rx) = self.queue.pop_front().unwrap();
            let packet = rx.recv().map_err(|_| self.handle.shared.lost_error())?;
            match packet.kind {
                DATA => {
                    let data = In(&packet.body).bytes()?;
                    let got = data.len() as u32;
                    if got == 0 || got > asked {
                        return Err(odd());
                    }
                    if got < asked {
                        self.ask(at + got as u64, asked - got, true)?;
                    }
                    self.ready.clear();
                    self.ready.extend_from_slice(data);
                    self.ready_at = 0;
                }
                STATUS => match status(&packet.body) {
                    Err(e) if is_eof(&e) => self.ended = true,
                    Err(e) => return Err(e),
                    Ok(()) => return Err(odd()),
                },
                _ => return Err(odd()),
            }
        }
        let n = out.len().min(self.ready.len() - self.ready_at);
        out[..n].copy_from_slice(&self.ready[self.ready_at..self.ready_at + n]);
        self.ready_at += n;
        Ok(n)
    }
}

struct Writer {
    handle: Option<Handle>,
    chunk: usize,
    at: u64,
    buffer: Vec<u8>,
    queue: VecDeque<Receiver<Packet>>,
}

impl Writer {
    fn settle(&mut self, leave: usize) -> io::Result<()> {
        while self.queue.len() > leave {
            let rx = self.queue.pop_front().unwrap();
            let shared = &self.handle.as_ref().unwrap().shared;
            Answer { shared, rx }.done()?;
        }
        Ok(())
    }

    fn send(&mut self) -> io::Result<()> {
        if self.buffer.is_empty() {
            return Ok(());
        }
        let handle = self.handle.as_ref().unwrap();
        let answer = handle.shared.send(handle.message(WRITE).u64(self.at).bytes(&self.buffer))?;
        self.queue.push_back(answer.rx);
        self.at += self.buffer.len() as u64;
        self.buffer.clear();
        self.settle(WINDOW - 1)
    }
}

impl Sink for Writer {
    fn write(&mut self, mut data: &[u8]) -> io::Result<()> {
        while !data.is_empty() {
            let n = data.len().min(self.chunk - self.buffer.len());
            self.buffer.extend_from_slice(&data[..n]);
            data = &data[n..];
            if self.buffer.len() == self.chunk {
                self.send()?;
            }
        }
        Ok(())
    }

    fn finish(mut self: Box<Self>) -> io::Result<()> {
        self.send()?;
        self.settle(0)?;
        self.handle.take().unwrap().close()
    }
}

impl Fs for Sftp {
    fn source(&self) -> &Source {
        &self.source
    }

    fn home(&self) -> PathBuf {
        self.home.clone()
    }

    fn list(&self, dir: &Path) -> io::Result<Listing> {
        let raw = self.shared.send(self.message(OPENDIR).path(dir))?.expect(HANDLE)?;
        let handle = Handle { shared: self.shared.clone(), raw: In(&raw).bytes()?.to_vec(), open: true };
        let mut listing = Listing::default();
        let mut queue = VecDeque::new();
        let mut ahead = 2;
        let mut ended = false;
        while !ended || !queue.is_empty() {
            while !ended && queue.len() < ahead {
                queue.push_back(self.shared.send(handle.message(READDIR))?);
            }
            ahead = (ahead * 2).min(WINDOW);
            match queue.pop_front().unwrap().expect(NAME) {
                Ok(body) => {
                    let mut body = In(&body);
                    for _ in 0..body.u32()? {
                        let name = body.bytes()?;
                        body.bytes()?; // The same as `ls -l` prints
                        let meta = body.attrs()?;
                        if let Some(name) = safe_name(name) {
                            let size = if meta.kind == Kind::Dir { 0 } else { meta.size };
                            let entry = listing.push(&name, meta.kind, size, meta.modified);
                            (entry.mode, entry.uid, entry.gid) = (meta.mode, meta.uid, meta.gid);
                        }
                    }
                }
                Err(e) if is_eof(&e) => ended = true,
                Err(e) => return Err(e),
            }
        }

        let links: Vec<usize> = (0..listing.len()).filter(|&i| listing.entries[i].kind == Kind::Link).collect();
        for some in links.chunks(256) {
            let mut answers = Vec::with_capacity(some.len());
            for &i in some {
                let path = crate::place::join(&self.source, dir, listing.name(i));
                answers.push(self.shared.send(self.message(STAT).path(&path))?);
            }
            for (&i, answer) in some.iter().zip(answers) {
                let entry = &mut listing.entries[i];
                match answer.expect(ATTRS) {
                    Ok(body) => match In(&body).attrs()? {
                        m if m.kind == Kind::Dir => entry.flags |= TO_DIR,
                        m => entry.size = m.size,
                    },
                    Err(e) if e.kind() == io::ErrorKind::ConnectionAborted => return Err(e),
                    Err(_) => entry.flags |= BROKEN,
                }
            }
        }
        Ok(listing)
    }

    fn stat(&self, path: &Path, follow: bool) -> io::Result<Meta> {
        let start = Instant::now();
        let body = self.shared.send(self.message(if follow { STAT } else { LSTAT }).path(path))?.expect(ATTRS)?;
        // Smooth it, so that one slow answer doesn't make the number jump.
        let (new, old) = (start.elapsed().as_micros() as u64, self.shared.latency.load(Relaxed));
        self.shared.latency.store(if old == 0 { new } else { (old * 3 + new) / 4 }, Relaxed);
        In(&body).attrs()
    }

    fn read_link(&self, path: &Path) -> io::Result<PathBuf> {
        first_name(&self.shared.send(self.message(READLINK).path(path))?.expect(NAME)?)
    }

    fn canonical(&self, path: &Path) -> io::Result<PathBuf> {
        first_name(&self.shared.send(self.message(REALPATH).path(path))?.expect(NAME)?)
    }

    fn space(&self, path: &Path) -> io::Result<Space> {
        if !self.offers.contains("statvfs@openssh.com") {
            return Err(io::ErrorKind::Unsupported.into());
        }
        let body = self.extended("statvfs@openssh.com", |m| m.path(path))?.expect(EXTENDED_REPLY)?;
        let mut body = In(&body);
        body.u64()?;
        let unit = body.u64()?;
        let total = body.u64()?;
        body.u64()?;
        let free = body.u64()?;
        Ok(Space { total: total.saturating_mul(unit), free: free.saturating_mul(unit) })
    }

    fn read_range(&self, path: &Path, at: u64, len: usize) -> io::Result<Vec<u8>> {
        let handle = self.open(path, OPEN_READ, None)?;
        let ahead = len.div_ceil(self.max_read as usize).clamp(1, WINDOW);
        let chunk = self.max_read.min(len.max(1) as u32);
        let reader = Reader {
            handle,
            chunk,
            ask_at: at,
            ahead,
            queue: VecDeque::new(),
            ready: Vec::new(),
            ready_at: 0,
            ended: false,
        };
        let mut data = Vec::with_capacity(len.min(1 << 20));
        reader.take(len as u64).read_to_end(&mut data)?;
        Ok(data)
    }

    fn reader_at(&self, path: &Path, at: u64) -> io::Result<Box<dyn Read + Send>> {
        Ok(Box::new(Reader {
            handle: self.open(path, OPEN_READ, None)?,
            chunk: self.max_read,
            ask_at: at,
            ahead: 2,
            queue: VecDeque::new(),
            ready: Vec::new(),
            ready_at: 0,
            ended: false,
        }))
    }

    fn make_dir(&self, path: &Path) -> io::Result<()> {
        self.shared.send(self.message(MKDIR).path(path).u32(0))?.done().map_err(|e| self.if_exists(path, e))
    }

    fn writer(&self, path: &Path, mode: u32) -> io::Result<Box<dyn Sink>> {
        let handle = self.open(path, OPEN_WRITE_NEW, Some(mode)).map_err(|e| self.if_exists(path, e))?;
        Ok(self.sink(handle, 0))
    }

    fn overwrite(&self, path: &Path) -> io::Result<Box<dyn Sink>> {
        Ok(self.sink(self.open(path, OPEN_OVERWRITE, None)?, 0))
    }

    fn append(&self, path: &Path, at: u64) -> io::Result<Box<dyn Sink>> {
        let handle = self.open(path, OPEN_WRITE, None)?;
        self.shared.send(handle.message(FSETSTAT).u32(1).u64(at))?.done()?;
        Ok(self.sink(handle, at))
    }

    fn make_link(&self, target: &Path, link: &Path) -> io::Result<()> {
        // OpenSSH takes these two the other way round than the standard says, and everyone follows OpenSSH.
        self.shared.send(self.message(SYMLINK).path(target).path(link))?.done().map_err(|e| self.if_exists(link, e))
    }

    fn rename(&self, from: &Path, to: &Path, replace: bool) -> io::Result<()> {
        if !replace {
            return self
                .shared
                .send(self.message(RENAME).path(from).path(to))?
                .done()
                .map_err(|e| self.if_exists(to, e));
        }
        if self.offers.contains("posix-rename@openssh.com") {
            return self.extended("posix-rename@openssh.com", |m| m.path(from).path(to))?.done();
        }
        match self.rename(from, to, false) {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                self.remove_file(to)?;
                self.rename(from, to, false)
            }
            other => other,
        }
    }

    fn remove_file(&self, path: &Path) -> io::Result<()> {
        self.shared.send(self.message(REMOVE).path(path))?.done()
    }

    fn remove_files(&self, paths: &[PathBuf], each: &mut dyn FnMut(&Path, io::Result<()>)) {
        let sent: Vec<_> = paths.iter().map(|p| self.shared.send(self.message(REMOVE).path(p))).collect();
        for (path, answer) in paths.iter().zip(sent) {
            each(path, answer.and_then(Answer::done));
        }
    }

    fn remove_dir(&self, path: &Path) -> io::Result<()> {
        self.shared.send(self.message(RMDIR).path(path))?.done()
    }

    fn set_mode(&self, path: &Path, mode: u32) -> io::Result<()> {
        self.shared.send(self.message(SETSTAT).path(path).u32(4).u32(mode & 0o7777))?.done()
    }

    fn set_modified(&self, path: &Path, modified: i64) -> io::Result<()> {
        let time = modified.clamp(0, u32::MAX as i64) as u32;
        self.shared.send(self.message(SETSTAT).path(path).u32(8).u32(time).u32(time))?.done()
    }

    /// Copies on the server itself, if it knows how (OpenSSH 9.0 and newer). Nothing crosses the network.
    fn copy_file(&self, from: &Path, to: &Path, ticker: &Ticker) -> Option<io::Result<()>> {
        const PIECE: u64 = 64 << 20;
        if !self.offers.contains("copy-data") {
            return None;
        }
        Some((|| {
            let meta = self.stat(from, true)?;
            let source = self.open(from, OPEN_READ, None)?;
            let target = self.open(to, OPEN_WRITE_NEW, Some(meta.mode & 0o777)).map_err(|e| self.if_exists(to, e))?;
            let mut at = 0;
            while at < meta.size {
                ticker.check()?;
                let n = PIECE.min(meta.size - at);
                self.extended("copy-data", |m| m.bytes(&source.raw).u64(at).u64(n).bytes(&target.raw).u64(at))?
                    .done()?;
                at += n;
                ticker.add(n)?;
            }
            target.close()
        })())
    }

    fn owner(&self, uid: u32, gid: u32) -> (String, String) {
        if let Some(known) = self.owners.lock().get(&(uid, gid)) {
            return known.clone();
        }
        let mut names = (uid.to_string(), gid.to_string());
        let ask = || -> io::Result<(String, String)> {
            let name = "users-groups-by-id@openssh.com";
            let body = self
                .extended(name, |m| m.bytes(&uid.to_be_bytes()).bytes(&gid.to_be_bytes()))?
                .expect(EXTENDED_REPLY)?;
            let mut body = In(&body);
            let user = In(body.bytes()?).bytes()?.to_vec();
            let group = In(body.bytes()?).bytes()?.to_vec();
            Ok((String::from_utf8_lossy(&user).into(), String::from_utf8_lossy(&group).into()))
        };
        if self.offers.contains("users-groups-by-id@openssh.com")
            && let Ok((user, group)) = ask()
        {
            if !user.is_empty() {
                names.0 = user;
            }
            if !group.is_empty() {
                names.1 = group;
            }
        }
        self.owners.lock().insert((uid, gid), names.clone());
        names
    }

    fn latency(&self) -> Option<Duration> {
        self.source.is_remote().then(|| Duration::from_micros(self.shared.latency.load(Relaxed)))
    }

    fn lost(&self) -> Option<String> {
        self.shared.waiting.lock().lost.clone()
    }

    fn parallel(&self) -> usize {
        32 // They mostly wait.
    }
}

/// Used where only a name is at hand.
pub fn is_safe_name(name: &OsStr) -> bool {
    safe_name(name.as_encoded_bytes()).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_from_a_server_cannot_lead_elsewhere() {
        for bad in ["", ".", "..", "a/b", "../../.ssh/authorized_keys", "/etc/passwd", "a\0b"] {
            assert!(!is_safe_name(OsStr::new(bad)), "{bad:?}");
        }
        assert!(is_safe_name(OsStr::new("..hidden")) && is_safe_name(OsStr::new("ok name.txt")));
    }

    /// Says one thing at once, and another once it has been asked something.
    struct Fake {
        now: io::Cursor<Vec<u8>>,
        later: Option<Vec<u8>>,
        asked: Receiver<()>,
    }

    impl Read for Fake {
        fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
            if self.now.position() == self.now.get_ref().len() as u64
                && let Some(later) = self.later.take()
            {
                if !later.is_empty() {
                    let _ = self.asked.recv_timeout(Duration::from_secs(5));
                }
                self.now = io::Cursor::new(later);
            }
            self.now.read(out)
        }
    }

    struct Ear {
        greeted: bool,
        tell: Sender<()>,
    }

    impl Write for Ear {
        fn write(&mut self, data: &[u8]) -> io::Result<usize> {
            if self.greeted {
                let _ = self.tell.send(());
            }
            Ok(data.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            self.greeted = true; // The greeting is sent by itself.
            Ok(())
        }
    }

    fn fake(now: Vec<u8>, later: Vec<u8>) -> io::Result<Sftp> {
        let (tell, asked) = unbounded();
        let input = Fake { now: io::Cursor::new(now), later: Some(later), asked };
        Sftp::connect(Source::ssh("fake"), input, Ear { greeted: false, tell }, || "gone".into(), Box::new(()))
    }

    fn packet(kind: u8, body: &[u8]) -> Vec<u8> {
        let mut out = ((body.len() + 1) as u32).to_be_bytes().to_vec();
        out.push(kind);
        out.extend_from_slice(body);
        out
    }

    #[test]
    fn broken_servers_give_errors_not_crashes() {
        let error = |now: Vec<u8>, later: Vec<u8>| fake(now, later).err().unwrap().to_string();
        assert_eq!(error(vec![], vec![]), "gone");
        assert!(error(b"Welcome to the server!\n".to_vec(), vec![]).contains("prints text"));
        assert!(error(vec![0, 0, 0, 9, VERSION], vec![]).contains("gone"));
        let hello = packet(VERSION, &[0, 0, 0, 3]);
        assert_eq!(error(hello.clone(), vec![]), "gone");
        // An answer that claims to be longer than it is
        let lying = packet(NAME, &[0, 0, 0, 1, 0, 0, 0, 1, 255, 255, 255, 255, b'x']);
        assert!(error(hello, lying).contains("unexpected"));
    }
}

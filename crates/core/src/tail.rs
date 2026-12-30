//! Following a log while it is being written, here, on a server, or as a container tells it.

use crate::fs::Fs;
use crate::script::Script;
use parking_lot::Mutex;
use std::collections::VecDeque;
use std::io::{self, BufRead};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::time::Duration;

/// Older lines are dropped.
const LINES: usize = 100_000;
const BYTES: usize = 48 << 20;
/// How much of the end is shown at first
const START: u64 = 256 * 1024;
const LONGEST: usize = 4000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Quiet,
    Usual,
    Warning,
    Error,
    /// Something Yonder has to say
    Note,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Line {
    pub text: Arc<str>,
    pub level: Level,
}

#[derive(Default)]
struct Ring {
    lines: VecDeque<Line>,
    bytes: usize,
    /// The number of the first line that is still here
    first: u64,
    /// A line that isn't complete yet
    rest: Vec<u8>,
}

impl Ring {
    fn push(&mut self, line: Line) {
        self.bytes += line.text.len() + 40;
        self.lines.push_back(line);
        while self.lines.len() > LINES || self.bytes > BYTES {
            let Some(old) = self.lines.pop_front() else { break };
            self.bytes -= old.text.len() + 40;
            self.first += 1;
        }
    }

    fn note(&mut self, text: &str) {
        self.push(Line { text: text.into(), level: Level::Note });
    }

    fn feed(&mut self, data: &[u8]) {
        self.rest.extend_from_slice(data);
        let mut start = 0;
        while let Some(end) = memchr::memchr(b'\n', &self.rest[start..]) {
            let line = read(&self.rest[start..start + end]);
            start += end + 1;
            self.push(line);
        }
        self.rest.drain(..start);
        // Something that never ends a line must not fill the memory.
        if self.rest.len() > 1 << 20 {
            let line = read(&std::mem::take(&mut self.rest));
            self.push(line);
        }
    }

    fn end(&mut self) {
        if !self.rest.is_empty() {
            let line = read(&std::mem::take(&mut self.rest));
            self.push(line);
        }
    }
}

/// Cleans a line from what is only meant for terminals, and guesses how serious it is.
fn read(raw: &[u8]) -> Line {
    let text = String::from_utf8_lossy(&raw[..raw.len().min(LONGEST * 4)]);
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\x1b' => match chars.next() {
                // Colours and movements end with a letter, titles with a bell.
                Some('[') => while chars.next().is_some_and(|c| !('@'..='~').contains(&c)) {},
                Some(']') => while chars.next().is_some_and(|c| c != '\x07' && c != '\\') {},
                _ => {}
            },
            '\t' => out.push_str("    "),
            // Progress bars write over themselves. What counts is what they wrote last.
            '\r' if chars.peek().is_some() => out.clear(),
            c if c.is_control() => {}
            c => out.push(c),
        }
        if out.len() > LONGEST {
            out.push('…');
            break;
        }
    }
    Line { level: level(&out), text: out.into() }
}

fn level(text: &str) -> Level {
    // Only the start: further on, "error" is often just part of a sentence or an address.
    let start: String = text.chars().take(160).collect::<String>().to_ascii_lowercase();
    let mut found = Level::Usual;
    for word in start.split(|c: char| !c.is_ascii_alphanumeric()) {
        let level = match word {
            "error" | "err" | "fatal" | "critical" | "crit" | "panic" | "panicked" | "emerg" | "alert"
            | "exception" | "failed" | "failure" | "traceback" | "severe" => Level::Error,
            "warn" | "warning" | "deprecated" => Level::Warning,
            "debug" | "trace" | "verbose" => Level::Quiet,
            // "0 errors" and "no error" are good news.
            _ => continue,
        };
        // The first one is the line's own. What follows is its text.
        found = level;
        break;
    }
    let good = ["no error", "0 error", "without error", "0 failed", "error=null", "\"error\":null", "error: null"];
    if found == Level::Error && good.iter().any(|g| start.contains(g)) { Level::Usual } else { found }
}

#[derive(Default)]
struct Shared {
    ring: Mutex<Ring>,
    stop: AtomicBool,
    /// Goes up with every change
    turn: AtomicU64,
    ended: AtomicBool,
}

/// A log that is being followed. It ends when this is dropped.
pub struct Tail(Arc<Shared>);

type Wake = Arc<dyn Fn() + Send + Sync>;

impl Tail {
    /// Follows a file. Asks four times a second here, and less often far away.
    pub fn file(open: Arc<dyn Fn() -> io::Result<Arc<dyn Fs>> + Send + Sync>, path: PathBuf, wake: Wake) -> Self {
        let shared = Arc::new(Shared::default());
        let this = Self(shared.clone());
        std::thread::spawn(move || {
            let mut at: Option<u64> = None;
            let mut waiting = false;
            while !shared.stop.load(Relaxed) {
                let turn = open().and_then(|fs| {
                    let far = fs.source().is_remote();
                    more(&*fs, &path, &mut at, &shared).map(|new| (new, far))
                });
                let pause = match turn {
                    Ok((new, far)) => {
                        waiting = false;
                        if new {
                            wake();
                        }
                        if far { 1000 } else { 250 }
                    }
                    Err(e) => {
                        // It may come back: logs get replaced, and connections break.
                        if !std::mem::replace(&mut waiting, true) {
                            let why = match e.kind() {
                                io::ErrorKind::NotFound => "The file is gone. Waiting for it to come back…".to_string(),
                                _ => format!("{e}. Trying again…"),
                            };
                            shared.ring.lock().note(&why);
                            shared.turn.fetch_add(1, Relaxed);
                            wake();
                        }
                        2000
                    }
                };
                for _ in 0..pause / 50 {
                    if shared.stop.load(Relaxed) {
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(50));
                }
            }
        });
        this
    }

    /// Shows what a program writes, until it ends.
    pub fn program(start: impl FnOnce() -> io::Result<Script> + Send + 'static, wake: Wake) -> Self {
        let shared = Arc::new(Shared::default());
        let this = Self(shared.clone());
        std::thread::spawn(move || {
            let work = || -> io::Result<i32> {
                let mut script = start()?;
                loop {
                    let data = script.fill_buf()?;
                    if data.is_empty() || shared.stop.load(Relaxed) {
                        break;
                    }
                    let n = data.len();
                    shared.ring.lock().feed(data);
                    script.consume(n);
                    shared.turn.fetch_add(1, Relaxed);
                    wake();
                }
                if shared.stop.load(Relaxed) {
                    return Ok(0);
                }
                Ok(script.finish()?.0)
            };
            let end = match work() {
                Ok(0) => "Done".to_string(),
                Ok(code) => format!("Ended with code {code}"),
                Err(e) => e.to_string(),
            };
            {
                let mut ring = shared.ring.lock();
                ring.end();
                ring.note(&end);
            }
            shared.ended.store(true, Relaxed);
            shared.turn.fetch_add(1, Relaxed);
            wake();
        });
        this
    }

    pub fn turn(&self) -> u64 {
        self.0.turn.load(Relaxed)
    }

    pub fn has_ended(&self) -> bool {
        self.0.ended.load(Relaxed)
    }

    /// The lines from number `from` on, and the number of the first one that is still here.
    pub fn since(&self, from: u64) -> (u64, Vec<Line>) {
        let ring = self.0.ring.lock();
        let skip = from.saturating_sub(ring.first) as usize;
        (ring.first, ring.lines.iter().skip(skip).cloned().collect())
    }
}

impl Drop for Tail {
    fn drop(&mut self) {
        self.0.stop.store(true, Relaxed);
    }
}

/// Reads what is new. Tells whether there was anything.
fn more(fs: &dyn Fs, path: &std::path::Path, at: &mut Option<u64>, shared: &Shared) -> io::Result<bool> {
    let size = fs.stat(path, true)?.size;
    let mut new = false;
    let mut start = match *at {
        Some(at) if size >= at => at,
        Some(_) => {
            // Emptied, or replaced by a new one
            let mut ring = shared.ring.lock();
            ring.rest.clear();
            ring.note("The file was started again");
            new = true;
            0
        }
        None => {
            new = true;
            let start = size.saturating_sub(START);
            if start > 0 {
                shared
                    .ring
                    .lock()
                    .note(&format!("Only the end is shown. {} came before this.", crate::text::size(start)));
            }
            start
        }
    };
    let mut cut = at.is_none() && start > 0;
    loop {
        let data = fs.read_range(path, start, 512 * 1024)?;
        if data.is_empty() || shared.stop.load(Relaxed) {
            break;
        }
        start += data.len() as u64;
        let mut part = &data[..];
        if std::mem::take(&mut cut) {
            // The first line is most likely only half of one.
            part = memchr::memchr(b'\n', part).map_or(part, |i| &part[i + 1..]);
        }
        shared.ring.lock().feed(part);
        new = true;
        if start >= size {
            break;
        }
    }
    *at = Some(start);
    if new {
        shared.turn.fetch_add(1, Relaxed);
    }
    Ok(new)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::local::Local;
    use crate::place::Source;
    use std::io::Write;
    use std::time::Instant;

    #[test]
    fn cleans_and_judges_lines() {
        let line = |t: &str| {
            let l = read(t.as_bytes());
            (l.text.to_string(), l.level)
        };
        assert_eq!(line("\x1b[31mERROR\x1b[0m it broke\r"), ("ERROR it broke".into(), Level::Error));
        assert_eq!(line("10%\r50%\r100%"), ("100%".into(), Level::Usual));
        assert_eq!(line("\x1b]0;title\x07a\tb"), ("a    b".into(), Level::Usual));
        assert_eq!(line("2026-01-02 WARN slow").1, Level::Warning);
        assert_eq!(line("{\"level\":\"error\",\"msg\":\"x\"}").1, Level::Error);
        assert_eq!(line("[debug] error counting").1, Level::Quiet);
        assert_eq!(line("INFO built with 0 errors, no error").1, Level::Usual);
        assert_eq!(line("GET /terror 200").1, Level::Usual);
        assert!(line(&"x".repeat(50_000)).0.chars().count() <= LONGEST + 2);
    }

    #[test]
    fn follows_a_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("log");
        std::fs::write(&path, format!("{}first\nhalf", "old line\n".repeat(60_000))).unwrap();
        let tail = Tail::file(Arc::new(|| Ok(Arc::new(Local))), path.clone(), Arc::new(|| {}));
        let wait = |what: &str| {
            let start = Instant::now();
            while start.elapsed() < Duration::from_secs(8) {
                let (_, lines) = tail.since(0);
                if lines.last().is_some_and(|l| l.text.contains(what)) {
                    return lines.iter().map(|l| l.text.to_string()).collect::<Vec<_>>();
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            panic!("no {what}: {:?}", tail.since(0).1.last());
        };
        let lines = wait("first");
        assert!(lines[0].starts_with("Only the end") && lines[1] == "old line");
        let append = |text: &str| {
            std::fs::OpenOptions::new().append(true).open(&path).unwrap().write_all(text.as_bytes()).unwrap()
        };
        append(" and whole\nnext\n");
        let lines = wait("next");
        assert_eq!(lines[lines.len() - 2..], ["half and whole", "next"]);
        std::fs::write(&path, "new\n").unwrap();
        let lines = wait("new");
        assert_eq!(lines[lines.len() - 2..], ["The file was started again", "new"]);
        std::fs::remove_file(&path).unwrap();
        wait("gone");
        std::fs::write(&path, "new\nback\n").unwrap();
        wait("back");
    }

    #[test]
    fn keeps_only_so_much() {
        let mut ring = Ring::default();
        for i in 0..LINES + 500 {
            ring.feed(format!("{i}\n").as_bytes());
        }
        assert_eq!((ring.lines.len(), ring.first, &*ring.lines[0].text), (LINES, 500, "500"));
    }

    #[test]
    #[cfg(unix)]
    fn follows_a_program() {
        let hub = crate::ssh::Hub::new(Default::default(), Arc::new(|_| None));
        let start = move || hub.script(&Source::LOCAL, "echo one; printf two; exit 3");
        let tail = Tail::program(start, Arc::new(|| {}));
        while !tail.has_ended() {
            std::thread::sleep(Duration::from_millis(5));
        }
        let lines: Vec<String> = tail.since(0).1.iter().map(|l| l.text.to_string()).collect();
        assert_eq!(lines, ["one", "two", "Ended with code 3"]);
    }
}

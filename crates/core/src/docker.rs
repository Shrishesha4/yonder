//! The files of a running container, through `docker exec` and the container's own small programs: `stat`, `find`, `cat`.
//! Nothing is installed in it. What works in both GNU and BusyBox images is all that is used.

use crate::entry::{BROKEN, Kind, Listing, TO_DIR};
use crate::fs::{Fs, Meta, Sink, Space, Ticker};
use crate::place::Source;
use crate::sftp::{os_string, safe_name};
use crate::ssh::quote;
use parking_lot::{Condvar, Mutex};
use std::collections::HashMap;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::{Duration, Instant};

/// Shells kept open for small questions. Starting one takes about a tenth of a second.
const SHELLS: usize = 4;
/// Larger parts of files get a program of their own.
const INLINE: usize = 1 << 20;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Container {
    pub name: String,
    pub image: String,
    /// The project it was started with, by `docker compose`
    pub project: Option<String>,
}

/// The containers that are running.
pub fn containers() -> io::Result<Vec<Container>> {
    let mut command = Command::new(program()?);
    command.args(["ps", "--no-trunc", "--format", "{{.Names}}\t{{.Image}}\t{{.Label \"com.docker.compose.project\"}}"]);
    let out = quiet(&mut command).stdin(Stdio::null()).output()?;
    if !out.status.success() {
        return Err(io::Error::other(explain(&String::from_utf8_lossy(&out.stderr))));
    }
    Ok(read_containers(&String::from_utf8_lossy(&out.stdout)))
}

fn read_containers(text: &str) -> Vec<Container> {
    let mut found: Vec<Container> = text
        .lines()
        .filter_map(|line| {
            let mut parts = line.split('\t');
            // Podman lists several names with commas.
            let name = parts.next()?.split(',').next()?.trim().to_string();
            let image = parts.next()?.to_string();
            let project = parts.next().map(str::to_string).filter(|p| !p.is_empty());
            crate::place::valid_host(&name).then_some(Container { name, image, project })
        })
        .collect();
    found.sort_by(|a, b| (&a.project, &a.name).cmp(&(&b.project, &b.name)));
    found
}

fn program() -> io::Result<PathBuf> {
    crate::programs::docker()
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "Neither Docker nor Podman was found on this computer"))
}

fn quiet(command: &mut Command) -> &mut Command {
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(command, 0x0800_0000);
    command
}

/// `docker exec` for a container, up to the program to run in it.
pub fn exec(source: &Source, flags: &[&str]) -> io::Result<Command> {
    let Source::Docker { name, root } = source else { return Err(io::ErrorKind::InvalidInput.into()) };
    if !crate::place::valid_host(name) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "That isn't a container's name"));
    }
    let mut command = Command::new(program()?);
    command.arg("exec").args(flags);
    if *root {
        command.args(["-u", "0"]);
    }
    command.arg(&**name);
    quiet(&mut command);
    Ok(command)
}

/// What a container writes about itself, from the last thousand lines on.
pub fn logs(name: &str) -> io::Result<Command> {
    if !crate::place::valid_host(name) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mut command = Command::new(program()?);
    command.args(["logs", "--follow", "--tail", "1000", name]);
    quiet(&mut command);
    Ok(command)
}

fn explain(text: &str) -> String {
    let lower = text.to_lowercase();
    let has = |t: &str| lower.contains(t);
    if has("cannot connect to the docker daemon")
        || has("is the docker daemon running")
        || has("cannot connect to podman")
    {
        "Docker isn't running".into()
    } else if has("no such container") || has("is not running") {
        "This container isn't running".into()
    } else if has("executable file not found") || has("no such file or directory") && (has("exec") || has("/bin/sh")) {
        "This container has no shell, so its files can't be shown".into()
    } else {
        text.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("The container didn't answer").trim().to_string()
    }
}

/// Turns what a program in the container complained about into an error.
fn trouble(text: &str) -> io::Error {
    let lower = text.to_lowercase();
    let has = |t: &str| lower.contains(t);
    let (kind, text) = if has("no such file") || has("nonexistent directory") {
        (io::ErrorKind::NotFound, "No such file or folder in the container".into())
    } else if has("permission denied") || has("not permitted") {
        (io::ErrorKind::PermissionDenied, "The container refused permission".into())
    } else if has("file exists") || has("cannot overwrite existing") || has("already there") {
        (io::ErrorKind::AlreadyExists, "Something with this name is already there".into())
    } else if has("read-only file system") {
        (io::ErrorKind::ReadOnlyFilesystem, "This part of the container is read-only".into())
    } else if has("not empty") {
        (io::ErrorKind::DirectoryNotEmpty, "The folder isn't empty".into())
    } else if has("is a directory") {
        (io::ErrorKind::IsADirectory, "That is a folder".into())
    } else if has("not a directory") {
        (io::ErrorKind::NotADirectory, "That isn't a folder".into())
    } else if has("no space left") {
        (io::ErrorKind::StorageFull, "The container has no space left".into())
    } else if has("not found") {
        (io::ErrorKind::Unsupported, format!("The container lacks a program for this: {}", text.trim()))
    } else {
        (io::ErrorKind::Other, text.trim().to_string())
    };
    io::Error::new(kind, text)
}

/// A shell in the container that waits for the next question.
struct Shell {
    child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    /// Ends every answer. Nobody can guess it, so no file can hold it.
    mark: String,
}

impl Shell {
    fn start(source: &Source) -> io::Result<Self> {
        use std::hash::{BuildHasher, Hasher};
        let mut child = exec(source, &["-i"])?
            .arg("/bin/sh")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let (input, output) = (child.stdin.take().unwrap(), BufReader::new(child.stdout.take().unwrap()));
        let n = std::collections::hash_map::RandomState::new().build_hasher().finish();
        let mut shell = Self { child, input, output, mark: format!("yonder-{n:016x}:") };
        let hello = shell.input.write_all(b"exec 3>&1; export LC_ALL=C\n").and_then(|()| shell.ask(":"));
        match hello {
            Ok(_) => Ok(shell),
            Err(e) => {
                let mut said = format!("{e}\n");
                let _ = shell.child.stderr.take().map(|mut e| e.read_to_string(&mut said));
                Err(io::Error::new(io::ErrorKind::ConnectionAborted, explain(&said)))
            }
        }
    }

    /// Runs one command, and gives its output, its exit code and its complaints.
    fn ask(&mut self, command: &str) -> io::Result<(Vec<u8>, i32, String)> {
        let mark = &self.mark;
        let line = format!(
            "e=$( ( {command}\n) </dev/null 2>&1 1>&3 3>&- ); printf '%s%d\\n%s\\n%s\\n' {mark} $? \"$e\" {mark}\n"
        );
        self.input.write_all(line.as_bytes())?;
        self.input.flush()?;
        // Docker itself complains here, for example that there is no shell.
        let gone =
            |out: &[u8]| io::Error::new(io::ErrorKind::ConnectionAborted, String::from_utf8_lossy(out).into_owned());
        let (mut out, mut line) = (Vec::new(), Vec::new());
        let code = loop {
            line.clear();
            if self.output.read_until(b'\n', &mut line)? == 0 {
                return Err(gone(&out));
            }
            // The answer may not end its last line, so the mark can come in the middle of one.
            if let Some(at) = find(&line, self.mark.as_bytes()) {
                out.extend_from_slice(&line[..at]);
                break String::from_utf8_lossy(&line[at + self.mark.len()..]).trim().parse().unwrap_or(-1);
            }
            out.extend_from_slice(&line);
        };
        let mut said = Vec::new();
        loop {
            line.clear();
            if self.output.read_until(b'\n', &mut line)? == 0 {
                return Err(gone(b""));
            }
            if line.starts_with(self.mark.as_bytes()) {
                break;
            }
            said.extend_from_slice(&line);
        }
        Ok((out, code, String::from_utf8_lossy(&said).trim().to_string()))
    }
}

impl Drop for Shell {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn find(data: &[u8], what: &[u8]) -> Option<usize> {
    memchr::memmem::find(data, what)
}

#[derive(Default)]
struct Pool {
    idle: Vec<Shell>,
    all: usize,
    lost: Option<String>,
}

type Names = (HashMap<u32, String>, HashMap<u32, String>);

pub struct Docker {
    source: Source,
    pool: Mutex<Pool>,
    free: Condvar,
    home: PathBuf,
    names: Mutex<Option<Names>>,
    latency: Mutex<Duration>,
}

impl Docker {
    pub fn connect(source: Source) -> io::Result<Self> {
        let mut shell = Shell::start(&source)?;
        let start = Instant::now();
        let (home, ..) = shell.ask("cd ~ 2>/dev/null && pwd || echo /")?;
        let latency = start.elapsed();
        let home = PathBuf::from(os_string(home.trim_ascii_end()));
        Ok(Self {
            source,
            pool: Mutex::new(Pool { idle: vec![shell], all: 1, lost: None }),
            free: Condvar::new(),
            home: if home.is_absolute() || home.has_root() { home } else { "/".into() },
            names: Mutex::default(),
            latency: Mutex::new(latency),
        })
    }

    /// Runs a command. Whatever it has from outside must be quoted already.
    fn ask(&self, command: &str) -> io::Result<Vec<u8>> {
        let (out, code, said) = self.ask_all(command)?;
        if code == 0 { Ok(out) } else { Err(trouble(if said.is_empty() { "It didn't work" } else { &said })) }
    }

    fn ask_all(&self, command: &str) -> io::Result<(Vec<u8>, i32, String)> {
        let lost = |why: &str| io::Error::new(io::ErrorKind::ConnectionAborted, why.to_string());
        let shell = {
            let mut pool = self.pool.lock();
            loop {
                if let Some(why) = &pool.lost {
                    return Err(lost(why));
                }
                if let Some(shell) = pool.idle.pop() {
                    break Some(shell);
                }
                if pool.all < SHELLS {
                    pool.all += 1;
                    break None;
                }
                self.free.wait(&mut pool);
            }
        };
        let mut result = shell.map_or_else(|| Shell::start(&self.source), Ok);
        let answer = match &mut result {
            Ok(shell) => shell.ask(command),
            Err(e) => Err(io::Error::new(e.kind(), e.to_string())),
        };
        let mut pool = self.pool.lock();
        match (result, &answer) {
            (Ok(shell), Ok(_)) => pool.idle.push(shell),
            (started, _) => {
                pool.all -= 1;
                let why = match started {
                    Err(e) => e.to_string(),
                    Ok(_) => format!("{} was closed. Is the container still running?", self.source.label()),
                };
                pool.lost.get_or_insert(why);
                pool.idle.clear();
            }
        }
        self.free.notify_all();
        let why = pool.lost.clone();
        drop(pool);
        answer.map_err(|e| match why {
            Some(why) => lost(&why),
            None => e,
        })
    }

    fn path(&self, path: &Path) -> String {
        // An absolute path never looks like an option.
        quote(&path.to_string_lossy())
    }

    fn free_or(&self, path: &Path, command: &str) -> io::Result<()> {
        let p = self.path(path);
        self.ask(&format!("if [ -e {p} ] || [ -L {p} ]; then echo already there >&2; exit 1; fi; {command}")).map(drop)
    }

    /// Starts a program that takes a file's contents.
    fn sink(&self, path: &Path, open: &str) -> io::Result<Box<dyn Sink>> {
        let script = format!("{open} || exit 1; echo ok; exec cat >&4");
        let mut child = exec(&self.source, &["-i"])?
            .args(["/bin/sh", "-c", &script, "sh"])
            .arg(path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let mut line = String::new();
        BufReader::new(child.stdout.take().unwrap()).read_line(&mut line)?;
        let input = child.stdin.take();
        let mut writer = Writer { child, input };
        if line.trim() != "ok" {
            drop(writer.input.take());
            return Err(writer.ended().err().unwrap_or_else(|| trouble("It didn't work")));
        }
        Ok(Box::new(writer))
    }
}

/// Reads `stat`'s output: raw mode, size, date, owner, group.
fn attrs(text: &str) -> Option<Meta> {
    let mut parts = text.split(' ');
    let mode = u32::from_str_radix(parts.next()?, 16).ok()?;
    let size = parts.next()?.parse().ok()?;
    let modified = parts.next()?.parse().ok()?;
    let uid = parts.next()?.parse().unwrap_or(u32::MAX);
    let gid = parts.next()?.parse().unwrap_or(u32::MAX);
    let kind = match mode & 0o170000 {
        0o040000 => Kind::Dir,
        0o120000 => Kind::Link,
        0o100000 => Kind::File,
        _ => Kind::Other,
    };
    Some(Meta { kind, size: if kind == Kind::Dir { 0 } else { size }, modified, mode: mode & 0o7777, uid, gid })
}

/// Splits what `stat` says about many files. Each record ends with a slash and a new line, which no name can hold.
fn read_listing(data: &[u8]) -> Listing {
    let mut listing = Listing::default();
    // Two parts: the files, then what the links lead to.
    let split = if data.starts_with(b"/\n") { Some(0) } else { find(data, b"/\n/\n").map(|at| at + 2) };
    let (files, links) = data.split_at(split.unwrap_or(data.len()));
    let mut by_name = HashMap::new();
    for record in records(files) {
        let Some((head, name)) = head_and_name(record, 5) else { continue };
        let (Some(meta), Some(name)) = (attrs(&head), safe_name(name)) else { continue };
        if meta.kind == Kind::Link {
            by_name.insert(name.clone(), listing.len());
        }
        let entry = listing.push(&name, meta.kind, meta.size, meta.modified);
        (entry.mode, entry.uid, entry.gid) = (meta.mode, meta.uid, meta.gid);
        if meta.kind == Kind::Link {
            entry.flags |= BROKEN;
        }
    }
    for record in records(links) {
        let Some((head, name)) = head_and_name(record, 2) else { continue };
        let Some(entry) = safe_name(name).and_then(|n| by_name.get(&n)).map(|&i| &mut listing.entries[i]) else {
            continue;
        };
        let mut head = head.split(' ');
        let mode = head.next().and_then(|m| u32::from_str_radix(m, 16).ok()).unwrap_or(0);
        entry.flags &= !BROKEN;
        match mode & 0o170000 {
            0o040000 => entry.flags |= TO_DIR,
            _ => entry.size = head.next().and_then(|s| s.parse().ok()).unwrap_or(0),
        }
    }
    listing
}

fn records(data: &[u8]) -> impl Iterator<Item = &[u8]> {
    let mut rest = data;
    std::iter::from_fn(move || {
        let end = find(rest, b"/\n")?;
        let record = &rest[..end];
        rest = &rest[end + 2..];
        Some(record)
    })
}

/// `41ed 0 1700000000 0 0 ./name`
fn head_and_name(record: &[u8], fields: usize) -> Option<(String, &[u8])> {
    let mut at = 0;
    for _ in 0..fields {
        at += record[at..].iter().position(|&b| b == b' ')? + 1;
    }
    let name = record[at..].strip_prefix(b"./").unwrap_or(&record[at..]);
    Some((String::from_utf8_lossy(&record[..at - 1]).into_owned(), name))
}

struct Reader {
    child: Child,
    out: ChildStdout,
}

impl Read for Reader {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let n = self.out.read(buffer)?;
        if n == 0 && !buffer.is_empty() {
            let status = self.child.wait()?;
            if !status.success() {
                let mut said = String::new();
                let _ = self.child.stderr.take().map(|mut e| e.read_to_string(&mut said));
                return Err(trouble(&said));
            }
        }
        Ok(n)
    }
}

impl Drop for Reader {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

struct Writer {
    child: Child,
    input: Option<ChildStdin>,
}

impl Writer {
    fn ended(&mut self) -> io::Result<()> {
        let mut said = String::new();
        let _ = self.child.stderr.take().map(|mut e| e.read_to_string(&mut said));
        if self.child.wait()?.success() { Ok(()) } else { Err(trouble(&said)) }
    }
}

impl Sink for Writer {
    fn write(&mut self, data: &[u8]) -> io::Result<()> {
        let result = self.input.as_mut().ok_or(io::ErrorKind::BrokenPipe)?.write_all(data);
        if result.is_err() {
            drop(self.input.take());
            self.ended()?;
        }
        result
    }

    fn finish(mut self: Box<Self>) -> io::Result<()> {
        drop(self.input.take());
        self.ended()
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        drop(self.input.take());
        let _ = self.child.wait();
    }
}

const STAT: &str = "stat -c '%f %s %Y %u %g'";

impl Fs for Docker {
    fn source(&self) -> &Source {
        &self.source
    }

    fn home(&self) -> PathBuf {
        self.home.clone()
    }

    fn list(&self, dir: &Path) -> io::Result<Listing> {
        let data = self.ask(&format!(
            "cd {0} 2>/dev/null || {{ stat {0}/. >/dev/null; exit 1; }}; find . ! -name . -prune -exec stat -c '%f %s %Y %u %g %n/' {{}} + && printf '/\\n' && \
             {{ find . ! -name . -prune -type l -exec stat -L -c '%f %s %n/' {{}} + 2>/dev/null; true; }}",
            self.path(dir)
        ))?;
        Ok(read_listing(&data))
    }

    fn stat(&self, path: &Path, follow: bool) -> io::Result<Meta> {
        let start = Instant::now();
        let text = self.ask(&format!("{STAT} {} {}", if follow { "-L" } else { "" }, self.path(path)))?;
        *self.latency.lock() = start.elapsed();
        attrs(String::from_utf8_lossy(&text).trim()).ok_or_else(|| trouble("The container answered something odd"))
    }

    fn read_link(&self, path: &Path) -> io::Result<PathBuf> {
        let out = self.ask(&format!("readlink {}", self.path(path)))?;
        Ok(os_string(out.strip_suffix(b"\n").unwrap_or(&out)).into())
    }

    fn canonical(&self, path: &Path) -> io::Result<PathBuf> {
        let out = self.ask(&format!("readlink -f {}", self.path(path)))?;
        Ok(os_string(out.strip_suffix(b"\n").unwrap_or(&out)).into())
    }

    fn space(&self, path: &Path) -> io::Result<Space> {
        let out = self.ask(&format!("df -Pk {}", self.path(path)))?;
        let text = String::from_utf8_lossy(&out).into_owned();
        // The name of the disk may hold spaces, so count from the end: total, used, free, percent, where.
        let line = text.lines().last().unwrap_or_default();
        let numbers: Vec<&str> = line.split_whitespace().collect();
        let at =
            numbers.iter().rposition(|n| n.ends_with('%')).filter(|&at| at >= 3).ok_or(io::ErrorKind::Unsupported)?;
        let kilo = |n: &str| n.parse::<u64>().map(|n| n * 1024).map_err(|_| io::ErrorKind::Unsupported);
        Ok(Space { total: kilo(numbers[at - 3])?, free: kilo(numbers[at - 1])? })
    }

    fn read_range(&self, path: &Path, at: u64, len: usize) -> io::Result<Vec<u8>> {
        if len > INLINE {
            let mut data = Vec::new();
            self.reader_at(path, at)?.take(len as u64).read_to_end(&mut data)?;
            return Ok(data);
        }
        let from = if at == 0 { String::new() } else { format!("tail -c +{} |", at + 1) };
        self.ask(&format!("exec <{} || exit 1; {from} head -c {len}", self.path(path)))
    }

    fn reader_at(&self, path: &Path, at: u64) -> io::Result<Box<dyn Read + Send>> {
        let script = match at {
            0 => "exec cat <\"$1\"".to_string(),
            at => format!("exec tail -c +{} <\"$1\"", at + 1),
        };
        let mut child = exec(&self.source, &[])?
            .args(["/bin/sh", "-c", &script, "sh"])
            .arg(path)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let out = child.stdout.take().unwrap();
        Ok(Box::new(Reader { child, out }))
    }

    fn make_dir(&self, path: &Path) -> io::Result<()> {
        self.ask(&format!("mkdir {}", self.path(path))).map(drop)
    }

    fn writer(&self, path: &Path, mode: u32) -> io::Result<Box<dyn Sink>> {
        // With `set -C`, the shell refuses to open a file that is there.
        self.sink(path, &format!("umask {:04o}; set -C; exec 4>\"$1\"", !mode & 0o777))
    }

    fn overwrite(&self, path: &Path) -> io::Result<Box<dyn Sink>> {
        self.sink(path, "[ -f \"$1\" ] || { echo No such file >&2; false; } && exec 4>\"$1\"")
    }

    fn append(&self, path: &Path, at: u64) -> io::Result<Box<dyn Sink>> {
        let cut = format!("dd if=/dev/null of=\"$1\" bs=1 seek={at} count=0 2>/dev/null");
        self.sink(path, &format!("[ -f \"$1\" ] || {{ echo No such file >&2; false; }} && {cut} && exec 4>>\"$1\""))
    }

    fn make_link(&self, target: &Path, link: &Path) -> io::Result<()> {
        // Made beside its place first: into a folder of that name, `ln` would put it inside.
        self.free_or(link, &format!("ln -s -- {} {}", self.path(target), self.path(link)))
    }

    fn rename(&self, from: &Path, to: &Path, replace: bool) -> io::Result<()> {
        let (a, b) = (self.path(from), self.path(to));
        if replace {
            // `mv` would move something into a folder instead of replacing it.
            let guard = format!("if [ -d {b} ] && [ ! -L {b} ]; then echo Is a directory >&2; exit 1; fi");
            return self.ask(&format!("{guard}; mv -f {a} {b}")).map(drop);
        }
        self.free_or(to, &format!("mv {a} {b}"))
    }

    fn remove_file(&self, path: &Path) -> io::Result<()> {
        self.ask(&format!("rm {}", self.path(path))).map(drop)
    }

    fn remove_files(&self, paths: &[PathBuf], each: &mut dyn FnMut(&Path, io::Result<()>)) {
        // One line for each: its number, and what went wrong, if anything did.
        let one = |(i, p): (usize, &PathBuf)| format!("w=$(rm {} 2>&1) && echo {i} || echo \"{i} $w\"", self.path(p));
        for part in paths.chunks(100) {
            let command: Vec<String> = part.iter().enumerate().map(one).collect();
            match self.ask(&command.join("; ")) {
                Ok(out) => {
                    let text = String::from_utf8_lossy(&out).into_owned();
                    let mut results: HashMap<usize, String> = HashMap::new();
                    for line in text.lines() {
                        let (n, why) = line.split_once(' ').unwrap_or((line, ""));
                        if let Ok(n) = n.parse() {
                            results.insert(n, why.to_string());
                        }
                    }
                    for (i, path) in part.iter().enumerate() {
                        each(
                            path,
                            match results.get(&i) {
                                Some(why) if why.is_empty() => Ok(()),
                                Some(why) => Err(trouble(why)),
                                None => Err(trouble("The container didn't answer")),
                            },
                        );
                    }
                }
                Err(e) => part.iter().for_each(|p| each(p, Err(io::Error::new(e.kind(), e.to_string())))),
            }
        }
    }

    fn remove_dir(&self, path: &Path) -> io::Result<()> {
        self.ask(&format!("rmdir {}", self.path(path))).map(drop)
    }

    fn set_mode(&self, path: &Path, mode: u32) -> io::Result<()> {
        self.ask(&format!("chmod {:o} {}", mode & 0o7777, self.path(path))).map(drop)
    }

    fn set_modified(&self, path: &Path, modified: i64) -> io::Result<()> {
        self.ask(&format!("touch -c -d @{modified} {}", self.path(path))).map(drop)
    }

    fn copy_file(&self, from: &Path, to: &Path, ticker: &Ticker) -> Option<io::Result<()>> {
        Some((|| {
            ticker.check()?;
            let size = self.stat(from, true)?.size;
            self.free_or(to, &format!("cp -p {} {}", self.path(from), self.path(to)))?;
            ticker.add(size)
        })())
    }

    fn owner(&self, uid: u32, gid: u32) -> (String, String) {
        let mut names = self.names.lock();
        let (users, groups) = names.get_or_insert_with(|| {
            let read = |file: &str| {
                let text = self.ask(&format!("cat {file}")).unwrap_or_default();
                String::from_utf8_lossy(&text)
                    .lines()
                    .filter_map(|l| {
                        let mut parts = l.split(':');
                        let name = parts.next()?.to_string();
                        Some((parts.nth(1)?.parse().ok()?, name))
                    })
                    .collect()
            };
            (read("/etc/passwd"), read("/etc/group"))
        });
        let name = |from: &HashMap<u32, String>, id: u32| from.get(&id).cloned().unwrap_or_else(|| id.to_string());
        (name(users, uid), name(groups, gid))
    }

    fn latency(&self) -> Option<Duration> {
        Some(*self.latency.lock())
    }

    fn lost(&self) -> Option<String> {
        self.pool.lock().lost.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;

    #[test]
    fn reads_what_docker_says() {
        let text = "web-1\tnginx:1\tshop\nlonely\tredis:7\t\ndb-1,other\tpostgres:17\tshop\n-bad\tx\t\n";
        let names: Vec<_> = read_containers(text).into_iter().map(|c| (c.name, c.project)).collect();
        let shop = Some("shop".to_string());
        assert_eq!(names, [("lonely".into(), None), ("db-1".into(), shop.clone()), ("web-1".into(), shop)]);
        assert_eq!(
            explain("Cannot connect to the Docker daemon at unix:///x. Is the docker daemon running?"),
            "Docker isn't running"
        );
        assert!(
            explain("OCI runtime exec failed: exec failed: \"/bin/sh\": executable file not found")
                .contains("no shell")
        );
        assert!(exec(&Source::docker("-v"), &[]).is_err());
    }

    #[test]
    fn listings_with_odd_names() {
        let data = b"41ed 64 1700000000 0 0 ./dir/\n81a4 5 1700000001 70 71 ./two\nlines/\n81a4 1 1 0 0 ./ab /cd/\n\
a1ff 3 2 0 0 ./good/\na1ff 3 2 0 0 ./bad/\na1ff 3 2 0 0 ./to-dir/\n/\n81a4 77 ./good/\n41ed 64 ./to-dir/\n";
        let l = read_listing(data);
        let names: Vec<_> = (0..l.len()).map(|i| l.name(i).to_string_lossy().into_owned()).collect();
        // A name with a slash in it can only be a trick, and is left out.
        assert_eq!(names, ["dir", "two\nlines", "good", "bad", "to-dir"]);
        let at = |n: &str| l.entries[l.find(OsStr::new(n)).unwrap()];
        assert_eq!((at("two\nlines").uid, at("two\nlines").gid, at("two\nlines").mode), (70, 71, 0o644));
        assert_eq!((at("good").size, at("good").flags & BROKEN), (77, 0));
        assert!(at("bad").flags & BROKEN != 0 && at("to-dir").is_dir());
        assert!(read_listing(b"/\n").is_empty() && read_listing(b"").is_empty());
    }

    #[test]
    fn complaints_become_errors() {
        let kind = |t: &str| trouble(t).kind();
        assert_eq!(kind("stat: can't stat '/x': No such file or directory"), io::ErrorKind::NotFound);
        assert_eq!(kind("sh: 1: cannot create /etc/x: Permission denied"), io::ErrorKind::PermissionDenied);
        assert_eq!(kind("mkdir: can't create directory '/a': File exists"), io::ErrorKind::AlreadyExists);
        assert_eq!(kind("sh: stat: not found"), io::ErrorKind::Unsupported);
    }
}

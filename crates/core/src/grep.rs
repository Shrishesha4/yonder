//! Searching inside files, on this computer or right on the server, so that nothing has to come here first.

use crate::entry::{CLOUD, Kind, Listing};
use crate::fs::Fs;
use crate::place::{Location, Source, join};
use crate::ssh::{Hub, Lane, quote};
use memchr::{memchr, memchr_iter, memrchr};
use parking_lot::Mutex;
use regex::bytes::{Regex, RegexBuilder};
use std::io::{self, BufRead, Read};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};

/// More lines than anyone looks through
pub const MOST: usize = 10_000;
/// Longer lines are cut around what was found.
const WIDTH: usize = 300;
/// Files larger than this aren't fetched from places that can't search by themselves.
const FAR: u64 = 16 << 20;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Query {
    pub text: String,
    pub regex: bool,
    pub case: bool,
    /// `*.rs, *.toml, -*test*`. Empty is every file.
    pub files: String,
    pub hidden: bool,
}

impl Query {
    pub fn pattern(&self) -> Result<Regex, String> {
        let text = if self.regex { self.text.clone() } else { regex::escape(&self.text) };
        RegexBuilder::new(&text)
            .case_insensitive(!self.case)
            .multi_line(true)
            .size_limit(8 << 20)
            .build()
            .map_err(|e| e.to_string().lines().last().unwrap_or_default().trim_start_matches("error: ").to_string())
    }

    /// File names that are wanted, and those that are not
    fn names(&self) -> (Vec<String>, Vec<String>) {
        let (mut yes, mut no) = (Vec::new(), Vec::new());
        for word in self.files.split([',', ' ']).filter(|w| !w.is_empty()) {
            let (list, word) = match word.strip_prefix(['-', '!']) {
                Some(rest) if !rest.is_empty() => (&mut no, rest),
                _ => (&mut yes, word),
            };
            // `rs` and `.rs` mean the ending.
            list.push(match word.trim_start_matches('.') {
                ending if !word.contains(['*', '?', '.']) || word.starts_with('.') => format!("*.{ending}"),
                _ => word.to_string(),
            });
        }
        (yes, no)
    }

    fn wants(&self, (yes, no): &(Vec<String>, Vec<String>), name: &[u8]) -> bool {
        if yes.is_empty() && no.is_empty() {
            return true;
        }
        let name = String::from_utf8_lossy(name).to_lowercase();
        let is = |p: &String| crate::filter::glob(&p.to_lowercase(), &name);
        (yes.is_empty() || yes.iter().any(is)) && !no.iter().any(is)
    }
}

/// One line that holds what was looked for
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hit {
    /// Counted from 1
    pub line: u32,
    pub text: Box<str>,
    /// Where in `text` it is, in bytes
    pub spans: Box<[(u16, u16)]>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InFile {
    /// Below the folder that was searched
    pub path: Box<str>,
    pub hits: Vec<Hit>,
}

#[derive(Default)]
struct Shared {
    files: Mutex<Vec<InFile>>,
    hits: AtomicUsize,
    looked: AtomicUsize,
    skipped: AtomicUsize,
    stop: AtomicBool,
    done: AtomicBool,
    problem: Mutex<Option<String>>,
}

impl Shared {
    fn add(&self, file: InFile) {
        if file.hits.is_empty() {
            return;
        }
        let before = self.hits.fetch_add(file.hits.len(), Relaxed);
        if before >= MOST {
            self.stop.store(true, Relaxed);
            return;
        }
        let mut files = self.files.lock();
        // A server gives one line at a time.
        match files.last_mut() {
            Some(last) if last.path == file.path => last.hits.extend(file.hits),
            _ => files.push(file),
        }
        if before + files.last().map_or(0, |f| f.hits.len()) >= MOST {
            self.stop.store(true, Relaxed);
        }
    }
}

/// A search that is going on. It ends when this is dropped.
pub struct Search {
    shared: Arc<Shared>,
    pub query: Query,
    pub root: Location,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    pub files: usize,
    pub hits: usize,
    /// Files read, where that is known
    pub looked: usize,
    /// Files that were too large to fetch
    pub skipped: usize,
    pub done: bool,
}

impl Search {
    /// Fails if the pattern makes no sense. `wake` is called from another thread whenever there is something new.
    pub fn start(
        hub: &Arc<Hub>,
        root: Location,
        query: Query,
        wake: Arc<dyn Fn() + Send + Sync>,
    ) -> Result<Self, String> {
        let pattern = query.pattern()?;
        let shared = Arc::new(Shared::default());
        let this = Self { shared: shared.clone(), query: query.clone(), root: root.clone() };
        let hub = hub.clone();
        std::thread::spawn(move || {
            let result = search(&hub, &root, &query, &pattern, &shared, &*wake);
            if let Err(e) = result
                && !shared.stop.load(Relaxed)
            {
                *shared.problem.lock() = Some(e.to_string());
            }
            shared.files.lock().sort_by(|a, b| crate::sort::natural(a.path.as_bytes(), b.path.as_bytes()));
            shared.done.store(true, Relaxed);
            wake();
        });
        Ok(this)
    }

    pub fn counts(&self) -> Counts {
        Counts {
            files: self.shared.files.lock().len(),
            hits: self.shared.hits.load(Relaxed).min(MOST),
            looked: self.shared.looked.load(Relaxed),
            skipped: self.shared.skipped.load(Relaxed),
            done: self.shared.done.load(Relaxed),
        }
    }

    pub fn problem(&self) -> Option<String> {
        self.shared.problem.lock().clone()
    }

    /// Looks at the results without copying them.
    pub fn with<R>(&self, look: impl FnOnce(&[InFile]) -> R) -> R {
        look(&self.shared.files.lock())
    }
}

impl Drop for Search {
    fn drop(&mut self) {
        self.shared.stop.store(true, Relaxed);
    }
}

fn search(
    hub: &Hub,
    root: &Location,
    query: &Query,
    pattern: &Regex,
    shared: &Shared,
    wake: &(dyn Fn() + Send + Sync),
) -> io::Result<()> {
    if root.source == Source::LOCAL {
        search_here(&root.path, query, pattern, shared, wake);
        return Ok(());
    }
    let fs = hub.fs(&root.source, Lane::Browse)?;
    let path = fs.resolve(&root.path);
    if hub.has_shell(&root.source) {
        match search_there(hub, &root.source, &path, query, pattern, shared, wake) {
            Err(e) if e.kind() == io::ErrorKind::Unsupported => {}
            other => return other,
        }
    }
    fs.stat(&path, true)?;
    search_through(&*fs, &path, query, pattern, shared, wake);
    Ok(())
}

fn left_out(name: &[u8]) -> bool {
    name == b".git" || name == b"node_modules"
}

/// Leaves out what `.gitignore` leaves out.
fn search_here(root: &Path, query: &Query, pattern: &Regex, shared: &Shared, wake: &(dyn Fn() + Send + Sync)) {
    let names = query.names();
    let mut walk = ignore::WalkBuilder::new(root);
    walk.hidden(!query.hidden).require_git(false).filter_entry(|e| !left_out(e.file_name().as_encoded_bytes()));
    walk.build_parallel().run(|| {
        let mut buffer = Vec::new();
        let names = &names;
        Box::new(move |entry| {
            if shared.stop.load(Relaxed) {
                return ignore::WalkState::Quit;
            }
            if let Ok(entry) = entry
                && entry.file_type().is_some_and(|t| t.is_file())
                && query.wants(names, entry.file_name().as_encoded_bytes())
                && let Ok(path) = entry.path().strip_prefix(root)
                // Reading a file that is only in the cloud would download it.
                && entry.metadata().is_ok_and(|m| !crate::local::is_only_in_the_cloud(&m))
                && let Ok(mut file) = std::fs::File::open(entry.path())
            {
                shared.looked.fetch_add(1, Relaxed);
                let hits = read(&mut file, pattern, &mut buffer, &shared.stop).unwrap_or_default();
                if !hits.is_empty() {
                    shared.add(InFile { path: path.to_string_lossy().into(), hits });
                    wake();
                }
            }
            ignore::WalkState::Continue
        })
    });
}

/// For places where no command can run
fn search_through(
    fs: &dyn Fs,
    root: &Path,
    query: &Query,
    pattern: &Regex,
    shared: &Shared,
    wake: &(dyn Fn() + Send + Sync),
) {
    let names = query.names();
    let shown = |l: &Listing, i: usize| query.hidden || !l.entries[i].is_hidden();
    let system = |dir: &Path, name: &[u8]| dir.parent().is_none() && [&b"proc"[..], b"sys", b"dev"].contains(&name);
    let enter =
        |dir: &Path, l: &Listing, i: usize| shown(l, i) && !left_out(l.name_bytes(i)) && !system(dir, l.name_bytes(i));
    let visit = |dir: &Path, l: &Listing| {
        let mut buffer = Vec::new();
        for (i, e) in l.entries.iter().enumerate() {
            if shared.stop.load(Relaxed) {
                return;
            }
            if e.kind != Kind::File || e.flags & CLOUD != 0 || !shown(l, i) || !query.wants(&names, l.name_bytes(i)) {
                continue;
            }
            if e.size > FAR {
                shared.skipped.fetch_add(1, Relaxed);
                continue;
            }
            let path = join(fs.source(), dir, l.name(i));
            let hits = fs.reader(&path).and_then(|mut r| read(&mut r, pattern, &mut buffer, &shared.stop));
            shared.looked.fetch_add(1, Relaxed);
            if let Ok(hits) = hits
                && !hits.is_empty()
            {
                let below = path.strip_prefix(root).unwrap_or(&path).to_string_lossy().into();
                shared.add(InFile { path: below, hits });
                wake();
            }
        }
    };
    crate::walk::walk(fs, root, &shared.stop, &enter, &visit, &|_, _| {});
}

/// Goes through one file. Gives nothing for one that isn't text.
fn read(from: &mut dyn Read, pattern: &Regex, buffer: &mut Vec<u8>, stop: &AtomicBool) -> io::Result<Vec<Hit>> {
    const PIECE: usize = 256 * 1024;
    let mut hits = Vec::new();
    buffer.clear();
    let (mut line, mut first, mut end) = (1, true, false);
    while !end && !stop.load(Relaxed) && hits.len() < MOST {
        let n = Read::take(&mut *from, PIECE as u64).read_to_end(buffer)?;
        end = n < PIECE;
        if std::mem::take(&mut first) && memchr(0, &buffer[..buffer.len().min(8192)]).is_some() {
            return Ok(Vec::new());
        }
        // Only whole lines, but a file without any must not fill the memory.
        let whole = match memrchr(b'\n', buffer) {
            _ if end => buffer.len(),
            Some(at) => at + 1,
            None if buffer.len() < 4 << 20 => continue,
            None => buffer.len(),
        };
        look(&buffer[..whole], &mut line, pattern, &mut hits);
        buffer.drain(..whole);
    }
    Ok(hits)
}

fn look(text: &[u8], line: &mut u32, pattern: &Regex, hits: &mut Vec<Hit>) {
    let (mut at, mut counted) = (0, 0);
    while at < text.len()
        && let Some(found) = pattern.find_at(text, at)
    {
        let start = memrchr(b'\n', &text[..found.start()]).map_or(0, |i| i + 1);
        let end = memchr(b'\n', &text[start..]).map_or(text.len(), |i| start + i);
        *line += memchr_iter(b'\n', &text[counted..start]).count() as u32;
        counted = start;
        if let Some((text, spans)) = tidy(&text[start..end], pattern) {
            hits.push(Hit { line: *line, text, spans });
        }
        at = end + 1;
        if hits.len() >= MOST {
            break;
        }
    }
    *line += memchr_iter(b'\n', &text[counted..]).count() as u32;
}

/// Parts of a line, in bytes
type Spans = Box<[(u16, u16)]>;

/// Makes a line fit to be shown, and finds in it what was looked for. None if that isn't in it, because what was found
/// went over the end of the line.
fn tidy(line: &[u8], pattern: &Regex) -> Option<(Box<str>, Spans)> {
    let line = line.strip_suffix(b"\r").unwrap_or(line);
    let mut found = pattern.find_iter(line).filter(|m| !m.is_empty()).peekable();
    let first = found.peek()?.start();
    let blank = line.iter().take_while(|b| b.is_ascii_whitespace()).count().min(first);
    let mut from = if line.len() - blank > WIDTH { blank.max(first.saturating_sub(WIDTH / 5)) } else { blank };
    // Never in the middle of a letter
    while from > blank && from < line.len() && line[from] & 0xc0 == 0x80 {
        from += 1;
    }
    let to = line.len().min(from + WIDTH);
    let mut out = String::with_capacity(to - from + 6);
    let clean = |out: &mut String, part: &[u8]| {
        out.extend(String::from_utf8_lossy(part).chars().map(|c| if c.is_control() { ' ' } else { c }));
    };
    if from > blank {
        out.push('…');
    }
    let (mut at, mut spans) = (from, Vec::new());
    for m in found.take(50) {
        let (start, end) = (m.start().max(at), m.end().min(to));
        if start >= end {
            break;
        }
        clean(&mut out, &line[at..start]);
        let begin = out.len();
        clean(&mut out, &line[start..end]);
        spans.push((begin as u16, out.len() as u16));
        at = end;
    }
    clean(&mut out, &line[at..to]);
    if to < line.len() {
        out.push('…');
    }
    Some((out.into(), spans.into()))
}

/// Uses `rg` or `grep` right where the files are.
fn search_there(
    hub: &Hub,
    source: &Source,
    root: &Path,
    query: &Query,
    pattern: &Regex,
    shared: &Shared,
    wake: &(dyn Fn() + Send + Sync),
) -> io::Result<()> {
    let mut script = hub.script(source, &script(root, query))?;
    let fs = hub.fs(source, Lane::Browse)?;
    // The simplest greps don't know what isn't text.
    let last = std::cell::RefCell::new((Vec::new(), false));
    // Nor do they mark where a name ends, so the name has to be one that is there.
    let mut exists = |path: &[u8]| {
        if last.borrow().0 == path {
            return true;
        }
        let whole = root.join(crate::sftp::os_string(path));
        let Ok(start) = fs.read_range(&whole, 0, 8192) else { return false };
        *last.borrow_mut() = (path.to_vec(), memchr(0, &start).is_none());
        true
    };
    let mut record = Vec::new();
    loop {
        record.clear();
        // One line of a file can be very long.
        if script.by_ref().take(4 << 20).read_until(b'\n', &mut record)? == 0 {
            break;
        }
        if shared.stop.load(Relaxed) {
            return Ok(()); // Dropping the script ends it there.
        }
        let whole = record.strip_suffix(b"\n").unwrap_or(&record);
        if let Some((path, line, text)) = parse(whole, &mut exists)
            && memchr(0, text).is_none()
            && (memchr(0, &record).is_some() || last.borrow().1)
        {
            // It may understand a pattern a little differently. What it found is shown in any case.
            let (text, spans) = tidy(text, pattern).unwrap_or_else(|| {
                let start: String = String::from_utf8_lossy(text).chars().take(WIDTH).collect();
                (start.replace(char::is_control, " ").into(), Box::default())
            });
            let path = String::from_utf8_lossy(path.strip_prefix(b"./").unwrap_or(path)).into();
            shared.add(InFile { path, hits: vec![Hit { line, text, spans }] });
            wake();
        }
    }
    match script.finish()? {
        // 1 is that nothing was found, and more often than not some folder couldn't be read.
        (0 | 1 | 2 | 123, _) => Ok(()),
        (69, _) => Err(io::ErrorKind::Unsupported.into()),
        (_, said) => Err(io::Error::other(said.last().cloned().unwrap_or_else(|| "The search broke off".into()))),
    }
}

/// `path NUL line:text`, or `path:line:text` from the simplest of greps
fn parse<'a>(record: &'a [u8], exists: &mut dyn FnMut(&[u8]) -> bool) -> Option<(&'a [u8], u32, &'a [u8])> {
    let number = |b: &[u8]| std::str::from_utf8(b).ok()?.parse::<u32>().ok();
    if let Some(at) = memchr(0, record) {
        let rest = &record[at + 1..];
        let colon = memchr(b':', rest)?;
        return Some((&record[..at], number(&rest[..colon])?, &rest[colon + 1..]));
    }
    let colons: Vec<usize> = memchr_iter(b':', record).take(20).collect();
    let split = |w: &[usize]| Some((&record[..w[0]], number(&record[w[0] + 1..w[1]])?, &record[w[1] + 1..]));
    colons.windows(2).filter_map(split).find(|(path, ..)| exists(path))
}

fn script(root: &Path, query: &Query) -> String {
    let (yes, no) = query.names();
    let text = quote(&query.text);
    let kind = if query.regex { "-E" } else { "-F" };
    let case = if query.case { "" } else { "-i" };
    // ripgrep: understands patterns exactly as Yonder does, and knows .gitignore.
    let mut rg = format!(
        "rg --no-config --no-messages --null -nH --no-heading --color never --max-columns 100000 --no-require-git \
         -g '!.git' -g '!node_modules' {} {}",
        if query.regex { "" } else { "-F" },
        if query.case { "-s" } else { "-i" },
    );
    if query.hidden {
        rg += " --hidden";
    }
    for name in &yes {
        rg += &format!(" --iglob {}", quote(name));
    }
    for name in &no {
        rg += &format!(" --iglob {}", quote(&format!("!{name}")));
    }
    let mut find = String::from("find . \\( -name .git -o -name node_modules");
    if root.parent().is_none() {
        find += " -o -path ./proc -o -path ./sys -o -path ./dev";
    }
    if !query.hidden {
        find += " -o -name '.?*'";
    }
    find += " \\) -prune -o -type f";
    if !yes.is_empty() {
        let names: Vec<String> = yes.iter().map(|n| format!("-iname {}", quote(n))).collect();
        find += &format!(" \\( {} \\)", names.join(" -o "));
    }
    for name in &no {
        find += &format!(" ! -iname {}", quote(name));
    }
    format!(
        "cd {} || exit 1; if command -v rg >/dev/null 2>&1; then {rg} -e {text} .; exit; fi; \
         command -v grep >/dev/null 2>&1 && command -v xargs >/dev/null 2>&1 && command -v find >/dev/null 2>&1 || exit 69; \
         z=; if echo a | grep -I --null a >/dev/null 2>&1; then z='-I --null'; fi; \
         {find} -print0 2>/dev/null | xargs -0 grep $z -snH {kind} {case} -e {text}",
        quote(&root.to_string_lossy())
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn query(text: &str) -> Query {
        Query { text: text.into(), ..Default::default() }
    }

    type Line = (u32, String, Vec<(u16, u16)>);

    fn hits(text: &[u8], query: &Query) -> Vec<Line> {
        read(&mut &*text, &query.pattern().unwrap(), &mut Vec::new(), &AtomicBool::new(false))
            .unwrap()
            .into_iter()
            .map(|h| (h.line, h.text.to_string(), h.spans.to_vec()))
            .collect()
    }

    #[test]
    fn finds_lines() {
        let text = b"one\n  two Lamp and lamp\r\n\nl\xffamp\nlamp";
        assert_eq!(
            hits(text, &query("lamp")),
            [(2, "two Lamp and lamp".into(), vec![(4, 8), (13, 17)]), (5, "lamp".into(), vec![(0, 4)])]
        );
        let exact = Query { case: true, ..query("Lamp") };
        assert_eq!(hits(text, &exact).len(), 1);
        let regex = Query { regex: true, ..query("^o|p$") };
        assert_eq!(hits(b"one\nlamp\nx", &regex).iter().map(|h| h.0).collect::<Vec<_>>(), [1, 2]);
        // Something over the end of a line is in neither.
        assert_eq!(hits(b"a\nb\nc", &Query { regex: true, ..query("a\\sb") }), []);
        assert!(hits(b"lamp\0lamp", &query("lamp")).is_empty(), "not text");
        assert!(Query { regex: true, ..query("(") }.pattern().unwrap_err().contains("unclosed"));
        assert!(hits(b"a\nb", &Query { regex: true, ..query("x*") }).is_empty(), "nothing at all isn't a hit");
    }

    #[test]
    fn long_lines_and_long_files() {
        let mut text = vec![b'x'; 3000];
        text.extend_from_slice("ü".repeat(100).as_bytes());
        text.extend_from_slice(b"needle");
        text.extend_from_slice(&vec![b'y'; 3000]);
        let found = hits(&text, &query("needle"));
        let (_, line, spans) = &found[0];
        assert!(line.starts_with('…') && line.ends_with('…') && line.len() < 320);
        assert_eq!(&line[spans[0].0 as usize..spans[0].1 as usize], "needle");
        // Across the pieces it is read in
        let mut text = Vec::new();
        for i in 1..=100_000 {
            text.extend_from_slice(format!("line {i}{}\n", if i % 30_000 == 0 { " needle" } else { "" }).as_bytes());
        }
        let found = hits(&text, &query("needle"));
        assert_eq!(found.iter().map(|h| h.0).collect::<Vec<_>>(), [30_000, 60_000, 90_000]);
        assert_eq!(found[1].1, "line 60000 needle");
    }

    #[test]
    fn picks_files() {
        let wants = |files: &str, name: &str| {
            let q = Query { files: files.into(), ..query("x") };
            q.wants(&q.names(), name.as_bytes())
        };
        assert!(wants("", "a") && wants("rs", "a.RS") && wants(".rs,toml", "a.toml") && wants("*.rs", "a.rs"));
        assert!(wants("main.*", "main.rs") && wants("-*.lock", "a.rs"));
        assert!(!wants("rs", "a.toml") && !wants("*.rs -*test*", "my_test.rs") && !wants("-*.lock", "a.lock"));
    }

    #[test]
    fn reads_what_a_server_says() {
        let parse = |record: &'static [u8]| parse(record, &mut |path| path != b"./a");
        assert_eq!(parse(b"./a:b.rs\x0012:x: 3"), Some((&b"./a:b.rs"[..], 12, &b"x: 3"[..])));
        assert_eq!(parse(b"./a.rs:7:x: 3"), Some((&b"./a.rs"[..], 7, &b"x: 3"[..])));
        assert_eq!(parse(b"./a:3:b:7:x:9:"), Some((&b"./a:3:b"[..], 7, &b"x:9:"[..])));
        assert_eq!(parse(b"Binary file x matches"), None);
    }

    #[test]
    fn searches_a_tree() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        for (path, text) in [
            ("a.txt", "a lamp"),
            ("deep/b.txt", "no\nLAMP lamp"),
            (".hidden", "lamp"),
            ("ignored/c", "lamp"),
            (".gitignore", "ignored"),
            ("node_modules/d", "lamp"),
        ] {
            std::fs::create_dir_all(root.join(path).parent().unwrap()).unwrap();
            std::fs::write(root.join(path), text).unwrap();
        }
        let hub = Arc::new(Hub::new(Default::default(), Arc::new(|_| None)));
        for source in [Source::LOCAL, Source::Local { root: false }] {
            let place = Location::new(source, &root);
            let search = Search::start(&hub, place, query("lamp"), Arc::new(|| {})).unwrap();
            while !search.counts().done {
                std::thread::yield_now();
            }
            let paths = search.with(|f| f.iter().map(|f| f.path.to_string()).collect::<Vec<_>>());
            assert_eq!(paths, ["a.txt", "deep/b.txt"]);
        }
        // The same through a shell, as on a server. It doesn't know .gitignore if it has to use grep.
        #[cfg(unix)]
        {
            let shared = Shared::default();
            let q = Query { files: "txt".into(), ..query("lamp") };
            search_there(&hub, &Source::LOCAL, &root, &q, &q.pattern().unwrap(), &shared, &|| {}).unwrap();
            let mut files = shared.files.into_inner();
            files.sort_by(|a, b| a.path.cmp(&b.path));
            assert_eq!(files.len(), 2);
            assert_eq!((&*files[1].path, files[1].hits[0].line, files[1].hits[0].spans.len()), ("deep/b.txt", 2, 2));
        }
    }
}

//! Fingerprints of files' contents, made where the files are.

use crate::fs::{Fs, Ticker};
use crate::place::Source;
use crate::ssh::{Hub, Lane, quote};
use sha2::{Digest, Sha256};
use std::io::{self, BufRead, Read};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

pub type Hash = [u8; 32];

/// The start and the end of a large file tell most of them apart.
const ENDS: u64 = 16 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    /// Only its start and its end
    Ends,
    Whole,
}

/// Goes through files, given with their sizes, and tells the result for each. `each` is called from several threads.
pub fn hash(
    hub: &Hub,
    source: &Source,
    files: &[(PathBuf, u64)],
    part: Part,
    ticker: &Ticker,
    each: &(dyn Fn(usize, io::Result<Hash>) + Sync),
) -> io::Result<()> {
    let fs = hub.fs(source, Lane::Transfer)?;
    let mut left: Vec<usize> = (0..files.len()).collect();
    if source.is_remote() && hub.has_shell(source) {
        left = by_script(hub, source, files, part, ticker, each)?;
    }
    let next = AtomicUsize::new(0);
    let threads = fs.parallel().clamp(1, 8).min(left.len());
    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| {
                while let Some(&i) = left.get(next.fetch_add(1, Relaxed)) {
                    if ticker.check().is_err() {
                        return;
                    }
                    each(i, through_here(&*fs, &files[i], part, ticker));
                }
            });
        }
    });
    ticker.check()
}

fn through_here(fs: &dyn Fs, (path, size): &(PathBuf, u64), part: Part, ticker: &Ticker) -> io::Result<Hash> {
    let mut hasher = Sha256::new();
    if part == Part::Ends && *size > 2 * ENDS {
        hasher.update(fs.read_range(path, 0, ENDS as usize)?);
        hasher.update(fs.read_range(path, size - ENDS, ENDS as usize)?);
        return Ok(hasher.finalize().into());
    }
    let mut reader = fs.reader(path)?;
    let mut buffer = vec![0; 256 * 1024];
    loop {
        match reader.read(&mut buffer) {
            Ok(0) => return Ok(hasher.finalize().into()),
            Ok(n) => {
                hasher.update(&buffer[..n]);
                ticker.add(n as u64)?;
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
}

/// Lets the server do it. Gives back those that are left, if it has no program for this.
fn by_script(
    hub: &Hub,
    source: &Source,
    files: &[(PathBuf, u64)],
    part: Part,
    ticker: &Ticker,
    each: &(dyn Fn(usize, io::Result<Hash>) + Sync),
) -> io::Result<Vec<usize>> {
    const HEAD: &str = "if command -v sha256sum >/dev/null 2>&1; then h() { sha256sum; }; \
        elif command -v shasum >/dev/null 2>&1; then h() { shasum -a 256; }; else exit 69; fi; \
        f() { [ -r \"$1\" ] && [ -f \"$1\" ] || { echo -; return; }; h <\"$1\"; }; \
        e() { [ -r \"$1\" ] && [ -f \"$1\" ] || { echo -; return; }; { head -c 16384 \"$1\"; tail -c 16384 \"$1\"; } | h; }; ";
    let mut at = 0;
    while at < files.len() {
        ticker.check()?;
        let start = at;
        let mut script = HEAD.to_string();
        while at < files.len() && at - start < 500 && script.len() < crate::script::LONGEST * 2 / 5 {
            let (path, size) = &files[at];
            let how = if part == Part::Ends && *size > 2 * ENDS { "e" } else { "f" };
            script += &format!("{how} {}; ", quote(&path.to_string_lossy()));
            at += 1;
        }
        let mut running = hub.script(source, &script)?;
        let mut line = String::new();
        for (i, (_, size)) in files.iter().enumerate().take(at).skip(start) {
            line.clear();
            if running.by_ref().take(4096).read_line(&mut line)? == 0 {
                return match running.finish()? {
                    (69, _) => Ok((i..files.len()).collect()),
                    (_, said) => Err(io::Error::other(said.last().cloned().unwrap_or("It broke off".into()))),
                };
            }
            each(i, parse(&line).ok_or_else(|| io::Error::new(io::ErrorKind::PermissionDenied, "It can't be read")));
            ticker.add(if part == Part::Whole { *size } else { 0 })?;
        }
        running.finish()?;
    }
    Ok(Vec::new())
}

fn parse(line: &str) -> Option<Hash> {
    // GNU's puts a backslash before the line if the name is odd. Here it has no name, but who knows.
    let text = line.trim_start_matches('\\').get(..64)?;
    let mut hash = [0; 32];
    for (i, byte) in hash.iter_mut().enumerate() {
        *byte = u8::from_str_radix(text.get(i * 2..i * 2 + 2)?, 16).ok()?;
    }
    Some(hash)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use parking_lot::Mutex;
    use std::sync::Arc;

    #[test]
    fn the_same_everywhere() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let mut files = Vec::new();
        for (name, size) in [("a", 0), ("it's $b", 5), ("c", 40_000), ("d", 32_768), ("e", 1_000_000)] {
            let data: Vec<u8> = (0..size).map(|i| (i % 251) as u8).collect();
            std::fs::write(root.join(name), data).unwrap();
            files.push((root.join(name), size as u64));
        }
        files.push((root.join("missing"), 3));
        let hub = Hub::new(Default::default(), Arc::new(|_| None));
        for part in [Part::Ends, Part::Whole] {
            let (here, there) = (Mutex::new(vec![None; 6]), Mutex::new(vec![None; 6]));
            let ticker = Ticker::default();
            hash(&hub, &Source::LOCAL, &files, part, &ticker, &|i, h| here.lock()[i] = h.ok()).unwrap();
            assert!(here.lock()[..5].iter().all(Option::is_some) && here.lock()[5].is_none());
            #[cfg(unix)]
            {
                let set = |i: usize, h: io::Result<Hash>| there.lock()[i] = h.ok();
                assert!(by_script(&hub, &Source::LOCAL, &files, part, &ticker, &set).unwrap().is_empty());
                assert_eq!(*here.lock(), *there.lock(), "{part:?}");
            }
            let _ = there;
        }
    }
}

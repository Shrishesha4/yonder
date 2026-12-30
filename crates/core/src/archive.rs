//! Packing and unpacking `.zip`, `.tar` and `.tar.gz`, here and on servers.
//!
//! What is in an archive comes from strangers. Everything is unpacked into a new folder of its own first, no name may lead
//! out of it, and links are made last, so that nothing can be written through one. It gets its real name only when all of
//! it is there.
//!
//! On a server, its own `tar`, `unzip` and `zip` do the work if they are there, so that nothing has to travel. Otherwise the
//! contents pass through here.

use crate::entry::Kind;
use crate::fs::{Fs, Meta, Sink, Ticker};
use crate::ops::{Progress, copy_name, delete, part_name};
use crate::place::{Location, Source, join};
use crate::preview::Far;
use crate::ssh::{Hub, Lane, quote};
use std::collections::{HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering::Relaxed;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Format {
    Zip,
    TarGz,
    Tar,
}

impl Format {
    pub const ALL: [Format; 3] = [Format::Zip, Format::TarGz, Format::Tar];

    pub fn ending(self) -> &'static str {
        match self {
            Format::Zip => ".zip",
            Format::TarGz => ".tar.gz",
            Format::Tar => ".tar",
        }
    }
}

/// How to unpack a file, going by its name
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Packed {
    Ours(Format),
    /// Only the system's own `tar` may know it.
    Other,
}

/// The name without the ending, and what the ending means
fn packed(name: &str) -> Option<(&str, Packed)> {
    use Packed::*;
    const ENDINGS: [(&str, Packed); 14] = [
        (".tar.gz", Ours(Format::TarGz)),
        (".tgz", Ours(Format::TarGz)),
        (".tar", Ours(Format::Tar)),
        (".zip", Ours(Format::Zip)),
        (".jar", Ours(Format::Zip)),
        (".cbz", Ours(Format::Zip)),
        (".tar.bz2", Other),
        (".tbz2", Other),
        (".tar.xz", Other),
        (".txz", Other),
        (".tar.zst", Other),
        (".7z", Other),
        (".rar", Other),
        (".tar.lz", Other),
    ];
    let lower = name.to_ascii_lowercase();
    let (ending, kind) = ENDINGS.iter().find(|(e, _)| lower.ends_with(e) && lower.len() > e.len())?;
    Some((&name[..name.len() - ending.len()], *kind))
}

pub fn is_archive(name: &str) -> bool {
    packed(name).is_some()
}

fn bad(text: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, text.to_string())
}

fn broken<E: std::fmt::Display>(e: E) -> io::Error {
    let text = e.to_string();
    if text.to_lowercase().contains("password") {
        return bad("This archive needs a password, which Yonder can't use yet");
    }
    bad(&format!("The archive is damaged or of a kind Yonder doesn't know: {text}"))
}

/// Unpacks an archive into a folder, and gives what was made there: the one thing in it, or a folder with all of it.
pub fn extract(hub: &Hub, item: &Location, into: &Location, progress: &Progress) -> io::Result<Location> {
    hub.locks.check(&into.source)?;
    let (from, to) = (hub.fs(&item.source, Lane::Transfer)?, hub.fs(&into.source, Lane::Transfer)?);
    let into_dir = to.resolve(&into.path);
    let name = item.path.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let (stem, kind) = packed(&name).ok_or_else(|| bad("Yonder can't unpack this kind of file"))?;
    let meta = from.stat(&item.path, true)?;
    progress.total_bytes.fetch_add(meta.size, Relaxed);
    *progress.current.lock() = name.clone();

    let room = join(to.source(), &into_dir, &part_name());
    to.make_dir(&room)?;
    let there = item.source == into.source && item.source.is_remote();
    let result = (|| {
        if there || kind == Packed::Other {
            match by_program(hub, item, &room, kind, progress) {
                Err(e) if e.kind() == io::ErrorKind::Unsupported && kind != Packed::Other => {
                    // A half-finished try must not get in the way.
                    delete(&*to, &room, &Progress::default())?;
                    to.make_dir(&room)?;
                }
                other => return other,
            }
        }
        through_here(&*from, &item.path, &meta, &*to, &room, kind, progress)
    })();
    let made = result.and_then(|()| settle(&*to, &room, &into_dir, stem));
    if made.is_err() {
        let _ = delete(&*to, &room, &Progress::default());
    }
    let made = made?;
    if item.source == Source::LOCAL && into.source == Source::LOCAL {
        keep_mark(&item.path, &made);
    }
    Ok(Location::new(into.source.clone(), made))
}

/// Gives what was unpacked its real name.
fn settle(fs: &dyn Fs, room: &Path, into: &Path, stem: &str) -> io::Result<PathBuf> {
    let listing = fs.list(room)?;
    let (from, name, dir) = match listing.len() {
        0 => return Err(bad("The archive is empty")),
        1 => (
            join(fs.source(), room, listing.name(0)),
            listing.name(0).to_os_string(),
            listing.entries[0].kind == Kind::Dir,
        ),
        _ => (room.to_path_buf(), OsString::from(stem), true),
    };
    let mut target = join(fs.source(), into, &name);
    for n in 1..10_000 {
        match fs.rename(&from, &target, false) {
            Ok(()) => {
                if listing.len() == 1 {
                    fs.remove_dir(room)?;
                } else if !fs.source().is_storage() {
                    let _ = fs.set_mode(&target, 0o755);
                }
                return Ok(target);
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                target = join(fs.source(), into, &copy_name(&name, n, dir));
            }
            Err(e) => return Err(e),
        }
    }
    Err(io::ErrorKind::AlreadyExists.into())
}

/// macOS marks what came from the internet and asks before it runs it. What was in such an archive needs that mark too.
fn keep_mark(archive: &Path, made: &Path) {
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::ffi::OsStrExt;
        const NAME: &std::ffi::CStr = c"com.apple.quarantine";
        let raw = |p: &Path| std::ffi::CString::new(p.as_os_str().as_bytes()).ok();
        let Some(from) = raw(archive) else { return };
        let mut mark = [0u8; 256];
        // SAFETY: all pointers are valid for the lengths given, and the names end with a zero.
        let n = unsafe { libc::getxattr(from.as_ptr(), NAME.as_ptr(), mark.as_mut_ptr().cast(), mark.len(), 0, 0) };
        let Ok(n) = usize::try_from(n) else { return };
        let set = |path: &Path| {
            if let Some(path) = raw(path) {
                // SAFETY: as above
                unsafe {
                    libc::setxattr(path.as_ptr(), NAME.as_ptr(), mark.as_ptr().cast(), n, 0, libc::XATTR_NOFOLLOW)
                };
            }
        };
        set(made);
        let visit = |dir: &Path, l: &crate::entry::Listing| (0..l.len()).for_each(|i| set(&dir.join(l.name(i))));
        crate::walk::walk(&crate::local::Local, made, &Default::default(), &|_, _, _| true, &visit, &|_, _| {});
    }
    #[cfg(not(target_os = "macos"))]
    let _ = (archive, made);
}

/// Runs the programs where the archive is.
fn by_program(hub: &Hub, item: &Location, room: &Path, kind: Packed, progress: &Progress) -> io::Result<()> {
    let (archive, dir) = (quote(&item.path.to_string_lossy()), quote(&room.to_string_lossy()));
    let unknown = "This kind of archive can't be unpacked there";
    // Nobody gets the owners or the special permissions that somebody wrote into an archive.
    let script = match kind {
        Packed::Ours(Format::Zip) => {
            format!("command -v unzip >/dev/null 2>&1 || exit 69; umask 022; exec unzip -o {archive} -d {dir}")
        }
        _ => format!(
            "command -v tar >/dev/null 2>&1 || exit 69; umask 022; tar --no-same-owner --no-same-permissions -xvf {archive} -C {dir}"
        ),
    };
    if !hub.has_shell(&item.source) {
        return Err(io::Error::new(io::ErrorKind::Unsupported, unknown));
    }
    progress.counting.store(true, Relaxed);
    let result = follow(hub, &item.source, &script, progress).map_err(|e| match e.kind() {
        io::ErrorKind::InvalidData if kind == Packed::Other => {
            io::Error::new(io::ErrorKind::Unsupported, format!("{unknown}: {e}"))
        }
        _ => e,
    });
    progress.counting.store(false, Relaxed);
    result
}

/// Runs a packing program and shows the names it prints.
fn follow(hub: &Hub, source: &Source, script: &str, progress: &Progress) -> io::Result<()> {
    let mut running = hub.script(source, script)?;
    let mut line = Vec::new();
    loop {
        line.clear();
        if running.by_ref().take(8192).read_until(b'\n', &mut line)? == 0 {
            break;
        }
        progress.ticker.check()?;
        let text = String::from_utf8_lossy(&line);
        let name =
            text.trim().trim_start_matches("inflating: ").trim_start_matches("x ").trim_start_matches("adding: ");
        progress.files.fetch_add(1, Relaxed);
        *progress.current.lock() = name.rsplit('/').find(|n| !n.is_empty()).unwrap_or(name).to_string();
    }
    match running.finish()? {
        (0, _) => Ok(()),
        (69 | 127, _) => Err(io::ErrorKind::Unsupported.into()),
        (_, said) => Err(broken(said.last().map_or("it can't be read", |s| s))),
    }
}

// ---- Unpacking here

fn through_here(
    from: &dyn Fs,
    path: &Path,
    meta: &Meta,
    to: &dyn Fs,
    room: &Path,
    kind: Packed,
    progress: &Progress,
) -> io::Result<()> {
    let mut out = Unpacker {
        to,
        room,
        progress,
        dirs: HashMap::new(),
        files: HashSet::new(),
        links: Vec::new(),
        copies: Vec::new(),
        buffer: vec![0; 256 * 1024],
    };
    match kind {
        Packed::Ours(Format::Zip) if *from.source() == Source::LOCAL => {
            unzip(BufReader::with_capacity(128 * 1024, std::fs::File::open(path)?), &mut out)?
        }
        Packed::Ours(Format::Zip) => {
            unzip(Far { fs: from, path, size: meta.size, at: 0, part: (0, Vec::new()) }, &mut out)?
        }
        Packed::Ours(kind) => {
            let counted = Counted { inner: from.reader(path)?, ticker: &progress.ticker };
            let reader: Box<dyn Read> = match kind {
                Format::TarGz => Box::new(flate2::read::MultiGzDecoder::new(counted)),
                _ => Box::new(counted),
            };
            untar(reader, &mut out)?
        }
        Packed::Other => return Err(io::ErrorKind::Unsupported.into()),
    }
    out.finish()
}

struct Unpacker<'a> {
    to: &'a dyn Fs,
    room: &'a Path,
    progress: &'a Progress,
    /// Folders that were made, with what they get at the end
    dirs: HashMap<PathBuf, Option<(u32, i64)>>,
    files: HashSet<PathBuf>,
    links: Vec<(PathBuf, PathBuf)>,
    copies: Vec<(PathBuf, PathBuf)>,
    buffer: Vec<u8>,
}

/// The parts of a name in an archive. None if it is only the folder itself, an error if it leads anywhere else.
fn inside(name: &[u8]) -> io::Result<Option<Vec<OsString>>> {
    let outside = || bad("This archive tries to write outside of its folder, so nothing was unpacked");
    let mut parts = Vec::new();
    for part in name.split(|&b| b == b'/') {
        match part {
            b"" | b"." => {}
            b".." => return Err(outside()),
            part if part.contains(&0) || (cfg!(windows) && part.iter().any(|b| b"\\:".contains(b))) => {
                return Err(outside());
            }
            part => parts.push(crate::sftp::os_string(part)),
        }
    }
    Ok((!parts.is_empty()).then_some(parts))
}

impl Unpacker<'_> {
    fn path(&self, parts: &[OsString]) -> PathBuf {
        parts.iter().fold(self.room.to_path_buf(), |p, part| join(self.to.source(), &p, part))
    }

    /// Makes the folders above a file, or a folder itself.
    fn dir(&mut self, parts: &[OsString]) -> io::Result<()> {
        for n in 1..=parts.len() {
            let path = self.path(&parts[..n]);
            if self.dirs.contains_key(&path) {
                continue;
            }
            match self.to.make_dir(&path) {
                // A disk that takes `A` and `a` for the same
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists && self.to.stat(&path, false)?.kind == Kind::Dir => {
                }
                other => other?,
            }
            self.dirs.insert(path, None);
        }
        Ok(())
    }

    fn add_dir(&mut self, parts: &[OsString], mode: u32, modified: i64) -> io::Result<()> {
        self.dir(parts)?;
        self.dirs.insert(self.path(parts), Some((mode, modified)));
        Ok(())
    }

    fn add_file(&mut self, parts: &[OsString], mode: u32, modified: i64, from: &mut dyn Read) -> io::Result<()> {
        self.progress.ticker.check()?;
        // `._name` beside `name` holds what the Mac knows about it, unless it is a file that is just called that.
        let mut start = Vec::new();
        if parts.last().is_some_and(|n| n.as_encoded_bytes().starts_with(b"._")) {
            from.take(4).read_to_end(&mut start).map_err(broken)?;
            if start == [0, 5, 0x16, 7] {
                return Ok(());
            }
        }
        let from = &mut io::Read::chain(&*start, from);
        self.dir(&parts[..parts.len() - 1])?;
        let mut path = self.path(parts);
        *self.progress.current.lock() = parts.last().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let mode = (mode & 0o777) | 0o600;
        if self.files.contains(&path) {
            // The later one counts, as with every other program.
            self.to.remove_file(&path)?;
        }
        let mut writer = match self.to.writer(&path, mode) {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                path = crate::ops::free_name(self.to, &path, false)?;
                self.to.writer(&path, mode)?
            }
            other => other?,
        };
        loop {
            let n = match from.read(&mut self.buffer) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) if crate::fs::is_stopped(&e) || e.kind() == io::ErrorKind::ConnectionAborted => return Err(e),
                Err(e) => return Err(broken(e)),
            };
            writer.write(&self.buffer[..n])?;
            self.progress.ticker.check()?;
        }
        writer.finish()?;
        if modified > 0 {
            self.to.set_modified(&path, modified)?;
        }
        self.files.insert(path);
        self.progress.files.fetch_add(1, Relaxed);
        Ok(())
    }

    fn finish(self) -> io::Result<()> {
        // Every file is in its place, so from here on nothing can be written through a link.
        for (path, original) in &self.copies {
            if !self.files.contains(original) {
                continue; // It leads to something the archive doesn't have.
            }
            match self.to.copy_file(original, path, &Ticker::default()) {
                Some(result) => result?,
                None => {
                    let mode = self.to.stat(original, false)?.mode;
                    let mut writer = self.to.writer(path, mode)?;
                    let mut reader = self.to.reader(original)?;
                    let mut buffer = vec![0; 256 * 1024];
                    loop {
                        match reader.read(&mut buffer)? {
                            0 => break,
                            n => writer.write(&buffer[..n])?,
                        }
                    }
                    writer.finish()?;
                }
            }
        }
        for (path, target) in &self.links {
            self.to.make_link(target, path)?;
        }
        let mut dirs: Vec<_> = self.dirs.iter().filter_map(|(p, m)| Some((p, (*m)?))).collect();
        dirs.sort_by_key(|(p, _)| std::cmp::Reverse(p.as_os_str().len()));
        for (path, (mode, modified)) in dirs {
            self.to.set_mode(path, (mode & 0o777) | 0o700)?;
            if modified > 0 {
                self.to.set_modified(path, modified)?;
            }
        }
        Ok(())
    }
}

fn unzip<R: Read + io::Seek>(reader: R, out: &mut Unpacker) -> io::Result<()> {
    let mut archive = zip::ZipArchive::new(reader).map_err(broken)?;
    if let Some(size) = archive.decompressed_size()
        && let Ok(space) = out.to.space(out.room)
        && size > space.free as u128
    {
        let size = crate::text::size(size.min(u64::MAX as u128) as u64);
        return Err(io::Error::new(
            io::ErrorKind::StorageFull,
            format!("There is no room for the {size} in this archive"),
        ));
    }
    out.progress.total_files.fetch_add(archive.len() as u64, Relaxed);
    for i in 0..archive.len() {
        out.progress.ticker.check()?;
        let mut file = archive.by_index(i).map_err(broken)?;
        // Old programs on Windows write the wrong slash.
        let name = file.name().map(|n| n.replace('\\', "/")).map_err(broken)?;
        let parts = inside(name.as_bytes())?;
        out.progress.ticker.bytes.fetch_add(file.compressed_size(), Relaxed);
        // Leftovers of the Mac's own metadata
        let Some(parts) = parts.filter(|p| p[0] != "__MACOSX") else { continue };
        let mode = file.unix_mode();
        let modified = file.last_modified().and_then(|d| {
            let date = jiff::civil::date(d.year() as i16, d.month() as i8, d.day() as i8);
            let time = date.at(d.hour() as i8, d.minute() as i8, d.second().min(59) as i8, 0);
            Some(time.to_zoned_datetime(jiff::tz::TimeZone::system()).ok()?.timestamp().as_second())
        });
        let modified = modified.unwrap_or(0);
        if file.is_dir() || name.ends_with('/') {
            out.add_dir(&parts, mode.unwrap_or(0o755), modified)?;
        } else if file.is_symlink() {
            let mut target = String::new();
            file.by_ref().take(4096).read_to_string(&mut target)?;
            out.dir(&parts[..parts.len() - 1])?;
            out.links.push((out.path(&parts), target.into()));
        } else {
            out.add_file(&parts, mode.unwrap_or(0o644), modified, &mut file)?;
        }
    }
    Ok(())
}

/// Counts what is read from the archive itself.
struct Counted<'a> {
    inner: Box<dyn Read + Send>,
    ticker: &'a Ticker,
}

impl Read for Counted<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buffer)?;
        self.ticker.add(n as u64)?;
        Ok(n)
    }
}

fn untar(reader: Box<dyn Read + '_>, out: &mut Unpacker) -> io::Result<()> {
    let mut archive = tar::Archive::new(BufReader::with_capacity(256 * 1024, reader));
    let mut any = false;
    for entry in archive.entries().map_err(broken)? {
        let mut entry = entry.map_err(|e| if crate::fs::is_stopped(&e) { e } else { broken(e) })?;
        any = true;
        let Some(parts) = inside(&entry.path_bytes())? else { continue };
        let (mode, modified) = (entry.header().mode().unwrap_or(0o644), entry.header().mtime().unwrap_or(0) as i64);
        let target = entry.link_name_bytes().map(|n| n.into_owned());
        use tar::EntryType::*;
        match entry.header().entry_type() {
            Directory => out.add_dir(&parts, mode, modified)?,
            Regular | Continuous => out.add_file(&parts, mode, modified, &mut entry)?,
            Symlink => {
                let target = target
                    .filter(|t| !t.is_empty() && !t.contains(&0))
                    .ok_or_else(|| broken("a link leads nowhere"))?;
                out.dir(&parts[..parts.len() - 1])?;
                out.links.push((out.path(&parts), crate::sftp::os_string(&target).into()));
            }
            Link => {
                let original = inside(&target.unwrap_or_default())?.ok_or_else(|| broken("a link leads nowhere"))?;
                out.dir(&parts[..parts.len() - 1])?;
                out.copies.push((out.path(&parts), out.path(&original)));
            }
            GNUSparse => {
                return Err(bad("This archive holds files with holes, which only the system's own tar can unpack"));
            }
            // Devices and the like
            _ => {}
        }
    }
    if any { Ok(()) } else { Err(broken("there is nothing in it")) }
}

/// How many are in an archive, whether that is all of them, and the first ones with their sizes
type Peek = (usize, bool, Vec<(String, u64)>);

/// The first names in a `.tar` or `.tar.gz`, for the preview. Reads only its start.
pub fn peek(fs: &dyn Fs, path: &Path, size: u64) -> io::Result<Option<Peek>> {
    const START: u64 = 4 << 20;
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let Some((_, Packed::Ours(kind))) = packed(&name) else { return Ok(None) };
    let start = io::Cursor::new(fs.read_range(path, 0, START.min(size) as usize)?);
    let reader: Box<dyn Read> = match kind {
        Format::TarGz => Box::new(flate2::read::MultiGzDecoder::new(start)),
        Format::Tar => Box::new(start),
        Format::Zip => return Ok(None),
    };
    // A small file can unpack into an endless one.
    let mut archive = tar::Archive::new(reader.take(256 << 20));
    let (mut items, mut first, mut whole) = (0, Vec::new(), size <= START);
    for entry in archive.entries()? {
        let Ok(entry) = entry else {
            whole = false;
            break;
        };
        items += 1;
        if first.len() < 200 {
            let name = crate::sftp::os_string(&entry.path_bytes());
            first.push((crate::text::show(&name), entry.size()));
        }
    }
    Ok((items > 0).then_some((items, whole, first)))
}

// ---- Packing

/// Packs files and folders, which all are in one folder, into a new archive in `into`.
pub fn compress(
    hub: &Hub,
    items: &[Location],
    into: &Location,
    name: &str,
    format: Format,
    progress: &Progress,
) -> io::Result<Location> {
    hub.locks.check(&into.source)?;
    let first = items.first().ok_or(io::ErrorKind::InvalidInput)?;
    let base = first.path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    if items.iter().any(|i| i.source != first.source || i.path.parent() != Some(base)) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "Only things from one folder can go into an archive"));
    }
    let (from, to) = (hub.fs(&first.source, Lane::Transfer)?, hub.fs(&into.source, Lane::Transfer)?);
    let into_dir = to.resolve(&into.path);
    let part = join(to.source(), &into_dir, &part_name());
    let names: Vec<&OsStr> = items.iter().filter_map(|i| i.path.file_name()).collect();

    let there = first.source == into.source && first.source.is_remote();
    let mut result = Err(io::ErrorKind::Unsupported.into());
    if there && hub.has_shell(&first.source) {
        result = pack_there(hub, &first.source, base, &names, &part, format, progress);
        if result.is_err() {
            let _ = to.remove_file(&part);
        }
    }
    if matches!(&result, Err(e) if e.kind() == io::ErrorKind::Unsupported) {
        progress.files.store(0, Relaxed);
        result = pack_here(&*from, base, &names, &*to, &part, format, progress);
    }
    let made = result.and_then(|()| {
        let whole = OsString::from(format!("{name}{}", format.ending()));
        let mut target = join(to.source(), &into_dir, &whole);
        for n in 1..10_000 {
            match to.rename(&part, &target, false) {
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                    target = join(to.source(), &into_dir, &copy_name(&whole, n, false))
                }
                other => return other.map(|()| target),
            }
        }
        Err(io::ErrorKind::AlreadyExists.into())
    });
    if made.is_err() {
        let _ = to.remove_file(&part);
    }
    Ok(Location::new(into.source.clone(), made?))
}

fn pack_there(
    hub: &Hub,
    source: &Source,
    base: &Path,
    names: &[&OsStr],
    part: &Path,
    format: Format,
    progress: &Progress,
) -> io::Result<()> {
    // A name must not look like an option.
    let name = |n: &&OsStr| match n.to_string_lossy() {
        n if n.starts_with(['-', '@']) => quote(&format!("./{n}")),
        n => quote(&n),
    };
    let names: Vec<String> = names.iter().map(name).collect();
    let (names, part) = (names.join(" "), quote(&part.to_string_lossy()));
    let run = match format {
        Format::Zip => format!("command -v zip >/dev/null 2>&1 || exit 69; exec zip -r -y {part} {names}"),
        Format::Tar => format!("exec tar -cvf {part} {names}"),
        Format::TarGz => format!("exec tar -czvf {part} {names}"),
    };
    let script = format!("export COPYFILE_DISABLE=1; cd {} || exit 1; {run}", quote(&base.to_string_lossy()));
    if script.len() > crate::script::LONGEST / 2 {
        return Err(io::ErrorKind::Unsupported.into());
    }
    progress.counting.store(true, Relaxed);
    let result = follow(hub, source, &script, progress);
    progress.counting.store(false, Relaxed);
    result
}

/// Writes into a file wherever it is, and counts.
struct Out(Box<dyn Sink>);

impl Write for Out {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.0.write(data).map(|()| data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

struct Found {
    path: PathBuf,
    /// Below the common folder, with `/` between its parts
    name: String,
    meta: Meta,
}

fn pack_here(
    from: &dyn Fs,
    base: &Path,
    names: &[&OsStr],
    to: &dyn Fs,
    part: &Path,
    format: Format,
    progress: &Progress,
) -> io::Result<()> {
    // Everything that goes in, folders before what is in them
    let mut all = Vec::new();
    let mut todo: Vec<Found> = Vec::new();
    for name in names.iter().rev() {
        let path = join(from.source(), base, name);
        let meta = from.stat(&path, false)?;
        todo.push(Found { path, name: name.to_string_lossy().into_owned(), meta });
    }
    while let Some(found) = todo.pop() {
        progress.ticker.check()?;
        match found.meta.kind {
            Kind::Dir => {
                let listing = from.list(&found.path)?;
                let mut order: Vec<usize> = (0..listing.len()).collect();
                order.sort_by(|&a, &b| listing.name_bytes(b).cmp(listing.name_bytes(a)));
                for i in order {
                    let e = &listing.entries[i];
                    let meta =
                        Meta { kind: e.kind, size: e.size, modified: e.modified, mode: e.mode, uid: e.uid, gid: e.gid };
                    let path = join(from.source(), &found.path, listing.name(i));
                    // The archive that is just being made
                    if path != part {
                        let name = format!("{}/{}", found.name, listing.name(i).to_string_lossy());
                        todo.push(Found { path, name, meta });
                    }
                }
            }
            Kind::File => _ = progress.total_bytes.fetch_add(found.meta.size, Relaxed),
            Kind::Link => {}
            Kind::Other => continue,
        }
        progress.total_files.fetch_add(1, Relaxed);
        all.push(found);
    }
    let out = io::BufWriter::with_capacity(256 * 1024, Out(to.writer(part, 0o644)?));
    let out = match format {
        Format::Zip => write_zip(from, &all, out, progress)?,
        Format::Tar => write_tar(from, &all, out, progress)?,
        Format::TarGz => {
            let out = write_tar(from, &all, flate2::write::GzEncoder::new(out, flate2::Compression::new(6)), progress)?;
            out.finish()?
        }
    };
    out.into_inner().map_err(|e| e.into_error())?.0.finish()
}

/// Gives exactly as many bytes as a file had when the list was made, because that number is written down before them.
struct Exactly<'a> {
    inner: Box<dyn Read + Send>,
    left: u64,
    ticker: &'a Ticker,
}

impl Read for Exactly<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let most = (buffer.len() as u64).min(self.left) as usize;
        if most == 0 {
            return Ok(0);
        }
        let n = self.inner.read(&mut buffer[..most])?;
        if n == 0 {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "A file became shorter while it was packed"));
        }
        self.left -= n as u64;
        self.ticker.add(n as u64)?;
        Ok(n)
    }
}

fn exactly<'a>(from: &dyn Fs, found: &Found, progress: &'a Progress) -> io::Result<Exactly<'a>> {
    *progress.current.lock() = found.name.rsplit('/').next().unwrap_or_default().to_string();
    Ok(Exactly { inner: from.reader(&found.path)?, left: found.meta.size, ticker: &progress.ticker })
}

fn mode_of(meta: &Meta) -> u32 {
    match (meta.mode & 0o777, meta.kind) {
        (0, Kind::Dir) => 0o755,
        (0, _) => 0o644,
        (mode, _) => mode,
    }
}

fn write_tar<W: Write>(from: &dyn Fs, all: &[Found], out: W, progress: &Progress) -> io::Result<W> {
    let mut tar = tar::Builder::new(out);
    for found in all {
        let mut header = tar::Header::new_gnu();
        header.set_mode(mode_of(&found.meta));
        header.set_mtime(found.meta.modified.max(0) as u64);
        header.set_size(0);
        match found.meta.kind {
            Kind::Dir => {
                header.set_entry_type(tar::EntryType::Directory);
                tar.append_data(&mut header, format!("{}/", found.name), io::empty())?;
            }
            Kind::Link => {
                header.set_entry_type(tar::EntryType::Symlink);
                tar.append_link(&mut header, &found.name, from.read_link(&found.path)?)?;
            }
            _ => {
                header.set_size(found.meta.size);
                tar.append_data(&mut header, &found.name, exactly(from, found, progress)?)?;
            }
        }
        progress.files.fetch_add(1, Relaxed);
    }
    tar.into_inner()
}

fn write_zip<W: Write>(from: &dyn Fs, all: &[Found], out: W, progress: &Progress) -> io::Result<W> {
    use zip::write::SimpleFileOptions;
    let mut zip = zip::ZipWriter::new_stream(out);
    for found in all {
        let date = jiff::Timestamp::from_second(found.meta.modified).ok().and_then(|t| {
            let t = jiff::tz::TimeZone::system().to_datetime(t);
            let year = u16::try_from(t.year()).ok()?;
            let part = |n: i8| n as u8;
            zip::DateTime::from_date_and_time(
                year,
                part(t.month()),
                part(t.day()),
                part(t.hour()),
                part(t.minute()),
                part(t.second()),
            )
            .ok()
        });
        let mut options = SimpleFileOptions::default()
            .unix_permissions(mode_of(&found.meta))
            .large_file(found.meta.size > 3 << 30)
            .compression_method(zip::CompressionMethod::Deflated);
        if let Some(date) = date {
            options = options.last_modified_time(date);
        }
        match found.meta.kind {
            Kind::Dir => zip.add_directory(&*found.name, options).map_err(io::Error::from)?,
            Kind::Link => {
                let target = from.read_link(&found.path)?;
                zip.add_symlink(&*found.name, target.to_string_lossy(), options).map_err(io::Error::from)?;
            }
            _ => {
                // What is packed already only costs time.
                if matches!(
                    crate::entry::class_of(found.name.as_bytes()),
                    crate::entry::Class::Archive | crate::entry::Class::Video
                ) {
                    options = options.compression_method(zip::CompressionMethod::Stored);
                }
                zip.start_file(&*found.name, options).map_err(io::Error::from)?;
                io::copy(&mut BufReader::with_capacity(256 * 1024, exactly(from, found, progress)?), &mut zip)?;
            }
        }
        progress.files.fetch_add(1, Relaxed);
    }
    Ok(zip.finish().map_err(io::Error::from)?.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::local::Local;

    struct Room {
        _dir: tempfile::TempDir,
        root: PathBuf,
        hub: Hub,
    }

    impl Room {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path().canonicalize().unwrap();
            Self { _dir: dir, root, hub: Hub::new(Default::default(), std::sync::Arc::new(|_| None)) }
        }

        fn at(&self, path: &str) -> PathBuf {
            self.root.join(path)
        }

        fn unpack(&self, name: &str) -> io::Result<PathBuf> {
            let into = Location::local(self.at("out"));
            let _ = std::fs::create_dir(&into.path);
            let result = extract(&self.hub, &Location::local(self.at(name)), &into, &Progress::default());
            let left = std::fs::read_dir(&into.path).unwrap().flatten();
            assert!(
                left.into_iter().all(|e| !e.file_name().to_string_lossy().contains(".part")),
                "nothing is left over"
            );
            result.map(|l| l.path)
        }
    }

    #[test]
    fn there_and_back() {
        let room = Room::new();
        for (path, text) in [("in/a.txt", "one"), ("in/deep/er/ü b", "two"), ("in/-x", "three"), ("in/empty", "")] {
            std::fs::create_dir_all(room.at(path).parent().unwrap()).unwrap();
            std::fs::write(room.at(path), text).unwrap();
        }
        let long = format!("in/{}/{}", "n".repeat(120), "m".repeat(120));
        std::fs::create_dir_all(room.at(&long)).unwrap();
        std::fs::write(room.at(&long).join("file"), "long").unwrap();
        std::fs::create_dir(room.at("in/nothing")).unwrap();
        Local.make_link(Path::new("deep/er"), &room.at("in/link")).unwrap();
        Local.set_mode(&room.at("in/a.txt"), 0o755).unwrap();
        Local.set_modified(&room.at("in/a.txt"), 1_700_000_000).unwrap();
        Local.set_modified(&room.at("in/deep"), 1_600_000_000).unwrap();
        let into = Location::local(&room.root);
        for format in Format::ALL {
            let progress = Progress::default();
            let made =
                compress(&room.hub, &[Location::local(room.at("in"))], &into, "pack", format, &progress).unwrap();
            assert_eq!(made.path, room.at(&format!("pack{}", format.ending())));
            assert_eq!(progress.ticker.bytes.load(Relaxed), progress.total_bytes.load(Relaxed));
            let out = room.unpack(&format!("pack{}", format.ending())).unwrap();
            assert_eq!(out, room.at("out/in"), "the one folder in it, without another around it");
            for path in ["a.txt", "deep/er/ü b", "-x", "empty"] {
                assert_eq!(std::fs::read(out.join(path)).unwrap(), std::fs::read(room.at("in").join(path)).unwrap());
            }
            assert_eq!(std::fs::read(out.join(&long[3..]).join("file")).unwrap(), b"long");
            assert!(out.join("nothing").is_dir());
            assert_eq!(std::fs::read_link(out.join("link")).unwrap(), Path::new("deep/er"));
            let (a, deep) =
                (Local.stat(&out.join("a.txt"), false).unwrap(), Local.stat(&out.join("deep"), false).unwrap());
            assert_eq!((a.mode, a.modified, deep.modified), (0o755, 1_700_000_000, 1_600_000_000), "{format:?}");
            std::fs::remove_dir_all(&out).unwrap();
        }
        // Several things, a name that is taken, and what the system's own programs make of it
        let items = [Location::local(room.at("in/a.txt")), Location::local(room.at("in/-x"))];
        for (n, name) in ["two.zip", "two copy.zip"].iter().enumerate() {
            let made = compress(&room.hub, &items, &into, "two", Format::Zip, &Progress::default()).unwrap();
            assert_eq!(made.path, room.at(name));
            assert_eq!(room.unpack(name).unwrap(), room.at("out").join(name.trim_end_matches(".zip")), "{n}");
        }
        if let Some(unzip) = crate::programs::find("unzip") {
            assert!(std::process::Command::new(unzip).arg("-tq").arg(room.at("pack.zip")).status().unwrap().success());
        }
    }

    fn tar_with(names: &[(&str, tar::EntryType, &str)]) -> Vec<u8> {
        let mut out = tar::Builder::new(Vec::new());
        for (name, kind, target) in names {
            let mut header = tar::Header::new_gnu();
            header.set_entry_type(*kind);
            header.set_mode(0o4777);
            header.set_size(if *kind == tar::EntryType::Regular { 4 } else { 0 });
            // Past the library's own checks
            header.as_old_mut().name[..name.len()].copy_from_slice(name.as_bytes());
            header.as_old_mut().linkname[..target.len()].copy_from_slice(target.as_bytes());
            header.set_cksum();
            out.append(&header, if *kind == tar::EntryType::Regular { &b"evil"[..] } else { b"" }).unwrap();
        }
        out.into_inner().unwrap()
    }

    #[test]
    fn hostile_archives_stay_inside() {
        use tar::EntryType::*;
        let room = Room::new();
        for (n, name) in ["../out-of", "a/../../out-of", "..", "a/.."].iter().enumerate() {
            let file = format!("{n}.tar");
            std::fs::write(room.at(&file), tar_with(&[("fine", Regular, ""), (name, Regular, "")])).unwrap();
            assert!(room.unpack(&file).unwrap_err().to_string().contains("outside"), "{name}");
        }
        assert!(!room.at("out-of").exists() && std::fs::read_dir(room.at("out")).unwrap().count() == 0);
        // An absolute name lands inside. A link never becomes a way out, whatever the order.
        let target = room.at("target");
        std::fs::create_dir(&target).unwrap();
        let target = target.to_string_lossy();
        std::fs::write(
            room.at("link.tar"),
            tar_with(&[("/abs", Regular, ""), ("door", Symlink, &target), ("door/evil", Regular, "")]),
        )
        .unwrap();
        assert!(room.unpack("link.tar").is_err());
        assert_eq!(std::fs::read_dir(room.at("target")).unwrap().count(), 0);
        std::fs::write(
            room.at("ok.tar"),
            tar_with(&[("/abs", Regular, ""), ("same", Link, "abs"), ("gone", Link, "none")]),
        )
        .unwrap();
        let out = room.unpack("ok.tar").unwrap();
        assert_eq!(std::fs::read(out.join("abs")).unwrap(), b"evil");
        assert_eq!(std::fs::read(out.join("same")).unwrap(), b"evil");
        assert_eq!(Local.stat(&out.join("abs"), false).unwrap().mode & 0o7000, 0, "no special permissions");
        // Damaged ones
        std::fs::write(room.at("x.zip"), "not a zip").unwrap();
        std::fs::write(room.at("x.tar.gz"), "not one either").unwrap();
        for name in ["x.zip", "x.tar.gz"] {
            assert!(room.unpack(name).unwrap_err().to_string().contains("damaged"), "{name}");
        }
        let packed = std::fs::read(room.at("ok.tar")).unwrap();
        std::fs::write(room.at("cut.tar"), &packed[..700]).unwrap();
        assert!(room.unpack("cut.tar").is_err());
    }

    #[test]
    fn names_of_archives() {
        assert_eq!(packed("a.b.TAR.GZ"), Some(("a.b", Packed::Ours(Format::TarGz))));
        assert_eq!(packed("a.7z"), Some(("a", Packed::Other)));
        assert!(!is_archive("zip") && !is_archive(".zip") && !is_archive("a.gz") && is_archive("a.tgz"));
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn other_kinds_and_marks() {
        let room = Room::new();
        std::fs::create_dir(room.at("in")).unwrap();
        std::fs::write(room.at("in/a"), "one").unwrap();
        let run = |program: &str, args: &[&str]| {
            assert!(std::process::Command::new(program).current_dir(&room.root).args(args).status().unwrap().success());
        };
        run("tar", &["-cJf", "a.tar.xz", "in"]);
        assert_eq!(std::fs::read(room.unpack("a.tar.xz").unwrap().join("a")).unwrap(), b"one");
        std::fs::write(room.at("b.7z"), "nonsense").unwrap();
        assert!(room.unpack("b.7z").is_err());
        run("tar", &["-cf", "c.tar", "in"]);
        run("xattr", &["-w", "com.apple.quarantine", "0083;0;Test;", "c.tar"]);
        let made = room.unpack("c.tar").unwrap();
        let out = std::process::Command::new("xattr").arg(made.join("a")).output().unwrap();
        assert!(String::from_utf8_lossy(&out.stdout).contains("quarantine"), "{made:?} {out:?}");
    }
}

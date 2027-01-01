//! Files on this computer.

use crate::entry::{BROKEN, Kind, Listing, TO_DIR};
use crate::fs::{Fs, Meta, Sink, Space, Ticker};
use crate::place::Source;
use std::fs::{self, File};
use std::io::{self, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub struct Local;

/// Whether reading it would first download it.
pub fn is_only_in_the_cloud(meta: &std::fs::Metadata) -> bool {
    #[cfg(target_os = "macos")]
    return std::os::macos::fs::MetadataExt::st_flags(meta) & 0x4000_0000 != 0; // SF_DATALESS
    #[cfg(windows)]
    return std::os::windows::fs::MetadataExt::file_attributes(meta) & 0x0040_0000 != 0; // RECALL_ON_DATA_ACCESS
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        let _ = meta;
        false
    }
}

fn seconds(time: io::Result<SystemTime>) -> i64 {
    match time {
        Ok(t) => match t.duration_since(UNIX_EPOCH) {
            Ok(d) => d.as_secs() as i64,
            Err(e) => -(e.duration().as_secs() as i64),
        },
        Err(_) => 0,
    }
}

fn kind_of(t: fs::FileType) -> Kind {
    if t.is_symlink() {
        Kind::Link
    } else if t.is_dir() {
        Kind::Dir
    } else if t.is_file() {
        Kind::File
    } else {
        Kind::Other
    }
}

fn meta_of(m: &fs::Metadata) -> Meta {
    #[cfg(unix)]
    let (mode, uid, gid) = {
        use std::os::unix::fs::MetadataExt;
        (m.mode() & 0o7777, m.uid(), m.gid())
    };
    #[cfg(not(unix))]
    let (mode, uid, gid) = (if m.permissions().readonly() { 0o444 } else { 0o644 }, u32::MAX, u32::MAX);
    Meta { kind: kind_of(m.file_type()), size: m.len(), modified: seconds(m.modified()), mode, uid, gid }
}

/// Looks up what each link points to, so that links to folders open like folders.
fn follow_links(dir: &Path, listing: &mut Listing) {
    for i in 0..listing.len() {
        if listing.entries[i].kind != Kind::Link {
            continue;
        }
        let target = fs::metadata(dir.join(listing.name(i)));
        let entry = &mut listing.entries[i];
        match target {
            Ok(m) if m.is_dir() => entry.flags |= TO_DIR,
            Ok(m) => entry.size = m.len(),
            Err(_) => entry.flags |= BROKEN,
        }
    }
}

/// Works everywhere, with one question to the system per file.
fn list_portable(dir: &Path) -> io::Result<Listing> {
    use rayon::prelude::*;
    let entries: Vec<fs::DirEntry> = fs::read_dir(dir)?.filter_map(Result::ok).collect();
    let read = |e: &fs::DirEntry| e.metadata().ok();
    let metas: Vec<Option<fs::Metadata>> =
        if entries.len() > 512 { entries.par_iter().map(read).collect() } else { entries.iter().map(read).collect() };
    let mut listing = Listing::with_capacity(entries.len());
    for (e, m) in entries.iter().zip(metas) {
        let name = e.file_name();
        match m {
            Some(m) => {
                let meta = meta_of(&m);
                let size = if meta.kind == Kind::Dir { 0 } else { meta.size };
                let entry = listing.push(&name, meta.kind, size, meta.modified);
                (entry.mode, entry.uid, entry.gid) = (meta.mode, meta.uid, meta.gid);
                #[cfg(windows)]
                {
                    use std::os::windows::fs::MetadataExt;
                    if m.file_attributes() & 0x2 != 0 {
                        entry.flags |= crate::entry::HIDDEN;
                    }
                }
            }
            // Deleted between the two questions, or not readable: still show that it's there.
            None => {
                listing.push(&name, e.file_type().map_or(Kind::Other, kind_of), 0, 0);
            }
        }
    }
    Ok(listing)
}

/// macOS hands out names and details of hundreds of files at once, which is several times faster.
#[cfg(target_os = "macos")]
mod bulk {
    use super::*;
    use crate::entry::{CLOUD, HIDDEN};
    use std::ffi::OsStr;
    use std::os::fd::AsRawFd;
    use std::os::unix::ffi::OsStrExt;

    #[repr(C, align(8))]
    struct Buffer([u8; 128 * 1024]);

    const RETURNED: u32 = libc::ATTR_CMN_RETURNED_ATTRS;
    const FAILED: u32 = 0x2000_0000; // ATTR_CMN_ERROR
    const DATALESS: u32 = 0x4000_0000; // SF_DATALESS

    struct Reader<'a> {
        data: &'a [u8],
        at: usize,
    }

    impl Reader<'_> {
        fn u32(&mut self) -> Option<u32> {
            let v = self.data.get(self.at..self.at + 4)?;
            self.at += 4;
            Some(u32::from_ne_bytes(v.try_into().unwrap()))
        }

        fn i64(&mut self) -> Option<i64> {
            let v = self.data.get(self.at..self.at + 8)?;
            self.at += 8;
            Some(i64::from_ne_bytes(v.try_into().unwrap()))
        }
    }

    pub fn list(dir: &Path) -> io::Result<Option<Listing>> {
        let folder = File::open(dir)?;
        let mut wanted: libc::attrlist = unsafe { std::mem::zeroed() };
        wanted.bitmapcount = libc::ATTR_BIT_MAP_COUNT;
        wanted.commonattr = RETURNED
            | FAILED
            | libc::ATTR_CMN_NAME
            | libc::ATTR_CMN_OBJTYPE
            | libc::ATTR_CMN_MODTIME
            | libc::ATTR_CMN_OWNERID
            | libc::ATTR_CMN_GRPID
            | libc::ATTR_CMN_ACCESSMASK
            | libc::ATTR_CMN_FLAGS;
        wanted.fileattr = libc::ATTR_FILE_DATALENGTH;

        let mut buffer = Box::new(Buffer([0; 128 * 1024]));
        let mut listing = Listing::with_capacity(64);
        loop {
            let n = unsafe {
                libc::getattrlistbulk(
                    folder.as_raw_fd(),
                    (&raw mut wanted).cast(),
                    buffer.0.as_mut_ptr().cast(),
                    buffer.0.len(),
                    0,
                )
            };
            if n < 0 {
                let error = io::Error::last_os_error();
                return match error.raw_os_error() {
                    Some(libc::EINTR) => continue,
                    // Some network drives don't offer this.
                    Some(libc::ENOTSUP | libc::EINVAL) if listing.is_empty() => Ok(None),
                    _ => Err(error),
                };
            }
            if n == 0 {
                return Ok(Some(listing));
            }
            let mut at = 0;
            for _ in 0..n {
                let length = u32::from_ne_bytes(buffer.0[at..at + 4].try_into().unwrap()) as usize;
                if length < 4 || at + length > buffer.0.len() {
                    return Ok(None);
                }
                if read(&buffer.0[at..at + length], &mut listing).is_none() {
                    return Ok(None);
                }
                at += length;
            }
        }
    }

    /// The answers follow each other in a fixed order. Those the system left out take no space.
    fn read(record: &[u8], listing: &mut Listing) -> Option<()> {
        let mut r = Reader { data: record, at: 4 };
        let has = r.u32()?;
        r.at += 8; // Volume and folder answers, which weren't asked for
        let has_file = r.u32()?;
        r.at += 4;
        if has & FAILED != 0 {
            r.u32()?;
        }
        let mut name: &[u8] = b"";
        if has & libc::ATTR_CMN_NAME != 0 {
            let start = r.at;
            let offset = r.u32()? as i32 as isize;
            let length = r.u32()? as usize;
            let from = start.checked_add_signed(offset)?;
            name = record.get(from..from + length.checked_sub(1)?)?;
        }
        let kind = match has & libc::ATTR_CMN_OBJTYPE != 0 {
            true => match r.u32()? {
                1 => Kind::File,
                2 => Kind::Dir,
                5 => Kind::Link,
                _ => Kind::Other,
            },
            false => Kind::Other,
        };
        let mut modified = 0;
        if has & libc::ATTR_CMN_MODTIME != 0 {
            modified = r.i64()?;
            r.i64()?;
        }
        let uid = if has & libc::ATTR_CMN_OWNERID != 0 { r.u32()? } else { u32::MAX };
        let gid = if has & libc::ATTR_CMN_GRPID != 0 { r.u32()? } else { u32::MAX };
        let mode = if has & libc::ATTR_CMN_ACCESSMASK != 0 { r.u32()? } else { 0 };
        let flags = if has & libc::ATTR_CMN_FLAGS != 0 { r.u32()? } else { 0 };
        let size = if has_file & libc::ATTR_FILE_DATALENGTH != 0 { r.i64()? as u64 } else { 0 };
        if name.is_empty() {
            return Some(());
        }
        let entry = listing.push(OsStr::from_bytes(name), kind, size, modified);
        (entry.mode, entry.uid, entry.gid) = (mode & 0o7777, uid, gid);
        if flags & libc::UF_HIDDEN != 0 {
            entry.flags |= HIDDEN;
        }
        if flags & DATALESS != 0 {
            entry.flags |= CLOUD;
        }
        Some(())
    }
}

struct FileSink(BufWriter<File>);

impl Sink for FileSink {
    fn write(&mut self, data: &[u8]) -> io::Result<()> {
        self.0.write_all(data)
    }

    fn finish(self: Box<Self>) -> io::Result<()> {
        self.0.into_inner().map(drop).map_err(|e| e.into_error())
    }
}

impl Fs for Local {
    fn source(&self) -> &Source {
        &Source::LOCAL
    }

    fn home(&self) -> PathBuf {
        crate::config::home()
    }

    fn list(&self, dir: &Path) -> io::Result<Listing> {
        #[cfg(target_os = "macos")]
        let mut listing = match bulk::list(dir)? {
            Some(listing) => listing,
            None => list_portable(dir)?,
        };
        #[cfg(not(target_os = "macos"))]
        let mut listing = list_portable(dir)?;
        follow_links(dir, &mut listing);
        Ok(listing)
    }

    fn stat(&self, path: &Path, follow: bool) -> io::Result<Meta> {
        let m = if follow { fs::metadata(path)? } else { fs::symlink_metadata(path)? };
        Ok(meta_of(&m))
    }

    fn read_link(&self, path: &Path) -> io::Result<PathBuf> {
        fs::read_link(path)
    }

    fn canonical(&self, path: &Path) -> io::Result<PathBuf> {
        fs::canonicalize(path)
    }

    #[cfg(unix)]
    #[allow(clippy::unnecessary_cast)] // The sizes differ between systems.
    fn space(&self, path: &Path) -> io::Result<Space> {
        let path = c_path(path)?;
        let mut s: libc::statvfs = unsafe { std::mem::zeroed() };
        if unsafe { libc::statvfs(path.as_ptr(), &mut s) } != 0 {
            return Err(io::Error::last_os_error());
        }
        let unit = s.f_frsize as u64;
        Ok(Space { total: s.f_blocks as u64 * unit, free: s.f_bavail as u64 * unit })
    }

    #[cfg(windows)]
    fn space(&self, path: &Path) -> io::Result<Space> {
        let path = wide(path);
        let (mut free, mut total) = (0u64, 0u64);
        let ok = unsafe {
            windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW(
                path.as_ptr(),
                &mut free,
                &mut total,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 { Err(io::Error::last_os_error()) } else { Ok(Space { total, free }) }
    }

    fn read_range(&self, path: &Path, at: u64, len: usize) -> io::Result<Vec<u8>> {
        use std::io::{Seek, SeekFrom};
        let mut file = File::open(path)?;
        if at > 0 {
            file.seek(SeekFrom::Start(at))?;
        }
        let mut data = Vec::new();
        file.take(len as u64).read_to_end(&mut data)?;
        Ok(data)
    }

    fn reader_at(&self, path: &Path, at: u64) -> io::Result<Box<dyn Read + Send>> {
        use std::io::{Seek, SeekFrom};
        let mut file = File::open(path)?;
        if at > 0 {
            file.seek(SeekFrom::Start(at))?;
        }
        Ok(Box::new(file))
    }

    fn make_dir(&self, path: &Path) -> io::Result<()> {
        fs::create_dir(path)
    }

    fn writer(&self, path: &Path, mode: u32) -> io::Result<Box<dyn Sink>> {
        let mut options = File::options();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, mode);
        #[cfg(not(unix))]
        let _ = mode;
        Ok(Box::new(FileSink(BufWriter::with_capacity(256 * 1024, options.open(path)?))))
    }

    fn overwrite(&self, path: &Path) -> io::Result<Box<dyn Sink>> {
        let file = File::options().write(true).truncate(true).open(path)?;
        Ok(Box::new(FileSink(BufWriter::with_capacity(256 * 1024, file))))
    }

    fn append(&self, path: &Path, at: u64) -> io::Result<Box<dyn Sink>> {
        use std::io::{Seek, SeekFrom};
        let mut file = File::options().write(true).open(path)?;
        file.set_len(at)?;
        file.seek(SeekFrom::Start(at))?;
        Ok(Box::new(FileSink(BufWriter::with_capacity(256 * 1024, file))))
    }

    fn make_link(&self, target: &Path, link: &Path) -> io::Result<()> {
        #[cfg(unix)]
        return std::os::unix::fs::symlink(target, link);
        #[cfg(windows)]
        if link.parent().is_some_and(|p| p.join(target).is_dir()) {
            std::os::windows::fs::symlink_dir(target, link)
        } else {
            std::os::windows::fs::symlink_file(target, link)
        }
    }

    fn rename(&self, from: &Path, to: &Path, replace: bool) -> io::Result<()> {
        if replace {
            return fs::rename(from, to);
        }
        match rename_new(from, to) {
            // Only the case changes, on a disk that doesn't tell `a` from `A`: it's the same file, so nothing is lost.
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists && only_case_differs(from, to) => fs::rename(from, to),
            other => other,
        }
    }

    fn remove_file(&self, path: &Path) -> io::Result<()> {
        #[cfg(windows)]
        if fs::symlink_metadata(path).is_ok_and(|m| m.is_dir()) {
            return fs::remove_dir(path); // A link to a folder
        }
        fs::remove_file(path)
    }

    fn remove_dir(&self, path: &Path) -> io::Result<()> {
        fs::remove_dir(path)
    }

    fn set_mode(&self, path: &Path, mode: u32) -> io::Result<()> {
        #[cfg(unix)]
        return fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(mode));
        #[cfg(not(unix))]
        {
            let _ = (path, mode);
            Ok(())
        }
    }

    fn set_modified(&self, path: &Path, modified: i64) -> io::Result<()> {
        let time = match modified >= 0 {
            true => UNIX_EPOCH + Duration::from_secs(modified as u64),
            false => UNIX_EPOCH - Duration::from_secs(modified.unsigned_abs()),
        };
        // Also works for folders and for files without write permission.
        #[cfg(unix)]
        {
            let _ = time;
            let path = c_path(path)?;
            let t = libc::timespec { tv_sec: modified as _, tv_nsec: 0 };
            let times = [t, t];
            match unsafe { libc::utimensat(libc::AT_FDCWD, path.as_ptr(), times.as_ptr(), libc::AT_SYMLINK_NOFOLLOW) } {
                0 => Ok(()),
                _ => Err(io::Error::last_os_error()),
            }
        }
        #[cfg(not(unix))]
        File::options().write(true).open(path)?.set_modified(time)
    }

    fn copy_file(&self, from: &Path, to: &Path, ticker: &Ticker) -> Option<io::Result<()>> {
        Some(copy(from, to, ticker))
    }

    #[cfg(unix)]
    fn owner(&self, uid: u32, gid: u32) -> (String, String) {
        use std::ffi::CStr;
        let mut buffer = vec![0i8 as libc::c_char; 4096];
        let user = unsafe {
            let mut record: libc::passwd = std::mem::zeroed();
            let mut found = std::ptr::null_mut();
            libc::getpwuid_r(uid, &mut record, buffer.as_mut_ptr(), buffer.len(), &mut found);
            (!found.is_null()).then(|| CStr::from_ptr(record.pw_name).to_string_lossy().into_owned())
        };
        let group = unsafe {
            let mut record: libc::group = std::mem::zeroed();
            let mut found = std::ptr::null_mut();
            libc::getgrgid_r(gid, &mut record, buffer.as_mut_ptr(), buffer.len(), &mut found);
            (!found.is_null()).then(|| CStr::from_ptr(record.gr_name).to_string_lossy().into_owned())
        };
        (user.unwrap_or_else(|| uid.to_string()), group.unwrap_or_else(|| gid.to_string()))
    }
}

#[cfg(unix)]
fn c_path(path: &Path) -> io::Result<std::ffi::CString> {
    use std::os::unix::ffi::OsStrExt;
    std::ffi::CString::new(path.as_os_str().as_bytes()).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))
}

#[cfg(windows)]
fn wide(path: &Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    path.as_os_str().encode_wide().chain([0]).collect()
}

fn only_case_differs(from: &Path, to: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        from.parent() == to.parent()
            && from.to_string_lossy().to_lowercase() == to.to_string_lossy().to_lowercase()
            && match (fs::symlink_metadata(from), fs::symlink_metadata(to)) {
                (Ok(a), Ok(b)) => (a.dev(), a.ino()) == (b.dev(), b.ino()),
                _ => false,
            }
    }
    #[cfg(not(unix))]
    {
        from.parent() == to.parent() && from.to_string_lossy().to_lowercase() == to.to_string_lossy().to_lowercase()
    }
}

/// Renames in one step that fails if `to` exists, so another program can't slip a file in between.
#[cfg(target_os = "macos")]
fn rename_new(from: &Path, to: &Path) -> io::Result<()> {
    let (a, b) = (c_path(from)?, c_path(to)?);
    if unsafe { libc::renamex_np(a.as_ptr(), b.as_ptr(), libc::RENAME_EXCL) } == 0 {
        return Ok(());
    }
    let error = io::Error::last_os_error();
    if error.raw_os_error() == Some(libc::ENOTSUP) { rename_checked(from, to) } else { Err(error) }
}

#[cfg(target_os = "linux")]
fn rename_new(from: &Path, to: &Path) -> io::Result<()> {
    let (a, b) = (c_path(from)?, c_path(to)?);
    let at = libc::AT_FDCWD;
    let done = unsafe { libc::syscall(libc::SYS_renameat2, at, a.as_ptr(), at, b.as_ptr(), libc::RENAME_NOREPLACE) };
    if done == 0 {
        return Ok(());
    }
    let error = io::Error::last_os_error();
    match error.raw_os_error() {
        Some(libc::ENOSYS | libc::EINVAL) => rename_checked(from, to),
        _ => Err(error),
    }
}

#[cfg(windows)]
fn rename_new(from: &Path, to: &Path) -> io::Result<()> {
    let (a, b) = (wide(from), wide(to));
    // Without MOVEFILE_REPLACE_EXISTING
    match unsafe { windows_sys::Win32::Storage::FileSystem::MoveFileExW(a.as_ptr(), b.as_ptr(), 0) } {
        0 => Err(io::Error::last_os_error()),
        _ => Ok(()),
    }
}

#[cfg(all(unix, not(target_os = "macos"), not(target_os = "linux")))]
use rename_checked as rename_new;

/// For disks that can't do it in one step.
#[cfg(unix)]
fn rename_checked(from: &Path, to: &Path) -> io::Result<()> {
    if fs::symlink_metadata(to).is_ok() {
        return Err(io::ErrorKind::AlreadyExists.into());
    }
    fs::rename(from, to)
}

/// Clones on APFS, which takes no time or space, and otherwise copies the data with everything attached to it.
#[cfg(target_os = "macos")]
fn copy(from: &Path, to: &Path, ticker: &Ticker) -> io::Result<()> {
    use std::ffi::{c_char, c_int, c_void};
    use std::sync::atomic::Ordering::Relaxed;

    struct Seen<'a> {
        ticker: &'a Ticker,
        bytes: u64,
    }

    extern "C" fn progress(
        what: c_int,
        stage: c_int,
        state: libc::copyfile_state_t,
        _: *const c_char,
        _: *const c_char,
        context: *mut c_void,
    ) -> c_int {
        const COPY_DATA: c_int = 4;
        const PROGRESS: c_int = 4;
        const COPIED: u32 = 8;
        // SAFETY: `context` is the `Seen` below, which outlives the call, and only this thread uses it.
        let seen = unsafe { &mut *context.cast::<Seen>() };
        if what == COPY_DATA && stage == PROGRESS {
            let mut done: libc::off_t = 0;
            unsafe { libc::copyfile_state_get(state, COPIED, (&raw mut done).cast()) };
            let done = done.max(0) as u64;
            seen.ticker.bytes.fetch_add(done.saturating_sub(seen.bytes), Relaxed);
            seen.bytes = done;
        }
        if seen.ticker.stop.load(Relaxed) { 2 } else { 0 }
    }

    ticker.check()?;
    let (a, b) = (c_path(from)?, c_path(to)?);
    let size = fs::symlink_metadata(from)?.len();
    let mut seen = Seen { ticker, bytes: 0 };
    let result = unsafe {
        let state = libc::copyfile_state_alloc();
        let callback = progress as extern "C" fn(_, _, _, _, _, _) -> _;
        libc::copyfile_state_set(state, 6, callback as *const c_void);
        libc::copyfile_state_set(state, 7, (&raw mut seen).cast());
        let done = libc::copyfile(a.as_ptr(), b.as_ptr(), state, libc::COPYFILE_CLONE | libc::COPYFILE_NOFOLLOW);
        let error = io::Error::last_os_error();
        libc::copyfile_state_free(state);
        if done == 0 { Ok(()) } else { Err(error) }
    };
    if let Err(e) = result {
        ticker.check()?;
        return Err(e);
    }
    ticker.bytes.fetch_add(size.saturating_sub(seen.bytes), Relaxed);
    Ok(())
}

/// Shares the data on disks that can, and otherwise copies it inside the kernel.
#[cfg(target_os = "linux")]
fn copy(from: &Path, to: &Path, ticker: &Ticker) -> io::Result<()> {
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    const FICLONE: libc::c_ulong = 0x4004_9409;

    let mut source = File::open(from)?;
    let meta = source.metadata()?;
    let mode = meta.permissions().mode() & 0o7777;
    let mut target = File::options().write(true).create_new(true).mode(mode & 0o777).open(to)?;
    let size = meta.len();
    if unsafe { libc::ioctl(target.as_raw_fd(), FICLONE as _, source.as_raw_fd()) } == 0 {
        ticker.add(size)?;
    } else {
        let mut done = 0u64;
        loop {
            let n = unsafe {
                libc::copy_file_range(
                    source.as_raw_fd(),
                    std::ptr::null_mut(),
                    target.as_raw_fd(),
                    std::ptr::null_mut(),
                    16 << 20,
                    0,
                )
            };
            match n {
                0 if done > 0 || size == 0 => break,
                // Some files, such as those in /proc, only answer to plain reads.
                ..=0 => {
                    let mut buffer = vec![0; 256 * 1024];
                    loop {
                        let n = source.read(&mut buffer)?;
                        if n == 0 {
                            break;
                        }
                        target.write_all(&buffer[..n])?;
                        ticker.add(n as u64)?;
                    }
                    break;
                }
                n => {
                    done += n as u64;
                    ticker.add(n as u64)?;
                }
            }
        }
    }
    target.set_permissions(fs::Permissions::from_mode(mode))?;
    if let Ok(time) = meta.modified() {
        target.set_modified(time)?;
    }
    Ok(())
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn copy(from: &Path, to: &Path, ticker: &Ticker) -> io::Result<()> {
    ticker.check()?;
    if fs::symlink_metadata(to).is_ok() {
        return Err(io::ErrorKind::AlreadyExists.into());
    }
    ticker.add(fs::copy(from, to)?)
}

/// Moves a file to the trash. Tells where it went, if the system says, so that it can be brought back.
pub fn trash(path: &Path) -> io::Result<Option<PathBuf>> {
    match crate::config::replaced_home() {
        Some(home) => trash_of_tests(path, &home).map(Some),
        None => system_trash(path),
    }
}

/// With another home folder, the real trash is none of our business.
fn trash_of_tests(path: &Path, home: &Path) -> io::Result<PathBuf> {
    let trash = home.join(".Trash");
    fs::create_dir_all(&trash)?;
    let name = path.file_name().ok_or(io::ErrorKind::InvalidInput)?.to_string_lossy();
    let free = (0..)
        .map(|n| trash.join(if n == 0 { name.to_string() } else { format!("{name} {n}") }))
        .find(|p| fs::symlink_metadata(p).is_err());
    let to = free.expect("one is free");
    fs::rename(path, &to)?;
    Ok(to)
}

#[cfg(target_os = "macos")]
fn system_trash(path: &Path) -> io::Result<Option<PathBuf>> {
    use objc2::rc::Retained;
    use objc2_foundation::{NSFileManager, NSURL};
    objc2::rc::autoreleasepool(|_| {
        let url = NSURL::from_file_path(path).ok_or(io::ErrorKind::InvalidInput)?;
        let mut went: Option<Retained<NSURL>> = None;
        NSFileManager::defaultManager().trashItemAtURL_resultingItemURL_error(&url, Some(&mut went)).map_err(|e| {
            match e.code() {
                // NSFileReadNoPermissionError and NSFileWriteNoPermissionError
                257 | 513 => io::Error::from_raw_os_error(libc::EACCES),
                _ => io::Error::other(e.localizedDescription().to_string()),
            }
        })?;
        Ok(went.and_then(|u| u.to_file_path()))
    })
}

#[cfg(not(target_os = "macos"))]
fn system_trash(path: &Path) -> io::Result<Option<PathBuf>> {
    trash::delete(path).map_err(|e| match e {
        #[cfg(unix)]
        trash::Error::FileSystem { source, .. } => source,
        e => io::Error::other(e),
    })?;
    Ok(None)
}

/// Whether copies between these two places take no room, because both share what is in them until one is changed
pub fn copies_are_free(from: &Path, into: &Path) -> bool {
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::ffi::OsStrExt;
        let disk = |path: &Path| {
            let name = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
            let mut info: libc::statfs = unsafe { std::mem::zeroed() };
            // SAFETY: the name ends with a zero, and the system fills in the structure it is given.
            (unsafe { libc::statfs(name.as_ptr(), &mut info) } == 0).then_some((info.f_mntonname, info.f_fstypename))
        };
        let same = disk(from).zip(disk(into)).filter(|(a, b)| a.0 == b.0);
        same.is_some_and(|(a, _)| a.1[..5] == b"apfs\0".map(|b| b as libc::c_char))
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (from, into);
        false
    }
}

/// Whether a folder is kept the same in a cloud, such as iCloud Drive. Moving something out of it may fetch all of it
/// first.
pub fn is_synced(path: &Path) -> bool {
    #[cfg(target_os = "macos")]
    for dir in path.ancestors().take_while(|d| d.parent().is_some()) {
        use std::os::unix::ffi::OsStrExt;
        let Ok(name) = std::ffi::CString::new(dir.as_os_str().as_bytes()) else { return true };
        let mut names = [0u8; 8192];
        // SAFETY: the name ends with a zero, and the system writes no more than there is room for.
        let n = unsafe { libc::listxattr(name.as_ptr(), names.as_mut_ptr().cast(), names.len(), libc::XATTR_NOFOLLOW) };
        let names = names[..n.max(0) as usize].split(|b| *b == 0);
        if names
            .into_iter()
            .any(|n| n.starts_with(b"com.apple.file-provider") || n.starts_with(b"com.apple.fileprovider"))
            || dir.ends_with("Library/Mobile Documents")
            || dir.ends_with("Library/CloudStorage")
        {
            return true;
        }
    }
    let _ = path;
    false
}

pub struct Volume {
    pub name: String,
    pub path: PathBuf,
    pub ejectable: bool,
}

/// Whether a disk is really there, and meant to be seen. The recovery system, for one, isn't.
#[cfg(target_os = "macos")]
fn is_mounted(path: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let Ok(name) = std::ffi::CString::new(path.as_os_str().as_bytes()) else { return false };
    let mut info: libc::statfs = unsafe { std::mem::zeroed() };
    // SAFETY: the name ends with a zero, and the system fills in the structure it is given.
    if unsafe { libc::statfs(name.as_ptr(), &mut info) } != 0 {
        return false;
    }
    let at = info.f_mntonname.map(|c| c as u8);
    let at = at.split(|c| *c == 0).next().unwrap_or_default();
    at == path.as_os_str().as_bytes() && info.f_flags & libc::MNT_DONTBROWSE as u32 == 0
}

/// Disks to show in the sidebar.
pub fn volumes() -> Vec<Volume> {
    let mut found = Vec::new();
    #[cfg(target_os = "macos")]
    if let Ok(entries) = fs::read_dir("/Volumes") {
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            // The startup disk is a link to `/`.
            let startup = e.file_type().is_ok_and(|t| t.is_symlink());
            if startup {
                found.insert(0, Volume { name, path: "/".into(), ejectable: false });
            } else if !name.starts_with('.') && is_mounted(&e.path()) {
                found.push(Volume { name, path: e.path(), ejectable: true });
            }
        }
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        found.push(Volume { name: "File system".into(), path: "/".into(), ejectable: false });
        for line in fs::read_to_string("/proc/self/mounts").unwrap_or_default().lines() {
            let Some(path) = line.split(' ').nth(1) else { continue };
            if ["/media/", "/run/media/", "/mnt/"].iter().any(|p| path.starts_with(p)) {
                let path = PathBuf::from(path.replace("\\040", " "));
                let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
                found.push(Volume { name, path, ejectable: true });
            }
        }
    }
    #[cfg(windows)]
    for letter in b'A'..=b'Z' {
        let path = PathBuf::from(format!("{}:\\", letter as char));
        if path.exists() {
            found.push(Volume { name: format!("{}:", letter as char), path, ejectable: false });
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;

    #[test]
    fn listing_knows_every_kind() {
        let dir = tempfile::tempdir().unwrap();
        let at = dir.path();
        fs::write(at.join("a.txt"), "hello").unwrap();
        fs::write(at.join(".hidden"), "").unwrap();
        fs::create_dir(at.join("sub")).unwrap();
        #[cfg(unix)]
        for (target, link) in [("sub", "to-dir"), ("a.txt", "to-file"), ("nowhere", "broken")] {
            std::os::unix::fs::symlink(target, at.join(link)).unwrap();
        }
        let mut fast = Local.list(at).unwrap();
        let slow = list_portable(at).unwrap();
        assert_eq!(fast.len(), slow.len());
        let get = |l: &Listing, n: &str| l.entries[l.find(OsStr::new(n)).unwrap()];
        assert_eq!((get(&fast, "a.txt").kind, get(&fast, "a.txt").size), (Kind::File, 5));
        assert!(get(&fast, ".hidden").is_hidden() && get(&fast, "sub").is_dir());
        #[cfg(unix)]
        {
            assert!(get(&fast, "to-dir").is_dir() && get(&fast, "to-dir").is_link());
            assert!(!get(&fast, "to-file").is_dir());
            assert_eq!(get(&fast, "broken").flags & BROKEN, BROKEN);
        }
        // Both ways to list tell the same.
        for i in 0..slow.len() {
            let j = fast.find(slow.name(i)).unwrap();
            let (a, b) = (&slow.entries[i], &mut fast.entries[j]);
            if a.kind != Kind::Link {
                assert_eq!(
                    (a.kind, a.size, a.modified, a.mode, a.uid, a.gid),
                    (b.kind, b.size, b.modified, b.mode, b.uid, b.gid)
                );
            }
        }
    }

    #[test]
    fn renaming_never_overwrites() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (dir.path().join("a"), dir.path().join("b"));
        fs::write(&a, "a").unwrap();
        fs::write(&b, "b").unwrap();
        assert_eq!(Local.rename(&a, &b, false).unwrap_err().kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(&b).unwrap(), b"b");
        Local.rename(&a, &b, true).unwrap();
        assert_eq!(fs::read(&b).unwrap(), b"a");
        let upper = dir.path().join("B");
        Local.rename(&b, &upper, false).unwrap();
        assert!(Local.list(dir.path()).unwrap().find(OsStr::new("B")).is_some());
    }

    #[test]
    fn copies_keep_what_belongs_to_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (dir.path().join("a"), dir.path().join("b"));
        fs::write(&a, vec![7; 3_000_000]).unwrap();
        Local.set_mode(&a, 0o640).unwrap();
        Local.set_modified(&a, 1_000_000_000).unwrap();
        let ticker = Ticker::default();
        Local.copy_file(&a, &b, &ticker).unwrap().unwrap();
        assert_eq!(fs::read(&a).unwrap(), fs::read(&b).unwrap());
        assert_eq!(Local.stat(&a, false).unwrap(), Local.stat(&b, false).unwrap());
        assert_eq!(ticker.bytes.load(std::sync::atomic::Ordering::Relaxed), 3_000_000);
        // Never over another file
        assert!(Local.copy_file(&a, &b, &ticker).unwrap().is_err());
    }

    #[test]
    fn space_is_plausible() {
        let s = Local.space(Path::new(if cfg!(windows) { "C:\\" } else { "/" })).unwrap();
        assert!(s.total > s.free && s.free > 0);
    }
}

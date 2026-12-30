//! A quick look into a file, from this computer or a server. Only the part that is shown is read.

use crate::entry::{Class, Kind, class_of};
use crate::fs::{Fs, Meta};
use crate::highlight::{Line, highlight};
use crate::theme::Theme;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Enough for a few thousand lines
const TEXT: usize = 256 * 1024;
/// The largest picture that is fetched from a server without asking
pub const PICTURE: u64 = 40 << 20;

#[derive(Debug)]
pub enum Preview {
    Text {
        lines: Vec<Line>,
        whole: bool,
    },
    /// The file's own bytes, for the window to draw
    Picture(Vec<u8>),
    Folder {
        items: usize,
        folders: usize,
        bytes: u64,
        first: Vec<(String, bool)>,
    },
    Archive {
        items: usize,
        bytes: u64,
        first: Vec<(String, u64)>,
        /// Whether that is all, or only what its start holds
        whole: bool,
    },
    Bytes(String),
    Link(PathBuf),
    /// Nothing can be shown, and why
    None(&'static str),
}

pub fn load(fs: &dyn Fs, path: &Path, meta: &Meta, theme: &Theme) -> io::Result<Preview> {
    match meta.kind {
        Kind::Dir => return folder(fs, path),
        Kind::Link => {
            let target = fs.read_link(path)?;
            return match fs.stat(path, true) {
                Ok(real) if real.kind != Kind::Link => load(fs, path, &real, theme),
                _ => Ok(Preview::Link(target)),
            };
        }
        Kind::Other => return Ok(Preview::None("Not a usual file")),
        Kind::File => {}
    }
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let class = class_of(name.as_bytes());
    if meta.size == 0 {
        // Files in /proc claim to be empty but aren't.
        let start = fs.read_range(path, 0, TEXT)?;
        return Ok(if start.is_empty() { Preview::None("Empty") } else { text(&name, &start, true, theme) });
    }
    if class == Class::Image && drawable(&name) {
        if meta.size > PICTURE {
            return Ok(Preview::None("The picture is too large for a preview"));
        }
        return Ok(Preview::Picture(fs.read_range(path, 0, meta.size as usize)?));
    }
    if class == Class::Archive && name.to_lowercase().ends_with(".zip") {
        return archive(fs, path, meta.size);
    }
    if class == Class::Archive
        && let Ok(Some((items, whole, first))) = crate::archive::peek(fs, path, meta.size)
    {
        let bytes = first.iter().map(|f| f.1).sum();
        return Ok(Preview::Archive { items, bytes, first, whole });
    }
    let start = fs.read_range(path, 0, TEXT)?;
    if is_text(&start) {
        return Ok(text(&name, &start, start.len() as u64 >= meta.size, theme));
    }
    Ok(Preview::Bytes(hex(&start[..start.len().min(2048)])))
}

/// Formats the window can draw by itself
fn drawable(name: &str) -> bool {
    let ext = name.rsplit('.').next().unwrap_or("").to_lowercase();
    ["png", "jpg", "jpeg", "gif", "webp", "bmp", "ico", "tif", "tiff", "svg"].contains(&ext.as_str())
}

fn is_text(data: &[u8]) -> bool {
    let start = &data[..data.len().min(8192)];
    if start.contains(&0) {
        return false;
    }
    match std::str::from_utf8(start) {
        Ok(_) => true,
        // Cut in the middle of a character
        Err(e) if e.error_len().is_none() => true,
        // Older encodings: fine as long as it's mostly letters
        Err(_) => {
            start.iter().filter(|b| b.is_ascii_graphic() || b.is_ascii_whitespace()).count() * 10 > start.len() * 9
        }
    }
}

fn text(name: &str, data: &[u8], whole: bool, theme: &Theme) -> Preview {
    let text = String::from_utf8_lossy(data);
    // The last line may be cut off.
    let text = if whole { &*text } else { text.rsplit_once('\n').map_or(&*text, |(t, _)| t) };
    Preview::Text { lines: highlight(name, text, theme, Duration::from_millis(400)), whole }
}

fn folder(fs: &dyn Fs, path: &Path) -> io::Result<Preview> {
    let listing = fs.list(path)?;
    let mut order: Vec<u32> = (0..listing.len() as u32).filter(|&i| !listing.entries[i as usize].is_hidden()).collect();
    crate::sort::sort(&listing, &mut order, Default::default(), &|_| None);
    let name = |i: usize| (crate::text::show(listing.name(i)), listing.entries[i].is_dir());
    Ok(Preview::Folder {
        items: listing.len(),
        folders: listing.entries.iter().filter(|e| e.is_dir()).count(),
        bytes: listing.entries.iter().filter(|e| !e.is_dir()).map(|e| e.size).sum(),
        first: order.iter().take(60).map(|&i| name(i as usize)).collect(),
    })
}

/// Lets the archive reader jump around in a file that may be far away.
pub(crate) struct Far<'a> {
    pub fs: &'a dyn Fs,
    pub path: &'a Path,
    pub size: u64,
    pub at: u64,
    /// The part that was read last, and where it starts
    pub part: (u64, Vec<u8>),
}

impl Read for Far<'_> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if self.at >= self.size {
            return Ok(0);
        }
        if self.at < self.part.0 || self.at >= self.part.0 + self.part.1.len() as u64 {
            self.part = (self.at, self.fs.read_range(self.path, self.at, 128 * 1024)?);
        }
        let rest = &self.part.1[(self.at - self.part.0) as usize..];
        let n = rest.len().min(out.len());
        out[..n].copy_from_slice(&rest[..n]);
        self.at += n as u64;
        Ok(n)
    }
}

impl Seek for Far<'_> {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let at = match to {
            SeekFrom::Start(n) => Some(n),
            SeekFrom::End(n) => self.size.checked_add_signed(n),
            SeekFrom::Current(n) => self.at.checked_add_signed(n),
        };
        self.at = at.ok_or(io::ErrorKind::InvalidInput)?;
        Ok(self.at)
    }
}

fn archive(fs: &dyn Fs, path: &Path, size: u64) -> io::Result<Preview> {
    let far = Far { fs, path, size, at: 0, part: (0, Vec::new()) };
    let Ok(mut archive) = zip::ZipArchive::new(far) else { return Ok(Preview::None("The archive can't be read")) };
    let items = archive.len();
    let mut first = Vec::new();
    for i in 0..items.min(200) {
        if let Ok(file) = archive.by_index_raw(i) {
            let name = file.name().map_or_else(|_| "?".into(), |n| n.to_string());
            first.push((crate::text::show(name.as_ref()), file.size()));
        }
    }
    let bytes = archive.decompressed_size().map_or_else(|| first.iter().map(|f| f.1).sum(), |b| b as u64);
    Ok(Preview::Archive { items, bytes, first, whole: true })
}

fn hex(data: &[u8]) -> String {
    use std::fmt::Write;
    let mut out = String::new();
    for (i, row) in data.chunks(16).enumerate() {
        let _ = write!(out, "{:06x}  ", i * 16);
        for n in 0..16 {
            match row.get(n) {
                Some(b) => _ = write!(out, "{b:02x} "),
                None => out.push_str("   "),
            }
            if n == 7 {
                out.push(' ');
            }
        }
        out.push(' ');
        out.extend(row.iter().map(|&b| if b.is_ascii_graphic() || b == b' ' { b as char } else { '·' }));
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::local::Local;
    use std::io::Write;

    fn look(name: &str, data: &[u8]) -> Preview {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(name);
        std::fs::write(&path, data).unwrap();
        let theme = crate::theme::all()[0].load().unwrap();
        load(&Local, &path, &Local.stat(&path, false).unwrap(), &theme).unwrap()
    }

    #[test]
    fn picks_the_right_way() {
        assert!(matches!(look("a.rs", b"fn x() {}\n"), Preview::Text { whole: true, .. }));
        assert!(matches!(look("a.bin", &[0, 1, 2, 255]), Preview::Bytes(t) if t.starts_with("000000  00 01 02 ff")));
        assert!(matches!(look("a.png", b"not really"), Preview::Picture(d) if d == b"not really"));
        assert!(matches!(look("a", b""), Preview::None("Empty")));
        let latin = b"Gr\xfc\xdfe aus K\xf6ln, das ist ein ganz normaler Text ohne weitere Umlaute";
        assert!(matches!(look("latin.txt", latin), Preview::Text { .. }));
        match look("long.txt", "line\n".repeat(100_000).as_bytes()) {
            Preview::Text { lines, whole } => assert!(!whole && lines.iter().all(|l| l.text == "line")),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn looks_into_archives_and_folders() {
        let mut zip = zip::ZipWriter::new(io::Cursor::new(Vec::new()));
        for name in ["a.txt", "dir/b.txt"] {
            zip.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
            zip.write_all(&[b'x'; 1000]).unwrap();
        }
        let data = zip.finish().unwrap().into_inner();
        match look("x.zip", &data) {
            Preview::Archive { items, first, .. } => {
                assert_eq!((items, first[1].clone()), (2, ("dir/b.txt".into(), 1000)))
            }
            other => panic!("{other:?}"),
        }
        assert!(matches!(look("broken.zip", b"PK nothing"), Preview::None(_)));

        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("sub")).unwrap();
        std::fs::write(dir.path().join("f"), "12345").unwrap();
        match load(&Local, dir.path(), &Local.stat(dir.path(), false).unwrap(), &Theme::default()).unwrap() {
            Preview::Folder { items, folders, bytes, first } => {
                assert_eq!((items, folders, bytes, first[0].clone()), (2, 1, 5, ("sub".into(), true)))
            }
            other => panic!("{other:?}"),
        }
    }
}

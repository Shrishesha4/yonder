//! Word documents and PowerPoint slides: their text, tables, pictures and shapes, ready to be drawn. What is only for
//! printing, such as headers, is left out.

mod slides;
mod word;
mod xml;

pub use slides::{Fill, Line, Outline, Shape, Slide, Slides, Step};
pub use word::Document;

use crate::bad;
use std::collections::HashMap;
use std::io::{self, Cursor, Read};
use std::sync::Arc;
use xml::Node;

pub type Rgb = [u8; 3];

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Align {
    #[default]
    Left,
    Centre,
    Right,
}

/// Letters that look the same. Sizes are in points everywhere here.
#[derive(Clone, Debug, PartialEq)]
pub struct Run {
    pub text: String,
    pub size: f32,
    pub bold: bool,
    pub italic: bool,
    pub underlined: bool,
    pub struck: bool,
    /// Above the line is 1, and below it -1.
    pub raised: i8,
    pub colour: Option<Rgb>,
    pub back: Option<Rgb>,
    pub font: Option<Arc<str>>,
    pub link: Option<String>,
}

impl Default for Run {
    fn default() -> Self {
        Self {
            text: String::new(),
            size: 11.,
            bold: false,
            italic: false,
            underlined: false,
            struck: false,
            raised: 0,
            colour: None,
            back: None,
            font: None,
            link: None,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Paragraph {
    /// 1 to 6, or 0 for text
    pub heading: u8,
    /// A dot or number in front of it
    pub mark: Option<String>,
    pub align: Align,
    /// From the left, in points
    pub indent: f32,
    pub before: f32,
    pub after: f32,
    /// How far apart lines are, as a part of their size
    pub lines: f32,
    pub runs: Vec<Run>,
}

impl Paragraph {
    pub fn text(&self) -> String {
        self.runs.iter().map(|r| r.text.as_str()).collect()
    }

    /// Adds letters, to the last ones if they look the same.
    pub(crate) fn push(&mut self, run: Run) {
        if run.text.is_empty() {
            return;
        }
        if let Some(last) = self.runs.last_mut() {
            let alike = Run { text: String::new(), ..last.clone() } == Run { text: String::new(), ..run.clone() };
            if alike {
                return last.text.push_str(&run.text);
            }
        }
        self.runs.push(run);
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Block {
    Text(Paragraph),
    Table(Table),
    Picture(Picture),
    /// Lines of code with their colours
    Code(Vec<yonder_core::highlight::Line>),
    /// Set in from the side, or apart like a quote, which has a line beside it
    Part {
        indent: f32,
        line: Option<Rgb>,
        blocks: Vec<Block>,
    },
    /// A line across
    Rule,
    /// A new page
    Page,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Table {
    /// Parts of the whole width
    pub columns: Vec<f32>,
    pub rows: Vec<Vec<Cell>>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Cell {
    pub blocks: Vec<Block>,
    /// How many columns it takes
    pub span: usize,
    pub back: Option<Rgb>,
    /// It belongs to the cell above it.
    pub joined: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Picture {
    /// Under which name it is among the pictures
    pub name: String,
    pub w: f32,
    pub h: f32,
}

/// The pictures of a file as they are in it, by their names
pub type Pictures = HashMap<String, Arc<Vec<u8>>>;

/// Points out of the unit that Office uses, of which an inch has 914,400
fn points(value: Option<&str>) -> f32 {
    value.and_then(|v| v.parse::<f64>().ok()).map_or(0., |v| (v / 12_700.) as f32)
}

fn rgb(hex: &str) -> Option<Rgb> {
    let n = (hex.len() == 6).then(|| u32::from_str_radix(hex, 16).ok())??;
    Some([(n >> 16) as u8, (n >> 8) as u8, n as u8])
}

/// The files that a document is made of
struct Parts(zip::ZipArchive<Cursor<Vec<u8>>>);

/// The text of a very long book is a few megabytes. Files that unpack to much more are made to do harm.
const LARGEST_TEXT: u64 = 60 << 20;
const LARGEST_PICTURE: u64 = 80 << 20;
const ALL_PICTURES: usize = 400 << 20;

/// How the files of the nineties start
const OLD: &[u8] = &[0xd0, 0xcf, 0x11, 0xe0];

/// Newer files that have a password are packed into one of the nineties, under this name.
pub(crate) fn is_locked(data: &[u8]) -> bool {
    let name: Vec<u8> = "EncryptedPackage".bytes().flat_map(|b| [b, 0]).collect();
    data.starts_with(OLD) && memchr::memmem::find(data, &name).is_some()
}

impl Parts {
    fn open(data: Vec<u8>) -> io::Result<Self> {
        if is_locked(&data) {
            return Err(bad("This document has a password"));
        }
        if data.starts_with(OLD) {
            return Err(bad("This document is in the format that was used until 2007"));
        }
        zip::ZipArchive::new(Cursor::new(data)).map(Self).map_err(|_| bad("This document is damaged"))
    }

    fn bytes(&mut self, name: &str, most: u64) -> Option<Vec<u8>> {
        let mut out = Vec::new();
        let file = self.0.by_name(name).ok()?;
        file.take(most + 1).read_to_end(&mut out).ok()?;
        (out.len() as u64 <= most).then_some(out)
    }

    fn xml(&mut self, name: &str) -> Option<Node> {
        xml::read(&self.bytes(name, LARGEST_TEXT)?)
    }

    /// What a part refers to: names by their ids, the way they are in this archive
    fn links(&mut self, name: &str) -> HashMap<String, Link> {
        let (dir, file) = name.rsplit_once('/').unwrap_or(("", name));
        let Some(all) = self.xml(&format!("{dir}/_rels/{file}.rels")) else { return HashMap::new() };
        let link = |n: &Node| {
            let target = n.get("Target")?;
            let outside = n.get("TargetMode") == Some("External");
            let target = if outside { target.to_string() } else { joined(dir, target) };
            let kind = n.get("Type")?.rsplit('/').next()?.to_string();
            Some((n.get("Id")?.to_string(), Link { target, kind, outside }))
        };
        all.all("Relationship").filter_map(link).collect()
    }

    /// Takes the pictures out, as far as they are of use.
    fn pictures(&mut self, names: impl IntoIterator<Item = String>) -> Pictures {
        let mut out = Pictures::new();
        let mut size = 0;
        for name in names {
            if size > ALL_PICTURES || out.contains_key(&name) {
                continue;
            }
            if let Some(bytes) = self.bytes(&name, LARGEST_PICTURE) {
                size += bytes.len();
                out.insert(name, Arc::new(bytes));
            }
        }
        out
    }
}

#[derive(Clone, Debug)]
struct Link {
    target: String,
    kind: String,
    outside: bool,
}

fn joined(dir: &str, target: &str) -> String {
    if let Some(whole) = target.strip_prefix('/') {
        return whole.into();
    }
    let mut parts: Vec<&str> = dir.split('/').filter(|p| !p.is_empty()).collect();
    for part in target.split('/') {
        match part {
            ".." => _ = parts.pop(),
            "." | "" => {}
            part => parts.push(part),
        }
    }
    parts.join("/")
}

/// An archive of these files, for tests
#[cfg(test)]
pub(crate) fn zipped(files: &[(&str, &str)]) -> Vec<u8> {
    use std::io::Write;
    let mut out = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (name, text) in files {
        out.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
        out.write_all(text.as_bytes()).unwrap();
    }
    out.finish().unwrap().into_inner()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_lead_where_they_say() {
        assert_eq!(joined("ppt/slides", "../media/a.png"), "ppt/media/a.png");
        assert_eq!(joined("word", "/word/media/a.png"), "word/media/a.png");
        assert_eq!(joined("a", "../../../b"), "b");
    }

    #[test]
    fn refuses_nonsense() {
        for data in [&b""[..], b"PK\x03\x04 no", b"\xd0\xcf\x11\xe0 old"] {
            assert!(Document::open(data.to_vec()).is_err() && Slides::open(data.to_vec()).is_err());
        }
        let empty = zipped(&[("other.txt", "")]);
        assert!(Document::open(empty.clone()).is_err() && Slides::open(empty).is_err());
        // Deeper than any stack would hold
        let deep = "<a>".repeat(200_000);
        let deep = zipped(&[("word/document.xml", &deep), ("ppt/presentation.xml", &deep)]);
        assert!(Document::open(deep.clone()).is_err() && Slides::open(deep).is_err());
    }
}

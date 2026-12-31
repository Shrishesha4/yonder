//! Tables: spreadsheets, and text with a separator between its cells. Text is read in pieces, so its size doesn't matter.

use crate::{bad, numbers};
use calamine::{Data, Reader, Sheets};
use std::io::{self, Cursor, Read};
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use yonder_core::fs::{Fs, Ticker};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Cell {
    pub text: String,
    /// Numbers stand at the right.
    pub number: bool,
    pub bold: bool,
    pub italic: bool,
    /// Red, green, blue
    pub colour: Option<[u8; 3]>,
    pub back: Option<[u8; 3]>,
    pub centred: bool,
}

impl Cell {
    pub fn of(text: String) -> Self {
        let number = is_number(&text);
        Self { text, number, ..Default::default() }
    }
}

fn is_number(text: &str) -> bool {
    let text = text.trim().trim_end_matches('%').trim_start_matches(['$', '€', '£', '₹']);
    let first = text.trim_start_matches(['-', '+']);
    first.starts_with(|c: char| c.is_ascii_digit() || c == '.')
        && text.chars().all(|c| c.is_ascii_digit() || " .,-+eE'".contains(c))
        && text.replace([',', ' ', '\''], "").parse::<f64>().is_ok()
}

/// The name of a column: A, B, … Z, AA
pub fn letters(column: usize) -> String {
    let mut out = Vec::new();
    let mut n = column + 1;
    while n > 0 {
        out.push(b'A' + ((n - 1) % 26) as u8);
        n = (n - 1) / 26;
    }
    out.iter().rev().map(|b| *b as char).collect()
}

/// A piece of a table for pasting elsewhere
pub fn copied(rows: &[Vec<Cell>]) -> String {
    let cell = |c: &Cell| {
        let quoted = c.text.contains(['\t', '\n', '"']);
        if quoted { format!("\"{}\"", c.text.replace('"', "\"\"")) } else { c.text.clone() }
    };
    let lines: Vec<String> = rows.iter().map(|r| r.iter().map(cell).collect::<Vec<_>>().join("\t")).collect();
    lines.join("\n")
}

// ── Text ────────────────────────────────────────────────────────────────────────────────────────────────────────────

/// Where every this many-th row begins is remembered.
const STEP: usize = 256;
const CHUNK: usize = 1 << 20;
/// A row longer than this is cut. It is more likely a quote that was never closed.
const LONGEST: usize = 4 << 20;

enum From {
    File { fs: Arc<dyn Fs>, path: PathBuf },
    Memory(Vec<u8>),
}

#[derive(Default)]
struct Marks {
    starts: Vec<u64>,
    rows: usize,
    done: bool,
}

pub struct Text {
    from: From,
    pub separator: u8,
    encoding: &'static encoding_rs::Encoding,
    start: u64,
    size: u64,
    pub columns: usize,
    marks: RwLock<Marks>,
}

impl Text {
    /// Looks at the start only. `scan` finds the rows after that.
    pub fn open(fs: Arc<dyn Fs>, path: &Path, size: u64) -> io::Result<Self> {
        let head = fs.read_range(path, 0, 64 << 10)?;
        let from = File { fs, path: path.to_path_buf() };
        Self::new(from.into(), head, size, path.extension().is_some_and(|e| e.eq_ignore_ascii_case("tsv")))
    }

    fn new(from: From, head: Vec<u8>, size: u64, tabs: bool) -> io::Result<Self> {
        let marked = encoding_rs::Encoding::for_bom(&head);
        if let (Some((encoding, _)), From::File { fs, path }) = (marked, &from)
            && encoding != encoding_rs::UTF_8
        {
            // Two bytes for a letter, as Excel likes to write it. Rare and small, so it is turned as a whole.
            if size > 200 << 20 {
                return Err(bad("This table is too large for its encoding"));
            }
            let all = fs.read_range(path, 0, size as usize)?;
            let all = encoding.decode(&all).0.into_owned().into_bytes();
            let head = all[..all.len().min(64 << 10)].to_vec();
            let size = all.len() as u64;
            return Self::new(From::Memory(all), head, size, tabs);
        }
        let start = marked.map_or(0, |(_, n)| n as u64);
        let head = &head[start as usize..];
        let cut = (head.len() as u64) < size - start.min(size);
        // A letter may be cut in two at the end.
        let encoding = match std::str::from_utf8(head) {
            Ok(_) => encoding_rs::UTF_8,
            Err(e) if cut && e.valid_up_to() + 4 > head.len() => encoding_rs::UTF_8,
            Err(_) => encoding_rs::WINDOWS_1252,
        };
        let separator = if tabs { b'\t' } else { separator(head) };
        let mut text = Self { from, separator, encoding, start, size, columns: 0, marks: Default::default() };
        text.marks.write().unwrap().starts.push(start);
        // As wide as most of the first rows, or wider
        let first = split(head, separator, 200).0;
        text.columns = first.iter().map(Vec::len).max().unwrap_or(0);
        Ok(text)
    }

    /// Finds where the rows are, up to so many bytes.
    pub fn scan(&self, most: u64, ticker: &Ticker) -> io::Result<()> {
        let mut reader: Box<dyn Read + '_> = match &self.from {
            From::File { fs, path } => fs.reader_at(path, self.start)?,
            From::Memory(all) => Box::new(&all[self.start as usize..]),
        };
        let mut buffer = vec![0; CHUNK];
        let (mut at, mut row, mut quoted, mut empty) = (self.start, 0, false, true);
        // The byte before this piece, and where the last quoted cell ended
        let (mut before, mut closed) = (b'\n', u64::MAX - 1);
        while at < most {
            ticker.check()?;
            let count = reader.read(&mut buffer)?;
            if count == 0 {
                break;
            }
            let mut found = Vec::new();
            let mut from = 0;
            for i in memchr::memchr2_iter(b'\n', b'"', &buffer[..count]) {
                empty &= i == from;
                from = i + 1;
                if buffer[i] == b'"' {
                    // Only at the start of a cell does it mean anything, or as the second of two.
                    let last = if i == 0 { before } else { buffer[i - 1] };
                    let opens = last == self.separator || last == b'\n' || closed + 1 == at + i as u64;
                    if quoted {
                        closed = at + i as u64;
                    }
                    quoted = !quoted && opens;
                    empty = false;
                } else if !quoted {
                    row += 1;
                    empty = true;
                    if row % STEP == 0 {
                        found.push(at + i as u64 + 1);
                    }
                }
            }
            empty &= from == count;
            before = buffer[count - 1];
            at += count as u64;
            let mut marks = self.marks.write().unwrap();
            marks.starts.extend(found);
            marks.rows = row;
        }
        let mut marks = self.marks.write().unwrap();
        // The last row may have no end.
        marks.rows = row + usize::from(!empty);
        marks.done = true;
        Ok(())
    }

    /// How many rows are known, and whether that is all of them
    pub fn rows(&self) -> (usize, bool) {
        let marks = self.marks.read().unwrap();
        (marks.rows, marks.done)
    }

    /// Whether the rows after those that are known were left out
    pub fn is_cut(&self, most: u64) -> bool {
        self.size > most
    }

    pub fn read(&self, from: usize, count: usize) -> io::Result<Vec<Vec<Cell>>> {
        let (start, end) = {
            let marks = self.marks.read().unwrap();
            let block = (from / STEP).min(marks.starts.len().saturating_sub(1));
            let end = marks.starts.get((from + count).div_ceil(STEP)).copied().unwrap_or(self.size);
            (marks.starts[block], end)
        };
        let len = (end.saturating_sub(start) as usize).min(LONGEST);
        let bytes = match &self.from {
            From::File { fs, path } => fs.read_range(path, start, len)?,
            From::Memory(all) => all[start as usize..(start as usize + len).min(all.len())].to_vec(),
        };
        let skip = from % STEP;
        let rows = split(&bytes, self.separator, skip + count).0;
        let text = |b: Vec<u8>| Cell::of(self.encoding.decode_without_bom_handling(&b).0.into_owned());
        Ok(rows.into_iter().skip(skip).map(|r| r.into_iter().map(text).collect()).collect())
    }
}

struct File {
    fs: Arc<dyn Fs>,
    path: PathBuf,
}

impl std::convert::From<File> for From {
    fn from(f: File) -> Self {
        Self::File { fs: f.fs, path: f.path }
    }
}

/// The separator that gives most rows the same number of cells, and more than one
fn separator(head: &[u8]) -> u8 {
    let score = |s: u8| {
        let (mut rows, _) = split(head, s, 100);
        // The last one may be cut off.
        if rows.len() > 20 {
            rows.pop();
        }
        let widths: Vec<usize> = rows.iter().map(Vec::len).filter(|w| *w > 0).collect();
        let most = widths.iter().copied().max_by_key(|w| widths.iter().filter(|x| *x == w).count()).unwrap_or(1);
        let alike = widths.iter().filter(|w| **w == most).count();
        if most < 2 { 0 } else { alike * 1000 / widths.len().max(1) * 100 + most.min(99) }
    };
    (*b",;\t|").into_iter().rev().max_by_key(|s| score(*s)).filter(|s| score(*s) > 0).unwrap_or(b',')
}

/// Up to so many rows, and where the next one starts
fn split(bytes: &[u8], separator: u8, most: usize) -> (Vec<Vec<Vec<u8>>>, usize) {
    let mut rows = Vec::new();
    let (mut row, mut cell) = (Vec::new(), Vec::new());
    let mut quoted = false;
    let mut at = 0;
    while at < bytes.len() && rows.len() < most {
        let b = bytes[at];
        at += 1;
        match b {
            b'"' if quoted && bytes.get(at) == Some(&b'"') => {
                cell.push(b'"');
                at += 1;
            }
            b'"' if quoted => quoted = false,
            b'"' if cell.is_empty() => quoted = true,
            b'\n' if !quoted => {
                if cell.last() == Some(&b'\r') {
                    cell.pop();
                }
                row.push(std::mem::take(&mut cell));
                rows.push(std::mem::take(&mut row));
            }
            b if b == separator && !quoted => row.push(std::mem::take(&mut cell)),
            b => cell.push(b),
        }
    }
    if rows.len() < most && (!row.is_empty() || !cell.is_empty()) {
        if cell.last() == Some(&b'\r') {
            cell.pop();
        }
        row.push(cell);
        rows.push(row);
    }
    (rows, at)
}

// ── Spreadsheets ────────────────────────────────────────────────────────────────────────────────────────────────────

/// It is copied for every kind that is tried.
type Bytes = Cursor<Arc<[u8]>>;

pub struct Book {
    book: Sheets<Bytes>,
    /// Those that aren't hidden
    pub sheets: Vec<String>,
    from_1904: bool,
}

#[derive(Default)]
pub struct Sheet {
    pub rows: Vec<Vec<Cell>>,
    pub columns: usize,
    /// Whether there was more than is shown
    pub cut: bool,
}

/// More than this many cells take too much memory for a look.
const MOST_CELLS: usize = 4_000_000;

/// The readers are made for files as they should be. With others they may give up in the middle.
fn careful<T>(work: impl FnOnce() -> io::Result<T>) -> io::Result<T> {
    let broken = || bad("This spreadsheet is damaged");
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(work)).unwrap_or_else(|_| Err(broken()))
}

impl Book {
    pub fn open(data: Vec<u8>) -> io::Result<Self> {
        careful(|| {
            if crate::office::is_locked(&data) {
                return Err(bad("This spreadsheet has a password"));
            }
            let data: Bytes = Cursor::new(data.into());
            let book = calamine::open_workbook_auto_from_rs(data).map_err(|_| bad("This spreadsheet can't be read"))?;
            let all = book.sheets_metadata().to_vec();
            let sheets = all
                .into_iter()
                .filter(|s| s.visible == calamine::SheetVisible::Visible && s.typ == calamine::SheetType::WorkSheet)
                .map(|s| s.name)
                .collect();
            let from_1904 = matches!(&book, Sheets::Xlsx(x) if x.has_1904_epoch());
            Ok(Self { book, sheets, from_1904 })
        })
    }

    pub fn sheet(&mut self, name: &str) -> io::Result<Sheet> {
        careful(|| {
            let range = self.book.worksheet_range(name).map_err(|_| bad("This sheet can't be read"))?;
            let Some((last_row, last_column)) = range.end() else { return Ok(Sheet::default()) };
            let styles = match &mut self.book {
                Sheets::Xlsx(x) => x.worksheet_style(name).ok(),
                _ => None,
            };
            // Some sheets have one cell far away from all others.
            let columns = (last_column as usize + 1).min(2000);
            let most = (MOST_CELLS / columns).min(last_row as usize + 1);
            let cut = most <= last_row as usize || columns <= last_column as usize;
            let mut rows = vec![Vec::new(); most];
            for (y, row) in rows.iter_mut().enumerate() {
                for x in 0..columns {
                    let place = (y as u32, x as u32);
                    let style = styles.as_ref().and_then(|s| s.get(place));
                    let value = range.get_value(place).unwrap_or(&Data::Empty);
                    let cell = cell(value, style, self.from_1904);
                    if cell != Cell::default() {
                        row.resize(x, Cell::default());
                        row.push(cell);
                    }
                }
            }
            Ok(Sheet { rows, columns, cut })
        })
    }
}

fn cell(value: &Data, style: Option<&calamine::Style>, from_1904: bool) -> Cell {
    let code = style.and_then(|s| s.number_format.as_ref()).map_or("General", |f| f.format_code.as_str());
    let (text, number) = match value {
        Data::Empty => (String::new(), false),
        Data::String(s) => (s.clone(), false),
        Data::Int(n) => (numbers::shown(*n as f64, code, from_1904), true),
        Data::Float(n) => (numbers::shown(*n, code, from_1904), true),
        Data::Bool(b) => (if *b { "TRUE" } else { "FALSE" }.into(), false),
        Data::DateTime(d) => {
            let usual = match d.as_f64() {
                _ if d.is_duration() => "[h]:mm:ss",
                n if n.fract() == 0. => "yyyy-mm-dd",
                n if n < 1. => "hh:mm:ss",
                _ => "yyyy-mm-dd hh:mm:ss",
            };
            (numbers::shown(d.as_f64(), if numbers::is_date(code) { code } else { usual }, from_1904), true)
        }
        Data::DateTimeIso(s) | Data::DurationIso(s) => (s.replace('T', " "), true),
        Data::Error(e) => (e.to_string(), false),
    };
    let mut cell = Cell { text, number, ..Default::default() };
    let Some(style) = style else { return cell };
    let rgb = |c: calamine::Color| [c.red, c.green, c.blue];
    if let Some(font) = &style.font {
        cell.bold = font.is_bold();
        cell.italic = font.is_italic();
        // Black is only what it is when nobody chose a colour.
        cell.colour = font.color.filter(|c| !c.is_black()).map(rgb);
    }
    cell.back = style.fill.as_ref().filter(|f| f.is_visible()).and_then(|f| f.get_color()).map(rgb);
    match style.alignment.as_ref().map(|a| a.horizontal) {
        Some(calamine::HorizontalAlignment::Center) => cell.centred = true,
        Some(calamine::HorizontalAlignment::Right) => cell.number = true,
        Some(calamine::HorizontalAlignment::Left) => cell.number = false,
        _ => {}
    }
    cell
}

#[cfg(test)]
mod tests {
    use super::*;
    use yonder_core::local::Local;

    fn open(name: &str, bytes: &[u8]) -> (tempfile::TempDir, Text) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(name);
        std::fs::write(&path, bytes).unwrap();
        let text = Text::open(Arc::new(Local), &path, bytes.len() as u64).unwrap();
        (dir, text)
    }

    fn texts(rows: Vec<Vec<Cell>>) -> Vec<Vec<String>> {
        rows.into_iter().map(|r| r.into_iter().map(|c| c.text).collect()).collect()
    }

    #[test]
    fn reads_text_with_all_its_oddities() {
        let (_dir, text) = open("a.csv", b"\xef\xbb\xbfname,note,n\r\n\"a, b\",\"two\nlines \"\"q\"\"\",1.5\r\nc,,-3%");
        text.scan(u64::MAX, &Ticker::default()).unwrap();
        assert_eq!((text.separator, text.columns, text.rows()), (b',', 3, (3, true)));
        let rows = text.read(0, 10).unwrap();
        assert!(rows[1][2].number && rows[2][2].number && !rows[1][0].number);
        assert_eq!(copied(&rows[1..2]), "a, b\t\"two\nlines \"\"q\"\"\"\t1.5");
        assert_eq!(
            texts(rows),
            [vec!["name", "note", "n"], vec!["a, b", "two\nlines \"q\"", "1.5"], vec!["c", "", "-3%"]]
        );
        // A quote inside of a cell is only a letter.
        let (_dir, text) = open("a.csv", b"size,x\n5\" pipe,1\n\"\",2\n\"\"\"q\"\"\",3\n");
        text.scan(u64::MAX, &Ticker::default()).unwrap();
        assert_eq!(text.rows().0, 4);
        let first: Vec<String> = texts(text.read(1, 3).unwrap()).into_iter().map(|r| r[0].clone()).collect();
        assert_eq!(first, ["5\" pipe", "", "\"q\""]);
    }

    #[test]
    fn finds_the_separator_and_the_letters() {
        for (bytes, separator, cell) in [
            (&b"a;b;c\n1,5;2,5;3\n"[..], b';', "b"),
            (b"a\tb, c\n1\t2\n", b'\t', "b, c"),
            (b"a|b|c\nd|e|f", b'|', "b"),
            (b"caf\xe9,na\xefve\n", b',', "naïve"),
            (b"\xff\xfea\0\t\0b\0\n\0", b'\t', "b"),
        ] {
            let (_dir, text) = open("a.csv", bytes);
            text.scan(u64::MAX, &Ticker::default()).unwrap();
            assert_eq!(text.separator, separator);
            assert_eq!(text.read(0, 1).unwrap()[0][1].text, cell);
        }
        let (_dir, one) = open("a.csv", b"only\none\n");
        assert_eq!((one.columns, one.separator), (1, b','));
        let (_dir, none) = open("a.csv", b"");
        none.scan(u64::MAX, &Ticker::default()).unwrap();
        assert_eq!((none.rows(), none.read(0, 5).unwrap().len()), ((0, true), 0));
    }

    #[test]
    fn jumps_to_any_row() {
        let all: String = (0..100_000).map(|i| format!("{i},\"line\n{i}\",{}\n", "x".repeat(i % 50))).collect();
        let (_dir, text) = open("a.csv", all.as_bytes());
        assert_eq!(text.read(0, 2).unwrap().len(), 2, "the start is there before the scan");
        text.scan(u64::MAX, &Ticker::default()).unwrap();
        assert_eq!(text.rows(), (100_000, true));
        for at in [0, 255, 256, 257, 77_777, 99_990] {
            let rows = text.read(at, 300).unwrap();
            assert_eq!(rows.len(), 300.min(100_000 - at));
            assert_eq!(rows[0][0].text, at.to_string());
            assert_eq!(rows[9][1].text, format!("line\n{}", at + 9));
        }
        let (_dir, text) = open("a.csv", all.as_bytes());
        text.scan(1 << 20, &Ticker::default()).unwrap();
        assert!(text.is_cut(1 << 20) && text.rows().0 < 50_000);
    }

    /// A spreadsheet with dates, styles and a hidden sheet, made of its parts by hand
    fn book() -> Vec<u8> {
        crate::office::zipped(&[
            (
                "_rels/.rels",
                r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
                <Relationship Id="r1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/></Relationships>"#,
            ),
            (
                "xl/_rels/workbook.xml.rels",
                r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
                <Relationship Id="r1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/>
                <Relationship Id="r2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet2.xml"/>
                <Relationship Id="r3" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/></Relationships>"#,
            ),
            (
                "xl/workbook.xml",
                r#"<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets>
                <sheet name="Prices" sheetId="1" r:id="r1"/><sheet name="Secret" sheetId="2" state="hidden" r:id="r2"/></sheets></workbook>"#,
            ),
            (
                "xl/styles.xml",
                r#"<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
                <numFmts count="1"><numFmt numFmtId="164" formatCode="d mmm yyyy"/></numFmts>
                <fonts count="2"><font/><font><b/><color rgb="FFCC0000"/></font></fonts>
                <fills count="3"><fill><patternFill patternType="none"/></fill><fill><patternFill patternType="gray125"/></fill><fill><patternFill patternType="solid"><fgColor rgb="FFFFFF00"/></patternFill></fill></fills>
                <borders count="1"><border/></borders><cellStyleXfs count="1"><xf/></cellStyleXfs>
                <cellXfs count="4"><xf/><xf fontId="1" fillId="2" applyFont="1" applyFill="1"/><xf numFmtId="164" applyNumberFormat="1"/><xf numFmtId="4" applyNumberFormat="1"/></cellXfs></styleSheet>"#,
            ),
            (
                "xl/worksheets/sheet1.xml",
                r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData>
                <row r="2"><c r="B2" s="1" t="inlineStr"><is><t>Head</t></is></c><c r="D2" s="2"><v>45365</v></c></row>
                <row r="4"><c r="B4" s="3"><v>1234.5</v></c><c r="C4"><f>1+2</f><v>3</v></c><c r="D4" t="b"><v>1</v></c></row></sheetData></worksheet>"#,
            ),
            (
                "xl/worksheets/sheet2.xml",
                r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData/></worksheet>"#,
            ),
        ])
    }

    #[test]
    fn reads_spreadsheets() {
        let mut book = Book::open(book()).unwrap();
        assert_eq!(book.sheets, ["Prices"]);
        let sheet = book.sheet("Prices").unwrap();
        assert_eq!((sheet.rows.len(), sheet.columns, sheet.cut), (4, 4, false));
        let head = &sheet.rows[1][1];
        assert_eq!((head.text.as_str(), head.bold), ("Head", true));
        assert_eq!((head.colour, head.back), (Some([204, 0, 0]), Some([255, 255, 0])));
        assert_eq!(sheet.rows[1][3].text, "14 Mar 2024");
        assert_eq!((sheet.rows[3][1].text.as_str(), sheet.rows[3][2].text.as_str()), ("1,234.50", "3"));
        assert_eq!(sheet.rows[3][3].text, "TRUE");
        assert!(sheet.rows[0].is_empty() && sheet.rows[2].is_empty());
        assert!(book.sheet("Nowhere").is_err());
        assert!(Book::open(b"nonsense".to_vec()).is_err());
    }

    #[test]
    fn columns_have_letters() {
        assert_eq!([0, 25, 26, 701, 702].map(letters), ["A", "Z", "AA", "ZZ", "AAA"]);
    }
}

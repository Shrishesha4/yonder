//! A text with separators, such as a CSV file, as rows and cells. Tells what to change in the text to change a cell, so
//! that everything else in the file stays as it was written.

use crate::edit::Place;
use crate::sort::natural;
use std::ops::Range;

/// What to put where. In order, and not touching each other
pub type Changes = Vec<(Range<Place>, String)>;

pub struct Cells {
    pub separator: char,
    /// The line where each row begins, and the one after the last row
    starts: Vec<u32>,
    pub columns: usize,
}

struct Cell {
    range: Range<Place>,
    text: String,
    quoted: bool,
}

/// A quote that isn't closed within this many lines is only a letter.
const LONGEST: usize = 2000;

/// What is between the quotes that begin here, and the place after them
fn quoted(lines: &[String], from: Place) -> Option<(String, Place)> {
    let (mut line, mut at, mut text) = (from.line, from.at + 1, String::new());
    loop {
        let rest = &lines[line][at..];
        let Some(end) = rest.find('"') else {
            text += rest;
            text.push('\n');
            (line, at) = (line + 1, 0);
            if line >= lines.len() || line - from.line > LONGEST {
                return None;
            }
            continue;
        };
        text += &rest[..end];
        at += end + 1;
        if !lines[line][at..].starts_with('"') {
            return Some((text, Place::new(line, at)));
        }
        text.push('"');
        at += 1;
    }
}

/// The cells of the row that begins at a line, and the line after it
fn split(lines: &[String], first: usize, separator: char) -> (Vec<Cell>, usize) {
    let (mut cells, mut at) = (Vec::new(), Place::new(first, 0));
    loop {
        let start = at;
        let inside = lines[at.line][at.at..].starts_with('"').then(|| quoted(lines, at)).flatten();
        let is_quoted = inside.is_some();
        let (mut text, after) = inside.unwrap_or((String::new(), at));
        let line = &lines[after.line];
        let end = line[after.at..].find(separator).map_or(line.len(), |i| after.at + i);
        text += &line[after.at..end];
        cells.push(Cell { range: start..Place::new(after.line, end), text, quoted: is_quoted });
        if end == line.len() {
            return (cells, after.line + 1);
        }
        at = Place::new(after.line, end + separator.len_utf8());
    }
}

/// The separator that gives most of the first rows the same number of cells, and more than one
fn separator(lines: &[String]) -> char {
    let score = |separator: char| {
        let (mut counts, mut line) = (Vec::new(), 0);
        while line < lines.len() && counts.len() < 60 {
            let (cells, next) = split(lines, line, separator);
            if next < lines.len() || !lines[line].is_empty() {
                counts.push(cells.len());
            }
            line = next;
        }
        let usual = counts.iter().max_by_key(|c| counts.iter().filter(|o| o == c).count()).copied().unwrap_or(1);
        if usual > 1 { counts.iter().filter(|c| **c == usual).count() * 1000 + usual } else { 0 }
    };
    [',', ';', '\t', '|'].into_iter().rev().max_by_key(|s| score(*s)).filter(|s| score(*s) > 0).unwrap_or(',')
}

impl Cells {
    /// `tabs` is for files whose name says that there are tabs between the cells.
    pub fn new(lines: &[String], tabs: bool) -> Self {
        let separator = if tabs { '\t' } else { separator(lines) };
        let mut this = Self { separator, starts: vec![0], columns: 0 };
        this.redo(lines, 0);
        this
    }

    /// Looks for the rows again, after something changed from this line on.
    pub fn redo(&mut self, lines: &[String], from: usize) {
        // One row more, because what changed can belong to the row before.
        let known = self.starts.partition_point(|s| *s as usize <= from).saturating_sub(1);
        self.starts.truncate(known.max(1));
        if known == 0 {
            self.columns = 0;
        }
        let mut line = self.starts.last().copied().unwrap_or(0) as usize;
        let mut letters = [0; 4];
        let byte = self.separator.encode_utf8(&mut letters).as_bytes()[0];
        // The last line is empty if the file ends as it should. That isn't a row.
        let end = lines.len() - usize::from(lines.last().is_some_and(|l| l.is_empty()));
        while line < end {
            let text = lines[line].as_bytes();
            let (count, next) = if memchr::memchr(b'"', text).is_none() {
                (memchr::memchr_iter(byte, text).count() + 1, line + 1)
            } else {
                let (cells, next) = split(lines, line, self.separator);
                (cells.len(), next)
            };
            self.columns = self.columns.max(count);
            line = next;
            self.starts.push(line as u32);
        }
    }

    /// How many rows there are
    pub fn rows(&self) -> usize {
        self.starts.len() - 1
    }

    fn split(&self, lines: &[String], row: usize) -> Vec<Cell> {
        match self.starts.get(row) {
            Some(line) if row < self.rows() => split(lines, *line as usize, self.separator).0,
            _ => Vec::new(),
        }
    }

    pub fn row(&self, lines: &[String], row: usize) -> Vec<String> {
        self.split(lines, row).into_iter().map(|c| c.text).collect()
    }

    /// Where a cell is in the text, or the end of its row if the row is shorter
    pub fn place(&self, lines: &[String], row: usize, column: usize) -> Range<Place> {
        let cells = self.split(lines, row);
        match cells.get(column).or(cells.last()) {
            Some(cell) if column < cells.len() => cell.range.clone(),
            Some(cell) => cell.range.end..cell.range.end,
            None => Place::default()..Place::default(),
        }
    }

    /// The row and column of a place in the text
    pub fn at(&self, lines: &[String], place: Place) -> (usize, usize) {
        let row = self.starts.partition_point(|s| *s as usize <= place.line).saturating_sub(1);
        let row = row.min(self.rows().saturating_sub(1));
        let cells = self.split(lines, row);
        (row, cells.iter().position(|c| place <= c.range.end).unwrap_or(cells.len().saturating_sub(1)))
    }

    /// A cell's text as it has to be written
    fn written(&self, text: &str, was_quoted: bool) -> String {
        let special = |c: char| c == self.separator || matches!(c, '"' | '\n' | '\r');
        let needed = text.contains(special) || text.starts_with(' ') || text.ends_with(' ');
        if needed || was_quoted && !text.is_empty() {
            format!("\"{}\"", text.replace('"', "\"\""))
        } else {
            text.to_string()
        }
    }

    /// Puts texts into cells, given by row and column. Rows and columns that aren't there yet are added.
    pub fn set(&self, lines: &[String], new: Vec<((usize, usize), String)>) -> Changes {
        let mut new = new;
        new.sort_by_key(|(at, _)| *at);
        let mut changes = Changes::new();
        let mut added: Vec<Vec<String>> = Vec::new();
        for row in new.chunk_by(|a, b| a.0.0 == b.0.0) {
            let at = row[0].0.0;
            if at >= self.rows() {
                added.resize(at - self.rows() + 1, vec![String::new(); self.columns.max(1)]);
                let cells = added.last_mut().expect("at least one");
                for ((_, column), text) in row {
                    cells.resize((*column + 1).max(cells.len()), String::new());
                    cells[*column] = self.written(text, false);
                }
                continue;
            }
            let cells = self.split(lines, at);
            let mut beyond = String::new();
            let mut last = cells.len() - 1;
            for ((_, column), text) in row {
                match cells.get(*column) {
                    Some(cell) if cell.text != *text => {
                        changes.push((cell.range.clone(), self.written(text, cell.quoted)));
                    }
                    Some(_) => {}
                    None if text.is_empty() => {}
                    None => {
                        beyond.extend(std::iter::repeat_n(self.separator, column - last));
                        beyond += &self.written(text, false);
                        last = *column;
                    }
                }
            }
            if !beyond.is_empty() {
                let end = cells[cells.len() - 1].range.end;
                match changes.last_mut().filter(|c| c.0.end == end) {
                    Some(change) => change.1 += &beyond,
                    None => changes.push((end..end, beyond)),
                }
            }
        }
        if !added.is_empty() {
            let separator = self.separator.to_string();
            let rows: Vec<String> = added.iter().map(|r| r.join(&separator)).collect();
            changes.push(self.appended(lines, rows));
        }
        changes
    }

    /// Whole rows after the last one
    fn appended(&self, lines: &[String], rows: Vec<String>) -> (Range<Place>, String) {
        let last = lines.len() - 1;
        let end = Place::new(last, lines[last].len());
        let text = rows.join("\n");
        let text = match (last, lines[last].is_empty()) {
            (0, true) => text,
            // The file keeps its last line end.
            (_, true) => text + "\n",
            _ => format!("\n{text}"),
        };
        (end..end, text)
    }

    pub fn add_rows(&self, lines: &[String], before: usize, count: usize) -> Changes {
        let blank = self.separator.to_string().repeat(self.columns.saturating_sub(1));
        if before >= self.rows() {
            return vec![self.appended(lines, vec![blank; count])];
        }
        let at = Place::new(self.starts[before] as usize, 0);
        vec![(at..at, format!("{blank}\n").repeat(count))]
    }

    pub fn remove_rows(&self, lines: &[String], rows: Range<usize>) -> Changes {
        let rows = rows.start..rows.end.min(self.rows());
        if rows.is_empty() {
            return Vec::new();
        }
        let line = |row: usize| self.starts[row] as usize;
        let (mut from, last) = (Place::new(line(rows.start), 0), lines.len() - 1);
        let to = match line(rows.end) {
            next if next <= last => Place::new(next, 0),
            _ => {
                // Without a line end after it, the one before has to go.
                if from.line > 0 {
                    from = Place::new(from.line - 1, lines[from.line - 1].len());
                }
                Place::new(last, lines[last].len())
            }
        };
        vec![(from..to, String::new())]
    }

    pub fn add_column(&self, lines: &[String], before: usize) -> Changes {
        let one = |row: usize| {
            let cells = self.split(lines, row);
            let (at, count) = match cells.get(before) {
                Some(cell) => (cell.range.start, 1),
                None => (cells[cells.len() - 1].range.end, before + 1 - cells.len()),
            };
            (at..at, self.separator.to_string().repeat(count))
        };
        (0..self.rows()).map(one).collect()
    }

    pub fn remove_columns(&self, lines: &[String], columns: Range<usize>) -> Changes {
        let one = |row: usize| {
            let cells = self.split(lines, row);
            let first = cells.get(columns.start)?;
            let range = match cells.get(columns.end) {
                Some(next) => first.range.start..next.range.start,
                None => {
                    let from = columns.start.checked_sub(1).map_or(first.range.start, |c| cells[c].range.end);
                    from..cells[cells.len() - 1].range.end
                }
            };
            Some((range, String::new()))
        };
        (0..self.rows()).filter_map(one).collect()
    }

    /// Puts the rows below the first one in the order of a column.
    pub fn sorted(&self, lines: &[String], column: usize, descending: bool) -> Changes {
        if self.rows() < 3 {
            return Vec::new();
        }
        let mut rows: Vec<(String, usize)> = (1..self.rows())
            .map(|r| (self.split(lines, r).into_iter().nth(column).map(|c| c.text).unwrap_or_default(), r))
            .collect();
        let number = |t: &str| t.trim().replace([',', '\''], "").parse::<f64>().ok();
        rows.sort_by(|(a, _), (b, _)| {
            // Empty ones come last, whichever way it goes.
            let empty = a.trim().is_empty().cmp(&b.trim().is_empty());
            let order = match (number(a), number(b)) {
                (Some(a), Some(b)) => a.total_cmp(&b),
                _ => natural(a.trim().as_bytes(), b.trim().as_bytes()),
            };
            empty.then(if descending { order.reverse() } else { order })
        });
        if rows.iter().enumerate().all(|(at, (_, row))| at + 1 == *row) {
            return Vec::new();
        }
        let line = |row: usize| self.starts[row] as usize;
        let text: Vec<String> = rows.iter().map(|(_, r)| lines[line(*r)..line(r + 1)].join("\n")).collect();
        let last = line(self.rows()) - 1;
        vec![(Place::new(line(1), 0)..Place::new(last, lines[last].len()), text.join("\n"))]
    }
}

/// Cells from the clipboard, as spreadsheets put them there: tabs between them, and quotes around those with line ends
pub fn pasted(text: &str) -> Vec<Vec<String>> {
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let lines: Vec<String> = text.split('\n').map(String::from).collect();
    let cells = Cells::new(&lines, true);
    (0..cells.rows()).map(|r| cells.row(&lines, r)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edit::Buffer;

    /// Makes the changes in a real text, checks what comes out and that it can be taken back.
    fn check(text: &str, wanted: &str, change: impl Fn(&Cells, &[String]) -> Changes) {
        let mut buffer = Buffer::read(text.as_bytes()).unwrap();
        let mut cells = Cells::new(buffer.lines(), false);
        let changes = change(&cells, buffer.lines());
        buffer.replace_all(changes, Place::default()..Place::default());
        assert_eq!(String::from_utf8(buffer.write().0).unwrap(), wanted);
        cells.redo(buffer.lines(), buffer.touched());
        let fresh = Cells::new(buffer.lines(), cells.separator == '\t');
        assert_eq!(cells.starts, fresh.starts, "looking again from the change on finds the same rows");
        buffer.undo();
        assert_eq!(String::from_utf8(buffer.write().0).unwrap(), text, "and back");
    }

    const PLANTS: &str =
        "name,height,note\nrose,120,\"red, or white\"\nivy,,\"says \"\"hi\"\"\nand climbs\"\noak,2000,old\n";

    #[test]
    fn reads_rows_and_cells() {
        let lines: Vec<String> = PLANTS.split('\n').map(String::from).collect();
        let cells = Cells::new(&lines, false);
        assert_eq!((cells.separator, cells.rows(), cells.columns), (',', 4, 3));
        assert_eq!(cells.row(&lines, 1), ["rose", "120", "red, or white"]);
        assert_eq!(cells.row(&lines, 2), ["ivy", "", "says \"hi\"\nand climbs"]);
        assert_eq!(cells.at(&lines, Place::new(3, 2)), (2, 2), "a cell of two lines");
        assert_eq!(cells.at(&lines, Place::new(4, 5)), (3, 1));
        assert_eq!(cells.place(&lines, 3, 1), Place::new(4, 4)..Place::new(4, 8));
        assert!(cells.row(&lines, 99).is_empty());
        let odd: Vec<String> = ["a;b", "\"never closed;c", "d;e"].map(String::from).into();
        let cells = Cells::new(&odd, false);
        assert_eq!((cells.separator, cells.rows()), (';', 3), "only a letter");
        assert_eq!(cells.row(&odd, 1), ["\"never closed", "c"]);
        assert_eq!(Cells::new(&[String::new()], false).rows(), 0);
    }

    #[test]
    fn changes_only_what_was_changed() {
        let set = |at: (usize, usize), text: &str| {
            let text = text.to_string();
            move |c: &Cells, l: &[String]| c.set(l, vec![(at, text.clone())])
        };
        check(PLANTS, &PLANTS.replace("120", "130"), set((1, 1), "130"));
        check(PLANTS, &PLANTS.replace("red, or white", "white"), set((1, 2), "white"));
        check(
            PLANTS,
            &PLANTS.replace("oak,2000,old", "oak,2000,\"old, \"\"really\"\"\""),
            set((3, 2), "old, \"really\""),
        );
        check("a,b\r\n1,2\r\n", "a,b\r\n1,2,,x\r\n", set((1, 3), "x"));
        check("a,b\n1,2\n", "a,b\n1,2\n,\"3\n4\"\n", set((2, 1), "3\n4"));
        check("a,b\n1,2", "a,b\n1,2\n,\n9,", set((3, 0), "9"));
        check("a,b\n\n", "a,b\nx,y\n", |c, l| c.set(l, vec![((1, 1), "y".into()), ((1, 0), "x".into())]));
        check("a,b\n1,2\n", "a,b\n1,2\n", set((1, 1), "2"));
    }

    #[test]
    fn adds_and_removes_rows_and_columns() {
        check("a,b\n1,2\n", "a,b\n,\n1,2\n", |c, l| c.add_rows(l, 1, 1));
        check("a,b\n1,2", "a,b\n1,2\n,\n,", |c, l| c.add_rows(l, 2, 2));
        check(PLANTS, "name,height,note\noak,2000,old\n", |c, l| c.remove_rows(l, 1..3));
        check("a,b\n1,2", "a,b", |c, l| c.remove_rows(l, 1..2));
        check("a,b\n1,2\n", "", |c, l| c.remove_rows(l, 0..2));
        check("a,b\n1,2\n", ",a,b\n,1,2\n", |c, l| c.add_column(l, 0));
        check("a,b\n1\n", "a,b,\n1,,\n", |c, l| c.add_column(l, 2));
        check("a,b,c\n1,2\n", "a\n1\n", |c, l| c.remove_columns(l, 1..3));
        check("a,b,c\n1,2\n", "b,c\n2\n", |c, l| c.remove_columns(l, 0..1));
    }

    #[test]
    fn sorts_by_a_column() {
        let by = |column, down| move |c: &Cells, l: &[String]| c.sorted(l, column, down);
        let ivy = "ivy,,\"says \"\"hi\"\"\nand climbs\"\n";
        let wanted = format!("name,height,note\noak,2000,old\nrose,120,\"red, or white\"\n{ivy}");
        check(PLANTS, &wanted, by(1, true));
        let wanted = format!("name,height,note\n{ivy}oak,2000,old\nrose,120,\"red, or white\"\n");
        check(PLANTS, &wanted, by(0, false));
        check("n;m\n10;a\n9;b\n;c\n1,000;d", "n;m\n9;b\n10;a\n1,000;d\n;c", by(0, false));
    }

    #[test]
    fn takes_what_spreadsheets_copy() {
        assert_eq!(pasted("a\tb\r\n\"1\n2\"\t3\r\n"), [vec!["a", "b"], vec!["1\n2", "3"]]);
        assert_eq!(pasted("one"), [["one"]]);
    }

    #[test]
    fn large_tables_are_quick() {
        let lines: Vec<String> = (0..300_000).map(|i| format!("{i},name {i},\"a, b\",{}", i * 7)).collect();
        let start = std::time::Instant::now();
        let cells = Cells::new(&lines, false);
        assert_eq!((cells.rows(), cells.columns), (300_000, 4));
        assert!(start.elapsed().as_secs() < 5, "{:?}", start.elapsed());
    }
}

//! A text that is being worked on: its lines, how to change them and take that back, and how it was written in its file,
//! so that saving it changes nothing else.

use std::io;
use std::ops::Range;

/// A place between two letters
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Place {
    pub line: usize,
    /// In bytes from the start of the line
    pub at: usize,
}

impl Place {
    pub fn new(line: usize, at: usize) -> Self {
        Self { line, at }
    }
}

/// How the letters are written as bytes
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Letters {
    /// With the mark that some programs of Windows put in front, or without
    Utf8 {
        marked: bool,
    },
    Utf16 {
        big: bool,
    },
    /// Windows-1252, which most old files in the West use
    Old,
}

#[derive(Clone, Debug)]
struct Change {
    from: Place,
    gone: String,
    new: String,
}

#[derive(Clone, Debug, Default)]
struct Step {
    changes: Vec<Change>,
    before: Option<Range<Place>>,
}

pub struct Buffer {
    lines: Vec<String>,
    /// Lines end as on Windows
    pub returns: bool,
    pub letters: Letters,
    undo: Vec<Step>,
    redo: Vec<Step>,
    /// How many steps there were when it was saved. None if that state is gone.
    saved: Option<usize>,
    /// Typing goes on in the same step.
    typing: bool,
    /// Goes up with every change, those that are taken back as well.
    turn: u64,
}

/// Larger files are for other programs.
pub const LARGEST: u64 = 64 << 20;

/// What was asked for can't be done with this file as a text.
fn no(why: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, why)
}

impl Buffer {
    pub fn read(bytes: &[u8]) -> io::Result<Self> {
        let utf16 = |bytes: &[u8], big: bool| {
            let pairs = bytes.as_chunks::<2>().0.iter();
            let units = pairs.map(|p| if big { u16::from_be_bytes(*p) } else { u16::from_le_bytes(*p) });
            char::decode_utf16(units).collect::<Result<String, _>>().map_err(|_| no("Its letters can't be read"))
        };
        let (text, letters) = match bytes {
            [0xff, 0xfe, rest @ ..] if rest.len() % 2 == 0 => (utf16(rest, false)?, Letters::Utf16 { big: false }),
            [0xfe, 0xff, rest @ ..] if rest.len() % 2 == 0 => (utf16(rest, true)?, Letters::Utf16 { big: true }),
            _ => {
                let marked = bytes.starts_with(b"\xef\xbb\xbf");
                let rest = if marked { &bytes[3..] } else { bytes };
                if rest.contains(&0) {
                    return Err(no("This isn't a text"));
                }
                match std::str::from_utf8(rest) {
                    Ok(text) => (text.to_string(), Letters::Utf8 { marked }),
                    Err(_) => {
                        (encoding_rs::WINDOWS_1252.decode_without_bom_handling(bytes).0.into_owned(), Letters::Old)
                    }
                }
            }
        };
        // Only if all of them do. Otherwise the returns stay letters, so that nothing gets lost.
        let ends = memchr::memchr_iter(b'\n', text.as_bytes()).count();
        let returns = ends > 0 && memchr::memmem::find_iter(text.as_bytes(), b"\r\n").count() == ends;
        let line = |l: &str| if returns { l.strip_suffix('\r').unwrap_or(l) } else { l }.to_string();
        let lines = text.split('\n').map(line).collect();
        Ok(Self { lines, returns, letters, undo: Vec::new(), redo: Vec::new(), saved: Some(0), typing: false, turn: 0 })
    }

    /// As it goes into the file. Also tells whether it had to be written in another way than before, because there are
    /// letters in it now that the old way doesn't have.
    pub fn write(&mut self) -> (Vec<u8>, bool) {
        let text = self.lines.join(if self.returns { "\r\n" } else { "\n" });
        match self.letters {
            Letters::Utf8 { marked: false } => (text.into_bytes(), false),
            Letters::Utf8 { marked: true } => ([b"\xef\xbb\xbf", text.as_bytes()].concat(), false),
            Letters::Utf16 { big } => {
                let units = std::iter::once(0xfeff).chain(text.encode_utf16());
                (units.flat_map(|u| if big { u.to_be_bytes() } else { u.to_le_bytes() }).collect(), false)
            }
            Letters::Old => match encoding_rs::WINDOWS_1252.encode(&text) {
                (bytes, _, false) => (bytes.into_owned(), false),
                _ => {
                    self.letters = Letters::Utf8 { marked: false };
                    (text.into_bytes(), true)
                }
            },
        }
    }

    pub fn is_changed(&self) -> bool {
        self.saved != Some(self.undo.len())
    }

    /// Which state this is, to tell later that it was saved
    pub fn turn(&self) -> u64 {
        self.turn
    }

    /// What there was at a turn is what is in the file.
    pub fn is_saved(&mut self, turn: u64) {
        self.saved = (turn == self.turn).then_some(self.undo.len());
        self.typing = false;
    }

    pub fn lines(&self) -> &[String] {
        &self.lines
    }

    pub fn line(&self, line: usize) -> &str {
        self.lines.get(line).map_or("", |l| l)
    }

    pub fn end(&self) -> Place {
        let line = self.lines.len() - 1;
        Place { line, at: self.lines[line].len() }
    }

    /// The nearest place that is really there
    pub fn valid(&self, place: Place) -> Place {
        let line = place.line.min(self.lines.len() - 1);
        let text = &self.lines[line];
        let mut at = place.at.min(text.len());
        while !text.is_char_boundary(at) {
            at -= 1;
        }
        Place { line, at }
    }

    pub fn text(&self, range: Range<Place>) -> String {
        let (from, to) = (self.valid(range.start), self.valid(range.end));
        if from >= to {
            return String::new();
        }
        if from.line == to.line {
            return self.lines[from.line][from.at..to.at].into();
        }
        let mut out = self.lines[from.line][from.at..].to_string();
        for line in &self.lines[from.line + 1..to.line] {
            out.push('\n');
            out.push_str(line);
        }
        out.push('\n');
        out.push_str(&self.lines[to.line][..to.at]);
        out
    }

    /// Replaces without remembering how it was. Tells where the new text ends.
    fn put(&mut self, range: Range<Place>, new: &str) -> Place {
        self.turn += 1;
        let Range { start, end } = range;
        let rest = self.lines[end.line][end.at..].to_string();
        let mut parts = new.split('\n');
        let first = parts.next().unwrap_or("");
        self.lines[start.line].truncate(start.at);
        self.lines[start.line].push_str(first);
        let mut more: Vec<String> = parts.map(Into::into).collect();
        let last = start.line + more.len();
        let to = Place { line: last, at: more.last().map_or(start.at + first.len(), String::len) };
        more.last_mut().unwrap_or(&mut self.lines[start.line]).push_str(&rest);
        // Most changes stay within a line. Then nothing has to be moved.
        if start.line != end.line || !more.is_empty() {
            self.lines.splice(start.line + 1..=end.line, more);
        }
        to
    }

    /// Starts a new step, which can be taken back by itself.
    pub fn pause(&mut self) {
        self.typing = false;
    }

    /// `selected` is what to select again when this is taken back. `typing` puts it into one step with what was typed
    /// just before.
    pub fn replace(&mut self, range: Range<Place>, new: &str, selected: Range<Place>, typing: bool) -> Place {
        let range = self.valid(range.start)..self.valid(range.end);
        let new = if new.contains('\r') { new.replace("\r\n", "\n").replace('\r', "\n") } else { new.to_string() };
        let gone = self.text(range.clone());
        let from = range.start;
        let to = self.put(range, &new);
        if gone.is_empty() && new.is_empty() {
            return to;
        }
        self.redo.clear();
        if self.saved.is_some_and(|s| s > self.undo.len()) {
            self.saved = None;
        }
        let goes_on = typing && self.typing && self.saved != Some(self.undo.len()) && !new.contains('\n');
        if !goes_on || self.undo.is_empty() {
            self.undo.push(Step { changes: Vec::new(), before: Some(selected) });
        }
        if let Some(step) = self.undo.last_mut() {
            match step.changes.last_mut() {
                // Letters after letters make one longer change.
                Some(last) if goes_on && gone.is_empty() && after(last.from, &last.new) == from => {
                    last.new.push_str(&new)
                }
                _ => step.changes.push(Change { from, gone, new }),
            }
        }
        self.typing = typing;
        to
    }

    /// Several changes in one step. They must not touch each other, and come in order.
    pub fn replace_all(&mut self, all: Vec<(Range<Place>, String)>, selected: Range<Place>) {
        self.pause();
        let mut first = true;
        // From the end, so that the places of those before stay right
        for (range, new) in all.into_iter().rev() {
            self.typing = !first;
            let steps = self.undo.len();
            self.replace(range, &new, selected.clone(), !first);
            if !first && self.undo.len() > steps {
                let step = self.undo.pop().expect("it was just added");
                self.undo[steps - 1].changes.extend(step.changes);
            }
            first = false;
        }
        self.pause();
    }

    /// Takes back the last step. Tells what to select.
    pub fn undo(&mut self) -> Option<Range<Place>> {
        let step = self.undo.pop()?;
        for change in step.changes.iter().rev() {
            self.put(change.from..after(change.from, &change.new), &change.gone);
        }
        let selected = step.before.clone().unwrap_or_default();
        self.redo.push(step);
        self.typing = false;
        Some(selected)
    }

    pub fn redo(&mut self) -> Option<Range<Place>> {
        let step = self.redo.pop()?;
        let mut end = Place::default();
        for change in &step.changes {
            end = self.put(change.from..after(change.from, &change.gone), &change.new);
        }
        self.undo.push(step);
        self.typing = false;
        Some(end..end)
    }

    /// The first line that the last step or its return changed
    pub fn touched(&self) -> usize {
        let last = |s: &Vec<Step>| s.last().and_then(|s| s.changes.iter().map(|c| c.from.line).min());
        last(&self.undo).into_iter().chain(last(&self.redo)).min().unwrap_or(0)
    }

    pub fn before(&self, place: Place) -> Place {
        let text = &self.lines[place.line][..place.at];
        match text.char_indices().rev().find(|(_, c)| !crate::text::is_mark(*c)) {
            Some((at, _)) => Place { at, ..place },
            None if place.line > 0 => Place { line: place.line - 1, at: self.lines[place.line - 1].len() },
            None => Place { at: 0, ..place },
        }
    }

    pub fn after(&self, place: Place) -> Place {
        let text = &self.lines[place.line][place.at..];
        if text.is_empty() {
            return if place.line + 1 < self.lines.len() { Place { line: place.line + 1, at: 0 } } else { place };
        }
        let next = text.char_indices().skip(1).find(|(_, c)| !crate::text::is_mark(*c));
        Place { at: next.map_or(self.lines[place.line].len(), |(i, _)| place.at + i), ..place }
    }

    pub fn word_before(&self, place: Place) -> Place {
        if place.at == 0 {
            return self.before(place);
        }
        let text = self.lines[place.line][..place.at].trim_end();
        let Some(last) = text.chars().next_back() else { return Place { at: 0, ..place } };
        let start =
            text.rfind(|c| !alike(c, last)).map_or(0, |i| i + text[i..].chars().next().map_or(0, char::len_utf8));
        Place { at: start, ..place }
    }

    pub fn word_after(&self, place: Place) -> Place {
        let line = &self.lines[place.line];
        if place.at == line.len() {
            return self.after(place);
        }
        let rest = &line[place.at..];
        let skipped = rest.len() - rest.trim_start().len();
        let rest = &rest[skipped..];
        let Some(first) = rest.chars().next() else { return Place { at: line.len(), ..place } };
        let len = rest.find(|c| !alike(c, first)).unwrap_or(rest.len());
        Place { at: place.at + skipped + len, ..place }
    }

    /// The word around a place
    pub fn word_at(&self, place: Place) -> Range<Place> {
        let line = &self.lines[place.line];
        let next = line[place.at..].chars().next().or_else(|| line[..place.at].chars().next_back());
        let Some(kind) = next else { return place..place };
        let start = line[..place.at].rfind(|c| !alike(c, kind));
        let start = start.map_or(0, |i| i + line[i..].chars().next().map_or(0, char::len_utf8));
        let end = line[place.at..].find(|c| !alike(c, kind)).map_or(line.len(), |i| place.at + i);
        Place { at: start, ..place }..Place { at: end.max(start), ..place }
    }

    /// What this file moves lines in with: a tab, or so many spaces
    pub fn indent(&self) -> String {
        let (mut tabs, mut widths) = (0, [0usize; 9]);
        let mut last = 0;
        for line in self.lines.iter().take(2000) {
            if line.starts_with('\t') {
                tabs += 1;
            }
            let spaces = line.len() - line.trim_start_matches(' ').len();
            if spaces < line.len() {
                if spaces > last && spaces - last <= 8 {
                    widths[spaces - last] += 1;
                }
                last = spaces;
            }
        }
        let best = (2..=8).max_by_key(|n| (widths[*n], 8 - n)).unwrap_or(4);
        match widths[best] {
            n if tabs > n => "\t".into(),
            0 => "    ".into(),
            _ => " ".repeat(best),
        }
    }

    /// Moves lines in, or back out.
    pub fn shift(&mut self, lines: Range<usize>, out: bool, selected: Range<Place>) {
        let step = self.indent();
        let width = if step == "\t" { 4 } else { step.len() };
        let mut all = Vec::new();
        for n in lines {
            let line = self.line(n);
            let start = Place::new(n, 0);
            if !out {
                if !line.is_empty() {
                    all.push((start..start, step.clone()));
                }
            } else if line.starts_with('\t') {
                all.push((start..Place::new(n, 1), String::new()));
            } else {
                let spaces = (line.len() - line.trim_start_matches(' ').len()).min(width);
                if spaces > 0 {
                    all.push((start..Place::new(n, spaces), String::new()));
                }
            }
        }
        self.replace_all(all, selected);
    }

    /// Every place where something stands, up to `most`
    pub fn find(&self, what: &str, exact: bool, most: usize) -> Vec<Range<Place>> {
        if what.is_empty() {
            return Vec::new();
        }
        let Ok(search) = regex::RegexBuilder::new(&regex::escape(what)).case_insensitive(!exact).build() else {
            return Vec::new();
        };
        let lines = self.lines.iter().enumerate();
        let all = lines.flat_map(|(n, line)| {
            search.find_iter(line).map(move |m| Place::new(n, m.start())..Place::new(n, m.end()))
        });
        all.take(most).collect()
    }
}

/// Where a text ends that starts at `from`
fn after(from: Place, text: &str) -> Place {
    match text.rfind('\n') {
        Some(i) => {
            Place { line: from.line + memchr::memchr_iter(b'\n', text.as_bytes()).count(), at: text.len() - i - 1 }
        }
        None => Place { at: from.at + text.len(), ..from },
    }
}

/// Whether two letters belong to the same word, or the same row of signs
fn alike(a: char, b: char) -> bool {
    let kind = |c: char| match c {
        c if c.is_alphanumeric() || c == '_' || crate::text::is_mark(c) => 0,
        c if c.is_whitespace() => 1,
        _ => 2,
    };
    kind(a) == kind(b)
}

/// Where a line is broken so that no piece has more than `most` columns. Breaks after a space, if there is one.
/// `spaces` is how wide a tab is.
pub fn breaks(line: &str, most: usize, spaces: usize) -> Vec<usize> {
    let mut out = Vec::new();
    // Every letter takes at least a byte and at most two columns, so most lines need no closer look.
    if line.len() <= most && !line.contains('\t') {
        return out;
    }
    let (mut column, mut start, mut space) = (0, 0, None);
    for (i, c) in line.char_indices() {
        let width = columns(c, column, spaces);
        // Spaces at the end may hang over.
        if c != ' ' && column + width > most.max(2) && i > start {
            // A very long word is broken in the middle.
            let at = space.filter(|s| *s > start).unwrap_or(i);
            out.push(at);
            let mut again = 0;
            for c in line[at..i].chars() {
                again += columns(c, again, spaces);
            }
            (start, column, space) = (at, again, None);
        }
        column += columns(c, column, spaces);
        if c == ' ' || c == '\t' {
            space = Some(i + c.len_utf8());
        }
    }
    out
}

/// How many columns a letter takes in a font in which all are as wide
pub fn columns(c: char, at: usize, spaces: usize) -> usize {
    match c {
        '\t' => spaces - at % spaces,
        c if crate::text::is_mark(c) => 0,
        '\u{1100}'..='\u{115f}' | '\u{2e80}'..='\u{a4cf}' | '\u{ac00}'..='\u{d7a3}' | '\u{f900}'..='\u{faff}' => 2,
        '\u{fe30}'..='\u{fe6f}' | '\u{ff00}'..='\u{ff60}' | '\u{ffe0}'..='\u{ffe6}' | '\u{1f300}'..='\u{1faff}' => 2,
        '\u{20000}'..='\u{3fffd}' => 2,
        _ => 1,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(line: usize, at: usize) -> Place {
        Place { line, at }
    }

    #[test]
    fn files_stay_as_they_were() {
        for bytes in [
            &b""[..],
            b"one",
            b"one\ntwo\n",
            b"one\r\ntwo\r\n",
            b"mixed\r\nends\nhere\r\n",
            b"\xef\xbb\xbfmarked\n",
            b"\xff\xfeh\0i\0\n\0",
            b"\xfe\xff\0h\0i",
            b"caf\xe9 \x81\x9d\n",
        ] {
            let mut buffer = Buffer::read(bytes).unwrap();
            assert_eq!(buffer.write(), (bytes.to_vec(), false), "{bytes:?}");
        }
        assert!(Buffer::read(b"\0\x01binary").is_err());
        let mut old = Buffer::read(b"caf\xe9\n").unwrap();
        assert_eq!(old.line(0), "café");
        old.replace(at(1, 0)..at(1, 0), "☕", at(1, 0)..at(1, 0), true);
        assert_eq!(old.write(), ("café\n☕".as_bytes().to_vec(), true));
    }

    #[test]
    fn changes_can_be_taken_back() {
        let mut b = Buffer::read(b"one\ntwo\nthree").unwrap();
        let nowhere = at(0, 0)..at(0, 0);
        assert!(!b.is_changed());
        let end = b.replace(at(0, 1)..at(2, 2), "X\nY", at(0, 1)..at(2, 2), false);
        assert_eq!((b.lines().join("|"), end), ("oX|Yree".into(), at(1, 1)));
        for (i, c) in ["a", "b", "c"].iter().enumerate() {
            b.replace(at(1, 1 + i)..at(1, 1 + i), c, at(1, 1 + i)..at(1, 1 + i), true);
        }
        assert_eq!(b.line(1), "Yabcree");
        assert_eq!(b.undo(), Some(at(1, 1)..at(1, 1)), "typed letters are one step");
        assert_eq!(b.undo(), Some(at(0, 1)..at(2, 2)));
        assert_eq!((b.lines().join("|"), b.is_changed(), b.undo()), ("one|two|three".into(), false, None));
        b.redo();
        b.redo();
        assert_eq!((b.lines().join("|"), b.redo()), ("oX|Yabcree".into(), None));
        b.is_saved(b.turn());
        b.undo();
        assert!(b.is_changed());
        b.redo();
        assert!(!b.is_changed());
        b.undo();
        b.replace(nowhere.clone(), "-", nowhere, true);
        b.undo();
        assert!(b.is_changed(), "what was saved can't be reached any more");
    }

    #[test]
    fn many_changes_are_one_step() {
        let mut b = Buffer::read(b"a b a\nb a").unwrap();
        let found = b.find("A", false, 100);
        assert_eq!((found.len(), b.find("A", true, 100).len(), b.find("", true, 9).len()), (3, 0, 0));
        b.replace_all(found.into_iter().map(|r| (r, "long".into())).collect(), Default::default());
        assert_eq!(b.lines().join("|"), "long b long|b long");
        b.undo();
        assert_eq!((b.lines().join("|"), b.is_changed()), ("a b a|b a".into(), false));
        b.redo();
        assert_eq!(b.lines().join("|"), "long b long|b long");
    }

    #[test]
    fn moves_by_letters_and_words() {
        let b = Buffer::read("let x_1 = e\u{301}; // hi\n\n  next".as_bytes()).unwrap();
        assert_eq!(b.word_after(at(0, 0)), at(0, 3));
        assert_eq!(b.word_after(at(0, 3)), at(0, 7));
        assert_eq!(b.word_before(at(0, 7)), at(0, 4));
        assert_eq!(b.after(at(0, 10)), at(0, 13), "an accent belongs to its letter");
        assert_eq!(b.before(at(0, 13)), at(0, 10));
        assert_eq!((b.before(at(1, 0)), b.after(at(1, 0))), (at(0, 20), at(2, 0)));
        assert_eq!((b.before(at(0, 0)), b.after(b.end())), (at(0, 0), b.end()));
        assert_eq!(b.word_at(at(0, 5)), at(0, 4)..at(0, 7));
        assert_eq!(b.word_at(at(1, 0)), at(1, 0)..at(1, 0));
        assert_eq!(b.valid(at(9, 99)), b.end());
    }

    #[test]
    fn moves_lines_in_and_out() {
        let mut b = Buffer::read(b"a:\n  b:\n    c\n\nd").unwrap();
        assert_eq!(b.indent(), "  ");
        b.shift(0..5, false, Default::default());
        assert_eq!(b.lines().join("|"), "  a:|    b:|      c||  d");
        b.shift(0..5, true, Default::default());
        assert_eq!(b.lines().join("|"), "a:|  b:|    c||d");
        b.undo();
        b.undo();
        assert!(!b.is_changed());
        assert_eq!(Buffer::read(b"a\n\tb\n\tc").unwrap().indent(), "\t");
        assert_eq!(Buffer::read(b"a").unwrap().indent(), "    ");
    }

    #[test]
    fn long_lines_break_at_spaces() {
        assert!(breaks("short", 10, 4).is_empty());
        assert_eq!(breaks("one two three four", 9, 4), [8, 14]);
        assert_eq!(breaks("abcdefghijkl", 5, 4), [5, 10]);
        assert_eq!(breaks("日本語日本語", 6, 4), [9]);
        assert_eq!(breaks("\tab cd", 6, 4), [4]);
        let line = "word ".repeat(1000);
        let all = breaks(&line, 80, 4);
        assert_eq!((all.len(), all[0]), (62, 80));
    }

    #[test]
    fn large_texts_are_quick() {
        let text = "let a = 1; // a line like any other\n".repeat(300_000);
        let start = std::time::Instant::now();
        let mut b = Buffer::read(text.as_bytes()).unwrap();
        for i in 0..200 {
            b.replace(at(i, 0)..at(i, 0), "x\n", at(i, 0)..at(i, 0), false);
        }
        assert_eq!(b.lines().len(), 300_201);
        assert!(start.elapsed() < std::time::Duration::from_secs(4), "{:?}", start.elapsed());
    }
}

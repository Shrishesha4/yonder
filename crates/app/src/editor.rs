//! A text or some code to work on. Only the lines in sight are drawn, so large files are as quick as small ones. A text
//! with separators is shown as a table, and stays the same text underneath.

use crate::beside::Beside;
use crate::cells::Change;
use crate::commands::Cancel;
use crate::grid::{Grid, Read};
use crate::icons::{Icon, icon};
use crate::input::{Input, InputEvent};
use crate::jobs::JobEvent;
use crate::sheet::{self, Act, Unsaved, foot};
use crate::state::{Tone, small_change, toast, toast_with, yonder};
use crate::style::{Ui, hue, ui};
use crate::system;
use crate::widgets::{Look, Seen, button, field, tip, tool};
use gpui::{prelude::*, *};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;
use yonder_core::cache::Shelf;
use yonder_core::cells::Cells;
use yonder_core::edit::{self, Buffer, Letters, Place, breaks, columns};
use yonder_core::fs::Meta;
use yonder_core::highlight::Painter;
use yonder_core::ops::{SavedBack, save_back};
use yonder_core::ssh::Lane;
use yonder_core::theme::Theme;
use yonder_core::{Entry, Fs, Location, text};

/// Where the cursor goes
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum To {
    Left,
    Right,
    Up,
    Down,
    WordLeft,
    WordRight,
    Start,
    End,
    Top,
    Bottom,
    PageUp,
    PageDown,
}

#[derive(Clone, PartialEq, Debug, Action)]
#[action(namespace = editor, no_json)]
pub struct Move {
    to: To,
    select: bool,
}

/// Removes from the cursor to there.
#[derive(Clone, PartialEq, Debug, Action)]
#[action(namespace = editor, no_json)]
pub struct Erase(To);

actions!(
    editor,
    [
        NewLine,
        MoveIn,
        MoveOut,
        SelectAll,
        Cut,
        Copy,
        Paste,
        Undo,
        Redo,
        Save,
        Find,
        Replace,
        NextFound,
        LastFound,
        Comment,
        Wrap,
        NextParts,
        Leave,
        ShowCharacterPalette,
    ]
);

pub fn keys(cx: &App) -> Vec<KeyBinding> {
    let c = "Editor";
    // In the fields for finding and replacing as well
    let all = "EditorSheet";
    let mac = cfg!(target_os = "macos");
    let main = if mac { "cmd" } else { "ctrl" };
    let word = if mac { "alt" } else { "ctrl" };
    let mut moves = vec![
        ("left".to_string(), To::Left),
        ("right".into(), To::Right),
        ("up".into(), To::Up),
        ("down".into(), To::Down),
        ("home".into(), To::Start),
        ("end".into(), To::End),
        ("pageup".into(), To::PageUp),
        ("pagedown".into(), To::PageDown),
        (format!("{word}-left"), To::WordLeft),
        (format!("{word}-right"), To::WordRight),
        (format!("{main}-home"), To::Top),
        (format!("{main}-end"), To::Bottom),
    ];
    if mac {
        let more = [
            ("cmd-left", To::Start),
            ("cmd-right", To::End),
            ("cmd-up", To::Top),
            ("cmd-down", To::Bottom),
            ("ctrl-a", To::Start),
            ("ctrl-e", To::End),
        ];
        moves.extend(more.map(|(k, to)| (k.to_string(), to)));
    }
    let key = |stroke: &str, action: Box<dyn Action>, context: &str| crate::commands::key(stroke, action, context, cx);
    let mut keys = Vec::new();
    for (stroke, to) in moves {
        let (before, last) =
            stroke.rsplit_once('-').map_or((String::new(), &stroke[..]), |(b, l)| (format!("{b}-"), l));
        keys.push(key(&stroke, Box::new(Move { to, select: false }), c));
        keys.push(key(&format!("{before}shift-{last}"), Box::new(Move { to, select: true }), c));
    }
    keys.extend([
        key("backspace", Box::new(Erase(To::Left)), c),
        key("shift-backspace", Box::new(Erase(To::Left)), c),
        key("delete", Box::new(Erase(To::Right)), c),
        key(&format!("{word}-backspace"), Box::new(Erase(To::WordLeft)), c),
        key(&format!("{word}-delete"), Box::new(Erase(To::WordRight)), c),
        key("enter", Box::new(NewLine), c),
        key("shift-enter", Box::new(NewLine), c),
        key("tab", Box::new(MoveIn), c),
        key("shift-tab", Box::new(MoveOut), c),
        key(&format!("{main}-a"), Box::new(SelectAll), c),
        key(&format!("{main}-c"), Box::new(Copy), c),
        key(&format!("{main}-x"), Box::new(Cut), c),
        key(&format!("{main}-v"), Box::new(Paste), c),
        key(&format!("{main}-z"), Box::new(Undo), c),
        key(&format!("{main}-shift-z"), Box::new(Redo), c),
        key(&format!("{main}-/"), Box::new(Comment), c),
        key(&format!("{main}-s"), Box::new(Save), all),
        key(&format!("{main}-f"), Box::new(Find), all),
        key(&format!("{main}-g"), Box::new(NextFound), all),
        key(&format!("{main}-shift-g"), Box::new(LastFound), all),
        key("f3", Box::new(NextFound), all),
        key("shift-f3", Box::new(LastFound), all),
        key("alt-z", Box::new(Wrap), all),
        key(&format!("{main}-shift-v"), Box::new(NextParts), all),
        key(&format!("{main}-w"), Box::new(Leave), all),
    ]);
    if mac {
        keys.extend([
            key("cmd-backspace", Box::new(Erase(To::Start)), c),
            key("cmd-alt-f", Box::new(Replace), all),
            key("ctrl-cmd-space", Box::new(ShowCharacterPalette), c),
        ]);
    } else {
        keys.extend([key("ctrl-y", Box::new(Redo), c), key("ctrl-h", Box::new(Replace), all)]);
    }
    keys
}

/// How many rows each line takes on the screen
struct Rows {
    /// Columns in a row
    most: usize,
    /// The first row of each line, and after them the number of all rows
    starts: Vec<u32>,
}

/// How wide a tab is
const TAB: usize = 4;
/// Longer lines are always broken: nobody can draw a line of a million letters.
const LONGEST: usize = 2000;

impl Rows {
    fn new(lines: &[String], most: usize) -> Self {
        let mut this = Self { most: most.clamp(8, LONGEST), starts: vec![0] };
        this.redo(lines, 0);
        this
    }

    fn height(&self, line: &str) -> u32 {
        // Letters take at least as many bytes as columns, apart from tabs.
        if line.len() <= self.most && memchr::memchr(b'\t', line.as_bytes()).is_none() {
            return 1;
        }
        breaks(line, self.most, TAB).len() as u32 + 1
    }

    /// Counts again from a line on.
    fn redo(&mut self, lines: &[String], from: usize) {
        self.starts.truncate(from.min(lines.len()) + 1);
        let mut at = self.starts.last().copied().unwrap_or(0);
        for line in &lines[self.starts.len() - 1..] {
            at += self.height(line);
            self.starts.push(at);
        }
    }

    /// Only this line changed, and none came or went.
    fn redo_one(&mut self, lines: &[String], line: usize) {
        let (old, new) = (self.starts[line + 1] - self.starts[line], self.height(&lines[line]));
        if old != new {
            self.starts[line + 1..].iter_mut().for_each(|s| *s = *s + new - old);
        }
    }

    fn count(&self) -> usize {
        self.starts.last().copied().unwrap_or(1) as usize
    }

    /// Which line a row belongs to, and which of its rows it is
    fn line_at(&self, row: usize) -> (usize, usize) {
        let row = row.min(self.count().saturating_sub(1));
        let line = self.starts.partition_point(|s| *s as usize <= row).saturating_sub(1);
        (line, row - self.starts[line] as usize)
    }

    /// The part of a line in one of its rows
    fn part(&self, text: &str, nth: usize) -> Range<usize> {
        if self.height(text) == 1 {
            return 0..text.len();
        }
        let at = breaks(text, self.most, TAB);
        let from = if nth == 0 { 0 } else { at.get(nth - 1).copied().unwrap_or(text.len()) };
        from..at.get(nth).copied().unwrap_or(text.len())
    }

    /// The row in which a place is
    fn row_of(&self, text: &str, place: Place) -> usize {
        let start = self.starts[place.line.min(self.starts.len() - 2)] as usize;
        if self.height(text) == 1 {
            return start;
        }
        start + breaks(text, self.most, TAB).iter().filter(|b| **b <= place.at).count()
    }
}

/// A part of a line as it is drawn: with spaces for tabs, and signs for what can't be seen
struct Drawn {
    text: String,
    /// Where the drawn text runs apart from the real one: from here on in the real one, and there in the drawn one
    jumps: Vec<(usize, usize)>,
}

impl Drawn {
    fn new(part: &str) -> Self {
        let mut text = String::with_capacity(part.len());
        let (mut jumps, mut column) = (Vec::new(), 0);
        for (i, c) in part.char_indices() {
            let wide = columns(c, column, TAB);
            match c {
                '\t' => (0..wide).for_each(|_| text.push(' ')),
                c if c.is_control() => text.push('�'),
                c => text.push(c),
            }
            column += wide;
            let next = i + c.len_utf8();
            if c.is_control() {
                jumps.push((next, text.len()));
            }
        }
        Self { text, jumps }
    }

    fn to_drawn(&self, at: usize) -> usize {
        let jump = self.jumps.partition_point(|j| j.0 <= at);
        match jump.checked_sub(1).map(|j| self.jumps[j]) {
            Some((real, drawn)) => drawn + at - real,
            None => at,
        }
    }

    fn to_real(&self, at: usize) -> usize {
        let jump = self.jumps.partition_point(|j| j.1 <= at);
        let (real, drawn) = jump.checked_sub(1).map_or((0, 0), |j| self.jumps[j]);
        // Inside of a tab, the nearer side
        match self.jumps.get(jump) {
            Some(&(next, end)) if at - drawn + real >= next - 1 => {
                let start = end - (end - drawn - (next - 1 - real));
                if at * 2 >= start + end { next } else { next - 1 }
            }
            _ => real + at - drawn,
        }
    }
}

struct Shown {
    row: usize,
    line: usize,
    part: Range<usize>,
    drawn: Drawn,
    shaped: ShapedLine,
}

impl Shown {
    fn x(&self, at: usize) -> Pixels {
        self.shaped.x_for_index(self.drawn.to_drawn(at.clamp(self.part.start, self.part.end) - self.part.start))
    }
}

struct Search {
    what: Entity<Input>,
    with: Entity<Input>,
    replaces: bool,
    exact: bool,
    found: Vec<Range<Place>>,
    /// There are more than were looked for.
    more: bool,
    _events: Vec<Subscription>,
}

const MOST_FOUND: usize = 20_000;

#[derive(Clone, Copy, PartialEq)]
enum Pull {
    Select,
    Bar,
}

pub struct Editor {
    focus: FocusHandle,
    place: Location,
    seen: Meta,
    buffer: Buffer,
    painter: Painter,
    theme: Rc<Theme>,
    /// Where the selection began, and where the cursor is
    anchor: Place,
    cursor: Place,
    /// The column that going up and down keeps to
    goal: Option<usize>,
    /// What an input method is still working on
    marked: Option<Range<Place>>,
    rows: Rows,
    wrap: bool,
    /// Nothing may be changed there.
    locked: bool,
    /// The first row in sight, and how far the text is pushed to the left
    top: f64,
    left: f32,
    widest: f32,
    /// The cursor has to come into sight. True for the middle.
    reveal: Option<bool>,
    bounds: Bounds<Pixels>,
    cell: Size<Pixels>,
    shown: Vec<Shown>,
    pull: Option<Pull>,
    pointer: Point<Pixels>,
    search: Option<Search>,
    saving: bool,
    /// What the text looks like, for those that look like something
    beside: Option<Entity<Beside>>,
    parts: Parts,
    /// Where the text was when the page beside it last went there
    led: f64,
    /// The text as rows and cells, while it is shown as a table
    table: Option<(Entity<Grid>, Cells, Subscription)>,
}

impl Focusable for Editor {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.table.as_ref().map_or(&self.focus, |(grid, ..)| &grid.read(cx).focus).clone()
    }
}

/// Opens a file here, or in another program if it isn't a text.
pub fn open(place: Location, entry: Entry, line: Option<u32>, window: &mut Window, cx: &mut App) {
    if entry.size > edit::LARGEST {
        return system::open_at(place, entry, line, cx);
    }
    let what = format!("You don't have the rights to read “{}”.", place.name());
    let path = place.path.clone();
    let read = move |fs: &dyn Fs| {
        let meta = fs.stat(&path, true)?;
        if meta.size > edit::LARGEST {
            return Err(std::io::Error::other("This file is too large for the editor"));
        }
        let mut data = Vec::with_capacity(meta.size as usize);
        // Files in /proc claim to be empty but aren't.
        std::io::Read::read_to_end(&mut std::io::Read::take(fs.reader(&path)?, edit::LARGEST), &mut data)?;
        Ok((Buffer::read(&data), meta, fs.read_only()))
    };
    let work = small_change(&place, Lane::Browse, what, read, cx);
    let handle = window.window_handle();
    cx.spawn(async move |cx| {
        let (read, by) = work.await;
        let _ = handle.update(cx, |_, window, cx| match read {
            // Stopped by the person
            Err(e) if yonder_core::fs::is_stopped(&e) => {}
            Err(e) => toast(Tone::Bad, crate::folder::plain(&e), None, cx),
            Ok((Err(_), ..)) => system::open(place, entry, true, cx),
            Ok((Ok(buffer), seen, locked)) => {
                let place = Location { source: by, ..place };
                let view = cx.new(|cx| Editor::new(place.clone(), buffer, seen, locked, cx));
                if crate::written::written(&place.path).is_some() {
                    // Beside each other they need some room.
                    let wide = window.viewport_size().width > ui(cx).px(1000.);
                    let parts = if wide { Parts::Both } else { Parts::Text };
                    view.update(cx, |this, cx| this.show_parts(parts, window, cx));
                }
                if is_table(&place.path) {
                    view.update(cx, |this, cx| this.show_table(cx));
                }
                if let Some(line) = line {
                    view.update(cx, |this, cx| this.go_to_line(line as usize, cx));
                }
                let (changed, saving) = (view.clone(), view.clone());
                let unsaved = Unsaved {
                    name: place.name().into(),
                    is_there: Rc::new(move |cx| changed.read(cx).buffer.is_changed()),
                    save: Rc::new(move |then, window, cx| {
                        saving.update(cx, |this, cx| this.save(false, Some(then), window, cx));
                    }),
                };
                sheet::open_with_work(view, unsaved, window, cx);
            }
        });
    })
    .detach();
}

/// What is in sight of a text that looks like something
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Parts {
    Text,
    Both,
    Page,
}

/// Whether a file's name says that it has cells
fn is_table(path: &Path) -> bool {
    let ending = path.extension().unwrap_or_default().to_string_lossy().to_lowercase();
    ["csv", "tsv", "tab"].contains(&&ending[..])
}

/// Texts that weren't saved yet are kept here while they are on their way.
fn drafts() -> PathBuf {
    Shelf::new("drafts").dir
}

pub fn write_draft(data: &[u8], place: &Location) -> std::io::Result<PathBuf> {
    let dir = drafts();
    system::private_dir(&dir)?;
    let name = place.path.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let path = dir.join(format!("{}-{name}", Shelf::key(&[&place.to_string()])));
    yonder_core::config::write_whole(&path, data)?;
    Ok(path)
}

/// What starts a comment that goes to the end of the line
fn comment_of(path: &Path) -> &'static str {
    let ending = path.extension().unwrap_or_default().to_string_lossy().to_lowercase();
    match &ending[..] {
        "rs" | "js" | "mjs" | "cjs" | "ts" | "tsx" | "jsx" | "go" | "c" | "h" | "cc" | "cpp" | "hpp" | "swift"
        | "kt" | "java" | "dart" | "php" | "cs" | "scss" | "less" | "zig" | "proto" | "scala" | "jsonc" | "svelte"
        | "vue" | "groovy" | "m" | "mm" | "typ" => "//",
        "sql" | "lua" | "hs" | "elm" | "adb" => "--",
        "tex" | "erl" => "%",
        "el" | "clj" | "lisp" | "asm" | "ini" => ";",
        "vim" => "\"",
        "bat" | "cmd" => "REM",
        _ => "#",
    }
}

impl Editor {
    fn new(place: Location, buffer: Buffer, seen: Meta, locked: bool, cx: &mut Context<Self>) -> Self {
        let theme = ui(cx).theme.clone();
        let name = place.path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let code = !matches!(
            place.path.extension().unwrap_or_default().to_string_lossy().to_lowercase().as_str(),
            "txt" | "md" | "markdown" | "log" | "rst" | "adoc" | "org" | "tex" | "csv" | ""
        );
        Self {
            focus: cx.focus_handle(),
            painter: Painter::new(&name, buffer.line(0), &theme),
            theme,
            rows: Rows::new(buffer.lines(), 100),
            place,
            seen,
            buffer,
            anchor: Place::default(),
            cursor: Place::default(),
            goal: None,
            marked: None,
            wrap: !code,
            locked,
            top: 0.,
            left: 0.,
            widest: 0.,
            reveal: None,
            bounds: Bounds::default(),
            cell: Size::default(),
            shown: Vec::new(),
            pull: None,
            pointer: Point::default(),
            search: None,
            saving: false,
            table: None,
            beside: None,
            parts: Parts::Text,
            led: 0.,
        }
    }

    // ---- What it looks like

    fn show_parts(&mut self, parts: Parts, window: &mut Window, cx: &mut Context<Self>) {
        let Some(kind) = crate::written::written(&self.place.path) else { return };
        self.parts = parts;
        if parts == Parts::Text {
            self.beside = None;
        } else if self.beside.is_none() {
            let (place, this) = (self.place.clone(), cx.weak_entity());
            // The text is only put together when it is drawn, not with every letter.
            let text = move |cx: &App| this.upgrade().map(|t| t.read(cx).buffer.lines().join("\n"));
            self.beside = Some(cx.new(|cx| Beside::new(kind, place, Rc::new(text), cx)));
        }
        window.focus(&self.focus, cx);
        cx.notify();
    }

    /// Lets the page beside the text know what was typed.
    fn tell_beside(&mut self, cx: &mut Context<Self>) {
        if let Some(beside) = &self.beside {
            beside.update(cx, |b, cx| b.changed(cx));
        }
    }

    /// Takes the page to where the text is.
    fn lead_beside(&mut self, cx: &mut Context<Self>) {
        if let Some(beside) = &self.beside {
            let most = (self.rows.count() as f64 - self.seen_rows()).max(1.);
            let line = self.rows.line_at(self.top as usize).0;
            let part = (self.top / most) as f32;
            beside.clone().update(cx, |b, cx| b.go_to(line, part, cx));
        }
    }

    #[cfg(feature = "tour")]
    pub fn beside(&self) -> Option<&Entity<Beside>> {
        self.beside.as_ref()
    }

    // ---- As a table

    fn show_table(&mut self, cx: &mut Context<Self>) {
        let ending = self.place.path.extension().unwrap_or_default().to_string_lossy().to_lowercase();
        let cells = Cells::new(self.buffer.lines(), ending != "csv");
        let this = cx.weak_entity();
        let read = move |rows: Range<usize>, cx: &App| {
            let Some(this) = this.upgrade() else { return Default::default() };
            let this = this.read(cx);
            let Some((_, cells, _)) = &this.table else { return Default::default() };
            let lines = this.buffer.lines();
            let all = cells.rows();
            ((all, cells.columns), rows.take_while(|r| *r < all).map(|r| cells.row(lines, r)).collect())
        };
        let grid = cx.new(|cx| Grid::new(Read::Live(std::sync::Arc::new(read)), cx));
        let events = cx.subscribe(&grid, |this, _, change, cx| this.change_table(change, cx));
        let at = cells.at(self.buffer.lines(), self.cursor);
        grid.update(cx, |grid, cx| grid.select_cell(at, false, cx));
        self.table = Some((grid, cells, events));
        cx.notify();
    }

    /// Shows a table as its text, and back.
    fn toggle_table(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((grid, ..)) = &self.table {
            grid.clone().update(cx, |grid, cx| grid.finish(window, cx));
            // What was typed last arrives before the table goes.
            cx.defer_in(window, |this, window, cx| {
                let Some((grid, cells, _)) = this.table.take() else { return };
                if let Some((row, column)) = grid.read(cx).cursor() {
                    let place = cells.place(this.buffer.lines(), row.min(cells.rows().saturating_sub(1)), column);
                    this.select(place, true, cx);
                }
                window.focus(&this.focus, cx);
                cx.notify();
            });
        } else {
            self.show_table(cx);
            window.focus(&self.focus_handle(cx), cx);
        }
    }

    fn change_table(&mut self, change: &Change, cx: &mut Context<Self>) {
        match change {
            Change::Undo => return self.step(true, cx),
            Change::Redo => return self.step(false, cx),
            _ => {}
        }
        if !self.may_change(cx) {
            return;
        }
        let Some((_, cells, _)) = &self.table else { return };
        let lines = self.buffer.lines();
        let changes = match change {
            Change::Set(new) => cells.set(lines, new.clone()),
            Change::AddRows { before, count } => cells.add_rows(lines, *before, *count),
            Change::RemoveRows(rows) => cells.remove_rows(lines, rows.clone()),
            Change::AddColumn { before } => cells.add_column(lines, *before),
            Change::RemoveColumns(columns) => cells.remove_columns(lines, columns.clone()),
            Change::Sort { column, descending } => cells.sorted(lines, *column, *descending),
            Change::Undo | Change::Redo => return,
        };
        let Some(first) = changes.first().map(|c| c.0.start) else { return };
        self.buffer.replace_all(changes, first..first);
        self.changed_widely(cx);
    }

    /// Looks for the rows and cells again, after something changed from this line on.
    fn follow_table(&mut self, from: usize, cx: &mut Context<Self>) {
        if let Some((grid, cells, _)) = &mut self.table {
            cells.redo(self.buffer.lines(), from);
            grid.update(cx, |_, cx| cx.notify());
        }
    }

    /// Puts the table's cursor where the text's is.
    fn mark_in_table(&mut self, cx: &mut Context<Self>) {
        if let Some((grid, cells, _)) = &self.table {
            let at = cells.at(self.buffer.lines(), self.selected().start);
            grid.clone().update(cx, |grid, cx| grid.select_cell(at, false, cx));
        }
    }

    #[cfg(feature = "tour")]
    pub fn table(&self) -> Option<&Entity<Grid>> {
        self.table.as_ref().map(|t| &t.0)
    }

    #[cfg(feature = "tour")]
    pub fn whole(&self) -> String {
        self.buffer.text(Place::default()..self.buffer.end())
    }

    #[cfg(feature = "tour")]
    pub fn lines(&self) -> usize {
        self.buffer.lines().len()
    }

    fn selected(&self) -> Range<Place> {
        self.anchor.min(self.cursor)..self.anchor.max(self.cursor)
    }

    fn put_cursor(&mut self, to: Place, select: bool, cx: &mut Context<Self>) {
        if let Some(beside) = &self.beside {
            beside.update(cx, |b, cx| b.select_none(cx));
        }
        self.cursor = self.buffer.valid(to);
        if !select {
            self.anchor = self.cursor;
        }
        self.goal = None;
        self.reveal = Some(false);
        self.buffer.pause();
        cx.notify();
    }

    fn select(&mut self, range: Range<Place>, middle: bool, cx: &mut Context<Self>) {
        self.anchor = self.buffer.valid(range.start);
        self.cursor = self.buffer.valid(range.end);
        self.goal = None;
        self.reveal = Some(middle);
        self.buffer.pause();
        self.mark_in_table(cx);
        cx.notify();
    }

    pub fn go_to_line(&mut self, line: usize, cx: &mut Context<Self>) {
        let at = Place::new(line.saturating_sub(1), 0);
        self.select(at..at, true, cx);
    }

    // ---- Changing

    /// Whether something may be changed. If not, says so.
    fn may_change(&self, cx: &mut Context<Self>) -> bool {
        if self.locked {
            toast(Tone::Plain, format!("{} is read-only", self.place.source.label()), None, cx);
        }
        !self.locked
    }

    fn change(&mut self, range: Range<Place>, new: &str, typing: bool, cx: &mut Context<Self>) {
        if !self.may_change(cx) {
            return;
        }
        let (before, selected) = (self.buffer.lines().len(), self.selected());
        let (from, one) = (range.start.line, range.start.line == range.end.line);
        let end = self.buffer.replace(range, new, selected, typing);
        if one && self.buffer.lines().len() == before {
            self.rows.redo_one(self.buffer.lines(), from);
        } else {
            self.rows.redo(self.buffer.lines(), from);
        }
        self.painter.changed(from);
        self.follow_table(from, cx);
        self.tell_beside(cx);
        (self.anchor, self.cursor) = (end, end);
        self.marked = None;
        self.settle(cx);
    }

    /// After every change
    fn settle(&mut self, cx: &mut Context<Self>) {
        self.goal = None;
        self.reveal = Some(false);
        self.look_again(cx);
        cx.notify();
    }

    /// After changes in several places
    fn changed_widely(&mut self, cx: &mut Context<Self>) {
        let from = self.buffer.touched();
        self.rows.redo(self.buffer.lines(), from);
        self.painter.changed(from);
        self.follow_table(from, cx);
        self.tell_beside(cx);
        self.marked = None;
        self.settle(cx);
    }

    fn erase(&mut self, to: To, cx: &mut Context<Self>) {
        let mut range = self.selected();
        if range.is_empty() {
            let there = self.target(to);
            range = self.cursor.min(there)..self.cursor.max(there);
        }
        if !range.is_empty() {
            // A row of deleted letters is one step.
            self.change(range, "", matches!(to, To::Left | To::Right), cx);
        }
    }

    fn new_line(&mut self, cx: &mut Context<Self>) {
        let range = self.selected();
        let line = &self.buffer.line(range.start.line)[..range.start.at];
        let mut new = String::from("\n");
        new.extend(line.chars().take_while(|c| *c == ' ' || *c == '\t'));
        // After an opening bracket, one step further in
        let opens = line.trim_end().ends_with(['{', '[', '(']);
        if opens {
            let rest = &self.buffer.line(range.end.line)[range.end.at..];
            let closes = rest.starts_with(['}', ']', ')']);
            let same = new.clone();
            new.push_str(&self.buffer.indent());
            if closes {
                let at = Place::new(range.start.line + 1, new.len() - 1);
                self.change(range, &(new + &same), false, cx);
                if !self.locked {
                    self.put_cursor(at, false, cx);
                }
                return;
            }
        }
        self.change(range, &new, false, cx);
    }

    /// The lines that are selected, without the last one if nothing of it is
    fn selected_lines(&self) -> Range<usize> {
        let range = self.selected();
        let last =
            if range.end.at == 0 && range.end.line > range.start.line { range.end.line } else { range.end.line + 1 };
        range.start.line..last
    }

    fn shift(&mut self, out: bool, cx: &mut Context<Self>) {
        let selected = self.selected();
        if !out && selected.start.line == selected.end.line {
            let step = self.buffer.indent();
            return self.change(selected, &step, false, cx);
        }
        if !self.may_change(cx) {
            return;
        }
        let lines = self.selected_lines();
        let was = lines.clone().map(|l| self.buffer.line(l).len()).collect::<Vec<_>>();
        self.buffer.shift(lines.clone(), out, selected);
        // What was selected stays so, and moves along.
        for place in [&mut self.anchor, &mut self.cursor] {
            if let Some(was) = lines.contains(&place.line).then(|| was[place.line - lines.start]) {
                let now = self.buffer.line(place.line).len();
                place.at = if place.at == 0 && !out { 0 } else { (place.at + now).saturating_sub(was) };
            }
        }
        self.changed_widely(cx);
    }

    /// Makes comments out of the lines that are selected, or takes the signs away again.
    fn comment(&mut self, cx: &mut Context<Self>) {
        if !self.may_change(cx) {
            return;
        }
        let sign = comment_of(&self.place.path);
        let lines: Vec<usize> = self.selected_lines().filter(|l| !self.buffer.line(*l).trim().is_empty()).collect();
        let space = |l: usize| {
            let text = self.buffer.line(l);
            text.len() - text.trim_start().len()
        };
        let all = lines.iter().all(|l| self.buffer.line(*l).trim_start().starts_with(sign));
        let least = lines.iter().map(|l| space(*l)).min().unwrap_or(0);
        let changes = lines.iter().map(|&l| {
            if all {
                let from = space(l);
                let after = &self.buffer.line(l)[from + sign.len()..];
                let more = usize::from(after.starts_with(' '));
                (Place::new(l, from)..Place::new(l, from + sign.len() + more), String::new())
            } else {
                (Place::new(l, least)..Place::new(l, least), format!("{sign} "))
            }
        });
        let changes: Vec<_> = changes.collect();
        if changes.is_empty() {
            return;
        }
        let selected = self.selected();
        self.buffer.replace_all(changes, selected);
        (self.anchor, self.cursor) = (self.buffer.valid(self.anchor), self.buffer.valid(self.cursor));
        self.changed_widely(cx);
    }

    fn step(&mut self, back: bool, cx: &mut Context<Self>) {
        let selected = if back { self.buffer.undo() } else { self.buffer.redo() };
        if let Some(selected) = selected {
            self.anchor = self.buffer.valid(selected.start);
            self.cursor = self.buffer.valid(selected.end);
            self.changed_widely(cx);
            self.mark_in_table(cx);
        }
    }

    fn copy(&mut self, cut: bool, cx: &mut Context<Self>) {
        // What is selected on the page beside it was selected last.
        if !cut && self.beside.as_ref().is_some_and(|b| b.update(cx, |b, cx| b.copy(cx))) {
            return;
        }
        let mut range = self.selected();
        if range.is_empty() {
            // The whole line, with its end
            let line = range.start.line;
            let last = line + 1 >= self.buffer.lines().len();
            range = Place::new(line, 0)..if last { self.buffer.end() } else { Place::new(line + 1, 0) };
        }
        let text = self.buffer.text(range.clone());
        if text.is_empty() {
            return;
        }
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        if cut {
            self.change(range, "", false, cx);
        }
    }

    // ---- Moving about

    /// The part of its line in which the cursor's row is
    fn row_part(&self, place: Place) -> Range<usize> {
        let text = self.buffer.line(place.line);
        let row = self.rows.row_of(text, place) - self.rows.starts[place.line] as usize;
        self.rows.part(text, row)
    }

    fn target(&self, to: To) -> Place {
        let now = self.cursor;
        let text = self.buffer.line(now.line);
        let page = (f32::from(self.bounds.size.height) / f32::from(self.cell.height).max(1.)) as isize - 2;
        match to {
            To::Left => self.buffer.before(now),
            To::Right => self.buffer.after(now),
            To::WordLeft => self.buffer.word_before(now),
            To::WordRight => self.buffer.word_after(now),
            To::Up => self.rows_away(-1),
            To::Down => self.rows_away(1),
            To::PageUp => self.rows_away(-page.max(1)),
            To::PageDown => self.rows_away(page.max(1)),
            To::Top => Place::default(),
            To::Bottom => self.buffer.end(),
            To::Start => {
                let part = self.row_part(now);
                // First to where the text begins, and then to the edge
                let first = text.len() - text.trim_start().len();
                let edge = if part.start == 0 && now.at != first && first < part.end { first } else { part.start };
                Place::new(now.line, edge)
            }
            To::End => {
                let part = self.row_part(now);
                // The very end of a row that goes on belongs to the next one.
                let end = if part.end < text.len() {
                    self.buffer.before(Place::new(now.line, part.end)).at
                } else {
                    part.end
                };
                Place::new(now.line, end)
            }
        }
    }

    fn column(&self, place: Place) -> usize {
        let part = self.row_part(place);
        let text = &self.buffer.line(place.line)[part.start..place.at.max(part.start)];
        text.chars().fold(0, |at, c| at + columns(c, at, TAB))
    }

    fn rows_away(&self, by: isize) -> Place {
        let now = self.rows.row_of(self.buffer.line(self.cursor.line), self.cursor) as isize;
        let to = now + by;
        if to < 0 {
            return Place::default();
        }
        if to as usize >= self.rows.count() {
            return self.buffer.end();
        }
        let goal = self.goal.unwrap_or_else(|| self.column(self.cursor));
        let (line, nth) = self.rows.line_at(to as usize);
        let text = self.buffer.line(line);
        let part = self.rows.part(text, nth);
        let (mut column, mut at) = (0, part.start);
        for (i, c) in text[part.clone()].char_indices() {
            let next = column + columns(c, column, TAB);
            // The nearer side of a wide letter
            if next + column > goal * 2 && next > goal {
                break;
            }
            (column, at) = (next, part.start + i + c.len_utf8());
        }
        if at == part.end && part.end < text.len() {
            at = self.buffer.before(Place::new(line, at)).at;
        }
        self.buffer.valid(Place::new(line, at))
    }

    fn go(&mut self, to: To, select: bool, cx: &mut Context<Self>) {
        let selected = self.selected();
        if !select && !selected.is_empty() && matches!(to, To::Left | To::Right) {
            let at = if to == To::Left { selected.start } else { selected.end };
            return self.put_cursor(at, false, cx);
        }
        let goal = matches!(to, To::Up | To::Down | To::PageUp | To::PageDown)
            .then(|| self.goal.unwrap_or_else(|| self.column(self.cursor)));
        self.put_cursor(self.target(to), select, cx);
        self.goal = goal;
    }

    fn place_at(&self, at: Point<Pixels>) -> Place {
        let row = f32::from(at.y - self.bounds.top()) as f64 / f32::from(self.cell.height).max(1.) as f64 + self.top;
        if row < 0. {
            return Place::default();
        }
        if row as usize >= self.rows.count() {
            return self.buffer.end();
        }
        let Some(shown) = self.shown.iter().find(|s| s.row == row as usize) else {
            let (line, nth) = self.rows.line_at(row as usize);
            return Place::new(line, self.rows.part(self.buffer.line(line), nth).start);
        };
        let x = at.x - self.text_left();
        let mut to = shown.part.start + shown.drawn.to_real(shown.shaped.closest_index_for_x(x));
        if to >= shown.part.end && shown.part.end < self.buffer.line(shown.line).len() {
            to = self.buffer.before(Place::new(shown.line, shown.part.end)).at;
        }
        self.buffer.valid(Place::new(shown.line, to))
    }

    fn numbers(&self) -> Pixels {
        let digits = self.buffer.lines().len().max(1).ilog10() as f32 + 1.;
        self.cell.width * (digits.max(2.) + 2.5)
    }

    fn text_left(&self) -> Pixels {
        self.bounds.left() + self.numbers() - px(self.left)
    }

    fn seen_rows(&self) -> f64 {
        f32::from(self.bounds.size.height) as f64 / f32::from(self.cell.height).max(1.) as f64
    }

    fn scroll_to(&mut self, top: f64, left: f32) {
        // The last line can be scrolled up to the middle.
        let most = (self.rows.count() as f64 - self.seen_rows() / 2.).max(0.);
        self.top = top.clamp(0., if self.rows.count() as f64 <= self.seen_rows() { 0. } else { most });
        let room = f32::from(self.bounds.size.width - self.numbers());
        self.left = left.clamp(0., (self.widest - room + 40.).max(0.));
    }

    // ---- Finding

    fn search(&mut self, replaces: bool, window: &mut Window, cx: &mut Context<Self>) {
        let selected = self.selected();
        let word = (selected.start.line == selected.end.line).then(|| self.buffer.text(selected));
        if self.search.is_none() {
            let what = cx.new(|cx| Input::new("Find", "Find, or :120 for a line", window, cx));
            let with = cx.new(|cx| Input::new("Replace with", "Replace with", window, cx));
            let events = vec![
                cx.subscribe_in(&what, window, |this, _, event, _, cx| match event {
                    InputEvent::Changed => {
                        this.look_again(cx);
                        this.nearest(cx);
                    }
                    InputEvent::Submitted => this.next(false, cx),
                    InputEvent::Left => {}
                }),
                cx.subscribe_in(&with, window, |this, _, event, _, cx| {
                    if *event == InputEvent::Submitted {
                        this.replace_one(cx);
                    }
                }),
            ];
            self.search =
                Some(Search { what, with, replaces, exact: false, found: Vec::new(), more: false, _events: events });
        }
        let Some(search) = &mut self.search else { return };
        search.replaces |= replaces;
        let what = search.what.clone();
        what.update(cx, |i, cx| {
            if let Some(word) = word.filter(|w| !w.is_empty()) {
                i.set_text(word, cx);
            }
            i.select(0..usize::MAX, cx);
        });
        window.focus(&what.focus_handle(cx), cx);
        self.look_again(cx);
        cx.notify();
    }

    fn end_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search = None;
        window.focus(&self.focus_handle(cx), cx);
        cx.notify();
    }

    fn look_again(&mut self, cx: &mut Context<Self>) {
        let Some(search) = &mut self.search else { return };
        let what = search.what.read(cx).text().to_string();
        search.found = match what.is_empty() || what.strip_prefix(':').is_some_and(|n| n.parse::<usize>().is_ok()) {
            true => Vec::new(),
            false => self.buffer.find(&what, search.exact, MOST_FOUND),
        };
        search.more = search.found.len() >= MOST_FOUND;
        cx.notify();
    }

    /// Shows the first one from the cursor on, while the person is still typing what to find.
    fn nearest(&mut self, cx: &mut Context<Self>) {
        let Some(search) = &self.search else { return };
        let line = search.what.read(cx).text().strip_prefix(':').and_then(|n| n.parse().ok());
        if let Some(line) = line {
            return self.go_to_line(line, cx);
        }
        let from = self.selected().start;
        let at = search.found.partition_point(|f| f.start < from);
        if let Some(found) = search.found.get(at).or(search.found.first()).cloned() {
            self.select(found, true, cx);
        }
    }

    fn next(&mut self, back: bool, cx: &mut Context<Self>) {
        let Some(search) = self.search.as_ref().filter(|s| !s.found.is_empty()) else { return };
        let (now, found) = (self.selected(), &search.found);
        let to = if back {
            found.partition_point(|f| f.start < now.start).checked_sub(1).unwrap_or(found.len() - 1)
        } else {
            let after = if now.is_empty() { now.start } else { Place::new(now.start.line, now.start.at + 1) };
            found.partition_point(|f| f.start < after) % found.len()
        };
        self.select(found[to].clone(), true, cx);
    }

    fn replace_one(&mut self, cx: &mut Context<Self>) {
        let Some(search) = &self.search else { return };
        let (now, with) = (self.selected(), search.with.read(cx).text().to_string());
        if search.found.contains(&now) {
            self.change(now, &with, false, cx);
        }
        self.next(false, cx);
    }

    fn replace_everywhere(&mut self, cx: &mut Context<Self>) {
        if !self.may_change(cx) {
            return;
        }
        let Some(search) = &self.search else { return };
        let (what, with) = (search.what.read(cx).text().to_string(), search.with.read(cx).text().to_string());
        if what.is_empty() {
            return;
        }
        // All of them, not only those that are marked
        let found = self.buffer.find(&what, search.exact, usize::MAX);
        let count = found.len();
        if count == 0 {
            return;
        }
        let selected = self.selected();
        self.buffer.replace_all(found.into_iter().map(|f| (f, with.clone())).collect(), selected);
        self.cursor = self.buffer.valid(self.cursor);
        self.anchor = self.cursor;
        self.changed_widely(cx);
        let times = if count == 1 { "once".into() } else { format!("{} times", text::count(count)) };
        toast(Tone::Good, format!("Replaced {times}"), None, cx);
    }

    // ---- Saving

    fn save(&mut self, force: bool, then: Option<Act>, window: &mut Window, cx: &mut Context<Self>) {
        if self.saving || !self.may_change(cx) {
            return;
        }
        if !self.buffer.is_changed() && !force {
            if let Some(then) = then {
                window.defer(cx, then);
            }
            return;
        }
        self.buffer.pause();
        let turn = self.buffer.turn();
        let (data, converted) = self.buffer.write();
        self.saving = true;
        let (place, path) = (self.place.clone(), self.place.path.clone());
        let seen = (!force).then_some(self.seen);
        let what = format!("You don't have the rights to save “{}”.", place.name());
        let at = place.clone();
        // It is on this disk before the original is touched, so nothing is lost if that breaks off.
        let data = std::sync::Arc::new(data);
        let work = move |fs: &dyn Fs| {
            let draft = write_draft(&data, &at)?;
            let saved = save_back(&draft, fs, &path, seen.as_ref())?;
            let _ = std::fs::remove_file(&draft);
            Ok(saved)
        };
        let work = small_change(&place, Lane::Transfer, what, work, cx);
        cx.spawn_in(window, async move |this, cx| {
            let (result, _) = work.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.saving = false;
                match result {
                    Ok(SavedBack::Saved(meta)) => {
                        this.seen = meta;
                        this.buffer.is_saved(turn);
                        if converted {
                            let text = "Saved as UTF-8, because its old letters don't have all of these";
                            toast(Tone::Plain, text, None, cx);
                        }
                        if let Some(parent) = place.parent() {
                            let jobs = yonder(cx).jobs.clone();
                            jobs.update(cx, |_, cx| cx.emit(JobEvent::Changed(vec![parent])));
                        }
                        if let Some(then) = then {
                            window.defer(cx, then);
                        }
                    }
                    Ok(SavedBack::Changed(_)) => this.changed_elsewhere(then, window, cx),
                    Err(e) if yonder_core::fs::is_stopped(&e) => {}
                    Err(e) => {
                        let detail = format!("{} What you wrote is still here.", crate::folder::plain(&e));
                        toast_with(Tone::Bad, format!("{} was not saved", place.name()), Some(detail.into()), None, cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Something else changed the file while it was open here.
    fn changed_elsewhere(&mut self, then: Option<Act>, window: &mut Window, cx: &mut Context<Self>) {
        let this = cx.weak_entity();
        let again = this.clone();
        let save = move |window: &mut Window, cx: &mut App| {
            let _ = this.update(cx, |this, cx| this.save(true, then, window, cx));
        };
        let read = move |window: &mut Window, cx: &mut App| {
            let _ = again.update(cx, |this, cx| this.read_again(window, cx));
        };
        let title = format!("“{}” was changed by something else", self.place.name());
        let text = "You can save what you have here over it, or read the new one, which drops what you changed here.";
        sheet::ask(title, text, ("Save mine", Box::new(save)), ("Read the new one", Box::new(read)), window, cx);
    }

    fn read_again(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let path = self.place.path.clone();
        let read = move |fs: &dyn Fs| {
            let meta = fs.stat(&path, true)?;
            Ok((Buffer::read(&fs.read_range(&path, 0, edit::LARGEST.min(meta.size) as usize)?)?, meta))
        };
        let what = format!("You don't have the rights to read “{}”.", self.place.name());
        let work = small_change(&self.place, Lane::Browse, what, read, cx);
        cx.spawn_in(window, async move |this, cx| {
            let (read, _) = work.await;
            let _ = this.update(cx, |this, cx| match read {
                Ok((buffer, meta)) => {
                    (this.buffer, this.seen) = (buffer, meta);
                    this.rows.redo(this.buffer.lines(), 0);
                    this.painter.changed(0);
                    (this.anchor, this.cursor) = (this.buffer.valid(this.cursor), this.buffer.valid(this.cursor));
                    this.settle(cx);
                }
                Err(e) => toast(Tone::Bad, crate::folder::plain(&e), None, cx),
            });
        })
        .detach();
    }

    // ---- Drawing

    /// Works out what is in sight.
    fn prepare(&mut self, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut Context<Self>) -> Painted {
        let ui = ui(cx);
        let style = window.text_style();
        let size = style.font_size.to_pixels(window.rem_size());
        let font = style.font();
        let id = window.text_system().resolve_font(&font);
        let wide = window.text_system().ch_advance(id, size).unwrap_or(size * 0.6);
        self.bounds = bounds;
        self.cell = gpui::size(wide, window.line_height());

        // How many columns there are changes with the window.
        let room = bounds.size.width - self.numbers() - px(18.);
        let most = if self.wrap { (room / wide) as usize } else { LONGEST };
        if self.rows.most != most.clamp(8, LONGEST) {
            // What is at the top stays there.
            let (line, _) = self.rows.line_at(self.top as usize);
            let inside = self.top - self.rows.starts[line] as f64;
            self.rows = Rows::new(self.buffer.lines(), most);
            self.top = self.rows.starts[line] as f64 + inside.min(1.);
        }
        if self.pull == Some(Pull::Select) {
            // Past the edge it goes on by itself.
            let (above, below) = (bounds.top() - self.pointer.y, self.pointer.y - bounds.bottom());
            let by = if above > px(0.) { -f32::from(above) } else { f32::from(below).max(0.) };
            if by != 0. {
                self.scroll_to(self.top + (by / 60.).clamp(-3., 3.) as f64, self.left);
                window.request_animation_frame();
            }
        }
        let cursor_row = self.rows.row_of(self.buffer.line(self.cursor.line), self.cursor);
        if let Some(middle) = self.reveal {
            let (seen, row) = (self.seen_rows(), cursor_row as f64);
            let near = if seen > 8. { 2. } else { 0. };
            if row < self.top + near || row > self.top + seen - 2. - near {
                let to = if middle {
                    row - seen / 2.
                } else if row < self.top + near {
                    row - near
                } else {
                    row - seen + 2. + near
                };
                self.scroll_to(to, self.left);
            }
        }
        self.scroll_to(self.top, self.left);

        let first = self.top as usize;
        let last = (self.top + self.seen_rows()).ceil() as usize + 1;
        let last = last.min(self.rows.count());
        if !Rc::ptr_eq(&self.theme, &ui.theme) && *self.theme != *ui.theme {
            let name = self.place.path.file_name().unwrap_or_default().to_string_lossy().into_owned();
            self.painter = Painter::new(&name, self.buffer.line(0), &ui.theme);
        }
        self.theme = ui.theme.clone();
        let to = self.rows.line_at(last.saturating_sub(1)).0 + 1;
        if !self.painter.paint(self.buffer.lines(), to, Duration::from_millis(6)) {
            window.request_animation_frame();
        }

        let usual = hue(ui.theme.code_text);
        let mut shown = Vec::with_capacity(last - first);
        for row in first..last {
            let (line, nth) = self.rows.line_at(row);
            let text = self.buffer.line(line);
            let part = self.rows.part(text, nth);
            let drawn = Drawn::new(&text[part.clone()]);
            let mut runs: Vec<TextRun> = Vec::new();
            let mut at = 0;
            let mut push = |len: usize, color: Hsla, bold: bool, italic: bool| {
                if len == 0 {
                    return;
                }
                let mut font = font.clone();
                if bold {
                    font.weight = FontWeight::BOLD;
                }
                if italic {
                    font.style = FontStyle::Italic;
                }
                runs.push(TextRun { len, font, color, background_color: None, underline: None, strikethrough: None });
            };
            for span in self.painter.spans(line) {
                let (from, to) = (span.range.start.max(part.start), span.range.end.min(part.end));
                if from >= to {
                    continue;
                }
                let (from, to) = (drawn.to_drawn(from - part.start), drawn.to_drawn(to - part.start));
                if from < at || to <= from {
                    continue;
                }
                push(from - at, usual, false, false);
                push(to - from, hue(span.color), span.bold, span.italic);
                at = to;
            }
            push(drawn.text.len() - at, usual, false, false);
            let shaped = window.text_system().shape_line(drawn.text.clone().into(), size, &runs, None);
            self.widest = self.widest.max(f32::from(shaped.width()));
            shown.push(Shown { row, line, part, drawn, shaped });
        }
        self.shown = shown;

        let seen = self.shown.iter().find(|s| s.row == cursor_row);
        if self.reveal.take().is_some()
            && let Some(x) = seen.map(|s| f32::from(s.x(self.cursor.at)))
        {
            let room = f32::from(bounds.size.width - self.numbers()) - 24.;
            if x < self.left {
                self.scroll_to(self.top, x - 60.);
            } else if x > self.left + room {
                self.scroll_to(self.top, x - room + 60.);
            }
        }
        self.painted(&ui, cursor_row)
    }

    fn painted(&self, ui: &Rc<Ui>, cursor_row: usize) -> Painted {
        let (selected, left) = (self.selected(), self.text_left());
        let mut out = Painted {
            numbers: self.numbers(),
            cell: self.cell,
            left,
            lines: Vec::new(),
            back: Vec::new(),
            cursor: None,
            marked: Vec::new(),
            bar: None,
        };
        let top_of = |row: usize| self.bounds.top() + self.cell.height * (row as f64 - self.top) as f32;
        let text_left = self.bounds.left() + self.numbers();
        for s in &self.shown {
            let top = top_of(s.row);
            let end = s.part.end >= self.buffer.line(s.line).len();
            let boxed = |range: &Range<Place>, color: Hsla| {
                let from = if range.start.line < s.line { s.part.start } else { range.start.at.max(s.part.start) };
                let to = if range.end.line > s.line { s.part.end } else { range.end.at.min(s.part.end) };
                let goes_on = range.end.line > s.line && range.start <= Place::new(s.line, s.part.end) && end;
                if range.start.line > s.line || range.end.line < s.line || (from >= to && !goes_on) || from > s.part.end
                {
                    return None;
                }
                // The end of a line is something that can be selected too.
                let more = if goes_on { self.cell.width * 0.6 } else { px(0.) };
                let (a, b) = (left + s.x(from), left + s.x(to) + more);
                let at = Bounds::from_corners(point(a.max(text_left), top), point(b, top + self.cell.height));
                (b > text_left).then(|| fill(at, color))
            };
            if s.row == cursor_row && selected.is_empty() {
                let at = Bounds::new(point(text_left, top), size(self.bounds.size.width, self.cell.height));
                out.back.push(fill(at, ui.muted.opacity(0.07)));
            }
            if let Some(search) = &self.search {
                let from = search.found.partition_point(|f| f.end.line < s.line);
                let found = search.found[from..].iter().take_while(|f| f.start.line <= s.line);
                out.back.extend(found.filter_map(|f| boxed(f, ui.warning.opacity(0.28))));
            }
            if !selected.is_empty() {
                out.back.extend(boxed(&selected, ui.accent.opacity(0.32)));
            }
            if let Some(marked) = &self.marked {
                out.marked.extend(boxed(marked, ui.accent).map(|mut q| {
                    q.bounds.origin.y += self.cell.height - px(3.);
                    q.bounds.size.height = px(1.5);
                    q
                }));
            }
            if s.row == cursor_row {
                let x = left + s.x(self.cursor.at);
                if x >= text_left - px(1.) {
                    let at = Bounds::new(point(x, top + px(1.)), size(px(1.8), self.cell.height - px(2.)));
                    out.cursor = Some(fill(at, ui.accent));
                }
            }
            let number = (s.part.start == 0).then_some(s.line + 1);
            out.lines.push((top, number, s.shaped.clone(), s.line == self.cursor.line));
        }
        let (seen, all) = (self.seen_rows(), self.rows.count() as f64 + self.seen_rows() / 2.);
        if self.rows.count() as f64 > seen {
            let height = self.bounds.size.height;
            let long = (height * (seen / all) as f32).max(px(28.));
            let at = (height - long) * (self.top / (all - seen)).min(1.) as f32;
            let at = point(self.bounds.right() - px(9.), self.bounds.top() + at);
            out.bar = Some(Bounds::new(at, size(px(6.), long)));
        }
        out
    }

    fn pull_bar(&mut self, at: Point<Pixels>, cx: &mut Context<Self>) {
        let part = ((at.y - self.bounds.top()) / self.bounds.size.height) as f64;
        self.scroll_to(part * self.rows.count() as f64 - self.seen_rows() / 2., self.left);
        cx.notify();
    }
}

struct Painted {
    numbers: Pixels,
    cell: Size<Pixels>,
    left: Pixels,
    /// Top, number, text, and whether the cursor is there
    lines: Vec<(Pixels, Option<usize>, ShapedLine, bool)>,
    back: Vec<PaintQuad>,
    cursor: Option<PaintQuad>,
    marked: Vec<PaintQuad>,
    bar: Option<Bounds<Pixels>>,
}

impl Painted {
    fn paint(self, bounds: Bounds<Pixels>, focused: bool, ui: &Rc<Ui>, window: &mut Window, cx: &mut App) {
        let style = window.text_style();
        let size = style.font_size.to_pixels(window.rem_size());
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            for (top, number, _, here) in &self.lines {
                let Some(number) = number else { continue };
                let color = if *here { ui.text } else { ui.muted.opacity(0.55) };
                let number = number.to_string();
                let run = TextRun {
                    len: number.len(),
                    font: style.font(),
                    color,
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                };
                let line = window.text_system().shape_line(number.into(), size, &[run], None);
                let at = point(bounds.left() + self.numbers - self.cell.width * 1.5 - line.width(), *top);
                let _ = line.paint(at, self.cell.height, TextAlign::Left, None, window, cx);
            }
            let inside = Bounds::from_corners(point(bounds.left() + self.numbers, bounds.top()), bounds.bottom_right());
            self.back.into_iter().for_each(|q| window.paint_quad(q));
            // The cursor may stand a little over the edge.
            let inside = inside.extend(Edges { left: px(1.), ..Default::default() });
            window.with_content_mask(Some(ContentMask { bounds: inside }), |window| {
                for (top, _, line, _) in &self.lines {
                    let _ = line.paint(point(self.left, *top), self.cell.height, TextAlign::Left, None, window, cx);
                }
                self.marked.into_iter().for_each(|q| window.paint_quad(q));
            });
            if focused && let Some(cursor) = self.cursor {
                window.paint_quad(cursor);
            }
            if let Some(bar) = self.bar {
                window.paint_quad(fill(bar, ui.muted.opacity(0.4)).corner_radii(px(3.)));
            }
        });
    }
}

/// Input methods only get to know the line in which the cursor is.
impl Editor {
    fn to_utf16(&self, at: usize) -> usize {
        let line = self.buffer.line(self.cursor.line);
        line[..at.min(line.len())].encode_utf16().count()
    }

    fn of_utf16(&self, range: &Range<usize>) -> Range<Place> {
        let line = self.buffer.line(self.cursor.line);
        let find = |wanted: usize| {
            let mut count = 0;
            for (i, c) in line.char_indices() {
                if count >= wanted {
                    return i;
                }
                count += c.len_utf16();
            }
            line.len()
        };
        Place::new(self.cursor.line, find(range.start))..Place::new(self.cursor.line, find(range.end))
    }

    fn line_utf16(&self, range: &Range<Place>) -> Range<usize> {
        let end = |p: Place, other: usize| if p.line == self.cursor.line { self.to_utf16(p.at) } else { other };
        end(range.start, 0)..end(range.end, usize::MAX).min(self.to_utf16(usize::MAX))
    }
}

impl EntityInputHandler for Editor {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        actual: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.of_utf16(&range);
        *actual = Some(self.line_utf16(&range));
        Some(self.buffer.text(range))
    }

    fn selected_text_range(&mut self, _: bool, _: &mut Window, _: &mut Context<Self>) -> Option<UTF16Selection> {
        Some(UTF16Selection { range: self.line_utf16(&self.selected()), reversed: self.cursor < self.anchor })
    }

    fn set_selected_text_range(&mut self, range: Range<usize>, window: &mut Window, cx: &mut Context<Self>) {
        let range = self.of_utf16(&range);
        self.select(range, false, cx);
        window.notify_text_selection_changed(&self.focus);
    }

    fn text_length_utf16(&mut self, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        Some(self.to_utf16(usize::MAX))
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked.as_ref().map(|m| self.line_utf16(m))
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.marked = None;
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range.map(|r| self.of_utf16(&r)).or(self.marked.clone()).unwrap_or(self.selected());
        self.change(range, text, true, cx);
        window.notify_text_input_changed(&self.focus);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        selected: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range.map(|r| self.of_utf16(&r)).or(self.marked.clone()).unwrap_or(self.selected());
        let start = range.start;
        self.change(range, text, true, cx);
        if self.locked {
            return;
        }
        self.marked = (!text.is_empty()).then_some(start..self.cursor);
        if let Some(inside) = selected {
            let from = self.to_utf16(start.at);
            let to = self.of_utf16(&(from + inside.start..from + inside.end));
            (self.anchor, self.cursor) = (to.start, to.end);
        }
        window.notify_text_input_changed(&self.focus);
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range: Range<usize>,
        _: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let range = self.of_utf16(&range);
        let shown = self.shown.iter().find(|s| s.line == range.start.line && s.part.end >= range.start.at)?;
        let top = self.bounds.top() + self.cell.height * (shown.row as f64 - self.top) as f32;
        let left = self.text_left();
        let from = point(left + shown.x(range.start.at), top);
        Some(Bounds::from_corners(from, point(left + shown.x(range.end.at), top + self.cell.height)))
    }

    fn selection_bounds_for_range(
        &mut self,
        range: Range<usize>,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<Bounds<Pixels>> {
        self.bounds_for_range(range, bounds, window, cx).into_iter().collect()
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        let place = self.place_at(point);
        (place.line == self.cursor.line).then(|| self.to_utf16(place.at))
    }
}

impl Editor {
    fn search_bar(&self, ui: &Rc<Ui>, cx: &mut Context<Self>) -> Option<Div> {
        let search = self.search.as_ref()?;
        let now = self.selected();
        let at = search.found.binary_search_by(|f| f.start.cmp(&now.start)).ok().map(|i| i + 1);
        let typed = !search.what.read(cx).text().is_empty();
        let count = match (search.found.len(), at) {
            (0, _) if typed => "Nothing found".to_string(),
            (0, _) => String::new(),
            (n, Some(at)) => format!("{} of {}{}", text::count(at), text::count(n), if search.more { "+" } else { "" }),
            (n, None) => format!("{}{}", text::count(n), if search.more { "+" } else { "" }),
        };
        let line = || div().flex().items_center().gap_1();
        let find = line()
            .child(field(ui, false).flex_1().child(search.what.clone()))
            .child(div().flex_none().w(ui.px(110.)).px_2().text_size(ui.small()).text_color(ui.muted).child(count))
            .child(
                sheet::choice("exact", "Aa", search.exact, ui)
                    .aria_label("Large and small letters matter")
                    .tooltip(tip("Large and small letters matter"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(search) = &mut this.search {
                            search.exact = !search.exact;
                        }
                        this.look_again(cx);
                    })),
            )
            .child(
                tool("found-before", Icon::up, false, ui)
                    .aria_label("The one before")
                    .on_click(cx.listener(|this, _, _, cx| this.next(true, cx))),
            )
            .child(
                tool("found-after", Icon::down, false, ui)
                    .aria_label("The next one")
                    .on_click(cx.listener(|this, _, _, cx| this.next(false, cx))),
            )
            .child(
                tool("end-search", Icon::close, false, ui)
                    .aria_label("Close the search")
                    .on_click(cx.listener(|this, _, window, cx| this.end_search(window, cx))),
            );
        let replace = search.replaces.then(|| {
            line()
                .child(field(ui, false).flex_1().child(search.with.clone()))
                .child(
                    button("replace-one", "Replace", Look::Plain, ui)
                        .on_click(cx.listener(|this, _, _, cx| this.replace_one(cx))),
                )
                .child(
                    button("replace-all", "Replace all", Look::Plain, ui)
                        .seen("replace-all")
                        .on_click(cx.listener(|this, _, _, cx| this.replace_everywhere(cx))),
                )
        });
        let bar = div().flex().flex_none().flex_col().gap_1().px_3().py_2().border_b_1().border_color(ui.border);
        Some(bar.child(find).children(replace))
    }
}

impl Render for Editor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let ui = ui(cx);
        let view = cx.entity();
        let (prepare, focus, base) = (view.clone(), self.focus.clone(), ui.clone());
        if self.beside.is_some() && self.top as usize != self.led as usize {
            self.led = self.top;
            let this = view.clone();
            window.defer(cx, move |_, cx| this.update(cx, |this, cx| this.lead_beside(cx)));
        }
        let changed = self.buffer.is_changed();
        let canvas = canvas(
            move |bounds, window, cx| prepare.update(cx, |this, cx| this.prepare(bounds, window, cx)),
            move |bounds, painted: Painted, window, cx| {
                window.handle_input(&focus, ElementInputHandler::new(bounds, view.clone()), cx);
                let focused = focus.is_focused(window);
                painted.paint(bounds, focused, &base, window, cx);
            },
        );
        let area = div()
            .id("text")
            .seen("editor")
            .key_context("Editor")
            .track_focus(&self.focus)
            .role(Role::MultilineTextInput)
            .aria_label("The text")
            .relative()
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_hidden()
            .cursor(CursorStyle::IBeam)
            .font_family(ui.mono.clone())
            .text_size(ui.size * 0.95)
            .line_height(ui.size * 1.55)
            .child(canvas.absolute().size_full())
            .on_action(cx.listener(|this, m: &Move, _, cx| this.go(m.to, m.select, cx)))
            .on_action(cx.listener(|this, e: &Erase, _, cx| this.erase(e.0, cx)))
            .on_action(cx.listener(|this, _: &NewLine, _, cx| this.new_line(cx)))
            .on_action(cx.listener(|this, _: &MoveIn, _, cx| this.shift(false, cx)))
            .on_action(cx.listener(|this, _: &MoveOut, _, cx| this.shift(true, cx)))
            .on_action(cx.listener(|this, _: &SelectAll, _, cx| {
                (this.anchor, this.cursor) = (Place::default(), this.buffer.end());
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &Copy, _, cx| this.copy(false, cx)))
            .on_action(cx.listener(|this, _: &Cut, _, cx| this.copy(true, cx)))
            .on_action(cx.listener(|this, _: &Paste, _, cx| {
                if let Some(text) = cx.read_from_clipboard().and_then(|c| c.text()) {
                    this.change(this.selected(), &text, false, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &Undo, _, cx| this.step(true, cx)))
            .on_action(cx.listener(|this, _: &Redo, _, cx| this.step(false, cx)))
            .on_action(cx.listener(|this, _: &Comment, _, cx| this.comment(cx)))
            .on_action(|_: &ShowCharacterPalette, window, _| window.show_character_palette())
            .on_scroll(cx.listener(|this, e: &ScrollEvent, _, cx| {
                let by = e.delta.pixel_delta(this.cell.height);
                let rows = f32::from(by.y) as f64 / f32::from(this.cell.height).max(1.) as f64;
                let across = if this.wrap { 0. } else { f32::from(by.x) };
                this.scroll_to(this.top - rows, this.left - across);
                cx.stop_propagation();
                cx.notify();
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, e: &MouseDownEvent, window, cx| {
                    window.focus(&this.focus, cx);
                    this.pointer = e.position;
                    cx.stop_propagation();
                    if e.position.x > this.bounds.right() - px(12.) && this.rows.count() as f64 > this.seen_rows() {
                        this.pull = Some(Pull::Bar);
                        return this.pull_bar(e.position, cx);
                    }
                    this.pull = Some(Pull::Select);
                    let at = this.place_at(e.position);
                    let numbers = e.position.x < this.bounds.left() + this.numbers();
                    if e.modifiers.shift {
                        this.put_cursor(at, true, cx);
                    } else if numbers || e.click_count >= 3 {
                        let last = at.line + 1 >= this.buffer.lines().len();
                        let end = if last { this.buffer.end() } else { Place::new(at.line + 1, 0) };
                        (this.anchor, this.cursor) = (Place::new(at.line, 0), end);
                        cx.notify();
                    } else if e.click_count == 2 {
                        let word = this.buffer.word_at(at);
                        (this.anchor, this.cursor) = (word.start, word.end);
                        cx.notify();
                    } else {
                        this.put_cursor(at, false, cx);
                    }
                    window.notify_text_selection_changed(&this.focus);
                }),
            )
            .on_mouse_up(MouseButton::Left, cx.listener(|this, _, _, _| this.pull = None))
            .on_mouse_up_out(MouseButton::Left, cx.listener(|this, _, _, _| this.pull = None));
        // The pointer may leave the text while something is being selected.
        let follow = cx.listener(|this: &mut Self, e: &MouseMoveEvent, _, cx| {
            if e.pressed_button != Some(MouseButton::Left) {
                return;
            }
            this.pointer = e.position;
            match this.pull {
                Some(Pull::Bar) => this.pull_bar(e.position, cx),
                Some(Pull::Select) if e.position != this.pointer || this.place_at(e.position) != this.cursor => {
                    this.cursor = this.place_at(e.position);
                    this.goal = None;
                    cx.notify();
                }
                _ => {}
            }
        });

        let selected = self.selected();
        let column = self.buffer.line(self.cursor.line)[..self.cursor.at].chars().count() + 1;
        let mut about = format!("Line {}, column {column}", text::count(self.cursor.line + 1));
        if let Some((grid, ..)) = &self.table {
            about = grid.read(cx).about();
        } else if !selected.is_empty() {
            let count = self.buffer.text(selected).chars().count();
            about += &format!("  ({} selected)", text::count(count));
        }
        let letters = match self.buffer.letters {
            Letters::Utf8 { .. } => "UTF-8",
            Letters::Utf16 { .. } => "UTF-16",
            Letters::Old => "Windows-1252",
        };
        let small = |t: String| div().flex_none().text_size(ui.small()).text_color(ui.muted).child(t);
        let tools = [
            ("undo", Icon::undo, "Undo", Box::new(Undo) as Box<dyn Action>),
            ("find", Icon::search, "Find", Box::new(Find)),
            ("replace", Icon::replace, "Find and replace", Box::new(Replace)),
        ]
        .map(|(id, which, name, action)| {
            let focus = self.focus_handle(cx);
            tool(id, which, false, &ui).aria_label(name).tooltip(tip(name)).on_click(move |_, window, cx| {
                window.focus(&focus, cx);
                window.dispatch_action(action.boxed_clone(), cx);
            })
        });
        let title = self.place.name();
        let detail = self.place.parent().map(|p| yonder(cx).short(&p)).unwrap_or_default();
        let head = div()
            .flex()
            .flex_none()
            .items_center()
            .gap_2()
            .h(ui.px(44.))
            .pl_4()
            .pr_2()
            .border_b_1()
            .border_color(ui.border)
            .child(icon(Icon::pencil, ui.px(17.), ui.accent))
            .child(div().flex_none().font_weight(FontWeight::SEMIBOLD).child(title))
            .when(changed, |d| d.child(div().flex_none().size(px(7.)).rounded_full().bg(ui.accent)))
            .when(self.locked, |d| d.child(icon(Icon::lock, ui.px(14.), ui.warning)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_ellipsis_start()
                    .text_size(ui.small())
                    .text_color(ui.muted)
                    .child(detail),
            )
            .children(tools)
            .children(is_table(&self.place.path).then(|| {
                let (which, name) = match self.table.is_some() {
                    true => (Icon::log, "Show it as text"),
                    false => (Icon::table, "Show it as a table"),
                };
                tool("as-text", which, false, &ui)
                    .seen("as-text")
                    .aria_label(name)
                    .tooltip(tip(name))
                    .on_click(cx.listener(|this, _, window, cx| this.toggle_table(window, cx)))
            }))
            .children(crate::written::written(&self.place.path).map(|_| {
                let one = |id: &'static str, which: Icon, name: &'static str, parts: Parts| {
                    tool(id, which, self.parts == parts, &ui)
                        .seen(id)
                        .aria_label(name)
                        .tooltip(tip(name))
                        .on_click(cx.listener(move |this, _, window, cx| this.show_parts(parts, window, cx)))
                };
                div()
                    .flex()
                    .flex_none()
                    .rounded(ui.radius)
                    .border_1()
                    .border_color(ui.border)
                    .child(one("only-text", Icon::log, "Only the text", Parts::Text))
                    .child(one("both", Icon::columns, "The text and what it looks like", Parts::Both))
                    .child(one("only-page", Icon::eye, "Only what it looks like", Parts::Page))
            }))
            .children(self.table.is_none().then(|| {
                tool("wrap", Icon::wrap, self.wrap, &ui)
                    .aria_label("Break long lines")
                    .tooltip(tip("Break long lines"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.wrap = !this.wrap;
                        this.left = 0.;
                        cx.notify();
                    }))
            }))
            .child(
                button("save-text", if self.saving { "Saving…" } else { "Save" }, Look::Main, &ui)
                    .when(!changed, |d| d.opacity(0.5))
                    .on_click(cx.listener(|this, _, window, cx| this.save(false, None, window, cx))),
            )
            .child(
                tool("close-sheet", Icon::close, false, &ui)
                    .aria_label("Close")
                    .on_click(|_, window, cx| sheet::close(window, cx)),
            );
        let _ = window;
        div()
            .key_context("EditorSheet")
            .flex()
            .flex_col()
            .size_full()
            .on_mouse_move(follow)
            .on_action(cx.listener(|this, _: &Cancel, window, cx| {
                if this.search.is_some() {
                    this.end_search(window, cx);
                } else {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, _: &Save, window, cx| this.save(false, None, window, cx)))
            .on_action(cx.listener(|this, _: &Find, window, cx| this.search(false, window, cx)))
            .on_action(cx.listener(|this, _: &Replace, window, cx| this.search(true, window, cx)))
            .on_action(cx.listener(|this, _: &NextFound, _, cx| this.next(false, cx)))
            .on_action(cx.listener(|this, _: &LastFound, _, cx| this.next(true, cx)))
            .on_action(cx.listener(|this, _: &Wrap, _, cx| {
                this.wrap = !this.wrap;
                this.left = 0.;
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &NextParts, window, cx| {
                let next = match this.parts {
                    Parts::Text => Parts::Both,
                    Parts::Both => Parts::Page,
                    Parts::Page => Parts::Text,
                };
                this.show_parts(next, window, cx);
            }))
            .on_action(|_: &Leave, window, cx| sheet::close(window, cx))
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| {
                if let Some(search) = this.search.as_ref().filter(|s| s.replaces) {
                    let fields = [search.what.clone(), search.with.clone()];
                    if fields.iter().any(|f| f.focus_handle(cx).is_focused(window)) {
                        sheet::tab(&[&fields[0], &fields[1]], e, window, cx);
                    }
                }
            }))
            .child(head)
            .children(self.search_bar(&ui, cx))
            .map(|d| match &self.table {
                Some((grid, ..)) => d.child(div().flex_1().min_h_0().child(grid.clone())),
                None => match self.beside.clone().filter(|_| self.parts != Parts::Text) {
                    None => d.child(area),
                    Some(page) if self.parts == Parts::Page => {
                        let (all, copied) = (page.clone(), page.clone());
                        let page = div()
                            .key_context("Editor")
                            .track_focus(&self.focus)
                            .on_action(move |_: &SelectAll, _, cx| all.update(cx, |b, cx| b.select_all(cx)))
                            .on_action(move |_: &Copy, _, cx| _ = copied.update(cx, |b, cx| b.copy(cx)))
                            .child(page);
                        d.child(page.flex_1().min_h_0())
                    }
                    Some(page) => {
                        let half = || div().flex().flex_col().flex_1().min_w_0().h_full();
                        let page = half().border_l_1().border_color(ui.border).child(page);
                        d.child(div().flex().flex_1().min_h_0().child(half().child(area)).child(page))
                    }
                },
            })
            .child(
                foot(&ui)
                    .min_h(ui.px(30.))
                    .py_1()
                    .child(small(about))
                    .child(div().flex_1())
                    .child(small(match &self.table {
                        Some((_, cells, _)) => match cells.separator {
                            ',' => "Commas between cells".into(),
                            ';' => "Semicolons between cells".into(),
                            '\t' => "Tabs between cells".into(),
                            other => format!("{other} between cells"),
                        },
                        None => self.painter.language().unwrap_or("Plain text").to_string(),
                    }))
                    .child(small(letters.into()))
                    .when(self.buffer.returns, |d| d.child(small("Windows line ends".into()))),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{Drawn, Rows};
    use yonder_core::edit::Place;

    #[test]
    fn tabs_are_drawn_as_spaces() {
        let d = Drawn::new("a\tb");
        assert_eq!(d.text, "a   b");
        assert_eq!([0, 1, 2, 3].map(|i| d.to_drawn(i)), [0, 1, 4, 5]);
        assert_eq!([0, 1, 2, 3, 4, 5].map(|i| d.to_real(i)), [0, 1, 1, 2, 2, 3]);
        let d = Drawn::new("\t\tx");
        assert_eq!([0, 1, 2, 3].map(|i| d.to_drawn(i)), [0, 4, 8, 9]);
        assert_eq!([0, 1, 3, 4, 5, 7, 8, 9].map(|i| d.to_real(i)), [0, 0, 1, 1, 1, 2, 2, 3]);
    }

    #[test]
    fn rows_follow_the_lines() {
        let lines = |t: &str| t.split('\n').map(String::from).collect::<Vec<_>>();
        let mut text = lines("one two three\nfour\n\nfive six seven eight");
        let mut rows = Rows::new(&text, 8);
        assert_eq!(rows.starts, [0, 2, 3, 4, 7]);
        assert_eq!([0, 1, 2, 5, 99].map(|r| rows.line_at(r)), [(0, 0), (0, 1), (1, 0), (3, 1), (3, 2)]);
        assert_eq!(&text[0][rows.part(&text[0], 1)], "three");
        assert_eq!(rows.row_of(&text[3], Place::new(3, 9)), 5);
        text[0] = "one".into();
        rows.redo_one(&text, 0);
        assert_eq!(rows.starts, Rows::new(&text, 8).starts);
        text.remove(1);
        rows.redo(&text, 1);
        assert_eq!(rows.starts, Rows::new(&text, 8).starts);
    }
}

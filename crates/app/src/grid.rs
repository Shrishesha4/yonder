//! A table: a spreadsheet, or text with separators. Only the cells in sight are read and drawn, so its size doesn't
//! matter. How one that can be changed takes keys and typing is in `cells`.

use crate::cells::{Live, Typing};
use crate::state::off;
use crate::style::{Ui, ui};
use crate::widgets::Seen;
use crate::zoom;
use gpui::{prelude::*, *};
use std::cell::Cell as Slot;
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use yonder_core::fs::Ticker;
use yonder_core::text;
use yonder_media::table::{Book, Cell, Sheet, Text, copied, letters};

/// So many bytes of a server's file are looked through for rows. Here there is no limit.
const FROM_SERVER: u64 = 64 << 20;
/// Rows are read in blocks of this many.
const BLOCK: usize = 128;
/// The most that a copy may hold
const MOST_COPIED: usize = 200_000;

enum Rows {
    Text {
        text: Arc<Text>,
        blocks: HashMap<usize, Rc<Vec<Vec<Cell>>>>,
        asked: Vec<usize>,
        most: u64,
    },
    Book {
        book: Arc<Mutex<Book>>,
        names: Vec<SharedString>,
        on: usize,
        sheet: Option<Rc<Sheet>>,
        problem: Option<String>,
    },
    /// A text that is being worked on
    Live {
        read: Live,
        size: (usize, usize),
        from: usize,
        rows: Vec<Vec<Cell>>,
        /// The first ones, which say how wide the columns are
        first: Vec<Vec<Cell>>,
    },
}

/// Start and length of a bar for scrolling, as parts of the whole
type Bar = (f32, f32);

/// What was read, before it has a window
pub enum Read {
    Text { text: Text, far: bool },
    Book(Box<Book>),
    Live(Live),
}

pub struct Grid {
    rows: Rows,
    pub(crate) widths: Vec<f32>,
    /// Pixels from the left and rows from the top
    pub(crate) left: f32,
    pub(crate) top: f64,
    pub(crate) room: Size<Pixels>,
    /// Two corners: where the selection began, and where it is now
    pub(crate) selected: Option<[(usize, usize); 2]>,
    /// The cursor has to come into sight.
    pub(crate) reveal: bool,
    pub(crate) typing: Option<Typing>,
    pub(crate) focus: FocusHandle,
    pull: Option<Pull>,
    at: Rc<Slot<Bounds<Pixels>>>,
    ticker: Arc<Ticker>,
}

#[derive(Clone, Copy)]
enum Pull {
    Select,
    /// The edge of a column: which one, where the pointer was, and how wide the column was
    Widen(usize, Pixels, f32),
    /// The bar at the right, or the one below
    Down,
    Across,
}

impl Drop for Grid {
    fn drop(&mut self) {
        self.ticker.stop.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

impl Grid {
    pub fn new(read: Read, cx: &mut Context<Self>) -> Self {
        let ticker = Arc::new(Ticker::default());
        let rows = match read {
            Read::Text { text, far } => {
                let (text, most) = (Arc::new(text), if far { FROM_SERVER } else { u64::MAX });
                let (scanned, stop) = (text.clone(), ticker.clone());
                let work = off(move || scanned.scan(most, &stop));
                cx.spawn(async move |this, cx| {
                    let _ = work.await;
                    let _ = this.update(cx, |_, cx| cx.notify());
                })
                .detach();
                // More and more rows are known while it is looked through.
                crate::sheet::ticking(
                    |this: &Self| matches!(&this.rows, Rows::Text { text, .. } if !text.rows().1),
                    cx,
                );
                Rows::Text { text, blocks: HashMap::new(), asked: Vec::new(), most }
            }
            Read::Book(book) => {
                let names = book.sheets.iter().map(SharedString::from).collect();
                Rows::Book { book: Arc::new(Mutex::new(*book)), names, on: 0, sheet: None, problem: None }
            }
            Read::Live(read) => Rows::Live { read, size: (0, 0), from: 0, rows: Vec::new(), first: Vec::new() },
        };
        let mut this = Self {
            rows,
            widths: Vec::new(),
            left: 0.,
            top: 0.,
            room: Size::default(),
            selected: None,
            reveal: false,
            typing: None,
            focus: cx.focus_handle(),
            pull: None,
            at: Rc::default(),
            ticker,
        };
        if matches!(this.rows, Rows::Book { .. }) {
            this.show_sheet(0, cx);
        }
        this
    }

    fn show_sheet(&mut self, at: usize, cx: &mut Context<Self>) {
        let Rows::Book { book, names, on, sheet, problem } = &mut self.rows else { return };
        let Some(name) = names.get(at).cloned() else { return };
        (*on, *sheet, *problem) = (at, None, None);
        (self.left, self.top, self.selected) = (0., 0., None);
        self.widths.clear();
        let book = book.clone();
        let work = off(move || book.lock().unwrap_or_else(|e| e.into_inner()).sheet(&name));
        cx.spawn(async move |this, cx| {
            let read = work.await;
            let _ = this.update(cx, |this, cx| {
                let Rows::Book { on, sheet, problem, .. } = &mut this.rows else { return };
                if *on == at {
                    match read {
                        Ok(read) => *sheet = Some(Rc::new(read)),
                        Err(e) => *problem = Some(e.to_string()),
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// How many rows and columns there are
    pub(crate) fn size(&self) -> (usize, usize) {
        match &self.rows {
            Rows::Text { text, blocks, .. } => {
                let known = text.rows().0;
                // The first ones are there before anything was counted.
                (known.max(blocks.get(&0).map_or(0, |b| b.len())), self.widths.len().max(text.columns))
            }
            Rows::Book { sheet, .. } => sheet.as_ref().map_or((0, 0), |s| (s.rows.len(), s.columns)),
            // One more, to type a new row into
            Rows::Live { size, .. } => (size.0 + 1, size.1.max(1)),
        }
    }

    pub(crate) fn live(&self) -> Option<&Live> {
        if let Rows::Live { read, .. } = &self.rows { Some(read) } else { None }
    }

    #[cfg(feature = "tour")]
    pub fn is_there(&self) -> bool {
        self.row(0).is_some() && !self.widths.is_empty()
    }

    #[cfg(feature = "tour")]
    pub fn select(&mut self, from: (usize, usize), to: (usize, usize), cx: &mut Context<Self>) {
        self.selected = Some([from, to]);
        cx.notify();
    }

    pub fn about(&self) -> String {
        let (rows, columns) = if let Rows::Live { size, .. } = self.rows { size } else { self.size() };
        let size = format!("{} × {}", text::count(rows), text::count(columns));
        match &self.rows {
            Rows::Text { text, most, .. } => match text.rows() {
                (_, false) => format!("{size}, counting"),
                _ if text.is_cut(*most) => format!("The first {size}"),
                _ => size,
            },
            Rows::Book { sheet, .. } if sheet.as_ref().is_some_and(|s| s.cut) => format!("The first {size}"),
            _ => size,
        }
    }

    fn row(&self, at: usize) -> Option<&[Cell]> {
        match &self.rows {
            Rows::Text { blocks, .. } => blocks.get(&(at / BLOCK))?.get(at % BLOCK).map(|r| &r[..]),
            Rows::Book { sheet, .. } => sheet.as_ref()?.rows.get(at).map(|r| &r[..]),
            Rows::Live { from, rows, first, .. } => {
                at.checked_sub(*from).and_then(|at| rows.get(at)).or(first.get(at)).map(|r| &r[..])
            }
        }
    }

    /// Has the rows read that are looked at.
    fn want(&mut self, seen: Range<usize>, cx: &mut Context<Self>) {
        if let Rows::Live { read, size, from, rows, first } = &mut self.rows {
            let cells = |rows: Vec<Vec<String>>| -> Vec<Vec<Cell>> {
                rows.into_iter().map(|r| r.into_iter().map(Cell::of).collect()).collect()
            };
            if first.is_empty() {
                *first = cells(read(0..200, cx).1);
            }
            let (now, seen_rows) = read(seen.clone(), cx);
            if now.1 != size.1 {
                // A column came or went, so the widths belong to others now.
                *first = cells(read(0..200, cx).1);
                self.widths.clear();
            }
            (*size, *from, *rows) = (now, seen.start, cells(seen_rows));
            return;
        }
        let Rows::Text { text, blocks, asked, .. } = &mut self.rows else { return };
        let (from, to) = (seen.start / BLOCK, seen.end.div_ceil(BLOCK).max(1));
        // The first one also says how wide the columns are.
        blocks.retain(|b, _| *b == 0 || (*b + 40 > from && *b < to + 40));
        for block in (from..to).filter(|b| !blocks.contains_key(b)).collect::<Vec<_>>() {
            if asked.contains(&block) || asked.len() > 6 {
                continue;
            }
            asked.push(block);
            let text = text.clone();
            let work = off(move || text.read(block * BLOCK, BLOCK));
            cx.spawn(async move |this, cx| {
                let read = work.await;
                let _ = this.update(cx, |this, cx| {
                    let Rows::Text { blocks, asked, .. } = &mut this.rows else { return };
                    asked.retain(|b| *b != block);
                    blocks.insert(block, Rc::new(read.unwrap_or_default()));
                    cx.notify();
                });
            })
            .detach();
        }
    }

    /// As wide as what is in the first rows, within reason
    fn fit(&mut self, ui: &Ui) {
        let columns = self.size().1;
        if columns == 0 || self.widths.len() == columns || self.row(0).is_none() && self.row(1).is_none() {
            return;
        }
        let letter = f32::from(ui.size) * 0.56;
        let mut widths = vec![0usize; columns];
        for row in (0..200).filter_map(|r| self.row(r)) {
            for (cell, width) in row.iter().zip(&mut widths) {
                *width = (*width).max(cell.text.chars().take(60).count());
            }
        }
        let old = std::mem::take(&mut self.widths);
        self.widths = widths.iter().map(|w| (*w as f32 * letter + 20.).clamp(56., 340.)).collect();
        for (new, old) in self.widths.iter_mut().zip(old) {
            *new = old;
        }
    }

    pub(crate) fn row_height(ui: &Ui) -> f32 {
        f32::from(ui.px(23.))
    }

    pub(crate) fn numbers(&self, ui: &Ui) -> f32 {
        let digits = self.size().0.max(1).ilog10() as f32 + 1.;
        f32::from(ui.small()) * 0.62 * digits + 16.
    }

    fn scroll(&mut self, x: f32, y: f64, ui: &Ui, cx: &mut Context<Self>) {
        let (rows, _) = self.size();
        let height = Self::row_height(ui) as f64;
        let seen = (f32::from(self.room.height) as f64 / height - 1.).max(1.);
        let width = f32::from(self.room.width) - self.numbers(ui);
        self.top = y.min(rows as f64 - seen + 1.).max(0.);
        self.left = x.min(self.widths.iter().sum::<f32>() - width + 24.).max(0.);
        cx.notify();
    }

    /// The cell at a place in the window
    fn cell_at(&self, at: Point<Pixels>, ui: &Ui) -> (usize, usize) {
        let origin = self.at.get().origin;
        let (x, y) = (f32::from(at.x - origin.x), f32::from(at.y - origin.y));
        let row = ((y / Self::row_height(ui) - 1.) as f64 + self.top).max(0.) as usize;
        let mut left = self.numbers(ui) - self.left;
        let column = self.widths.iter().position(|w| {
            left += w;
            x < left
        });
        let (rows, columns) = self.size();
        (row.min(rows.saturating_sub(1)), column.unwrap_or(columns.saturating_sub(1)))
    }

    /// The column whose right edge is near this place in the head
    fn edge_at(&self, at: Point<Pixels>, ui: &Ui) -> Option<usize> {
        let origin = self.at.get().origin;
        if f32::from(at.y - origin.y) > Self::row_height(ui) {
            return None;
        }
        let mut left = self.numbers(ui) - self.left;
        self.widths.iter().position(|w| {
            left += w;
            (f32::from(at.x - origin.x) - left).abs() < 5.
        })
    }

    pub(crate) fn range(&self) -> Option<(Range<usize>, Range<usize>)> {
        let [a, b] = self.selected?;
        Some((a.0.min(b.0)..a.0.max(b.0) + 1, a.1.min(b.1)..a.1.max(b.1) + 1))
    }

    pub fn select_all(&mut self, cx: &mut Context<Self>) {
        let (rows, columns) = self.size();
        self.selected = (rows > 0 && columns > 0).then(|| [(0, 0), (rows - 1, columns - 1)]);
        cx.notify();
    }

    pub fn select_none(&mut self, cx: &mut Context<Self>) {
        if self.selected.take().is_some() {
            cx.notify();
        }
    }

    /// Copies what is selected, or the whole row or table if nothing is.
    pub fn copy(&self, cx: &mut Context<Self>) {
        let Some((rows, columns)) = self.range() else { return };
        let rows = rows.start..rows.end.min(rows.start + MOST_COPIED);
        let cut = move |row: &[Cell]| -> Vec<Cell> {
            columns.clone().map(|c| row.get(c).cloned().unwrap_or_default()).collect()
        };
        match &self.rows {
            Rows::Book { .. } => {
                let all: Vec<Vec<Cell>> = rows.map(|r| cut(self.row(r).unwrap_or(&[]))).collect();
                cx.write_to_clipboard(ClipboardItem::new_string(copied(&all)));
            }
            Rows::Live { .. } => {}
            Rows::Text { text, .. } => {
                let text = text.clone();
                let work = off(move || text.read(rows.start, rows.len()));
                cx.spawn(async move |_, cx| {
                    if let Ok(all) = work.await {
                        let all: Vec<Vec<Cell>> = all.iter().map(|r| cut(r)).collect();
                        cx.update(|cx| cx.write_to_clipboard(ClipboardItem::new_string(copied(&all))));
                    }
                })
                .detach();
            }
        }
    }

    fn pressed(&mut self, e: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let ui = ui(cx);
        if self.live().is_some() {
            self.finish(window, cx);
            window.focus(&self.focus, cx);
        }
        let bounds = self.at.get();
        let (right, below) = (bounds.right() - e.position.x, bounds.bottom() - e.position.y);
        if let Some(column) = self.edge_at(e.position, &ui) {
            self.pull = Some(Pull::Widen(column, e.position.x, self.widths[column]));
        } else if right < px(12.) && self.bars(&ui).0.is_some() {
            self.pull = Some(Pull::Down);
            self.pulled(e.position, &ui, cx);
        } else if below < px(12.) && self.bars(&ui).1.is_some() {
            self.pull = Some(Pull::Across);
            self.pulled(e.position, &ui, cx);
        } else {
            let at = self.cell_at(e.position, &ui);
            let (rows, columns) = self.size();
            let (x, y) = (e.position.x - bounds.left(), e.position.y - bounds.top());
            self.selected = match self.selected {
                Some([from, _]) if e.modifiers.shift => Some([from, at]),
                // A whole column or row
                _ if y < px(Self::row_height(&ui)) => Some([(0, at.1), (rows.saturating_sub(1), at.1)]),
                _ if x < px(self.numbers(&ui)) => Some([(at.0, 0), (at.0, columns.saturating_sub(1))]),
                _ => Some([at, at]),
            };
            self.pull = Some(Pull::Select);
            if e.click_count == 2 && self.live().is_some() {
                self.pull = None;
                self.begin(None, window, cx);
            }
        }
        window.prevent_default();
        cx.stop_propagation();
        cx.notify();
    }

    fn pulled(&mut self, at: Point<Pixels>, ui: &Ui, cx: &mut Context<Self>) {
        let bounds = self.at.get();
        match self.pull {
            Some(Pull::Select) => {
                let to = self.cell_at(at, ui);
                if let Some([_, end]) = &mut self.selected {
                    *end = to;
                }
                cx.notify();
            }
            Some(Pull::Widen(column, from, width)) => {
                self.widths[column] = (width + f32::from(at.x - from)).clamp(30., 1200.);
                cx.notify();
            }
            Some(Pull::Down) => {
                let part = ((at.y - bounds.top()) / bounds.size.height).clamp(0., 1.) as f64;
                let seen = f32::from(bounds.size.height) as f64 / Self::row_height(ui) as f64;
                self.scroll(self.left, part * self.size().0 as f64 - seen / 2., ui, cx);
            }
            Some(Pull::Across) => {
                let part = ((at.x - bounds.left()) / bounds.size.width).clamp(0., 1.);
                let whole: f32 = self.widths.iter().sum();
                self.scroll(part * whole - f32::from(bounds.size.width) / 2., self.top, ui, cx);
            }
            None => {}
        }
    }

    fn bars(&self, ui: &Ui) -> (Option<Bar>, Option<Bar>) {
        let rows = self.size().0 as f64;
        let seen = f32::from(self.room.height) as f64 / Self::row_height(ui) as f64 - 1.;
        let down = (rows > seen).then(|| ((self.top / rows) as f32, (seen / rows).max(0.04) as f32));
        let whole: f32 = self.widths.iter().sum();
        let width = f32::from(self.room.width) - self.numbers(ui);
        (down, (whole > width).then(|| (self.left / whole, (width / whole).max(0.05))))
    }

    /// What is drawn, once it is known where
    fn picture(&self, ui: &Rc<Ui>) -> Drawing {
        let height = Self::row_height(ui);
        let (count, columns) = self.size();
        let first = self.top as usize;
        let last = (first + (f32::from(self.room.height) / height) as usize + 2).min(count);
        let (mut x, mut from) = (-self.left, 0);
        while from < self.widths.len() && x + self.widths[from] < 0. {
            x += self.widths[from];
            from += 1;
        }
        let mut to = from;
        let mut end = x;
        while to < self.widths.len() && end < f32::from(self.room.width) {
            end += self.widths[to];
            to += 1;
        }
        let rows = (first..last)
            .map(|r| {
                let row = self.row(r).unwrap_or(&[]);
                // Text goes on over the empty cells beside it, also from one that is out of sight.
                let start = (0..from).rev().take(12).find(|c| row.get(*c).is_some_and(|c| !c.text.is_empty()));
                (r, start.into_iter().chain(from..to).filter_map(|c| Some((c, row.get(c)?.clone()))).collect())
            })
            .collect();
        Drawing {
            named: matches!(self.rows, Rows::Book { .. }),
            last: if let Rows::Live { size, .. } = self.rows { size.0 } else { usize::MAX },
            cursor: self.cursor().filter(|_| self.live().is_some()),
            columns,
            rows,
            lefts: self
                .widths
                .iter()
                .scan(-self.left, |x, w| {
                    let at = *x;
                    *x += w;
                    Some(at)
                })
                .collect(),
            widths: self.widths.clone(),
            seen: from..to,
            shift: (self.top.fract() as f32) * height,
            height,
            numbers: self.numbers(ui),
            selected: self.range(),
            bars: self.bars(ui),
            ui: ui.clone(),
        }
    }
}

struct Drawing {
    /// Columns have letters, as in every spreadsheet. The first row of a text is their names.
    named: bool,
    /// The row at the end that isn't there yet
    last: usize,
    cursor: Option<(usize, usize)>,
    columns: usize,
    rows: Vec<(usize, Vec<(usize, Cell)>)>,
    lefts: Vec<f32>,
    widths: Vec<f32>,
    seen: Range<usize>,
    shift: f32,
    height: f32,
    numbers: f32,
    selected: Option<(Range<usize>, Range<usize>)>,
    bars: (Option<Bar>, Option<Bar>),
    ui: Rc<Ui>,
}

impl Drawing {
    fn paint(self, b: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
        let ui = &self.ui;
        let style = window.text_style();
        let write = |text: &str,
                     at: Bounds<Pixels>,
                     side: f32,
                     look: (Hsla, bool, bool, Pixels),
                     window: &mut Window,
                     cx: &mut App| {
            let (color, bold, italic, size) = look;
            // One line, and not longer than anyone could see
            let text: String = text.chars().take(300).map(|c| if c.is_control() { ' ' } else { c }).collect();
            let mut font = style.font();
            if bold {
                font.weight = FontWeight::SEMIBOLD;
            }
            if italic {
                font.style = FontStyle::Italic;
            }
            let run =
                TextRun { len: text.len(), font, color, background_color: None, underline: None, strikethrough: None };
            let line = window.text_system().shape_line(text.into(), size, &[run], None);
            let free = (at.size.width - line.width() - px(12.)).max(px(0.));
            let origin = point(at.left() + px(6.) + free * side, at.top());
            window.with_content_mask(Some(ContentMask { bounds: at }), |window| {
                let _ = line.paint(origin, px(self.height), TextAlign::Left, None, window, cx);
            });
        };
        let head = px(self.height);
        let body = Bounds::from_corners(point(b.left() + px(self.numbers), b.top() + head), b.bottom_right());
        let grid = ui.border.opacity(0.55);
        let top_of = |i: usize| body.top() + px(i as f32 * self.height - self.shift);

        window.with_content_mask(Some(ContentMask { bounds: body }), |window| {
            for (i, (row, cells)) in self.rows.iter().enumerate() {
                let top = top_of(i);
                let place = |c: usize, wide: f32| {
                    Bounds::new(point(body.left() + px(self.lefts[c]), top), size(px(wide), px(self.height)))
                };
                for (c, cell) in cells {
                    if let Some([r, g, b]) = cell.back {
                        let back = rgb(u32::from_be_bytes([0, r, g, b]));
                        window.paint_quad(fill(place(*c, self.widths[*c]), back));
                    }
                }
                if let Some((rows, columns)) = &self.selected
                    && rows.contains(row)
                {
                    let (a, z) = (columns.start.max(self.seen.start), columns.end.min(self.seen.end));
                    if a < z {
                        let wide = self.lefts[z - 1] + self.widths[z - 1] - self.lefts[a];
                        window.paint_quad(fill(place(a, wide), ui.accent.opacity(0.18)));
                    }
                }
                if let Some((_, c)) = self.cursor.filter(|(r, c)| r == row && self.seen.contains(c)) {
                    let at = place(c, self.widths[c]);
                    window.paint_quad(outline(at, ui.accent, BorderStyle::Solid));
                }
                for (n, (c, cell)) in cells.iter().enumerate().filter(|(_, (_, c))| !c.text.is_empty()) {
                    let mut wide = self.widths[*c];
                    if !cell.number && !cell.centred {
                        // On over what is empty beside it
                        for (next, other) in &cells[n + 1..] {
                            if !other.text.is_empty() || *next > c + 12 {
                                break;
                            }
                            wide += self.widths[*next];
                        }
                        if cells.last().is_some_and(|l| l.0 == *c) || cells[n + 1..].iter().all(|c| c.1.text.is_empty())
                        {
                            wide += self.widths[(cells.last().map_or(*c, |l| l.0) + 1).min(self.columns)..]
                                .iter()
                                .take(6)
                                .sum::<f32>();
                        }
                    }
                    let first = !self.named && *row == 0;
                    let color = match (cell.colour, cell.back) {
                        (Some([r, g, b]), _) => rgb(u32::from_be_bytes([0, r, g, b])).into(),
                        // On a colour of its own, the text needs one that can be read there.
                        (None, Some(back)) if back.iter().map(|c| *c as u32).sum::<u32>() > 380 => black(),
                        (None, Some(_)) => white(),
                        _ => ui.text,
                    };
                    let side = if cell.centred {
                        0.5
                    } else if cell.number {
                        1.
                    } else {
                        0.
                    };
                    write(
                        &cell.text,
                        place(*c, wide),
                        side,
                        (color, cell.bold || first, cell.italic, ui.size),
                        window,
                        cx,
                    );
                }
                let under =
                    Bounds::new(point(body.left(), top + px(self.height) - px(1.)), size(body.size.width, px(1.)));
                window.paint_quad(fill(under, grid));
            }
            for c in self.seen.clone() {
                let x = body.left() + px(self.lefts[c] + self.widths[c]) - px(1.);
                let end = top_of(self.rows.len()).min(body.bottom());
                window.paint_quad(fill(Bounds::from_corners(point(x, body.top()), point(x + px(1.), end)), grid));
            }
        });

        // The head and the numbers lie over the rest.
        let line = |a: Point<Pixels>, z: Point<Pixels>| fill(Bounds::from_corners(a, z), ui.border);
        let bar = ui.raised.blend(ui.muted.opacity(0.08));
        window.paint_quad(fill(Bounds::new(b.origin, size(b.size.width, head)), bar));
        window.paint_quad(fill(Bounds::new(b.origin, size(px(self.numbers), b.size.height)), bar));
        let small = (ui.muted, false, false, ui.small());
        window.with_content_mask(
            Some(ContentMask { bounds: Bounds::from_corners(point(b.left(), body.top()), b.bottom_right()) }),
            |window| {
                for (i, (row, _)) in self.rows.iter().enumerate() {
                    let at = Bounds::new(point(b.left(), top_of(i)), size(px(self.numbers), px(self.height)));
                    let number = if *row == self.last { "+".into() } else { (row + 1).to_string() };
                    write(&number, at, 1., small, window, cx);
                }
            },
        );
        window.with_content_mask(
            Some(ContentMask { bounds: Bounds::from_corners(point(body.left(), b.top()), b.bottom_right()) }),
            |window| {
                for c in self.seen.clone() {
                    let at =
                        Bounds::new(point(body.left() + px(self.lefts[c]), b.top()), size(px(self.widths[c]), head));
                    write(&letters(c), at, 0.5, small, window, cx);
                    let x = at.right() - px(1.);
                    window.paint_quad(line(point(x, at.top() + px(5.)), point(x + px(1.), at.bottom() - px(5.))));
                }
            },
        );
        window.paint_quad(line(point(b.left(), body.top() - px(1.)), point(b.right(), body.top())));
        window.paint_quad(line(point(body.left() - px(1.), b.top()), point(body.left(), b.bottom())));

        let thumb = |at: Bounds<Pixels>| {
            quad(at, px(3.), ui.muted.opacity(0.4), px(0.), transparent_black(), BorderStyle::Solid)
        };
        if let Some((start, long)) = self.bars.0 {
            let (h, long) = (body.size.height, long.min(1.));
            let at = point(b.right() - px(8.), body.top() + h * start.min(1. - long));
            window.paint_quad(thumb(Bounds::new(at, size(px(6.), h * long))));
        }
        if let Some((start, long)) = self.bars.1 {
            let (w, long) = (body.size.width, long.min(1.));
            let at = point(body.left() + w * start.min(1. - long), b.bottom() - px(8.));
            window.paint_quad(thumb(Bounds::new(at, size(w * long, px(6.)))));
        }
    }
}

impl Render for Grid {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let ui = ui(cx);
        let seen = (f32::from(self.room.height) / Self::row_height(&ui)) as usize + 2;
        self.want(self.top as usize..self.top as usize + seen, cx);
        self.fit(&ui);
        if self.reveal && self.room.height > px(0.) {
            self.bring_into_sight(&ui);
            self.want(self.top as usize..self.top as usize + seen, cx);
        }
        let (drawing, at) = (self.picture(&ui), self.at.clone());
        let problem = match &self.rows {
            Rows::Book { problem: Some(problem), .. } => Some(problem.clone()),
            Rows::Book { sheet: Some(sheet), .. } if sheet.rows.is_empty() => Some("This sheet is empty".into()),
            _ => None,
        };
        let tabs = match &self.rows {
            Rows::Book { names, on, .. } if names.len() > 1 => Some((names.clone(), *on)),
            _ => None,
        };
        let table = div()
            .id("grid")
            .relative()
            .flex_1()
            .min_h_0()
            .w_full()
            .seen("grid")
            .cursor(match self.pull {
                Some(Pull::Widen(..)) => CursorStyle::ResizeLeftRight,
                _ => CursorStyle::Arrow,
            })
            .child(zoom::measure(&cx.entity(), self.room, |this, size, _| this.room = size))
            .child(
                canvas(move |b, _, _| at.set(b), move |b, _, window, cx| drawing.paint(b, window, cx))
                    .absolute()
                    .size_full(),
            )
            .on_scroll(cx.listener(|this, e: &ScrollEvent, _, cx| {
                let ui = crate::style::ui(cx);
                let by = e.delta.pixel_delta(px(Self::row_height(&ui)));
                let (x, y) = if e.modifiers.shift && by.x == px(0.) { (by.y, px(0.)) } else { (by.x, by.y) };
                let rows = f32::from(y) as f64 / Self::row_height(&ui) as f64;
                this.scroll(this.left - f32::from(x), this.top - rows, &ui, cx);
                cx.stop_propagation();
            }))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::pressed))
            .on_mouse_move(cx.listener(|this, e: &MouseMoveEvent, _, cx| {
                if this.pull.is_some() && e.pressed_button == Some(MouseButton::Left) {
                    this.pulled(e.position, &crate::style::ui(cx), cx);
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.pull = None;
                    cx.notify();
                }),
            )
            .on_mouse_up_out(MouseButton::Left, cx.listener(|this, _, _, _| this.pull = None))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, e: &MouseDownEvent, window, cx| {
                    if this.live().is_none() {
                        return;
                    }
                    let at = this.cell_at(e.position, &crate::style::ui(cx));
                    let inside = this.range().is_some_and(|(r, c)| r.contains(&at.0) && c.contains(&at.1));
                    if !inside {
                        this.finish(window, cx);
                        this.selected = Some([at, at]);
                    }
                    window.focus(&this.focus, cx);
                    cx.stop_propagation();
                    this.menu(e.position, window, cx);
                    cx.notify();
                }),
            )
            .children(self.field(&ui))
            .when(self.selected.is_some() && self.live().is_none(), |d| {
                d.child(
                    div().absolute().bottom_3().right_4().child(
                        crate::widgets::button("copy-cells", "Copy the cells", crate::widgets::Look::Plain, &ui)
                            .bg(ui.raised)
                            .border_1()
                            .border_color(ui.border)
                            .shadow_md()
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(|this, _, _, cx| this.copy(cx))),
                    ),
                )
            })
            .children(problem.map(|p| {
                div().absolute().size_full().flex().items_center().justify_center().text_color(ui.muted).child(p)
            }));
        let table = self.listening(table, cx);
        div().flex().flex_col().size_full().child(table).children(tabs.map(|(names, on)| {
            div()
                .id("sheets")
                .flex()
                .flex_none()
                .items_center()
                .gap_1()
                .h(ui.px(34.))
                .px_2()
                .overflow_x_scroll()
                .border_t_1()
                .border_color(ui.border)
                .children(names.into_iter().enumerate().map(|(i, name)| {
                    crate::sheet::choice(("sheet", i), name, i == on, &ui)
                        .on_click(cx.listener(move |this, _, _, cx| this.show_sheet(i, cx)))
                }))
        }))
    }
}

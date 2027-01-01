//! Word documents and slides, drawn on paper: white, whatever the theme is, because their colours are made for that.
//! Markdown and the like have no colours of their own, so they are drawn in those of the theme.

use crate::select::{self, Picking, Picks, Said};
use crate::shell::Shell;
use crate::shots::Shots;
use crate::style::{Ui, ui};
use crate::widgets::Seen;
use crate::zoom;
use gpui::{prelude::*, *};
use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::rc::Rc;
use yonder_core::Location;
use yonder_core::highlight::Line;
use yonder_core::place::{clean, percent_decode};
use yonder_media::office::{Align, Block, Document, Fill, Outline, Paragraph, Rgb, Run, Shape, Slides, Step, Table};
use yonder_media::page::MONO;

/// The fonts that this computer has, by their names in small letters
struct Fonts(HashSet<String>);
impl Global for Fonts {}

/// The font that a document asks for, or one that is much like it
fn font(wanted: Option<&str>, ui: &Ui, cx: &mut App) -> SharedString {
    if !cx.has_global::<Fonts>() {
        let all = cx.text_system().all_font_names().iter().map(|n| n.to_lowercase()).collect();
        cx.set_global(Fonts(all));
    }
    let has = |name: &str| cx.global::<Fonts>().0.contains(&name.to_lowercase());
    let first = |names: &[&'static str]| names.iter().copied().find(|n| has(n)).map(SharedString::from);
    let usual = || first(&["Helvetica Neue", "Arial", "Liberation Sans", "DejaVu Sans"]).unwrap_or(ui.font.clone());
    let Some(wanted) = wanted else { return usual() };
    if has(wanted) {
        return wanted.to_string().into();
    }
    let name = wanted.to_lowercase();
    let is = |parts: &[&str]| parts.iter().any(|p| name.contains(p));
    if is(&["courier", "consol", "mono", "menlo", "code"]) {
        ui.mono.clone()
    } else if is(&["times", "cambria", "georgia", "garamond", "serif", "palatino", "book", "century", "minion"])
        && !name.contains("sans")
    {
        first(&["Times New Roman", "Georgia", "Liberation Serif", "DejaVu Serif"]).unwrap_or_else(usual)
    } else {
        usual()
    }
}

fn paint(colour: Rgb) -> Hsla {
    let [r, g, b] = colour;
    rgb(u32::from_be_bytes([0, r, g, b])).into()
}

/// Small letters above the line, as far as there are any
fn raised(text: &str) -> String {
    let small = |c: char| match c {
        '0' => '⁰',
        '1' => '¹',
        '2' => '²',
        '3' => '³',
        '4'..='9' => char::from_u32('⁴' as u32 + (c as u32 - '4' as u32)).unwrap_or(c),
        c => c,
    };
    text.chars().map(small).collect()
}

/// What a page is drawn with
struct Pen<'a> {
    /// How many pixels a point has
    scale: f32,
    inks: &'a Inks,
    shots: &'a Entity<Shots>,
    ui: &'a Ui,
    /// The page that hears of links that are clicked, and the number of the block that is drawn
    links: Option<(WeakEntity<Paper>, usize)>,
    /// Texts with links need names of their own.
    count: Cell<usize>,
    /// What is selected
    picking: &'a Picking,
    /// The piece that is drawn, and how many of its texts there were so far. See [`told`].
    piece: usize,
    texts: Cell<usize>,
}

#[derive(Clone)]
struct Inks {
    text: Hsla,
    link: Hsla,
    line: Hsla,
    /// Behind code, and where a picture will be
    dim: Hsla,
    code: Hsla,
}

impl Inks {
    fn paper() -> Self {
        let ink = |n: u32| -> Hsla { rgb(n).into() };
        Self { text: ink(0x1b1d21), link: ink(0x0b57d0), line: ink(0xb9bec6), dim: ink(0xeceef1), code: ink(0x1b1d21) }
    }

    /// Those of the theme
    fn screen(ui: &Ui) -> Self {
        let code = crate::style::hue(ui.theme.code_text);
        Self { text: ui.text, link: ui.accent, line: ui.border, dim: ui.muted.opacity(0.13), code }
    }
}

impl Pen<'_> {
    fn px(&self, points: f32) -> Pixels {
        px(points * self.scale)
    }

    fn paragraph(&self, p: &Paragraph, usual: Hsla, cx: &mut App) -> Div {
        // A paragraph has one size here. The one that most of its letters have.
        let size = |r: &Run| r.size;
        let most = p.runs.iter().max_by_key(|r| (r.text.chars().count(), r.size as i32)).map_or(11., size);
        let mut text = String::new();
        let (mut runs, mut links) = (Vec::new(), Vec::new());
        for run in &p.runs {
            let letters = letters(run);
            let color = run.colour.map_or(usual, paint);
            let color = if run.link.is_some() && run.colour.is_none() { self.inks.link } else { color };
            let mut font = gpui::font(font(run.font.as_deref(), self.ui, cx));
            if run.font.is_none() && self.links.is_some() {
                font.family = self.ui.font.clone();
            }
            font.weight = if run.bold { FontWeight::BOLD } else { FontWeight::NORMAL };
            font.style = if run.italic { FontStyle::Italic } else { FontStyle::Normal };
            let code = run.font.as_deref() == Some(MONO);
            if let Some(link) = &run.link {
                links.push((text.len()..text.len() + letters.len(), SharedString::from(link.clone())));
            }
            text.push_str(&letters);
            runs.push(TextRun {
                len: letters.len(),
                font,
                color,
                background_color: run.back.map(paint).or(code.then_some(self.inks.dim)),
                underline: (run.underlined || run.link.is_some()).then_some(UnderlineStyle {
                    color: Some(color.opacity(if run.underlined { 1. } else { 0.5 })),
                    thickness: px(1.),
                    wavy: false,
                }),
                strikethrough: run.struck.then_some(StrikethroughStyle { color: Some(color), thickness: px(1.) }),
            });
        }
        runs.retain(|r| r.len > 0);
        let first = p.runs.first();
        let mark = p.mark.as_ref().map(|m| {
            let color = first.and_then(|r| r.colour).map_or(usual, paint);
            let room = (most * 1.6).max(m.chars().count() as f32 * most * 0.62 + 4.);
            // Marks hang in front of the text, if there is room for them.
            let back = self.px(-(room.min(p.indent)));
            div().flex_none().w(self.px(room)).ml(back).text_color(color).child(m.clone())
        });
        let words = div().flex_1().min_w_0().map(|d| match p.align {
            Align::Left => d,
            Align::Centre => d.text_center(),
            Align::Right => d.text_right(),
        });
        let number = self.next_text();
        let words = match text.is_empty() {
            true => words.child(" "),
            false => words.child(self.words(text, runs, links, number, p.align)),
        };
        div()
            .flex()
            .w_full()
            .pl(self.px(p.indent.clamp(0., 300.)))
            .pt(self.px(p.before.clamp(0., 80.)))
            .pb(self.px(p.after.clamp(0., 80.)))
            .text_size(self.px(most))
            .line_height(self.px(most * 1.22 * p.lines.max(0.7)))
            .children(mark)
            .child(words)
    }

    /// Text in which links can be clicked
    fn words(
        &self,
        text: String,
        runs: Vec<TextRun>,
        links: Vec<(Range<usize>, SharedString)>,
        number: usize,
        align: Align,
    ) -> Div {
        let text = StyledText::new(text).with_runs(runs);
        let layout = text.layout().clone();
        let Some((page, block)) = self.links.clone().filter(|_| !links.is_empty()) else {
            return self.picking.text((self.piece, number), align, layout, text);
        };
        self.count.set(self.count.get() + 1);
        let id = ElementId::NamedInteger("words".into(), (block * 10_000 + self.count.get()) as u64);
        let (places, to): (Vec<_>, Vec<_>) = links.into_iter().unzip();
        let (under, names) = (places.clone(), to.clone());
        let text = InteractiveText::new(id, text)
            .on_click(places, move |at, window, cx| {
                let link = to[at].clone();
                let _ = page.update(cx, |page, cx| page.follow(&link, window, cx));
            })
            // It says where the link leads before anyone clicks it.
            .tooltip(move |at, window, cx| {
                let link = under.iter().position(|r| r.contains(&at))?;
                Some(crate::widgets::tip(names[link].clone())(window, cx))
            });
        self.picking.text((self.piece, number), align, layout, text)
    }

    /// Counts the texts of a piece, in the order that [`told`] has as well.
    fn next_text(&self) -> usize {
        self.texts.replace(self.texts.get() + 1)
    }

    fn table(&self, t: &Table, width: f32, cx: &mut App) -> Div {
        let line = self.inks.line;
        let rows = t.rows.iter().map(|row| {
            let mut at = 0;
            let cells: Vec<Div> = row
                .iter()
                .map(|cell| {
                    let part: f32 = t.columns.iter().skip(at).take(cell.span).sum();
                    at += cell.span;
                    let inner = width * part - 11.;
                    let blocks: Vec<AnyElement> = match cell.joined {
                        true => Vec::new(),
                        false => cell.blocks.iter().map(|b| self.block(b, inner, cx)).collect(),
                    };
                    div()
                        .flex_none()
                        .w(relative(part))
                        .px(self.px(5.))
                        .py(self.px(3.))
                        .border_r_1()
                        .border_color(line)
                        .when(!cell.joined, |d| d.border_t_1())
                        .when_some(cell.back, |d, back| d.bg(paint(back)))
                        .children(blocks)
                })
                .collect();
            div().flex().w_full().children(cells)
        });
        div().w_full().border_l_1().border_b_1().border_color(line).children(rows.collect::<Vec<_>>())
    }

    fn code(&self, lines: &[Line], first: bool, last: bool) -> AnyElement {
        let mut look = TextStyle { color: self.inks.code, ..Default::default() };
        look.font_family = self.ui.mono.clone();
        let lines = lines.iter().map(|l| {
            let number = self.next_text();
            let words = if l.text.is_empty() { SharedString::from(" ") } else { l.text.clone().into() };
            let text = StyledText::new(words).with_default_highlights(&look, crate::look::colours(l));
            self.picking.text((self.piece, number), Align::Left, text.layout().clone(), text)
        });
        self.count.set(self.count.get() + 1);
        let block = self.links.as_ref().map_or(0, |l| l.1);
        let round = px(5.);
        div()
            .id(ElementId::NamedInteger("code".into(), (block * 10_000 + self.count.get()) as u64))
            .w_full()
            .overflow_x_scroll()
            .whitespace_nowrap()
            .px(self.px(9.))
            .when(first, |d| d.mt(self.px(2.)).pt(self.px(6.)).rounded_t(round))
            .when(last, |d| d.mb(self.px(8.)).pb(self.px(6.)).rounded_b(round))
            .bg(self.inks.dim)
            .font_family(self.ui.mono.clone())
            .text_color(self.inks.code)
            .text_size(self.px(9.6))
            .line_height(self.px(14.))
            .children(lines)
            .into_any_element()
    }

    /// `width` is how much room there is, in points.
    fn block(&self, b: &Block, width: f32, cx: &mut App) -> AnyElement {
        match b {
            Block::Text(p) => self.paragraph(p, self.inks.text, cx).into_any_element(),
            Block::Table(t) => div().py(self.px(4.)).child(self.table(t, width, cx)).into_any_element(),
            Block::Code(lines) => self.code(lines, true, true),
            Block::Part { indent, line, blocks } => {
                let inner = width - indent - if line.is_some() { 12. } else { 0. };
                let blocks: Vec<AnyElement> = blocks.iter().map(|b| self.block(b, inner, cx)).collect();
                let inside = div().flex_1().min_w_0().children(blocks);
                div()
                    .flex()
                    .w_full()
                    .pl(self.px(*indent))
                    .when_some(*line, |d, line| {
                        d.pb(self.px(8.))
                            .child(div().flex_none().w(self.px(2.5)).mr(self.px(9.5)).rounded_full().bg(paint(line)))
                    })
                    .child(inside)
                    .into_any_element()
            }
            Block::Rule => div()
                .w_full()
                .mt(self.px(8.))
                .mb(self.px(14.))
                .border_t_1()
                .border_color(self.inks.line)
                .into_any_element(),
            Block::Picture(p) => {
                let shot = self.shots.update(cx, |s, cx| s.get(&p.name, cx));
                let natural = shot.as_ref().map_or((200., 120.), |s| (s.size.0 * 0.75, s.size.1 * 0.75));
                let (w, h) = match (p.w > 1., p.h > 1.) {
                    (true, true) => (p.w, p.h),
                    (true, false) => (p.w, p.w * natural.1 / natural.0.max(1.)),
                    (false, true) => (p.h * natural.0 / natural.1.max(1.), p.h),
                    _ => natural,
                };
                let part = (width / w).min(1.);
                let room = div().my(self.px(4.)).w(self.px(w * part)).h(self.px(h * part));
                match shot {
                    Some(shot) => room
                        .child(img(ImageSource::Render(shot.picture)).size_full().object_fit(ObjectFit::Fill))
                        .into_any_element(),
                    None => room.bg(self.inks.dim).into_any_element(),
                }
            }
            Block::Page => div()
                .w_full()
                .my(self.px(18.))
                .border_t_1()
                .border_dashed()
                .border_color(self.inks.line)
                .into_any_element(),
        }
    }
}

/// The letters of a run, as they are drawn
fn letters(run: &Run) -> String {
    if run.raised > 0 { raised(&run.text) } else { run.text.replace('\t', "    ") }
}

/// The texts of a block in the order in which they are drawn, for copying. `page` is for written pages, whose paragraphs
/// have a line between them.
fn told(block: &Block, page: bool, out: &mut Vec<Said>) {
    match block {
        Block::Text(p) => {
            let text = p.runs.iter().map(letters).collect();
            let before = p.mark.as_ref().map(|m| format!("{m} ")).unwrap_or_default();
            let after = if page && p.mark.is_none() { "\n\n" } else { "\n" };
            out.push(Said { before, text, after: after.into() });
        }
        Block::Table(t) => {
            for row in &t.rows {
                let cells = row.iter().filter(|c| !c.joined).enumerate();
                for (n, cell) in cells {
                    let start = out.len();
                    cell.blocks.iter().for_each(|b| told(b, false, out));
                    // Cells stand beside each other, and a text in them has no line of its own.
                    if out.len() == start {
                        if n > 0
                            && let Some(last) = out.last_mut()
                        {
                            last.after.push('\t');
                        }
                        continue;
                    }
                    if let Some(last) = out.last_mut() {
                        last.after = "\t".into();
                    }
                }
                if let Some(last) = out.last_mut() {
                    last.after = "\n".into();
                }
            }
        }
        Block::Code(lines) => {
            out.extend(lines.iter().map(|l| Said {
                text: l.text.to_string(),
                after: "\n".into(),
                ..Default::default()
            }));
        }
        Block::Part { blocks, .. } => blocks.iter().for_each(|b| told(b, page, out)),
        Block::Rule | Block::Picture(_) | Block::Page => {}
    }
}

/// Only what is in sight is drawn, block by block. Very long ones are cut, so that they aren't drawn as a whole.
struct Piece {
    block: Block,
    first: bool,
    last: bool,
}

const LINES: usize = 60;
const ROWS: usize = 30;

/// The pieces, and which one each block starts with
fn pieces(blocks: Vec<Block>) -> (Vec<Piece>, Vec<usize>) {
    let (mut out, mut starts) = (Vec::new(), Vec::new());
    for block in blocks {
        starts.push(out.len());
        match block {
            Block::Code(lines) if lines.len() > LINES => {
                let parts = lines.len().div_ceil(LINES);
                for (n, part) in lines.chunks(LINES).enumerate() {
                    out.push(Piece { block: Block::Code(part.to_vec()), first: n == 0, last: n + 1 == parts });
                }
            }
            Block::Table(Table { columns, mut rows }) if rows.len() > ROWS => {
                let mut first = true;
                while !rows.is_empty() {
                    let rest = rows.split_off(rows.len().min(ROWS));
                    let block = Block::Table(Table { columns: columns.clone(), rows });
                    out.push(Piece { block, first, last: rest.is_empty() });
                    (rows, first) = (rest, false);
                }
            }
            block => out.push(Piece { block, first: true, last: true }),
        }
    }
    (out, starts)
}

// ── Word documents ──────────────────────────────────────────────────────────────────────────────────────────────────

pub struct Paper {
    pieces: Rc<Vec<Piece>>,
    /// Which piece a link inside of the page leads to
    anchors: HashMap<String, usize>,
    /// The same for the lines that it was made of
    lines: Vec<(usize, usize)>,
    /// Pages of text are drawn in the theme's colours and not on white paper. What they lead to lies beside this file.
    page: Option<Option<Location>>,
    text: SharedString,
    shots: Entity<Shots>,
    list: ListState,
    zoom: f32,
    room: Size<Pixels>,
    picking: Picking,
}

impl Picks for Paper {
    fn picking(&self) -> &Picking {
        &self.picking
    }

    fn pieces(&self) -> usize {
        self.pieces.len()
    }

    fn texts(&self, piece: usize) -> Vec<Said> {
        let mut out = Vec::new();
        if let Some(piece) = self.pieces.get(piece) {
            told(&piece.block, self.is_page(), &mut out);
            // A table or some code that goes on with the next piece has no gap there.
            if let (Block::Code(_) | Block::Table(_), true, true, Some(last)) =
                (&piece.block, self.is_page(), piece.last, out.last_mut())
            {
                last.after = "\n\n".into();
            }
        }
        out
    }

    fn roll(&mut self, by: Pixels) {
        self.list.scroll_by(by);
    }
}

impl Paper {
    pub fn new(document: Document, cx: &mut Context<Self>) -> Self {
        let shots = cx.new(|cx| Shots::new(document.pictures.clone(), cx));
        let list = ListState::new(0, ListAlignment::Top, px(800.));
        cx.observe(&shots, |this: &mut Self, _, cx| {
            // A picture without a size of its own changes how high its place is.
            this.list.remeasure();
            cx.notify();
        })
        .detach();
        let mut this = Self {
            pieces: Rc::default(),
            anchors: HashMap::new(),
            lines: Vec::new(),
            page: None,
            text: SharedString::default(),
            shots,
            list,
            zoom: 1.,
            room: Size::default(),
            picking: Picking::default(),
        };
        this.replace(document, cx);
        this
    }

    /// Markdown and the like. `beside` is the file, if its links to other files can be followed.
    pub fn page(document: Document, beside: Option<Location>, cx: &mut Context<Self>) -> Self {
        Self { page: Some(beside), ..Self::new(document, cx) }
    }

    pub fn is_page(&self) -> bool {
        self.page.is_some()
    }

    /// Shows a newer text at the same place.
    pub fn replace(&mut self, document: Document, cx: &mut Context<Self>) {
        self.text = document.text().into();
        self.shots.update(cx, |shots, cx| shots.replace(document.pictures, cx));
        let (pieces, starts) = pieces(document.blocks);
        let place = |(name, at): (String, usize)| (name, starts.get(at).copied().unwrap_or(pieces.len()));
        self.anchors = document.anchors.into_iter().map(place).collect();
        self.lines =
            document.lines.iter().map(|(l, at)| (*l, starts.get(*at).copied().unwrap_or(pieces.len()))).collect();
        let at = self.list.logical_scroll_top();
        self.list.reset(pieces.len());
        if at.item_ix < pieces.len() {
            self.list.scroll_to(at);
        }
        self.pieces = Rc::new(pieces);
        self.picking.clear();
        cx.notify();
    }

    /// Goes to what was made of a line, or as far down as that line is if nobody knows.
    pub fn show_line(&mut self, line: usize, part: f32, cx: &mut Context<Self>) {
        if part >= 1. && line > 0 {
            self.list.scroll_to_end();
            return cx.notify();
        }
        let at = match self.lines.partition_point(|(l, _)| *l <= line).checked_sub(1) {
            _ if self.lines.is_empty() => (part * self.pieces.len() as f32) as usize,
            Some(at) => self.lines[at].1,
            None => 0,
        };
        self.list.scroll_to(ListOffset { item_ix: at, offset_in_item: px(0.) });
        cx.notify();
    }

    /// Goes where a link leads: to a heading, a file beside this one, or the web.
    pub fn follow(&mut self, link: &str, window: &mut Window, cx: &mut Context<Self>) {
        let say = |text: &str, cx: &mut Context<Self>| {
            crate::state::toast(crate::state::Tone::Plain, text.to_string(), None, cx);
        };
        let link = link.trim();
        if let Some(name) = link.strip_prefix('#') {
            let name = percent_decode(name);
            let at = self.anchors.get(&name).or(self.anchors.get(&name.to_lowercase())).copied();
            if let Some(at) = at.or((name.is_empty() || name == "top").then_some(0)) {
                self.list.scroll_to(ListOffset { item_ix: at, offset_in_item: px(0.) });
                cx.notify();
            }
            return;
        }
        let scheme = link.split_once(':').map(|(s, _)| s.to_lowercase()).filter(|s| s.len() > 1 && !s.contains('/'));
        match (scheme.as_deref(), &self.page) {
            (Some("http" | "https" | "mailto"), _) => cx.open_url(link),
            (Some(_), _) => say("Yonder only opens links to the web", cx),
            (None, Some(Some(place))) if !link.starts_with("//") => {
                let path = percent_decode(link.split(['#', '?']).next().unwrap_or_default());
                if let Some(parent) = place.parent() {
                    Shell::go_to_file(Location::new(parent.source, clean(&parent.path.join(path))), window, cx);
                }
            }
            _ => say("Close this first to follow a link to another file", cx),
        }
    }

    #[cfg(feature = "tour")]
    pub fn words(&self) -> &str {
        &self.text
    }

    #[cfg(feature = "tour")]
    pub fn top(&self) -> usize {
        self.list.logical_scroll_top().item_ix
    }

    pub fn about(&self) -> String {
        let words = self.text.split_whitespace().filter(|w| w.chars().any(char::is_alphanumeric)).count();
        format!("{} words", yonder_core::text::count(words))
    }

    fn resize(&mut self, by: f32, cx: &mut Context<Self>) {
        self.zoom = if by == 0. { 1. } else { (self.zoom * by).clamp(0.5, 3.) };
        self.list.remeasure();
        cx.notify();
    }
}

/// The width of the text on a page, in points: that of A4 with its margins
const TEXT: f32 = 455.;
const MARGIN: f32 = 56.;

impl Render for Paper {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let ui = ui(cx);
        let view = cx.entity();
        // Narrow places have narrow margins.
        let room = f32::from(self.room.width).max(120.);
        let margin = (room * 0.09).min(MARGIN * 1.33 * self.zoom);
        let page = self.page.is_some();
        let edge = if page { 0. } else { 24. };
        let paper = (room - edge).min((TEXT * 1.33 + 2. * MARGIN * 1.33) * self.zoom.max(1.));
        // A point is a third larger than a pixel, and a bit less where there is little room.
        let scale = (1.33 * (paper / (TEXT * 1.33)).clamp(0.72, 1.)) * self.zoom;
        let width = (paper - 2. * margin) / scale;
        let (pieces, shots, base, last) = (self.pieces.clone(), self.shots.clone(), ui.clone(), self.pieces.len());
        let inks = if page { Inks::screen(&ui) } else { Inks::paper() };
        let this = cx.weak_entity();
        let picking = self.picking.clone();
        let list = list(self.list.clone(), move |at, _, cx| {
            let links = page.then(|| (this.clone(), at));
            let pen = Pen {
                scale,
                inks: &inks,
                shots: &shots,
                ui: &base,
                links,
                count: Cell::new(0),
                picking: &picking,
                piece: at,
                texts: Cell::new(0),
            };
            let piece = &pieces[at];
            let made = match &piece.block {
                Block::Code(lines) => pen.code(lines, piece.first, piece.last),
                Block::Table(t) if !(piece.first && piece.last) => pen.table(t, width, cx).into_any_element(),
                block => pen.block(block, width, cx),
            };
            let page = div()
                .w(px(paper))
                .px(px(margin))
                .when(!page, |d| d.bg(white()))
                .when(at == 0, |d| if page { d.pt(px(margin * 0.45)) } else { d.mt(px(12.)).pt(px(margin)) })
                .when(at + 1 == last, |d| d.mb(px(12.)).pb(px(margin)))
                .child(made);
            div().w_full().flex().justify_center().child(page).into_any_element()
        });
        div()
            .relative()
            .size_full()
            .when(!page, |d| d.bg(ui.muted.opacity(0.1)))
            .seen(if page { "page" } else { "paper" })
            .child(zoom::measure(&view, self.room, |this, size, _| {
                this.room = size;
                this.list.remeasure();
            }))
            .on_scroll(cx.listener(|this, e: &ScrollEvent, _, cx| {
                if let Some(by) = zoom::wheel(e) {
                    this.resize(by, cx);
                }
            }))
            .on_pinch(cx.listener(|this, e: &PinchEvent, _, cx| this.resize(1. + e.delta, cx)))
            .child(select::area(self, cx))
            .child(list.size_full())
            .child(zoom::buttons("", self.zoom, &ui, move |by, _, cx| {
                view.update(cx, |this, cx| this.resize(by, cx));
            }))
    }
}

// ── Slides ──────────────────────────────────────────────────────────────────────────────────────────────────────────

pub struct Deck {
    slides: Rc<Slides>,
    shots: Entity<Shots>,
    list: UniformListScrollHandle,
    room: Size<Pixels>,
    notes: bool,
    picking: Picking,
}

impl Picks for Deck {
    fn picking(&self) -> &Picking {
        &self.picking
    }

    fn pieces(&self) -> usize {
        self.slides.slides.len()
    }

    /// In the order of its shapes, each of them with a table or with text
    fn texts(&self, piece: usize) -> Vec<Said> {
        let mut out = Vec::new();
        let shapes = self.slides.slides.get(piece).map_or(&[][..], |s| &s.shapes);
        for shape in shapes {
            match &shape.table {
                Some(table) => told(&Block::Table(table.clone()), false, &mut out),
                None => shape.text.iter().for_each(|p| told(&Block::Text(p.clone()), false, &mut out)),
            }
        }
        if let Some(last) = out.last_mut() {
            last.after = "\n\n".into();
        }
        out
    }

    fn roll(&mut self, by: Pixels) {
        let handle = self.list.0.borrow().base_handle.clone();
        let (at, most) = (handle.offset(), handle.max_offset().y);
        handle.set_offset(point(at.x, (at.y - by).clamp(-most, px(0.))));
    }
}

impl Deck {
    pub fn new(mut slides: Slides, cx: &mut Context<Self>) -> Self {
        let pictures = std::mem::take(&mut slides.pictures);
        let shots = cx.new(|cx| Shots::new(pictures, cx));
        cx.observe(&shots, |_, _, cx| cx.notify()).detach();
        let notes = slides.slides.iter().any(|s| !s.notes.is_empty());
        let list = UniformListScrollHandle::new();
        Self { slides: Rc::new(slides), shots, list, room: Size::default(), notes, picking: Picking::default() }
    }

    pub fn about(&self) -> String {
        match self.slides.slides.len() {
            1 => "1 slide".into(),
            n => format!("{n} slides"),
        }
    }
}

fn filling(fill: &Fill) -> Option<Background> {
    let with = |(colour, there): &(Rgb, f32)| paint(*colour).opacity(*there);
    match fill {
        Fill::Plain(colour) => Some(with(colour).into()),
        // The window counts from the top, and slides from the right.
        Fill::Blend(from, to, angle) => {
            Some(linear_gradient(angle + 90., linear_color_stop(with(from), 0.), linear_color_stop(with(to), 1.)))
        }
        Fill::Picture(_) => None,
    }
}

/// An oval out of four curves
fn oval() -> Vec<Step> {
    const K: f32 = 0.276_142_4;
    vec![
        Step::Move([0.5, 0.]),
        Step::Curve([0.5 + K, 0.], [1., 0.5 - K], [1., 0.5]),
        Step::Curve([1., 0.5 + K], [0.5 + K, 1.], [0.5, 1.]),
        Step::Curve([0.5 - K, 1.], [0., 0.5 + K], [0., 0.5]),
        Step::Curve([0., 0.5 - K], [0.5 - K, 0.], [0.5, 0.]),
        Step::Close,
    ]
}

fn drawing(steps: Vec<Step>, shape: &Shape, scale: f32) -> impl IntoElement + use<> {
    let (fill, line, turn) = (shape.fill.as_ref().and_then(filling), shape.line, shape.turn.to_radians());
    let draw = move |b: Bounds<Pixels>, _: (), window: &mut Window, _: &mut App| {
        let middle = b.center();
        let place = |p: [f32; 2]| {
            let (x, y) = (b.size.width * (p[0] - 0.5), b.size.height * (p[1] - 0.5));
            let (sin, cos) = turn.sin_cos();
            point(middle.x + x * cos - y * sin, middle.y + x * sin + y * cos)
        };
        let walk = |mut path: PathBuilder| {
            for step in &steps {
                match step {
                    Step::Move(p) => path.move_to(place(*p)),
                    Step::Line(p) => path.line_to(place(*p)),
                    Step::Curve(a, b, to) => path.cubic_bezier_to(place(*to), place(*a), place(*b)),
                    Step::Close => path.close(),
                }
            }
            path.build().ok()
        };
        if let Some(fill) = fill
            && let Some(path) = walk(PathBuilder::fill())
        {
            window.paint_path(path, fill);
        }
        if let Some(line) = line
            && let Some(path) = walk(PathBuilder::stroke(px((line.width * scale).max(0.75))))
        {
            window.paint_path(path, paint(line.colour.0).opacity(line.colour.1));
        }
    };
    canvas(|_, _, _| {}, draw).absolute().size_full()
}

fn shape(s: &Shape, pen: &Pen, cx: &mut App) -> Div {
    let (scale, shots) = (pen.scale, pen.shots);
    // A quarter turn swaps the sides. Other turns are only drawn for outlines.
    let quarter =
        (s.turn.rem_euclid(180.) - 90.).abs() < 45. && !matches!(s.outline, Outline::Steps(_) | Outline::Oval);
    let (x, y, w, h) =
        if quarter { (s.x + (s.w - s.h) / 2., s.y + (s.h - s.w) / 2., s.h, s.w) } else { (s.x, s.y, s.w, s.h) };
    let mut out = div().absolute().left(px(x * scale)).top(px(y * scale)).w(px(w * scale)).h(px(h * scale));
    let steps = match &s.outline {
        Outline::Steps(steps) => Some(steps.clone()),
        Outline::Oval => Some(oval()),
        _ => None,
    };
    let round = if let Outline::Round(r) = s.outline { px(r * scale) } else { px(0.) };
    if let Some(Fill::Picture(name)) = &s.fill {
        let shot = shots.update(cx, |all, cx| all.get(name, cx));
        let round = if matches!(s.outline, Outline::Oval) { px(w.min(h) * scale / 2.) } else { round };
        let [l, t, r, b] = s.crop.unwrap_or([0., 0., 1., 1.]);
        let (pw, ph) = ((r - l).max(0.01), (b - t).max(0.01));
        let inside = shot.map(|shot| {
            img(ImageSource::Render(shot.picture))
                .absolute()
                .left(relative(-l / pw))
                .top(relative(-t / ph))
                .w(relative(1. / pw))
                .h(relative(1. / ph))
                .rounded(round)
                .object_fit(ObjectFit::Fill)
        });
        out = out.overflow_hidden().rounded(round).children(inside);
    } else if let Some(steps) = steps {
        out = out.child(drawing(steps, s, scale));
    } else {
        out = out.rounded(round).when_some(s.fill.as_ref().and_then(filling), |d, fill| d.bg(fill));
        if let Some(line) = s.line {
            out = out
                .border(px((line.width * scale).max(0.75)))
                .border_color(paint(line.colour.0).opacity(line.colour.1));
        }
    }
    if let Some(t) = &s.table {
        return out.child(pen.table(t, w, cx));
    }
    if s.text.is_empty() {
        return out;
    }
    let lines: Vec<Div> = s.text.iter().map(|p| pen.paragraph(p, black(), cx)).collect();
    let [l, t, r, b] = s.inset.map(|i| px(i * scale));
    out.child(
        div()
            .absolute()
            .size_full()
            .flex()
            .flex_col()
            .pl(l)
            .pt(t)
            .pr(r)
            .pb(b)
            .map(|d| match s.stands {
                Align::Left => d.justify_start(),
                Align::Centre => d.justify_center(),
                Align::Right => d.justify_end(),
            })
            .children(lines.into_iter().map(|l| l.flex_none())),
    )
}

impl Render for Deck {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let ui = ui(cx);
        let (w, h) = self.slides.size;
        let room = (f32::from(self.room.width), f32::from(self.room.height));
        let scale = (((room.0 - 32.) / w).min((room.1 - 60.).max(160.) / h)).max(0.05);
        let (slides, shots, base) = (self.slides.clone(), self.shots.clone(), ui.clone());
        let notes = self.notes;
        let under = f32::from(ui.px(if notes { 58. } else { 14. }));
        let inks = Inks::paper();
        let picking = self.picking.clone();
        let list = uniform_list("slides", slides.slides.len(), move |range, _, cx| {
            range
                .map(|n| {
                    let pen = Pen {
                        scale,
                        inks: &inks,
                        shots: &shots,
                        ui: &base,
                        links: None,
                        count: Cell::new(0),
                        picking: &picking,
                        piece: n,
                        texts: Cell::new(0),
                    };
                    let slide = &slides.slides[n];
                    let whole = Shape { w, h, fill: slide.back.clone(), ..Default::default() };
                    let back = shape(&whole, &pen, cx);
                    let shapes: Vec<Div> = slide.shapes.iter().map(|s| shape(s, &pen, cx)).collect();
                    let page = div()
                        .relative()
                        .flex_none()
                        .w(px(w * scale))
                        .h(px(h * scale))
                        .bg(white())
                        .overflow_hidden()
                        .shadow_md()
                        .child(back)
                        .children(shapes);
                    let said = notes.then(|| {
                        div()
                            .w(px(w * scale))
                            .h(px(under - 8.))
                            .pt_1()
                            .text_size(base.small())
                            .text_color(base.muted)
                            .line_clamp(2)
                            .child(slide.notes.clone())
                    });
                    div()
                        .w_full()
                        .h(px(h * scale + under))
                        .flex()
                        .flex_col()
                        .items_center()
                        .pt(px(8.))
                        .child(page)
                        .children(said)
                })
                .collect::<Vec<_>>()
        });
        let handle = self.list.0.borrow().base_handle.clone();
        div()
            .relative()
            .size_full()
            .bg(ui.muted.opacity(0.1))
            .seen("deck")
            .child(zoom::measure(&cx.entity(), self.room, |this, size, _| this.room = size))
            .child(select::area(self, cx))
            .child(list.track_scroll(&self.list).size_full())
            .child(crate::widgets::scrollbar("deck-scroll", &handle, &ui))
    }
}

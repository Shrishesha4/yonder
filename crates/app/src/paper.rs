//! Word documents and slides, drawn on paper: white, whatever the theme is, because their colours are made for that.

use crate::shots::Shots;
use crate::style::{Ui, ui};
use crate::widgets::Seen;
use crate::zoom;
use gpui::{prelude::*, *};
use std::collections::HashSet;
use std::rc::Rc;
use yonder_media::office::{Align, Block, Document, Fill, Outline, Paragraph, Rgb, Run, Shape, Slides, Step, Table};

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

/// `scale` is how many pixels a point has.
fn paragraph(p: &Paragraph, usual: Hsla, scale: f32, ui: &Ui, cx: &mut App) -> Div {
    // A paragraph has one size here. The one that most of its letters have.
    let size = |r: &Run| r.size;
    let most = p.runs.iter().max_by_key(|r| (r.text.chars().count(), r.size as i32)).map_or(11., size);
    let mut text = String::new();
    let mut runs = Vec::new();
    for run in &p.runs {
        let letters = if run.raised > 0 { raised(&run.text) } else { run.text.replace('\t', "    ") };
        let color = run.colour.map_or(usual, paint);
        let color = if run.link.is_some() && run.colour.is_none() { rgb(0x0b57d0).into() } else { color };
        let mut font = gpui::font(font(run.font.as_deref(), ui, cx));
        font.weight = if run.bold { FontWeight::BOLD } else { FontWeight::NORMAL };
        font.style = if run.italic { FontStyle::Italic } else { FontStyle::Normal };
        text.push_str(&letters);
        runs.push(TextRun {
            len: letters.len(),
            font,
            color,
            background_color: run.back.map(paint),
            underline: (run.underlined || run.link.is_some()).then_some(UnderlineStyle {
                color: Some(color),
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
        div().flex_none().w(px(room * scale)).ml(px(-(room.min(p.indent)) * scale)).text_color(color).child(m.clone())
    });
    let words = div().flex_1().min_w_0().map(|d| match p.align {
        Align::Left => d,
        Align::Centre => d.text_center(),
        Align::Right => d.text_right(),
    });
    let words = if text.is_empty() { words.child(" ") } else { words.child(StyledText::new(text).with_runs(runs)) };
    div()
        .flex()
        .w_full()
        .pl(px(p.indent.clamp(0., 300.) * scale))
        .pt(px(p.before.clamp(0., 80.) * scale))
        .pb(px(p.after.clamp(0., 80.) * scale))
        .text_size(px(most * scale))
        .line_height(px(most * scale * 1.22 * p.lines.max(0.7)))
        .children(mark)
        .child(words)
}

fn table(t: &Table, scale: f32, shots: &Entity<Shots>, width: f32, ui: &Ui, cx: &mut App) -> Div {
    let line: Hsla = rgb(0xb9bec6).into();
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
                    false => cell.blocks.iter().map(|b| block(b, scale, inner, shots, ui, cx)).collect(),
                };
                div()
                    .flex_none()
                    .w(relative(part))
                    .px(px(5. * scale))
                    .py(px(3. * scale))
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

/// `width` is how much room there is, in points.
fn block(b: &Block, scale: f32, width: f32, shots: &Entity<Shots>, ui: &Ui, cx: &mut App) -> AnyElement {
    match b {
        Block::Text(p) => paragraph(p, rgb(0x1b1d21).into(), scale, ui, cx).into_any_element(),
        Block::Table(t) => div().py(px(4. * scale)).child(table(t, scale, shots, width, ui, cx)).into_any_element(),
        Block::Picture(p) => {
            let shot = shots.update(cx, |s, cx| s.get(&p.name, cx));
            let natural = shot.as_ref().map_or((200., 120.), |s| {
                let size = s.size(0);
                (i32::from(size.width) as f32 * 0.75, i32::from(size.height) as f32 * 0.75)
            });
            let (w, h) = if p.w > 1. && p.h > 1. { (p.w, p.h) } else { natural };
            let part = (width / w).min(1.);
            let room = div().my(px(4. * scale)).w(px(w * part * scale)).h(px(h * part * scale));
            match shot {
                Some(shot) => room
                    .child(img(ImageSource::Render(shot)).size_full().object_fit(ObjectFit::Fill))
                    .into_any_element(),
                None => room.bg(rgb(0xeceef1)).into_any_element(),
            }
        }
        Block::Page => div()
            .w_full()
            .my(px(18. * scale))
            .border_t_1()
            .border_dashed()
            .border_color(rgb(0xc3c8d0))
            .into_any_element(),
    }
}

// ── Word documents ──────────────────────────────────────────────────────────────────────────────────────────────────

pub struct Paper {
    blocks: Rc<Vec<Block>>,
    text: SharedString,
    shots: Entity<Shots>,
    list: ListState,
    zoom: f32,
    room: Size<Pixels>,
}

impl Paper {
    pub fn new(document: Document, cx: &mut Context<Self>) -> Self {
        let text = document.text().into();
        let shots = cx.new(|cx| Shots::new(document.pictures, cx));
        let list = ListState::new(document.blocks.len(), ListAlignment::Top, px(800.));
        cx.observe(&shots, |this: &mut Self, _, cx| {
            // A picture without a size of its own changes how high its place is.
            this.list.remeasure();
            cx.notify();
        })
        .detach();
        Self { blocks: Rc::new(document.blocks), text, shots, list, zoom: 1., room: Size::default() }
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
        let paper = (room - 24.).min((TEXT * 1.33 + 2. * MARGIN * 1.33) * self.zoom.max(1.));
        // A point is a third larger than a pixel, and a bit less where there is little room.
        let scale = (1.33 * (paper / (TEXT * 1.33)).clamp(0.72, 1.)) * self.zoom;
        let width = (paper - 2. * margin) / scale;
        let (blocks, shots, base, last) = (self.blocks.clone(), self.shots.clone(), ui.clone(), self.blocks.len());
        let list = list(self.list.clone(), move |at, _, cx| {
            let made = block(&blocks[at], scale, width, &shots, &base, cx);
            let page = div()
                .w(px(paper))
                .px(px(margin))
                .bg(white())
                .when(at == 0, |d| d.mt(px(12.)).pt(px(margin)))
                .when(at + 1 == last, |d| d.mb(px(12.)).pb(px(margin)))
                .child(made);
            div().w_full().flex().justify_center().child(page).into_any_element()
        });
        let copy = crate::widgets::tool("copy-text", crate::icons::Icon::copy, false, &ui)
            .aria_label("Copy all of the text")
            .tooltip(crate::widgets::tip("Copy all of the text"))
            .on_click(cx.listener(|this, _, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(this.text.to_string()));
                crate::state::toast(crate::state::Tone::Good, "The text is copied", None, cx);
            }));
        div()
            .relative()
            .size_full()
            .bg(ui.muted.opacity(0.1))
            .seen("paper")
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
            .child(list.size_full())
            .child(div().absolute().top_3().right_4().child(ui.floating().rounded(ui.radius).p_0p5().child(copy)))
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
}

impl Deck {
    pub fn new(mut slides: Slides, cx: &mut Context<Self>) -> Self {
        let pictures = std::mem::take(&mut slides.pictures);
        let shots = cx.new(|cx| Shots::new(pictures, cx));
        cx.observe(&shots, |_, _, cx| cx.notify()).detach();
        let notes = slides.slides.iter().any(|s| !s.notes.is_empty());
        Self { slides: Rc::new(slides), shots, list: UniformListScrollHandle::new(), room: Size::default(), notes }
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

fn shape(s: &Shape, scale: f32, shots: &Entity<Shots>, ui: &Ui, cx: &mut App) -> Div {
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
            img(ImageSource::Render(shot))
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
        return out.child(table(t, scale, shots, w, ui, cx));
    }
    if s.text.is_empty() {
        return out;
    }
    let lines: Vec<Div> = s.text.iter().map(|p| paragraph(p, black(), scale, ui, cx)).collect();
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
        let list = uniform_list("slides", slides.slides.len(), move |range, _, cx| {
            range
                .map(|n| {
                    let slide = &slides.slides[n];
                    let whole = Shape { w, h, fill: slide.back.clone(), ..Default::default() };
                    let back = shape(&whole, scale, &shots, &base, cx);
                    let shapes: Vec<Div> = slide.shapes.iter().map(|s| shape(s, scale, &shots, &base, cx)).collect();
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
            .child(list.track_scroll(&self.list).size_full())
            .child(crate::widgets::scrollbar("deck-scroll", &handle, &ui))
    }
}

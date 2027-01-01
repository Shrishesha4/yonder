//! A PDF, page below page. A page is drawn when it comes into sight, as fine as the screen can show it. Where its letters
//! stand is only found out once the mouse is over it, so that text can be selected.

use crate::icons::Icon;
use crate::menu::{self, Item};
use crate::select;
use crate::shots::drawn;
use crate::state::off;
use crate::style::ui;
use crate::widgets::{Seen, scrollbar};
use crate::zoom;
use gpui::{prelude::*, *};
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use yonder_media::pdf::{self, Letter, Pdf};

/// Around pages, and between two of them
const GAP: f32 = 12.;

/// A place on a page, in points from its upper left corner
type Place = (usize, f32, f32);

/// What is selected
#[derive(Clone, Copy, PartialEq)]
enum Picked {
    Nothing,
    /// From where the mouse was pressed to where it is. Two clicks select whole words, and three whole lines.
    Between(Place, Place, usize),
    All,
}

pub struct Pages {
    pdf: Arc<Mutex<Pdf>>,
    /// Width and height of each page, in points
    sizes: Vec<(f32, f32)>,
    /// The parts of one long page
    long: bool,
    /// 1 is as wide as there is room
    zoom: f32,
    room: Size<Pixels>,
    scroll: ScrollHandle,
    /// Pages that are drawn, with the width that they were drawn for
    kept: HashMap<usize, (u32, Arc<RenderImage>)>,
    wanted: Vec<(usize, u32)>,
    busy: bool,
    /// The letters of pages that the mouse was over
    letters: HashMap<usize, Rc<Vec<Letter>>>,
    reading: bool,
    picked: Picked,
    /// Where the mouse is while it selects
    held: Option<Point<Pixels>>,
    rolling: bool,
}

impl Pages {
    pub fn new(pdf: Pdf, cx: &mut Context<Self>) -> Self {
        cx.on_release(|this: &mut Self, cx| {
            for (_, picture) in this.kept.drain().map(|(_, k)| k) {
                cx.drop_image(picture, None);
            }
        })
        .detach();
        Self {
            sizes: (0..pdf.pages()).map(|i| pdf.size(i)).collect(),
            long: pdf.is_long(),
            pdf: Arc::new(Mutex::new(pdf)),
            zoom: 1.,
            room: Size::default(),
            scroll: ScrollHandle::new(),
            kept: HashMap::new(),
            wanted: Vec::new(),
            busy: false,
            letters: HashMap::new(),
            reading: false,
            picked: Picked::Nothing,
            held: None,
            rolling: false,
        }
    }

    /// Shows a newer one at the same place. The old pictures stay until there are new ones.
    #[cfg(target_os = "macos")]
    pub fn replace(&mut self, pdf: Pdf, cx: &mut Context<Self>) {
        self.sizes = (0..pdf.pages()).map(|i| pdf.size(i)).collect();
        self.long = pdf.is_long();
        self.pdf = Arc::new(Mutex::new(pdf));
        self.kept.values_mut().for_each(|k| k.0 = 0);
        self.letters.clear();
        (self.picked, self.held) = (Picked::Nothing, None);
        let gone: Vec<usize> = self.kept.keys().copied().filter(|p| *p >= self.sizes.len()).collect();
        for (_, picture) in gone.iter().filter_map(|p| self.kept.remove(p)) {
            cx.drop_image(picture, None);
        }
        cx.notify();
    }

    /// Goes to a place, from 0 at the top to 1 at the end.
    #[cfg(target_os = "macos")]
    pub fn show_part(&mut self, part: f32, cx: &mut Context<Self>) {
        let most = self.scroll.max_offset().y;
        self.scroll.set_offset(point(self.scroll.offset().x, -most * part.clamp(0., 1.)));
        cx.notify();
    }

    /// Pixels on the screen for a point of the page
    fn scale(&self) -> f32 {
        let widest = self.sizes.iter().map(|s| s.0).fold(1., f32::max);
        // Not wider than comfortable, however large the window is
        ((f32::from(self.room.width) - 40.).clamp(80., 1100.) / widest) * self.zoom
    }

    /// Where a page starts
    fn tops(&self) -> Vec<f32> {
        let scale = self.scale();
        let gap = if self.long { 0. } else { GAP };
        let mut top = GAP;
        self.sizes
            .iter()
            .map(|(_, h)| {
                let at = top;
                top += h * scale + gap;
                at
            })
            .collect()
    }

    pub fn page(&self) -> usize {
        let middle = f32::from(-self.scroll.offset().y) + f32::from(self.room.height) * 0.4;
        self.tops().partition_point(|t| *t <= middle).max(1)
    }

    pub fn about(&self) -> String {
        match self.sizes.len() {
            _ if self.long => "Web page".into(),
            1 => "1 page".into(),
            n => format!("Page {} of {n}", self.page()),
        }
    }

    #[cfg(feature = "tour")]
    pub fn drawn(&self) -> usize {
        self.kept.len()
    }

    /// Which pages are in sight
    fn sight(&self, tops: &[f32]) -> Range<usize> {
        let top = f32::from(-self.scroll.offset().y);
        let bottom = top + f32::from(self.room.height);
        let first = tops.partition_point(|t| *t <= top).saturating_sub(1);
        first..tops.partition_point(|t| *t < bottom).max(first + 1).min(tops.len())
    }

    /// How far a page is from the left
    fn left(&self, page: usize) -> f32 {
        let scale = self.scale();
        let widest = self.sizes.iter().map(|s| s.0).fold(1., f32::max) * scale;
        let wide = self.sizes[page].0 * scale;
        ((f32::from(self.room.width) - wide) / 2.).max(GAP).max((widest - wide) / 2.)
    }

    /// Which place of which page is there on the screen
    fn place(&self, at: Point<Pixels>) -> Option<Place> {
        let at = at - self.scroll.bounds().origin - self.scroll.offset();
        let (x, y) = (f32::from(at.x), f32::from(at.y));
        let tops = self.tops();
        let page = tops.partition_point(|t| *t <= y).saturating_sub(1);
        let scale = self.scale();
        let top = tops.get(page)?;
        Some((page, (x - self.left(page)) / scale, (y - top) / scale))
    }

    /// Finds out where the letters of the pages in sight are, one page after the other.
    fn read(&mut self, cx: &mut Context<Self>) {
        let wanted = self.sight(&self.tops()).find(|p| !self.letters.contains_key(p));
        let Some(page) = wanted.filter(|_| !self.reading) else { return };
        self.reading = true;
        let pdf = self.pdf.clone();
        let from = pdf.clone();
        let work = off(move || pdf.lock().unwrap_or_else(|e| e.into_inner()).letters(page));
        cx.spawn(async move |this, cx| {
            let letters = work.await;
            let _ = this.update(cx, |this, cx| {
                this.reading = false;
                if Arc::ptr_eq(&from, &this.pdf) {
                    this.letters.insert(page, Rc::new(letters));
                }
                if this.picked != Picked::Nothing {
                    cx.notify();
                }
                this.read(cx);
            });
        })
        .detach();
    }

    fn press(&mut self, e: &MouseDownEvent, cx: &mut Context<Self>) {
        let Some(at) = self.place(e.position) else { return };
        self.picked = match self.picked {
            Picked::Between(from, _, unit) if e.modifiers.shift => Picked::Between(from, at, unit),
            _ => Picked::Between(at, at, e.click_count.clamp(1, 3)),
        };
        self.held = Some(e.position);
        self.read(cx);
        cx.notify();
    }

    /// Notices where the mouse goes, also outside of the pages while it is held.
    fn follow(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let this = cx.entity();
        let listen = move |bounds: Bounds<Pixels>, _: (), window: &mut Window, _: &mut App| {
            window.on_mouse_event(move |e: &MouseMoveEvent, phase, _, cx| {
                if phase == DispatchPhase::Bubble {
                    this.update(cx, |this, cx| this.moved(e, bounds.contains(&e.position), cx));
                }
            });
        };
        canvas(|_, _, _| {}, listen).absolute().top_0().left_0().size_full()
    }

    fn moved(&mut self, e: &MouseMoveEvent, inside: bool, cx: &mut Context<Self>) {
        if self.held.is_none() || e.pressed_button != Some(MouseButton::Left) {
            self.held = None;
            if inside {
                self.read(cx);
            }
            return;
        }
        self.held = Some(e.position);
        self.stretch(cx);
        let bounds = self.scroll.bounds();
        if (e.position.y < bounds.top() || e.position.y > bounds.bottom())
            && !std::mem::replace(&mut self.rolling, true)
        {
            self.roll(cx);
        }
    }

    /// Selects as far as the mouse is now.
    fn stretch(&mut self, cx: &mut Context<Self>) {
        let Some(at) = self.held.and_then(|at| self.place(at)) else { return };
        if let Picked::Between(_, to, _) = &mut self.picked {
            *to = at;
        }
        self.read(cx);
        cx.notify();
    }

    /// Goes on while the mouse is held above or below the pages.
    fn roll(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(30)).await;
                let goes = this.update(cx, |this, cx| {
                    let bounds = this.scroll.bounds();
                    let by = this
                        .held
                        .map_or(px(0.), |at| (at.y - bounds.bottom()).max(px(0.)) + (at.y - bounds.top()).min(px(0.)));
                    this.rolling = by != px(0.);
                    if this.rolling {
                        let (at, most) = (this.scroll.offset(), this.scroll.max_offset().y);
                        let by = by.clamp(px(-120.), px(120.)) * 0.4;
                        this.scroll.set_offset(point(at.x, (at.y - by).clamp(-most, px(0.))));
                        this.stretch(cx);
                    }
                    this.rolling
                });
                if !matches!(goes, Ok(true)) {
                    break;
                }
            }
        })
        .detach();
    }

    pub fn select_all(&mut self, cx: &mut Context<Self>) {
        self.picked = Picked::All;
        self.read(cx);
        cx.notify();
    }

    pub fn select_none(&mut self, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.picked, Picked::Nothing) != Picked::Nothing {
            cx.notify();
        }
    }

    /// Copies what is selected. False if nothing is.
    pub fn copy_selected(&mut self, cx: &mut Context<Self>) -> bool {
        let pages = match self.picked {
            Picked::Nothing => return false,
            Picked::All => 0..self.sizes.len(),
            Picked::Between(a, b, _) => a.0.min(b.0)..a.0.max(b.0) + 1,
        };
        // One click selects nothing.
        let some = pages.len() > 1
            || self.letters.get(&pages.start).is_some_and(|l| !chosen(self.picked, pages.start, l).is_empty());
        if some {
            self.copy(self.picked, pages, "The selected text is", cx);
        }
        some
    }

    pub fn copy_all(&mut self, cx: &mut Context<Self>) {
        self.copy(Picked::All, 0..self.sizes.len(), "All of the text is", cx);
    }

    fn copy(&self, picked: Picked, pages: Range<usize>, what: &'static str, cx: &mut Context<Self>) {
        let (pdf, gap) = (self.pdf.clone(), if self.long { "\n" } else { "\n\n" });
        let work = off(move || {
            let read = |page| {
                // Pages can still be drawn in between.
                let letters = pdf.lock().unwrap_or_else(|e| e.into_inner()).letters(page);
                pdf::written(&letters[chosen(picked, page, &letters)])
            };
            pages.map(read).filter(|t| !t.is_empty()).collect::<Vec<_>>().join(gap)
        });
        cx.spawn(async move |_, cx| {
            let text = work.await;
            cx.update(|cx| select::copied(text, what, cx));
        })
        .detach();
    }

    /// The menu of a right click
    fn offer(&mut self, e: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let this = cx.entity();
        let mut items = Vec::new();
        let some = match self.picked {
            Picked::Between(a, b, unit) => a != b || unit > 1,
            picked => picked == Picked::All,
        };
        if some {
            let this = this.clone();
            let copy = move |_: &mut Window, cx: &mut App| _ = this.update(cx, |this, cx| this.copy_selected(cx));
            items.push(Item::run("Copy", Icon::copy, copy));
        }
        let (all, page, whole) = (this.clone(), self.page() - 1, this);
        items.push(Item::run("Select all of the text", Icon::log, move |_, cx| {
            all.update(cx, |this, cx| this.select_all(cx));
        }));
        if self.sizes.len() > 1 && !self.long {
            let this = whole.clone();
            items.push(Item::run("Copy the text of this page", Icon::copy, move |_, cx| {
                this.update(cx, |this, cx| this.copy(Picked::All, page..page + 1, "The text of this page is", cx));
            }));
        }
        items.push(Item::run("Copy all of the text", Icon::copy, move |_, cx| {
            whole.update(cx, |this, cx| this.copy_all(cx));
        }));
        cx.stop_propagation();
        menu::open(e.position, items, window, cx);
    }

    #[cfg(feature = "tour")]
    pub fn letter(&self, page: usize, n: usize) -> Option<Point<Pixels>> {
        let letter = self.letters.get(&page)?.get(n)?;
        let scale = self.scale();
        let (x, y) = (letter.x * scale + self.left(page), (letter.y - letter.size * 0.3) * scale + self.tops()[page]);
        Some(self.scroll.bounds().origin + self.scroll.offset() + point(px(x + 1.), px(y)))
    }

    fn resize(&mut self, by: f32, at: Option<Point<Pixels>>, cx: &mut Context<Self>) {
        let before = self.zoom;
        self.zoom = if by == 0. { 1. } else { (self.zoom * by).clamp(0.25, 6.) };
        let at = at.unwrap_or(point(self.room.width / 2., self.room.height / 2.));
        self.scroll.set_offset(zoom::keep(self.scroll.offset(), at, self.zoom / before));
        cx.notify();
    }

    fn work(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let Some((page, width)) = self.wanted.pop() else { return };
        self.busy = true;
        let pdf = self.pdf.clone();
        let from = pdf.clone();
        let work = off(move || {
            // A page that breaks the drawing must not keep all others from being drawn.
            let pdf = pdf.lock().unwrap_or_else(|e| e.into_inner());
            pdf.draw(page, width).map(drawn)
        });
        cx.spawn(async move |this, cx| {
            let made = work.await;
            let _ = this.update(cx, |this, cx| {
                this.busy = false;
                // It may belong to an older version by now.
                let made = made.filter(|_| Arc::ptr_eq(&from, &this.pdf));
                if let Some(picture) = made
                    && let Some((_, old)) = this.kept.insert(page, (width, picture))
                {
                    cx.drop_image(old, None);
                }
                cx.notify();
                this.work(cx);
            });
        })
        .detach();
    }
}

/// What of a page is selected
fn chosen(picked: Picked, page: usize, letters: &[Letter]) -> Range<usize> {
    let (from, to, unit) = match picked {
        Picked::Nothing => return 0..0,
        Picked::All => return 0..letters.len(),
        Picked::Between(from, to, unit) => (from, to, unit),
    };
    // None if that end is on another page
    let reach = |(on, x, y): Place| {
        let at = (on == page).then(|| pdf::letter_at(letters, x, y)).flatten()?;
        Some(if unit == 1 { at..at } else { pdf::around(letters, pdf::letter_under(letters, x, y)?, unit == 3) })
    };
    let (first, last) = if from.0 <= to.0 { (from, to) } else { (to, from) };
    if page < first.0 || page > last.0 {
        return 0..0;
    }
    match (reach(first), reach(last)) {
        (Some(a), Some(b)) => a.start.min(b.start)..a.end.max(b.end),
        (Some(a), None) => a.start..letters.len(),
        (None, Some(b)) => 0..b.end,
        (None, None) if first.0 < page && page < last.0 => 0..letters.len(),
        (None, None) => 0..0,
    }
}

/// Where the background of selected letters is: left, top, width and height, one for each line
fn backs(letters: &[Letter]) -> Vec<[f32; 4]> {
    let mut out: Vec<[f32; 4]> = Vec::new();
    for l in letters {
        let (top, high) = (l.y - l.size * 0.82, l.size * 1.08);
        match out.last_mut() {
            Some([x, y, w, h])
                if (*y + *h - top - high).abs() < l.size * 0.4 && l.x >= *x && l.x - *x - *w < l.size * 3. =>
            {
                let bottom = (*y + *h).max(top + high);
                *w = (l.x + l.wide - *x).max(*w);
                *y = y.min(top);
                *h = bottom - *y;
            }
            _ => out.push([l.x, top, l.wide, high]),
        }
    }
    out
}

impl Render for Pages {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let ui = ui(cx);
        let (scale, tops) = (self.scale(), self.tops());
        let widest = self.sizes.iter().map(|s| s.0).fold(1., f32::max) * scale;
        let whole = tops.last().zip(self.sizes.last()).map_or(0., |(t, s)| t + s.1 * scale + GAP);
        let Range { start: first, end: last } = self.sight(&tops);

        self.wanted.clear();
        if self.room.width > px(0.) {
            let near = first.saturating_sub(1)..(last + 1).min(tops.len());
            // What was asked for last is drawn first, so the pages that are seen come at the end.
            let order = near.clone().filter(|p| !(first..last).contains(p)).chain((first..last).rev());
            for page in order {
                let width = (self.sizes[page].0 * scale * window.scale_factor()).round() as u32;
                if self.kept.get(&page).is_none_or(|(w, _)| *w != width) {
                    self.wanted.push((page, width));
                }
            }
            let far: Vec<usize> =
                self.kept.keys().copied().filter(|p| *p + 4 < near.start || *p > near.end + 4).collect();
            for page in far {
                if let Some((_, picture)) = self.kept.remove(&page) {
                    cx.drop_image(picture, Some(window));
                }
            }
            self.work(cx);
        }

        let mark = select::mark(cx);
        let shown = (first..last).map(|page| {
            let (w, h) = self.sizes[page];
            let paper =
                div().absolute().left(px(self.left(page))).top(px(tops[page])).w(px(w * scale)).h(px(h * scale));
            let picture = self.kept.get(&page).map(|(_, p)| p.clone());
            let letters = self.letters.get(&page);
            let picked = letters.map_or(Vec::new(), |l| backs(&l[chosen(self.picked, page, l)]));
            paper
                .bg(white())
                .when(!self.long, |d| d.shadow_md())
                .children(picture.map(|p| img(ImageSource::Render(p)).size_full().object_fit(ObjectFit::Fill)))
                .children(picked.into_iter().map(|[x, y, w, h]| {
                    let back = div().absolute().left(px(x * scale)).top(px(y * scale));
                    back.w(px(w * scale)).h(px(h * scale)).bg(mark)
                }))
        });
        let content = div()
            .relative()
            .flex_none()
            .w(px((widest + 2. * GAP).max(f32::from(self.room.width))))
            .h(px(whole))
            .children(shown);
        let (view, count) = (cx.entity(), self.sizes.len());
        let about = if count > 1 && !self.long { format!("{} / {count}", self.page()) } else { String::new() };
        div()
            .relative()
            .size_full()
            .bg(ui.muted.opacity(0.1))
            .seen("pages")
            .child(zoom::measure(&view, self.room, |this, size, _| this.room = size))
            .child(self.follow(cx))
            .child(
                div()
                    .id("pages")
                    .size_full()
                    .flex()
                    .flex_col()
                    .overflow_scroll()
                    .track_scroll(&self.scroll)
                    .cursor_text()
                    .on_mouse_down(MouseButton::Left, cx.listener(|this, e, _, cx| this.press(e, cx)))
                    .on_mouse_down(MouseButton::Right, cx.listener(|this, e, window, cx| this.offer(e, window, cx)))
                    .on_scroll(cx.listener(|this, e: &ScrollEvent, _, cx| {
                        if let Some(by) = zoom::wheel(e) {
                            cx.stop_propagation();
                            this.resize(by, Some(e.position - this.scroll.bounds().origin), cx);
                        }
                    }))
                    .on_pinch(cx.listener(|this, e: &PinchEvent, _, cx| {
                        this.resize(1. + e.delta, Some(e.position - this.scroll.bounds().origin), cx);
                    }))
                    .child(content),
            )
            .child(scrollbar("pages-scroll", &self.scroll, &ui))
            .child(zoom::buttons(about, self.zoom, &ui, move |by, _, cx| {
                view.update(cx, |this, cx| this.resize(by, None, cx));
            }))
    }
}

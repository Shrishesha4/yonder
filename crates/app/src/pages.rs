//! A PDF, page below page. A page is drawn when it comes into sight, as fine as the screen can show it.

use crate::icons::Icon;
use crate::shots::drawn;
use crate::state::{Tone, off, toast};
use crate::style::ui;
use crate::widgets::{Seen, scrollbar, tip, tool};
use crate::zoom;
use gpui::{prelude::*, *};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use yonder_media::pdf::Pdf;

/// Around pages, and between two of them
const GAP: f32 = 12.;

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
        }
    }

    /// Shows a newer one at the same place. The old pictures stay until there are new ones.
    #[cfg(target_os = "macos")]
    pub fn replace(&mut self, pdf: Pdf, cx: &mut Context<Self>) {
        self.sizes = (0..pdf.pages()).map(|i| pdf.size(i)).collect();
        self.long = pdf.is_long();
        self.pdf = Arc::new(Mutex::new(pdf));
        self.kept.values_mut().for_each(|k| k.0 = 0);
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

    /// Copies the text of the page that is looked at.
    fn copy(&self, cx: &mut Context<Self>) {
        let (pdf, page) = (self.pdf.clone(), self.page());
        let work = off(move || pdf.lock().unwrap_or_else(|e| e.into_inner()).text(page - 1));
        cx.spawn(async move |_, cx| {
            let text = work.await;
            cx.update(|cx| {
                if text.trim().is_empty() {
                    return toast(Tone::Plain, "There is no text on this page. It may be a picture.", None, cx);
                }
                cx.write_to_clipboard(ClipboardItem::new_string(text));
                toast(Tone::Good, format!("The text of page {page} is copied"), None, cx);
            });
        })
        .detach();
    }

    #[cfg(feature = "tour")]
    pub fn drawn(&self) -> usize {
        self.kept.len()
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

impl Render for Pages {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let ui = ui(cx);
        let (scale, tops) = (self.scale(), self.tops());
        let widest = self.sizes.iter().map(|s| s.0).fold(1., f32::max) * scale;
        let whole = tops.last().zip(self.sizes.last()).map_or(0., |(t, s)| t + s.1 * scale + GAP);
        let top = f32::from(-self.scroll.offset().y);
        let bottom = top + f32::from(self.room.height);
        let first = tops.partition_point(|t| *t <= top).saturating_sub(1);
        let last = tops.partition_point(|t| *t < bottom).max(first + 1).min(tops.len());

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

        let shown = (first..last).map(|page| {
            let (w, h) = self.sizes[page];
            let left = ((f32::from(self.room.width) - w * scale) / 2.).max(GAP).max((widest - w * scale) / 2.);
            let paper = div().absolute().left(px(left)).top(px(tops[page])).w(px(w * scale)).h(px(h * scale));
            let picture = self.kept.get(&page).map(|(_, p)| p.clone());
            paper
                .bg(white())
                .when(!self.long, |d| d.shadow_md())
                .children(picture.map(|p| img(ImageSource::Render(p)).size_full().object_fit(ObjectFit::Fill)))
        });
        let content = div()
            .relative()
            .flex_none()
            .w(px((widest + 2. * GAP).max(f32::from(self.room.width))))
            .h(px(whole))
            .children(shown);
        let copy = tool("copy-text", Icon::copy, false, &ui)
            .aria_label("Copy the text of this page")
            .tooltip(tip("Copy the text of this page"))
            .on_click(cx.listener(|this, _, _, cx| this.copy(cx)));
        let (view, count) = (cx.entity(), self.sizes.len());
        let about = if count > 1 && !self.long { format!("{} / {count}", self.page()) } else { String::new() };
        div()
            .relative()
            .size_full()
            .bg(ui.muted.opacity(0.1))
            .seen("pages")
            .child(zoom::measure(&view, self.room, |this, size, _| this.room = size))
            .child(
                div()
                    .id("pages")
                    .size_full()
                    .flex()
                    .flex_col()
                    .overflow_scroll()
                    .track_scroll(&self.scroll)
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
            .child(div().absolute().top_3().right_4().child(ui.floating().rounded(ui.radius).p_0p5().child(copy)))
            .child(zoom::buttons(about, self.zoom, &ui, move |by, _, cx| {
                view.update(cx, |this, cx| this.resize(by, None, cx));
            }))
    }
}

//! A picture that can be made larger and moved about.

use crate::state::off;
use crate::style::ui;
use crate::widgets::Seen;
use crate::zoom;
use gpui::{prelude::*, *};
use std::sync::Arc;

/// Gives the picture again with more pixels
pub type Finer = Box<dyn FnOnce() -> Option<Arc<RenderImage>> + Send>;

pub struct PhotoView {
    picture: Arc<RenderImage>,
    /// Of the file, in pixels
    size: (u32, u32),
    /// Pixels of the screen for one of the picture's. None is as large as there is room.
    zoom: Option<f32>,
    /// Of the middle, from the middle of the window
    moved: Point<Pixels>,
    room: Size<Pixels>,
    origin: Point<Pixels>,
    held: Option<Point<Pixels>>,
    finer: Option<Finer>,
}

impl PhotoView {
    pub fn new(picture: Arc<RenderImage>, size: (u32, u32), finer: Option<Finer>, cx: &mut Context<Self>) -> Self {
        cx.on_release(|this: &mut Self, cx| cx.drop_image(this.picture.clone(), None)).detach();
        Self {
            picture,
            size,
            zoom: None,
            moved: Point::default(),
            room: Size::default(),
            origin: Point::default(),
            held: None,
            finer,
        }
    }

    pub fn size(&self) -> (u32, u32) {
        self.size
    }

    /// Its zoom if it just fits. Small ones aren't made larger.
    fn fitting(&self, window: &Window) -> f32 {
        let (w, h) = (f32::from(self.room.width) - 32., f32::from(self.room.height) - 32.);
        let part = (w / self.size.0.max(1) as f32).min(h / self.size.1.max(1) as f32);
        part.clamp(0.001, 1. / window.scale_factor())
    }

    fn resize(&mut self, by: f32, at: Option<Point<Pixels>>, window: &mut Window, cx: &mut Context<Self>) {
        let fits = self.fitting(window);
        let before = self.zoom.unwrap_or(fits);
        if by == 0. {
            (self.zoom, self.moved) = (None, Point::default());
            return cx.notify();
        }
        let now = (before * by).clamp((fits * 0.5).min(zoom::LEAST), zoom::MOST);
        let middle = point(self.room.width / 2., self.room.height / 2.);
        let at = at.map_or(Point::default(), |p| p - self.origin - middle);
        self.moved = zoom::keep(self.moved, at, now / before);
        self.zoom = Some(now);
        self.tame(now);
        // The first picture was made for the window. A closer look needs all of its pixels.
        let has = i32::from(self.picture.size(0).width) as f32;
        if self.size.0 as f32 * now * window.scale_factor() > has * 1.1
            && let Some(finer) = self.finer.take()
        {
            let work = off(finer);
            cx.spawn_in(window, async move |this, cx| {
                let made = work.await;
                let _ = this.update_in(cx, |this, window, cx| {
                    if let Some(picture) = made {
                        let old = std::mem::replace(&mut this.picture, picture);
                        cx.drop_image(old, Some(window));
                    }
                    cx.notify();
                });
            })
            .detach();
        }
        cx.notify();
    }

    /// Some of it always stays in sight.
    fn tame(&mut self, zoom: f32) {
        let far = |side: u32, room: Pixels| ((px(side as f32 * zoom) - room) / 2.).max(px(0.)) + px(24.);
        let (x, y) = (far(self.size.0, self.room.width), far(self.size.1, self.room.height));
        self.moved = point(self.moved.x.clamp(-x, x), self.moved.y.clamp(-y, y));
    }
}

impl Render for PhotoView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let ui = ui(cx);
        let zoom = self.zoom.unwrap_or_else(|| self.fitting(window));
        let (w, h) = (px(self.size.0 as f32 * zoom), px(self.size.1 as f32 * zoom));
        let left = (self.room.width - w) / 2. + self.moved.x;
        let top = (self.room.height - h) / 2. + self.moved.y;
        let view = cx.entity();
        let weak = view.downgrade();
        let note = move |b: Bounds<Pixels>, _: &mut Window, cx: &mut App| {
            let _ = weak.update(cx, |this: &mut Self, _| this.origin = b.origin);
        };
        div()
            .id("photo")
            .relative()
            .size_full()
            .overflow_hidden()
            .seen("photo")
            .child(zoom::measure(&view, self.room, |this, size, _| this.room = size))
            .child(canvas(note, |_, _, _, _| {}).absolute().size_full())
            .when(self.room.width > px(0.), |d| {
                d.child(
                    img(ImageSource::Render(self.picture.clone()))
                        .id("picture")
                        .absolute()
                        .left(left)
                        .top(top)
                        .w(w)
                        .h(h)
                        .object_fit(ObjectFit::Fill),
                )
            })
            .cursor(if self.held.is_some() { CursorStyle::ClosedHand } else { CursorStyle::Arrow })
            .on_pinch(
                cx.listener(|this, e: &PinchEvent, window, cx| this.resize(1. + e.delta, Some(e.position), window, cx)),
            )
            .on_scroll(cx.listener(|this, e: &ScrollEvent, window, cx| {
                cx.stop_propagation();
                if let Some(by) = zoom::wheel(e) {
                    return this.resize(by, Some(e.position), window, cx);
                }
                if let Some(zoom) = this.zoom {
                    this.moved += e.delta.pixel_delta(px(20.));
                    this.tame(zoom);
                    cx.notify();
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, e: &MouseDownEvent, window, cx| {
                    if e.click_count == 2 {
                        // One pixel for one pixel, or all of it again
                        let real = 1. / window.scale_factor() / this.zoom.unwrap_or_else(|| this.fitting(window));
                        let by = if this.zoom.is_some() || (real - 1.).abs() < 0.01 { 0. } else { real };
                        return this.resize(by, Some(e.position), window, cx);
                    }
                    this.held = Some(e.position);
                    cx.notify();
                }),
            )
            .on_mouse_move(cx.listener(|this, e: &MouseMoveEvent, _, cx| {
                if let (Some(from), Some(zoom), Some(MouseButton::Left)) = (this.held, this.zoom, e.pressed_button) {
                    this.moved += e.position - from;
                    this.held = Some(e.position);
                    this.tame(zoom);
                    cx.notify();
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.held = None;
                    cx.notify();
                }),
            )
            .on_mouse_up_out(MouseButton::Left, cx.listener(|this, _, _, _| this.held = None))
            .child(zoom::buttons("", zoom * window.scale_factor(), &ui, move |by, window, cx| {
                view.update(cx, |this, cx| this.resize(by, None, window, cx));
            }))
    }
}

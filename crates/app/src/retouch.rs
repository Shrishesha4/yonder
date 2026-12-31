//! Changes a picture: cuts it, turns it, makes it level, and changes its light and colours. The original is only
//! replaced when the person says so.

use crate::convert::PhotoWish;
use crate::icons::{Icon, icon};
use crate::jobs::JobEvent;
use crate::make::{self, How, Item};
use crate::sheet::{self, Act, Unsaved, foot};
use crate::shots::drawn;
use crate::state::{Tone, off, small_change, toast, yonder};
use crate::style::{Ui, ui};
use crate::system;
use crate::widgets::{Look, Seen, button, slider, tip, tool};
use gpui::{prelude::*, *};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};
use yonder_core::fs::{Meta, Ticker};
use yonder_core::ops::{SavedBack, save_back};
use yonder_core::ssh::Lane;
use yonder_core::{Entry, Fs, Location};
use yonder_media::photo::{self, Edits, Format, Picture};

actions!(retouch, [Undo, Redo, SaveCopy, TurnLeft, TurnRight]);

pub fn keys(cx: &App) -> Vec<KeyBinding> {
    let main = if cfg!(target_os = "macos") { "cmd" } else { "ctrl" };
    let keys: [(&str, Box<dyn Action>); 5] = [
        ("z", Box::new(Undo)),
        ("shift-z", Box::new(Redo)),
        ("s", Box::new(SaveCopy)),
        ("l", Box::new(TurnLeft)),
        ("r", Box::new(TurnRight)),
    ];
    keys.map(|(key, action)| crate::commands::key(&format!("{main}-{key}"), action, "Retouch", cx)).into()
}

/// Longest side of what is shown while working
const SHOWN: u32 = 2000;
/// The frame can't get smaller than this part of the picture.
const LEAST: f32 = 0.02;

/// Which sides of the frame are held: -1 is left or top, 1 is right or bottom. None of them moves all of it.
type Grip = (i8, i8);

/// Where the frame is after it was pulled. `shape` is its width for each part of height, if that has to stay.
fn pull([l, t, r, b]: [f32; 4], (gx, gy): Grip, (dx, dy): (f32, f32), shape: Option<f32>) -> [f32; 4] {
    if (gx, gy) == (0, 0) {
        let (dx, dy) = (dx.clamp(-l, 1. - r), dy.clamp(-t, 1. - b));
        return [l + dx, t + dy, r + dx, b + dy];
    }
    let side = |low: f32, high: f32, g: i8, d: f32| match g {
        -1 => ((low + d).clamp(0., high - LEAST), high),
        1 => (low, (high + d).clamp(low + LEAST, 1.)),
        _ => (low, high),
    };
    let ((l, r), (t, b)) = (side(l, r, gx, dx), side(t, b, gy, dy));
    let Some(shape) = shape else { return [l, t, r, b] };
    let (w, h) = (r - l, b - t);
    let (w, h) = match (gx, gy) {
        (_, 0) => (w, w / shape),
        (0, _) => (h * shape, h),
        _ if w / shape > h => (w, w / shape),
        _ => (h * shape, h),
    };
    // The other side, or the middle, stays where it is.
    let room = |low: f32, high: f32, g: i8| match g {
        -1 => high,
        1 => 1. - low,
        _ => (low + high).min(2. - low - high),
    };
    let part = (room(l, r, gx) / w).min(room(t, b, gy) / h).min(1.);
    let put = |low: f32, high: f32, g: i8, long: f32| match g {
        -1 => (high - long, high),
        1 => (low, low + long),
        _ => ((low + high - long) / 2., (low + high + long) / 2.),
    };
    let ((l, r), (t, b)) = (put(l, r, gx, w * part), put(t, b, gy, h * part));
    [l.max(0.), t.max(0.), r.min(1.), b.min(1.)]
}

/// The largest frame of a shape inside another one, around the same middle
fn shaped([l, t, r, b]: [f32; 4], shape: f32) -> [f32; 4] {
    let (w, h) = ((r - l).min((b - t) * shape), (b - t).min((r - l) / shape));
    let (x, y) = ((l + r) / 2., (t + b) / 2.);
    [x - w / 2., y - h / 2., x + w / 2., y + h / 2.]
}

/// Turns what is seen by a quarter, with its frame.
fn turned(edits: &Edits, right: bool) -> Edits {
    let [l, t, r, b] = edits.crop;
    let crop = if right { [1. - b, l, 1. - t, r] } else { [t, 1. - r, b, 1. - l] };
    Edits { turns: (edits.turns + if right { 1 } else { 3 }) % 4, crop, ..*edits }
}

/// Swaps left and right of what is seen.
fn mirrored(edits: &Edits) -> Edits {
    let [l, t, r, b] = edits.crop;
    // It is mirrored before it is turned, so the turn goes the other way round.
    Edits {
        mirrored: !edits.mirrored,
        turns: (4 - edits.turns) % 4,
        tilt: -edits.tilt,
        crop: [1. - r, t, 1. - l, b],
        ..*edits
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Shape {
    Free,
    /// Of the picture itself
    Own,
    Of(u8, u8),
}

const SHAPES: [(Shape, &str); 7] = [
    (Shape::Free, "Free"),
    (Shape::Own, "As it is"),
    (Shape::Of(1, 1), "1:1"),
    (Shape::Of(5, 4), "5:4"),
    (Shape::Of(4, 3), "4:3"),
    (Shape::Of(3, 2), "3:2"),
    (Shape::Of(16, 9), "16:9"),
];

struct Shown {
    picture: Arc<RenderImage>,
    /// Of the picture as it is shown, in pixels of the file
    size: (u32, u32),
    of: Edits,
}

struct Held {
    grip: Grip,
    from: Point<Pixels>,
    crop: [f32; 4],
}

pub struct Retouch {
    focus: FocusHandle,
    place: Location,
    seen: Meta,
    /// All of it, for saving
    picture: Arc<Picture>,
    /// A smaller one to work on
    base: Arc<Picture>,
    edits: Edits,
    shape: Shape,
    /// The frame stands upright instead of lying.
    upright: bool,
    shown: Option<Shown>,
    busy: bool,
    /// Shows it as it was, while the button is held.
    before: bool,
    past: Vec<Edits>,
    future: Vec<Edits>,
    /// What was changed last and when, so that a long pull is one step
    last: (&'static str, Instant),
    saved: Edits,
    wish: PhotoWish,
    saving: bool,
    locked: bool,
    room: Bounds<Pixels>,
    held: Option<Held>,
    over: Option<Grip>,
}

impl Focusable for Retouch {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

/// Opens a picture to change it, or another program if that can't be done here.
pub fn open(place: Location, entry: Entry, window: &mut Window, cx: &mut App) {
    let path = place.path.clone();
    let read = move |fs: &dyn Fs| {
        let meta = fs.stat(&path, true)?;
        let data = make::whole(fs, &path, meta.size, &Ticker::default())?;
        let moves = crate::look::moving(&data).is_some();
        let picture = photo::read(&data)?;
        let base = picture.within(SHOWN).usual();
        Ok((meta, moves, picture, base, fs.read_only()))
    };
    let what = format!("You don't have the rights to read “{}”.", place.name());
    let work = small_change(&place, Lane::Browse, what, read, cx);
    let handle = window.window_handle();
    cx.spawn(async move |cx| {
        let (read, by) = work.await;
        let _ = handle.update(cx, |_, window, cx| match read {
            Err(e) if yonder_core::fs::is_stopped(&e) => {}
            Err(_) => system::open(place, entry, true, cx),
            Ok((_, true, ..)) => toast(Tone::Plain, "Pictures that move can't be changed here", None, cx),
            Ok((seen, _, picture, base, locked)) => {
                let place = Location { source: by, ..place };
                let view = cx.new(|cx| Retouch::new(place.clone(), seen, picture, base, locked, window, cx));
                let (changed, saving) = (view.clone(), view.clone());
                let unsaved = Unsaved {
                    name: place.name().into(),
                    is_there: Rc::new(move |cx| changed.read(cx).is_changed()),
                    save: Rc::new(move |then, window, cx| {
                        saving.update(cx, |this, cx| this.save_copy(cx));
                        then(window, cx);
                    }),
                };
                sheet::open_with_work(view, unsaved, window, cx);
            }
        });
    })
    .detach();
}

impl Retouch {
    fn new(
        place: Location,
        seen: Meta,
        picture: Picture,
        base: Picture,
        locked: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.on_release(|this: &mut Self, cx| {
            if let Some(shown) = this.shown.take() {
                cx.drop_image(shown.picture, None);
            }
        })
        .detach();
        let (w, h) = picture.size();
        let mut this = Self {
            focus: cx.focus_handle(),
            place,
            seen,
            picture: Arc::new(picture),
            base: Arc::new(base),
            edits: Edits::default(),
            shape: Shape::Free,
            upright: h > w,
            shown: None,
            busy: false,
            before: false,
            past: Vec::new(),
            future: Vec::new(),
            last: ("", Instant::now()),
            saved: Edits::default(),
            wish: PhotoWish::new(window, cx),
            saving: false,
            locked,
            room: Bounds::default(),
            held: None,
            over: None,
        };
        this.redraw(cx);
        this
    }

    fn is_changed(&self) -> bool {
        self.edits != self.saved
    }

    #[cfg(feature = "tour")]
    pub fn edits(&self) -> Edits {
        self.edits
    }

    /// Whether what is shown is what was asked for. For the tour.
    #[cfg(feature = "tour")]
    pub fn is_drawn(&self) -> bool {
        self.shown.as_ref().is_some_and(|s| s.of == self.edits.uncropped())
    }

    fn change(&mut self, what: &'static str, new: Edits, cx: &mut Context<Self>) {
        if new == self.edits {
            return;
        }
        // A slider that is still being pulled goes on with the same step.
        if self.last.0 != what || self.last.1.elapsed() > Duration::from_millis(700) {
            self.past.push(self.edits);
            self.future.clear();
        }
        self.last = (what, Instant::now());
        self.edits = new;
        self.redraw(cx);
    }

    fn step(&mut self, back: bool, cx: &mut Context<Self>) {
        let (from, to) = if back { (&mut self.past, &mut self.future) } else { (&mut self.future, &mut self.past) };
        let Some(new) = from.pop() else { return };
        to.push(std::mem::replace(&mut self.edits, new));
        self.last = ("", Instant::now());
        self.redraw(cx);
    }

    /// Draws it in the background, always the newest wish next.
    fn redraw(&mut self, cx: &mut Context<Self>) {
        cx.notify();
        let mut wanted = self.edits.uncropped();
        if self.before {
            let Edits { mirrored, turns, tilt, .. } = wanted;
            wanted = Edits { mirrored, turns, tilt, ..Default::default() };
        }
        if self.busy || self.shown.as_ref().is_some_and(|s| s.of == wanted) {
            return;
        }
        self.busy = true;
        let base = self.base.clone();
        let size = wanted.turned_size(self.picture.size());
        let work = off(move || drawn(wanted.apply(&base).pixels));
        cx.spawn(async move |this, cx| {
            let picture = work.await;
            let _ = this.update(cx, |this, cx| {
                this.busy = false;
                if let Some(old) = this.shown.replace(Shown { picture, size, of: wanted }) {
                    cx.drop_image(old.picture, None);
                }
                this.redraw(cx);
            });
        })
        .detach();
    }

    /// The width of the frame for each part of height, both as parts of the picture
    fn wanted_shape(&self) -> Option<f32> {
        let (w, h) = self.edits.turned_size(self.picture.size());
        let shape = match self.shape {
            Shape::Free => return None,
            Shape::Own => return Some(1.),
            Shape::Of(a, b) if self.upright => b as f32 / a as f32,
            Shape::Of(a, b) => a as f32 / b as f32,
        };
        Some(shape * h as f32 / w as f32)
    }

    fn set_shape(&mut self, shape: Shape, cx: &mut Context<Self>) {
        if self.shape == shape && matches!(shape, Shape::Of(a, b) if a != b) {
            // The same one again turns it.
            self.upright = !self.upright;
        }
        self.shape = shape;
        if let Some(shape) = self.wanted_shape() {
            // From all of the picture, so that the frame doesn't get smaller with every try
            let crop = shaped([0., 0., 1., 1.], shape);
            self.change("shape", Edits { crop, ..self.edits }, cx);
        }
        cx.notify();
    }

    fn turn(&mut self, right: bool, cx: &mut Context<Self>) {
        self.upright = !self.upright;
        self.last.0 = "";
        self.change("turn", turned(&self.edits, right), cx);
    }

    /// Where the picture is on the screen
    fn frame(&self) -> Bounds<Pixels> {
        let (w, h) = self.shown.as_ref().map_or((1, 1), |s| s.size);
        let room = self.room.size - size(px(48.), px(48.));
        let part = (f32::from(room.width) / w as f32).min(f32::from(room.height) / h as f32);
        // Small ones aren't blown up.
        let part = part.clamp(0.001, 1.);
        Bounds::centered_at(self.room.center(), size(px(w as f32 * part), px(h as f32 * part)))
    }

    fn crop_on_screen(&self) -> Bounds<Pixels> {
        let (all, [l, t, r, b]) = (self.frame(), self.edits.crop);
        let at = |x: f32, y: f32| all.origin + point(all.size.width * x, all.size.height * y);
        Bounds::from_corners(at(l, t), at(r, b))
    }

    /// What of the frame is under the pointer
    fn grip_at(&self, at: Point<Pixels>) -> Option<Grip> {
        const NEAR: Pixels = px(12.);
        let frame = self.crop_on_screen();
        let side = |at: Pixels, low: Pixels, high: Pixels| {
            if (at - low).abs() < NEAR {
                Some(-1)
            } else if (at - high).abs() < NEAR {
                Some(1)
            } else {
                (at > low && at < high).then_some(0)
            }
        };
        Some((side(at.x, frame.left(), frame.right())?, side(at.y, frame.top(), frame.bottom())?))
    }

    fn drag_to(&mut self, at: Point<Pixels>, cx: &mut Context<Self>) {
        let (frame, shape) = (self.frame().size, self.wanted_shape());
        let Some(held) = &self.held else { return };
        let by = at - held.from;
        let by = (by.x / frame.width.max(px(1.)), by.y / frame.height.max(px(1.)));
        let crop = pull(held.crop, held.grip, by, shape);
        self.change("frame", Edits { crop, ..self.edits }, cx);
    }

    // ---- Saving

    fn save_copy(&mut self, cx: &mut Context<Self>) {
        let how = How::Photo(self.edits, self.wish.save(&self.place, cx));
        let item = Item { place: self.place.clone(), how, picture: Some(self.picture.clone()) };
        let into = dirs::download_dir().filter(|_| self.locked && !sheet::is_apart()).map(Location::local);
        self.saved = self.edits;
        make::start(vec![item], into, cx);
        cx.notify();
    }

    /// Whether it would still be the same kind of file under its name
    fn can_replace(&self, cx: &App) -> bool {
        let ending = self.place.path.extension().unwrap_or_default().to_string_lossy().into_owned();
        !self.locked && Format::of(&ending) == Some(self.wish.save(&self.place, cx).format)
    }

    fn ask_to_replace(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (one, two) = (cx.entity(), cx.entity());
        let replace: Act = Box::new(move |window, cx| one.update(cx, |this, cx| this.replace(window, cx)));
        let copy: Act = Box::new(move |window, cx| {
            two.update(cx, |this, cx| this.save_copy(cx));
            sheet::close(window, cx);
        });
        let title = format!("Replace “{}”?", self.place.name());
        let text = "The picture as it was is gone after that. A copy next to it keeps both.";
        sheet::ask(title, text, ("Replace", replace), ("Save a copy", copy), window, cx);
    }

    fn replace(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.saving, true) {
            return;
        }
        let (picture, edits, save) = (self.picture.clone(), self.edits, self.wish.save(&self.place, cx));
        let work = off(move || make::photo_file(&picture, &edits, &save, &Ticker::default()));
        let (place, seen) = (self.place.clone(), self.seen);
        cx.spawn_in(window, async move |this, cx| {
            let saved = match work.await {
                Err(e) => Err(e),
                Ok(data) => {
                    let (at, path) = (place.clone(), place.path.clone());
                    let work = move |fs: &dyn Fs| {
                        let draft = crate::editor::write_draft(&data, &at)?;
                        let saved = save_back(&draft, fs, &path, Some(&seen))?;
                        let _ = std::fs::remove_file(&draft);
                        Ok(saved)
                    };
                    let what = format!("You don't have the rights to replace “{}”.", place.name());
                    match this.update(cx, |_, cx| small_change(&place, Lane::Transfer, what, work, cx)) {
                        Ok(work) => work.await.0,
                        Err(_) => return,
                    }
                }
            };
            let _ = this.update_in(cx, |this, window, cx| {
                this.saving = false;
                match saved {
                    Ok(SavedBack::Saved(_)) => {
                        this.saved = this.edits;
                        if let Some(parent) = place.parent() {
                            yonder(cx).jobs.clone().update(cx, |_, cx| cx.emit(JobEvent::Changed(vec![parent])));
                        }
                        toast(Tone::Good, format!("Saved “{}”", place.name()), None, cx);
                        sheet::close(window, cx);
                    }
                    Ok(SavedBack::Changed(_)) => {
                        let text = "It was changed by something else in the meantime. Save a copy instead.";
                        toast(Tone::Bad, text, None, cx);
                    }
                    Err(e) if yonder_core::fs::is_stopped(&e) => {}
                    Err(e) => toast(Tone::Bad, crate::folder::plain(&e), None, cx),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}

type Part = fn(&mut Edits) -> &mut f32;

impl Retouch {
    /// A line to pull, from one end to the other with nothing in the middle
    fn line(
        &self,
        id: &'static str,
        name: &'static str,
        part: Part,
        far: f32,
        ui: &Rc<Ui>,
        cx: &mut Context<Self>,
    ) -> Div {
        let mut now = self.edits;
        let value = *part(&mut now);
        let view = cx.entity();
        let set = move |value: f32, _: &mut Window, cx: &mut App| {
            view.update(cx, |this, cx| {
                let mut new = this.edits;
                // The middle holds a little, so that it is easy to find again.
                *part(&mut new) = if value.abs() < far * 0.03 { 0. } else { value };
                this.change(id, new, cx);
            })
        };
        let reset = cx.listener(move |this, _, _, cx| {
            let mut new = this.edits;
            *part(&mut new) = 0.;
            this.change(id, new, cx);
        });
        let says = if far > 1. { format!("{value:.1}°") } else { format!("{:+}", (value * 100.).round()) };
        div()
            .flex()
            .items_center()
            .gap_2()
            .child(div().flex_none().w(ui.px(72.)).text_color(ui.muted).child(name))
            .child(slider(id, value, -far..=far, far / 100., ui, set).aria_label(name).flex_1().min_w(px(40.)))
            .child(
                div()
                    .id((id, 1_usize))
                    .flex_none()
                    .flex()
                    .justify_end()
                    .w(ui.px(40.))
                    .text_size(ui.small())
                    .text_color(if value == 0. { ui.muted } else { ui.text })
                    .when(value != 0., |d| d.tooltip(tip("Back to nothing")).on_click(reset))
                    .child(if value == 0. { "0".to_string() } else { says }),
            )
    }

    fn panel(&self, ui: &Rc<Ui>, cx: &mut Context<Self>) -> impl IntoElement {
        let shapes = div().flex().flex_wrap().gap_1().children(SHAPES.iter().enumerate().map(|(i, &(shape, name))| {
            let on = self.shape == shape;
            // A lying one can also stand.
            let name = match shape {
                Shape::Of(a, b) if a != b && self.upright => format!("{b}:{a}"),
                _ => name.to_string(),
            };
            sheet::choice(("shape", i), name.clone(), on, ui)
                .role(Role::RadioButton)
                .seen(&format!("shape-{i}"))
                .on_click(cx.listener(move |this, _, _, cx| this.set_shape(shape, cx)))
        }));
        let act = |id: &'static str, which: Icon, name: &'static str| {
            tool(id, which, false, ui).seen(id).aria_label(name).tooltip(tip(name))
        };
        let turns = div()
            .flex()
            .gap_1()
            .child(
                act("turn-left", Icon::turn_left, "Turn to the left")
                    .on_click(cx.listener(|this, _, _, cx| this.turn(false, cx))),
            )
            .child(
                act("turn-right", Icon::turn_right, "Turn to the right")
                    .on_click(cx.listener(|this, _, _, cx| this.turn(true, cx))),
            )
            .child(act("mirror", Icon::flip, "Swap left and right").on_click(cx.listener(|this, _, _, cx| {
                this.last.0 = "";
                this.change("mirror", mirrored(&this.edits), cx);
            })));
        let view = cx.entity();
        div()
            .id("panel")
            .flex()
            .flex_none()
            .flex_col()
            .gap_2()
            .w(ui.px(310.))
            .h_full()
            .px_4()
            .py_3()
            .overflow_y_scroll()
            .border_l_1()
            .border_color(ui.border)
            .child(div().flex().items_center().child(ui.heading("Cut").flex_1()).child(turns))
            .child(shapes)
            .child(self.line("tilt", "Level", |e| &mut e.tilt, 20., ui, cx))
            .child(ui.heading("Light").pt_2())
            .child(self.line("light", "Brightness", |e| &mut e.light, 1., ui, cx))
            .child(self.line("contrast", "Contrast", |e| &mut e.contrast, 1., ui, cx))
            .child(self.line("shadows", "Shadows", |e| &mut e.shadows, 1., ui, cx))
            .child(self.line("highlights", "Highlights", |e| &mut e.highlights, 1., ui, cx))
            .child(ui.heading("Colour").pt_2())
            .child(self.line("colour", "Strength", |e| &mut e.colour, 1., ui, cx))
            .child(self.line("warmth", "Warmth", |e| &mut e.warmth, 1., ui, cx))
            .child(ui.heading("Save as").pt_2())
            .children(self.wish.rows(&view, |this| &mut this.wish, 78., ui))
    }

    /// The picture with the frame over it
    fn table(&self, ui: &Rc<Ui>, cx: &mut Context<Self>) -> impl IntoElement {
        let view = cx.entity().downgrade();
        let measure = move |b: Bounds<Pixels>, window: &mut Window, cx: &mut App| {
            let _ = view.update(cx, |this: &mut Self, cx| {
                if this.room != b {
                    this.room = b;
                    cx.on_next_frame(window, |_, _, cx| cx.notify());
                }
            });
        };
        let (all, frame, origin) = (self.frame(), self.crop_on_screen(), self.room.origin);
        let whole = self.edits.crop == [0., 0., 1., 1.];
        let put = |b: Bounds<Pixels>| {
            let at = b.origin - origin;
            div().absolute().left(at.x).top(at.y).w(b.size.width).h(b.size.height)
        };
        let dim = |a: Point<Pixels>, b: Point<Pixels>| put(Bounds::from_corners(a, b)).bg(black().opacity(0.6));
        let mut layers: Vec<AnyElement> = Vec::new();
        if let Some(shown) = self.shown.as_ref().filter(|_| self.room.size.width > px(0.)) {
            let picture = img(ImageSource::Render(shown.picture.clone())).size_full().object_fit(ObjectFit::Fill);
            layers.push(put(all).child(picture).into_any_element());
            if !whole {
                let (left, right) = (all.left(), all.right());
                layers.extend([
                    dim(all.origin, point(right, frame.top())).into_any_element(),
                    dim(point(left, frame.bottom()), all.bottom_right()).into_any_element(),
                    dim(point(left, frame.top()), point(frame.left(), frame.bottom())).into_any_element(),
                    dim(point(frame.right(), frame.top()), point(right, frame.bottom())).into_any_element(),
                ]);
            }
            let line = white().opacity(0.35);
            let edge = put(frame).border_1().border_color(white().opacity(if whole { 0.35 } else { 0.9 }));
            layers.push(
                edge.when(self.held.is_some(), |d| {
                    // Thirds help to place things.
                    let third = |i: f32| relative(i / 3.);
                    d.children([1., 2.].map(|i| div().absolute().left(third(i)).w(px(1.)).h_full().bg(line)))
                        .children([1., 2.].map(|i| div().absolute().top(third(i)).h(px(1.)).w_full().bg(line)))
                })
                .into_any_element(),
            );
            for (gx, gy) in [(-1, -1), (0, -1), (1, -1), (-1, 0), (1, 0), (-1, 1), (0, 1), (1, 1)] {
                let on = |g: i32, low: Pixels, high: Pixels| low + (high - low) * ((g + 1) as f32 / 2.);
                let at = point(on(gx, frame.left(), frame.right()), on(gy, frame.top(), frame.bottom()));
                let long = |g: i32| if g == 0 { px(22.) } else { px(5.) };
                let grip = if gx != 0 && gy != 0 { size(px(10.), px(10.)) } else { size(long(gx), long(gy)) };
                let grip = put(Bounds::centered_at(at, grip)).rounded(px(3.)).bg(white()).shadow_sm();
                layers.push(grip.into_any_element());
            }
        }
        let cursor = match self.held.as_ref().map(|h| h.grip).or(self.over) {
            Some((0, 0)) if !whole => CursorStyle::OpenHand,
            Some((0, 0)) | None => CursorStyle::Arrow,
            Some((_, 0)) => CursorStyle::ResizeLeftRight,
            Some((0, _)) => CursorStyle::ResizeUpDown,
            Some((x, y)) if x == y => CursorStyle::ResizeUpLeftDownRight,
            Some(_) => CursorStyle::ResizeUpRightDownLeft,
        };
        div()
            .id("table")
            .seen("table")
            .relative()
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_hidden()
            .bg(ui.background)
            .cursor(cursor)
            .child(canvas(measure, |_, _, _, _| {}).absolute().size_full())
            .children(layers)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, e: &MouseDownEvent, window, cx| {
                    window.focus(&this.focus, cx);
                    if e.click_count == 2 {
                        this.last.0 = "";
                        return this.change("frame", this.edits.uncropped(), cx);
                    }
                    this.held =
                        this.grip_at(e.position).map(|grip| Held { grip, from: e.position, crop: this.edits.crop });
                    // Each pull is a step of its own.
                    this.last.0 = "";
                    cx.notify();
                }),
            )
    }
}

impl Render for Retouch {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let ui = ui(cx);
        let (now, was) = (self.edits.final_size(self.picture.size()), self.picture.size());
        let longest = self.wish.longest.filter(|l| *l < now.0.max(now.1));
        let smaller = longest.map(|l| {
            let part = l as f32 / now.0.max(now.1) as f32;
            ((now.0 as f32 * part).round() as u32, (now.1 as f32 * part).round() as u32)
        });
        let now = smaller.unwrap_or(now);
        let mut says = format!("{} × {}", now.0, now.1);
        if now != was {
            says = format!("{says}, from {} × {}", was.0, was.1);
        }
        let can_replace = self.can_replace(cx);
        let detail = self.place.parent().map(|p| yonder(cx).short(&p)).unwrap_or_default();
        let act = |id: &'static str, which: Icon, name: &'static str, on: bool| {
            tool(id, which, false, &ui).seen(id).aria_label(name).tooltip(tip(name)).when(!on, |d| d.opacity(0.35))
        };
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
            .child(icon(Icon::crop, ui.px(17.), ui.accent))
            .child(div().flex_none().font_weight(FontWeight::SEMIBOLD).child(self.place.name()))
            .when(self.is_changed(), |d| d.child(div().flex_none().size(px(7.)).rounded_full().bg(ui.accent)))
            .child(div().flex_1().min_w_0().truncate().text_size(ui.small()).text_color(ui.muted).child(detail))
            .child(
                act("retouch-undo", Icon::undo, "Undo", !self.past.is_empty())
                    .on_click(cx.listener(|this, _, _, cx| this.step(true, cx))),
            )
            .child(
                button("retouch-reset", "Start again", Look::Plain, &ui)
                    .when(self.edits == Edits::default(), |d| d.opacity(0.35))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.last.0 = "";
                        this.shape = Shape::Free;
                        this.change("reset", Edits::default(), cx);
                    })),
            )
            .child(act("retouch-before", Icon::eye, "Hold to see it as it was", true).on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.before = true;
                    this.redraw(cx);
                }),
            ))
            .child(
                tool("close-sheet", Icon::close, false, &ui)
                    .aria_label("Close")
                    .on_click(|_, window, cx| sheet::close(window, cx)),
            );
        let letting_go = |this: &mut Self, cx: &mut Context<Self>| {
            this.held = None;
            this.before = false;
            this.redraw(cx);
        };
        div()
            .key_context("Retouch")
            .track_focus(&self.focus)
            .flex()
            .flex_col()
            .size_full()
            .on_action(cx.listener(|this, _: &Undo, _, cx| this.step(true, cx)))
            .on_action(cx.listener(|this, _: &Redo, _, cx| this.step(false, cx)))
            .on_action(cx.listener(|this, _: &TurnLeft, _, cx| this.turn(false, cx)))
            .on_action(cx.listener(|this, _: &TurnRight, _, cx| this.turn(true, cx)))
            .on_action(cx.listener(|this, _: &SaveCopy, _, cx| this.save_copy(cx)))
            .on_mouse_move(cx.listener(|this, e: &MouseMoveEvent, _, cx| {
                if e.pressed_button == Some(MouseButton::Left) && this.held.is_some() {
                    return this.drag_to(e.position, cx);
                }
                let over = this.grip_at(e.position);
                if over != this.over {
                    this.over = over;
                    cx.notify();
                }
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(move |this, _, _, cx| letting_go(this, cx)))
            .on_mouse_up_out(MouseButton::Left, cx.listener(move |this, _, _, cx| letting_go(this, cx)))
            .child(head)
            .child(div().flex().flex_1().min_h_0().child(self.table(&ui, cx)).child(self.panel(&ui, cx)))
            .child(
                foot(&ui)
                    .child(div().flex_1().text_size(ui.small()).text_color(ui.muted).child(says))
                    .when(can_replace, |d| {
                        let name = if self.saving { "Saving…" } else { "Replace the original" };
                        d.child(
                            button("replace-photo", name, Look::Plain, &ui)
                                .on_click(cx.listener(|this, _, window, cx| this.ask_to_replace(window, cx))),
                        )
                    })
                    .child(button("save-copy", "Save a copy", Look::Main, &ui).seen("save-copy").on_click(
                        cx.listener(|this, _, window, cx| {
                            this.save_copy(cx);
                            sheet::close(window, cx);
                        }),
                    )),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{mirrored, pull, shaped, turned};
    use yonder_media::photo::{Edits, Picture};

    fn near(a: [f32; 4], b: [f32; 4]) {
        assert!(a.iter().zip(b).all(|(a, b)| (a - b).abs() < 0.001), "{a:?} instead of {b:?}");
    }

    #[test]
    fn the_frame_stays_inside() {
        let some = [0.2, 0.2, 0.6, 0.6];
        near(pull(some, (0, 0), (0.9, -0.5), None), [0.6, 0., 1., 0.4]);
        near(pull(some, (-1, 0), (-0.1, 0.3), None), [0.1, 0.2, 0.6, 0.6]);
        near(pull(some, (1, 1), (0.9, 0.1), None), [0.2, 0.2, 1., 0.7]);
        near(pull(some, (-1, 0), (0.9, 0.), None), [0.58, 0.2, 0.6, 0.6]);
    }

    #[test]
    fn a_shape_is_kept() {
        let some = [0.2, 0.2, 0.6, 0.6];
        // A corner leads with whichever side was pulled further.
        near(pull(some, (1, 1), (0.2, 0.), Some(1.)), [0.2, 0.2, 0.8, 0.8]);
        // A side grows around its middle.
        near(pull(some, (1, 0), (0.2, 0.), Some(1.)), [0.2, 0.1, 0.8, 0.7]);
        // It ends where there is no more room.
        near(pull(some, (1, 1), (0.8, 0.8), Some(2.)), [0.2, 0.2, 1., 0.6]);
        near(shaped([0., 0., 1., 1.], 0.5), [0.25, 0., 0.75, 1.]);
        near(shaped([0., 0., 1., 1.], 2.), [0., 0.25, 1., 0.75]);
    }

    /// The frame has to stay around the same things.
    #[test]
    fn turning_takes_the_frame_along() {
        let pixels = image::RgbaImage::from_fn(60, 40, |x, y| image::Rgba([x as u8 * 4, y as u8 * 6, 0, 255]));
        let picture = Picture { pixels, colours: None, details: None };
        let edits = Edits { crop: [0.5, 0.25, 1., 0.5], ..Default::default() };
        let cut = edits.apply(&picture).pixels;
        let right = turned(&edits, true);
        assert_eq!(right.apply(&picture).pixels, image::imageops::rotate90(&cut));
        assert_eq!(turned(&edits, false).apply(&picture).pixels, image::imageops::rotate270(&cut));
        let again = image::imageops::flip_horizontal(&right.apply(&picture).pixels);
        assert_eq!(mirrored(&right).apply(&picture).pixels, again);
        let four = (0..4).fold(edits, |e, _| turned(&e, true));
        assert_eq!(four.turns, 0);
        near(four.crop, edits.crop);
    }
}

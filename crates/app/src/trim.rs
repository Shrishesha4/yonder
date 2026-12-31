//! Takes a part out of a film or a sound, and saves it as a new file.

use crate::convert::FilmWish;
use crate::film_view::{FilmView, clock};
use crate::icons::{Icon, icon};
use crate::input::InputEvent;
use crate::make::{self, How, Item};
use crate::sheet::{self, Unsaved, foot, head};
use crate::shots::drawn;
use crate::state::{Tone, off, toast, yonder};
use crate::style::{Ui, ui};
use crate::system;
use crate::widgets::{Look, Seen, button, tip, tool};
use futures::StreamExt;
use gpui::{prelude::*, *};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use yonder_core::{Entry, Location, Source, text};
use yonder_media::film::{self, Kind, Quality, Recipe};
use yonder_media::player::{self, Opened};

/// Small pictures along the line
const FRAMES: usize = 14;
/// Nothing shorter than this can be cut out.
const LEAST: f64 = 0.1;

#[derive(Clone, Copy, PartialEq)]
enum Grip {
    Start,
    End,
    Seek,
}

pub struct Trim {
    focus: FocusHandle,
    place: Location,
    /// Where it can be read, which is a copy if it came from a server
    file: PathBuf,
    size: u64,
    film: Entity<FilmView>,
    seconds: f64,
    part: Range<f64>,
    strip: Vec<Option<Arc<RenderImage>>>,
    wish: FilmWish,
    line: Bounds<Pixels>,
    held: Option<Grip>,
    saved: bool,
    _frames: Task<()>,
    _watch: Vec<Subscription>,
}

impl Focusable for Trim {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

/// Opens it. One from a server is fetched first.
pub fn open(place: Location, entry: Entry, window: &mut Window, cx: &mut App) {
    let handle = window.window_handle();
    if place.source == Source::LOCAL {
        return show(place.clone(), entry, place.path.clone(), handle, cx);
    }
    let at = place.clone();
    system::fetch(place, entry, move |copy, cx| show(at, entry, copy.to_path_buf(), handle, cx), cx);
}

fn show(place: Location, entry: Entry, file: PathBuf, handle: AnyWindowHandle, cx: &mut App) {
    let path = file.clone();
    let work = off(move || player::open(&path));
    cx.spawn(async move |cx| {
        let opened = work.await;
        let _ = handle.update(cx, |_, window, cx| {
            let view = opened.and_then(|film| Trim::new(place.clone(), file, entry.size, film, window, cx));
            let view = match view {
                Ok(view) => view,
                Err(e) => return toast(Tone::Bad, crate::folder::plain(&e), None, cx),
            };
            let (changed, saving) = (view.clone(), view.clone());
            let unsaved = Unsaved {
                name: place.name().into(),
                is_there: Rc::new(move |cx| changed.read(cx).is_changed()),
                save: Rc::new(move |then, window, cx| {
                    saving.update(cx, |this, cx| this.save(cx));
                    then(window, cx);
                }),
            };
            sheet::open_with_work(view, unsaved, window, cx);
        });
    })
    .detach();
}

impl Trim {
    fn new(
        place: Location,
        file: PathBuf,
        size: u64,
        opened: Opened,
        window: &mut Window,
        cx: &mut App,
    ) -> std::io::Result<Entity<Self>> {
        let seconds = opened.info.seconds;
        let is_film = opened.info.size.is_some();
        let film = FilmView::open(opened, None, false, cx)?;
        film.update(cx, |f, _| {
            f.bare = true;
            f.limit(0. ..seconds);
        });
        let mut wish = FilmWish::new(!is_film, window, cx);
        // Nothing has to be packed again to make it shorter.
        let same = Kind::like(&place.path.extension().unwrap_or_default().to_string_lossy());
        if wish.can(same) && same.is_sound() != is_film {
            (wish.kind, wish.quality) = (same, Quality::Same);
        } else {
            wish.quality = Quality::High;
        }
        let limit = wish.limit.clone();
        Ok(cx.new(|cx| {
            cx.on_release(|this: &mut Self, cx| {
                this.strip.drain(..).flatten().for_each(|p| cx.drop_image(p, None));
            })
            .detach();
            let frames = if is_film { Self::read_strip(&file, seconds, cx) } else { Task::ready(()) };
            let watch = vec![
                cx.observe(&film, |_, _, cx| cx.notify()),
                cx.subscribe(&limit, |_, _, _: &InputEvent, cx| cx.notify()),
            ];
            Self {
                focus: cx.focus_handle(),
                place,
                file,
                size,
                film,
                seconds,
                part: 0. ..seconds,
                strip: vec![None; if is_film { FRAMES } else { 0 }],
                wish,
                line: Bounds::default(),
                held: None,
                saved: false,
                _frames: frames,
                _watch: watch,
            }
        }))
    }

    fn read_strip(file: &Path, seconds: f64, cx: &mut Context<Self>) -> Task<()> {
        let times: Vec<f64> = (0..FRAMES).map(|i| seconds * (i as f64 + 0.5) / FRAMES as f64).collect();
        let (tx, mut rx) = futures::channel::mpsc::unbounded();
        let file = file.to_path_buf();
        off(move || {
            let _ = film::frames(&file, &times, 128, &mut |i, p| _ = tx.unbounded_send((i, drawn(p))));
        })
        .detach();
        cx.spawn(async move |this, cx| {
            while let Some((i, picture)) = rx.next().await {
                let there = this.update(cx, |this, cx| {
                    if let Some(old) = this.strip.get_mut(i).and_then(|s| s.replace(picture)) {
                        cx.drop_image(old, None);
                    }
                    cx.notify();
                });
                if there.is_err() {
                    break;
                }
            }
        })
    }

    fn is_changed(&self) -> bool {
        !self.saved && self.part != (0. ..self.seconds)
    }

    #[cfg(feature = "tour")]
    pub fn part(&self) -> Range<f64> {
        self.part.clone()
    }

    #[cfg(feature = "tour")]
    pub fn has_strip(&self) -> bool {
        self.strip.iter().all(Option::is_some)
    }

    fn set(&mut self, part: Range<f64>, cx: &mut Context<Self>) {
        self.part = part.clone();
        self.saved = false;
        self.film.update(cx, |f, _| f.limit(part));
        cx.notify();
    }

    fn pull(&mut self, at: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(grip) = self.held else { return };
        let part = ((at.x - self.line.left()) / self.line.size.width.max(px(1.))) as f64;
        let time = part.clamp(0., 1.) * self.seconds;
        self.put(grip, time, cx);
    }

    fn put(&mut self, grip: Grip, time: f64, cx: &mut Context<Self>) {
        let least = LEAST.min(self.seconds);
        let Range { start, end } = self.part;
        let time = match grip {
            Grip::Start => time.clamp(0., (end - least).max(0.)),
            Grip::End => time.clamp((start + least).min(self.seconds), self.seconds),
            Grip::Seek => time,
        };
        match grip {
            Grip::Start => self.set(time..end, cx),
            Grip::End => self.set(start..time, cx),
            Grip::Seek => {}
        }
        let exact = !self.film.read(cx).is_playing();
        self.film.update(cx, |f, cx| f.seek(time, exact, cx));
    }

    fn recipe(&self, cx: &App) -> Recipe {
        let mut recipe = self.wish.recipe(cx);
        recipe.from = self.part.start;
        recipe.to = (self.part.end < self.seconds - 0.001).then_some(self.part.end);
        recipe
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let read_only = yonder(cx).hub.locks.has(&self.place.source);
        let into = match dirs::download_dir().filter(|_| read_only && !sheet::is_apart()) {
            Some(dir) => Some(Location::local(dir)),
            None => self.place.parent(),
        };
        let item = Item { place: Location::local(&self.file), how: How::Film(self.recipe(cx)), picture: None };
        self.saved = true;
        make::start(vec![item], into, cx);
    }

    fn key(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.wish.limit.focus_handle(cx).is_focused(window) || e.keystroke.modifiers.modified() {
            return;
        }
        let now = self.film.read(cx).time();
        let step = 1. / self.film.read(cx).info().rate.max(10.) as f64;
        match &e.keystroke.key[..] {
            "space" => self.film.update(cx, |f, cx| f.toggle(cx)),
            "left" => self.put(Grip::Seek, (now - step).max(0.), cx),
            "right" => self.put(Grip::Seek, (now + step).min(self.seconds), cx),
            "i" => self.put(Grip::Start, now, cx),
            "o" => self.put(Grip::End, now, cx),
            _ => return,
        }
        cx.stop_propagation();
    }

    /// The film from its start to its end, with what stays between two handles
    fn strip(&self, ui: &Rc<Ui>, cx: &mut Context<Self>) -> impl IntoElement {
        let view = cx.entity().downgrade();
        let measure = move |b: Bounds<Pixels>, _: &mut Window, cx: &mut App| {
            let _ = view.update(cx, |this: &mut Self, _| this.line = b);
        };
        let at = |time: f64| relative((time / self.seconds.max(0.001)).clamp(0., 1.) as f32);
        let (start, end) = (at(self.part.start), at(self.part.end));
        let now = self.film.read(cx).time();
        let pictures = self.strip.iter().map(|p| {
            div()
                .flex_1()
                .min_w_0()
                .h_full()
                .overflow_hidden()
                .children(p.clone().map(|p| img(ImageSource::Render(p)).size_full().object_fit(ObjectFit::Cover)))
        });
        let dim = || div().absolute().top_0().h_full().bg(ui.raised.opacity(0.78));
        let handle = |id: &'static str| {
            div()
                .id(id)
                .seen(id)
                .absolute()
                .top_0()
                .h_full()
                .w(px(10.))
                .rounded(px(3.))
                .bg(ui.accent)
                .cursor(CursorStyle::ResizeLeftRight)
                .flex()
                .items_center()
                .justify_center()
                .child(div().w(px(2.)).h(px(16.)).rounded_full().bg(ui.on_accent.opacity(0.7)))
        };
        div()
            .id("strip")
            .seen("strip")
            .relative()
            .flex_none()
            .w_full()
            .h(ui.px(56.))
            .rounded(px(4.))
            .bg(ui.muted.opacity(0.18))
            .child(canvas(measure, |_, _, _, _| {}).absolute().size_full())
            .child(div().flex().size_full().overflow_hidden().rounded(px(4.)).children(pictures))
            .child(dim().left_0().w(start))
            .child(dim().left(end).right_0())
            .child(
                div()
                    .absolute()
                    .top_0()
                    .h_full()
                    .left(start)
                    .w(relative((self.part.end - self.part.start) as f32 / self.seconds.max(0.001) as f32))
                    .border_y_2()
                    .border_color(ui.accent),
            )
            .child(div().absolute().top(px(-3.)).bottom(px(-3.)).left(at(now)).ml(px(-1.)).w(px(2.)).bg(ui.text))
            .child(handle("trim-start").left(start))
            .child(handle("trim-end").left(end).ml(px(-10.)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, e: &MouseDownEvent, window, cx| {
                    window.focus(&this.focus, cx);
                    let x =
                        |time: f64| this.line.left() + this.line.size.width * (time / this.seconds.max(0.001)) as f32;
                    let (start, end) = (x(this.part.start) + px(5.), x(this.part.end) - px(5.));
                    let far = |x: Pixels| (e.position.x - x).abs();
                    // Where both are close together, the nearer one
                    this.held = Some(if far(start) < px(10.) && far(start) <= far(end) {
                        Grip::Start
                    } else if far(end) < px(10.) {
                        Grip::End
                    } else {
                        Grip::Seek
                    });
                    if this.held == Some(Grip::Seek) {
                        this.pull(e.position, cx);
                    }
                    cx.notify();
                }),
            )
    }
}

/// 1:07.35, for cutting at the right moment
fn exact(seconds: f64) -> String {
    let hundredths = (seconds * 100.).round() as u64;
    format!("{}.{:02}", clock((hundredths / 100) as f64), hundredths % 100)
}

impl Render for Trim {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let ui = ui(cx);
        let view = cx.entity();
        let (playing, now) = (self.film.read(cx).is_playing(), self.film.read(cx).time());
        let long = self.part.end - self.part.start;
        let mut says = format!("{} of {}", exact(long), exact(self.seconds));
        if self.wish.quality == Quality::Same && self.seconds > 0. {
            says += &format!(", about {}", text::size((self.size as f64 * long / self.seconds) as u64));
        }
        let act = |id: &'static str, name: &'static str, hint: &'static str| {
            button(id, name, Look::Plain, &ui).seen(id).tooltip(tip(hint))
        };
        let film_line = div()
            .flex()
            .items_center()
            .gap_2()
            .child(
                tool("trim-play", if playing { Icon::pause } else { Icon::play }, false, &ui)
                    .seen("trim-play")
                    .aria_label(if playing { "Pause" } else { "Play" })
                    .on_click(cx.listener(|this, _, _, cx| this.film.update(cx, |f, cx| f.toggle(cx)))),
            )
            .child(div().w(ui.px(80.)).text_color(ui.muted).child(exact(now)))
            .child(act("start-here", "Start here", "I").on_click(cx.listener(|this, _, _, cx| {
                let now = this.film.read(cx).time();
                this.put(Grip::Start, now, cx);
            })))
            .child(act("end-here", "End here", "O").on_click(cx.listener(|this, _, _, cx| {
                let now = this.film.read(cx).time();
                this.put(Grip::End, now, cx);
            })))
            .child(div().flex_1())
            .child(icon(Icon::cut, ui.px(14.), ui.muted))
            .child(div().text_color(ui.muted).child(format!("{} – {}", exact(self.part.start), exact(self.part.end))));
        let rows = self.wish.rows(&view, |this| &mut this.wish, 78., &ui);
        div()
            .track_focus(&self.focus)
            .flex()
            .flex_col()
            .size_full()
            .on_key_down(cx.listener(|this, e, window, cx| this.key(e, window, cx)))
            .on_mouse_move(cx.listener(|this, e: &MouseMoveEvent, _, cx| {
                if e.pressed_button == Some(MouseButton::Left) {
                    this.pull(e.position, cx);
                }
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(|this, _, _, _| this.held = None))
            .on_mouse_up_out(MouseButton::Left, cx.listener(|this, _, _, _| this.held = None))
            .child(head(Icon::cut, self.place.name(), "Cut out a part", &ui))
            .child(div().flex_1().min_h_0().child(self.film.clone()))
            .child(
                div()
                    .flex()
                    .flex_none()
                    .flex_col()
                    .gap_2()
                    .px_4()
                    .py_3()
                    .child(film_line)
                    .child(self.strip(&ui, cx))
                    .children(rows),
            )
            .child(foot(&ui).child(div().flex_1().text_size(ui.small()).text_color(ui.muted).child(says)).child(
                button("save-film", "Save as a new file", Look::Main, &ui).seen("save-film").on_click(cx.listener(
                    |this, _, window, cx| {
                        this.save(cx);
                        sheet::close(window, cx);
                    },
                )),
            ))
    }
}

#[cfg(test)]
mod tests {
    use super::exact;

    #[test]
    fn times_are_exact() {
        assert_eq!(exact(67.346), "1:07.35");
        assert_eq!(exact(59.999), "1:00.00");
        assert_eq!(exact(3725.), "1:02:05.00");
    }
}

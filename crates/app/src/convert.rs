//! Turns pictures and films into other kinds, or makes them smaller. The choices are shared with the two editors.

use crate::icons::Icon;
use crate::input::{Input, InputEvent};
use crate::look::{Way, way};
use crate::make::{self, How, Item};
use crate::sheet::{self, foot, head, labelled};
use crate::state::{Tone, off, toast, yonder};
use crate::style::{Ui, ui};
use crate::widgets::{Look, Seen, button, field, segments, slider, switch, tip};
use gpui::{prelude::*, *};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;
use yonder_core::fs::Ticker;
use yonder_core::ssh::Lane;
use yonder_core::{Entry, Location, text};
use yonder_media::ffmpeg;
use yonder_media::film::{Kind, NEEDS_FFMPEG, Quality, Recipe};
use yonder_media::photo::{self, Edits, Format, Picture, Save};

/// Several names in rows, of which one is chosen. Those that can't be chosen say why.
fn chips<T: Copy + PartialEq + 'static>(
    id: &'static str,
    now: T,
    all: &[(T, &'static str, Option<&'static str>)],
    ui: &Rc<Ui>,
    pick: impl Fn(T, &mut Window, &mut App) + 'static,
) -> Div {
    let pick = Rc::new(pick);
    div().flex().flex_wrap().gap_1().children(all.iter().enumerate().map(|(i, &(value, name, why_not))| {
        let pick = pick.clone();
        let one = sheet::choice((id, i), name, value == now, ui).role(Role::RadioButton).seen(&format!("{id}-{name}"));
        match why_not {
            Some(why) => one.opacity(0.4).tooltip(tip(why)),
            None => one.on_click(move |_, window, cx| pick(value, window, cx)),
        }
    }))
}

/// A field for a number of megabytes
fn megabytes(window: &mut Window, cx: &mut App) -> Entity<Input> {
    cx.new(|cx| Input::new("Largest size in megabytes", "Any size", window, cx))
}

fn read_limit(input: &Entity<Input>, cx: &App) -> Option<u64> {
    let text = input.read(cx).text().trim().replace(',', ".");
    let number: f64 = text.trim_end_matches(|c: char| c.is_alphabetic() || c == ' ').parse().ok()?;
    (number > 0. && number < 1e6).then_some((number * 1e6) as u64)
}

fn limit_field(input: &Entity<Input>, ui: &Rc<Ui>) -> Div {
    let line = div().flex().items_center().gap_2();
    line.child(field(ui, false).w(ui.px(96.)).child(input.clone())).child(div().text_color(ui.muted).child("MB"))
}

/// How pictures are to be saved
pub struct PhotoWish {
    /// None is as it was
    pub format: Option<Format>,
    pub quality: u8,
    pub longest: Option<u32>,
    pub limit: Entity<Input>,
    pub details: bool,
}

/// How to get to the choices from the view that holds them
type Of<V, T> = fn(&mut V) -> &mut T;

fn set<V: Render, T: 'static, A>(
    view: &Entity<V>,
    of: Of<V, T>,
    act: impl Fn(&mut T, A) + 'static,
) -> impl Fn(A, &mut Window, &mut App) + 'static {
    let view = view.clone();
    move |value, _, cx| {
        view.update(cx, |this, cx| {
            act(of(this), value);
            cx.notify();
        })
    }
}

impl PhotoWish {
    pub fn new(window: &mut Window, cx: &mut App) -> Self {
        Self { format: None, quality: 85, longest: None, limit: megabytes(window, cx), details: true }
    }

    pub fn save(&self, place: &Location, cx: &App) -> Save {
        let old = Format::of(&place.path.extension().unwrap_or_default().to_string_lossy());
        // Not every kind can be written on every computer.
        let old = old.filter(|f| Format::ALL.contains(f)).unwrap_or(Format::Jpeg);
        Save {
            format: self.format.unwrap_or(old),
            quality: self.quality,
            longest: self.longest,
            limit: read_limit(&self.limit, cx),
            details: self.details,
        }
    }

    pub fn rows<V: Render>(&self, view: &Entity<V>, of: Of<V, Self>, label: f32, ui: &Rc<Ui>) -> Vec<AnyElement> {
        let mut formats = vec![(None, "As it is", None)];
        formats.extend(Format::ALL.iter().map(|f| (Some(*f), f.name(), None)));
        let sizes = [
            (None, "As it is", None),
            (Some(3840), "3840", None),
            (Some(2560), "2560", None),
            (Some(1920), "1920", None),
            (Some(1280), "1280", None),
            (Some(640), "640", None),
        ];
        let kind = chips("format", self.format, &formats, ui, set(view, of, |s: &mut Self, v| s.format = v));
        let size = chips("longest", self.longest, &sizes, ui, set(view, of, |s: &mut Self, v| s.longest = v));
        let mut rows = vec![labelled("Kind", label, kind, ui).into_any_element()];
        if self.format.is_none_or(Format::has_quality) {
            let to = set(view, of, |s: &mut Self, v: f32| s.quality = v as u8);
            let line = slider("quality", self.quality as f32, 10.0..=100.0, 1., ui, to).aria_label("Quality");
            let line = div()
                .flex()
                .items_center()
                .gap_2()
                .child(line.flex_1().min_w(px(60.)))
                .child(div().w(ui.px(30.)).child(self.quality.to_string()));
            rows.push(labelled("Quality", label, line, ui).into_any_element());
        }
        let (details, flip) = (self.details, set(view, of, |s: &mut Self, v: bool| s.details = v));
        rows.push(labelled("Longest side", label, size, ui).into_any_element());
        rows.push(labelled("At most", label, limit_field(&self.limit, ui), ui).into_any_element());
        let keep = switch("details", details, "Keep when and where it was taken", ui)
            .on_click(move |_, window, cx| flip(!details, window, cx));
        let text = div().text_size(ui.small()).text_color(ui.muted).child("When and where it was taken");
        let line = div().flex().items_center().gap_2().child(keep).child(text);
        rows.push(labelled("Keep", label, line, ui).into_any_element());
        rows
    }
}

/// How films and sounds are to be made
pub struct FilmWish {
    pub kind: Kind,
    pub quality: Quality,
    pub limit: Entity<Input>,
    pub mute: bool,
    /// There is nothing to see in them.
    pub sound: bool,
    ffmpeg: bool,
}

impl FilmWish {
    pub fn new(sound: bool, window: &mut Window, cx: &mut App) -> Self {
        Self {
            kind: if sound { Kind::M4a } else { Kind::Mp4 },
            quality: Quality::Medium,
            limit: megabytes(window, cx),
            mute: false,
            sound,
            ffmpeg: ffmpeg::program().is_some(),
        }
    }

    pub fn can(&self, kind: Kind) -> bool {
        self.ffmpeg || !kind.needs_ffmpeg()
    }

    pub fn recipe(&self, cx: &App) -> Recipe {
        let mut recipe = Recipe::new(self.kind, self.quality);
        recipe.mute = self.mute && !self.kind.is_sound();
        recipe.limit = read_limit(&self.limit, cx);
        recipe
    }

    pub fn rows<V: Render>(&self, view: &Entity<V>, of: Of<V, Self>, label: f32, ui: &Rc<Ui>) -> Vec<AnyElement> {
        let kinds: Vec<_> = Kind::ALL
            .iter()
            .filter(|k| !self.sound || k.is_sound())
            .map(|k| (*k, k.name(), (!self.can(*k)).then_some(NEEDS_FFMPEG)))
            .collect();
        let kind = chips("kind", self.kind, &kinds, ui, set(view, of, |s: &mut Self, v| s.kind = v));
        let mut rows = vec![labelled("Kind", label, kind, ui).into_any_element()];
        if self.kind != Kind::Wav {
            let all: &[(Quality, &'static str)] = if self.kind.is_sound() {
                &[
                    (Quality::Same, "As it is"),
                    (Quality::High, "High"),
                    (Quality::Medium, "Medium"),
                    (Quality::Small, "Small"),
                ]
            } else if self.kind == Kind::Gif {
                &[(Quality::Medium, "Medium"), (Quality::Small, "Small")]
            } else {
                &[
                    (Quality::Same, "As it is"),
                    (Quality::High, "High"),
                    (Quality::Medium, "Up to 1080p"),
                    (Quality::Small, "Up to 720p"),
                ]
            };
            // A GIF is always made anew.
            let now = match self.quality {
                Quality::Same | Quality::High if self.kind == Kind::Gif => Quality::Medium,
                now => now,
            };
            let line = segments("film-quality", now, all, ui, set(view, of, |s: &mut Self, v| s.quality = v));
            rows.push(labelled("Quality", label, div().flex().child(line), ui).into_any_element());
        }
        if !matches!(self.kind, Kind::Wav) {
            rows.push(labelled("At most", label, limit_field(&self.limit, ui), ui).into_any_element());
        }
        if !self.kind.is_sound() && self.kind != Kind::Gif {
            let (mute, flip) = (self.mute, set(view, of, |s: &mut Self, v: bool| s.mute = v));
            let line =
                switch("mute", !mute, "With its sound", ui).on_click(move |_, window, cx| flip(!mute, window, cx));
            rows.push(labelled("Sound", label, div().flex().child(line), ui).into_any_element());
        }
        rows
    }
}

/// What came out when a single picture was tried
#[derive(Default)]
struct Trial {
    picture: Option<Arc<Picture>>,
    size: Option<Result<u64, String>>,
    ticker: Arc<Ticker>,
    task: Option<Task<()>>,
    /// For which choices
    of: Option<Save>,
}

pub struct Convert {
    focus: FocusHandle,
    photos: Vec<(Location, Entry)>,
    films: Vec<(Location, Entry)>,
    photo: PhotoWish,
    film: FilmWish,
    downloads: bool,
    trial: Trial,
    _events: Vec<Subscription>,
}

impl Focusable for Convert {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

/// Opens it for those of the files that are pictures, films or sounds.
pub fn open(chosen: Vec<(Location, Entry)>, window: &mut Window, cx: &mut App) {
    let of = |ways: &[Way]| {
        let fits = |(place, entry): &&(Location, Entry)| way(place, entry).is_some_and(|w| ways.contains(&w));
        chosen.iter().filter(fits).cloned().collect::<Vec<_>>()
    };
    let (photos, films) = (of(&[Way::Picture]), of(&[Way::Film, Way::Sound]));
    if photos.is_empty() && films.is_empty() {
        return toast(Tone::Plain, "Pick pictures, films or sounds first", None, cx);
    }
    let sound = films.iter().all(|(p, e)| way(p, e) == Some(Way::Sound));
    let view = cx.new(|cx| {
        let (photo, film) = (PhotoWish::new(window, cx), FilmWish::new(sound, window, cx));
        let events = [&photo.limit, &film.limit].map(|limit| {
            cx.subscribe(limit, |_, _, event: &InputEvent, cx| {
                if *event == InputEvent::Changed {
                    cx.notify();
                }
            })
        });
        let read_only = chosen.first().is_some_and(|(p, _)| yonder(cx).hub.locks.has(&p.source));
        let this = Convert {
            focus: cx.focus_handle(),
            photos,
            films,
            photo,
            film,
            downloads: read_only,
            trial: Trial::default(),
            _events: events.into(),
        };
        this.read_one(cx);
        this
    });
    sheet::open(view, true, window, cx);
}

/// Where downloads are kept, if there is such a folder
fn downloads() -> Option<Location> {
    dirs::download_dir().filter(|_| !sheet::is_apart()).map(Location::local)
}

impl Convert {
    /// Reads a single picture, so that its new size can be told before anything is written.
    fn read_one(&self, cx: &mut Context<Self>) {
        let ([(place, entry)], true) = (&self.photos[..], self.films.is_empty()) else { return };
        if place.source.is_remote() || entry.size > 60_000_000 {
            return;
        }
        let (hub, place, size) = (yonder(cx).hub.clone(), place.clone(), entry.size);
        let work = off(move || {
            let fs = hub.fs(&place.source, Lane::Browse)?;
            photo::read(&make::whole(&*fs, &place.path, size, &Ticker::default())?)
        });
        cx.spawn(async move |this, cx| {
            let read = work.await;
            let _ = this.update(cx, |this, cx| {
                this.trial.picture = read.ok().map(Arc::new);
                cx.notify();
            });
        })
        .detach();
    }

    /// Tries it a moment after the last change.
    fn try_out(&mut self, cx: &mut Context<Self>) {
        let (Some(picture), [(place, _)]) = (self.trial.picture.clone(), &self.photos[..]) else { return };
        let save = self.photo.save(place, cx);
        if self.trial.of == Some(save) {
            return;
        }
        self.trial.ticker.stop.store(true, std::sync::atomic::Ordering::Relaxed);
        let ticker = Arc::new(Ticker::default());
        (self.trial.of, self.trial.size, self.trial.ticker) = (Some(save), None, ticker.clone());
        self.trial.task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(250)).await;
            let made = off(move || photo::write(&picture, &save, &ticker).map(|d| d.len() as u64)).await;
            let _ = this.update(cx, |this, cx| {
                this.trial.size = Some(made.map_err(|e| crate::folder::plain(&e)));
                cx.notify();
            });
        }));
    }

    fn start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let photos = self.photos.iter().map(|(place, _)| Item {
            place: place.clone(),
            how: How::Photo(Edits::default(), self.photo.save(place, cx)),
            picture: self.trial.picture.clone().filter(|_| self.photos.len() == 1),
        });
        let recipe = self.film.recipe(cx);
        let films =
            self.films.iter().map(|(place, _)| Item { place: place.clone(), how: How::Film(recipe), picture: None });
        let items = photos.chain(films).collect();
        let into = downloads().filter(|_| self.downloads);
        sheet::close(window, cx);
        make::start(items, into, cx);
    }
}

impl Drop for Convert {
    fn drop(&mut self) {
        self.trial.ticker.stop.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

impl Render for Convert {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let ui = ui(cx);
        self.try_out(cx);
        let view = cx.entity();
        let all = self.photos.iter().chain(&self.films);
        let bytes: u64 = all.clone().map(|(_, e)| e.size).sum();
        let count = self.photos.len() + self.films.len();
        let detail = match all.clone().next() {
            Some((place, _)) if count == 1 => format!("{}, {}", place.name(), text::size(bytes)),
            _ => format!("{}, {}", text::items(count), text::size(bytes)),
        };
        let both = !self.photos.is_empty() && !self.films.is_empty();
        let mut body = div().flex().flex_col().gap_2().px_4().py_3();
        if !self.photos.is_empty() {
            let rows = self.photo.rows(&view, |this| &mut this.photo, 100., &ui);
            body = body.when(both, |d| d.child(ui.heading("Pictures"))).children(rows);
        }
        if !self.films.is_empty() {
            let name = if self.film.sound { "Sounds" } else { "Films" };
            let rows = self.film.rows(&view, |this| &mut this.film, 100., &ui);
            body = body.when(both, |d| d.child(ui.heading(name).pt_2())).children(rows);
        }
        if downloads().is_some() {
            let places = [(false, "Next to the original"), (true, "In Downloads")];
            let pick = move |to, _: &mut Window, cx: &mut App| {
                view.update(cx, |this, cx| {
                    this.downloads = to;
                    cx.notify();
                })
            };
            let line = segments("into", self.downloads, &places, &ui, pick);
            body = body.child(labelled("Where", 100., div().flex().child(line), &ui));
        }
        let says = match &self.trial.size {
            Some(Ok(size)) => format!("{} instead of {}", text::size(*size), text::size(bytes)),
            Some(Err(why)) => why.clone(),
            None if self.trial.picture.is_some() => "Trying it…".into(),
            None => "The originals stay as they are.".into(),
        };
        let start = button("convert", "Convert", Look::Main, &ui)
            .seen("convert")
            .on_click(cx.listener(|this, _, window, cx| this.start(window, cx)));
        div()
            .track_focus(&self.focus)
            .flex()
            .flex_col()
            .w(ui.px(560.))
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| {
                if e.keystroke.key == "enter" {
                    this.start(window, cx);
                }
            }))
            .child(head(Icon::convert, "Convert or compress", detail, &ui))
            .child(body)
            .child(
                foot(&ui)
                    .child(div().flex_1().text_size(ui.small()).text_color(ui.muted).child(says))
                    .child(
                        button("cancel", "Cancel", Look::Plain, &ui).on_click(|_, window, cx| sheet::close(window, cx)),
                    )
                    .child(start),
            )
    }
}

//! Plays a film or a sound, with a line to go to any place in it.

use crate::icons::{Icon, icon};
use crate::sheet::is_apart;
use crate::style::ui;
use crate::widgets::{Seen, slider, tip, tool};
use futures::StreamExt;
use gpui::{prelude::*, *};
use std::ops::Range;
use std::sync::Arc;
use std::time::{Duration, Instant};
use yonder_core::text;
use yonder_media::film::Info;
use yonder_media::player::{Frame, Opened, Player};

/// As loud as the last one was, until Yonder is closed
struct Loud(f32);
impl Global for Loud {}

enum Now {
    #[cfg(target_os = "macos")]
    Shared(objc2_core_foundation::CFRetained<objc2_core_video::CVPixelBuffer>),
    Drawn(Arc<RenderImage>),
}

pub struct FilmView {
    player: Player,
    now: Option<Now>,
    /// Of a song
    cover: Option<Arc<RenderImage>>,
    /// After going somewhere, its picture takes a moment to come.
    since: Instant,
    /// Only this part is played.
    part: Option<Range<f64>>,
    /// Without its own line, for sheets that have another
    pub bare: bool,
    _wakes: Task<()>,
}

/// 3:07, or 1:02:09
pub fn clock(seconds: f64) -> String {
    let s = seconds.max(0.) as u64;
    match s / 3600 {
        0 => format!("{}:{:02}", s / 60, s % 60),
        h => format!("{h}:{:02}:{:02}", s / 60 % 60, s % 60),
    }
}

/// What it is, in a few words
pub fn describe(info: &Info, size: u64) -> String {
    let mut parts = vec![clock(info.seconds)];
    if let Some((w, h)) = info.size {
        parts.push(format!("{w} × {h}"));
    }
    parts.push(if info.video.is_empty() { info.audio.clone() } else { info.video.clone() });
    parts.push(text::size(size));
    parts.join(", ")
}

impl FilmView {
    /// `plays` starts it at once.
    pub fn open(
        film: Opened,
        cover: Option<Arc<RenderImage>>,
        plays: bool,
        cx: &mut App,
    ) -> std::io::Result<Entity<Self>> {
        let (tx, mut wakes) = futures::channel::mpsc::channel::<()>(1);
        let mut player = Player::new(film, Arc::new(move || _ = tx.clone().try_send(())))?;
        // Nothing is heard in tests.
        let loud = if is_apart() { 0. } else { cx.try_global::<Loud>().map_or(1., |l| l.0) };
        player.set_volume(loud);
        if plays {
            player.play();
        }
        Ok(cx.new(|cx| {
            cx.on_release(|this: &mut Self, cx| {
                this.show(None, None, cx);
                if let Some(cover) = this.cover.take() {
                    cx.drop_image(cover, None);
                }
            })
            .detach();
            let task = cx.spawn(async move |this, cx| {
                while wakes.next().await.is_some() {
                    if this.update(cx, |_: &mut Self, cx| cx.notify()).is_err() {
                        break;
                    }
                }
            });
            Self { player, now: None, cover, since: Instant::now(), part: None, bare: false, _wakes: task }
        }))
    }

    pub fn info(&self) -> &Info {
        &self.player.info
    }

    pub fn time(&self) -> f64 {
        self.player.time()
    }

    pub fn is_playing(&self) -> bool {
        self.player.is_playing()
    }

    #[cfg(feature = "tour")]
    pub fn has_picture(&self) -> bool {
        self.now.is_some()
    }

    fn show(&mut self, now: Option<Now>, window: Option<&mut Window>, cx: &mut App) {
        if let Some(Now::Drawn(old)) = std::mem::replace(&mut self.now, now) {
            cx.drop_image(old, window);
        }
    }

    pub fn toggle(&mut self, cx: &mut Context<Self>) {
        if self.player.is_playing() {
            self.player.pause();
        } else {
            if let Some(part) = &self.part
                && !(part.start - 0.05..part.end - 0.05).contains(&self.player.time())
            {
                self.player.seek(part.start, true);
            }
            self.player.play();
        }
        cx.notify();
    }

    pub fn seek(&mut self, to: f64, exact: bool, cx: &mut Context<Self>) {
        self.player.seek(to, exact);
        self.since = Instant::now();
        cx.notify();
    }

    /// Plays only what lies between these times.
    pub fn limit(&mut self, part: Range<f64>) {
        self.part = Some(part);
    }

    /// The film itself, without anything around it
    fn picture(&self) -> Option<AnyElement> {
        Some(match self.now.as_ref()? {
            #[cfg(target_os = "macos")]
            Now::Shared(shared) => {
                surface(shared.clone()).size_full().object_fit(ObjectFit::Contain).into_any_element()
            }
            Now::Drawn(picture) => {
                img(ImageSource::Render(picture.clone())).size_full().object_fit(ObjectFit::Contain).into_any_element()
            }
        })
    }
}

impl Render for FilmView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let ui = ui(cx);
        if let Some(frame) = self.player.frame() {
            let now = match frame {
                #[cfg(target_os = "macos")]
                Frame::Shared(shared) => Now::Shared(shared),
                Frame::Pixels(p) => Now::Drawn(Arc::new(RenderImage::new(vec![image::Frame::new(p)]))),
            };
            self.show(Some(now), Some(window), cx);
        }
        if let Some(part) = &self.part
            && self.player.is_playing()
            && self.player.time() >= part.end - 0.02
        {
            self.player.pause();
        }
        let playing = self.player.is_playing();
        if playing || self.since.elapsed() < Duration::from_secs(2) {
            window.request_animation_frame();
        }
        let (time, whole) = (self.player.time(), self.player.info.seconds.max(0.01));
        let is_film = self.player.info.size.is_some();
        let failed = self.player.has_failed();
        let inside = if failed {
            div().text_color(white().opacity(0.7)).child("It can't be played").into_any_element()
        } else if is_film {
            self.picture().unwrap_or_else(|| Empty.into_any_element())
        } else if let Some(cover) = &self.cover {
            img(ImageSource::Render(cover.clone()))
                .size_full()
                .p_6()
                .object_fit(ObjectFit::ScaleDown)
                .into_any_element()
        } else {
            icon(Icon::audio, ui.px(84.), ui.muted.opacity(0.6)).into_any_element()
        };
        let screen = div()
            .id("screen")
            .seen("film")
            .flex()
            .flex_1()
            .min_h_0()
            .w_full()
            .items_center()
            .justify_center()
            .when(is_film, |d| d.bg(black()))
            .child(inside)
            .on_click(cx.listener(|this, _, _, cx| this.toggle(cx)));
        if self.bare {
            return div().flex().flex_col().size_full().child(screen);
        }
        let view = cx.entity();
        let (line, louder) = (view.clone(), view.clone());
        let loud = self.player.volume();
        let rate = self.player.rate();
        let says = |what: &'static str| (what, tip(what));
        let (name, hint) = says(if playing { "Pause" } else { "Play" });
        let bar = div()
            .flex()
            .flex_none()
            .items_center()
            .gap_2()
            .h(ui.px(40.))
            .px_3()
            .text_size(ui.small())
            .text_color(ui.muted)
            .child(
                tool("play", if playing { Icon::pause } else { Icon::play }, false, &ui)
                    .aria_label(name)
                    .tooltip(hint)
                    .on_click(cx.listener(|this, _, _, cx| this.toggle(cx))),
            )
            .child(div().flex_none().min_w(ui.px(34.)).child(clock(time)))
            .child(
                slider("film-time", time as f32, 0.0..=whole as f32, 0.01, &ui, move |to, _, cx| {
                    line.update(cx, |this, cx| this.seek(to as f64, !this.is_playing(), cx));
                })
                .aria_label("Where it is")
                .flex_1()
                .min_w(px(40.)),
            )
            .child(div().flex_none().child(clock(whole)))
            .child(
                div()
                    .id("speed")
                    .role(Role::Button)
                    .aria_label("How fast it plays")
                    .tooltip(tip("How fast it plays"))
                    .flex()
                    .justify_center()
                    .min_w(ui.px(34.))
                    .py(px(2.))
                    .rounded(ui.inner())
                    .hover(|d| d.bg(ui.hover))
                    .child(format!("{rate}×"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        let next = match this.player.rate() {
                            r if r < 1. => 1.,
                            r if r < 1.5 => 1.5,
                            r if r < 2. => 2.,
                            _ => 0.5,
                        };
                        this.player.set_rate(next);
                        cx.notify();
                    })),
            )
            .when(self.player.info.has_sound(), |d| {
                let (name, hint) = says(if loud > 0. { "Without sound" } else { "With sound" });
                d.child(
                    tool("sound", if loud > 0. { Icon::sound } else { Icon::silent }, false, &ui)
                        .aria_label(name)
                        .tooltip(hint)
                        .on_click(cx.listener(|this, _, _, cx| {
                            let to = if this.player.volume() > 0. { 0. } else { 1. };
                            this.set_volume(to, cx);
                        })),
                )
                .child(
                    slider("film-volume", loud, 0.0..=1.0, 0.05, &ui, move |to, _, cx| {
                        louder.update(cx, |this, cx| this.set_volume(to, cx));
                    })
                    .aria_label("How loud it is")
                    .w(ui.px(64.)),
                )
            });
        div().flex().flex_col().size_full().child(screen).child(bar)
    }
}

impl FilmView {
    fn set_volume(&mut self, to: f32, cx: &mut Context<Self>) {
        self.player.set_volume(to);
        cx.set_global(Loud(to));
        cx.notify();
    }
}

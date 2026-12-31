//! Sending files straight to friends: whether it is on, who asks for what, and what comes and goes. The sheet with the
//! friends is in `people.rs`.

use crate::icons::{Icon, icon};
use crate::jobs;
use crate::shell::Shell;
use crate::state::{Tone, change_settings, off, toast, toast_with, yonder};
use crate::style::Ui;
use crate::widgets::{Look, Seen, button};
use futures::StreamExt;
use futures::channel::mpsc::unbounded;
use gpui::{prelude::*, *};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};
use yonder_core::config::{self, Settings};
use yonder_core::ops::Outcome;
use yonder_core::{Location, Source, text};
use yonder_share::{Event, Friend, Id, Offered, Options, Person, Question, Share, Top};

/// So long do strangers see this computer. Nobody has to remember to switch it off.
pub const VISIBLE: Duration = Duration::from_secs(600);

/// Shows files that have arrived in their folder.
#[derive(Clone, PartialEq, Debug, gpui::Action)]
#[action(namespace = yonder, no_json)]
pub struct ShowThere(pub PathBuf);

type Then = Box<dyn FnOnce(&mut App)>;

#[derive(Clone, Debug, PartialEq)]
pub enum Phase {
    Off,
    Starting,
    On,
    Failed(SharedString),
}

pub struct Sharing {
    share: Option<Arc<Share>>,
    pub phase: Phase,
    pub questions: Vec<Question>,
    pub offers: Vec<Offered>,
    pub visible_until: Option<Instant>,
    /// Counts the starts, so that late news of an earlier one is left alone
    turn: usize,
    hiding: Option<Task<()>>,
    /// Waits until it is on, or has failed.
    waiting: Vec<Then>,
}

impl Sharing {
    pub fn new() -> Self {
        Self {
            share: None,
            phase: Phase::Off,
            questions: Vec::new(),
            offers: Vec::new(),
            visible_until: None,
            turn: 0,
            hiding: None,
            waiting: Vec::new(),
        }
    }

    pub fn share(&self) -> Option<&Arc<Share>> {
        self.share.as_ref()
    }

    pub fn people(&self) -> Vec<Person> {
        self.share.as_ref().map(|s| s.people()).unwrap_or_default()
    }

    pub fn friends(&self) -> Vec<Person> {
        self.people().into_iter().filter(|p| p.friend.is_some()).collect()
    }
}

/// What a friend or a stranger is called here
pub fn name_of(person: &Person) -> String {
    person.friend.as_ref().map_or_else(|| person.name.to_string(), Friend::shown)
}

fn sharing(cx: &App) -> Entity<Sharing> {
    yonder(cx).sharing.clone()
}

/// Where files from friends go
pub fn folder(settings: &Settings) -> PathBuf {
    let usual = || match std::env::var_os("YONDER_HOME") {
        Some(_) => config::home().join("Downloads"),
        None => dirs::download_dir().unwrap_or_else(config::home),
    };
    settings.sharing.folder.clone().unwrap_or_else(usual)
}

/// Starts, ends or starts again, as the settings say.
pub fn follow_settings(old: Option<&Settings>, cx: &mut App) {
    let now = &yonder(cx).settings.sharing;
    let what = |s: &config::Sharing| (s.enabled, s.relay.clone(), s.certificate.clone());
    if old.map_or(!now.enabled, |old| what(&old.sharing) == what(now)) {
        return;
    }
    restart(cx);
}

/// Runs `then` when it is on, or has failed.
pub fn when_on(then: impl FnOnce(&mut App) + 'static, cx: &mut App) {
    if sharing(cx).read(cx).phase == Phase::Starting {
        sharing(cx).update(cx, |this, _| this.waiting.push(Box::new(then)));
    } else {
        then(cx);
    }
}

pub fn restart(cx: &mut App) {
    let wish = yonder(cx).settings.sharing.clone();
    let this = sharing(cx);
    let (before, turn) = this.update(cx, |this, cx| {
        this.turn += 1;
        this.questions.clear();
        this.offers.clear();
        (this.visible_until, this.hiding) = (None, None);
        this.phase = if wish.enabled { Phase::Starting } else { Phase::Off };
        cx.notify();
        (this.share.take(), this.turn)
    });
    let (tell, mut events) = unbounded();
    let work = off(move || {
        if let Some(before) = before {
            before.close();
        }
        let options = Options {
            book: config::config_dir().join("sharing.json"),
            // A walk through the window may choose the one for everybody, but must not talk to it.
            relay: wish.relay.filter(|r| !cfg!(feature = "tour") || r != yonder_share::FOR_ALL),
            certificate: wish.certificate,
            // Tests keep to themselves.
            nearby: !crate::sheet::is_apart(),
            visible: false,
            #[cfg(target_os = "macos")]
            mark: crate::mac::quarantine,
            #[cfg(not(target_os = "macos"))]
            mark: |_| {},
        };
        wish.enabled.then(|| Share::start(options, move |event| _ = tell.unbounded_send(event)))
    });
    cx.spawn(async move |cx| {
        let started = work.await;
        let goes_on = cx.update(|cx| {
            let current = this.update(cx, |this, cx| {
                if this.turn != turn {
                    return false;
                }
                match started {
                    None => {}
                    Some(Ok(share)) => (this.share, this.phase) = (Some(Arc::new(share)), Phase::On),
                    Some(Err(e)) => this.phase = Phase::Failed(crate::folder::plain(&e).into()),
                }
                cx.notify();
                true
            });
            if current {
                if let Phase::Failed(why) = &this.read(cx).phase {
                    toast_with(Tone::Bad, "Sharing can't start", Some(why.clone()), None, cx);
                }
                let waiting = this.update(cx, |this, _| std::mem::take(&mut this.waiting));
                waiting.into_iter().for_each(|then| then(cx));
                cx.refresh_windows();
            }
            current
        });
        while goes_on && let Some(event) = events.next().await {
            cx.update(|cx| {
                if this.read(cx).turn == turn {
                    heard(event, cx);
                }
            });
        }
    })
    .detach();
}

/// Remembers what the relay server wants to hear, and tries again with it.
pub fn set_password(word: &str, cx: &mut App) {
    let Some(share) = sharing(cx).read(cx).share().cloned() else { return };
    match share.set_pass(word) {
        Ok(()) => restart(cx),
        Err(e) => toast(Tone::Bad, crate::folder::plain(&e), None, cx),
    }
}

/// Uses another relay server from now on. None is no server at all.
pub fn use_server(server: Option<String>, cx: &mut App) {
    change_settings(|s| s.sharing.relay = server, cx);
}

/// Uses a relay server of the person's own, which wants to hear this.
pub fn use_own_server(address: String, word: &str, cx: &mut App) {
    if let Some(Err(e)) = sharing(cx).read(cx).share().map(|s| s.set_pass(word)) {
        return toast(Tone::Bad, crate::folder::plain(&e), None, cx);
    }
    if yonder(cx).settings.sharing.relay.as_ref() == Some(&address) {
        // The same server with another password changes no settings.
        return restart(cx);
    }
    use_server(Some(address), cx);
}

/// Tells the friends that this computer goes away, before Yonder ends.
pub fn end(cx: &mut App) {
    if let Some(share) = sharing(cx).update(cx, |this, _| this.share.take()) {
        share.close();
    }
}

/// Lets strangers on the same network see the name for a while, or not any more.
pub fn set_visible(on: bool, cx: &mut App) {
    sharing(cx).update(cx, |this, cx| {
        let Some(share) = &this.share else { return };
        share.set_visible(on);
        this.visible_until = on.then(|| Instant::now() + VISIBLE);
        this.hiding = on.then(|| {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(VISIBLE).await;
                let _ = this.update(cx, |this: &mut Sharing, cx| {
                    if let Some(share) = &this.share {
                        share.set_visible(false);
                    }
                    this.visible_until = None;
                    cx.notify();
                });
            })
        });
        cx.notify();
    });
}

fn heard(event: Event, cx: &mut App) {
    let this = sharing(cx);
    let mut call = None;
    match event {
        Event::People | Event::Server => {}
        Event::Question(question) => {
            if !question.mine {
                call = Some(format!("{} wants to be friends", question.name));
            }
            this.update(cx, |this, _| this.questions.push(question));
        }
        Event::Offer(offer) if offer.from.trusted => take(offer, cx),
        Event::Offer(offer) => {
            call = Some(format!("{} wants to send you {}", offer.from.shown(), what_is_in(&offer)));
            this.update(cx, |this, _| this.offers.push(offer));
        }
        Event::Over(number) => this.update(cx, |this, _| {
            this.questions.retain(|q| q.number != number);
            this.offers.retain(|o| o.number != number);
        }),
        Event::Met { name, friends: true } => toast(Tone::Good, format!("{name} is your friend now"), None, cx),
        Event::Met { name, friends: false } => toast(Tone::Plain, format!("{name} said no"), None, cx),
    }
    this.update(cx, |_, cx| cx.notify());
    // Someone who is doing something else has to hear of it too.
    if let Some(body) = call
        && cx.active_window().is_none()
        && !cx.is_test()
    {
        cx.show_system_notification(SystemNotification {
            title: "Yonder".into(),
            body: body.into(),
            tag: "sharing".into(),
            actions: Vec::new(),
        });
    }
    cx.refresh_windows();
}

/// Such as `trip and 3 more, 12 MB`
fn what_is_in(offer: &Offered) -> String {
    let names: Vec<&str> = offer.tops.iter().take(3).map(|t: &Top| &t.name[..]).collect();
    let more = (offer.top_count as usize).saturating_sub(names.len());
    let names = names.iter().map(|n| format!("“{}”", text::show(n.as_ref()))).collect::<Vec<_>>().join(", ");
    let files = match offer.files {
        1 if offer.tops.first().is_some_and(|t| !t.is_dir) => String::new(),
        n => format!("{}, ", text::items(n as usize)),
    };
    let more = if more > 0 { format!(" and {} more", text::count(more)) } else { String::new() };
    let size = format!("({files}{})", text::size(offer.bytes));
    // Stays in one piece at the end of a line
    format!("{names}{more} {}", size.replace(' ', "\u{a0}"))
}

pub fn answer(number: u64, yes: bool, cx: &mut App) {
    sharing(cx).update(cx, |this, cx| {
        this.questions.retain(|q| q.number != number);
        if let Some(share) = &this.share {
            share.answer(number, yes);
        }
        cx.notify();
    });
    cx.refresh_windows();
}

/// Takes an offer, or turns it down.
pub fn decide(number: u64, yes: bool, cx: &mut App) {
    let this = sharing(cx);
    let offer = this.update(cx, |this, cx| {
        cx.notify();
        let at = this.offers.iter().position(|o| o.number == number)?;
        Some(this.offers.remove(at))
    });
    match (offer, yes) {
        (Some(offer), true) => take(offer, cx),
        (Some(_), false) => {
            if let Some(share) = this.read(cx).share() {
                share.decline(number);
            }
        }
        (None, _) => {}
    }
    cx.refresh_windows();
}

fn take(offer: Offered, cx: &mut App) {
    let Some(share) = sharing(cx).read(cx).share().cloned() else { return };
    let (into, name) = (folder(&yonder(cx).settings), offer.from.shown());
    let place = Location::local(&into);
    let title = format!("Receiving {} from {name}", text::items(offer.files as usize));
    let work = move |hub: &yonder_core::ssh::Hub, progress: &Arc<yonder_core::ops::Progress>| {
        let mut out = Outcome::default();
        let mut said = String::new();
        match share.receive(offer.number, hub, &into, progress) {
            Ok(got) => {
                said = format!("Got {} from {name}", text::items(got.files as usize));
                out.done = got.places.iter().map(|p| (Location::local(p), Some(Location::local(p)))).collect();
                let bad = got.problems.into_iter();
                out.problems = bad.map(|(path, why)| (Location::local(into.join(path)), why)).collect();
            }
            Err(e) if yonder_core::fs::is_stopped(&e) => out.stopped = true,
            Err(e) => out.problems.push((Location::local(&into), crate::folder::plain(&e))),
        }
        (out, said)
    };
    jobs::start_passing(title, Some(place), work, cx);
}

/// Offers files to a friend.
pub fn send(to: Id, items: Vec<Location>, cx: &mut App) {
    let this = sharing(cx);
    let Some(share) = this.read(cx).share().cloned() else { return };
    let Some(name) = this.read(cx).friends().iter().find(|p| p.id == to).map(name_of) else { return };
    if items.is_empty() {
        return;
    }
    let what = match &items[..] {
        [one] => format!("“{}”", one.name()),
        many => text::items(many.len()),
    };
    let title = format!("Sending {what} to {name}");
    let work = move |hub: &yonder_core::ssh::Hub, progress: &Arc<yonder_core::ops::Progress>| {
        let mut out = Outcome::default();
        let mut said = format!("Sent {what} to {name}");
        match share.send(to, hub, &items, progress) {
            Ok(sent) => {
                if sent.links > 0 {
                    said += &format!(", without {} links", text::count(sent.links as usize));
                }
                if sent.files > 0 || sent.problems.is_empty() {
                    out.done = items.iter().map(|i| (i.clone(), None)).collect();
                }
                out.problems = sent.problems;
            }
            Err(e) if yonder_core::fs::is_stopped(&e) => out.stopped = true,
            Err(e) => out.problems.push((Location::new(Source::LOCAL, &name), crate::folder::plain(&e))),
        }
        (out, said)
    };
    jobs::start_passing(title, None, work, cx);
}

/// Shows something in its folder.
pub fn show_there(path: &Path, window: &mut Window, cx: &mut App) {
    let (Some(dir), Some(name), Some(shell)) = (path.parent(), path.file_name(), Shell::of(window)) else { return };
    let (dir, name) = (Location::local(dir), name.to_os_string());
    shell.update(cx, |shell, cx| shell.folder(cx).update(cx, |f, cx| f.go_and_select(dir, name, cx)));
}

/// A small constellation that belongs to a key, so that two people of the same name don't look the same
pub fn constellation(id: &Id, size: Pixels, color: Hsla) -> impl IntoElement + use<> {
    let bytes = *id.as_bytes();
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let side = bounds.size.width.min(bounds.size.height);
            let count = 4 + (bytes[0] % 3) as usize;
            // From left to right, so that the lines rarely cross
            let at = |i: usize| {
                let part = |b: u8| b as f32 / 255.;
                let x = (i as f32 + 0.25 + 0.5 * part(bytes[1 + i * 2])) / count as f32;
                let y = 0.12 + 0.76 * part(bytes[2 + i * 2]);
                bounds.origin + point(side * x, side * y)
            };
            let mut line = PathBuilder::stroke((side / 22.).max(px(0.8)));
            line.move_to(at(0));
            (1..count).for_each(|i| line.line_to(at(i)));
            if let Ok(path) = line.build() {
                window.paint_path(path, color.opacity(0.45));
            }
            for i in 0..count {
                let r = side * (0.055 + 0.05 * (bytes[20 + i] as f32 / 255.));
                let star = Bounds::new(at(i) - point(r, r), gpui::size(r * 2., r * 2.));
                window.paint_quad(fill(star, color).corner_radii(r));
            }
        },
    )
    .flex_none()
    .size(size)
}

/// What waits for an answer. It stays until there is one, and never takes the keyboard away from what someone is
/// typing.
pub fn cards(ui: &Rc<Ui>, cx: &App) -> Vec<AnyElement> {
    let this = sharing(cx).read(cx);
    let card = |number: u64, id: &Id, text: String| {
        ui.floating()
            .id(("sharing-card", number as usize))
            .role(Role::Alert)
            .aria_label(text.clone())
            .occlude()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .w(ui.px(440.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(constellation(id, ui.px(30.), ui.accent))
                    .child(div().flex_1().min_w_0().child(text)),
            )
    };
    let row = || div().flex().justify_end().gap_2();
    let offers = this.offers.iter().map(|offer| {
        let number = offer.number;
        let text = format!("{} wants to send you {}", offer.from.shown(), what_is_in(offer));
        let into = yonder(cx).short(&Location::local(folder(&yonder(cx).settings)));
        card(number, &offer.from.id, text)
            .child(div().text_size(ui.small()).text_color(ui.muted).child(format!("It goes to {into}.")))
            .child(
                row()
                    .child(
                        button(("offer-no", number as usize), "Decline", Look::Plain, ui)
                            .seen("offer-no")
                            .on_click(move |_, _, cx| decide(number, false, cx)),
                    )
                    .child(
                        button(("offer-yes", number as usize), "Accept", Look::Main, ui)
                            .seen("offer-yes")
                            .on_click(move |_, _, cx| decide(number, true, cx)),
                    ),
            )
            .into_any_element()
    });
    let questions = this.questions.iter().map(|question| {
        let number = question.number;
        let (text, yes) = match (&question.stars, question.mine) {
            (Some(_), true) => (
                format!("You want to be friends with {}. Do both of you see these stars?", question.name),
                "Yes, the same",
            ),
            (Some(_), false) => {
                (format!("{} wants to be friends. Do both of you see these stars?", question.name), "Yes, the same")
            }
            (None, _) => (format!("{} has your invitation and wants to be friends.", question.name), "Be friends"),
        };
        let stars = question.stars.map(|stars| {
            div().flex().justify_center().gap_4().py_1().text_size(ui.size * 1.3).children(stars.map(|star| {
                let one = div().flex().items_center().gap_1p5().font_weight(FontWeight::SEMIBOLD);
                one.child(icon(Icon::star, ui.px(16.), ui.accent)).child(star)
            }))
        });
        let why = question.stars.is_some().then(|| {
            let text = "Ask each other, for example by phone. If they differ, someone is between you: say no.";
            div().text_size(ui.small()).text_color(ui.muted).child(text)
        });
        card(number, &question.id, text)
            .children(stars)
            .children(why)
            .child(
                row()
                    .child(
                        button(("friend-no", number as usize), "No", Look::Plain, ui)
                            .seen("friend-no")
                            .on_click(move |_, _, cx| answer(number, false, cx)),
                    )
                    .child(
                        button(("friend-yes", number as usize), yes, Look::Main, ui)
                            .seen("friend-yes")
                            .on_click(move |_, _, cx| answer(number, true, cx)),
                    ),
            )
            .into_any_element()
    });
    offers.chain(questions).collect()
}

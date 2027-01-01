//! Questions in the middle of the window: passwords, what to do with a file that's in the way, whether to delete.

use crate::commands::Cancel;
use crate::folder::{describe, plain};
use crate::icons::{Icon, icon};
use crate::input::{Input, InputEvent};
use crate::jobs::JobEvent;
use crate::shell::Shell;
use crate::state::{Asking, NeedsAdmin, Tone, off, small_change, toast, yonder};
use crate::style::{Ui, ui};
use crate::widgets::{Look, Seen, button, field, segments, switch};
use gpui::{prelude::*, *};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use yonder_core::archive::Format;
use yonder_core::fs::is_stopped;
use yonder_core::heavy::Weight;
use yonder_core::ops::{Choice, Clash, ClashAnswer, Task};
use yonder_core::ssh::{Lane, Question, QuestionKind};
use yonder_core::walk::Counting;
use yonder_core::{Entry, Kind, Location, Meta, Source, text};
use zeroize::Zeroizing;

type Yes = Box<dyn FnOnce(&mut Window, &mut App)>;
type Packed = Box<dyn FnOnce(String, Format, &mut App)>;
type Named = Box<dyn FnOnce(String, &mut Window, &mut App)>;

enum What {
    Ssh {
        question: Question,
        input: Option<Entity<Input>>,
        answer: crossbeam_channel::Sender<Option<Zeroizing<String>>>,
    },
    Clash {
        clash: Box<Clash>,
        all: bool,
        answer: crossbeam_channel::Sender<ClashAnswer>,
    },
    Admin {
        needs: NeedsAdmin,
        answer: crossbeam_channel::Sender<bool>,
    },
    Confirm {
        title: SharedString,
        text: SharedString,
        button: SharedString,
        danger: bool,
        yes: Option<Yes>,
        /// Another way to go on
        other: Option<(SharedString, Yes)>,
        /// Whether to ask the next time, for questions that can be switched off
        again: Option<bool>,
    },
    Name {
        title: SharedString,
        button: SharedString,
        input: Entity<Input>,
        /// Nothing is an answer too.
        optional: bool,
        then: Option<Named>,
    },
    Pack {
        about: SharedString,
        input: Entity<Input>,
        format: Format,
        then: Option<Packed>,
    },
    Info(Box<Info>),
}

struct Info {
    items: Vec<(Location, Entry)>,
    meta: Option<Meta>,
    owner: Option<(String, String)>,
    target: Option<String>,
    size: Arc<Counting>,
    measuring: bool,
    stop: Arc<AtomicBool>,
    mode: Option<u32>,
}

pub struct Dialog {
    what: What,
    focus: FocusHandle,
    _events: Vec<Subscription>,
}

pub struct Closed;
impl EventEmitter<Closed> for Dialog {}

impl Focusable for Dialog {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        match &self.what {
            What::Ssh { input: Some(input), .. } | What::Name { input, .. } | What::Pack { input, .. } => {
                input.focus_handle(cx)
            }
            _ => self.focus.clone(),
        }
    }
}

impl Dialog {
    fn build(what: What, cx: &mut Context<Self>) -> Self {
        Self { what, focus: cx.focus_handle(), _events: Vec::new() }
    }

    fn enter_submits(&mut self, input: &Entity<Input>, window: &mut Window, cx: &mut Context<Self>) {
        let events = cx.subscribe_in(input, window, |this, _, event, window, cx| {
            if *event == InputEvent::Submitted {
                this.accept(window, cx);
            }
        });
        self._events.push(events);
    }

    pub fn ask(asking: Asking, window: &mut Window, cx: &mut Context<Self>) -> Self {
        match asking {
            Asking::Ssh(question, answer) => {
                let input = (question.kind != QuestionKind::Confirm)
                    .then(|| cx.new(|cx| Input::new("Password", "Password", window, cx).secret()));
                let mut this = Self::build(What::Ssh { question, input: input.clone(), answer }, cx);
                if let Some(input) = &input {
                    this.enter_submits(input, window, cx);
                }
                this
            }
            Asking::Clash(clash, answer) => Self::build(What::Clash { clash, all: false, answer }, cx),
            Asking::Admin(needs, answer) => Self::build(What::Admin { needs, answer }, cx),
            Asking::Key(..) => unreachable!("nobody is asked for this"),
        }
    }

    pub fn confirm(
        title: impl Into<SharedString>,
        text: impl Into<SharedString>,
        button: impl Into<SharedString>,
        danger: bool,
        yes: impl FnOnce(&mut Window, &mut App) + 'static,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::build(
            What::Confirm {
                title: title.into(),
                text: text.into(),
                button: button.into(),
                danger,
                yes: Some(Box::new(yes)),
                other: None,
                again: None,
            },
            cx,
        )
    }

    /// Two ways to go on
    pub fn either(
        title: SharedString,
        text: SharedString,
        main: (&'static str, Yes),
        other: (&'static str, Yes),
        cx: &mut Context<Self>,
    ) -> Self {
        let (button, yes) = (main.0.into(), Some(main.1));
        let other = Some((other.0.into(), other.1));
        Self::build(What::Confirm { title, text, button, danger: false, yes, other, again: None }, cx)
    }

    /// Asks before very much is copied.
    pub fn heavy(order: Task, weight: &Weight, cx: &mut Context<Self>) -> Self {
        let what = match &order.items[..] {
            [one] => format!("“{}”", one.name()),
            many => text::items(many.len()),
        };
        let more = if weight.more { "more than " } else { "" };
        let mut about = format!(
            "There are {more}{} in it, {more}{}.",
            text::items(weight.items as usize),
            text::size(weight.bytes)
        );
        let names = weight.made.iter().take(2).map(|(name, _)| name.as_str()).collect::<Vec<_>>().join(" and ");
        let made: u64 = weight.made.iter().map(|(_, n)| n).sum();
        if made > 0 {
            about += &format!(
                " {} of them are in {names}, which the tools of a project can make again.",
                text::count(made as usize)
            );
        }
        let without = Task { without_made: true, ..order.clone() };
        let other: Option<(SharedString, Yes)> = (made > 0).then(|| {
            (
                format!("Without {names}").into(),
                Box::new(|_: &mut Window, cx: &mut App| crate::jobs::start(without, cx)) as Yes,
            )
        });
        let yes: Yes = Box::new(move |_, cx| crate::jobs::start(order, cx));
        let title = format!("Copy all of {what}?").into();
        let button = "Copy all".into();
        Self::build(
            What::Confirm {
                title,
                text: about.into(),
                button,
                danger: false,
                yes: Some(yes),
                other,
                again: Some(true),
            },
            cx,
        )
    }

    /// What was said about being asked again counts when something is decided.
    fn remember(&self, cx: &mut App) {
        if let What::Confirm { again: Some(false), .. } = self.what {
            crate::state::change_settings(|s| s.files.ask_before_large = false, cx);
        }
    }

    pub fn name(
        title: impl Into<SharedString>,
        button: impl Into<SharedString>,
        value: String,
        then: impl FnOnce(String, &mut Window, &mut App) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| Input::new("Name", "Name", window, cx));
        input.update(cx, |i, cx| {
            let end = value.len();
            i.set_text(value, cx);
            i.select(0..end, cx);
        });
        let what = What::Name {
            title: title.into(),
            button: button.into(),
            input: input.clone(),
            optional: false,
            then: Some(Box::new(then)),
        };
        let mut this = Self::build(what, cx);
        this.enter_submits(&input, window, cx);
        this
    }

    /// For the password of a file.
    pub fn password(
        title: impl Into<SharedString>,
        then: impl FnOnce(String, &mut Window, &mut App) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| Input::new("Password", "Password", window, cx).secret());
        let what = What::Name {
            title: title.into(),
            button: "Open".into(),
            input: input.clone(),
            optional: false,
            then: Some(Box::new(then)),
        };
        let mut this = Self::build(what, cx);
        this.enter_submits(&input, window, cx);
        this
    }

    /// For a note, which may also be taken away.
    pub fn note(
        title: impl Into<SharedString>,
        value: String,
        then: impl FnOnce(String, &mut Window, &mut App) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut this = Self::name(title, "Save", value, then, window, cx);
        if let What::Name { optional, .. } = &mut this.what {
            *optional = true;
        }
        this
    }

    /// Asks what to call a new archive, and which kind it should be.
    pub fn pack(
        about: impl Into<SharedString>,
        name: String,
        then: impl FnOnce(String, Format, &mut App) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| Input::new("Name of the archive", "Name", window, cx));
        input.update(cx, |i, cx| {
            let end = name.len();
            i.set_text(name, cx);
            i.select(0..end, cx);
        });
        let what =
            What::Pack { about: about.into(), input: input.clone(), format: Format::Zip, then: Some(Box::new(then)) };
        let mut this = Self::build(what, cx);
        this.enter_submits(&input, window, cx);
        this
    }

    pub fn info(items: Vec<(Location, Entry)>, cx: &mut Context<Self>) -> Self {
        let size = Arc::new(Counting::default());
        let stop = Arc::new(AtomicBool::new(false));
        let info = Info {
            items: items.clone(),
            meta: None,
            owner: None,
            target: None,
            size: size.clone(),
            measuring: true,
            stop: stop.clone(),
            mode: None,
        };
        let hub = yonder(cx).hub.clone();
        let (first, one) = (items[0].0.clone(), items.len() == 1);
        let facts = off({
            let hub = hub.clone();
            move || {
                let fs = hub.fs(&first.source, Lane::Browse).ok()?;
                let meta = fs.stat(&first.path, false).ok()?;
                let target = (meta.kind == Kind::Link).then(|| fs.read_link(&first.path).ok()).flatten();
                one.then(|| (meta, fs.owner(meta.uid, meta.gid), target.map(|t| t.display().to_string())))
            }
        });
        let count = off(move || {
            for (place, entry) in items {
                if entry.kind == Kind::Dir {
                    if let Ok(fs) = hub.fs(&place.source, Lane::Transfer) {
                        yonder_core::walk::measure(&*fs, &place.path, &stop, &size);
                    }
                } else {
                    size.bytes.fetch_add(entry.size, Relaxed);
                    size.files.fetch_add(1, Relaxed);
                }
            }
        });
        cx.spawn(async move |this, cx| {
            if let Some((meta, owner, target)) = facts.await {
                let _ = this.update(cx, |this, cx| {
                    if let What::Info(info) = &mut this.what {
                        info.mode = (meta.kind != Kind::Link).then_some(meta.mode & 0o777);
                        (info.meta, info.owner, info.target) = (Some(meta), Some(owner), target);
                        cx.notify();
                    }
                });
            }
            futures::pin_mut!(count);
            loop {
                let tick = cx.background_executor().timer(std::time::Duration::from_millis(100));
                let ended = matches!(futures::future::select(&mut count, tick).await, futures::future::Either::Left(_));
                let kept = this.update(cx, |this, cx| {
                    if let What::Info(info) = &mut this.what {
                        info.measuring = !ended;
                    }
                    cx.notify();
                });
                if ended || kept.is_err() {
                    break;
                }
            }
        })
        .detach();
        Self::build(What::Info(Box::new(info)), cx)
    }

    /// The button that says yes.
    fn accept(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match &mut self.what {
            What::Ssh { input, answer, .. } => {
                let text = match input {
                    Some(input) => input.update(cx, |i, _| i.take_secret()),
                    None => Zeroizing::new("yes".into()),
                };
                let _ = answer.send(Some(text));
            }
            What::Admin { answer, .. } => _ = answer.send(true),
            What::Confirm { yes, .. } => {
                if let Some(yes) = yes.take() {
                    window.defer(cx, yes);
                }
                self.remember(cx);
            }
            What::Pack { input, format, then, .. } => {
                let name = input.read(cx).text().trim().to_string();
                if name.is_empty() || name.contains('/') || name == "." || name == ".." {
                    return;
                }
                let format = *format;
                if let Some(then) = then.take() {
                    window.defer(cx, move |_, cx| then(name, format, cx));
                }
            }
            What::Name { input, then, optional, .. } => {
                let name = input.read(cx).text().trim().to_string();
                if name.is_empty() && !*optional {
                    return;
                }
                if let Some(then) = then.take() {
                    window.defer(cx, move |window, cx| then(name, window, cx));
                }
            }
            What::Clash { .. } => return,
            What::Info(_) => {}
        }
        cx.emit(Closed);
    }

    fn pick_other(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let What::Confirm { other, .. } = &mut self.what
            && let Some((_, other)) = other.take()
        {
            window.defer(cx, other);
        }
        self.remember(cx);
        cx.emit(Closed);
    }

    pub fn cancel(&mut self, cx: &mut Context<Self>) {
        match &mut self.what {
            What::Ssh { answer, .. } => _ = answer.send(None),
            What::Clash { answer, .. } => _ = answer.send(None),
            What::Admin { answer, .. } => _ = answer.send(false),
            What::Info(info) => info.stop.store(true, Relaxed),
            _ => {}
        }
        cx.emit(Closed);
    }

    fn choose(&mut self, choice: Choice, cx: &mut Context<Self>) {
        if let What::Clash { all, answer, .. } = &self.what {
            let _ = answer.send(Some((choice, *all)));
            cx.emit(Closed);
        }
    }

    fn flip(&mut self, bit: u32, cx: &mut Context<Self>) {
        let What::Info(info) = &mut self.what else { return };
        let Some(old) = info.mode else { return };
        let new = old ^ bit;
        info.mode = Some(new);
        cx.notify();
        let place = info.items[0].0.clone();
        let parent = place.parent();
        let what = format!("Only its owner can change what others may do with “{}”.", place.name());
        let work = small_change(&place.clone(), Lane::Browse, what, move |fs| fs.set_mode(&place.path, new), cx);
        cx.spawn(async move |this, cx| {
            let (result, _) = work.await;
            let _ = this.update(cx, |this, cx| {
                if let Err(e) = result {
                    if let What::Info(info) = &mut this.what {
                        info.mode = Some(old);
                    }
                    if !is_stopped(&e) {
                        toast(Tone::Bad, plain(&e), None, cx);
                    }
                }
                yonder(cx).jobs.clone().update(cx, |_, cx| cx.emit(JobEvent::Changed(parent.into_iter().collect())));
                cx.notify();
            });
        })
        .detach();
    }

    fn ssh(
        &self,
        question: &Question,
        input: &Option<Entity<Input>>,
        window: &Window,
        ui: &Rc<Ui>,
        cx: &mut Context<Self>,
    ) -> Div {
        let sudo = question.kind == QuestionKind::Sudo;
        let (which, color) = if sudo { (Icon::shield, ui.warning) } else { (Icon::server, ui.remote) };
        let title = match question.kind {
            QuestionKind::Sudo => format!("Administrator on {}", question.place),
            QuestionKind::Secret => format!("Sign in to {}", question.place),
            QuestionKind::Confirm => format!("Do you know {}?", question.place),
        };
        let yes = match question.kind {
            QuestionKind::Confirm => "Trust this server",
            QuestionKind::Sudo => "Continue",
            QuestionKind::Secret => "Sign in",
        };
        let body = div()
            .when(question.kind == QuestionKind::Confirm, |d| d.font_family(ui.mono.clone()).text_size(ui.small()))
            .text_color(ui.muted)
            .child(question.text.trim().to_string());
        let input = input.as_ref().map(|i| {
            field(ui, i.focus_handle(cx).is_focused(window))
                .h(ui.px(32.))
                .child(icon(Icon::lock, ui.px(14.), ui.muted))
                .child(i.clone())
        });
        let note = sudo.then(|| {
            div()
                .text_size(ui.small())
                .text_color(ui.muted)
                .child("Yonder doesn't keep the password. The rights last as long as administrator mode does, and about five minutes after the last use.")
        });
        self.frame(which, color, title, ui).child(body).children(input).children(note).child(self.buttons(
            yes,
            if question.kind == QuestionKind::Confirm { Look::Plain } else { Look::Main },
            ui,
            cx,
        ))
    }

    fn admin(&self, needs: &NeedsAdmin, ui: &Rc<Ui>, cx: &mut Context<Self>) -> Div {
        let how = match &needs.source {
            Source::Docker { .. } => "Yonder can do it as root in the container.".to_string(),
            Source::Ssh { host, .. } => {
                format!(
                    "Yonder can do it as administrator, with sudo. If {host} wants a password for that, it asks next."
                )
            }
            _ => "Yonder can do it as administrator, with sudo. It asks for your password next.".into(),
        };
        let text = |text: String| div().text_color(ui.muted).child(text);
        let title = "That needs administrator rights";
        let frame = self.frame(Icon::shield, ui.warning, title, ui).child(div().child(needs.what.clone()));
        let (yes, look) = match needs.deletes {
            true => ("Delete as administrator", Look::Danger),
            false => ("Do it as administrator", Look::Main),
        };
        let note = needs
            .deletes
            .then(|| text("An administrator has no trash, so this deletes for good.".into()).text_color(ui.danger));
        frame.child(text(how)).children(note).child(
            div()
                .flex()
                .justify_end()
                .gap_2()
                .pt_1()
                .child(button("no", "Not now", Look::Plain, ui).on_click(cx.listener(|this, _, _, cx| this.cancel(cx))))
                .child(
                    button("yes", yes, look, ui).on_click(cx.listener(|this, _, window, cx| this.accept(window, cx))),
                ),
        )
    }

    fn frame(&self, which: Icon, color: Hsla, title: impl Into<SharedString>, ui: &Rc<Ui>) -> Div {
        div().relative().seen("dialog").flex().flex_col().gap_3().p_5().w(ui.px(440.)).child(
            div().flex().items_center().gap_2().child(icon(which, ui.px(20.), color)).child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(ui.size * 1.15)
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title.into()),
            ),
        )
    }

    fn buttons(&self, yes: impl Into<SharedString>, look: Look, ui: &Rc<Ui>, cx: &mut Context<Self>) -> Div {
        div()
            .flex()
            .justify_end()
            .gap_2()
            .pt_1()
            .child(button("cancel", "Cancel", Look::Plain, ui).on_click(cx.listener(|this, _, _, cx| this.cancel(cx))))
            .child(button("yes", yes, look, ui).on_click(cx.listener(|this, _, window, cx| this.accept(window, cx))))
    }

    fn clash(&self, clash: &Clash, all: bool, ui: &Rc<Ui>, cx: &mut Context<Self>) -> Div {
        let name = clash.to.name();
        let side = |title: &'static str, new: bool| {
            div()
                .flex_1()
                .min_w_0()
                .p_2()
                .rounded(ui.radius)
                .bg(ui.muted.opacity(0.1))
                .child(ui.heading(title))
                .child(div().child(describe(clash, new)))
                .child(
                    div().text_size(ui.small()).text_color(ui.muted).truncate().text_ellipsis_start().child(
                        if new { &clash.from } else { &clash.to }
                            .parent()
                            .map(|p| yonder(cx).short(&p))
                            .unwrap_or_default(),
                    ),
                )
        };
        let merge = clash.both_folders();
        let newer = clash.new.modified.cmp(&clash.old.modified);
        let hint = match newer {
            _ if merge => "Putting them together replaces nothing without asking.",
            std::cmp::Ordering::Greater => "The one that is coming is newer.",
            std::cmp::Ordering::Less => "The one that is there is newer.",
            _ => "Both have the same date.",
        };
        let mut row =
            div().flex().justify_end().gap_2().pt_1().child(div().flex().flex_1().child(
                button("stop", "Stop", Look::Plain, ui).on_click(cx.listener(|this, _, _, cx| this.cancel(cx))),
            ));
        row = row.child(
            button("skip", "Skip", Look::Plain, ui)
                .on_click(cx.listener(|this, _, _, cx| this.choose(Choice::Skip, cx))),
        );
        row = row.child(
            button("both", "Keep both", Look::Main, ui)
                .on_click(cx.listener(|this, _, _, cx| this.choose(Choice::KeepBoth, cx))),
        );
        if clash.can_replace() {
            let (text, look) = if merge { ("Put together", Look::Plain) } else { ("Replace", Look::Danger) };
            row = row.child(
                button("replace", text, look, ui)
                    .on_click(cx.listener(|this, _, _, cx| this.choose(Choice::Replace, cx))),
            );
        }
        self.frame(Icon::warning, ui.warning, format!("“{name}” is already there"), ui)
            .w(ui.px(520.))
            .child(div().flex().gap_2().child(side("Coming", true)).child(side("There", false)))
            .child(div().text_color(ui.muted).child(hint))
            .child(
                div()
                    .id("all")
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(switch("all-switch", all, "Do the same with the rest", ui))
                    .child("Do the same with the rest")
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let What::Clash { all, .. } = &mut this.what {
                            *all = !*all;
                        }
                        cx.notify();
                    })),
            )
            .child(row)
    }

    fn info_box(&self, info: &Info, ui: &Rc<Ui>, cx: &mut Context<Self>) -> Div {
        let (first, entry) = &info.items[0];
        let one = info.items.len() == 1;
        let class = if entry.is_dir() {
            yonder_core::entry::Class::Folder
        } else {
            yonder_core::entry::class_of(first.path.file_name().unwrap_or_default().as_encoded_bytes())
        };
        let title = if one { first.name() } else { text::items(info.items.len()) };
        let size = info.size.get();
        let clock = text::Clock::default();
        let mut facts: Vec<(&str, String)> = Vec::new();
        if one {
            facts.push(("Kind", if entry.is_link() { "Link".into() } else { class.label().into() }));
            facts.push(("Where", first.parent().map(|p| yonder(cx).short(&p)).unwrap_or_else(|| "/".into())));
        }
        let mut total = format!("{} ({} bytes)", text::size(size.bytes), text::count(size.bytes as usize));
        if size.files > 1 || size.dirs > 0 {
            total += &format!("\n{} in {}", text::files(size.files as usize), text::folders(size.dirs as usize));
        }
        if size.unread > 0 {
            total += &format!("\n{} could not be read", text::folders(size.unread as usize));
        }
        facts.push((if info.measuring { "Size so far" } else { "Size" }, total));
        if let Some(meta) = info.meta {
            facts.push(("Changed", clock.date(meta.modified)));
        }
        if let Some(target) = &info.target {
            facts.push(("Points to", target.clone()));
        }
        if let Some((user, group)) = info.owner.as_ref().filter(|(u, _)| !u.is_empty()) {
            facts.push(("Belongs to", if group.is_empty() { user.clone() } else { format!("{user}, group {group}") }));
        }
        let facts = facts.into_iter().map(|(name, value)| {
            div()
                .flex()
                .gap_3()
                .child(div().w(ui.px(84.)).flex_none().text_color(ui.muted).child(name))
                .child(div().flex_1().min_w_0().child(value))
        });
        let has_rights = (cfg!(unix) || first.source.is_remote()) && !first.source.is_storage();
        let rights = info.mode.filter(|_| has_rights).map(|mode| {
            let row = |who: &'static str, shift: u32| {
                let cell = |what: &'static str, bit: u32| {
                    let bit = bit << shift;
                    let on = mode & bit != 0;
                    div()
                        .id((who, bit as usize))
                        .role(Role::CheckBox)
                        .aria_label(format!("{who} may {what}"))
                        .aria_toggled(if on { Toggled::True } else { Toggled::False })
                        .px_2()
                        .h(ui.px(24.))
                        .flex()
                        .items_center()
                        .rounded(ui.inner())
                        .bg(if on { ui.accent.opacity(0.22) } else { ui.muted.opacity(0.1) })
                        .text_color(if on { ui.text } else { ui.muted })
                        .hover(|d| d.opacity(0.8))
                        .child(what)
                        .on_click(cx.listener(move |this, _, _, cx| this.flip(bit, cx)))
                };
                let run = if entry.is_dir() { "enter" } else { "run" };
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(div().w(ui.px(84.)).mr_2().text_color(ui.muted).child(who))
                    .child(cell("read", 4))
                    .child(cell("write", 2))
                    .child(cell(run, 1))
            };
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(div().flex().justify_between().child(ui.heading("Permissions")).child(
                    div().font_family(ui.mono.clone()).text_size(ui.small()).text_color(ui.muted).child(format!(
                        "{} {:03o}",
                        text::mode(mode),
                        mode
                    )),
                ))
                .child(row("Owner", 6))
                .child(row("Group", 3))
                .child(row("Everyone", 0))
        });
        self.frame(crate::icons::of_class(class), ui.class(class), title, ui).children(facts).children(rights).child(
            div()
                .flex()
                .justify_end()
                .child(button("yes", "Close", Look::Plain, ui).on_click(cx.listener(|this, _, _, cx| this.cancel(cx)))),
        )
    }
}

impl Drop for Dialog {
    fn drop(&mut self) {
        // Threads that wait for an answer must not wait forever.
        match &self.what {
            What::Ssh { answer, .. } => _ = answer.try_send(None),
            What::Clash { answer, .. } => _ = answer.try_send(None),
            What::Admin { answer, .. } => _ = answer.try_send(false),
            What::Info(info) => info.stop.store(true, Relaxed),
            _ => {}
        }
    }
}

impl Render for Dialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let ui = ui(cx);
        let body = match &self.what {
            What::Ssh { question, input, .. } => self.ssh(question, input, window, &ui, cx),
            What::Clash { clash, all, .. } => self.clash(clash, *all, &ui, cx),
            What::Admin { needs, .. } => self.admin(needs, &ui, cx),
            What::Confirm { title, text, button: name, danger, other, again, .. } => {
                let (which, color) = if *danger { (Icon::trash, ui.danger) } else { (Icon::info, ui.accent) };
                let buttons = self.buttons(name.clone(), if *danger { Look::Danger } else { Look::Main }, &ui, cx);
                let other = other.as_ref().map(|(name, _)| {
                    let pick = cx.listener(|this, _, window, cx| this.pick_other(window, cx));
                    div()
                        .flex_1()
                        .flex()
                        .child(button("other", name.clone(), Look::Plain, &ui).seen("other").on_click(pick))
                });
                self.frame(which, color, title.clone(), &ui)
                    .child(div().text_color(ui.muted).child(text.clone()))
                    .children(again.map(|again| {
                        let flip = cx.listener(|this, _, _, cx| {
                            if let What::Confirm { again: Some(again), .. } = &mut this.what {
                                *again = !*again;
                            }
                            cx.notify();
                        });
                        div()
                            .id("again")
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(switch("again-switch", again, "Ask me about large copies", &ui))
                            .child("Ask me about large copies")
                            .on_click(flip)
                            .seen("again")
                    }))
                    .child(match other {
                        Some(other) => div().flex().items_center().pt_1().child(other).child(buttons.pt_0()),
                        None => buttons,
                    })
            }
            What::Name { title, button, input, .. } => {
                let focused = input.focus_handle(cx).is_focused(window);
                self.frame(Icon::bookmark, ui.accent, title.clone(), &ui)
                    .child(field(&ui, focused).h(ui.px(32.)).child(input.clone()))
                    .child(self.buttons(button.clone(), Look::Main, &ui, cx))
            }
            What::Pack { about, input, format, .. } => {
                let focused = input.focus_handle(cx).is_focused(window);
                let this = cx.entity();
                let formats = segments(
                    "format",
                    *format,
                    &[(Format::Zip, ".zip"), (Format::TarGz, ".tar.gz"), (Format::Tar, ".tar")],
                    &ui,
                    move |new, _, cx| {
                        this.update(cx, |this, cx| {
                            if let What::Pack { format, .. } = &mut this.what {
                                *format = new;
                            }
                            cx.notify();
                        })
                    },
                );
                self.frame(Icon::archive, ui.accent, "Pack into an archive", &ui)
                    .child(div().text_color(ui.muted).child(about.clone()))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(field(&ui, focused).h(ui.px(32.)).flex_1().child(input.clone()))
                            .child(formats),
                    )
                    .child(self.buttons("Pack", Look::Main, &ui, cx))
            }
            What::Info(info) => self.info_box(info, &ui, cx),
        };
        div()
            .id("dialog")
            .key_context("Dialog")
            .track_focus(&self.focus)
            .role(Role::Dialog)
            .on_action(cx.listener(|this, _: &Cancel, _, cx| this.cancel(cx)))
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| {
                if e.keystroke.key == "enter" && !e.keystroke.modifiers.modified() {
                    cx.stop_propagation();
                    this.accept(window, cx);
                }
            }))
            .child(ui.floating().child(body))
    }
}

/// Asks before something is deleted for good.
pub fn before_deleting(items: Vec<Location>, folders: bool, window: &mut Window, cx: &mut App) {
    let Some(shell) = Shell::of(window) else { return };
    let what = match &items[..] {
        [] => return,
        [one] => format!("“{}”", one.name()),
        many => text::items(many.len()),
    };
    let place = items[0].source.label();
    let on = if items[0].source.is_remote() { format!(" on {place}") } else { String::new() };
    let text = if folders { "Everything inside goes with it. This can't be undone." } else { "This can't be undone." };
    if crate::state::refuses(&items[0].source, cx) {
        return;
    }
    let order = yonder_core::ops::Task::new(yonder_core::ops::Action::Delete, items, None);
    let title = format!("Delete {what}{on} for good?");
    let dialog =
        cx.new(|cx| Dialog::confirm(title, text, "Delete", true, move |_, cx| crate::jobs::start(order, cx), cx));
    // Later, because the window itself may be what is asking.
    window.defer(cx, move |window, cx| shell.update(cx, |shell, cx| shell.show(dialog, window, cx)));
}

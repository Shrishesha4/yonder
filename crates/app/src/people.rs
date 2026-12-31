//! The sheet with friends and people nearby: who they are, how to become friends, and whom to send something to.

use crate::commands::SharingSettings;
use crate::icons::{Icon, icon};
use crate::input::{Input, InputEvent};
use crate::sharing::{self, Phase, Sharing, constellation, name_of};
use crate::sheet::{self, foot, head};
use crate::state::{Tone, change_settings, off, toast, yonder};
use crate::style::{Ui, ui};
use crate::widgets::{Look, Seen, button, field, scrollbar, switch, tip, tool};
use gpui::{prelude::*, *};
use std::rc::Rc;
use std::time::{Duration, Instant};
use yonder_core::{Location, text};
use yonder_share::{Id, Invite, Person, Server, Share};

pub struct People {
    focus: FocusHandle,
    sharing: Entity<Sharing>,
    /// What is to be sent. Empty if someone only looks at their friends.
    items: Vec<Location>,
    chosen: usize,
    /// The friend whose choices are open
    open: Option<Id>,
    own_name: Entity<Input>,
    code: Entity<Input>,
    /// An invitation that needs another server than the one in the settings
    other_server: Option<Invite>,
    /// Waiting for the friend who has invited this one
    joining: bool,
    /// The invitation that was just made, and whether it is only good in this network
    invited: Option<bool>,
    problem: Option<SharedString>,
    scroll: ScrollHandle,
    _looking: Task<()>,
    _events: Vec<Subscription>,
}

impl Focusable for People {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

pub fn open(items: Vec<Location>, window: &mut Window, cx: &mut App) {
    let view = cx.new(|cx| People::new(items, window, cx));
    sheet::open(view, true, window, cx);
}

impl People {
    fn new(items: Vec<Location>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let sharing = yonder(cx).sharing.clone();
        let own_name = cx.new(|cx| Input::new("What you call them", "Another name", window, cx));
        let code = cx.new(|cx| Input::new("Invitation", "Paste an invitation", window, cx));
        let events = vec![
            cx.observe(&sharing, |_, _, cx| cx.notify()),
            cx.subscribe(&code, |this: &mut Self, _, event, cx| match event {
                InputEvent::Submitted => this.join(cx),
                InputEvent::Changed => (this.other_server, this.problem) = (None, None),
                InputEvent::Left => {}
            }),
            cx.subscribe(&own_name, |this: &mut Self, input, event, cx| {
                if matches!(event, InputEvent::Submitted | InputEvent::Left)
                    && let (Some(id), Some(share)) = (this.open, this.sharing.read(cx).share().cloned())
                {
                    let name = input.read(cx).text().to_string();
                    this.told(share.rename_friend(id, &name), cx);
                }
            }),
        ];
        // Whether someone is there can only be known by asking them.
        let looking = cx.spawn(async move |this, cx| {
            loop {
                let asked = this.update(cx, |this: &mut Self, cx| {
                    if let Some(share) = this.sharing.read(cx).share() {
                        share.look();
                    }
                });
                if asked.is_err() {
                    break;
                }
                cx.background_executor().timer(Duration::from_secs(30)).await;
            }
        });
        Self {
            focus: cx.focus_handle(),
            sharing,
            items,
            chosen: 0,
            open: None,
            own_name,
            code,
            other_server: None,
            joining: false,
            invited: None,
            problem: None,
            scroll: ScrollHandle::new(),
            _looking: looking,
            _events: events,
        }
    }

    fn told<T>(&mut self, result: std::io::Result<T>, cx: &mut Context<Self>) -> Option<T> {
        cx.notify();
        match result {
            Ok(value) => Some(value),
            Err(e) => {
                self.problem = Some(crate::folder::plain(&e).into());
                None
            }
        }
    }

    fn choose(&mut self, id: Id, window: &mut Window, cx: &mut Context<Self>) {
        if self.items.is_empty() {
            return self.unfold(id, cx);
        }
        sheet::close(window, cx);
        sharing::send(id, std::mem::take(&mut self.items), cx);
    }

    fn unfold(&mut self, id: Id, cx: &mut Context<Self>) {
        self.open = if self.open == Some(id) { None } else { Some(id) };
        let own = |p: &Person| p.friend.as_ref().map(|f| f.own_name.clone());
        let name = self.sharing.read(cx).friends().iter().find(|p| p.id == id).and_then(own).unwrap_or_default();
        self.own_name.update(cx, |i, cx| i.set_text(name, cx));
        cx.notify();
    }

    fn invite(&mut self, cx: &mut Context<Self>) {
        let Some(share) = self.sharing.read(cx).share().cloned() else { return };
        self.problem = None;
        if let Some(invite) = self.told(share.invite(), cx) {
            cx.write_to_clipboard(ClipboardItem::new_string(invite.to_string()));
            self.invited = Some(invite.relay().is_none());
            toast(Tone::Good, "The invitation is copied. Send it to your friend", None, cx);
        }
    }

    fn join(&mut self, cx: &mut Context<Self>) {
        let Some(share) = self.sharing.read(cx).share().cloned() else { return };
        self.problem = None;
        let invite: Invite = match self.code.read(cx).text().parse() {
            Ok(invite) => invite,
            Err(e) => {
                self.problem = Some(e.into());
                return cx.notify();
            }
        };
        if invite.is_over() {
            self.problem = Some("This invitation is too old. Ask for another one.".into());
        } else if share.has_server_of(&invite) {
            self.join_with(&share, invite, cx);
        } else {
            self.other_server = Some(invite);
        }
        cx.notify();
    }

    fn join_with(&mut self, share: &std::sync::Arc<Share>, invite: Invite, cx: &mut Context<Self>) {
        self.joining = true;
        let share = share.clone();
        let work = off(move || share.join(invite));
        cx.spawn(async move |this, cx| {
            let joined = work.await;
            cx.update(|cx| {
                if let Ok(name) = &joined {
                    toast(Tone::Good, format!("{name} is your friend now"), None, cx);
                }
            });
            let _ = this.update(cx, |this, cx| {
                this.joining = false;
                if this.told(joined, cx).is_some() {
                    this.code.update(cx, |i, cx| i.set_text("", cx));
                }
            });
        })
        .detach();
    }

    /// The person has agreed to use the server of an invitation from now on.
    fn use_server(&mut self, cx: &mut Context<Self>) {
        let (Some(invite), Some(share)) = (self.other_server.take(), self.sharing.read(cx).share().cloned()) else {
            return;
        };
        let Some(server) = self.told(share.adopt_server(&invite), cx) else { return };
        self.joining = true;
        let this = cx.weak_entity();
        // The sheet is being changed right now, and the settings change everything else.
        cx.defer(move |cx| {
            change_settings(|s| s.sharing.relay = Some(server), cx);
            // The same server with another password changes no settings.
            if yonder(cx).sharing.read(cx).phase != Phase::Starting {
                sharing::restart(cx);
            }
            sharing::when_on(
                move |cx| {
                    let _ = this.update(cx, |this, cx| match this.sharing.read(cx).share().cloned() {
                        Some(share) => this.join_with(&share, invite, cx),
                        None => {
                            this.joining = false;
                            cx.notify();
                        }
                    });
                },
                cx,
            );
        });
    }

    fn meet(&mut self, id: Id, cx: &mut Context<Self>) {
        let Some(share) = self.sharing.read(cx).share().cloned() else { return };
        self.problem = None;
        let (tell, failed) = futures::channel::oneshot::channel();
        share.meet(id, move |e| _ = tell.send(e));
        cx.spawn(async move |this, cx| {
            if let Ok(e) = failed.await {
                let _ = this.update(cx, |this, cx| this.told::<()>(Err(e), cx));
            }
        })
        .detach();
        cx.notify();
    }

    fn person(&self, at: usize, person: &Person, ui: &Rc<Ui>, cx: &mut Context<Self>) -> AnyElement {
        let id = person.id;
        let is_friend = person.friend.is_some();
        let sending = !self.items.is_empty() && is_friend;
        let about = match (person.there, person.nearby) {
            (true, true) => "Here, on the same network",
            (true, false) => "There now",
            (false, true) if is_friend => "On the same network",
            (false, true) => "Nearby",
            (false, false) => "Not there, or not reached yet",
        };
        // The name they chose themselves, if the person calls them something else
        let about = match &person.friend {
            Some(f) if !f.own_name.is_empty() => format!("{}. {about}", person.name),
            _ => about.to_string(),
        };
        let color = if person.there || person.nearby { ui.accent } else { ui.muted };
        let name = name_of(person);
        let more = if sending {
            div().text_color(ui.muted).text_size(ui.small()).child("Send").into_any_element()
        } else if is_friend {
            tool(("friend-more", at), Icon::more, self.open == Some(id), ui)
                .aria_label(format!("More about {name}"))
                .tooltip(tip("Another name, and more"))
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.unfold(id, cx);
                }))
                .into_any_element()
        } else {
            button(("meet", at), "Be friends", Look::Plain, ui)
                .h(ui.px(24.))
                .seen("meet")
                .on_click(cx.listener(move |this, _, _, cx| this.meet(id, cx)))
                .into_any_element()
        };
        let line = div()
            .id(("person", at))
            .role(Role::ListItem)
            .aria_label(name.clone())
            .flex()
            .items_center()
            .gap_3()
            .px_2()
            .py_1p5()
            .rounded(ui.inner())
            .when(sending && at == self.chosen, |d| d.bg(ui.accent.opacity(0.2)))
            .when(is_friend, |d| d.hover(|d| d.bg(ui.hover)))
            .child(constellation(&id, ui.px(28.), color))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(div().truncate().child(name.clone()))
                    .child(div().truncate().text_size(ui.small()).text_color(ui.muted).child(about)),
            )
            .child(more)
            .seen(&format!("person-{at}"))
            .when(is_friend, |d| d.on_click(cx.listener(move |this, _, window, cx| this.choose(id, window, cx))));
        let friend = person.friend.as_ref().filter(|_| self.open == Some(id));
        let more = friend.map(|friend| {
            let trusted = friend.trusted;
            let trust = switch(("trust", at), trusted, "Take what they send without asking", ui)
                .seen("trust")
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(share) = this.sharing.read(cx).share().cloned() {
                        this.told(share.trust(id, !trusted), cx);
                    }
                }));
            let remove = button(("unfriend", at), "Remove", Look::Danger, ui).h(ui.px(24.)).seen("unfriend").on_click(
                cx.listener(move |this, _, _, cx| {
                    if let Some(share) = this.sharing.read(cx).share().cloned() {
                        this.open = None;
                        this.told(share.unfriend(id), cx);
                    }
                }),
            );
            let row = |label: &'static str, control: AnyElement| {
                div().flex().items_center().gap_3().child(div().flex_1().child(label)).child(control)
            };
            div()
                .flex()
                .flex_col()
                .gap_2()
                .pl(ui.px(48.))
                .pr_2()
                .pb_2()
                .child(row(
                    "What you call them",
                    field(ui, false).w(ui.px(200.)).child(self.own_name.clone()).into_any_element(),
                ))
                .child(row("Take what they send without asking", trust.into_any_element()))
                .child(row("Not friends any more", remove.into_any_element()))
        });
        div().child(line).children(more).into_any_element()
    }

    fn me(&self, share: &Share, ui: &Rc<Ui>, cx: &mut Context<Self>) -> Div {
        let left = self.sharing.read(cx).visible_until.map(|at| at.saturating_duration_since(Instant::now()));
        let visible = left.is_some();
        let about = match left {
            Some(left) => format!("People nearby can see you and ask. For {} more min.", left.as_secs().div_ceil(60)),
            None => "People nearby can't see you.".into(),
        };
        let again = tool("another-name", Icon::refresh, false, ui)
            .aria_label("Pick another name")
            .tooltip(tip("Pick another name"))
            .seen("another-name")
            .on_click(cx.listener(|this, _, _, cx| {
                if let Some(share) = this.sharing.read(cx).share().cloned() {
                    this.told(share.rename(), cx);
                }
            }));
        div()
            .flex()
            .items_center()
            .gap_3()
            .p_3()
            .rounded(ui.radius)
            .bg(ui.accent.opacity(0.08))
            .child(constellation(&share.id(), ui.px(40.), ui.accent))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .child(div().font_weight(FontWeight::SEMIBOLD).child(share.name().to_string()))
                            .child(again),
                    )
                    .child(div().text_size(ui.small()).text_color(ui.muted).child(about)),
            )
            .child(
                switch("visible", visible, "Let people nearby see you for ten minutes", ui)
                    .seen("visible")
                    .tooltip(tip("Let people nearby see you for ten minutes"))
                    .on_click(move |_, _, cx| sharing::set_visible(!visible, cx)),
            )
    }

    fn far(&self, share: &Share, ui: &Rc<Ui>, cx: &mut Context<Self>) -> Div {
        let small = |text: String| div().text_size(ui.small()).text_color(ui.muted).child(text);
        let line = div()
            .flex()
            .items_center()
            .gap_2()
            .child(field(ui, false).flex_1().min_w_0().child(self.code.clone()).seen("code"))
            .child(
                button("join", if self.joining { "Waiting…" } else { "Use it" }, Look::Plain, ui)
                    .seen("join")
                    .when(!self.joining, |d| d.on_click(cx.listener(|this, _, _, cx| this.join(cx)))),
            )
            .child(
                button("invite", "Invite a friend", Look::Plain, ui)
                    .seen("invite")
                    .on_click(cx.listener(|this, _, _, cx| this.invite(cx))),
            );
        let server = match share.server() {
            Server::Without => "For friends in other networks, choose a relay server in the settings.".to_string(),
            Server::Trying => "The relay server isn't reached yet.".into(),
            Server::Reached => "The relay server is reached, so friends elsewhere can find you.".into(),
            Server::Failed(why) => format!("The relay server isn't reached: {why}."),
        };
        let invited = self.invited.map(|near| {
            let only = if near { " Without a server, it only works in this network." } else { "" };
            small(format!("The invitation is copied. It works once, for a day. Give it only to your friend.{only}"))
        });
        let ask = self.other_server.as_ref().map(|invite| {
            let host = invite.relay().unwrap_or_default().trim_start_matches("https://").trim_end_matches('/');
            let whose = if invite.uses_shared_relay() {
                format!("{host}, the relay server that Yonder's author runs for everybody")
            } else {
                format!("the server {host}")
            };
            let text = format!(
                "This friend is reached through {whose}. It can see when you are there and from which address, but not what you send. Use it from now on?"
            );
            div()
                .flex()
                .flex_col()
                .gap_2()
                .p_3()
                .rounded(ui.radius)
                .bg(ui.muted.opacity(0.1))
                .child(text)
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .gap_2()
                        .child(button("no-server", "No", Look::Plain, ui).on_click(cx.listener(|this, _, _, cx| {
                            this.other_server = None;
                            cx.notify();
                        })))
                        .child(
                            button("use-server", "Use this server", Look::Main, ui)
                                .seen("use-server")
                                .on_click(cx.listener(|this, _, _, cx| this.use_server(cx))),
                        ),
                )
        });
        let waiting = self.joining.then(|| small("Your friend has to say yes now.".into()));
        div().flex().flex_col().gap_2().child(line).children(waiting).children(ask).children(invited).child(
            div().flex().items_center().justify_between().child(small(server)).child(
                div()
                    .id("server-settings")
                    .text_size(ui.small())
                    .text_color(ui.accent)
                    .hover(|d| d.opacity(0.8))
                    .child("Settings")
                    .on_click(|_, window, cx| window.dispatch_action(Box::new(SharingSettings), cx)),
            ),
        )
    }

    fn turn_on(&self, phase: &Phase, ui: &Rc<Ui>) -> Div {
        let say = |text: &'static str| {
            div()
                .flex()
                .gap_2()
                .child(icon(Icon::check, ui.px(16.), ui.success).mt(px(2.)))
                .child(div().flex_1().min_w_0().child(text))
        };
        let on = matches!(phase, Phase::Starting);
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child("Send files straight to a friend's Yonder, as fast as the network allows.")
            .child(say("You are only a star and a constellation, such as Vega Lyra. No name, no account."))
            .child(say("People become friends when both say yes. Nothing is written here before you accept it."))
            .child(say("Files go directly and encrypted. No company is ever asked for anything."))
            .children(match phase {
                Phase::Failed(why) => Some(div().text_color(ui.danger).child(why.clone())),
                _ => None,
            })
            .child(
                div().flex().child(
                    button("turn-on", if on { "Starting…" } else { "Turn on sharing" }, Look::Main, ui)
                        .seen("turn-on")
                        .on_click(move |_, _, cx| match yonder(cx).settings.sharing.enabled {
                            // It was on and couldn't start.
                            true => sharing::restart(cx),
                            false => change_settings(|s| s.sharing.enabled = true, cx),
                        }),
                ),
            )
    }
}

impl Render for People {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let ui = ui(cx);
        let (phase, share) = (self.sharing.read(cx).phase.clone(), self.sharing.read(cx).share().cloned());
        let people = self.sharing.read(cx).people();
        let (friends, strangers): (Vec<Person>, Vec<Person>) = people.into_iter().partition(|p| p.friend.is_some());
        self.chosen = self.chosen.min(friends.len().saturating_sub(1));
        let what = match &self.items[..] {
            [] => String::new(),
            [one] => format!("Send “{}” to", one.name()),
            many => format!("Send {} to", text::items(many.len())),
        };
        let title = if self.items.is_empty() { "Friends" } else { "Send to a friend" };
        let mut body =
            div().id("people").flex().flex_col().gap_3().px_4().py_3().max_h(ui.px(520.)).overflow_y_scroll();
        body = body.track_scroll(&self.scroll);
        match &share {
            None => body = body.child(self.turn_on(&phase, &ui)),
            Some(share) => {
                let hint = |text: &'static str| div().px_2().text_color(ui.muted).child(text);
                let mut list =
                    div().flex().flex_col().child(ui.heading(if what.is_empty() { "Friends".into() } else { what }));
                if friends.is_empty() {
                    list = list.child(hint("Nobody yet. Let people nearby see you, or invite someone."));
                }
                list = list.children(friends.iter().enumerate().map(|(i, p)| self.person(i, p, &ui, cx)));
                let mut near = div().flex().flex_col().child(ui.heading("People nearby"));
                if strangers.is_empty() {
                    near = near
                        .child(hint("Nobody shows up. Your friend has to switch on that people nearby can see them."));
                }
                let first = friends.len();
                near = near.children(strangers.iter().enumerate().map(|(i, p)| self.person(first + i, p, &ui, cx)));
                body = body.child(self.me(share, &ui, cx)).child(list).child(near).child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(ui.heading("Friends elsewhere"))
                        .child(self.far(share, &ui, cx)),
                );
            }
        }
        let ids: Vec<Id> = friends.iter().map(|p| p.id).collect();
        let on = share.is_some();
        div()
            .track_focus(&self.focus)
            .relative()
            .flex()
            .flex_col()
            .w(ui.px(560.))
            .on_key_down(cx.listener(move |this, e: &KeyDownEvent, window, cx| {
                if this.items.is_empty() || !this.focus.is_focused(window) {
                    return;
                }
                match &e.keystroke.key[..] {
                    "down" => this.chosen = (this.chosen + 1).min(ids.len().saturating_sub(1)),
                    "up" => this.chosen = this.chosen.saturating_sub(1),
                    "enter" => match ids.get(this.chosen) {
                        Some(id) => return this.choose(*id, window, cx),
                        None => return,
                    },
                    _ => return,
                }
                cx.notify();
            }))
            .child(head(Icon::people, title, "", &ui))
            .child(div().relative().child(body).child(scrollbar("people-scroll", &self.scroll, &ui)))
            .children(self.problem.clone().map(|why| {
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_4()
                    .pb_2()
                    .text_color(ui.danger)
                    .child(icon(Icon::warning, ui.px(16.), ui.danger))
                    .child(div().flex_1().child(why))
            }))
            .children(on.then(|| {
                foot(&ui)
                    .child(div().flex_1())
                    .child(
                        button("turn-off", "Turn off sharing", Look::Plain, &ui)
                            .seen("turn-off")
                            .on_click(|_, _, cx| change_settings(|s| s.sharing.enabled = false, cx)),
                    )
                    .child(button("done", "Done", Look::Main, &ui).on_click(|_, window, cx| sheet::close(window, cx)))
            }))
    }
}

//! Sets up a relay server on one of the person's own servers: a form, and then what is being done.

use crate::commands::{Cancel, OpenPage, SharingSettings};
use crate::folder::plain;
use crate::icons::{Icon, icon};
use crate::input::{Input, InputEvent};
use crate::sheet::{self, choice, labelled};
use crate::state::{Tone, off, toast, yonder};
use crate::style::ui;
use crate::widgets::{Look, Seen, button, field, running, segments};
use futures::StreamExt;
use gpui::{prelude::*, *};
use yonder_core::Source;
use yonder_core::relay::{self, Certificate, Plan, SECOND_PORT};

/// How to do it by hand, and what has to be right around it
pub const GUIDE: &str = concat!(env!("CARGO_PKG_REPOSITORY"), "/blob/main/docs/sharing.md#a-relay-server-of-your-own");

const LIMITS: [(Option<u32>, &str); 5] = [
    (Some(1_000_000), "1 MB/s"),
    (Some(2_000_000), "2 MB/s"),
    (Some(5_000_000), "5 MB/s"),
    (Some(20_000_000), "20 MB/s"),
    (None, "No limit"),
];

pub struct SetUp {
    server: Entity<Input>,
    name: Entity<Input>,
    port: Entity<Input>,
    password: Entity<Input>,
    certificate: Certificate,
    limit: Option<u32>,
    firewall: bool,
    /// Whether to show what the administrator will run
    script: bool,
    /// There is a relay on that server already, and the person agreed to replace it.
    replace: Option<bool>,
    problem: Option<String>,
    doing: Option<String>,
    _events: Vec<Subscription>,
}

impl Focusable for SetUp {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.server.focus_handle(cx)
    }
}

/// The computer that Yonder runs on can be the server too, if it runs Linux.
const HERE: &str = "this computer";

/// Closes the form, and shows the settings again that it was opened from.
fn back(window: &mut Window, cx: &mut App) {
    sheet::close(window, cx);
    window.defer(cx, |window, cx| window.dispatch_action(Box::new(SharingSettings), cx));
}

impl SetUp {
    pub fn open(window: &mut Window, cx: &mut App) {
        let this = cx.new(|cx| Self::new(window, cx));
        sheet::open(this, true, window, cx);
    }

    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut events = Vec::new();
        let mut input = |label: &'static str, hint: &'static str, text: &str, cx: &mut Context<Self>| {
            let input = cx.new(|cx| Input::new(label, hint, window, cx));
            input.update(cx, |i, cx| i.set_text(text, cx));
            events.push(cx.subscribe_in(&input, window, |this: &mut Self, _, event, window, cx| match event {
                InputEvent::Submitted => this.start(window, cx),
                InputEvent::Changed => {
                    (this.replace, this.problem) = (None, None);
                    cx.notify();
                }
                InputEvent::Left => {}
            }));
            input
        };
        Self {
            server: input("Server", "A name from your SSH configuration, or user@address", "", cx),
            name: input("Name", "relay.example.org", "", cx),
            port: input("Port", "443", "443", cx),
            password: input("Password", "Yonder makes one up", "", cx),
            certificate: Certificate::LetsEncrypt,
            limit: Some(5_000_000),
            firewall: true,
            script: false,
            replace: None,
            problem: None,
            doing: None,
            _events: events,
        }
    }

    fn plan(&self, cx: &App) -> Result<(Source, Plan), String> {
        let text = |input: &Entity<Input>| input.read(cx).text().trim().to_string();
        let server = text(&self.server);
        let source = match server.as_str() {
            "" => return Err("Which server is it?".into()),
            HERE if cfg!(target_os = "linux") => Source::LOCAL,
            name if yonder_core::place::valid_host(name) => Source::ssh(name),
            _ => return Err("That isn't a server's name".into()),
        };
        let password = match text(&self.password) {
            word if word.is_empty() => relay::password().map_err(|e| plain(&e))?,
            word => word,
        };
        let plan = Plan {
            name: text(&self.name).to_lowercase(),
            port: text(&self.port).parse().map_err(|_| "The port is a number, such as 443")?,
            certificate: self.certificate,
            limit: self.limit,
            firewall: self.firewall,
            password,
        };
        plan.check().map_err(|e| plain(&e))?;
        Ok((source, plan))
    }

    fn start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.doing.is_some() {
            return;
        }
        self.problem = None;
        let (source, plan) = match self.plan(cx) {
            Ok(all) => all,
            Err(why) => {
                self.problem = Some(why);
                return cx.notify();
            }
        };
        self.doing = Some(format!("Looking at {}", source.label()));
        let hub = yonder(cx).hub.clone();
        let replace = self.replace == Some(true);
        let (tell, mut news) = futures::channel::mpsc::unbounded::<String>();
        let (place, wish) = (source.clone(), plan.clone());
        // None says that there is a relay already.
        let work = off(move || -> Result<Option<()>, String> {
            hub.locks.check(&place).map_err(|e| plain(&e))?;
            let found = relay::look(&hub, &place, wish.port).map_err(|e| plain(&e))?;
            if let Some(problem) = found.problem {
                return Err(problem.into());
            }
            if let Some(port) = found.busy {
                return Err(format!("Something else on this server uses port {port} already"));
            }
            let program = relay::program(&found.processor)
                .ok_or("This copy of Yonder was built without the relay. “By hand” shows how to go on.")?;
            if found.there && !replace {
                return Ok(None);
            }
            relay::set_up(&hub, &place, &wish, &program, &|text| _ = tell.unbounded_send(text.into()))
                .map_err(|e| plain(&e))?;
            Ok(Some(()))
        });
        cx.spawn(async move |this, cx| {
            while let Some(text) = news.next().await {
                let told = this.update(cx, |this, cx| {
                    this.doing = Some(text);
                    cx.notify();
                });
                if told.is_err() {
                    break;
                }
            }
        })
        .detach();
        cx.spawn_in(window, async move |this, cx| {
            let result = work.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.doing = None;
                match result {
                    Err(why) => this.problem = Some(why),
                    Ok(None) => this.replace = Some(false),
                    Ok(Some(())) => {
                        this.password.update(cx, |i, _| _ = i.take_secret());
                        toast(Tone::Good, format!("The relay runs on {}", source.label()), None, cx);
                        back(window, cx);
                        cx.defer(move |cx| crate::sharing::use_own_server(plan.address(), &plan.password, cx));
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}

impl Render for SetUp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let ui = ui(cx);
        let this = cx.entity();
        let input = |input: &Entity<Input>| {
            field(&ui, input.focus_handle(cx).is_focused(window)).h(ui.px(30.)).child(input.clone())
        };
        let small = |text: String| div().text_size(ui.small()).text_color(ui.muted).child(text);
        let mut hosts: Vec<String> = yonder(cx).hosts.iter().take(10).map(|h| h.name.clone()).collect();
        if cfg!(target_os = "linux") {
            hosts.push(HERE.into());
        }
        let now = self.server.read(cx).text().trim().to_string();
        let hosts = hosts.into_iter().enumerate().map(|(at, name)| {
            let pick = name.clone();
            choice(("relay-host", at), name.clone(), name == now, &ui).on_click(cx.listener(move |this, _, _, cx| {
                this.server.update(cx, |i, cx| i.set_text(&pick, cx));
                this.replace = None;
                cx.notify();
            }))
        });
        let hosts: Vec<_> = hosts.collect();
        let certificate = segments(
            "relay-certificate",
            self.certificate,
            &[(Certificate::LetsEncrypt, "From Let's Encrypt"), (Certificate::Own, "Mine, already there")],
            &ui,
            {
                let this = this.clone();
                move |certificate, _, cx| {
                    this.update(cx, |this, cx| {
                        this.certificate = certificate;
                        cx.notify();
                    })
                }
            },
        );
        let limit = segments("relay-limit", self.limit, &LIMITS, &ui, move |limit, _, cx| {
            this.update(cx, |this, cx| {
                this.limit = limit;
                cx.notify();
            })
        });
        let about = match self.certificate {
            Certificate::LetsEncrypt => format!(
                "The name has to lead to this server already, and TCP 443 and UDP {SECOND_PORT} have to be open, also at the company it stands at."
            ),
            Certificate::Own => format!(
                "Put default.crt and default.key into /var/lib/yonder-relay first. The port with TCP and UDP {SECOND_PORT} have to be open, also at the company the server stands at."
            ),
        };
        let script = self.script.then(|| {
            // Without the password, which isn't in it anyway
            let text = self.plan(cx).map_or_else(|why| why, |(_, plan)| plan.script("/tmp/…"));
            div()
                .id("relay-script")
                .h(ui.px(180.))
                .overflow_scroll()
                .p_2()
                .rounded(ui.inner())
                .bg(ui.muted.opacity(0.1))
                .font_family(ui.mono.clone())
                .text_size(ui.small())
                .whitespace_nowrap()
                .children(text.lines().map(|l| div().child(if l.is_empty() { " ".into() } else { l.to_string() })))
        });
        let busy = self.doing.is_some();
        let main = match (busy, self.replace) {
            (true, _) => "Working…",
            (_, Some(_)) => "Replace it",
            _ => "Set it up",
        };
        const W: f32 = 100.;
        div()
            .id("relay-set-up")
            .key_context("Sheet")
            .role(Role::Dialog)
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| {
                _ = sheet::tab(&[&this.server, &this.name, &this.port, &this.password], e, window, cx)
            }))
            .flex()
            .flex_col()
            .w(ui.px(620.))
            .on_action(cx.listener(|_, _: &Cancel, window, cx| back(window, cx)))
            .child(sheet::head(Icon::server, "A relay server of your own", "", &ui))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .p_4()
                    .child(small(
                        "Yonder puts the program iroh-relay on a server with Linux, writes its settings, and has the server run it, also after a restart. It needs administrator rights there for that, and asks you for the password if the server does.".into(),
                    ))
                    .child(labelled("Server", W, input(&self.server).seen("relay-server"), &ui))
                    .when(!hosts.is_empty(), |d| {
                        d.child(labelled("", W, div().flex().flex_wrap().gap_1().children(hosts), &ui))
                    })
                    .child(labelled("Its name", W, input(&self.name).seen("relay-name"), &ui))
                    .child(labelled("Certificate", W, div().flex().child(certificate), &ui))
                    .when(self.certificate == Certificate::Own, |d| {
                        d.child(labelled("Port", W, input(&self.port).w(ui.px(90.)), &ui))
                    })
                    .child(labelled("", W, small(about), &ui))
                    .child(labelled("Each person", W, div().flex().child(limit), &ui))
                    .child(labelled("Password", W, input(&self.password), &ui))
                    .child(labelled(
                        "",
                        W,
                        div()
                            .flex()
                            .gap_1()
                            .child(choice("relay-firewall", "Open the ports in the server's firewall", self.firewall, &ui)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.firewall = !this.firewall;
                                    cx.notify();
                                })))
                            .child(choice("relay-show", "Show what will be run", self.script, &ui).seen("relay-show").on_click(
                                cx.listener(|this, _, _, cx| {
                                    this.script = !this.script;
                                    cx.notify();
                                }),
                            )),
                        &ui,
                    ))
                    .children(script),
            )
            .child(
                sheet::foot(&ui)
                    .relative()
                    .when(busy, |d| {
                        d.child(div().absolute().top_0().left_0().w_full().h(px(2.)).child(running(
                            ui.accent,
                            "relay-busy",
                            &ui,
                        )))
                    })
                    .child(match (&self.doing, &self.problem, self.replace) {
                        (Some(doing), ..) => div().flex_1().min_w_0().truncate().child(doing.clone()),
                        (_, Some(problem), _) => div()
                            .flex()
                            .flex_1()
                            .min_w_0()
                            .gap_2()
                            .child(icon(Icon::warning, ui.px(15.), ui.danger))
                            .child(div().flex_1().min_w_0().text_color(ui.danger).child(problem.clone())),
                        (_, _, Some(_)) => div().flex_1().min_w_0().child(
                            "There is a relay on this server already. Its settings and its password would be replaced, and open invitations with the old one stop working.",
                        ),
                        _ => div().flex_1(),
                    })
                    .child(button("relay-guide", "By hand", Look::Plain, &ui).on_click(|_, window, cx| {
                        window.dispatch_action(Box::new(OpenPage(GUIDE.into())), cx)
                    }))
                    .child(button("relay-start", main, Look::Main, &ui).seen("relay-start").when(!busy, |d| {
                        d.on_click(cx.listener(|this, _, window, cx| {
                            this.replace = this.replace.map(|_| true);
                            this.start(window, cx)
                        }))
                    })),
            )
    }
}

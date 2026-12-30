//! Storage accounts, such as Amazon S3 and Cloudflare R2. Their keys are kept by the system, or by the tools that made
//! `~/.aws/credentials`, and never in Yonder's settings.

use crate::commands::Cancel;
use crate::folder::plain;
use crate::icons::{Icon, icon};
use crate::input::{Input, InputEvent};
use crate::sheet::{self, choice, is_apart, labelled};
use crate::shell::Shell;
use crate::state::{Tone, change_settings, off, toast, yonder};
use crate::style::ui;
use crate::widgets::{Look, button, field, segments};
use gpui::{prelude::*, *};
use std::cell::RefCell;
use std::collections::HashMap;
use std::io;
use yonder_core::config::Storage;
use yonder_core::s3::{Key, S3};
use yonder_core::{Location, Source};
use zeroize::Zeroizing;

thread_local! {
    /// Where keys go while Yonder runs apart from the real system, as in tests
    static APART: RefCell<HashMap<String, (String, Zeroizing<String>)>> = RefCell::default();
}

fn address(name: &str) -> String {
    format!("yonder-storage:{name}")
}

/// Gets a key from the system and hands it to the thread that waits for it.
pub fn read_key(name: &str, answer: crossbeam_channel::Sender<io::Result<Key>>, cx: &mut App) {
    let none =
        || io::Error::new(io::ErrorKind::PermissionDenied, "The system has no key for this storage. Add it again.");
    let made = |id: String, secret: Zeroizing<String>| Key { id, secret, token: None };
    if is_apart() {
        let found = APART.with_borrow(|keys| keys.get(name).cloned());
        let _ = answer.send(found.map(|(id, secret)| made(id, secret)).ok_or_else(none));
        return;
    }
    let read = cx.read_credentials(&address(name));
    cx.spawn(async move |_| {
        let key = match read.await {
            Ok(Some((id, secret))) => match String::from_utf8(secret) {
                Ok(secret) => Ok(made(id, Zeroizing::new(secret))),
                Err(_) => Err(none()),
            },
            Ok(None) => Err(none()),
            Err(e) => Err(io::Error::other(format!("The system didn't give out the key: {e}"))),
        };
        let _ = answer.send(key);
    })
    .detach();
}

fn write_key(name: &str, key: &Key, cx: &mut App) -> Task<Result<()>> {
    if is_apart() {
        APART.with_borrow_mut(|keys| keys.insert(name.to_string(), (key.id.clone(), key.secret.clone())));
        return Task::ready(Ok(()));
    }
    cx.write_credentials(&address(name), &key.id, key.secret.as_bytes())
}

/// Forgets an account and its key. What is stored there stays.
pub fn remove(name: &str, cx: &mut App) {
    let own_key = yonder(cx).settings.storage.iter().any(|s| s.name == name && s.profile.is_none());
    let source = Source::s3(name);
    change_settings(
        |s| {
            s.storage.retain(|s| s.name != name);
            s.read_only.retain(|p| !p.source.same_machine(&source));
        },
        cx,
    );
    if own_key {
        APART.with_borrow_mut(|keys| keys.remove(name));
        if !is_apart() {
            cx.delete_credentials(&address(name)).detach();
        }
    }
    toast(Tone::Good, format!("Removed {name} from Yonder. Its files are still there."), None, cx);
}

#[derive(Clone, Copy, PartialEq)]
enum Service {
    Amazon,
    R2,
    Other,
}

/// The form for a new account
pub struct NewStorage {
    service: Service,
    profiles: Vec<String>,
    profile: Option<String>,
    name: Entity<Input>,
    account: Entity<Input>,
    endpoint: Entity<Input>,
    region: Entity<Input>,
    bucket: Entity<Input>,
    id: Entity<Input>,
    secret: Entity<Input>,
    problem: Option<String>,
    trying: bool,
    _events: Vec<Subscription>,
}

impl Focusable for NewStorage {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.name.focus_handle(cx)
    }
}

impl NewStorage {
    pub fn open(window: &mut Window, cx: &mut App) {
        let this = cx.new(|cx| Self::new(window, cx));
        sheet::open(this, true, window, cx);
    }

    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut events = Vec::new();
        let mut input = |label: &'static str, hint: &'static str, secret: bool, cx: &mut Context<Self>| {
            let input = cx.new(|cx| {
                let input = Input::new(label, hint, window, cx);
                if secret { input.secret() } else { input }
            });
            events.push(cx.subscribe_in(&input, window, |this: &mut Self, _, event, window, cx| {
                if *event == InputEvent::Submitted {
                    this.connect(window, cx);
                }
            }));
            input
        };
        Self {
            service: Service::Amazon,
            profiles: yonder_core::s3::profiles(),
            profile: None,
            name: input("Name", "As shown in Yonder, such as backups", false, cx),
            account: input("Account ID", "From the R2 page of the dashboard", false, cx),
            endpoint: input("Address", "https://…", false, cx),
            region: input("Region", "us-east-1", false, cx),
            bucket: input("Bucket", "Only if the key is for one bucket", false, cx),
            id: input("Access key ID", "Access key ID", false, cx),
            secret: input("Secret access key", "Secret access key", true, cx),
            problem: None,
            trying: false,
            _events: events,
        }
    }

    fn storage(&self, cx: &App) -> Result<Storage, &'static str> {
        let text = |input: &Entity<Input>| input.read(cx).text().trim().to_string();
        let name = text(&self.name);
        if name.is_empty() {
            return Err("Give it a name first");
        }
        if !yonder_core::place::valid_host(&name) {
            return Err("The name can have letters, digits, dots and dashes");
        }
        if yonder(cx).settings.storage.iter().any(|s| s.name == name) {
            return Err("There is one with this name already");
        }
        let account = text(&self.account);
        let (endpoint, region) = match self.service {
            Service::Amazon => (None, text(&self.region)),
            Service::R2 if account.is_empty() || !account.chars().all(|c| c.is_ascii_alphanumeric()) => {
                return Err("The account ID is missing. It's a long row of letters and digits.");
            }
            Service::R2 => (Some(format!("https://{account}.r2.cloudflarestorage.com")), "auto".into()),
            Service::Other => (Some(text(&self.endpoint)).filter(|e| !e.is_empty()), text(&self.region)),
        };
        if self.service == Service::Other && endpoint.is_none() {
            return Err("The address is missing");
        }
        let bucket = Some(text(&self.bucket)).filter(|b| !b.is_empty());
        Ok(Storage { name, endpoint, region, bucket, profile: self.profile.clone() })
    }

    /// Tries it before anything is saved.
    fn connect(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.trying {
            return;
        }
        let storage = match self.storage(cx) {
            Ok(storage) => storage,
            Err(why) => {
                self.problem = Some(why.into());
                return cx.notify();
            }
        };
        let id = self.id.read(cx).text().trim().to_string();
        let secret = Zeroizing::new(self.secret.read(cx).text().trim().to_string());
        if storage.profile.is_none() && (id.is_empty() || secret.is_empty()) {
            self.problem = Some("Both parts of the key are needed".into());
            return cx.notify();
        }
        let entered = Key { id, secret, token: None };
        self.trying = true;
        self.problem = None;
        let (tried, key) =
            (storage.clone(), Key { id: entered.id.clone(), secret: entered.secret.clone(), token: None });
        let work = off(move || {
            let key = match &tried.profile {
                Some(profile) => yonder_core::s3::key_of_profile(profile)?,
                None => key,
            };
            S3::connect(&tried, key).map(|_| ())
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = work.await;
            let kept = match (&result, &storage.profile) {
                (Ok(()), None) => {
                    let Ok(write) = this.update(cx, |_, cx| write_key(&storage.name, &entered, cx)) else { return };
                    write.await.map_err(|e| format!("The system didn't take the key: {e}"))
                }
                (Ok(()), Some(_)) => Ok(()),
                (Err(e), _) => Err(plain(e)),
            };
            let _ = this.update_in(cx, |this, window, cx| {
                this.trying = false;
                match kept {
                    Err(why) => this.problem = Some(why),
                    Ok(()) => {
                        this.secret.update(cx, |i, _| _ = i.take_secret());
                        let place = Location::new(Source::s3(&storage.name), "/");
                        toast(Tone::Good, format!("Added {}. It's in the sidebar.", storage.name), None, cx);
                        change_settings(|s| s.storage.push(storage), cx);
                        sheet::close(window, cx);
                        window.defer(cx, move |window, cx| Shell::go(place, false, window, cx));
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}

impl Render for NewStorage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let ui = ui(cx);
        let this = cx.entity();
        let input = |input: &Entity<Input>| {
            field(&ui, input.focus_handle(cx).is_focused(window)).h(ui.px(30.)).child(input.clone())
        };
        let service = segments(
            "service",
            self.service,
            &[(Service::Amazon, "Amazon S3"), (Service::R2, "Cloudflare R2"), (Service::Other, "Another one")],
            &ui,
            {
                let this = this.clone();
                move |service, _, cx| {
                    this.update(cx, |this, cx| {
                        this.service = service;
                        cx.notify();
                    })
                }
            },
        );
        let own = self.profile.is_none();
        let mut keys: Vec<AnyElement> = vec![
            choice("own-key", "A key I enter here", own, &ui)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.profile = None;
                    cx.notify();
                }))
                .into_any_element(),
        ];
        for (at, name) in self.profiles.iter().take(12).enumerate() {
            let on = self.profile.as_ref() == Some(name);
            let pick = name.clone();
            keys.push(
                choice(("profile", at), format!("Profile {name}"), on, &ui)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.profile = Some(pick.clone());
                        cx.notify();
                    }))
                    .into_any_element(),
            );
        }
        let kept = if own {
            "The key is kept by the system, in its key store. It never goes into Yonder's settings."
        } else {
            "The key is read from ~/.aws/credentials each time, and isn't copied."
        };
        const W: f32 = 110.;
        div()
            .id("new-storage")
            .key_context("Sheet")
            .role(Role::Dialog)
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| {
                let mut fields = vec![&this.name];
                match this.service {
                    Service::R2 => fields.push(&this.account),
                    Service::Other => fields.extend([&this.endpoint, &this.region]),
                    Service::Amazon => fields.push(&this.region),
                }
                fields.push(&this.bucket);
                if this.profile.is_none() {
                    fields.extend([&this.id, &this.secret]);
                }
                _ = sheet::tab(&fields, e, window, cx)
            }))
            .flex()
            .flex_col()
            .w(ui.px(560.))
            .on_action(cx.listener(|_, _: &Cancel, window, cx| sheet::close(window, cx)))
            .child(sheet::head(Icon::bucket, "Add a storage", "", &ui))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .p_4()
                    .child(div().flex().child(service))
                    .child(labelled("Name", W, input(&self.name), &ui))
                    .when(self.service == Service::R2, |d| {
                        d.child(labelled("Account ID", W, input(&self.account), &ui))
                    })
                    .when(self.service == Service::Other, |d| {
                        d.child(labelled("Address", W, input(&self.endpoint), &ui))
                    })
                    .when(self.service != Service::R2, |d| d.child(labelled("Region", W, input(&self.region), &ui)))
                    .child(labelled("Bucket", W, input(&self.bucket), &ui))
                    .child(labelled("Key", W, div().flex().flex_wrap().gap_1().children(keys), &ui))
                    .when(own, |d| {
                        d.child(labelled("ID", W, input(&self.id), &ui)).child(labelled(
                            "Secret",
                            W,
                            input(&self.secret),
                            &ui,
                        ))
                    })
                    .child(div().text_size(ui.small()).text_color(ui.muted).child(kept)),
            )
            .child(
                sheet::foot(&ui)
                    .child(match &self.problem {
                        Some(problem) => div()
                            .flex()
                            .flex_1()
                            .min_w_0()
                            .gap_2()
                            .child(icon(Icon::warning, ui.px(15.), ui.danger))
                            .child(div().flex_1().min_w_0().text_color(ui.danger).child(problem.clone())),
                        None => div().flex_1(),
                    })
                    .child(
                        button("cancel", "Cancel", Look::Plain, &ui).on_click(|_, window, cx| sheet::close(window, cx)),
                    )
                    .child(
                        button("connect", if self.trying { "Trying…" } else { "Connect" }, Look::Main, &ui)
                            .on_click(cx.listener(|this, _, window, cx| this.connect(window, cx))),
                    ),
            )
    }
}

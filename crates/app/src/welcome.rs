//! Two things that need the person's word: access to all files on a Mac, and asking GitHub for new versions.

use crate::commands::{self, Cancel, OpenPage};
use crate::folder::plain;
use crate::icons::{Icon, icon};
use crate::sheet::{self, is_apart};
use crate::state::{Tone, change_settings, change_state, off, toast, toast_with, yonder};
use crate::style::ui;
use crate::widgets::{Look, button, switch};
use gpui::{prelude::*, *};
use std::time::Duration;
use yonder_core::{text, update};

const DAY: i64 = 24 * 60 * 60;

/// Whether the Mac lets Yonder see everything. None if there is no such question here.
pub fn has_access() -> Option<bool> {
    if !cfg!(target_os = "macos") || is_apart() {
        return None;
    }
    // Only those with full access may open this file. Trying also puts Yonder on the list in System Settings. Nothing is
    // read from it.
    let file = dirs::home_dir()?.join("Library/Application Support/com.apple.TCC/TCC.db");
    match std::fs::File::open(file) {
        Ok(_) => Some(true),
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => Some(false),
        Err(_) => None,
    }
}

/// Once, when Yonder starts for the first time
pub fn greet(window: &mut Window, cx: &mut App) {
    let Some(access) = has_access() else { return };
    let state = yonder(cx).state.clone();
    if !state.welcomed {
        change_state(|s| s.welcomed = true, cx);
        if !access {
            open(window, cx);
        }
    } else if state.had_disk_access && !access {
        toast_with(
            Tone::Plain,
            "Your Mac no longer lets Yonder see all files",
            Some("It forgets that with each new version of Yonder, because Yonder isn't signed by Apple.".into()),
            Some(("Allow it again".into(), Box::new(commands::Welcome))),
            cx,
        );
    }
    if state.had_disk_access != access {
        change_state(|s| s.had_disk_access = access, cx);
    }
}

/// Asks GitHub for a newer version. `loud` also tells when there is none.
pub fn look_for_updates(loud: bool, cx: &mut App) {
    let mine = env!("CARGO_PKG_VERSION");
    let work = off(move || update::look(mine));
    cx.spawn(async move |cx| {
        let found = work.await;
        cx.update(|cx| {
            change_state(|s| s.looked_for_updates = text::now(), cx);
            match found {
                Ok(Some(release)) if loud || yonder(cx).state.told_about != release.version => {
                    change_state(|s| s.told_about = release.version.clone(), cx);
                    let page: Box<dyn Action> = Box::new(OpenPage(release.page.into()));
                    let text = format!("Yonder {} is there", release.version);
                    toast_with(
                        Tone::Good,
                        text,
                        Some(format!("You have {mine}.").into()),
                        Some(("See what's new".into(), page)),
                        cx,
                    );
                }
                Ok(None) if loud => toast(Tone::Good, format!("{mine} is the newest version"), None, cx),
                Err(e) if loud => toast(Tone::Bad, format!("GitHub didn't answer: {}", plain(&e)), None, cx),
                _ => {}
            }
        });
    })
    .detach();
}

/// Once a day, if that is switched on
pub fn keep_looking(cx: &mut App) {
    cx.spawn(async move |cx| {
        loop {
            cx.background_executor().timer(Duration::from_secs(20)).await;
            cx.update(|cx| {
                let y = yonder(cx);
                if y.settings.look_for_updates && text::now() - y.state.looked_for_updates > DAY {
                    look_for_updates(false, cx);
                }
            });
            cx.background_executor().timer(Duration::from_secs(3600)).await;
        }
    })
    .detach();
}

pub struct Welcome {
    access: Option<bool>,
    focus: FocusHandle,
    _looking: Task<()>,
}

impl Focusable for Welcome {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

pub fn open(window: &mut Window, cx: &mut App) {
    let view = cx.new(|cx: &mut Context<Welcome>| {
        // The switch is in another app, so look whether it was flipped.
        let looking = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let kept = this.update(cx, |this: &mut Welcome, cx| {
                    let now = has_access();
                    if now != this.access {
                        this.access = now;
                        cx.notify();
                    }
                });
                if kept.is_err() {
                    break;
                }
            }
        });
        Welcome { access: has_access(), focus: cx.focus_handle(), _looking: looking }
    });
    sheet::open(view, true, window, cx);
}

impl Render for Welcome {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let ui = ui(cx);
        let updates = yonder(cx).settings.look_for_updates;
        let mac = cfg!(target_os = "macos");
        let quiet = |text: &'static str| div().text_color(ui.muted).child(text);
        let step = |n: &'static str, text: &'static str| {
            div()
                .flex()
                .gap_3()
                .child(
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .justify_center()
                        .size(px(20.))
                        .rounded_full()
                        .bg(ui.accent.opacity(0.18))
                        .text_size(ui.small())
                        .child(n),
                )
                .child(div().flex_1().child(text))
        };
        let access = div()
            .flex()
            .flex_col()
            .gap_3()
            .child(div().text_size(ui.size * 1.15).font_weight(FontWeight::SEMIBOLD).child("Let Yonder see all your files?"))
            .child(quiet(
                "macOS hides some folders from every app and asks separately about your desktop, documents and downloads. \
                 With Full Disk Access you see everything and are asked nothing more. It's your choice: without it, \
                 everything else works the same.",
            ))
            .map(|d| match self.access {
                Some(true) => d.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(icon(Icon::check, px(17.), ui.success))
                        .child("Yonder may see all your files."),
                ),
                _ => d
                    .child(step("1", "Open the page in System Settings with the button below."))
                    .child(step("2", "Switch on Yonder. If it isn't in the list, add it with the + under the list."))
                    .child(step("3", "macOS offers to quit and reopen Yonder. Then it's done."))
                    .child(quiet(
                        "Yonder isn't signed by Apple, so macOS forgets this with each new version. Yonder tells you when \
                         that happens.",
                    )),
            });
        div()
            .id("welcome")
            .key_context("Sheet")
            .track_focus(&self.focus)
            .role(Role::Dialog)
            .aria_label("Access and new versions")
            .flex()
            .flex_col()
            .w(px(540.))
            .on_action(cx.listener(|_, _: &Cancel, window, cx| sheet::close(window, cx)))
            .child(sheet::head(Icon::shield, if mac { "Welcome to Yonder" } else { "New versions" }, "", &ui))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_4()
                    .p_5()
                    .when(mac, |d| d.child(access).child(div().h(px(1.)).bg(ui.border)))
                    .child(
                        div()
                            .id("updates-row")
                            .flex()
                            .items_center()
                            .gap_4()
                            .child(div().flex_1().child("Tell me about new versions").child(
                                div().text_size(ui.small()).text_color(ui.muted).child(
                                    "Asks GitHub once a day and sends nothing about you. Nothing installs by itself.",
                                ),
                            ))
                            .child(
                                switch("updates", updates, "Tell me about new versions", &ui)
                                    .on_click(move |_, _, cx| change_settings(|s| s.look_for_updates = !updates, cx)),
                            ),
                    ),
            )
            .child(
                sheet::foot(&ui)
                    .child(div().flex_1())
                    .child(
                        button("later", if self.access == Some(false) { "Not now" } else { "Close" }, Look::Plain, &ui)
                            .on_click(|_, window, cx| sheet::close(window, cx)),
                    )
                    .when(mac && self.access != Some(true), |d| {
                        d.child(button("open-settings", "Open System Settings", Look::Main, &ui).on_click(
                            |_, _, cx| {
                                cx.open_url("x-apple.systempreferences:com.apple.preference.security?Privacy_AllFiles")
                            },
                        ))
                    }),
            )
    }
}

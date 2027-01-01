//! What can be done with servers, containers and storages wherever they are listed: put them into groups, hide them, turn
//! them off, and the menus for that.

use crate::dialogs::Dialog;
use crate::icons::Icon;
use crate::menu::{self, Item};
use crate::shell::Shell;
use crate::state::{Tone, change_settings, toast, yonder};
use gpui::*;
use yonder_core::{Location, Source};

fn all(cx: &App) -> Vec<Source> {
    yonder(cx).far().into_iter().map(|f| f.place.source).collect()
}

/// Moves something into a group or out of them, in front of something else or to the end.
pub fn put(what: &Source, group: Option<&str>, before: Option<&Source>, cx: &mut App) {
    let all = all(cx);
    change_settings(|s| s.servers.put(what, group, before, &all), cx);
}

pub fn hide(source: &Source, on: bool, cx: &mut App) {
    change_settings(|s| s.servers.hide(source, on), cx);
}

pub fn turn_off(source: &Source, on: bool, cx: &mut App) {
    change_settings(|s| s.servers.turn_off(source, on), cx);
    let name = source.label();
    let text = match on {
        true => format!("{name} is turned off. Yonder doesn't connect to it any more."),
        false => format!("{name} is turned on again"),
    };
    toast(Tone::Good, text, None, cx);
}

/// Someone wants to go to a place that is turned off.
pub fn offer_to_turn_on(place: &Location, cx: &mut App) {
    let turn_on: Box<dyn Action> = Box::new(crate::commands::TurnOn(place.clone()));
    toast(Tone::Plain, format!("{} is turned off", place.source.label()), Some(("Turn on".into(), turn_on)), cx);
}

/// Asks for the name of a new group, and puts something into it if it is known what.
pub fn new_group(what: Option<Source>, window: &mut Window, cx: &mut App) {
    let save = move |name: String, _: &mut Window, cx: &mut App| {
        let name = name.trim().to_string();
        if name.is_empty() {
            return;
        }
        match &what {
            Some(what) => put(what, Some(&name), None, cx),
            None => change_settings(
                |s| {
                    if !s.servers.groups.iter().any(|g| g.name == name) {
                        s.servers.groups.push(yonder_core::servers::Group { name, servers: Vec::new() });
                    }
                },
                cx,
            ),
        }
    };
    ask("A new group of servers", "Make", "", save, window, cx);
}

fn ask(
    title: &'static str,
    yes: &'static str,
    now: &str,
    save: impl Fn(String, &mut Window, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) {
    let Some(shell) = Shell::of(window) else { return };
    let dialog = cx.new(|cx| Dialog::name(title, yes, now.to_string(), save, window, cx));
    shell.update(cx, |shell, cx| shell.show(dialog, window, cx));
}

/// The right click on a server, a container or a storage
pub fn menu_of(place: &Location, at: Point<Pixels>, cx: &App) -> Vec<Item> {
    let source = place.source.clone();
    let (hub, settings) = (&yonder(cx).hub, &yonder(cx).settings.servers);
    let (connected, locked) = (hub.is_open(&source), hub.locks.has(&source));
    let (hidden, off) = (settings.is_hidden(&source), settings.is_off(&source));
    let mut items = Vec::new();
    if !off {
        let tab = place.clone();
        items.push(Item::run("Open in a new tab", Icon::plus, move |window, cx| {
            Shell::go(tab.clone(), true, window, cx)
        }));
        if !source.is_storage() {
            let (top, root) = (Location::new(source.clone(), "/"), Location::new(source.with_root(true), "/"));
            let there = place.clone();
            items.push(Item::run("Open at the top, /", Icon::up, move |window, cx| {
                Shell::go(top.clone(), false, window, cx)
            }));
            items.push(Item::run("Open as administrator", Icon::shield, move |window, cx| {
                Shell::go(root.clone(), true, window, cx)
            }));
            items.push(Item::run("Open a terminal", Icon::terminal, move |_, cx| crate::system::terminal(&there, cx)));
        }
        if let Source::Docker { name, .. } = &source {
            let name = name.to_string();
            items.push(Item::run("Follow its log", Icon::log, move |window, cx| {
                crate::log_view::container(&name, window, cx)
            }));
        }
        items.push(Item::Line);
    }
    if !off && matches!(source, Source::Ssh { .. }) {
        let what = source.clone();
        items.push(Item::run("See what it does", Icon::gauge, move |window, cx| {
            Shell::look_at(what.clone(), window, cx)
        }));
        items.push(Item::Line);
    }
    let what = source.clone();
    items.push(Item::run("Put into a group…", Icon::folder, move |window, cx| {
        menu::open(at, groups_for(&what, cx), window, cx)
    }));
    let change = |name: &'static str, which, act: fn(&Source, bool, &mut App), on: bool| {
        let source = source.clone();
        Item::run(name, which, move |_, cx| act(&source, !on, cx))
    };
    items.push(match hidden {
        true => change("Show in the sidebar again", Icon::eye, hide, true),
        false => change("Hide in the sidebar", Icon::eye_off, hide, false),
    });
    items.push(change(if off { "Turn on" } else { "Turn off" }, Icon::power, turn_off, off));
    items.push(change("Read-only", Icon::lock, crate::sidebar::set_read_only, locked).ticked(locked));
    if connected {
        let source = source.clone();
        items.push(Item::run("Disconnect", Icon::eject, move |_, cx| {
            yonder(cx).hub.close(&source);
            cx.refresh_windows();
        }));
    }
    if let Source::S3 { account } = &source {
        let account = account.to_string();
        let remove = move |_: &mut Window, cx: &mut App| crate::accounts::remove(&account, cx);
        items.push(Item::run("Remove this storage", Icon::close, remove).danger());
    }
    items
}

/// The groups that something can go into
pub fn groups_for(what: &Source, cx: &App) -> Vec<Item> {
    let settings = &yonder(cx).settings.servers;
    let now = settings.group_of(what).map(str::to_string);
    let mut items: Vec<Item> = Vec::new();
    for group in &settings.groups {
        let (name, what) = (group.name.clone(), what.clone());
        let on = now.as_deref() == Some(&*name);
        items.push(Item::run(name.clone(), Icon::folder, move |_, cx| put(&what, Some(&name), None, cx)).ticked(on));
    }
    if !items.is_empty() {
        items.push(Item::Line);
    }
    if now.is_some() {
        let what = what.clone();
        items.push(Item::run("Out of its group", Icon::close, move |_, cx| put(&what, None, None, cx)));
    }
    let what = what.clone();
    items.push(Item::run("New group…", Icon::plus, move |window, cx| new_group(Some(what.clone()), window, cx)));
    items
}

/// The right click on a group's name
pub fn menu_of_group(name: &str) -> Vec<Item> {
    let shift = |title: &'static str, which, by: isize| {
        let name = name.to_string();
        Item::run(title, which, move |_, cx| change_settings(|s| s.servers.shift_group(&name, by), cx))
    };
    let (old, gone) = (name.to_string(), name.to_string());
    vec![
        Item::run("Rename", Icon::pencil, move |window, cx| {
            let name = old.clone();
            let save = move |new: String, _: &mut Window, cx: &mut App| {
                let mut fits = true;
                change_settings(|s| fits = s.servers.rename(&name, &new), cx);
                if !fits {
                    toast(Tone::Bad, "There is a group of that name already", None, cx);
                }
            };
            ask("Rename this group", "Rename", &old, save, window, cx)
        }),
        shift("Move up", Icon::up, -1),
        shift("Move down", Icon::down, 1),
        Item::Line,
        Item::run("Remove the group, and keep its servers", Icon::close, move |_, cx| {
            change_settings(|s| s.servers.remove_group(&gone), cx)
        }),
    ]
}

/// What the list of servers can hold
pub fn menu_of_all(cx: &App) -> Vec<Item> {
    let settings = &yonder(cx).settings;
    let (ssh, docker) = (settings.ssh.enabled, settings.docker.enabled);
    let mut items = vec![
        Item::run("Show SSH servers", Icon::server, move |_, cx| change_settings(|s| s.ssh.enabled = !ssh, cx))
            .ticked(ssh),
        Item::run("Show Docker containers", Icon::container, move |_, cx| {
            change_settings(|s| s.docker.enabled = !docker, cx)
        })
        .ticked(docker),
        Item::Line,
        Item::run("New group…", Icon::folder, |window, cx| new_group(None, window, cx)),
    ];
    if !settings.servers.hidden.is_empty() {
        items.push(Item::run("Show all hidden ones again", Icon::eye, |_, cx| {
            change_settings(|s| s.servers.hidden.clear(), cx)
        }));
    }
    items.push(Item::command("add_storage", Icon::bucket));
    items
}

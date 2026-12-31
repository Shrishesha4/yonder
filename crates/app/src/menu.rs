//! Menus that open where the pointer is.

use crate::commands::{self, *};
use crate::folder::Folder;
use crate::icons::{Icon, icon};
use crate::look::{Way, way};
use crate::shell::Shell;
use crate::state::{set_tag, yonder};
use crate::style::ui;
use crate::system;
use crate::widgets::{key, keys_of, tip};
use gpui::{prelude::*, *};
use std::rc::Rc;
use yonder_core::archive::is_archive;
use yonder_core::config::Layout;
use yonder_core::sort::SortKey;
use yonder_core::tags::Colour;
use yonder_core::{Entry, Location, Source};

type Run = Rc<dyn Fn(&mut Window, &mut App)>;

#[derive(Clone)]
pub enum Item {
    Line,
    /// The seven colours to give to files, and which of them all have now
    Colours(Vec<Location>, Option<Colour>),
    Do {
        name: SharedString,
        icon: Icon,
        color: Option<Hsla>,
        keys: Option<&'static str>,
        on: bool,
        danger: bool,
        run: Run,
    },
}

impl Item {
    pub fn run(name: impl Into<SharedString>, icon: Icon, run: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        Item::Do { name: name.into(), icon, color: None, keys: None, on: false, danger: false, run: Rc::new(run) }
    }

    /// One of the commands, with its own name and keys.
    pub fn command(name: &'static str, icon: Icon) -> Self {
        let command = commands::find(name).expect("a command");
        let run = move |window: &mut Window, cx: &mut App| window.dispatch_action((command.build)(), cx);
        let (name, keys) = (command.title.into(), Some(name));
        Item::Do { name, icon, color: None, keys, on: false, danger: false, run: Rc::new(run) }
    }

    pub fn colored(mut self, with: Hsla) -> Self {
        if let Item::Do { color, .. } = &mut self {
            *color = Some(with);
        }
        self
    }

    pub fn ticked(mut self, ticked: bool) -> Self {
        if let Item::Do { on, .. } = &mut self {
            *on = ticked;
        }
        self
    }

    pub fn danger(mut self) -> Self {
        if let Item::Do { danger, .. } = &mut self {
            *danger = true;
        }
        self
    }
}

pub struct Menu {
    items: Vec<Item>,
    at: Point<Pixels>,
    marked: Option<usize>,
    focus: FocusHandle,
    before: Option<FocusHandle>,
}

pub fn open(at: Point<Pixels>, items: Vec<Item>, window: &mut Window, cx: &mut App) {
    let Some(shell) = Shell::of(window) else { return };
    window.defer(cx, move |window, cx| {
        let before = window.focused(cx);
        let menu = cx.new(|cx| Menu { items, at, marked: None, focus: cx.focus_handle(), before });
        window.focus(&menu.read(cx).focus.clone(), cx);
        shell.update(cx, |shell, cx| {
            shell.menu = Some(menu);
            cx.notify();
        });
    });
}

impl Menu {
    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(before) = self.before.take() {
            window.focus(&before, cx);
        }
        if let Some(shell) = Shell::of(window) {
            cx.defer(move |cx| {
                shell.update(cx, |shell, cx| {
                    shell.menu = None;
                    cx.notify();
                })
            });
        }
    }

    fn choose(&mut self, at: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Item::Do { run, .. }) = self.items.get(at).cloned() else { return };
        self.close(window, cx);
        // Once the menu is gone, so that the command reaches what was in front before.
        window.defer(cx, move |window, cx| run(window, cx));
    }

    fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        let n = self.items.len() as isize;
        let mut at = self.marked.map_or(if by > 0 { -1 } else { n }, |m| m as isize);
        for _ in 0..n {
            at = (at + by).rem_euclid(n);
            if matches!(self.items[at as usize], Item::Do { .. }) {
                break;
            }
        }
        self.marked = Some(at as usize);
        cx.notify();
    }
}

impl Render for Menu {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let ui = ui(cx);
        let rows: Vec<AnyElement> = self
            .items
            .iter()
            .enumerate()
            .map(|(at, item)| match item {
                Item::Line => div().h(px(1.)).my_1().mx_2().bg(ui.border).into_any_element(),
                Item::Colours(places, now) => {
                    let dots = Colour::ALL.iter().map(|&colour| {
                        let (on, places) = (*now == Some(colour), places.clone());
                        div()
                            .id(("colour", colour as usize))
                            .role(Role::MenuItem)
                            .aria_label(colour.label())
                            .flex()
                            .items_center()
                            .justify_center()
                            .size(ui.px(24.))
                            .rounded_full()
                            .hover(|d| d.bg(ui.hover))
                            .tooltip(tip(colour.label()))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                set_tag(&places, |t| t.colour = (!on).then_some(colour), cx);
                                this.close(window, cx);
                            }))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .size(ui.px(14.))
                                    .rounded_full()
                                    .bg(ui.tag(colour))
                                    .when(on, |d| d.child(icon(Icon::check, ui.px(11.), white()))),
                            )
                    });
                    div().flex().px_2().py(px(2.)).gap(px(2.)).children(dots).into_any_element()
                }
                Item::Do { name, icon: which, color: tint, keys, on, danger, .. } => {
                    let marked = self.marked == Some(at);
                    let color = if *danger { ui.danger } else { ui.text };
                    let keys = keys.and_then(|k| keys_of(commands::find(k).expect("a command"), cx));
                    div()
                        .id(at)
                        .role(Role::MenuItem)
                        .aria_label(name.clone())
                        .flex()
                        .items_center()
                        .gap(ui.px(9.))
                        .h(ui.px(27.))
                        .px_2()
                        .mx_1()
                        .rounded(ui.inner())
                        .text_color(color)
                        .when(marked, |d| d.bg(if *danger { ui.danger.opacity(0.18) } else { ui.accent.opacity(0.2) }))
                        .on_mouse_move(cx.listener(move |this, _, _, cx| {
                            if this.marked != Some(at) {
                                this.marked = Some(at);
                                cx.notify();
                            }
                        }))
                        .on_click(cx.listener(move |this, _, window, cx| this.choose(at, window, cx)))
                        .child(icon(
                            if *on { Icon::check } else { *which },
                            ui.px(15.),
                            if let Some(tint) = tint {
                                *tint
                            } else if *danger {
                                ui.danger
                            } else if *on {
                                ui.accent
                            } else {
                                ui.muted
                            },
                        ))
                        .child(div().flex_1().child(name.clone()))
                        .children(keys.map(|k| key(k, &ui).ml_4()))
                        .into_any_element()
                }
            })
            .collect();
        let box_ = ui
            .floating()
            .id("menu")
            .track_focus(&self.focus)
            .key_context("Menu")
            .role(Role::Menu)
            .min_w(ui.px(210.))
            .py_1()
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| {
                cx.stop_propagation();
                match e.keystroke.key.as_str() {
                    "down" => this.step(1, cx),
                    "up" => this.step(-1, cx),
                    "enter" | "space" => {
                        if let Some(at) = this.marked {
                            this.choose(at, window, cx);
                        }
                    }
                    "escape" => this.close(window, cx),
                    _ => {}
                }
            }))
            .on_action(cx.listener(|this, _: &Cancel, window, cx| this.close(window, cx)))
            .on_mouse_down_out(cx.listener(|this, _, window, cx| this.close(window, cx)))
            .children(rows);
        let shown =
            box_.with_animation("menu-in", Animation::new(ui.time(90)).with_easing(ease_out_quint()), |d, t| {
                d.opacity(t).mt(px(-4. * (1. - t)))
            });
        deferred(anchored().position(self.at).snap_to_window_with_margin(px(8.)).child(shown)).with_priority(5)
    }
}

/// For the files that are selected.
pub fn for_files(folder: &Folder, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Folder>) {
    let chosen = folder.chosen();
    let Some((place, entry)) = chosen.first().cloned() else { return };
    let (one, local) = (chosen.len() == 1, place.source == Source::LOCAL);
    let split = Shell::of(window).is_some_and(|s| s.read(cx).panes.len() > 1);
    let mut items = vec![Item::command("open", Icon::external)];
    if entry.is_dir() {
        items.push(Item::command("open_in_tab", Icon::plus));
    }
    if one && !entry.is_dir() {
        items.push(Item::command("edit", Icon::pencil));
        if local {
            let path = place.path.clone();
            items.push(Item::run("Open with…", Icon::app, move |window, cx| {
                let apps = system::apps_for(&path);
                let choices = apps.into_iter().map(|(name, app)| {
                    let path = path.clone();
                    Item::run(name, Icon::app, move |_, cx| system::open_with(&path, &app, cx))
                });
                let choices: Vec<_> = choices.collect();
                if choices.is_empty() {
                    crate::state::toast(crate::state::Tone::Plain, "No app says that it can open this", None, cx);
                } else {
                    open(at, choices, window, cx);
                }
            }));
        }
    }
    items.push(Item::command("quick_look", Icon::eye));
    if one && !entry.is_dir() && !place.source.is_storage() {
        items.push(Item::command("follow", Icon::log));
    }
    let made = |(p, e): &(Location, Entry)| matches!(way(p, e), Some(Way::Picture | Way::Film | Way::Sound));
    if chosen.iter().any(made) {
        items.push(Item::command("convert", Icon::convert));
    }
    items.push(Item::command("send_to", Icon::people));
    items.push(Item::command("info", Icon::info));
    items.push(Item::Line);
    items.push(Item::command("cut", Icon::cut));
    items.push(Item::command("copy", Icon::copy));
    items.push(Item::command("copy_path", Icon::link));
    items.push(Item::command("duplicate", Icon::copy));
    if split {
        items.push(Item::command("copy_to_other", Icon::move_to));
        items.push(Item::command("move_to_other", Icon::move_to));
    }
    items.push(Item::command(if one { "rename" } else { "rename_many" }, Icon::pencil));
    items.push(Item::Line);
    if chosen.iter().all(|(p, e)| !e.is_dir() && is_archive(&p.name())) {
        items.push(Item::command("extract", Icon::archive));
    }
    items.push(Item::command("compress", Icon::archive));
    let own = crate::own::items(cx);
    match own.len() {
        0 => {}
        1..=4 => items.extend(own),
        _ => items.push(Item::run("Your commands…", Icon::play, move |window, cx| open(at, own.clone(), window, cx))),
    }
    items.push(Item::Line);
    items.push(Item::Colours(chosen.iter().map(|(p, _)| p.clone()).collect(), shared_colour(&chosen, cx)));
    items.push(Item::command("note", Icon::note));
    items.push(Item::Line);
    if entry.is_dir() {
        items.push(Item::command("measure", Icon::gauge));
        items.push(Item::command("add_favourite", Icon::star));
        if one && local && yonder(cx).index.as_ref().is_some_and(|i| i.covers(&place.path)) {
            let text = crate::indexing::written(&place.path);
            let out = yonder(cx).settings.index.leave_out.contains(&text);
            let run = move |_: &mut Window, cx: &mut App| crate::indexing::except(&text, (!out).then_some(true), cx);
            items.push(Item::run("Leave out of the index", Icon::gauge, run).ticked(out));
        }
    }
    if local {
        items.push(Item::command("reveal", Icon::search));
        items.push(Item::Line);
        items.push(Item::command("trash", Icon::trash));
    } else {
        items.push(Item::Line);
    }
    items.push(Item::command("delete", Icon::trash).danger());
    open(at, items, window, cx);
}

/// For a folder in the path bar
pub fn for_place(place: &Location, at: Point<Pixels>, window: &mut Window, cx: &mut App) {
    let split = Shell::of(window).is_some_and(|s| s.read(cx).panes.len() > 1);
    let run = |name: &'static str, which: Icon, run: fn(&Location, &mut Window, &mut App)| {
        let place = place.clone();
        Item::run(name, which, move |window, cx| run(&place, window, cx))
    };
    let mut items = vec![run("Open in a new tab", Icon::plus, |p, window, cx| Shell::go(p.clone(), true, window, cx))];
    if split {
        items.push(run("Open in the other half", Icon::move_to, |p, window, cx| {
            Shell::go_beside(p.clone(), window, cx)
        }));
    }
    items.push(run("Copy its path", Icon::link, |p, _, cx| system::copy_paths(std::slice::from_ref(p), cx)));
    if !place.source.is_storage() {
        items.push(run("Open a terminal", Icon::terminal, |p, _, cx| system::terminal(p, cx)));
    }
    open(at, items, window, cx);
}

/// The colour that all of them have
pub fn shared_colour(chosen: &[(Location, yonder_core::Entry)], cx: &App) -> Option<Colour> {
    let of = |place: &Location| yonder(cx).tags.get(place).and_then(|t| t.colour);
    let first = of(&chosen.first()?.0)?;
    chosen.iter().all(|(p, _)| of(p) == Some(first)).then_some(first)
}

/// The colours by name, for those who use the keyboard
pub fn colours(chosen: Vec<(Location, yonder_core::Entry)>, window: &mut Window, cx: &mut App) {
    let now = shared_colour(&chosen, cx);
    let places: Vec<Location> = chosen.into_iter().map(|(p, _)| p).collect();
    let entry = |name: &'static str, colour: Option<Colour>| {
        let places = places.clone();
        Item::run(name, if colour.is_some() { Icon::tag } else { Icon::close }, move |_, cx| {
            set_tag(&places, |t| t.colour = colour, cx)
        })
        .ticked(colour.is_some() && colour == now)
    };
    let ui = ui(cx);
    let mut items: Vec<Item> = Colour::ALL.iter().map(|&c| entry(c.label(), Some(c)).colored(ui.tag(c))).collect();
    items.push(Item::Line);
    items.push(entry("No colour", None));
    let size = window.viewport_size();
    open(point(size.width / 2. - px(100.), size.height / 3.), items, window, cx);
}

/// The ways to look at a folder
pub fn layouts(now: Layout, at: Point<Pixels>, window: &mut Window, cx: &mut App) {
    let one = |layout: &Layout| {
        let (name, sign) = crate::views::sign(*layout);
        Item::command(name, sign).ticked(*layout == now)
    };
    let mut items: Vec<Item> = Layout::ALL.iter().map(one).collect();
    if now == Layout::Grid {
        items.push(Item::Line);
        items.push(Item::command("bigger_tiles", Icon::plus));
        items.push(Item::command("smaller_tiles", Icon::minus));
    }
    open(at, items, window, cx);
}

/// For the folder itself.
pub fn for_folder(folder: &Folder, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Folder>) {
    let (layout, sort) = (folder.layout, folder.sort.key);
    let place: Location = folder.place().clone();
    let mut items = vec![
        Item::command("new_folder", Icon::folder),
        Item::command("new_file", Icon::file),
        Item::command("paste", Icon::paste),
        Item::Line,
        Item::command("sort_by_name", Icon::down).ticked(sort == SortKey::Name),
        Item::command("sort_by_modified", Icon::down).ticked(sort == SortKey::Modified),
        Item::command("sort_by_size", Icon::down).ticked(sort == SortKey::Size),
        Item::command("sort_by_kind", Icon::down).ticked(sort == SortKey::Kind),
        Item::Line,
        Item::run("How the files are shown…", crate::views::sign(layout).1, move |window, cx| {
            layouts(layout, at, window, cx)
        }),
        Item::command("toggle_hidden", Icon::eye).ticked(folder.hidden),
        Item::command("toggle_split", Icon::split),
        Item::command("toggle_preview", Icon::panel),
        Item::command("measure", Icon::gauge),
        Item::Line,
        Item::command("find", Icon::search),
        Item::command("search_inside", Icon::text_search),
        Item::command("disk_map", Icon::map),
        Item::command("duplicates", Icon::twins),
        Item::command("compare", Icon::compare),
        Item::Line,
        Item::command("terminal", Icon::terminal),
        Item::command("save_view", Icon::bookmark),
        Item::command("add_favourite", Icon::star),
    ];
    if cfg!(unix) && !place.source.is_storage() {
        items.push(Item::command("admin", Icon::shield).ticked(place.source.is_root()));
    }
    if place.source.is_remote() {
        items.push(Item::command("read_only", Icon::lock).ticked(yonder(cx).hub.locks.has(&place.source)));
    }
    if place.source.is_remote() && yonder(cx).hub.is_open(&place.source) {
        items.push(Item::command("disconnect", Icon::eject));
    }
    open(at, items, window, cx);
}

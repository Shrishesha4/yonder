//! Menus that open where the pointer is.

use crate::commands::{self, *};
use crate::folder::Folder;
use crate::icons::{Icon, icon};
use crate::shell::Shell;
use crate::state::yonder;
use crate::style::ui;
use crate::system;
use crate::widgets::{key, keys_of};
use gpui::{prelude::*, *};
use std::rc::Rc;
use yonder_core::config::Layout;
use yonder_core::sort::SortKey;
use yonder_core::{Location, Source};

type Run = Rc<dyn Fn(&mut Window, &mut App)>;

#[derive(Clone)]
pub enum Item {
    Line,
    Do { name: SharedString, icon: Icon, keys: Option<&'static str>, on: bool, danger: bool, run: Run },
}

impl Item {
    pub fn run(name: impl Into<SharedString>, icon: Icon, run: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        Item::Do { name: name.into(), icon, keys: None, on: false, danger: false, run: Rc::new(run) }
    }

    /// One of the commands, with its own name and keys.
    pub fn command(name: &'static str, icon: Icon) -> Self {
        let command = commands::find(name).expect("a command");
        let run = move |window: &mut Window, cx: &mut App| window.dispatch_action((command.build)(), cx);
        Item::Do { name: command.title.into(), icon, keys: Some(name), on: false, danger: false, run: Rc::new(run) }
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
                Item::Do { name, icon: which, keys, on, danger, .. } => {
                    let marked = self.marked == Some(at);
                    let color = if *danger { ui.danger } else { ui.text };
                    let keys = keys.and_then(|k| keys_of(commands::find(k).expect("a command"), cx));
                    div()
                        .id(at)
                        .role(Role::MenuItem)
                        .aria_label(name.clone())
                        .flex()
                        .items_center()
                        .gap(px(9.))
                        .h(px(27.))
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
                            px(15.),
                            if *danger {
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
            .min_w(px(210.))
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
    items.push(Item::command("rename", Icon::pencil));
    items.push(Item::Line);
    if entry.is_dir() {
        items.push(Item::command("measure", Icon::gauge));
        items.push(Item::command("add_favourite", Icon::star));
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

/// For the folder itself.
pub fn for_folder(folder: &Folder, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Folder>) {
    let (list, sort) = (folder.layout == Layout::List, folder.sort.key);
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
        if list { Item::command("as_grid", Icon::grid) } else { Item::command("as_list", Icon::list) },
        Item::command("toggle_hidden", Icon::eye).ticked(folder.hidden),
        Item::command("toggle_split", Icon::split),
        Item::command("toggle_preview", Icon::panel),
        Item::command("measure", Icon::gauge),
        Item::Line,
        Item::command("find", Icon::search),
        Item::command("terminal", Icon::terminal),
        Item::command("save_view", Icon::bookmark),
        Item::command("add_favourite", Icon::star),
    ];
    if cfg!(unix) {
        items.push(Item::command("admin", Icon::shield).ticked(place.source.is_root()));
    }
    if place.source.is_remote() && yonder(cx).hub.is_open(&place.source) {
        items.push(Item::command("disconnect", Icon::eject));
    }
    open(at, items, window, cx);
}

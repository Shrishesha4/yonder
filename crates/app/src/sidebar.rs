//! Favourites, saved views, servers and disks.

use crate::commands::Overview;
use crate::folder_view::{Dragged, drop_target};
use crate::icons::{Icon, icon};
use crate::menu::{self, Item};
use crate::pane::{icon_of, mark_of};
use crate::sharing;
use crate::shell::Shell;
use crate::state::{Far, Tone, Yonder, change_places, change_settings, change_state, off, toast, yonder};
use crate::style::{Ui, ui};
use crate::widgets::{Seen, command_tool, scrollbar, tip, tool};
use gpui::{prelude::*, *};
use std::rc::Rc;
use yonder_core::config::{self, Part, View};
use yonder_core::local::Volume;
use yonder_core::tags::Colour;
use yonder_core::{Location, Source, text};

pub struct Sidebar {
    volumes: Vec<(Volume, Option<yonder_core::Space>)>,
    scroll: ScrollHandle,
    /// The place shown in the active half
    pub here: Option<Location>,
    _looking: Task<()>,
}

/// A favourite or view on its way to another place in the list.
struct Moving {
    view: bool,
    at: usize,
    name: SharedString,
}

/// A server on its way to another place or group
struct MovingFar {
    source: Source,
    name: SharedString,
}

struct MovingGhost(SharedString);

/// Stands in the list of what is closed while the hidden servers are shown
const SHOWN: &str = "show hidden servers";

impl Render for MovingGhost {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let ui = ui(cx);
        ui.floating()
            .rounded(ui.radius)
            .px_3()
            .py_1()
            .font_family(ui.font.clone())
            .text_size(ui.size)
            .text_color(ui.text)
            .opacity(0.9)
            .child(self.0.clone())
    }
}

impl Sidebar {
    pub fn new(cx: &mut Context<Self>) -> Self {
        // Disks come and go without telling, so look now and then. Asking is cheap.
        let looking = cx.spawn(async move |this, cx| {
            loop {
                let found = off(|| {
                    use yonder_core::Fs;
                    yonder_core::local::volumes()
                        .into_iter()
                        .map(|v| (yonder_core::local::Local.space(&v.path).ok(), v))
                        .map(|(s, v)| (v, s))
                        .collect::<Vec<_>>()
                })
                .await;
                let kept = this.update(cx, |this: &mut Self, cx| {
                    let what = |v: &[(Volume, Option<yonder_core::Space>)]| {
                        v.iter().map(|(v, s)| (v.path.clone(), s.map(|s| s.free / 100_000_000))).collect::<Vec<_>>()
                    };
                    if what(&this.volumes) != what(&found) {
                        this.volumes = found;
                        cx.notify();
                    }
                });
                if kept.is_err() {
                    break;
                }
                cx.background_executor().timer(std::time::Duration::from_secs(5)).await;
            }
        });
        Self { volumes: Vec::new(), scroll: ScrollHandle::new(), here: None, _looking: looking }
    }

    fn entry(
        &self,
        id: impl Into<ElementId>,
        which: Icon,
        color: Hsla,
        name: String,
        on: bool,
        ui: &Rc<Ui>,
    ) -> Stateful<Div> {
        div()
            .id(id)
            .group("place")
            .role(Role::ListItem)
            .aria_label(name.clone())
            .aria_selected(on)
            .flex()
            .items_center()
            .gap(ui.px(8.))
            .h(ui.row)
            .px(ui.px(8.))
            .rounded(ui.inner())
            .when(on, |d| d.bg(ui.selection_idle))
            .when(!on, |d| d.hover(|d| d.bg(ui.hover)))
            .active(|d| d.opacity(0.75))
            .child(icon(which, ui.px(16.), color))
            .child(div().flex_1().min_w_0().truncate().child(name))
    }

    /// A part with its title. A click on that closes it, or opens it again.
    fn section(&self, part: Part, more: Vec<AnyElement>, children: Vec<AnyElement>, ui: &Rc<Ui>, cx: &App) -> Div {
        let folded = is_folded(part.label(), cx);
        let arrow = icon(if folded { Icon::right } else { Icon::open }, ui.px(11.), ui.muted);
        let servers = part == Part::Servers;
        let arrow = div()
            .id(("fold", part as usize))
            .aria_label(if folded { "Open" } else { "Close" })
            .p_0p5()
            .rounded(ui.inner())
            .when(!folded, |d| d.opacity(0.).group_hover("section", |d| d.opacity(1.)))
            .hover(|d| d.bg(ui.hover))
            .child(arrow)
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                fold(part.label().into(), !folded, cx)
            });
        let title = div()
            .id(("section", part as usize))
            .role(Role::Button)
            .aria_label(part.label())
            .flex()
            .items_center()
            .gap_1()
            .rounded(ui.inner())
            .hover(|d| d.text_color(ui.text))
            .child(ui.heading(part.label()))
            .child(arrow)
            .when(servers, |d| d.tooltip(tip("See all servers, and what they do")).seen("servers-title"))
            .on_click(move |_, window, cx| match servers {
                true => window.dispatch_action(Box::new(Overview), cx),
                false => fold(part.label().into(), !folded, cx),
            });
        let head = div()
            .id(("part", part as usize))
            .group("section")
            .flex()
            .items_center()
            .justify_between()
            .px(ui.px(8.))
            .h(ui.px(24.))
            .child(title)
            .child(div().flex().items_center().children(more))
            .on_mouse_down(MouseButton::Right, move |e, window, cx| {
                cx.stop_propagation();
                menu::open(e.position, part_menu(part, cx), window, cx)
            });
        div().flex().flex_col().pb_3().child(head).when(!folded, |d| d.children(children))
    }

    fn favourites(&self, ui: &Rc<Ui>, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let places = yonder(cx).places.favourites.clone();
        let row = |(at, place): (usize, Location)| {
            let (which, color) = mark_of(&place, ui);
            let name = yonder(cx).name_of(&place);
            let (go, menu_place) = (place.clone(), place.clone());
            let moving = Moving { view: false, at, name: name.clone().into() };
            let on = self.here.as_ref() == Some(&place);
            let row = self
                .entry(("favourite", at), which, color, name, on, ui)
                .tooltip(tip(place.to_string()))
                .on_click(move |e, window, cx| Shell::go(go.clone(), e.modifiers().secondary(cx), window, cx))
                .on_mouse_down(MouseButton::Right, move |e, window, cx| {
                    cx.stop_propagation();
                    let place = menu_place.clone();
                    let items = vec![
                        Item::run("Open in a new tab", Icon::plus, {
                            let place = place.clone();
                            move |window, cx| Shell::go(place.clone(), true, window, cx)
                        }),
                        Item::Line,
                        Item::run("Remove from favourites", Icon::close, move |_, cx| {
                            change_places(|p| p.favourites.retain(|f| *f != place), cx)
                        }),
                    ];
                    menu::open(e.position, items, window, cx);
                })
                .on_drag(moving, |m, _, _, cx| cx.new(|_| MovingGhost(m.name.clone())))
                .drag_over::<Moving>({
                    let color = ui.accent;
                    move |d, m, _, _| if m.view { d } else { d.border_t_2().border_color(color) }
                })
                .on_drop::<Moving>(move |m, _, cx| {
                    if !m.view {
                        change_places(|p| move_item(&mut p.favourites, m.at, at), cx);
                    }
                });
            drop_target(row, place, ui).into_any_element()
        };
        places.into_iter().enumerate().map(row).collect()
    }

    fn views(&self, ui: &Rc<Ui>, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let views = yonder(cx).places.views.clone();
        let row = |(at, view): (usize, View)| {
            let (open, name) = (view.clone(), view.name.clone());
            let about = if view.filter.is_empty() {
                view.place.to_string()
            } else {
                format!("{}\n{}", view.place, view.filter)
            };
            let moving = Moving { view: true, at, name: name.clone().into() };
            self.entry(("view", at), Icon::bookmark, ui.accent, name, false, ui)
                .tooltip(tip(about))
                .on_click(move |_, window, cx| Shell::show_view(open.clone(), window, cx))
                .on_mouse_down(MouseButton::Right, move |e, window, cx| {
                    cx.stop_propagation();
                    let view = view.clone();
                    let items = vec![
                        Item::run("Rename", Icon::pencil, move |window, cx| {
                            if let Some(shell) = Shell::of(window) {
                                let view = view.clone();
                                shell.update(cx, |shell, cx| shell.name_view(view, Some(at), window, cx));
                            }
                        }),
                        Item::Line,
                        Item::run("Remove", Icon::close, move |_, cx| {
                            change_places(
                                |p| {
                                    if at < p.views.len() {
                                        p.views.remove(at);
                                    }
                                },
                                cx,
                            )
                        }),
                    ];
                    menu::open(e.position, items, window, cx);
                })
                .on_drag(moving, |m, _, _, cx| cx.new(|_| MovingGhost(m.name.clone())))
                .drag_over::<Moving>({
                    let color = ui.accent;
                    move |d, m, _, _| if m.view { d.border_t_2().border_color(color) } else { d }
                })
                .on_drop::<Moving>(move |m, _, cx| {
                    if m.view {
                        change_places(|p| move_item(&mut p.views, m.at, at), cx);
                    }
                })
                .into_any_element()
        };
        views.into_iter().enumerate().map(row).collect()
    }

    /// A server, a container or a storage
    fn far(&self, far: Far, group: Option<SharedString>, ui: &Rc<Ui>, cx: &mut Context<Self>) -> AnyElement {
        let Far { place, about } = far;
        let source = place.source.clone();
        let servers = &yonder(cx).settings.servers;
        let (hidden, off) = (servers.is_hidden(&source), servers.is_off(&source));
        let connected = yonder(cx).hub.is_open(&source);
        let locked = yonder(cx).hub.locks.has(&source);
        let on = self.here.as_ref().is_some_and(|h| h.source.same_machine(&source));
        let about = match (off, locked) {
            (true, _) => format!("{about}\nTurned off: Yonder doesn't connect to it"),
            (_, true) => format!("{about}\nYonder changes nothing here"),
            _ => about,
        };
        let moving = MovingFar { source: source.clone(), name: source.label().into() };
        let (menu_place, before) = (place.clone(), source.clone());
        let color = ui.accent;
        let row = self
            .entry(
                SharedString::from(format!("far-{}", place.source.label())),
                icon_of(&source),
                if connected { ui.remote } else { ui.muted },
                source.label().to_string(),
                on,
                ui,
            )
            .seen(&format!("far-{}", source.label()))
            .when(group.is_some(), |d| d.ml(ui.px(10.)))
            .when(off || hidden, |d| d.opacity(0.55))
            .tooltip(tip(about))
            .when(hidden, |d| d.child(icon(Icon::eye_off, ui.px(12.), ui.muted)))
            .when(off, |d| d.child(icon(Icon::power, ui.px(12.), ui.muted)))
            .when(locked, |d| d.child(icon(Icon::lock, ui.px(12.), ui.warning)))
            .when(connected, |d| d.child(div().size(ui.px(6.)).rounded_full().bg(ui.success)))
            .on_click({
                let place = place.clone();
                move |e, window, cx| match off {
                    true => crate::servers::offer_to_turn_on(&place, cx),
                    false => Shell::go(place.clone(), e.modifiers().secondary(cx), window, cx),
                }
            })
            .on_mouse_down(MouseButton::Right, move |e, window, cx| {
                cx.stop_propagation();
                menu::open(e.position, crate::servers::menu_of(&menu_place, e.position, cx), window, cx);
            })
            .on_drag(moving, |m, _, _, cx| cx.new(|_| MovingGhost(m.name.clone())))
            .drag_over::<MovingFar>(move |d, _, _, _| d.border_t_2().border_color(color))
            .on_drop::<MovingFar>(move |m, _, cx| {
                cx.stop_propagation();
                crate::servers::put(&m.source, group.as_deref(), Some(&before), cx)
            });
        if connected { drop_target(row, place, ui).into_any_element() } else { row.into_any_element() }
    }

    /// The title of a group of servers
    fn group(&self, name: SharedString, count: usize, ui: &Rc<Ui>, cx: &App) -> AnyElement {
        let folded = is_folded(&group_key(&name), cx);
        let (fold_name, menu_name, put_name) = (name.clone(), name.clone(), name.clone());
        let color = ui.accent.opacity(0.22);
        div()
            .id(SharedString::from(format!("group-{name}")))
            .role(Role::ListItem)
            .aria_label(format!("The group {name}"))
            .seen(&format!("group-{name}"))
            .flex()
            .items_center()
            .gap(ui.px(5.))
            .h(ui.row)
            .px(ui.px(8.))
            .rounded(ui.inner())
            .hover(|d| d.bg(ui.hover))
            .child(icon(if folded { Icon::right } else { Icon::open }, ui.px(11.), ui.muted))
            .child(div().flex_1().min_w_0().truncate().font_weight(FontWeight::MEDIUM).child(name))
            .child(div().text_size(ui.small()).text_color(ui.muted).child(text::count(count)))
            .on_click(move |_, _, cx| fold(group_key(&fold_name), !folded, cx))
            .on_mouse_down(MouseButton::Right, move |e, window, cx| {
                cx.stop_propagation();
                menu::open(e.position, crate::servers::menu_of_group(&menu_name), window, cx)
            })
            .drag_over::<MovingFar>(move |d, _, _, _| d.bg(color))
            .on_drop::<MovingFar>(move |m, _, cx| crate::servers::put(&m.source, Some(&put_name), None, cx))
            .into_any_element()
    }

    fn servers(&self, ui: &Rc<Ui>, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut rows = Vec::new();
        let all = yonder(cx).far();
        let settings = yonder(cx).settings.clone();
        let sources: Vec<Source> = all.iter().map(|f| f.place.source.clone()).collect();
        let arranged = settings.servers.arrange(&sources);
        let find = |source: &Source| all.iter().find(|f| f.place.source == *source).cloned();
        for (name, members) in arranged.groups {
            let name = SharedString::from(name);
            rows.push(self.group(name.clone(), members.len(), ui, cx));
            if !is_folded(&group_key(&name), cx) {
                let members = members.iter().filter_map(find);
                rows.extend(members.map(|f| self.far(f, Some(name.clone()), ui, cx)));
            }
        }
        rows.extend(arranged.rest.iter().filter_map(find).map(|f| self.far(f, None, ui, cx)));
        if settings.docker.enabled {
            match &yonder(cx).containers {
                Err(why) => rows.push(hint(why.clone(), ui)),
                Ok(all) if all.is_empty() => rows.push(hint("No container is running.", ui)),
                Ok(_) => {}
            }
        }
        if !arranged.hidden.is_empty() {
            let open = is_folded(SHOWN, cx);
            let text = match (open, arranged.hidden.len()) {
                (true, _) => "Hide them again".to_string(),
                (false, n) => format!("{n} hidden"),
            };
            if open {
                rows.extend(arranged.hidden.iter().filter_map(find).map(|f| self.far(f, None, ui, cx)));
            }
            let row = div()
                .id("hidden-servers")
                .seen("hidden-servers")
                .role(Role::Button)
                .px(ui.px(8.))
                .py_0p5()
                .text_size(ui.small())
                .text_color(ui.muted)
                .hover(|d| d.text_color(ui.text))
                .child(text)
                .on_click(move |_, _, cx| fold(SHOWN.into(), !open, cx));
            rows.push(row.into_any_element());
        }
        rows
    }

    /// Friends to drop files on
    fn friends(&self, ui: &Rc<Ui>, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let friends = yonder(cx).sharing.read(cx).friends();
        let rows = friends.into_iter().enumerate().map(|(at, person)| {
            let (id, name) = (person.id, sharing::name_of(&person));
            let there = person.there || person.nearby;
            let color = ui.accent.opacity(0.22);
            div()
                .id(("friend", at))
                .role(Role::ListItem)
                .aria_label(if there { format!("{name}, there now") } else { name.clone() })
                .flex()
                .items_center()
                .gap(ui.px(8.))
                .h(ui.row)
                .px(ui.px(8.))
                .rounded(ui.inner())
                .hover(|d| d.bg(ui.hover))
                .child(sharing::constellation(&id, ui.px(16.), if there { ui.accent } else { ui.muted }))
                .child(div().flex_1().min_w_0().truncate().when(!there, |d| d.text_color(ui.muted)).child(name))
                .when(there, |d| d.child(div().flex_none().size(ui.px(7.)).rounded_full().bg(ui.success)))
                .seen(&format!("friend-{at}"))
                .tooltip(tip("Drop files here to send them"))
                .drag_over::<Dragged>(move |d, _, _, _| d.bg(color))
                .drag_over::<ExternalPaths>(move |d, _, _, _| d.bg(color))
                .on_drop::<Dragged>(move |_, _, cx| {
                    let items = std::mem::take(&mut cx.global_mut::<Yonder>().dragged);
                    sharing::send(id, items.to_vec(), cx);
                })
                .on_drop::<ExternalPaths>(move |paths, _, cx| {
                    sharing::send(id, paths.paths().iter().map(Location::local).collect(), cx)
                })
                .on_click(|_, window, cx| crate::people::open(Vec::new(), window, cx))
                .into_any_element()
        });
        rows.collect()
    }

    /// The colours that are in use
    fn tags(&self, ui: &Rc<Ui>, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let row = |colour: Colour| {
            let count = yonder(cx).tags.with_colour(colour).len();
            (count > 0).then(|| {
                div()
                    .id(("tag", colour as usize))
                    .role(Role::ListItem)
                    .aria_label(colour.label())
                    .flex()
                    .items_center()
                    .gap(ui.px(8.))
                    .h(ui.row)
                    .px(ui.px(8.))
                    .rounded(ui.inner())
                    .hover(|d| d.bg(ui.hover))
                    .child(
                        div()
                            .size(ui.px(16.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(div().size(ui.px(10.)).rounded_full().bg(ui.tag(colour))),
                    )
                    .child(div().flex_1().child(colour.label()))
                    .child(div().text_size(ui.small()).text_color(ui.muted).child(text::count(count)))
                    .on_click(move |_, window, cx| Shell::show_tagged(Some(colour), window, cx))
                    .into_any_element()
            })
        };
        Colour::ALL.iter().filter_map(|c| row(*c)).collect()
    }

    fn disks(&self, ui: &Rc<Ui>, _: &mut Context<Self>) -> Vec<AnyElement> {
        let row = |(at, (volume, space)): (usize, &(Volume, Option<yonder_core::Space>))| {
            let place = Location::local(&volume.path);
            let on = self.here.as_ref() == Some(&place);
            let used = space.map(|s| if s.total > 0 { 1.0 - s.free as f32 / s.total as f32 } else { 0.0 });
            let about = match space {
                Some(s) => format!("{} free of {}", text::size(s.free), text::size(s.total)),
                None => volume.path.display().to_string(),
            };
            let go = place.clone();
            let path = volume.path.clone();
            let line = used.map(|used| {
                let color = if used > 0.93 {
                    ui.danger
                } else if used > 0.85 {
                    ui.warning
                } else {
                    ui.muted.opacity(0.7)
                };
                div()
                    .flex_none()
                    .w(ui.px(34.))
                    .h(px(4.))
                    .rounded_full()
                    .overflow_hidden()
                    .bg(ui.muted.opacity(0.22))
                    .child(div().h_full().w(relative(used)).bg(color))
            });
            let row = self
                .entry(("disk", at), Icon::disk, ui.muted, volume.name.clone(), on, ui)
                .tooltip(tip(about))
                .children(line)
                .on_click(move |e, window, cx| Shell::go(go.clone(), e.modifiers().secondary(cx), window, cx))
                .when(volume.ejectable, |d| {
                    d.child(
                        tool("eject", Icon::eject, false, ui)
                            .size(ui.px(20.))
                            .aria_label("Eject")
                            .tooltip(tip("Eject"))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(move |_, _, cx| crate::system::eject(path.clone(), cx)),
                    )
                });
            drop_target(row, place, ui).into_any_element()
        };
        self.volumes.iter().enumerate().map(row).collect()
    }
}

fn hint(text: impl Into<SharedString>, ui: &Rc<Ui>) -> AnyElement {
    div().px(ui.px(8.)).pb_1().text_size(ui.small()).text_color(ui.muted).child(text.into()).into_any_element()
}

pub fn set_read_only(source: &Source, on: bool, cx: &mut App) {
    let place = Location::new(source.with_root(false), "/");
    change_settings(
        |s| {
            s.read_only.retain(|p| !p.source.same_machine(source));
            if on {
                s.read_only.push(place);
            }
        },
        cx,
    );
    let text = if on {
        format!("Yonder changes nothing on {} any more", source.label())
    } else {
        format!("Yonder may change things on {} again", source.label())
    };
    toast(Tone::Good, text, None, cx);
}

/// Whether a part of the sidebar or a group of servers is closed
pub fn is_folded(name: &str, cx: &App) -> bool {
    yonder(cx).state.folded.iter().any(|f| f == name)
}

pub fn group_key(name: &str) -> String {
    format!("group {name}")
}

pub fn fold(name: String, closed: bool, cx: &mut App) {
    change_state(
        |s| {
            s.folded.retain(|f| *f != name);
            if closed {
                s.folded.push(name);
            }
        },
        cx,
    );
    cx.refresh_windows();
}

/// The right click on a part's title
fn part_menu(part: Part, cx: &App) -> Vec<Item> {
    let folded = is_folded(part.label(), cx);
    let change = |name: &'static str, which, change: fn(&mut config::Sidebar, Part)| {
        Item::run(name, which, move |_, cx| change_settings(|s| change(&mut s.sidebar, part), cx))
    };
    let mut items = vec![
        Item::run(
            if folded { "Open" } else { "Close" },
            if folded { Icon::open } else { Icon::right },
            move |_, cx| fold(part.label().into(), !folded, cx),
        ),
        change("Move up", Icon::up, |s, p| s.shift(p, -1)),
        change("Move down", Icon::down, |s, p| s.shift(p, 1)),
        change("Hide", Icon::eye_off, |s, p| s.hide(p, true)),
        Item::Line,
    ];
    if part == Part::Servers {
        items.extend(crate::servers::menu_of_all(cx));
        items.push(Item::Line);
    }
    items.extend(parts_menu(cx));
    items
}

/// Which parts there are
fn parts_menu(cx: &App) -> Vec<Item> {
    let settings = &yonder(cx).settings.sidebar;
    let item = |part: Part| {
        let shown = !settings.hidden.contains(&part);
        let change = move |_: &mut Window, cx: &mut App| change_settings(|s| s.sidebar.hide(part, shown), cx);
        Item::run(part.label(), Icon::sidebar, change).ticked(shown)
    };
    settings.parts().into_iter().map(item).collect()
}

fn move_item<T>(list: &mut Vec<T>, from: usize, to: usize) {
    if from < list.len() && from != to {
        let item = list.remove(from);
        list.insert(to.min(list.len()), item);
    }
}

impl Render for Sidebar {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let ui = ui(cx);
        let (favourites, views, disks) = (self.favourites(&ui, cx), self.views(&ui, cx), self.disks(&ui, cx));
        let (tags, friends) = (self.tags(&ui, cx), self.friends(&ui, cx));
        let servers = self.servers(&ui, cx);
        let save = command_tool("save_view", Icon::plus, false, true, &ui).size(ui.px(20.)).into_any_element();
        let all = command_tool("overview", Icon::network, false, true, &ui).size(ui.px(20.)).into_any_element();
        let more = tool("more-places", Icon::plus, false, &ui)
            .size(ui.px(20.))
            .aria_label("Servers, containers and storage")
            .tooltip(tip("Servers, containers and storage"))
            .on_click(|e, window, cx| menu::open(e.position(), crate::servers::menu_of_all(cx), window, cx))
            .into_any_element();
        let views = if views.is_empty() {
            vec![hint("Save a folder with its filter and order, to come back to it.", &ui)]
        } else {
            views
        };
        let settings = &yonder(cx).settings;
        let offer = |id: &'static str, which: Icon, name: &'static str, about: &'static str| {
            div()
                .id(id)
                .flex()
                .items_center()
                .gap(ui.px(8.))
                .h(ui.row)
                .px(ui.px(8.))
                .rounded(ui.inner())
                .text_color(ui.muted)
                .hover(|d| d.bg(ui.hover).text_color(ui.text))
                .child(icon(which, ui.px(16.), ui.muted))
                .child(name)
                .tooltip(tip(about))
        };
        let servers = match (settings.ssh.enabled, servers.is_empty()) {
            (_, false) => servers,
            (true, true) => vec![hint("Your SSH configuration names no servers.", &ui)],
            // Off until someone wants it.
            (false, true) => vec![
                offer(
                    "enable-ssh",
                    Icon::server,
                    "Show SSH servers",
                    "Reads the names in your SSH configuration. You can turn this off in the settings.",
                )
                .on_click(|_, _, cx| change_settings(|s| s.ssh.enabled = true, cx))
                .into_any_element(),
            ],
        };
        let favourites_area = div()
            .id("favourites")
            .child(self.section(Part::Favourites, Vec::new(), favourites, &ui, cx))
            .drag_over::<Dragged>({
                let color = ui.accent.opacity(0.08);
                move |d, _, _, _| d.bg(color)
            })
            // Between the rows, a folder becomes a favourite itself.
            .on_drop::<Dragged>(|_, _, cx| {
                let items = yonder(cx).dragged.clone();
                for item in items.iter().filter(|i| i.source == Source::LOCAL && i.path.is_dir()) {
                    crate::system::add_favourite(item.clone(), cx);
                }
            });
        let (mut save, mut all_more) = (Some(save), Some(vec![all, more]));
        let (mut views, mut servers) = (Some(views), Some(servers));
        let (mut friends, mut tags, mut disks) = (Some(friends), Some(tags), Some(disks));
        let mut favourites = Some(favourites_area);
        let hidden = yonder(cx).settings.sidebar.hidden.clone();
        let parts = yonder(cx).settings.sidebar.parts().into_iter().filter(|p| !hidden.contains(p));
        let mut shown = Vec::new();
        for part in parts {
            let more = match part {
                Part::Views => save.take().into_iter().collect(),
                Part::Servers => all_more.take().unwrap_or_default(),
                _ => Vec::new(),
            };
            let rows = match part {
                Part::Favourites => {
                    shown.extend(favourites.take().map(IntoElement::into_any_element));
                    continue;
                }
                Part::Views => views.take(),
                Part::Servers => servers.take(),
                Part::Friends => friends.take().filter(|f| !f.is_empty()),
                Part::Colours => tags.take().filter(|t| !t.is_empty()),
                Part::Disks => disks.take(),
            };
            let section = rows.map(|rows| self.section(part, more, rows, &ui, cx).into_any_element());
            shown.extend(section);
        }
        div()
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .child(
                div()
                    .id("places")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .px(ui.px(8.))
                    .on_mouse_down(MouseButton::Right, |e, window, cx| {
                        menu::open(e.position, parts_menu(cx), window, cx)
                    })
                    .children(shown),
            )
            .child(scrollbar("places-scroll", &self.scroll, &ui))
            .child(
                div()
                    .flex()
                    .flex_none()
                    .gap_1()
                    .p_2()
                    .child(command_tool("friends", Icon::people, false, true, &ui).seen("friends"))
                    .child(command_tool("settings", Icon::gear, false, true, &ui))
                    .child(command_tool("storage", Icon::gauge, false, true, &ui))
                    .child(command_tool("shortcuts", Icon::keyboard, false, true, &ui)),
            )
    }
}

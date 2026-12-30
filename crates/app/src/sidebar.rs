//! Favourites, saved views, servers and disks.

use crate::folder_view::{Dragged, drop_target};
use crate::icons::{Icon, icon};
use crate::menu::{self, Item};
use crate::pane::mark_of;
use crate::shell::Shell;
use crate::state::{change_places, change_settings, off, yonder};
use crate::style::{Ui, ui};
use crate::widgets::{command_tool, scrollbar, tip, tool};
use gpui::{prelude::*, *};
use std::rc::Rc;
use yonder_core::config::View;
use yonder_core::local::Volume;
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

struct MovingGhost(SharedString);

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
            .gap(px(8.))
            .h(ui.row)
            .px(px(8.))
            .rounded(ui.inner())
            .when(on, |d| d.bg(ui.selection_idle))
            .when(!on, |d| d.hover(|d| d.bg(ui.hover)))
            .active(|d| d.opacity(0.75))
            .child(icon(which, px(16.), color))
            .child(div().flex_1().min_w_0().truncate().child(name))
    }

    fn section(
        &self,
        title: &'static str,
        more: Option<AnyElement>,
        children: Vec<AnyElement>,
        ui: &Rc<Ui>,
    ) -> impl IntoElement + use<> {
        div()
            .flex()
            .flex_col()
            .pb_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .px(px(8.))
                    .h(px(24.))
                    .child(ui.heading(title))
                    .children(more),
            )
            .children(children)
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

    fn servers(&self, ui: &Rc<Ui>, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let hosts = yonder(cx).hosts.clone();
        let hub = yonder(cx).hub.clone();
        let here = self.here.as_ref().and_then(|h| h.source.host()).map(str::to_string);
        let row = |(at, host): (usize, yonder_core::ssh::Host)| {
            let source = Source::ssh(&host.name);
            let connected = hub.is_open(&source);
            let place = Location::new(source.clone(), "~");
            let about = match (&host.user, &host.address) {
                (Some(user), Some(address)) => format!("{user}@{address}"),
                (None, Some(address)) => address.clone(),
                _ => host.name.clone(),
            };
            let on = here.as_deref() == Some(&host.name);
            let name = host.name.clone();
            let menu_place = place.clone();
            let row = self
                .entry(
                    ("server", at),
                    Icon::server,
                    if connected { ui.remote } else { ui.muted },
                    host.name.clone(),
                    on,
                    ui,
                )
                .tooltip(tip(about))
                .when(connected, |d| d.child(div().size(px(6.)).rounded_full().bg(ui.success)))
                .on_click({
                    let place = place.clone();
                    move |e, window, cx| Shell::go(place.clone(), e.modifiers().secondary(cx), window, cx)
                })
                .on_mouse_down(MouseButton::Right, move |e, window, cx| {
                    let (place, name) = (menu_place.clone(), name.clone());
                    let root = Location::new(place.source.with_root(true), "/");
                    let mut items = vec![
                        Item::run("Open in a new tab", Icon::plus, move |window, cx| {
                            Shell::go(place.clone(), true, window, cx)
                        }),
                        Item::run("Open as administrator", Icon::shield, move |window, cx| {
                            Shell::go(root.clone(), true, window, cx)
                        }),
                        Item::run("Open a terminal", Icon::terminal, {
                            let name = name.clone();
                            move |_, cx| crate::system::terminal(&Location::new(Source::ssh(&name), "~"), cx)
                        }),
                    ];
                    if connected {
                        items.push(Item::Line);
                        items.push(Item::run("Disconnect", Icon::eject, move |_, cx| {
                            yonder(cx).hub.close(&name);
                            cx.refresh_windows();
                        }));
                    }
                    menu::open(e.position, items, window, cx);
                });
            if connected { drop_target(row, place, ui).into_any_element() } else { row.into_any_element() }
        };
        hosts.into_iter().enumerate().map(row).collect()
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
                    .w(px(34.))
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
                            .size(px(20.))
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
        let ssh = yonder(cx).settings.ssh.enabled;
        let servers = if ssh { self.servers(&ui, cx) } else { Vec::new() };
        let save = command_tool("save_view", Icon::plus, false, true, &ui).size(px(20.)).into_any_element();
        let hint = |text: &'static str| {
            div().px(px(8.)).pb_1().text_size(ui.small()).text_color(ui.muted).child(text).into_any_element()
        };
        let views = if views.is_empty() {
            vec![hint("Save a folder with its filter and order, to come back to it.")]
        } else {
            views
        };
        let servers = match (ssh, servers.is_empty()) {
            (true, true) => vec![hint("Your SSH configuration names no servers.")],
            (true, false) => servers,
            // Off until someone wants it.
            (false, _) => vec![
                div()
                    .id("enable-ssh")
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .h(ui.row)
                    .px(px(8.))
                    .rounded(ui.inner())
                    .text_color(ui.muted)
                    .hover(|d| d.bg(ui.hover).text_color(ui.text))
                    .child(icon(Icon::server, px(16.), ui.muted))
                    .child("Show SSH servers")
                    .tooltip(tip("Reads the names in your SSH configuration. You can turn this off in the settings."))
                    .on_click(|_, _, cx| change_settings(|s| s.ssh.enabled = true, cx))
                    .into_any_element(),
            ],
        };
        let favourites_area = div()
            .id("favourites")
            .child(self.section("Favourites", None, favourites, &ui))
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
                    .px(px(8.))
                    .child(favourites_area)
                    .child(self.section("Saved views", Some(save), views, &ui))
                    .child(self.section("Servers", None, servers, &ui))
                    .child(self.section("Disks", None, disks, &ui)),
            )
            .child(scrollbar("places-scroll", &self.scroll, &ui))
            .child(
                div()
                    .flex()
                    .flex_none()
                    .gap_1()
                    .p_2()
                    .child(command_tool("settings", Icon::gear, false, true, &ui))
                    .child(command_tool("storage", Icon::gauge, false, true, &ui))
                    .child(command_tool("shortcuts", Icon::keyboard, false, true, &ui)),
            )
    }
}

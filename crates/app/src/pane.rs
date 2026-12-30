//! One half of the window: its tabs, the path, the open folder and a line about it.

use crate::folder::{Folder, FolderEvent};
use crate::folder_view::drop_target;
use crate::icons::{Icon, icon};
use crate::menu;
use crate::shell::Shell;
use crate::state::{Yonder, yonder};
use crate::style::{Ui, ui};
use crate::widgets::{command_tool, field, tip, tip_for, tool};
use gpui::{prelude::*, *};
use std::rc::Rc;
use yonder_core::config::{Layout, View};
use yonder_core::{Location, Source, text};

pub struct Tab {
    pub folder: Entity<Folder>,
    id: usize,
    _events: Subscription,
}

pub enum PaneEvent {
    /// Its tabs or where they are have changed.
    Moved,
    Cursor,
    /// The last tab was closed.
    Empty,
}

pub struct Pane {
    /// The other half has tabs, and both should line up.
    pub beside_tabs: bool,
    pub tabs: Vec<Tab>,
    pub active: usize,
    next: usize,
    /// In front, so the keys go here
    path_scroll: ScrollHandle,
}

impl EventEmitter<PaneEvent> for Pane {}

/// Tabs can be dragged to another place in the row.
struct TabDrag(usize, EntityId);

impl Pane {
    pub fn new(views: &[View], active: usize, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut this =
            Self { beside_tabs: false, tabs: Vec::new(), active: 0, next: 0, path_scroll: ScrollHandle::new() };
        for view in views {
            this.add(view, true, window, cx);
        }
        this.active = active.min(this.tabs.len().saturating_sub(1));
        this
    }

    pub fn folder(&self) -> &Entity<Folder> {
        &self.tabs[self.active].folder
    }

    pub fn views(&self, cx: &App) -> Vec<View> {
        self.tabs.iter().map(|t| t.folder.read(cx)).map(|f| f.view(f.place().name(), cx)).collect()
    }

    pub fn add(&mut self, view: &View, show: bool, window: &mut Window, cx: &mut Context<Self>) {
        let folder = cx.new(|cx| Folder::new(view, window, cx));
        let events = cx.subscribe(&folder, |_, _, event, cx| match event {
            FolderEvent::Moved => cx.emit(PaneEvent::Moved),
            FolderEvent::Cursor => cx.emit(PaneEvent::Cursor),
        });
        cx.observe(&folder, |_, _, cx| cx.notify()).detach();
        self.next += 1;
        let tab = Tab { folder, id: self.next, _events: events };
        let at = if self.tabs.is_empty() { 0 } else { self.active + 1 };
        self.tabs.insert(at, tab);
        if show {
            self.active = at;
            self.focus(window, cx);
        }
        cx.emit(PaneEvent::Moved);
        cx.notify();
    }

    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(tab) = self.tabs.get(self.active) {
            window.focus(&tab.folder.read(cx).focus.clone(), cx);
        }
    }

    pub fn show(&mut self, at: usize, window: &mut Window, cx: &mut Context<Self>) {
        if at < self.tabs.len() {
            self.active = at;
            self.focus(window, cx);
            cx.emit(PaneEvent::Moved);
            cx.notify();
        }
    }

    pub fn cycle(&mut self, by: isize, window: &mut Window, cx: &mut Context<Self>) {
        let n = self.tabs.len() as isize;
        self.show((self.active as isize + by).rem_euclid(n.max(1)) as usize, window, cx);
    }

    pub fn close(&mut self, at: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.tabs.len() <= 1 {
            return cx.emit(PaneEvent::Empty);
        }
        let folder = self.tabs.remove(at).folder;
        let view = folder.read(cx).view(String::new(), cx);
        let closed = &mut cx.global_mut::<Yonder>().closed;
        closed.push(view);
        if closed.len() > 30 {
            closed.remove(0);
        }
        if self.active > at || self.active == self.tabs.len() {
            self.active -= 1;
        }
        self.focus(window, cx);
        cx.emit(PaneEvent::Moved);
        cx.notify();
    }

    fn tab_row(&self, ui: &Rc<Ui>, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let me = cx.entity_id();
        let tabs: Vec<_> = self
            .tabs
            .iter()
            .enumerate()
            .map(|(at, tab)| {
                let place = tab.folder.read(cx).heading().clone();
                let (on, name) = (at == self.active, yonder(cx).name_of(&place));
                let (which, color) = mark_of(&place, ui);
                let shown = name.clone();
                let base = div()
                    .id(("tab", tab.id))
                    .group("tab")
                    .role(Role::Tab)
                    .aria_label(name.clone())
                    .aria_selected(on)
                    .flex()
                    .flex_1()
                    .min_w(px(64.))
                    .max_w(px(210.))
                    .h(px(28.))
                    .items_center()
                    .gap_1p5()
                    .pl_2()
                    .pr_1()
                    .rounded(ui.radius)
                    .text_color(if on { ui.text } else { ui.muted })
                    .when(on, |d| d.bg(ui.sheet(ui.background)).shadow_xs())
                    .when(!on, |d| d.hover(|d| d.bg(ui.hover)))
                    .tooltip(tip(place.to_string()))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.show(at, window, cx)
                        }),
                    )
                    .on_mouse_down(
                        MouseButton::Middle,
                        cx.listener(move |this, _, window, cx| this.close(at, window, cx)),
                    )
                    .on_drag(TabDrag(at, me), move |_, _, _, cx| cx.new(|_| TabGhost(shown.clone().into())))
                    .on_drop::<TabDrag>(cx.listener(move |this, drag: &TabDrag, window, cx| {
                        if drag.1 == me && drag.0 < this.tabs.len() {
                            let tab = this.tabs.remove(drag.0);
                            this.tabs.insert(at.min(this.tabs.len()), tab);
                            this.show(at, window, cx);
                        }
                    }))
                    .child(icon(which, px(14.), if on { color } else { color.opacity(0.7) }))
                    .child(div().flex_1().min_w_0().truncate().child(name))
                    .child(
                        tool("close", Icon::close, false, ui)
                            .aria_label("Close tab")
                            .size(px(18.))
                            .invisible()
                            .group_hover("tab", |d| d.visible())
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(move |this, _, window, cx| this.close(at, window, cx))),
                    );
                drop_target(base, place, ui).with_animation(
                    ("tab-in", tab.id),
                    Animation::new(ui.time(160)).with_easing(ease_out_quint()),
                    |d, t| d.opacity(t),
                )
            })
            .collect();
        div().flex().flex_none().items_center().gap_1().px_2().pt(px(6.)).children(tabs).child(command_tool(
            "new_tab",
            Icon::plus,
            false,
            true,
            ui,
        ))
    }

    /// The path as places to click and to drop files on.
    fn path(&self, ui: &Rc<Ui>, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let folder = self.folder().clone();
        let place = folder.read(cx).heading().clone();
        let home = match &folder.read(cx).fs {
            Some(fs) => fs.home(),
            None if place.source.host().is_some() => "~".into(),
            None if place.source.is_remote() => "/".into(),
            None => yonder_core::config::home(),
        };
        let mut steps: Vec<(Location, String)> = Vec::new();
        let mut at = Some(place.clone());
        while let Some(here) = at {
            if here.path == home && home.parent().is_some() {
                steps.push((here, "~".into()));
                break;
            }
            at = here.parent();
            let name = if at.is_none() && here.path == std::path::Path::new("/") { "/".into() } else { here.name() };
            steps.push((here, name));
        }
        steps.reverse();
        let last = steps.len() - 1;
        let chip = |id: &'static str, which: Icon, color: Hsla, text: String| {
            div()
                .id(id)
                .flex()
                .flex_none()
                .items_center()
                .gap_1()
                .px_1p5()
                .h(px(20.))
                .rounded(ui.inner())
                .bg(color.opacity(0.16))
                .text_color(color)
                .child(icon(which, px(13.), color))
                .child(SharedString::from(text))
        };
        let host = place
            .source
            .is_remote()
            .then(|| chip("host", icon_of(&place.source), ui.remote, place.source.label().to_string()));
        let locked = yonder(cx).hub.locks.has(&place.source).then(|| {
            chip("read-only", Icon::lock, ui.warning, "Read-only".into())
                .tooltip(tip(format!(
                    "Yonder changes nothing on this {}. Click to switch that off.",
                    place.source.kind()
                )))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(|_, window, cx| window.dispatch_action(Box::new(crate::commands::ReadOnly), cx))
        });
        let branch = folder.read(cx).git.clone().filter(|_| folder.read(cx).loading.is_none()).map(|git| {
            let mut text = git.branch.clone();
            if git.ahead > 0 {
                text += &format!(" ↑{}", git.ahead);
            }
            if git.behind > 0 {
                text += &format!(" ↓{}", git.behind);
            }
            let about = match (git.ahead, git.behind) {
                (0, 0) => format!("Branch {}", git.branch),
                (a, 0) => format!("Branch {}, {a} ahead", git.branch),
                (0, b) => format!("Branch {}, {b} behind", git.branch),
                (a, b) => format!("Branch {}, {a} ahead and {b} behind", git.branch),
            };
            let on = folder.read(cx).filter.read(cx).text() == "git:any";
            let folder = folder.clone();
            chip("branch", Icon::branch, if on { ui.accent } else { ui.muted }, String::new())
                .child(div().max_w(px(150.)).truncate().child(text))
                .tooltip(tip(format!("{about}. Click for only what is new or changed.")))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(move |_, _, cx| {
                    folder.update(cx, |f, cx| f.set_filter(if on { "" } else { "git:any" }, cx));
                })
        });
        let admin = place.source.is_root().then(|| {
            div()
                .id("end-admin")
                .flex()
                .flex_none()
                .items_center()
                .gap_1()
                .px_1p5()
                .h(px(20.))
                .rounded(ui.inner())
                .bg(ui.warning.opacity(0.2))
                .text_color(ui.warning)
                .child(icon(Icon::shield, px(13.), ui.warning))
                .child("Administrator")
                .child(icon(Icon::close, px(11.), ui.warning))
                .tooltip(tip("Give the administrator's rights back"))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(|this, _, _, cx| this.folder().clone().update(cx, |f, cx| f.toggle_admin(cx))))
        });
        // The end of a long path is what matters, so that is what stays in sight.
        self.path_scroll.scroll_to_item(2 * last);
        let steps: Vec<_> = steps
            .into_iter()
            .enumerate()
            .flat_map(|(i, (place, name))| {
                let folder = folder.clone();
                let target = place.clone();
                let step = div()
                    .id(("step", i))
                    .flex_none()
                    .max_w(px(260.))
                    .truncate()
                    .px_1()
                    .h(px(22.))
                    .flex()
                    .items_center()
                    .rounded(ui.inner())
                    .text_color(if i == last { ui.text } else { ui.muted })
                    .hover(|d| d.bg(ui.hover).text_color(ui.text))
                    .child(name)
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(move |_, window, cx| {
                        if i == last {
                            window.dispatch_action(Box::new(crate::commands::GoTo), cx);
                        } else {
                            folder.update(cx, |f, cx| f.go(target.clone(), cx));
                        }
                    });
                let gap = (i > 0).then(|| icon(Icon::right, px(10.), ui.muted.opacity(0.7)).into_any_element());
                gap.into_iter().chain([drop_target(step, place, ui).into_any_element()])
            })
            .collect();
        div()
            .id("path")
            .flex()
            .flex_1()
            .min_w(px(60.))
            .items_center()
            .gap(px(3.))
            .h(px(28.))
            .px_1p5()
            .rounded(ui.radius)
            .bg(ui.field)
            .border_1()
            .border_color(if place.source.is_root() { ui.warning.opacity(0.7) } else { ui.border })
            .cursor_text()
            .on_click(|_, window, cx| window.dispatch_action(Box::new(crate::commands::GoTo), cx))
            .children(admin)
            .children(host)
            .children(locked)
            .child(
                div()
                    .id("steps")
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    .gap(px(1.))
                    .overflow_x_scroll()
                    .track_scroll(&self.path_scroll)
                    .children(steps),
            )
            .children(branch)
    }

    fn tools(&self, window: &Window, ui: &Rc<Ui>, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let folder = self.folder().read(cx);
        let input = folder.filter.clone();
        let focused = input.focus_handle(cx).is_focused(window);
        let filtered = folder.is_filtered();
        let (list, hidden) = (folder.layout == Layout::List, folder.hidden);
        let (back, forward) = (folder.can_go_back(), folder.can_go_forward());
        let layout = if list { ("as_grid", Icon::grid) } else { ("as_list", Icon::list) };
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap_1()
            .px_2()
            .py(px(6.))
            .child(command_tool("back", Icon::back, false, back, ui))
            .child(command_tool("forward", Icon::forward, false, forward, ui))
            .child(self.path(ui, cx))
            .child(
                field(ui, focused)
                    .ml_1()
                    .w(if focused || filtered { px(210.) } else { px(116.) })
                    .when(filtered, |d| d.border_color(ui.accent))
                    .id("filter")
                    .tooltip(tip_for("filter"))
                    .child(icon(Icon::filter, px(14.), if filtered { ui.accent } else { ui.muted }))
                    .child(input)
                    .when(filtered, |d| {
                        d.child(
                            tool("clear-filter", Icon::close, false, ui)
                                .size(px(18.))
                                .aria_label("Clear the filter")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.folder().clone().update(cx, |f, cx| f.clear_filter(cx))
                                })),
                        )
                    }),
            )
            .child(command_tool("toggle_hidden", Icon::eye, hidden, true, ui))
            .child(command_tool(layout.0, layout.1, false, true, ui))
            .child(tool("more", Icon::more, false, ui).aria_label("More").tooltip(tip("More")).on_click(cx.listener(
                |this, e: &ClickEvent, window, cx| {
                    this.folder().clone().update(cx, |f, cx| menu::for_folder(f, e.position(), window, cx));
                },
            )))
    }

    fn status(&self, ui: &Rc<Ui>, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let folder = self.folder().read(cx);
        let shown = folder.order.len();
        let mut left = match folder.picked {
            _ if folder.problem.is_some() && shown == 0 => String::new(),
            0 => text::items(shown),
            1 if shown == 1 => "1 item".into(),
            n => format!("{} of {} selected", text::count(n), text::items(shown)),
        };
        if folder.picked > 0 && folder.picked_bytes > 0 {
            left += &format!(", {}", text::size(folder.picked_bytes));
        }
        let hidden = folder.hidden_files;
        if !folder.hidden && hidden > 0 && folder.picked == 0 {
            left += &format!(", {} hidden", text::count(hidden));
        }
        if folder.is_measuring() {
            left += ", adding up sizes…";
        }
        if let Some(git) = folder.git.as_ref().filter(|_| folder.picked == 0) {
            if git.busy() > 0 {
                left += &format!(", {} changed in Git", text::count(git.busy()));
            }
            if git.deleted > 0 {
                left += &format!(", {} of them deleted", text::count(git.deleted));
            }
        }
        let right = folder.space.map(|s| format!("{} free", text::size(s.free)));
        let speed = folder.fs.as_ref().and_then(|f| f.latency()).map(|l| format!("{} ms away", l.as_millis().max(1)));
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap_3()
            .h(px(26.))
            .px_3()
            .border_t_1()
            .border_color(ui.border)
            .text_size(ui.small())
            .text_color(ui.muted)
            .child(div().flex_1().min_w_0().truncate().child(left))
            .children(speed)
            .children(right)
    }
}

struct TabGhost(SharedString);

impl Render for TabGhost {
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

pub fn icon_of(source: &Source) -> Icon {
    match source {
        Source::Local { .. } => Icon::disk,
        Source::Ssh { .. } => Icon::server,
        Source::Docker { .. } => Icon::container,
        Source::S3 { .. } => Icon::bucket,
    }
}

/// The icon and colour that say what kind of place it is.
pub fn mark_of(place: &Location, ui: &Ui) -> (Icon, Hsla) {
    if place.source.is_root() {
        return (Icon::shield, ui.warning);
    }
    if place.source.is_remote() {
        return (icon_of(&place.source), ui.remote);
    }
    let is = |dir: Option<std::path::PathBuf>| dir.is_some_and(|d| d == place.path);
    let which = if place.source == Source::LOCAL && place.path == yonder_core::config::home() {
        Icon::home
    } else if is(dirs::desktop_dir()) {
        Icon::desktop
    } else if is(dirs::download_dir()) {
        Icon::download
    } else if is(dirs::document_dir()) {
        Icon::document
    } else if is(dirs::picture_dir()) {
        Icon::image
    } else {
        Icon::folder
    };
    (which, ui.folder)
}

impl Render for Pane {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let ui = ui(cx);
        let folder = self.folder().clone();
        let root = folder.read(cx).place().source.is_root();
        let me = cx.entity_id();
        div()
            .id("pane")
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .h_full()
            .capture_any_mouse_down(cx.listener(move |_, _, window, cx| {
                if let Some(shell) = Shell::of(window) {
                    cx.defer(move |cx| shell.update(cx, |shell, cx| shell.lead(me, cx)));
                }
            }))
            // Someone with an administrator's rights should see that all the time.
            .when(root, |d| d.border_2().border_color(ui.warning.opacity(0.7)))
            .when(self.tabs.len() > 1 || self.beside_tabs, |d| d.child(self.tab_row(&ui, cx)))
            .child(self.tools(window, &ui, cx))
            .child(div().flex_1().min_h_0().bg(ui.sheet(ui.background)).child(folder))
            .child(self.status(&ui, cx))
    }
}

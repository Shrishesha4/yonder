//! One half of the window: its tabs, the path, the open folder and a line about it.

use crate::folder::{Folder, FolderEvent};
use crate::folder_view::drop_target;
use crate::icons::{Icon, icon};
use crate::menu;
use crate::shell::Shell;
use crate::state::{Yonder, yonder};
use crate::style::{Ui, ui};
use crate::widgets::{Hint, Seen, command_tool, field, tip, tip_for, tool};
use gpui::{prelude::*, *};
use std::cell::RefCell;
use std::rc::Rc;
use yonder_core::config::{self, View};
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
    path_end: End,
    bar_end: End,
}

impl EventEmitter<PaneEvent> for Pane {}

/// How much fits above the files
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Room {
    /// Hardly anything
    Tiny,
    /// Icons, and a short name for the server
    Narrow,
    Middle,
    /// Everything in words
    Wide,
}

/// Keeps the end of a path in sight whenever the path or the room for it changes, and leaves it alone otherwise.
#[derive(Clone, Default)]
struct End {
    scroll: ScrollHandle,
    last: Rc<RefCell<(Option<Location>, Pixels)>>,
}

impl End {
    fn keep(&self, end: &Location, item: usize) {
        let now = (Some(end.clone()), self.scroll.bounds().size.width);
        if *self.last.borrow() != now {
            self.scroll.scroll_to_item(item);
            self.last.replace(now);
        }
    }

    /// Whether it is as it should be. Otherwise the next frame puts it right.
    fn is_settled(&self) -> bool {
        self.last.borrow().1 == self.scroll.bounds().size.width
    }

    /// Shows that more is to the left of what is in sight.
    fn shade(&self, back: Hsla) -> impl IntoElement + use<> {
        let this = self.clone();
        let paint = move |b: Bounds<Pixels>, _: (), window: &mut Window, _: &mut App| {
            // What was kept in sight was for another width.
            if !this.is_settled() {
                window.request_animation_frame();
            }
            // Where there is only room for a few letters, they matter more.
            if this.scroll.offset().x < px(0.) && this.scroll.bounds().size.width > px(90.) {
                let fade = linear_gradient(90., linear_color_stop(back, 0.3), linear_color_stop(back.opacity(0.), 1.));
                window.paint_quad(fill(b, fade));
            }
        };
        canvas(|_, _, _| {}, paint).absolute().top_0().left_0().h_full().w(px(22.))
    }
}

/// Keeps a closed tab for those who want it back.
fn remember(folder: &Entity<Folder>, cx: &mut App) {
    let view = folder.read(cx).view(String::new(), cx);
    let closed = &mut cx.global_mut::<Yonder>().closed;
    closed.push(view);
    if closed.len() > 30 {
        closed.remove(0);
    }
}

/// Tabs can be dragged to another place in the row.
struct TabDrag(usize, EntityId);

impl Pane {
    pub fn new(views: &[View], active: usize, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut this = Self {
            beside_tabs: false,
            tabs: Vec::new(),
            active: 0,
            next: 0,
            path_end: End::default(),
            bar_end: End::default(),
        };
        for view in views {
            this.add(view, true, window, cx);
        }
        this.active = active.min(this.tabs.len().saturating_sub(1));
        this
    }

    /// Whether nothing asks for another frame.
    #[cfg(feature = "tour")]
    pub fn is_settled(&self) -> bool {
        self.path_end.is_settled() && self.bar_end.is_settled()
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
        remember(&folder, cx);
        if self.active > at || self.active == self.tabs.len() {
            self.active -= 1;
        }
        self.focus(window, cx);
        cx.emit(PaneEvent::Moved);
        cx.notify();
    }

    /// Puts the home folder in the place of the last tab, so that the window stays. False if it was there already.
    pub fn start_over(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let folder = self.folder().clone();
        let (home, old) = (Location::local(config::home()), folder.read(cx));
        if old.heading().is_same_place(&home) && !old.is_filtered() {
            return false;
        }
        let view = View { place: home, filter: String::new(), ..old.view(String::new(), cx) };
        remember(&folder, cx);
        self.tabs.clear();
        self.add(&view, true, window, cx);
        true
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
                    .min_w(ui.px(64.))
                    .max_w(ui.px(210.))
                    .h(ui.px(28.))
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
                    .child(icon(which, ui.px(14.), if on { color } else { color.opacity(0.7) }))
                    .child(div().flex_1().min_w_0().truncate().child(name))
                    .when(at < 9, |d| d.child(Hint::Inline(crate::commands::tab_key(at))))
                    .child(
                        tool("close", Icon::close, false, ui)
                            .aria_label("Close tab")
                            .size(ui.px(18.))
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
        div().flex().flex_none().items_center().gap_1().px_2().pt(ui.px(6.)).children(tabs).child(command_tool(
            "new_tab",
            Icon::plus,
            false,
            true,
            ui,
        ))
    }

    /// The path as places to click and to drop files on.
    fn path(&self, room: Room, ui: &Rc<Ui>, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let folder = self.folder().clone();
        let place = folder.read(cx).heading().clone();
        let home = self.home(cx);
        let mut steps: Vec<(Location, String)> = Vec::new();
        for here in place.way() {
            let above_home = home.starts_with(&here.path) && here.path != home && place.path.starts_with(&home);
            let top = steps.is_empty();
            let name = match here.path == home && home.parent().is_some() {
                true => "~".into(),
                false if here.path == std::path::Path::new("/") => "/".into(),
                false => here.name(),
            };
            // The folders between the top and home only fill the line. The path bar shows them.
            if !above_home || (top && room >= Room::Middle) {
                steps.push((here, name));
            }
        }
        let last = steps.len() - 1;
        let chip = |id: &'static str, which: Icon, color: Hsla, text: Option<(String, f32)>| {
            div()
                .id(id)
                .seen(id)
                .flex()
                .flex_none()
                .items_center()
                .gap_1()
                .px(px(if text.is_some() { 6. } else { 4. }))
                .h(ui.px(20.))
                .rounded(ui.inner())
                .bg(color.opacity(0.16))
                .text_color(color)
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(icon(which, ui.px(13.), color))
                .children(text.map(|(text, most)| div().max_w(ui.px(most)).truncate().child(text)))
        };
        let words = room == Room::Wide;
        let host = place.source.is_remote().then(|| {
            let name = place.source.label();
            let most = match room {
                Room::Wide => Some(180.),
                Room::Middle => Some(110.),
                Room::Narrow => Some(74.),
                Room::Tiny => None,
            };
            let (target, folder) = (crate::folder::top(&place), folder.clone());
            chip("host", icon_of(&place.source), ui.remote, most.map(|most| (name.clone(), most)))
                .tooltip(tip(format!("{name}. Click for its top folder, /")))
                .on_click(move |_, _, cx| folder.update(cx, |f, cx| f.go(target.clone(), cx)))
        });
        let locked = yonder(cx).hub.locks.has(&place.source).then(|| {
            chip("read-only", Icon::lock, ui.warning, words.then(|| ("Read-only".into(), 200.)))
                .tooltip(tip(format!(
                    "Read-only: Yonder changes nothing on this {}. Click to switch that off.",
                    place.source.kind()
                )))
                .on_click(|_, window, cx| window.dispatch_action(Box::new(crate::commands::ReadOnly), cx))
        });
        // On a server, its name needs the room more.
        let least = if place.source.is_remote() { Room::Middle } else { Room::Narrow };
        let git = folder.read(cx).git.clone().filter(|_| folder.read(cx).loading.is_none() && room >= least);
        let branch = git.map(|git| {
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
            let color = if on { ui.accent } else { ui.muted };
            let text = (room >= Room::Middle).then_some((text, if words { 150. } else { 80. }));
            chip("branch", Icon::branch, color, text)
                .tooltip(tip(format!("{about}. Click for only what is new or changed.")))
                .on_click(move |_, _, cx| {
                    folder.update(cx, |f, cx| f.set_filter(if on { "" } else { "git:any" }, cx));
                })
        });
        let admin = place.source.is_root().then(|| {
            chip("end-admin", Icon::shield, ui.warning, words.then(|| ("Administrator".into(), 200.)))
                .child(icon(Icon::close, ui.px(11.), ui.warning))
                .tooltip(tip("Administrator mode. Click to give the rights back."))
                .on_click(cx.listener(|this, _, _, cx| this.folder().clone().update(cx, |f, cx| f.toggle_admin(cx))))
        });
        self.path_end.keep(&place, 2 * last);
        let steps: Vec<_> = steps
            .into_iter()
            .enumerate()
            .flat_map(|(i, (place, name))| {
                let folder = folder.clone();
                let target = place.clone();
                let step = div()
                    .id(("step", i))
                    .flex_none()
                    .map(|d| if i == last { d.max_w_full() } else { d.max_w(ui.px(260.)) })
                    .truncate()
                    .px_1()
                    .h(ui.px(22.))
                    .flex()
                    .items_center()
                    .rounded(ui.inner())
                    .text_color(if i == last { ui.text } else { ui.muted })
                    .hover(|d| d.bg(ui.hover).text_color(ui.text))
                    .child(div().min_w_0().truncate().child(name))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(move |_, window, cx| {
                        if i == last {
                            window.dispatch_action(Box::new(crate::commands::GoTo), cx);
                        } else {
                            folder.update(cx, |f, cx| f.go(target.clone(), cx));
                        }
                    });
                let gap = (i > 0).then(|| icon(Icon::right, ui.px(10.), ui.muted.opacity(0.7)).into_any_element());
                gap.into_iter().chain([drop_target(step, place, ui).into_any_element()])
            })
            .collect();
        div()
            .id("path")
            .seen("path")
            .flex()
            .flex_1()
            .min_w(ui.px(60.))
            .overflow_hidden()
            .items_center()
            .gap(px(3.))
            .h(ui.px(28.))
            .px(px(4.))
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
                    .relative()
                    .flex_1()
                    .min_w_0()
                    .seen("steps")
                    .child(
                        div()
                            .id("steps")
                            .flex()
                            .w_full()
                            .items_center()
                            .gap(px(1.))
                            .overflow_x_scroll()
                            .track_scroll(&self.path_end.scroll)
                            .children(steps),
                    )
                    .child(self.path_end.shade(ui.field)),
            )
            .children(branch)
            .relative()
            .child(Hint::End("go_to"))
    }

    fn home(&self, cx: &App) -> std::path::PathBuf {
        let folder = self.folder().read(cx);
        let source = &folder.heading().source;
        match &folder.fs {
            Some(fs) => fs.home(),
            None if source.host().is_some() => "~".into(),
            None if source.is_remote() => "/".into(),
            None => yonder_core::config::home(),
        }
    }

    /// The whole way from the top of the disk or server to what is open here, and to the file that is selected in it.
    fn path_bar(&self, ui: &Rc<Ui>, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let folder = self.folder().clone();
        let place = folder.read(cx).heading().clone();
        let home = self.home(cx);
        let mut way = place.way();
        if !way[0].path.has_root() {
            way.insert(0, crate::folder::top(&place));
        }
        let picked = folder.read(cx).the_one();
        let count = way.len() + picked.is_some() as usize;
        // The top doesn't scroll away, so that it is always one click to `/`.
        let end = picked.as_ref().map_or(&place, |(one, _)| one);
        self.bar_end.keep(end, 2 * count.saturating_sub(2));
        let step = |i: usize, name: String, which: Icon, color: Hsla| {
            div()
                .id(("way", i))
                .seen(&format!("way-{i}"))
                .flex()
                .flex_none()
                .items_center()
                .gap_1()
                .px_1()
                .h(ui.px(20.))
                .rounded(ui.inner())
                .child(icon(which, ui.px(12.), color))
                .child(div().max_w(ui.px(180.)).truncate().child(name))
        };
        let gap = |i: usize| (i > 0).then(|| icon(Icon::right, ui.px(9.), ui.muted.opacity(0.7)).into_any_element());
        let mut steps: Vec<AnyElement> = Vec::new();
        for (i, here) in way.iter().enumerate() {
            let (name, which, color) = match i {
                0 => {
                    let color = if here.source.is_remote() { ui.remote } else { ui.muted };
                    (yonder(cx).top_of(&here.source), icon_of(&here.source), color)
                }
                _ if here.path == home => {
                    (yonder_core::text::show(home.file_name().unwrap_or("~".as_ref())), Icon::home, ui.folder)
                }
                _ => (here.name(), Icon::folder, ui.folder),
            };
            let (go, menu, last) = (here.clone(), here.clone(), i + 1 == count);
            let folder = folder.clone();
            let step = step(i, name, which, color)
                .when(last, |d| d.text_color(ui.text))
                .hover(|d| d.bg(ui.hover).text_color(ui.text))
                .tooltip(tip(yonder(cx).short(here)))
                .on_click(move |e: &ClickEvent, window, cx| match e.modifiers().secondary(cx) {
                    true => Shell::go(go.clone(), true, window, cx),
                    false => folder.update(cx, |f, cx| f.go(go.clone(), cx)),
                })
                .on_mouse_down(MouseButton::Right, move |e, window, cx| {
                    menu::for_place(&menu, e.position, window, cx);
                });
            steps.extend(gap(i));
            steps.push(drop_target(step, here.clone(), ui).into_any_element());
        }
        if let Some((one, entry)) = picked {
            let class = match entry.is_dir() {
                true => yonder_core::entry::Class::Folder,
                false => yonder_core::entry::class_of(one.path.file_name().unwrap_or_default().as_encoded_bytes()),
            };
            steps.extend(gap(count - 1));
            let step = step(count - 1, one.name(), crate::icons::of_class(class), ui.class(class));
            steps.push(step.text_color(ui.text).into_any_element());
        }
        let rest = steps.split_off(steps.len().min(2));
        div()
            .relative()
            .seen("path-bar")
            .flex()
            .flex_none()
            .w_full()
            .items_center()
            .h(ui.px(24.))
            .px_2()
            .border_t_1()
            .border_color(ui.border)
            .text_size(ui.small())
            .text_color(ui.muted)
            .children(steps)
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .id("way")
                            .flex()
                            .w_full()
                            .items_center()
                            .overflow_x_scroll()
                            .track_scroll(&self.bar_end.scroll)
                            .children(rest),
                    )
                    .child(self.bar_end.shade(ui.bar)),
            )
    }

    /// What is above the files. How much of it is said in words depends on the room there is.
    fn tools(&self, ui: &Rc<Ui>, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let (me, ui_there) = (cx.entity(), ui.clone());
        container_query(move |size, window, cx| {
            me.update(cx, |this, cx| this.tool_row(size.width / ui_there.px(100.) * 100., window, &ui_there, cx))
        })
        .flex_none()
        .w_full()
        .h(ui.px(40.))
    }

    fn tool_row(&self, width: f32, window: &Window, ui: &Rc<Ui>, cx: &mut Context<Self>) -> AnyElement {
        let folder = self.folder().read(cx);
        let input = folder.filter.clone();
        let focused = input.focus_handle(cx).is_focused(window);
        let filtered = folder.is_filtered();
        let hidden = folder.hidden;
        let (back, forward) = (folder.can_go_back(), folder.can_go_forward());
        let layout = folder.layout;
        let room = match width {
            w if w >= 660. => Room::Wide,
            w if w >= 480. => Room::Middle,
            w if w >= 300. => Room::Narrow,
            _ => Room::Tiny,
        };
        let filter = (room >= Room::Middle || focused || filtered).then(|| {
            // Five buttons and the gaps take the rest.
            let wide = if focused || filtered { ((width - 180.) * 0.58).clamp(80., 210.) } else { 116. };
            field(ui, focused)
                .ml_1()
                .flex_none()
                .overflow_hidden()
                .w(ui.px(wide))
                .when(filtered, |d| d.border_color(ui.accent))
                .id("filter")
                .seen("filter")
                .tooltip(tip_for("filter"))
                .child(icon(Icon::filter, ui.px(14.), if filtered { ui.accent } else { ui.muted }))
                .child(input)
                .relative()
                .child(Hint::End("filter"))
                .when(filtered, |d| {
                    d.child(
                        tool("clear-filter", Icon::close, false, ui)
                            .size(ui.px(18.))
                            .aria_label("Clear the filter")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.folder().clone().update(cx, |f, cx| f.clear_filter(cx))
                            })),
                    )
                })
                .into_any_element()
        });
        let filter = filter.unwrap_or_else(|| {
            let tool = command_tool("filter", Icon::filter, false, true, ui);
            tool.seen("filter").into_any_element()
        });
        let roomy = room > Room::Tiny;
        div()
            .flex()
            .size_full()
            .items_center()
            .gap_1()
            .px_2()
            .when(roomy, |d| {
                d.child(command_tool("back", Icon::back, false, back, ui)).child(command_tool(
                    "forward",
                    Icon::forward,
                    false,
                    forward,
                    ui,
                ))
            })
            .child(self.path(room, ui, cx))
            .child(filter)
            .when(roomy, |d| {
                d.child(command_tool("toggle_hidden", Icon::eye, hidden, true, ui)).child(
                    tool("layout", crate::views::sign(layout).1, false, ui)
                        .seen("layout")
                        .aria_label("How the files are shown")
                        .tooltip(tip("How the files are shown"))
                        .on_click(cx.listener(move |_, e: &ClickEvent, window, cx| {
                            menu::layouts(layout, e.position(), window, cx)
                        })),
                )
            })
            .child(tool("more", Icon::more, false, ui).seen("more").aria_label("More").tooltip(tip("More")).on_click(
                cx.listener(|this, e: &ClickEvent, window, cx| {
                    this.folder().clone().update(cx, |f, cx| menu::for_folder(f, e.position(), window, cx));
                }),
            ))
            .into_any_element()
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
            .h(ui.px(26.))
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
    } else if place.path == std::path::Path::new("/") {
        Icon::disk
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
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let ui = ui(cx);
        let bar = yonder(cx).settings.look.path_bar;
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
            .child(self.tools(&ui, cx))
            .child(div().flex_1().min_h_0().bg(ui.sheet(ui.background)).child(folder))
            .when(bar, |d| d.child(self.path_bar(&ui, cx)))
            .child(self.status(&ui, cx))
    }
}

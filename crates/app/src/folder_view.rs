//! How an open folder looks: a list or a grid, or why there is nothing to see.

use crate::commands::*;
use crate::folder::{Folder, Which};
use crate::icons::{self, Icon, icon};
use crate::menu;
use crate::shell::Shell;
use crate::state::{Yonder, yonder};
use crate::style::{Ui, ui};
use crate::system;
use crate::thumbs;
use crate::widgets::{Look, button, running, scrollbar, tip};
use gpui::{prelude::*, *};
use std::rc::Rc;
use std::time::Duration;
use yonder_core::config::Layout;
use yonder_core::entry::{BROKEN, CLOUD, Class};
use yonder_core::git::Mark;
use yonder_core::ops::Action as Work;
use yonder_core::sort::SortKey;
use yonder_core::text::{self, Clock};
use yonder_core::{Entry, Location};

/// What is carried along while dragging. The files themselves are in the shared state, because working them out for every
/// row that is drawn would be a waste.
pub struct Dragged;

pub struct Ghost {
    name: SharedString,
    count: usize,
    at: Point<Pixels>,
}

impl Render for Ghost {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let ui = ui(cx);
        let box_ = ui.floating().rounded(ui.radius).flex().items_center().gap_1p5().px_2().py_1();
        let more = (self.count > 1).then(|| {
            div()
                .px_1p5()
                .rounded_full()
                .bg(ui.accent)
                .text_color(ui.on_accent)
                .text_size(ui.small())
                .child(self.count.to_string())
        });
        div()
            .pl(self.at.x + px(10.))
            .pt(self.at.y + px(8.))
            .font_family(ui.font.clone())
            .text_size(ui.size)
            .text_color(ui.text)
            .child(
                box_.opacity(0.92).child(div().max_w(ui.px(220.)).truncate().child(self.name.clone())).children(more),
            )
    }
}

/// Starts carrying files. Gives what is shown at the pointer.
pub fn carry(items: Vec<Location>, at: Point<Pixels>, cx: &mut App) -> Entity<Ghost> {
    let name = items.first().map(|i| i.name()).unwrap_or_default().into();
    let count = items.len();
    cx.global_mut::<Yonder>().dragged = Rc::new(items);
    cx.new(|_| Ghost { name, count, at })
}

/// Lets go of what was carried from one of our windows.
pub fn drop_here(into: Location, window: &mut Window, cx: &mut App) {
    let items = std::mem::take(&mut cx.global_mut::<Yonder>().dragged);
    let there = |i: &&Location| i.parent().is_some_and(|p| p.is_same_place(&into)) || i.is_same_place(&into);
    let items: Vec<Location> = items.iter().filter(|i| !there(i)).cloned().collect();
    // Within one computer files move, as they do everywhere, and to another they are copied. The key turns it round.
    let same = items.iter().all(|i| i.source.same_machine(&into.source));
    let action = if same != window.modifiers().alt { Work::Move } else { Work::Copy };
    crate::jobs::start_asking(yonder_core::ops::Task::new(action, items, Some(into)), cx);
}

pub fn drop_paths(paths: &ExternalPaths, into: Location, cx: &mut App) {
    let items = paths.paths().iter().map(Location::local).collect();
    crate::jobs::start_asking(yonder_core::ops::Task::new(Work::Copy, items, Some(into)), cx);
}

pub fn drop_target<E: InteractiveElement + Styled>(element: E, into: Location, ui: &Rc<Ui>) -> E {
    let (color, other) = (ui.accent.opacity(0.22), into.clone());
    element
        .drag_over::<Dragged>(move |style, _, _, _| style.bg(color))
        .drag_over::<ExternalPaths>(move |style, _, _, _| style.bg(color))
        .on_drop::<Dragged>(move |_, window, cx| drop_here(into.clone(), window, cx))
        .on_drop::<ExternalPaths>(move |paths, _, cx| drop_paths(paths, other.clone(), cx))
}

pub(crate) struct Widths {
    whole: Pixels,
    relative: bool,
    modified: Option<Pixels>,
    size: Option<Pixels>,
    kind: Option<Pixels>,
}

impl Widths {
    pub(crate) fn name_only(width: Pixels) -> Self {
        Self { whole: width, relative: true, modified: None, size: None, kind: None }
    }

    fn fit(width: Pixels, ui: &Ui, relative: bool) -> Self {
        let em = ui.size / px(13.);
        Self {
            whole: width,
            relative,
            size: (width > px(330.) * em).then_some(px(72.) * em),
            modified: (width > px(430.) * em).then_some(px(if relative { 104. } else { 126. }) * em),
            kind: (width > px(600.) * em).then_some(px(84.) * em),
        }
    }
}

impl Folder {
    pub(crate) fn header(&self, widths: &Widths, ui: &Rc<Ui>, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let cell = |key: SortKey, name: &'static str, width: Option<Pixels>, right: bool| {
            let on = self.sort.key == key;
            let arrow = if self.sort.descending { Icon::open } else { Icon::up };
            let mark = on.then(|| match arrow {
                Icon::up => {
                    icon(Icon::open, ui.px(10.), ui.muted).with_transformation(Transformation::rotate(percentage(0.5)))
                }
                _ => icon(Icon::open, ui.px(10.), ui.muted),
            });
            div()
                .id(name)
                .role(Role::ColumnHeader)
                .flex()
                .items_center()
                .gap_1()
                .h_full()
                .map(|d| match width {
                    Some(w) => d.w(w).flex_none(),
                    None => d.flex_1().min_w_0(),
                })
                .when(right, |d| d.justify_end())
                .when(on, |d| d.text_color(ui.text))
                .hover(|d| d.text_color(ui.text))
                .child(name)
                .children(mark)
                .on_click(cx.listener(move |this, _, _, cx| this.sort_by(key, cx)))
        };
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap_3()
            .h(ui.px(26.))
            // As in the rows: their margin, their padding, and the icon with its gap
            .pl(ui.px(6.)
                + ui.px(8.)
                + px(17.) * (ui.size / px(13.))
                + ui.px(9.)
                + ui.px(if self.layout == Layout::Tree { 15. } else { 0. }))
            .pr(ui.px(6.) + ui.px(12.))
            .text_size(ui.small())
            .text_color(ui.muted)
            .border_b_1()
            .border_color(ui.border)
            .child(cell(SortKey::Name, "Name", None, false))
            .children(widths.modified.map(|w| cell(SortKey::Modified, "Changed", Some(w), false)))
            .children(widths.kind.map(|w| cell(SortKey::Kind, "Kind", Some(w), false)))
            .children(widths.size.map(|w| cell(SortKey::Size, "Size", Some(w), true)))
    }

    /// The parts of a row or tile that react to the pointer, which are the same for both.
    pub(crate) fn reacting(
        &self,
        base: Stateful<Div>,
        row: usize,
        i: usize,
        entry: Entry,
        ui: &Rc<Ui>,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let place = self.location(i);
        let this = cx.entity();
        let base = base
            .role(Role::ListItem)
            .aria_label(text::show(self.listing.leaf(i)))
            .aria_selected(self.is_selected(i))
            .aria_position_in_set(row + 1)
            .aria_size_of_set(self.order.len())
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                    // Otherwise the empty space behind it would take this as a click on nothing.
                    cx.stop_propagation();
                    window.focus(&this.focus, cx);
                    if e.modifiers.secondary(cx) {
                        this.toggle(row, cx);
                    } else if e.modifiers.shift {
                        this.extend_to(row, cx);
                    } else if !this.is_selected(i) {
                        this.pick_only(row, cx);
                    }
                }),
            )
            .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                let m = e.modifiers();
                if m.secondary(cx) || m.shift {
                    return;
                }
                match e.click_count() {
                    2 => this.open_chosen(false, window, cx),
                    1 => this.pick_only(row, cx),
                    _ => {}
                }
            }))
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(move |this, _, window, cx| {
                    this.pick_only(row, cx);
                    this.open_chosen(true, window, cx);
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                    window.focus(&this.focus, cx);
                    if !this.is_selected(i) {
                        this.pick_only(row, cx);
                    }
                    cx.stop_propagation();
                    menu::for_files(this, e.position, window, cx);
                }),
            )
            .on_drag(Dragged, move |_, at, _, cx| {
                let items = this.read(cx).chosen_places();
                carry(items, at, cx)
            })
            .external_drag_payload::<Dragged>(|_, _, cx| {
                let items = yonder(cx).dragged.clone();
                let local: Vec<_> = items
                    .iter()
                    .filter(|i| i.source == yonder_core::Source::LOCAL)
                    .map(|i| (i.path.clone(), i.path.is_dir()))
                    .collect();
                (!local.is_empty()).then(|| ExternalDragPayload::Files(FileDragPaths::new(local)))
            });
        if !entry.is_dir() || self.is_selected(i) {
            return base;
        }
        // Over a folder, only that one lights up, and not the list around it too.
        drop_target(base, place, ui).when(cx.has_active_drag(), |d| d.block_mouse_except_scroll())
    }

    pub(crate) fn picture(&self, i: usize, entry: Entry, size: Pixels, selected: bool, ui: &Rc<Ui>) -> Svg {
        let class = self.listing.class(i);
        let which = if entry.flags & BROKEN != 0 { Icon::link } else { icons::of_class(class) };
        let color = if entry.flags & BROKEN != 0 {
            ui.danger
        } else if selected {
            ui.on_selection
        } else {
            ui.class(class)
        };
        icon(which, size, color)
    }

    pub(crate) fn name(&self, i: usize, ui: &Rc<Ui>) -> AnyElement {
        match &self.renaming {
            Some(r) if r.name == self.listing.name(i) => div()
                .flex_1()
                .min_w_0()
                .px_1()
                .ml(px(-5.))
                .rounded(ui.inner())
                .bg(ui.field)
                .text_color(ui.text)
                .border_1()
                .border_color(ui.accent)
                // Clicks in the field are not clicks on the file.
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(r.input.clone())
                .into_any_element(),
            _ => div()
                .flex_shrink_1()
                .min_w_0()
                .truncate()
                .text_ellipsis_middle()
                .child(text::show(self.listing.leaf(i)))
                .into_any_element(),
        }
    }

    /// What rows and tiles of all kinds have in common: how the selection, the cursor and faint files look
    pub(crate) fn spot(
        &self,
        row: usize,
        i: usize,
        entry: Entry,
        active: bool,
        ui: &Rc<Ui>,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let selected = self.is_selected(i);
        let cut = is_cut(self, i, cx);
        let faint = entry.is_hidden() || self.mark_of(i) == Some(Mark::Ignored);
        let line = ui.accent.opacity(if self.cursor == Some(row) && !selected && active { 0.7 } else { 0. });
        div()
            .id(row)
            .border_1()
            .border_color(line)
            .text_color(if selected && active { ui.on_selection } else { ui.text })
            .when(selected, |d| d.bg(if active { ui.selection } else { ui.selection_idle }))
            .when(!selected, |d| d.hover(|d| d.bg(ui.hover)))
            .when(cut || faint, |d| d.opacity(if cut { 0.45 } else { 0.62 }))
    }

    /// Its small picture if there is one, within `room`, and otherwise the icon of its kind
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn art(
        &self,
        i: usize,
        entry: Entry,
        room: Size<Pixels>,
        sign: Pixels,
        pixels: u32,
        ui: &Rc<Ui>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let picture = if yonder(cx).settings.files.thumbnails {
            thumbs::get(&self.location(i), &entry, self.listing.class(i), pixels, cx)
        } else {
            None
        };
        let Some(picture) = picture else { return self.picture(i, entry, sign, false, ui).into_any_element() };
        let size = picture.size(0);
        let (w, h) = (size.width.0 as f32, size.height.0 as f32);
        let scale = (room.width / px(w.max(1.))).min(room.height / px(h.max(1.))).min(1.0);
        img(ImageSource::Render(picture)).w(px(w * scale)).h(px(h * scale)).rounded(px(3.)).into_any_element()
    }

    pub(crate) fn row(
        &self,
        row: usize,
        widths: &Widths,
        clock: &Clock,
        active: bool,
        ui: &Rc<Ui>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some((i, entry)) = self.entry(row) else { return Empty.into_any_element() };
        let selected = self.is_selected(i);
        let bright = selected && active;
        let quiet = if bright { ui.on_selection.opacity(0.75) } else { ui.muted };
        let mark = self.mark_of(i);
        let base = self
            .spot(row, i, entry, active, ui, cx)
            .flex()
            .items_center()
            .w(widths.whole - ui.px(6.) * 2.)
            .h(ui.row)
            .mx(ui.px(6.))
            .pl(ui.px(7.))
            .pr(ui.px(11.))
            .gap_3()
            .rounded(ui.inner());
        let size = if entry.is_dir() {
            match self.sizes.get(i).copied().flatten() {
                Some(size) => text::size(size),
                None if self.is_measuring() => "…".into(),
                None => "–".into(),
            }
        } else {
            text::size(entry.size)
        };
        let date = if widths.relative { clock.relative(entry.modified) } else { clock.date(entry.modified) };
        let branch = (self.layout == Layout::Tree).then(|| {
            let turn = if self.is_unfolded(i) { Icon::open } else { Icon::right };
            let arrow = div()
                .id(("branch", row))
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .size(ui.px(18.))
                .ml(ui.px(16.) * self.listing.depth(i) as f32 - ui.px(5.))
                .mr(ui.px(-7.));
            if !entry.is_dir() {
                return arrow;
            }
            arrow
                .rounded(ui.inner())
                .role(Role::Button)
                .aria_label(if self.is_unfolded(i) { "Close this folder" } else { "Open this folder here" })
                .hover(|d| d.bg(ui.hover))
                .child(icon(turn, ui.px(11.), quiet))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |this, _, window, cx| {
                    window.focus(&this.focus, cx);
                    if this.is_unfolded(i) { this.fold(row, cx) } else { this.unfold(row, cx) }
                }))
        });
        let name = div()
            .flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .gap(ui.px(9.))
            .children(branch)
            .child(self.picture(i, entry, px(17.) * (ui.size / px(13.)), bright, ui))
            .child(self.name(i, ui))
            .when(entry.is_link(), |d| d.child(icon(Icon::link, ui.px(11.), quiet)))
            .when(entry.flags & CLOUD != 0, |d| d.child(icon(Icon::cloud, ui.px(12.), quiet)))
            .children(self.signs(i, mark, bright, ui, cx));
        self.reacting(base, row, i, entry, ui, cx)
            .child(name)
            .children(widths.modified.map(|w| div().w(w).flex_none().truncate().text_color(quiet).child(date)))
            .children(
                widths.kind.map(|w| div().w(w).flex_none().truncate().text_color(quiet).child(kind_of(self, i, entry))),
            )
            .children(widths.size.map(|w| div().w(w).flex_none().flex().justify_end().text_color(quiet).child(size)))
            .into_any_element()
    }

    pub(crate) fn tile(
        &self,
        row: usize,
        width: Pixels,
        scale: f32,
        active: bool,
        ui: &Rc<Ui>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some((i, entry)) = self.entry(row) else { return div().w(width).into_any_element() };
        let bright = self.is_selected(i) && active;
        let mark = self.mark_of(i);
        // The text keeps its size, and the picture gets what is left.
        let lines = if scale < 0.9 { 1 } else { 2 };
        let high = ui.px(TILE * scale) - ui.px(8.);
        let below = ui.small() * 1.3 * lines as f32 + ui.px(17.);
        let room = size(width - ui.px(24.), high - below);
        let pixels = if scale > 1.2 { thumbs::LARGE } else { thumbs::USUAL };
        let art = self.art(i, entry, size(room.width, room.height - ui.px(3.)), room.height * 0.72, pixels, ui, cx);
        let base = self
            .spot(row, i, entry, active, ui, cx)
            .relative()
            .flex()
            .flex_col()
            .items_center()
            .w(width - ui.px(8.))
            .h(high)
            .m(px(4.))
            .p(ui.px(5.))
            .gap_1()
            .rounded(ui.radius);
        let renaming = self.renaming.as_ref().is_some_and(|r| r.name == self.listing.name(i));
        let name = if renaming {
            div().w_full().px_1().flex().child(self.name(i, ui)).into_any_element()
        } else {
            div()
                .w_full()
                .text_center()
                .text_size(ui.small())
                .line_height(ui.small() * 1.3)
                .line_clamp(lines)
                .child(text::show(self.listing.leaf(i)))
                .into_any_element()
        };
        self.reacting(base, row, i, entry, ui, cx)
            .child(div().h(room.height).flex().flex_none().items_center().justify_center().child(art))
            .child(name)
            .children(
                self.signs(i, mark, false, ui, cx)
                    .map(|signs| div().absolute().top(px(4.)).right(ui.px(6.)).child(signs)),
            )
            .when(bright, |d| d.text_color(ui.on_selection))
            .into_any_element()
    }

    /// Its colour, whether there is a note, and what Git says
    pub(crate) fn signs(
        &self,
        i: usize,
        mark: Option<Mark>,
        bright: bool,
        ui: &Rc<Ui>,
        cx: &App,
    ) -> Option<impl IntoElement + use<>> {
        let tag = self.tag_of(i, cx);
        let mark = mark.filter(|m| *m != Mark::Ignored);
        if tag.is_none() && mark.is_none() {
            return None;
        }
        let colour = tag.and_then(|t| t.colour).map(|c| {
            div()
                .flex_none()
                .size(ui.px(9.))
                .rounded_full()
                .bg(ui.tag(c))
                .when(bright, |d| d.border_1().border_color(ui.on_selection))
        });
        let note = tag.filter(|t| !t.note.is_empty()).map(|t| {
            div()
                .id(("note", i))
                .flex_none()
                .child(icon(Icon::note, ui.px(12.), if bright { ui.on_selection } else { ui.muted }))
                .tooltip(tip(t.note.clone()))
        });
        let mark = mark.map(|mark| {
            let color = if bright { ui.on_selection } else { ui.mark(mark) };
            div()
                .id(("git", i))
                .flex_none()
                .text_size(ui.small())
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(color)
                .child(mark.letter())
                .tooltip(tip(format!("Git: {}", mark.label())))
        });
        Some(div().flex().flex_none().items_center().gap(ui.px(5.)).children(colour).children(note).children(mark))
    }

    fn list(&mut self, size: Size<Pixels>, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let ui = ui(cx);
        let relative = yonder(cx).settings.files.relative_dates;
        let active = self.focus.contains_focused(window, cx);
        let widths = Rc::new(Widths::fit(size.width, &ui, relative));
        let clock = Clock::default();
        self.columns = 1;
        self.rows_in_sight = (((size.height - ui.px(26.)) / ui.row) as usize).max(1);
        let header = self.header(&widths, &ui, cx);
        let rows = {
            let ui = ui.clone();
            uniform_list(
                "rows",
                self.order.len(),
                cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                    range.map(|row| this.row(row, &widths, &clock, active, &ui, cx)).collect()
                }),
            )
        };
        let handle = self.scroll.0.borrow().base_handle.clone();
        div()
            .flex()
            .flex_col()
            .size_full()
            .child(header)
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .py(px(4.))
                    .child(rows.track_scroll(&self.scroll).size_full())
                    .child(scrollbar("list-scroll", &handle, &ui)),
            )
            .into_any_element()
    }

    fn grid(&mut self, size: Size<Pixels>, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let scale = yonder(cx).settings.look.tiles.scale();
        let ui = ui(cx);
        let columns = (((size.width - px(20.)) / ui.px(116. * scale.powf(0.9))) as usize).max(1);
        self.tiled(size, columns, ui.px(TILE * scale), window, cx, move |this, row, width, active, ui, cx| {
            this.tile(row, width, scale, active, ui, cx)
        })
    }

    /// Rows of tiles of one size, whatever is on them
    pub(crate) fn tiled(
        &mut self,
        size: Size<Pixels>,
        columns: usize,
        high: Pixels,
        window: &mut Window,
        cx: &mut Context<Self>,
        tile: impl Fn(&Self, usize, Pixels, bool, &Rc<Ui>, &mut Context<Self>) -> AnyElement + 'static,
    ) -> AnyElement {
        let ui = ui(cx);
        let active = self.focus.contains_focused(window, cx);
        let width = px(((size.width - px(20.)) / columns as f32 / px(1.)).floor());
        self.columns = columns;
        self.rows_in_sight = ((size.height / high) as usize).max(1);
        let rows = {
            let ui = ui.clone();
            uniform_list(
                "tiles",
                self.order.len().div_ceil(columns),
                cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                    let line = |r: usize, cx: &mut Context<Self>| {
                        let tiles = (0..columns).map(|c| tile(this, r * columns + c, width, active, &ui, cx));
                        div().flex().h(high).px(ui.px(8.)).children(tiles.collect::<Vec<_>>())
                    };
                    range.map(|r| line(r, cx)).collect::<Vec<_>>()
                }),
            )
        };
        let handle = self.scroll.0.borrow().base_handle.clone();
        div()
            .relative()
            .size_full()
            .py(px(4.))
            .child(rows.track_scroll(&self.scroll).size_full())
            .child(scrollbar("grid-scroll", &handle, &ui))
            .into_any_element()
    }

    /// Why there is nothing to see, and what can be done about it.
    fn nothing(&self, ui: &Rc<Ui>, cx: &mut Context<Self>) -> Option<AnyElement> {
        let block = |which: Icon, color: Hsla, title: String, more: Option<String>, buttons: Vec<Stateful<Div>>| {
            div()
                .flex()
                .flex_col()
                .size_full()
                .items_center()
                .justify_center()
                .gap_2()
                .p_6()
                .text_center()
                .child(icon(which, ui.px(38.), color))
                .child(div().max_w(ui.px(440.)).child(title))
                .children(more.map(|m| div().max_w(ui.px(440.)).text_color(ui.muted).child(m)))
                .when(!buttons.is_empty(), |d| {
                    d.child(div().flex().flex_wrap().justify_center().gap_2().pt_2().children(buttons))
                })
                .into_any_element()
        };
        if let Some(problem) = &self.problem {
            if !self.listing.is_empty() {
                return None;
            }
            let mut buttons = Vec::new();
            let source = &self.place().source;
            if problem.private {
                buttons.push(
                    button("access", "Open System Settings", Look::Main, ui)
                        .on_click(|_, _, cx| crate::system::open_access_settings(cx)),
                );
            }
            if problem.denied && source.can_be_root() {
                buttons.push(
                    button("admin", "Open as administrator", Look::Main, ui)
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_admin(cx))),
                );
            }
            buttons.push(
                button("again", "Try again", Look::Plain, ui).on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
            );
            if self.place().parent().is_some() && !problem.lost {
                buttons.push(
                    button("up", "Enclosing folder", Look::Plain, ui)
                        .on_click(cx.listener(|this, _, _, cx| this.go_up(cx))),
                );
            }
            let title = match &self.place().source {
                source if source.is_remote() => format!("{}: {}", source.label(), self.place().name()),
                _ => self.place().name(),
            };
            let which = if problem.denied || problem.private { Icon::lock } else { Icon::warning };
            return Some(block(which, ui.warning, title, Some(problem.text.clone()), buttons));
        }
        if !self.order.is_empty() || (self.loading.is_some() && self.fs.is_none()) {
            return None;
        }
        if self.is_filtered() && !self.listing.is_empty() {
            let clear = button("clear", "Clear the filter", Look::Plain, ui)
                .on_click(cx.listener(|this, _, _, cx| this.clear_filter(cx)));
            return Some(block(Icon::filter, ui.muted, "Nothing here matches the filter".into(), None, vec![clear]));
        }
        let hidden = self.listing.len();
        if hidden > 0 {
            let show = button("show", "Show hidden files", Look::Plain, ui)
                .on_click(cx.listener(|this, _, _, cx| this.set_hidden(true, cx)));
            let text = if hidden == 1 {
                "Only a hidden file in here".into()
            } else {
                format!("Only {} hidden files in here", text::count(hidden))
            };
            return Some(block(Icon::eye, ui.muted, text, None, vec![show]));
        }
        Some(block(Icon::folder, ui.muted.opacity(0.6), "Nothing in here yet".into(), None, Vec::new()))
    }

    /// Opens what is selected: folders here or in new tabs, files with their app.
    pub fn open_chosen(&mut self, in_tab: bool, window: &mut Window, cx: &mut Context<Self>) {
        let chosen = self.chosen();
        let is_folder = |place: &Location, entry: &Entry| {
            // On a Mac, an app is a folder that behaves like a file.
            entry.is_dir()
                && !(cfg!(target_os = "macos")
                    && !place.source.is_remote()
                    && place.path.extension().is_some_and(|e| e == "app"))
        };
        let folders: Vec<Location> = chosen.iter().filter(|(p, e)| is_folder(p, e)).map(|(p, _)| p.clone()).collect();
        if let ([one], false) = (&folders[..], in_tab)
            && chosen.len() == 1
        {
            return self.go(one.clone(), cx);
        }
        if let Some(shell) = Shell::of(window) {
            let shell = shell.downgrade();
            window.defer(cx, move |window, cx| {
                let _ = shell.update(cx, |shell, cx| {
                    for folder in folders.into_iter().take(20) {
                        shell.open_tab(folder, false, window, cx);
                    }
                });
            });
        }
        for (place, entry) in chosen.into_iter().filter(|(p, e)| !is_folder(p, e)).take(20) {
            system::open(place, entry, false, cx);
        }
    }

    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let m = event.keystroke.modifiers;
        if m.control || m.platform || m.alt || self.renaming.is_some() {
            return;
        }
        let Some(typed) = event.keystroke.key_char.as_deref().filter(|c| !c.chars().any(char::is_control)) else {
            return;
        };
        if typed == "/" {
            window.dispatch_action(Box::new(FocusFilter), cx);
        } else if typed == "~" {
            window.dispatch_action(Box::new(GoTo), cx);
        } else if !yonder(cx).settings.vim_keys && typed != " " {
            self.type_to_find(typed, cx);
        } else {
            return;
        }
        cx.stop_propagation();
    }

    fn sideways(&mut self, by: isize, extend: bool, cx: &mut Context<Self>) {
        match (self.layout, by) {
            (Layout::Grid | Layout::Cards | Layout::Gallery, _) => self.step(by, extend, cx),
            (Layout::Compact, _) => self.step(by * self.in_column as isize, extend, cx),
            (Layout::Tree, _) => self.fold_sideways(by, cx),
            (Layout::List | Layout::Columns, -1) => self.go_up(cx),
            (Layout::List | Layout::Columns, _) => {
                if let Some((place, entry)) = self.at_cursor()
                    && entry.is_dir()
                {
                    self.go(place, cx);
                }
            }
        }
    }
}

pub(crate) const TILE: f32 = 124.;

fn is_cut(folder: &Folder, i: usize, cx: &App) -> bool {
    match &yonder(cx).clip {
        Some(clip) if clip.cut => {
            let place = folder.location(i);
            clip.items.contains(&place)
        }
        _ => false,
    }
}

pub(crate) fn kind_of(folder: &Folder, i: usize, entry: Entry) -> String {
    let class = folder.listing.class(i);
    let ending = yonder_core::entry::extension(folder.listing.name_bytes(i));
    match class {
        _ if entry.flags & BROKEN != 0 => "Broken link".into(),
        Class::Folder | Class::App if entry.is_dir() => class.label().into(),
        _ if ending.is_empty() || ending.len() > 8 => class.label().into(),
        _ => String::from_utf8_lossy(ending).to_uppercase(),
    }
}

impl Render for Folder {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let ui = ui(cx);
        let slow = self.loading.as_ref().is_some_and(|l| l.since.elapsed() > Duration::from_millis(120));
        let nothing = self.nothing(&ui, cx);
        let this = cx.entity();
        let content = match nothing {
            Some(nothing) => nothing,
            None => container_query(move |size, window, cx| {
                this.update(cx, |this, cx| match this.layout {
                    Layout::List | Layout::Tree => this.list(size, window, cx),
                    Layout::Grid => this.grid(size, window, cx),
                    Layout::Cards => this.cards(size, window, cx),
                    Layout::Compact => this.compact(size, window, cx),
                    Layout::Columns => this.beside(size, window, cx),
                    Layout::Gallery => this.gallery(size, window, cx),
                })
            })
            .into_any_element(),
        };
        let from = if self.deeper { px(14.) } else { px(-14.) };
        let arriving = Animation::new(ui.time(150)).with_easing(ease_out_quint());
        let stale = self.problem.as_ref().filter(|_| !self.listing.is_empty()).map(|p| {
            div()
                .flex()
                .items_center()
                .gap_2()
                .px_3()
                .py_1p5()
                .bg(ui.warning.opacity(0.14))
                .child(icon(Icon::warning, ui.px(15.), ui.warning))
                .child(div().flex_1().child(format!("{} This is how it looked before.", p.text)))
                .child(
                    button("again", "Try again", Look::Plain, &ui)
                        .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
                )
        });
        let files = div()
            .id("files")
            // While a name is typed, the list's keys have to stay out of it.
            .key_context(if self.renaming.is_some() { "Naming" } else { "Files" })
            .track_focus(&self.focus)
            .role(Role::List)
            .aria_label(format!("{}, {}", self.place().name(), text::items(self.order.len())))
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .overflow_hidden()
            .on_key_down(cx.listener(Self::key_down))
            .on_action(cx.listener(|this, _: &Up, _, cx| this.step(-(this.columns as isize), false, cx)))
            .on_action(cx.listener(|this, _: &Down, _, cx| this.step(this.columns as isize, false, cx)))
            .on_action(cx.listener(|this, _: &ExtendUp, _, cx| this.step(-(this.columns as isize), true, cx)))
            .on_action(cx.listener(|this, _: &ExtendDown, _, cx| this.step(this.columns as isize, true, cx)))
            .on_action(cx.listener(|this, _: &Left, _, cx| this.sideways(-1, false, cx)))
            .on_action(cx.listener(|this, _: &Right, _, cx| this.sideways(1, false, cx)))
            .on_action(cx.listener(|this, _: &ExtendLeft, _, cx| this.step(-1, true, cx)))
            .on_action(cx.listener(|this, _: &ExtendRight, _, cx| this.step(1, true, cx)))
            .on_action(cx.listener(|this, _: &First, _, cx| this.jump(false, false, cx)))
            .on_action(cx.listener(|this, _: &Last, _, cx| this.jump(true, false, cx)))
            .on_action(cx.listener(|this, _: &ExtendFirst, _, cx| this.jump(false, true, cx)))
            .on_action(cx.listener(|this, _: &ExtendLast, _, cx| this.jump(true, true, cx)))
            .on_action(cx.listener(|this, _: &PageUp, _, cx| {
                this.step(-((this.rows_in_sight * this.columns) as isize), false, cx)
            }))
            .on_action(cx.listener(|this, _: &PageDown, _, cx| {
                this.step((this.rows_in_sight * this.columns) as isize, false, cx)
            }))
            .on_action(cx.listener(|this, _: &crate::commands::Mark, _, cx| this.mark(cx)))
            .on_action(cx.listener(|this, _: &SelectAll, window, cx| {
                // What is looked at in front of the files comes first.
                let quick = Shell::of(window).and_then(|s| s.read(cx).quick.clone());
                if !quick.is_some_and(|q| q.update(cx, |q, cx| q.select_all(cx))) {
                    this.select_all(cx);
                }
            }))
            .on_action(cx.listener(|this, _: &InvertSelection, _, cx| this.invert(cx)))
            .on_action(cx.listener(|this, _: &Open, window, cx| this.open_chosen(false, window, cx)))
            .on_action(cx.listener(|this, _: &OpenInTab, window, cx| this.open_chosen(true, window, cx)))
            .on_action(cx.listener(|this, _: &Parent, _, cx| this.go_up(cx)))
            .on_action(cx.listener(|this, _: &Top, _, cx| this.go_top(cx)))
            .on_action(cx.listener(|this, _: &Rename, window, cx| {
                if this.picked > 1 {
                    window.dispatch_action(Box::new(RenameMany), cx);
                } else {
                    this.start_renaming(window, cx)
                }
            }))
            .on_action(cx.listener(|this, _: &Measure, _, cx| {
                if this.is_measuring() { this.stop_measuring() } else { this.measure(Which::Chosen, cx) }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    window.focus(&this.focus, cx);
                    if this.renaming.is_none() && !window.modifiers().secondary(cx) && !window.modifiers().shift {
                        this.select_none(cx);
                    }
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, e: &MouseDownEvent, window, cx| {
                    window.focus(&this.focus, cx);
                    this.select_none(cx);
                    menu::for_folder(this, e.position, window, cx);
                }),
            )
            .children(stale)
            .child(div().relative().flex_1().min_h_0().child(content).with_animation(
                ("arriving", self.turn),
                arriving,
                move |d, t| d.opacity(0.25 + 0.75 * t).left(from * (1.0 - t)),
            ))
            .when(slow, |d| {
                d.child(div().absolute().top_0().left_0().w_full().h(px(2.)).child(running(ui.accent, "loading", &ui)))
            });
        drop_target(files, self.place().clone(), &ui)
    }
}

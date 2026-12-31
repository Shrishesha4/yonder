//! The other ways to look at a folder: cards, names in columns, the folders beside it, and one file large.

use crate::folder::Folder;
use crate::folder_view::{TILE, Widths, drop_target, kind_of};
use crate::icons::{self, Icon, icon};
use crate::style::{Ui, ui};
use crate::thumbs;
use crate::widgets::{Seen, bar_sideways, scrollbar};
use gpui::{prelude::*, *};
use std::ffi::{OsStr, OsString};
use std::rc::Rc;
use yonder_core::Location;
use yonder_core::entry::BROKEN;
use yonder_core::text::{self, Clock};

/// As much as can be told in one line below a name
fn about(folder: &Folder, i: usize, clock: &Clock) -> String {
    let entry = folder.listing.entries[i];
    let size = if entry.is_dir() { folder.sizes.get(i).copied().flatten() } else { Some(entry.size) };
    let mut parts = vec![kind_of(folder, i, entry)];
    parts.extend(size.map(text::size));
    parts.push(clock.relative(entry.modified));
    parts.join("  ·  ")
}

/// Moves what scrolls sideways so that a part of it is in sight.
fn reveal(scroll: &ScrollHandle, from: Pixels, to: Pixels, room: Pixels) {
    let at = scroll.offset();
    let left = -at.x;
    let wanted = if from < left {
        from
    } else if to > left + room {
        to - room
    } else {
        return;
    };
    scroll.set_offset(point(-wanted.max(px(0.)), at.y));
}

impl Folder {
    /// A small picture with two lines beside it
    fn card(
        &self,
        row: usize,
        width: Pixels,
        clock: &Clock,
        active: bool,
        ui: &Rc<Ui>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some((i, entry)) = self.entry(row) else { return div().w(width).into_any_element() };
        let base = self
            .spot(row, i, entry, active, ui, cx)
            .flex()
            .items_center()
            .gap(ui.px(10.))
            .w(width - ui.px(6.))
            .h(ui.px(CARD) - ui.px(6.))
            .m(ui.px(3.))
            .px(ui.px(8.))
            .rounded(ui.radius);
        let bright = self.is_selected(i) && active;
        let quiet = if bright { ui.on_selection.opacity(0.75) } else { ui.muted };
        let art = self.art(i, entry, size(ui.px(44.), ui.px(42.)), ui.px(32.), thumbs::USUAL, ui, cx);
        let mark = self.mark_of(i);
        self.reacting(base, row, i, entry, ui, cx)
            .child(div().flex().flex_none().size(ui.px(44.)).items_center().justify_center().child(art))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .child(div().flex().min_w_0().child(self.name(i, ui)))
                    .child(div().truncate().text_size(ui.small()).text_color(quiet).child(about(self, i, clock))),
            )
            .children(self.signs(i, mark, bright, ui, cx))
            .into_any_element()
    }

    pub(crate) fn cards(&mut self, size: Size<Pixels>, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let ui = ui(cx);
        let room = size.width - px(20.);
        let columns = ((room / ui.px(250.)) as usize).max(1);
        let clock = Rc::new(Clock::default());
        self.tiled(size, columns, ui.px(CARD), window, cx, move |this, row, width, active, ui, cx| {
            this.card(row, width, &clock, active, ui, cx)
        })
    }

    /// Only names, from top to bottom and then in the next column
    pub(crate) fn compact(&mut self, size: Size<Pixels>, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let ui = ui(cx);
        let active = self.focus.contains_focused(window, cx);
        let high = ui.row;
        let room = size.height - px(18.);
        let (rows, wide) = (((room / high) as usize).max(1), ui.px(236.).min(size.width));
        let columns = self.order.len().div_ceil(rows);
        (self.columns, self.in_column) = (1, rows);
        self.rows_in_sight = rows * ((size.width / wide) as usize).max(1);
        self.settle(size.width, wide * columns as f32);
        if let Some(at) = self.cursor.filter(|_| std::mem::take(&mut self.reveal)) {
            let from = wide * (at / rows) as f32;
            reveal(&self.side, from, from + wide, size.width);
        }
        let first = ((-self.side.offset().x / wide) as usize).saturating_sub(1);
        let last = (first + (size.width / wide) as usize + 4).min(columns);
        let widths = Rc::new(Widths::name_only(wide));
        let clock = Clock::default();
        let cells: Vec<_> = (first..last)
            .map(|c| {
                let rows: Vec<_> = (c * rows..((c + 1) * rows).min(self.order.len()))
                    .map(|row| self.row(row, &widths, &clock, active, &ui, cx))
                    .collect();
                div().absolute().top_0().left(wide * c as f32).w(wide).flex().flex_col().children(rows)
            })
            .collect();
        self.sideways_scroll("compact", wide * columns as f32, cells, &ui)
    }

    /// The gallery: what is under the cursor, large, and a row of all files below it
    pub(crate) fn gallery(&mut self, size: Size<Pixels>, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let ui = ui(cx);
        let active = self.focus.contains_focused(window, cx);
        const SCALE: f32 = 0.78;
        let (wide, high) = (ui.px(104.), ui.px(TILE * SCALE));
        let whole = wide * self.order.len() as f32;
        (self.columns, self.in_column) = (1, 1);
        self.rows_in_sight = ((size.width / wide) as usize).max(1);
        self.settle(size.width, whole);
        if let Some(at) = self.cursor.filter(|_| std::mem::take(&mut self.reveal)) {
            let from = wide * at as f32;
            // With a neighbour on each side, so that it is clear that there is more
            reveal(&self.side, (from - wide).max(px(0.)), (from + wide * 2.).min(whole), size.width);
        }
        let first = ((-self.side.offset().x / wide) as usize).saturating_sub(1);
        let last = (first + (size.width / wide) as usize + 4).min(self.order.len());
        let cells: Vec<_> = (first..last)
            .map(|row| {
                let tile = self.tile(row, wide, SCALE, active, &ui, cx);
                div().absolute().top_0().left(wide * row as f32).child(tile)
            })
            .collect();
        let quick = self.peek(cx);
        div()
            .flex()
            .flex_col()
            .size_full()
            .child(div().flex_1().min_h_0().bg(ui.sheet(ui.background)).child(quick).seen("gallery"))
            .child(
                div().flex_none().h(high + px(16.)).border_t_1().border_color(ui.border).child(self.sideways_scroll(
                    "gallery-row",
                    whole,
                    cells,
                    &ui,
                )),
            )
            .into_any_element()
    }

    /// Keeps what scrolls sideways from ending up past its end, when there are fewer files or more room.
    fn settle(&self, room: Pixels, whole: Pixels) {
        let at = self.side.offset();
        let most = (whole - room).max(px(0.));
        if -at.x > most {
            self.side.set_offset(point(-most, at.y));
        }
    }

    fn sideways_scroll(&self, id: &'static str, whole: Pixels, cells: Vec<Div>, ui: &Rc<Ui>) -> AnyElement {
        div()
            .relative()
            .size_full()
            .pt(px(4.))
            .child(
                div()
                    .id(id)
                    .size_full()
                    .overflow_x_scroll()
                    .track_scroll(&self.side)
                    // A usual mouse only turns up and down.
                    .on_scroll({
                        let side = self.side.clone();
                        move |e, window, cx| {
                            let by = e.delta.pixel_delta(px(20.));
                            if by.x.abs() < by.y.abs() {
                                let at = side.offset();
                                let to = (at.x + by.y).clamp(-side.max_offset().x, px(0.));
                                side.set_offset(point(to, at.y));
                                cx.stop_propagation();
                                window.refresh();
                            }
                        }
                    })
                    .child(div().relative().h_full().w(whole).children(cells)),
            )
            .child(bar_sideways(id, &self.side, ui))
            .into_any_element()
    }

    /// The folders above on the left, this one, and on the right what is under the cursor
    pub(crate) fn beside(&mut self, size: Size<Pixels>, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let ui = ui(cx);
        let active = self.focus.contains_focused(window, cx);
        let columns = ((size.width / ui.px(205.)) as usize).clamp(2, 6);
        let mut way = self.place().way();
        way.pop();
        let above = way.split_off(way.len().saturating_sub(columns - 2));
        // What is on the right gets more, because it can be a picture or a text.
        let wide = (size.width / (above.len() as f32 + 1. + 1.7)).min(ui.px(270.)).floor();
        (self.columns, self.in_column) = (1, 1);
        self.rows_in_sight = ((size.height / ui.row) as usize).max(1);
        let under = self.at_cursor();
        let next = under.as_ref().filter(|(_, e)| e.is_dir()).map(|(p, _)| p.clone());
        self.near.retain(|p, _| above.contains(p) || next.as_ref() == Some(p));
        for place in above.iter().chain(&next) {
            self.look_beside(place, cx);
        }
        let mut left = Vec::new();
        for (at, place) in above.iter().enumerate() {
            // The folder on the way to this one is marked.
            let on = above.get(at + 1).unwrap_or(self.place()).path.file_name().map(OsStr::to_os_string);
            left.push(self.side_column(place, on, &ui, cx).w(wide).flex_none());
        }
        let widths = Rc::new(Widths::name_only(wide));
        let clock = Clock::default();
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
        let middle = div()
            .relative()
            .flex_none()
            .w(wide)
            .h_full()
            .py(px(4.))
            .border_r_1()
            .border_color(ui.border)
            .child(rows.track_scroll(&self.scroll).size_full())
            .child(scrollbar("list-scroll", &handle, &ui));
        let right = match (&next, &under) {
            (Some(place), _) => {
                self.peek = None;
                self.side_column(place, None, &ui, cx).into_any_element()
            }
            (None, Some(_)) => self.peek(cx).into_any_element(),
            _ => Empty.into_any_element(),
        };
        div()
            .flex()
            .size_full()
            .children(left)
            .child(middle.seen("column"))
            .child(div().flex_1().min_w_0().h_full().child(right).seen("beside"))
            .into_any_element()
    }

    /// A folder that is only looked at. A click goes there.
    fn side_column(&mut self, place: &Location, on: Option<OsString>, ui: &Rc<Ui>, cx: &mut Context<Self>) -> Div {
        let base = div().relative().h_full().py(px(4.)).border_r_1().border_color(ui.border);
        let Some(near) = self.near.get_mut(place) else { return base };
        let on = on.and_then(|name| near.listing.find(&name).map(|i| (i as u32, name)));
        if let Some((i, name)) = &on
            && near.marked.as_ref() != Some(name)
            && let Some(row) = near.order.iter().position(|o| o == i)
        {
            near.marked = Some(name.clone());
            near.scroll.scroll_to_item(row, ScrollStrategy::Center);
        }
        if let Some(problem) = &near.problem {
            return base.child(div().p_4().text_color(ui.muted).child(problem.clone()));
        }
        let (listing, order, scroll) = (near.listing.clone(), Rc::new(near.order.clone()), near.scroll.clone());
        let on = on.map(|(i, _)| i);
        let (this, dir, count) = (cx.entity(), place.clone(), order.len());
        let handle = scroll.0.borrow().base_handle.clone();
        let look = ui.clone();
        let id: SharedString = format!("beside-{place}").into();
        let rows = uniform_list(id, count, move |range, _, _| {
            range
                .map(|row| {
                    let i = order[row] as usize;
                    let (entry, class) = (listing.entries[i], listing.class(i));
                    let which = if entry.flags & BROKEN != 0 { Icon::link } else { icons::of_class(class) };
                    let (name, is_on) = (listing.name(i).to_os_string(), on == Some(i as u32));
                    let (this, dir) = (this.clone(), dir.clone());
                    let into = dir.join(&name);
                    let row = div()
                        .id(row)
                        .flex()
                        .items_center()
                        .gap(look.px(9.))
                        .w_full()
                        .h(look.row)
                        .px(look.px(8.))
                        .rounded(look.inner())
                        .when(is_on, |d| d.bg(look.selection_idle))
                        .when(!is_on, |d| d.hover(|d| d.bg(look.hover)))
                        .when(entry.is_hidden(), |d| d.opacity(0.62))
                        .child(icon(which, look.px(16.), look.class(class)))
                        .child(div().flex_1().min_w_0().truncate().child(text::show(&name)))
                        .when(entry.is_dir(), |d| d.child(icon(Icon::right, look.px(11.), look.muted)))
                        .on_click(move |_, window, cx| {
                            this.update(cx, |this, cx| {
                                window.focus(&this.focus, cx);
                                if entry.is_dir() {
                                    this.go(dir.join(&name), cx);
                                } else {
                                    this.go_and_select(dir.clone(), name.clone(), cx);
                                }
                            });
                        });
                    let row = if entry.is_dir() { drop_target(row, into, &look) } else { row };
                    div().w_full().px(look.px(6.)).child(row)
                })
                .collect::<Vec<_>>()
        });
        base.child(rows.track_scroll(&scroll).size_full()).child(scrollbar("beside-scroll", &handle, ui))
    }
}

const CARD: f32 = 60.;

/// The sign for each way of looking at a folder
pub fn sign(layout: yonder_core::config::Layout) -> (&'static str, Icon) {
    use yonder_core::config::Layout;
    match layout {
        Layout::List => ("as_list", Icon::list),
        Layout::Grid => ("as_grid", Icon::grid),
        Layout::Cards => ("as_cards", Icon::cards),
        Layout::Compact => ("as_compact", Icon::compact),
        Layout::Tree => ("as_tree", Icon::tree),
        Layout::Columns => ("as_columns", Icon::columns),
        Layout::Gallery => ("as_gallery", Icon::gallery),
    }
}

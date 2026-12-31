//! Changing a table: moving about with the keys, typing into cells, and the menu for rows and columns. What is asked for
//! goes to whoever holds the text, as a [`Change`].

use crate::commands::Cancel;
use crate::grid::Grid;
use crate::icons::Icon;
use crate::input::{Input, InputEvent};
use crate::menu::{self, Item};
use crate::style::{Ui, ui};
use gpui::{prelude::*, *};
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;
use yonder_media::table::{Cell, copied};

/// What the person wants to be different
pub enum Change {
    Set(Vec<((usize, usize), String)>),
    AddRows { before: usize, count: usize },
    RemoveRows(Range<usize>),
    AddColumn { before: usize },
    RemoveColumns(Range<usize>),
    Sort { column: usize, descending: bool },
    Undo,
    Redo,
}

impl EventEmitter<Change> for Grid {}

/// Reads rows of a table that is being worked on. Also tells how many rows and columns there are.
pub type Live = Arc<dyn Fn(Range<usize>, &App) -> ((usize, usize), Vec<Vec<String>>) + Send + Sync>;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum To {
    Left,
    Right,
    Up,
    Down,
    Start,
    End,
    Top,
    Bottom,
    PageUp,
    PageDown,
}

#[derive(Clone, PartialEq, Debug, Action)]
#[action(namespace = table, no_json)]
pub struct Step {
    to: To,
    select: bool,
}

actions!(table, [Begin, Clear, Copy, Cut, Paste, Undo, Redo, SelectAll, DoneDown, DoneUp, DoneRight, DoneLeft]);

/// The cell that is being typed into
pub struct Typing {
    pub at: (usize, usize),
    pub input: Entity<Input>,
    /// Line ends are shown as a sign, because the field has one line.
    lines: bool,
    _events: Subscription,
}

const LINE_END: &str = "⏎";

pub fn keys(cx: &App) -> Vec<KeyBinding> {
    let mac = cfg!(target_os = "macos");
    let main = if mac { "cmd" } else { "ctrl" };
    let key = |stroke: &str, action: Box<dyn Action>, context: &str| crate::commands::key(stroke, action, context, cx);
    let moves = [
        ("left".to_string(), To::Left),
        ("right".into(), To::Right),
        ("up".into(), To::Up),
        ("down".into(), To::Down),
        ("home".into(), To::Start),
        ("end".into(), To::End),
        ("pageup".into(), To::PageUp),
        ("pagedown".into(), To::PageDown),
        (format!("{main}-left"), To::Start),
        (format!("{main}-right"), To::End),
        (format!("{main}-up"), To::Top),
        (format!("{main}-down"), To::Bottom),
    ];
    let t = "Table";
    let mut keys = Vec::new();
    for (stroke, to) in moves {
        let (before, last) =
            stroke.rsplit_once('-').map_or((String::new(), &stroke[..]), |(b, l)| (format!("{b}-"), l));
        keys.push(key(&stroke, Box::new(Step { to, select: false }), t));
        keys.push(key(&format!("{before}shift-{last}"), Box::new(Step { to, select: true }), t));
    }
    keys.extend([
        key("enter", Box::new(Begin), t),
        key("f2", Box::new(Begin), t),
        key("tab", Box::new(Step { to: To::Right, select: false }), t),
        key("shift-tab", Box::new(Step { to: To::Left, select: false }), t),
        key("backspace", Box::new(Clear), t),
        key("delete", Box::new(Clear), t),
        key(&format!("{main}-c"), Box::new(Copy), t),
        key(&format!("{main}-x"), Box::new(Cut), t),
        key(&format!("{main}-v"), Box::new(Paste), t),
        key(&format!("{main}-z"), Box::new(Undo), t),
        key(&format!("{main}-shift-z"), Box::new(Redo), t),
        key(&format!("{main}-a"), Box::new(SelectAll), t),
    ]);
    let c = "TableCell > Input";
    keys.extend([
        key("enter", Box::new(DoneDown), c),
        key("shift-enter", Box::new(DoneUp), c),
        key("down", Box::new(DoneDown), c),
        key("up", Box::new(DoneUp), c),
        key("tab", Box::new(DoneRight), c),
        key("shift-tab", Box::new(DoneLeft), c),
    ]);
    keys
}

impl Grid {
    /// The cell where the selection ends, which is the one that keys act on
    pub fn cursor(&self) -> Option<(usize, usize)> {
        self.selected.map(|s| s[1])
    }

    pub fn select_cell(&mut self, at: (usize, usize), select: bool, cx: &mut Context<Self>) {
        let from = self.selected.filter(|_| select).map_or(at, |s| s[0]);
        self.selected = Some([from, at]);
        self.reveal = true;
        cx.notify();
    }

    /// Moves what is in sight so that the cursor is there.
    pub(crate) fn bring_into_sight(&mut self, ui: &Ui) {
        let (Some((row, column)), false) = (self.cursor(), self.widths.is_empty()) else { return };
        self.reveal = false;
        let height = Self::row_height(ui) as f64;
        let seen = (f32::from(self.room.height) as f64 / height - 1.).max(1.);
        if (row as f64) < self.top {
            self.top = row as f64;
        } else if row as f64 + 1. > self.top + seen {
            self.top = row as f64 + 1. - seen;
        }
        let left: f32 = self.widths[..column.min(self.widths.len())].iter().sum();
        let wide = self.widths.get(column).copied().unwrap_or(0.);
        let room = f32::from(self.room.width) - self.numbers(ui);
        if left < self.left {
            self.left = left;
        } else if left + wide > self.left + room {
            self.left = (left + wide - room).min(left);
        }
    }

    fn step(&mut self, to: To, select: bool, cx: &mut Context<Self>) {
        let (rows, columns) = self.size();
        if rows == 0 || columns == 0 {
            return;
        }
        let (row, column) = self.cursor().unwrap_or((0, 0));
        let page = (f32::from(self.room.height) / Self::row_height(&ui(cx))) as usize;
        let page = page.saturating_sub(2).max(1);
        let at = match to {
            _ if self.selected.is_none() => (0, 0),
            To::Left => (row, column.saturating_sub(1)),
            To::Right => (row, column + 1),
            To::Up => (row.saturating_sub(1), column),
            To::Down => (row + 1, column),
            To::Start => (row, 0),
            To::End => (row, columns - 1),
            To::Top => (0, column),
            To::Bottom => (rows - 1, column),
            To::PageUp => (row.saturating_sub(page), column),
            To::PageDown => (row + page, column),
        };
        self.select_cell((at.0.min(rows - 1), at.1.min(columns - 1)), select, cx);
    }

    fn text_of(&self, (row, column): (usize, usize), cx: &App) -> String {
        let Some(live) = self.live() else { return String::new() };
        live(row..row + 1, cx).1.pop().and_then(|r| r.into_iter().nth(column)).unwrap_or_default()
    }

    /// Starts to type into the cell under the cursor, with what is in it or with something new.
    pub fn begin(&mut self, with: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(at) = self.cursor().filter(|_| self.live().is_some()) else { return };
        self.finish(window, cx);
        let old = self.text_of(at, cx);
        let lines = !old.contains(LINE_END);
        let input = cx.new(|cx| Input::new("The cell's text", "", window, cx));
        input.update(cx, |input, cx| {
            let fresh = with.is_some();
            let text = with.unwrap_or_else(|| if lines { old.replace('\n', LINE_END) } else { old });
            let end = text.len();
            input.set_text(text, cx);
            input.select(if fresh { end..end } else { 0..end }, cx);
        });
        let events = cx.subscribe_in(&input, window, |this: &mut Self, _, event, window, cx| {
            if matches!(event, InputEvent::Left) {
                this.finish(window, cx);
            }
        });
        window.focus(&input.focus_handle(cx), cx);
        self.selected = Some([at, at]);
        self.reveal = true;
        self.typing = Some(Typing { at, input, lines, _events: events });
        cx.notify();
    }

    /// Takes what was typed.
    pub fn finish(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(typing) = self.typing.take() else { return };
        let text = typing.input.read(cx).text().to_string();
        let text = if typing.lines { text.replace(LINE_END, "\n") } else { text };
        if text != self.text_of(typing.at, cx) {
            cx.emit(Change::Set(vec![(typing.at, text)]));
        }
        if typing.input.focus_handle(cx).is_focused(window) {
            window.focus(&self.focus, cx);
        }
        cx.notify();
    }

    fn done(&mut self, to: To, window: &mut Window, cx: &mut Context<Self>) {
        self.finish(window, cx);
        // What was typed may have added a row or a column.
        cx.defer_in(window, move |this, _, cx| this.step(to, false, cx));
    }

    /// The cells that are selected, but not the empty row at the end
    fn chosen(&self, cx: &App) -> Option<(Range<usize>, Range<usize>)> {
        let (rows, columns) = self.range()?;
        let (all, _) = self.live()?(0..0, cx).0;
        Some((rows.start.min(all)..rows.end.min(all), columns))
    }

    fn clear(&mut self, cx: &mut Context<Self>) {
        let Some((rows, columns)) = self.chosen(cx) else { return };
        let set = rows.flat_map(|r| columns.clone().map(move |c| ((r, c), String::new()))).collect();
        cx.emit(Change::Set(set));
    }

    fn copy_cells(&mut self, cut: bool, cx: &mut Context<Self>) {
        let (Some((rows, columns)), Some(live)) = (self.chosen(cx), self.live()) else { return };
        let cell =
            |row: &Vec<String>, c: usize| Cell { text: row.get(c).cloned().unwrap_or_default(), ..Cell::default() };
        let all: Vec<Vec<Cell>> =
            live(rows, cx).1.iter().map(|row| columns.clone().map(|c| cell(row, c)).collect()).collect();
        cx.write_to_clipboard(ClipboardItem::new_string(copied(&all)));
        if cut {
            self.clear(cx);
        }
    }

    fn paste(&mut self, cx: &mut Context<Self>) {
        let Some(text) = cx.read_from_clipboard().and_then(|c| c.text()) else { return };
        let Some((rows, columns)) = self.range() else { return };
        let new = yonder_core::cells::pasted(&text);
        let set: Vec<_> = match &new[..] {
            [] => return,
            // One cell fills everything that is selected.
            [row] if row.len() == 1 => {
                rows.flat_map(|r| columns.clone().map(move |c| (r, c))).map(|at| (at, row[0].clone())).collect()
            }
            _ => {
                let (top, left) = (rows.start, columns.start);
                let widest = new.iter().map(Vec::len).max().unwrap_or(1);
                self.selected = Some([(top, left), (top + new.len() - 1, left + widest - 1)]);
                let row = |(r, row): (usize, Vec<String>)| {
                    row.into_iter().enumerate().map(move |(c, text)| ((top + r, left + c), text))
                };
                new.into_iter().enumerate().flat_map(row).collect()
            }
        };
        cx.emit(Change::Set(set));
    }

    pub(crate) fn menu(&mut self, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let (Some((rows, columns)), Some(cursor)) = (self.chosen(cx), self.cursor()) else { return };
        let this = cx.entity();
        let say = |name: String, sign: Icon, change: Rc<dyn Fn() -> Change>| {
            let this = this.clone();
            Item::run(name, sign, move |_, cx| this.update(cx, |_, cx| cx.emit(change())))
        };
        let act = |name: &'static str, sign: Icon, act: Box<dyn Action>| {
            Item::run(name, sign, move |window, cx| window.dispatch_action(act.boxed_clone(), cx))
        };
        let many =
            |n: usize, one: &str| if n == 1 { format!("Remove this {one}") } else { format!("Remove {n} {one}s") };
        let (column, below) = (columns.start, rows.end);
        let (right, above) = (columns.end, rows.start);
        let mut items = vec![
            act("Cut", Icon::cut, Box::new(Cut)),
            act("Copy", Icon::copy, Box::new(Copy)),
            act("Paste", Icon::paste, Box::new(Paste)),
            Item::Line,
            say("Add a row above".into(), Icon::up, Rc::new(move || Change::AddRows { before: above, count: 1 })),
            say("Add a row below".into(), Icon::down, Rc::new(move || Change::AddRows { before: below, count: 1 })),
            say("Add a column before".into(), Icon::back, Rc::new(move || Change::AddColumn { before: column })),
            say("Add a column after".into(), Icon::forward, Rc::new(move || Change::AddColumn { before: right })),
            Item::Line,
            say(
                "Sort the rows by this column".into(),
                Icon::down,
                Rc::new(move || Change::Sort { column: cursor.1, descending: false }),
            ),
            say(
                "Sort them the other way round".into(),
                Icon::up,
                Rc::new(move || Change::Sort { column: cursor.1, descending: true }),
            ),
            Item::Line,
        ];
        if !rows.is_empty() {
            let gone = rows.clone();
            items.push(
                say(many(rows.len(), "row"), Icon::minus, Rc::new(move || Change::RemoveRows(gone.clone()))).danger(),
            );
        }
        let gone = columns.clone();
        items.push(
            say(many(columns.len(), "column"), Icon::minus, Rc::new(move || Change::RemoveColumns(gone.clone())))
                .danger(),
        );
        menu::open(at, items, window, cx);
    }

    /// Makes the keys work for a table that can be changed.
    pub(crate) fn listening(&self, table: Stateful<Div>, cx: &mut Context<Self>) -> Stateful<Div> {
        if self.live().is_none() {
            return table;
        }
        table
            .key_context(if self.typing.is_some() { "TableCell" } else { "Table" })
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, s: &Step, _, cx| this.step(s.to, s.select, cx)))
            .on_action(cx.listener(|this, _: &Begin, window, cx| this.begin(None, window, cx)))
            .on_action(cx.listener(|this, _: &Clear, _, cx| this.clear(cx)))
            .on_action(cx.listener(|this, _: &Copy, _, cx| this.copy_cells(false, cx)))
            .on_action(cx.listener(|this, _: &Cut, _, cx| this.copy_cells(true, cx)))
            .on_action(cx.listener(|this, _: &Paste, _, cx| this.paste(cx)))
            .on_action(cx.listener(|_, _: &Undo, _, cx| cx.emit(Change::Undo)))
            .on_action(cx.listener(|_, _: &Redo, _, cx| cx.emit(Change::Redo)))
            .on_action(cx.listener(|this, _: &DoneDown, window, cx| this.done(To::Down, window, cx)))
            .on_action(cx.listener(|this, _: &DoneUp, window, cx| this.done(To::Up, window, cx)))
            .on_action(cx.listener(|this, _: &DoneRight, window, cx| this.done(To::Right, window, cx)))
            .on_action(cx.listener(|this, _: &DoneLeft, window, cx| this.done(To::Left, window, cx)))
            .on_action(cx.listener(|this, _: &SelectAll, _, cx| {
                let (rows, columns) = this.live().map_or((0, 0), |live| live(0..0, cx).0);
                if rows > 0 {
                    this.selected = Some([(0, 0), (rows - 1, columns.saturating_sub(1))]);
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|this, _: &Cancel, window, cx| {
                // What was typed so far is forgotten.
                if this.typing.take().is_none() {
                    return cx.propagate();
                }
                window.focus(&this.focus, cx);
                cx.notify();
            }))
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| {
                let m = e.keystroke.modifiers;
                if m.control || m.platform || m.alt && !cfg!(target_os = "macos") || this.typing.is_some() {
                    return;
                }
                let typed = e.keystroke.key_char.as_deref().filter(|c| !c.chars().any(char::is_control));
                if let Some(typed) = typed.map(str::to_string) {
                    cx.stop_propagation();
                    this.begin(Some(typed), window, cx);
                }
            }))
    }

    /// The field over the cell that is typed into
    pub(crate) fn field(&self, ui: &Rc<Ui>) -> Option<Div> {
        let typing = self.typing.as_ref()?;
        let (row, column) = typing.at;
        let height = Self::row_height(ui);
        let left: f32 = self.widths[..column.min(self.widths.len())].iter().sum::<f32>() - self.left;
        let top = (row as f64 - self.top) as f32 * height + height;
        let wide = self.widths.get(column).copied().unwrap_or(80.).max(150.);
        Some(
            div()
                .absolute()
                .left(px(self.numbers(ui) + left))
                .top(px(top))
                .w(px(wide))
                .h(px(height))
                .flex()
                .items_center()
                .px(px(5.))
                .bg(ui.field)
                .border_1()
                .border_color(ui.accent)
                .shadow_md()
                .occlude()
                .child(typing.input.clone()),
        )
    }
}

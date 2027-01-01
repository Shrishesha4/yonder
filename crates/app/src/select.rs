//! Selecting text with the mouse in what is only looked at, such as code, written pages, documents and slides.
//!
//! A view is made of pieces, and each of them holds one or more texts. Only the pieces in sight are drawn, and while that
//! happens each text leaves word of where it is. So the mouse can find the letter that it points at, and what lies
//! between two letters can be copied even if most of it isn't in sight.

use crate::icons::Icon;
use crate::menu::{self, Item};
use crate::state::{Tone, toast};
use crate::style::ui;
use gpui::{prelude::*, *};
use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;
use std::time::Duration;
use yonder_media::office::Align;

/// Between two letters: in which piece, in which of its texts, and how many bytes are before it
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Spot {
    pub piece: usize,
    pub text: usize,
    pub byte: usize,
}

/// A text as it is copied
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Said {
    /// What stands in front of it and can't be selected by itself, such as the dot of a list
    pub before: String,
    pub text: String,
    /// What is between this and the next one
    pub after: String,
}

/// Where a text was drawn
struct Seen {
    piece: usize,
    text: usize,
    align: Align,
    layout: TextLayout,
}

#[derive(Clone, Copy, Default, PartialEq)]
enum Unit {
    #[default]
    Letters,
    Words,
    Lines,
}

#[derive(Default)]
struct Inner {
    /// What was pressed on, and what the mouse is at now
    ends: Option<[Range<Spot>; 2]>,
    unit: Unit,
    held: bool,
    /// Where the mouse is, while it is held
    at: Point<Pixels>,
    rolling: bool,
    seen: Vec<Seen>,
}

/// What is selected in one view
#[derive(Clone, Default)]
pub struct Picking(Rc<RefCell<Inner>>);

/// A row of a text on the screen. A line of the text has several if it is too long for one.
struct Row {
    whole: std::sync::Arc<WrappedLineLayout>,
    /// Where its line begins in the text, and which bytes of the line are in this row
    line: usize,
    part: Range<usize>,
    /// Where the line would begin on the screen if it were all in one row
    left: Pixels,
    top: Pixels,
}

impl Row {
    fn index(&self, x: Pixels) -> usize {
        self.line + self.whole.unwrapped_layout.closest_index_for_x(x - self.left).clamp(self.part.start, self.part.end)
    }

    /// Where the row is selected: from where to where
    fn reach(&self, part: &Range<usize>) -> Option<(Pixels, Pixels)> {
        let here = |byte: usize| byte.saturating_sub(self.line).clamp(self.part.start, self.part.end);
        let (from, to) = (here(part.start), here(part.end));
        let x = |byte| self.left + self.whole.unwrapped_layout.x_for_index(byte);
        (from < to).then(|| (x(from), x(to)))
    }
}

fn rows(layout: &TextLayout, align: Align) -> Vec<Row> {
    let (bounds, high) = (layout.bounds(), layout.line_height());
    let (mut out, mut line, mut top) = (Vec::new(), 0, bounds.top());
    for whole in layout.line_layouts() {
        let glyphs = &whole.unwrapped_layout;
        let mut edges: Vec<usize> = vec![0];
        edges.extend(whole.wrap_boundaries.iter().map(|b| glyphs.runs[b.run_ix].glyphs[b.glyph_ix].index));
        edges.push(whole.len());
        for part in edges.windows(2).map(|e| e[0]..e[1]) {
            let from = glyphs.x_for_index(part.start);
            let free = bounds.size.width - (glyphs.x_for_index(part.end) - from);
            let moved = match align {
                Align::Left => px(0.),
                Align::Centre => free / 2.,
                Align::Right => free,
            };
            out.push(Row { whole: whole.clone(), line, part, left: bounds.left() + moved - from, top });
            top += high;
        }
        line += whole.len() + 1;
    }
    out
}

/// The letter that is nearest to a place on the screen
fn index_at(layout: &TextLayout, align: Align, at: Point<Pixels>) -> usize {
    if at.y < layout.bounds().top() {
        return 0;
    }
    let high = layout.line_height();
    rows(layout, align).iter().find(|r| at.y < r.top + high).map_or(layout.len(), |r| r.index(at.x))
}

/// The word around a place in a text. Between two words, it is what is there.
fn word(text: &str, at: usize) -> Range<usize> {
    let part = |c: char| c.is_alphanumeric() || c == '_';
    let after = text[at..].chars().next();
    let before = text[..at].chars().next_back();
    let like = match (after.filter(|c| part(*c)).or(before.filter(|c| part(*c))), after) {
        (Some(_), _) => part,
        (None, Some(_)) => |c: char| !(c.is_alphanumeric() || c == '_') && !c.is_whitespace(),
        (None, None) => return at..at,
    };
    let from = text[..at].char_indices().rev().take_while(|(_, c)| like(*c)).last().map_or(at, |(i, _)| i);
    let to = text[at..].char_indices().take_while(|(_, c)| like(*c)).last().map_or(at, |(i, c)| at + i + c.len_utf8());
    from..to
}

impl Picking {
    /// From where to where, if anything is selected
    pub fn range(&self) -> Option<Range<Spot>> {
        let inner = self.0.borrow();
        let [a, b] = inner.ends.as_ref()?;
        let range = a.start.min(b.start)..a.end.max(b.end);
        (range.start < range.end).then_some(range)
    }

    pub fn clear(&self) -> bool {
        self.0.borrow_mut().ends.take().is_some()
    }

    pub fn all(&self, pieces: usize) {
        let whole = Spot::default()..Spot { piece: pieces, text: 0, byte: 0 };
        self.0.borrow_mut().ends = Some([whole.clone(), whole]);
    }

    /// What of a text is selected
    pub fn within(&self, piece: usize, text: usize, len: usize) -> Option<Range<usize>> {
        let Range { start, end } = self.range()?;
        let here = |spot: Spot| match (spot.piece, spot.text).cmp(&(piece, text)) {
            std::cmp::Ordering::Less => 0,
            std::cmp::Ordering::Equal => spot.byte.min(len),
            std::cmp::Ordering::Greater => len,
        };
        let (from, to) = (here(start), here(end));
        (from < to).then_some(from..to)
    }

    /// Puts a text where it can be selected.
    pub fn text(
        &self,
        (piece, text): (usize, usize),
        align: Align,
        layout: TextLayout,
        element: impl IntoElement,
    ) -> Div {
        let this = self.clone();
        let paint = move |_: Bounds<Pixels>, _: (), window: &mut Window, cx: &mut App| {
            if let Some(part) = this.within(piece, text, layout.len()) {
                let (high, mark) = (layout.line_height(), mark(cx));
                for row in rows(&layout, align) {
                    if let Some((from, to)) = row.reach(&part) {
                        window.paint_quad(fill(Bounds::new(point(from, row.top), size(to - from, high)), mark));
                    }
                }
            }
            this.0.borrow_mut().seen.push(Seen { piece, text, align, layout });
        };
        // What is selected is drawn behind the text.
        let note = canvas(|_, _, _| {}, paint);
        div().relative().cursor_text().child(note.absolute().size_0()).child(element)
    }

    /// What someone points at: the nearest letter of the nearest text
    fn spot(&self, at: Point<Pixels>) -> Option<(Spot, TextLayout)> {
        let inner = self.0.borrow();
        let far = |s: &Seen| {
            let b = s.layout.bounds();
            let down = (b.top() - at.y).max(at.y - b.bottom()).max(px(0.));
            let aside = (b.left() - at.x).max(at.x - b.right()).max(px(0.));
            f32::from(down) * 10. + f32::from(aside)
        };
        let seen = inner.seen.iter().min_by(|a, b| far(a).total_cmp(&far(b)))?;
        let byte = index_at(&seen.layout, seen.align, at);
        Some((Spot { piece: seen.piece, text: seen.text, byte }, seen.layout.clone()))
    }

    /// The same as far as whole words or lines are selected
    fn reach(&self, at: Point<Pixels>) -> Option<Range<Spot>> {
        let (spot, layout) = self.spot(at)?;
        let with = |byte| Spot { byte, ..spot };
        Some(match self.0.borrow().unit {
            Unit::Letters => spot..spot,
            Unit::Words => {
                let word = word(&layout.text(), spot.byte);
                with(word.start)..with(word.end)
            }
            Unit::Lines => with(0)..with(layout.len()),
        })
    }

    fn press(&self, at: Point<Pixels>, clicks: usize, further: bool) {
        self.0.borrow_mut().unit = match clicks {
            0 | 1 => Unit::Letters,
            2 => Unit::Words,
            _ => Unit::Lines,
        };
        let reach = self.reach(at);
        let mut inner = self.0.borrow_mut();
        (inner.held, inner.at) = (true, at);
        inner.ends = match (inner.ends.take(), reach) {
            (Some([from, _]), Some(to)) if further => Some([from, to]),
            (_, reach) => reach.map(|r| [r.clone(), r]),
        };
    }

    /// Selects as far as the mouse is now. True if that is something else than before.
    fn stretch(&self) -> bool {
        let at = self.0.borrow().at;
        let Some(to) = self.reach(at) else { return false };
        let mut inner = self.0.borrow_mut();
        let Some([_, end]) = &mut inner.ends else { return false };
        let other = *end != to;
        *end = to;
        other
    }
}

/// A view in which text can be selected
pub trait Picks: Sized + 'static {
    fn picking(&self) -> &Picking;
    fn pieces(&self) -> usize;
    /// All texts of a piece, in the order in which they are drawn
    fn texts(&self, piece: usize) -> Vec<Said>;
    /// Moves what is in sight, by so much further down.
    fn roll(&mut self, by: Pixels);

    /// What is selected, as text
    fn selected(&self) -> Option<String> {
        let range = self.picking().range()?;
        let (mut out, mut gap) = (String::new(), String::new());
        for piece in range.start.piece..=range.end.piece.min(self.pieces().saturating_sub(1)) {
            for (n, said) in self.texts(piece).into_iter().enumerate() {
                let place = (piece, n);
                if place < (range.start.piece, range.start.text) || place > (range.end.piece, range.end.text) {
                    continue;
                }
                let part = self.picking().within(piece, n, said.text.len()).unwrap_or(0..0);
                let begins = place > (range.start.piece, range.start.text) || range.start.byte == 0;
                if place == (range.end.piece, range.end.text) && part.is_empty() && !out.is_empty() {
                    continue;
                }
                out.push_str(&std::mem::take(&mut gap));
                if begins {
                    out.push_str(&said.before);
                }
                out.push_str(said.text.get(part).unwrap_or_default());
                gap = said.after;
            }
        }
        (!out.trim().is_empty()).then_some(out)
    }

    /// All of its text
    fn everything(&self) -> String {
        let all = (0..self.pieces()).flat_map(|p| self.texts(p));
        let text: String = all.map(|s| format!("{}{}{}", s.before, s.text, s.after)).collect();
        text.trim_end().to_string()
    }
}

/// Puts a text onto the clipboard, and says so.
pub fn copied(text: String, what: &str, cx: &mut App) {
    if text.trim().is_empty() {
        return toast(Tone::Plain, "There is no text in it", None, cx);
    }
    cx.write_to_clipboard(ClipboardItem::new_string(text));
    toast(Tone::Good, format!("{what} copied"), None, cx);
}

/// Lets the mouse select in what lies above this. It has to come before the texts, and to be as large as they are
/// together.
pub fn area<V: Picks>(view: &V, cx: &mut Context<V>) -> AnyElement {
    let (picking, this) = (view.picking().clone(), cx.entity());
    let place =
        |bounds: Bounds<Pixels>, window: &mut Window, _: &mut App| window.insert_hitbox(bounds, HitboxBehavior::Normal);
    let listen = move |bounds: Bounds<Pixels>, hitbox: Hitbox, window: &mut Window, _: &mut App| {
        picking.0.borrow_mut().seen.clear();
        let (pick, view) = (picking.clone(), this.clone());
        window.on_mouse_event(move |e: &MouseDownEvent, phase, window, cx| {
            if phase != DispatchPhase::Bubble {
                return;
            }
            if !hitbox.is_hovered(window) {
                return;
            }
            match e.button {
                MouseButton::Left => pick.press(e.position, e.click_count, e.modifiers.shift),
                MouseButton::Right => return offer(&view, e.position, window, cx),
                _ => return,
            }
            view.update(cx, |_, cx| cx.notify());
        });
        let (pick, view) = (picking.clone(), this.clone());
        window.on_mouse_event(move |e: &MouseMoveEvent, phase, _, cx| {
            if phase != DispatchPhase::Bubble || !pick.0.borrow().held {
                return;
            }
            if e.pressed_button != Some(MouseButton::Left) {
                pick.0.borrow_mut().held = false;
                return;
            }
            pick.0.borrow_mut().at = e.position;
            let outside = e.position.y < bounds.top() || e.position.y > bounds.bottom();
            if outside && !std::mem::replace(&mut pick.0.borrow_mut().rolling, true) {
                view.update(cx, |_, cx| roll(pick.clone(), bounds, cx));
            }
            if pick.stretch() {
                view.update(cx, |_, cx| cx.notify());
            }
        });
        let pick = picking.clone();
        window.on_mouse_event(move |e: &MouseUpEvent, phase, _, _| {
            if phase == DispatchPhase::Bubble && e.button == MouseButton::Left {
                pick.0.borrow_mut().held = false;
            }
        });
    };
    canvas(place, listen).absolute().top_0().left_0().size_full().into_any_element()
}

/// Goes on while the mouse is held above or below what is in sight.
fn roll<V: Picks>(pick: Picking, bounds: Bounds<Pixels>, cx: &mut Context<V>) {
    cx.spawn(async move |this, cx| {
        loop {
            cx.background_executor().timer(Duration::from_millis(30)).await;
            let (held, at) = (pick.0.borrow().held, pick.0.borrow().at);
            let by = match at.y {
                y if y < bounds.top() => y - bounds.top(),
                y if y > bounds.bottom() => y - bounds.bottom(),
                _ => px(0.),
            };
            let goes = held && by != px(0.);
            let there = goes
                && this
                    .update(cx, |this, cx| {
                        this.roll(by.clamp(px(-120.), px(120.)) * 0.4);
                        pick.stretch();
                        cx.notify();
                    })
                    .is_ok();
            if !there {
                break;
            }
        }
        pick.0.borrow_mut().rolling = false;
    })
    .detach();
}

/// The menu of a right click
fn offer<V: Picks>(view: &Entity<V>, at: Point<Pixels>, window: &mut Window, cx: &mut App) {
    let mut items = Vec::new();
    if let Some(text) = view.read(cx).selected() {
        items.push(Item::run("Copy", Icon::copy, move |_, cx| copied(text.clone(), "The selected text is", cx)));
    }
    let this = view.clone();
    items.push(Item::run("Select all of the text", Icon::log, move |_, cx| {
        this.update(cx, |this, cx| {
            this.picking().all(this.pieces());
            cx.notify();
        })
    }));
    let this = view.clone();
    items.push(Item::run("Copy all of the text", Icon::copy, move |_, cx| {
        let text = this.read(cx).everything();
        copied(text, "All of the text is", cx)
    }));
    cx.stop_propagation();
    menu::open(at, items, window, cx);
}

/// The colour behind what is selected
pub fn mark(cx: &App) -> Hsla {
    ui(cx).accent.opacity(0.35)
}

#[cfg(test)]
mod tests {
    use super::{Picking, Picks, Said, Spot, word};
    use gpui::Pixels;

    struct Lines(Vec<Vec<Said>>, Picking);

    impl Picks for Lines {
        fn picking(&self) -> &Picking {
            &self.1
        }
        fn pieces(&self) -> usize {
            self.0.len()
        }
        fn texts(&self, piece: usize) -> Vec<Said> {
            self.0[piece].clone()
        }
        fn roll(&mut self, _: Pixels) {}
    }

    fn said(before: &str, text: &str, after: &str) -> Said {
        Said { before: before.into(), text: text.into(), after: after.into() }
    }

    fn pick(view: &Lines, from: (usize, usize, usize), to: (usize, usize, usize)) -> Option<String> {
        let spot = |(piece, text, byte)| Spot { piece, text, byte };
        let (a, b) = (spot(from), spot(to));
        view.1.0.borrow_mut().ends = Some([a..a, b..b]);
        view.selected()
    }

    #[test]
    fn copies_what_is_between() {
        let view = Lines(
            vec![
                vec![said("", "First line", "\n")],
                vec![said("• ", "one", "\t"), said("", "two", "\n")],
                vec![],
                vec![said("", "last", "\n")],
            ],
            Picking::default(),
        );
        assert_eq!(view.selected(), None);
        assert_eq!(pick(&view, (0, 0, 6), (1, 1, 1)).unwrap(), "line\n• one\tt");
        // The same the other way round
        assert_eq!(pick(&view, (1, 1, 1), (0, 0, 6)).unwrap(), "line\n• one\tt");
        assert_eq!(pick(&view, (1, 0, 1), (3, 0, 4)).unwrap(), "ne\ttwo\nlast");
        assert_eq!(pick(&view, (0, 0, 3), (0, 0, 3)), None);
        // Up to the start of a line, the line itself isn't in it.
        assert_eq!(pick(&view, (0, 0, 0), (1, 0, 0)).unwrap(), "First line");
        view.1.all(view.pieces());
        assert_eq!(view.selected().unwrap(), "First line\n• one\ttwo\nlast");
        assert_eq!(view.everything(), "First line\n• one\ttwo\nlast");
        assert_eq!(view.1.within(1, 1, 3), Some(0..3));
        assert!(view.1.clear() && !view.1.clear() && view.1.within(1, 1, 3).is_none());
    }

    #[test]
    fn finds_words() {
        let text = "let größe_2 = a+b;";
        let at = |part: &str| text.find(part).unwrap();
        assert_eq!(&text[word(text, at("öße"))], "größe_2");
        assert_eq!(&text[word(text, at(" ="))], "größe_2");
        assert_eq!(&text[word(text, at("+"))], "a");
        assert_eq!(&text[word(text, text.len())], "");
        assert_eq!(&text[word("  ", 1)], "");
        assert_eq!(word("", 0), 0..0);
    }
}

//! A text field for one line.

use crate::style::ui;
use gpui::{prelude::*, *};
use std::ops::Range;

actions!(
    input,
    [
        Backspace,
        Delete,
        DeleteWord,
        DeleteToStart,
        Left,
        Right,
        WordLeft,
        WordRight,
        SelectLeft,
        SelectRight,
        SelectWordLeft,
        SelectWordRight,
        SelectAll,
        Home,
        End,
        SelectHome,
        SelectEnd,
        Paste,
        Cut,
        Copy,
        Undo,
        Submit,
        ShowCharacterPalette,
    ]
);

pub fn keys() -> Vec<KeyBinding> {
    let c = Some("Input");
    let mut keys = vec![
        KeyBinding::new("backspace", Backspace, c),
        KeyBinding::new("shift-backspace", Backspace, c),
        KeyBinding::new("delete", Delete, c),
        KeyBinding::new("left", Left, c),
        KeyBinding::new("right", Right, c),
        KeyBinding::new("shift-left", SelectLeft, c),
        KeyBinding::new("shift-right", SelectRight, c),
        KeyBinding::new("home", Home, c),
        KeyBinding::new("end", End, c),
        KeyBinding::new("shift-home", SelectHome, c),
        KeyBinding::new("shift-end", SelectEnd, c),
        KeyBinding::new("enter", Submit, c),
    ];
    if cfg!(target_os = "macos") {
        keys.extend([
            KeyBinding::new("alt-backspace", DeleteWord, c),
            KeyBinding::new("cmd-backspace", DeleteToStart, c),
            KeyBinding::new("alt-left", WordLeft, c),
            KeyBinding::new("alt-right", WordRight, c),
            KeyBinding::new("alt-shift-left", SelectWordLeft, c),
            KeyBinding::new("alt-shift-right", SelectWordRight, c),
            KeyBinding::new("cmd-left", Home, c),
            KeyBinding::new("cmd-right", End, c),
            KeyBinding::new("cmd-shift-left", SelectHome, c),
            KeyBinding::new("cmd-shift-right", SelectEnd, c),
            KeyBinding::new("ctrl-a", Home, c),
            KeyBinding::new("ctrl-e", End, c),
            KeyBinding::new("cmd-a", SelectAll, c),
            KeyBinding::new("cmd-c", Copy, c),
            KeyBinding::new("cmd-x", Cut, c),
            KeyBinding::new("cmd-v", Paste, c),
            KeyBinding::new("cmd-z", Undo, c),
            KeyBinding::new("ctrl-cmd-space", ShowCharacterPalette, c),
        ]);
    } else {
        keys.extend([
            KeyBinding::new("ctrl-backspace", DeleteWord, c),
            KeyBinding::new("ctrl-left", WordLeft, c),
            KeyBinding::new("ctrl-right", WordRight, c),
            KeyBinding::new("ctrl-shift-left", SelectWordLeft, c),
            KeyBinding::new("ctrl-shift-right", SelectWordRight, c),
            KeyBinding::new("ctrl-a", SelectAll, c),
            KeyBinding::new("ctrl-c", Copy, c),
            KeyBinding::new("ctrl-x", Cut, c),
            KeyBinding::new("ctrl-v", Paste, c),
            KeyBinding::new("ctrl-z", Undo, c),
        ]);
    }
    keys
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum InputEvent {
    Changed,
    Submitted,
    Left,
}

pub struct Input {
    focus: FocusHandle,
    text: String,
    placeholder: SharedString,
    label: SharedString,
    secret: bool,
    selected: Range<usize>,
    reversed: bool,
    marked: Option<Range<usize>>,
    before: Vec<(String, Range<usize>)>,
    line: Option<ShapedLine>,
    bounds: Option<Bounds<Pixels>>,
    /// How far a long text is pushed to the left, so that the cursor stays in sight
    scrolled: Pixels,
    dragging: bool,
    _left: Subscription,
}

impl EventEmitter<InputEvent> for Input {}

impl Focusable for Input {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

const DOT: &str = "•";

impl Input {
    /// `label` is what a screen reader says.
    pub fn new(
        label: impl Into<SharedString>,
        placeholder: impl Into<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle();
        let left = cx.on_blur(&focus, window, |_, _, cx| cx.emit(InputEvent::Left));
        Self {
            focus,
            text: String::new(),
            placeholder: placeholder.into(),
            label: label.into(),
            secret: false,
            selected: 0..0,
            reversed: false,
            marked: None,
            before: Vec::new(),
            line: None,
            bounds: None,
            scrolled: px(0.),
            dragging: false,
            _left: left,
        }
    }

    pub fn secret(mut self) -> Self {
        self.secret = true;
        self
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    /// Takes the text out and leaves nothing of it.
    pub fn take_secret(&mut self) -> zeroize::Zeroizing<String> {
        let text = zeroize::Zeroizing::new(std::mem::take(&mut self.text));
        self.forget();
        self.selected = 0..0;
        text
    }

    fn forget(&mut self) {
        for (mut text, _) in self.before.drain(..) {
            zeroize::Zeroize::zeroize(&mut text);
        }
    }

    /// Without telling anyone that it changed.
    pub fn set_text(&mut self, text: impl Into<String>, cx: &mut Context<Self>) {
        self.text = text.into().replace(['\n', '\r'], " ");
        self.selected = self.text.len()..self.text.len();
        self.reversed = false;
        self.marked = None;
        self.before.clear();
        self.scrolled = px(0.);
        cx.notify();
    }

    pub fn select(&mut self, range: Range<usize>, cx: &mut Context<Self>) {
        self.selected = range.start.min(self.text.len())..range.end.min(self.text.len());
        self.reversed = false;
        cx.notify();
    }

    pub fn cursor(&self) -> usize {
        if self.reversed { self.selected.start } else { self.selected.end }
    }

    fn shown(&self) -> SharedString {
        if self.secret { DOT.repeat(self.text.chars().count()).into() } else { self.text.clone().into() }
    }

    /// From a place in the text to the same place in what is shown.
    fn to_shown(&self, at: usize) -> usize {
        if self.secret { self.text[..at].chars().count() * DOT.len() } else { at }
    }

    fn real_place(&self, at: usize) -> usize {
        if !self.secret {
            return at;
        }
        self.text.char_indices().nth(at / DOT.len()).map_or(self.text.len(), |(i, _)| i)
    }

    fn move_to(&mut self, at: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.selected = at..at;
        self.reversed = false;
        window.notify_text_selection_changed(&self.focus);
        cx.notify();
    }

    fn select_to(&mut self, at: usize, window: &mut Window, cx: &mut Context<Self>) {
        let anchor = if self.reversed { self.selected.end } else { self.selected.start };
        self.reversed = at < anchor;
        self.selected = at.min(anchor)..at.max(anchor);
        window.notify_text_selection_changed(&self.focus);
        cx.notify();
    }

    fn before(&self, at: usize) -> usize {
        // Marks belong to the letter in front of them.
        let mut iter = self.text[..at].char_indices().rev();
        iter.find(|(_, c)| !is_mark(*c)).map_or(0, |(i, _)| i)
    }

    fn after(&self, at: usize) -> usize {
        let mut iter = self.text[at..].char_indices().skip(1);
        iter.find(|(_, c)| !is_mark(*c)).map_or(self.text.len(), |(i, _)| at + i)
    }

    fn word_before(&self, at: usize) -> usize {
        let text = self.text[..at].trim_end_matches(|c: char| !c.is_alphanumeric());
        text.rfind(|c: char| !c.is_alphanumeric()).map_or(0, |i| i + text[i..].chars().next().map_or(0, char::len_utf8))
    }

    fn word_after(&self, at: usize) -> usize {
        let rest = &self.text[at..];
        let start = rest.find(char::is_alphanumeric).unwrap_or(rest.len());
        rest[start..].find(|c: char| !c.is_alphanumeric()).map_or(self.text.len(), |i| at + start + i)
    }

    fn index_at(&self, position: Point<Pixels>) -> usize {
        let (Some(bounds), Some(line)) = (&self.bounds, &self.line) else { return 0 };
        if self.text.is_empty() {
            return 0;
        }
        self.real_place(line.closest_index_for_x(position.x - bounds.left() + self.scrolled))
    }

    fn erase(&mut self, range: Range<usize>, window: &mut Window, cx: &mut Context<Self>) {
        let range = if self.selected.is_empty() { range } else { self.selected.clone() };
        if !range.is_empty() {
            self.replace(range, "", window, cx);
        }
    }

    fn replace(&mut self, range: Range<usize>, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.before.push((self.text.clone(), self.selected.clone()));
        if self.before.len() > 100 {
            self.before.remove(0);
        }
        let text = text.replace(['\n', '\r'], " ");
        self.text.replace_range(range.clone(), &text);
        let end = range.start + text.len();
        self.selected = end..end;
        self.reversed = false;
        self.marked = None;
        window.notify_text_input_changed(&self.focus);
        cx.emit(InputEvent::Changed);
        cx.notify();
    }

    fn to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        let count = |at: usize| self.text[..at].encode_utf16().count();
        count(range.start)..count(range.end)
    }

    fn range_of_utf16(&self, range: &Range<usize>) -> Range<usize> {
        let find = |wanted: usize| {
            let mut count = 0;
            for (i, c) in self.text.char_indices() {
                if count >= wanted {
                    return i;
                }
                count += c.len_utf16();
            }
            self.text.len()
        };
        find(range.start)..find(range.end)
    }

    fn copy(&mut self, cx: &mut Context<Self>) {
        if !self.selected.is_empty() && !self.secret {
            cx.write_to_clipboard(ClipboardItem::new_string(self.text[self.selected.clone()].to_string()));
        }
    }
}

fn is_mark(c: char) -> bool {
    matches!(c, '\u{300}'..='\u{36f}' | '\u{200d}' | '\u{fe00}'..='\u{fe0f}' | '\u{1f3fb}'..='\u{1f3ff}' | '\u{20d0}'..='\u{20ff}')
}

impl EntityInputHandler for Input {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        actual: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.range_of_utf16(&range);
        *actual = Some(self.to_utf16(&range));
        Some(if self.secret { DOT.repeat(self.text[range].chars().count()) } else { self.text[range].to_string() })
    }

    fn selected_text_range(&mut self, _: bool, _: &mut Window, _: &mut Context<Self>) -> Option<UTF16Selection> {
        Some(UTF16Selection { range: self.to_utf16(&self.selected), reversed: self.reversed })
    }

    fn set_selected_text_range(&mut self, range: Range<usize>, window: &mut Window, cx: &mut Context<Self>) {
        self.selected = self.range_of_utf16(&range);
        self.reversed = false;
        window.notify_text_selection_changed(&self.focus);
        cx.notify();
    }

    fn text_length_utf16(&mut self, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        Some(self.text.encode_utf16().count())
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked.as_ref().map(|r| self.to_utf16(r))
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.marked = None;
        window.notify_text_input_changed(&self.focus);
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range.map(|r| self.range_of_utf16(&r)).or(self.marked.clone()).unwrap_or(self.selected.clone());
        self.replace(range, text, window, cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        selected: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range.map(|r| self.range_of_utf16(&r)).or(self.marked.clone()).unwrap_or(self.selected.clone());
        self.text.replace_range(range.clone(), text);
        let end = range.start + text.len();
        self.marked = (!text.is_empty()).then_some(range.start..end);
        self.selected = match selected {
            Some(inside) => {
                let start = self.text[..range.start].encode_utf16().count();
                self.range_of_utf16(&(start + inside.start..start + inside.end))
            }
            None => end..end,
        };
        self.reversed = false;
        window.notify_text_input_changed(&self.focus);
        cx.emit(InputEvent::Changed);
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range: Range<usize>,
        bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let range = self.range_of_utf16(&range);
        let line = self.line.as_ref()?;
        let x = |at: usize| bounds.left() + line.x_for_index(self.to_shown(at)) - self.scrolled;
        Some(Bounds::from_corners(point(x(range.start), bounds.top()), point(x(range.end), bounds.bottom())))
    }

    fn selection_bounds_for_range(
        &mut self,
        range: Range<usize>,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<Bounds<Pixels>> {
        self.bounds_for_range(range, bounds, window, cx).into_iter().collect()
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        let at = self.index_at(point);
        Some(self.to_utf16(&(at..at)).start)
    }
}

struct Line {
    input: Entity<Input>,
}

struct Painted {
    line: ShapedLine,
    cursor: Option<PaintQuad>,
    selection: Option<PaintQuad>,
    scrolled: Pixels,
}

impl Element for Line {
    type RequestLayoutState = ();
    type PrepaintState = Painted;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = window.line_height().into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Painted {
        let ui = ui(cx);
        let input = self.input.read(cx);
        let style = window.text_style();
        let empty = input.text.is_empty();
        let shown = if empty { input.placeholder.clone() } else { input.shown() };
        let color = if empty { ui.muted.opacity(0.8) } else { style.color };
        let run = |len: usize, underline: bool| TextRun {
            len,
            font: style.font(),
            color,
            background_color: None,
            underline: underline.then(|| UnderlineStyle { color: Some(color), thickness: px(1.), wavy: false }),
            strikethrough: None,
        };
        let runs: Vec<TextRun> = match &input.marked {
            Some(m) if !empty => {
                let (a, b) = (input.to_shown(m.start), input.to_shown(m.end));
                [run(a, false), run(b - a, true), run(shown.len() - b, false)]
                    .into_iter()
                    .filter(|r| r.len > 0)
                    .collect()
            }
            _ => vec![run(shown.len(), false)],
        };
        let size = style.font_size.to_pixels(window.rem_size());
        let line = window.text_system().shape_line(shown, size, &runs, None);
        let x = |at: usize| if empty { px(0.) } else { line.x_for_index(input.to_shown(at)) };

        let cursor = x(input.cursor());
        let room = bounds.size.width - px(2.);
        let mut scrolled = input.scrolled.min((line.width() - room).max(px(0.)));
        if cursor < scrolled {
            scrolled = cursor;
        } else if cursor > scrolled + room {
            scrolled = cursor - room;
        }
        let left = bounds.left() - scrolled;
        let (cursor, selection) = if input.selected.is_empty() {
            let at = Bounds::new(
                point(left + cursor, bounds.top() + px(1.)),
                gpui::size(px(1.5), bounds.size.height - px(2.)),
            );
            (Some(fill(at, ui.accent)), None)
        } else {
            let at = Bounds::from_corners(
                point(left + x(input.selected.start), bounds.top()),
                point(left + x(input.selected.end), bounds.bottom()),
            );
            (None, Some(fill(at, ui.accent.opacity(0.32))))
        };
        Painted { line, cursor, selection, scrolled }
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        painted: &mut Painted,
        window: &mut Window,
        cx: &mut App,
    ) {
        let focus = self.input.read(cx).focus.clone();
        window.handle_input(&focus, ElementInputHandler::new(bounds, self.input.clone()), cx);
        let focused = focus.is_focused(window);
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            if focused && let Some(selection) = painted.selection.take() {
                window.paint_quad(selection);
            }
            let origin = point(bounds.left() - painted.scrolled, bounds.top());
            let _ = painted.line.paint(origin, window.line_height(), TextAlign::Left, None, window, cx);
            if focused && let Some(cursor) = painted.cursor.take() {
                window.paint_quad(cursor);
            }
        });
        let (line, scrolled) = (painted.line.clone(), painted.scrolled);
        self.input.update(cx, |input, _| {
            input.line = Some(line);
            input.bounds = Some(bounds);
            input.scrolled = scrolled;
        });
    }
}

impl Render for Input {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("input")
            .key_context("Input")
            .track_focus(&self.focus)
            .role(Role::TextInput)
            .aria_label(self.label.clone())
            .cursor(CursorStyle::IBeam)
            .w_full()
            .on_action(cx.listener(|this, _: &Backspace, window, cx| {
                this.erase(this.before(this.cursor())..this.cursor(), window, cx)
            }))
            .on_action(cx.listener(|this, _: &Delete, window, cx| {
                this.erase(this.cursor()..this.after(this.cursor()), window, cx)
            }))
            .on_action(cx.listener(|this, _: &DeleteWord, window, cx| {
                this.erase(this.word_before(this.cursor())..this.cursor(), window, cx)
            }))
            .on_action(cx.listener(|this, _: &DeleteToStart, window, cx| this.erase(0..this.cursor(), window, cx)))
            .on_action(cx.listener(|this, _: &Left, window, cx| {
                let to = if this.selected.is_empty() { this.before(this.cursor()) } else { this.selected.start };
                this.move_to(to, window, cx)
            }))
            .on_action(cx.listener(|this, _: &Right, window, cx| {
                let to = if this.selected.is_empty() { this.after(this.cursor()) } else { this.selected.end };
                this.move_to(to, window, cx)
            }))
            .on_action(
                cx.listener(|this, _: &WordLeft, window, cx| this.move_to(this.word_before(this.cursor()), window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &WordRight, window, cx| this.move_to(this.word_after(this.cursor()), window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &SelectLeft, window, cx| this.select_to(this.before(this.cursor()), window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &SelectRight, window, cx| this.select_to(this.after(this.cursor()), window, cx)),
            )
            .on_action(cx.listener(|this, _: &SelectWordLeft, window, cx| {
                this.select_to(this.word_before(this.cursor()), window, cx)
            }))
            .on_action(cx.listener(|this, _: &SelectWordRight, window, cx| {
                this.select_to(this.word_after(this.cursor()), window, cx)
            }))
            .on_action(cx.listener(|this, _: &SelectAll, _, cx| this.select(0..this.text.len(), cx)))
            .on_action(cx.listener(|this, _: &Home, window, cx| this.move_to(0, window, cx)))
            .on_action(cx.listener(|this, _: &End, window, cx| this.move_to(this.text.len(), window, cx)))
            .on_action(cx.listener(|this, _: &SelectHome, window, cx| this.select_to(0, window, cx)))
            .on_action(cx.listener(|this, _: &SelectEnd, window, cx| this.select_to(this.text.len(), window, cx)))
            .on_action(cx.listener(|this, _: &Paste, window, cx| {
                if let Some(text) = cx.read_from_clipboard().and_then(|c| c.text()) {
                    this.replace(this.selected.clone(), text.trim_end_matches(['\n', '\r']), window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &Copy, _, cx| this.copy(cx)))
            .on_action(cx.listener(|this, _: &Cut, window, cx| {
                if !this.selected.is_empty() && !this.secret {
                    this.copy(cx);
                    this.replace(this.selected.clone(), "", window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &Undo, window, cx| {
                if let Some((text, selected)) = this.before.pop() {
                    this.text = text;
                    this.selected = selected;
                    window.notify_text_input_changed(&this.focus);
                    cx.emit(InputEvent::Changed);
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|_, _: &Submit, _, cx| cx.emit(InputEvent::Submitted)))
            .on_action(|_: &ShowCharacterPalette, window, _| window.show_character_palette())
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    window.focus(&this.focus, cx);
                    this.dragging = true;
                    let at = this.index_at(event.position);
                    match event.click_count {
                        _ if event.modifiers.shift => this.select_to(at, window, cx),
                        2 => this.select(this.word_before(this.after(at))..this.word_after(at), cx),
                        3 => this.select(0..this.text.len(), cx),
                        _ => this.move_to(at, window, cx),
                    }
                    cx.stop_propagation();
                }),
            )
            .on_mouse_up(MouseButton::Left, cx.listener(|this, _, _, _| this.dragging = false))
            .on_mouse_up_out(MouseButton::Left, cx.listener(|this, _, _, _| this.dragging = false))
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, window, cx| {
                if this.dragging && event.pressed_button == Some(MouseButton::Left) {
                    this.select_to(this.index_at(event.position), window, cx);
                }
            }))
            .child(Line { input: cx.entity() })
    }
}

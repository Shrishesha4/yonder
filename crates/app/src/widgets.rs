//! Small parts that are used all over the window.

use crate::commands::{self, Command};
use crate::icons::{Icon, icon};
use crate::style::{Ui, ui};
use gpui::{prelude::*, *};
use std::rc::Rc;

pub struct Tip {
    text: SharedString,
    keys: Option<SharedString>,
}

impl Render for Tip {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let ui = ui(cx);
        div().p_1().child(
            ui.floating()
                .rounded(ui.radius)
                .flex()
                .gap_2()
                .px_2()
                .py_1()
                .max_w(ui.px(420.))
                .font_family(ui.font.clone())
                .text_size(ui.small())
                .text_color(ui.text)
                .child(self.text.clone())
                .children(self.keys.clone().map(|k| div().text_color(ui.muted).child(k))),
        )
    }
}

pub fn tip(text: impl Into<SharedString>) -> impl Fn(&mut Window, &mut App) -> AnyView {
    let text = text.into();
    move |_, cx| cx.new(|_| Tip { text: text.clone(), keys: None }).into()
}

/// With the keys that do the same.
pub fn tip_for(name: &'static str) -> impl Fn(&mut Window, &mut App) -> AnyView {
    move |_, cx| {
        let command = commands::find(name).expect("a command");
        let keys = keys_of(command, cx);
        cx.new(|_| Tip { text: command.title.into(), keys }).into()
    }
}

pub fn keys_of(command: &Command, cx: &App) -> Option<SharedString> {
    let own = &crate::state::yonder(cx).settings.keys;
    let mine = own.iter().find(|(_, name)| *name == command.name).map(|(keys, _)| keys.as_str());
    // A key may have been given to something else.
    let keys = mine.or_else(|| command.keys().iter().copied().find(|k| !own.contains_key(*k)))?;
    Some(pretty_keys(keys, cx).into())
}

/// Shows keys the way they are written in the settings, like `cmd-shift-n` or `g g`.
pub fn pretty_keys(keys: &str, cx: &App) -> String {
    let os = cx.platform_info().os;
    let one = |k: &str| Keystroke::parse_with_os(k, os).map_or_else(|_| k.to_string(), |k| pretty(&k));
    keys.split(' ').map(one).collect::<Vec<_>>().join(" ")
}

/// `⇧⌘N` on a Mac, `Ctrl+Shift+N` elsewhere.
fn pretty(key: &Keystroke) -> String {
    let m = key.modifiers;
    let name = match key.key.as_str() {
        "enter" => "↩",
        "backspace" => "⌫",
        "delete" => "⌦",
        "escape" => "esc",
        "space" => "space",
        "left" => "←",
        "right" => "→",
        "up" => "↑",
        "down" => "↓",
        "tab" => "⇥",
        "pageup" => "page up",
        "pagedown" => "page down",
        other => other,
    };
    let name = if name.chars().count() == 1 { name.to_uppercase() } else { name.to_string() };
    if cfg!(target_os = "macos") {
        let signs = [(m.control, "⌃"), (m.alt, "⌥"), (m.shift, "⇧"), (m.platform, "⌘")];
        signs.iter().filter(|(on, _)| *on).map(|(_, s)| *s).collect::<String>() + &name
    } else {
        let words = [(m.control, "Ctrl+"), (m.alt, "Alt+"), (m.shift, "Shift+"), (m.platform, "Super+")];
        words.iter().filter(|(on, _)| *on).map(|(_, s)| *s).collect::<String>() + &name
    }
}

/// Whether keys are shown next to what they do. So it is while Cmd or Ctrl is held for a moment.
pub struct Hints(pub bool);

impl Global for Hints {}

/// The keys of something, shown while [`Hints`] are. Otherwise it takes no room.
#[derive(IntoElement)]
pub enum Hint {
    /// Those of a command, below its tool
    Below(&'static str),
    /// Those of a command, at the right end of its field
    End(&'static str),
    /// Any, in a row with other things
    Inline(String),
}

impl RenderOnce for Hint {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        if !cx.try_global::<Hints>().is_some_and(|h| h.0) {
            return div().absolute().into_any_element();
        }
        let ui = crate::style::ui(cx);
        let keys = match &self {
            Self::Below(name) | Self::End(name) => commands::find(name).and_then(|c| keys_of(c, cx)),
            Self::Inline(keys) => Some(pretty_keys(keys, cx).into()),
        };
        let Some(keys) = keys else { return div().absolute().into_any_element() };
        let pill = div()
            .flex_none()
            .px_1()
            .rounded(px(4.))
            .bg(ui.accent)
            .text_color(ui.on_accent)
            .text_size(ui.size * 0.77)
            .line_height(relative(1.5))
            .whitespace_nowrap()
            .font_weight(FontWeight::MEDIUM)
            .child(keys);
        match self {
            Self::Inline(_) => pill.into_any_element(),
            Self::End(_) => {
                div().absolute().right(px(4.)).top_0().h_full().flex().items_center().child(pill).into_any_element()
            }
            Self::Below(_) => {
                let row = div().absolute().left_0().w_full().bottom(ui.px(-7.)).flex().justify_center().child(pill);
                // Above its neighbours, and not cut off by what it is in
                deferred(row).into_any_element()
            }
        }
    }
}

/// A button that is only an icon.
pub fn tool(id: impl Into<ElementId>, which: Icon, on: bool, ui: &Rc<Ui>) -> Stateful<Div> {
    let hover = ui.hover;
    div()
        .id(id)
        .role(Role::Button)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(ui.px(26.))
        .rounded(ui.radius)
        .when(on, |d| d.bg(ui.accent.opacity(0.18)))
        .hover(move |d| d.bg(hover))
        .child(icon(which, ui.px(16.), if on { ui.accent } else { ui.muted }))
}

/// A tool that does one of the commands.
pub fn command_tool(name: &'static str, which: Icon, on: bool, enabled: bool, ui: &Rc<Ui>) -> Stateful<Div> {
    let command = commands::find(name).expect("a command");
    let tool = tool(name, which, on, ui).aria_label(command.title).tooltip(tip_for(name));
    tool.when(!enabled, |d| d.opacity(0.35)).when(enabled, |d| {
        d.relative()
            .child(Hint::Below(name))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(move |_, window, cx| window.dispatch_action((command.build)(), cx))
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Look {
    Main,
    Plain,
    Danger,
}

pub fn button(id: impl Into<ElementId>, text: impl Into<SharedString>, look: Look, ui: &Rc<Ui>) -> Stateful<Div> {
    let (back, front) = match look {
        Look::Main => (ui.accent, ui.on_accent),
        Look::Plain => (ui.muted.opacity(0.16), ui.text),
        Look::Danger => (ui.danger.opacity(0.16), ui.danger),
    };
    div()
        .id(id)
        .role(Role::Button)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .gap_1p5()
        .h(ui.px(28.))
        .px_3()
        .rounded(ui.radius)
        .bg(back)
        .text_color(front)
        .hover(move |d| d.opacity(0.85))
        .active(move |d| d.opacity(0.7))
        .child(text.into())
}

pub fn switch(id: impl Into<ElementId>, on: bool, label: impl Into<SharedString>, ui: &Rc<Ui>) -> Stateful<Div> {
    let id = id.into();
    let (from, spring) = (if on { 1.0_f32 } else { 0.0 }, ui.spring());
    let travel = ui.px(34.) - ui.px(16.) - px(4.);
    let (accent, off, knob) = (ui.accent, ui.muted.opacity(0.35), if on { ui.on_accent } else { ui.raised });
    div()
        .id(id.clone())
        .role(Role::Switch)
        .aria_label(label)
        .aria_toggled(if on { Toggled::True } else { Toggled::False })
        .flex_none()
        .w(ui.px(34.))
        .h(ui.px(20.))
        .p(px(2.))
        .rounded_full()
        .bg(if on { accent } else { off })
        .child(div().size(ui.px(16.)).rounded_full().bg(knob).with_spring(
            (id, "knob"),
            SpringAnimation::new(spring).to(from),
            move |d, v: f32| d.ml(travel * v),
        ))
}

/// One of a few choices side by side.
pub fn segments<T: Copy + PartialEq + 'static>(
    id: &'static str,
    now: T,
    all: &[(T, &'static str)],
    ui: &Rc<Ui>,
    pick: impl Fn(T, &mut Window, &mut App) + 'static,
) -> Div {
    let pick = Rc::new(pick);
    div().flex().flex_none().p(px(2.)).gap(px(2.)).rounded(ui.radius).bg(ui.muted.opacity(0.14)).children(
        all.iter().enumerate().map(|(i, &(value, name))| {
            let (on, pick) = (value == now, pick.clone());
            div()
                .id((id, i))
                .role(Role::RadioButton)
                .aria_label(name)
                .aria_toggled(if on { Toggled::True } else { Toggled::False })
                .px_2p5()
                .h(ui.px(24.))
                .flex()
                .items_center()
                .rounded(ui.inner())
                .text_color(if on { ui.text } else { ui.muted })
                .when(on, |d| d.bg(ui.raised).shadow_xs())
                .when(!on, |d| d.hover(|d| d.text_color(ui.text)))
                .child(name)
                .on_click(move |_, window, cx| pick(value, window, cx))
                .map(|d| {
                    #[cfg(feature = "tour")]
                    let d = d.seen(&format!("{id}-{i}"));
                    d
                })
        }),
    )
}

/// Notes where something is drawn, for the walk through the window. Does nothing in the program itself.
pub trait Seen: ParentElement + Sized {
    #[cfg(not(feature = "tour"))]
    fn seen(self, _: &str) -> Self {
        self
    }

    #[cfg(feature = "tour")]
    fn seen(self, name: &str) -> Self {
        let name = name.to_string();
        let note = move |b: Bounds<Pixels>, _: &mut Window, _: &mut App| {
            SEEN.with_borrow_mut(|seen| _ = seen.insert(name, b));
        };
        self.child(canvas(note, |_, _, _, _| {}).absolute().top_0().left_0().size_full())
    }
}

impl<T: ParentElement + Sized> Seen for T {}

#[cfg(feature = "tour")]
thread_local! {
    pub static SEEN: std::cell::RefCell<std::collections::HashMap<String, Bounds<Pixels>>> = Default::default();
}

/// What is being dragged is this one, and not another one on the same page.
struct Sliding(&'static str);

/// A value on a line. Changes at once while the pointer moves.
pub fn slider(
    id: &'static str,
    value: f32,
    range: std::ops::RangeInclusive<f32>,
    step: f32,
    ui: &Rc<Ui>,
    set: impl Fn(f32, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    const THUMB: f32 = 14.;
    let (low, high) = (*range.start(), *range.end());
    let part = ((value - low) / (high - low)).clamp(0.0, 1.0);
    let bounds: Rc<std::cell::Cell<Bounds<Pixels>>> = Rc::default();
    let at = Rc::new(move |x: Pixels, b: Bounds<Pixels>, window: &mut Window, cx: &mut App| {
        // The middle of the thumb is what follows the pointer.
        let part = ((x - b.left() - px(THUMB / 2.)) / (b.size.width - px(THUMB))).clamp(0.0, 1.0);
        let value = low + (((high - low) * part) / step).round() * step;
        set(value.clamp(low, high), window, cx);
    });
    let (down, seen) = (at.clone(), bounds.clone());
    div()
        .id(id)
        .seen(id)
        .role(Role::Slider)
        .aria_numeric_value(value as f64)
        .aria_min_numeric_value(low as f64)
        .aria_max_numeric_value(high as f64)
        .relative()
        .flex_none()
        .w(px(180.))
        .h(px(20.))
        .flex()
        .items_center()
        .on_mouse_down(MouseButton::Left, move |e, window, cx| down(e.position.x, seen.get(), window, cx))
        .on_drag(Sliding(id), |_, _, _, cx| cx.new(|_| Empty))
        .on_drag_move::<Sliding>(move |e, window, cx| {
            if e.drag(cx).0 == id {
                at(e.event.position.x, e.bounds, window, cx);
            }
        })
        .child(canvas(move |b, _, _| bounds.set(b), |_, _, _, _| {}).absolute().size_full())
        .child(
            div()
                .w_full()
                .h(px(4.))
                .rounded_full()
                .bg(ui.muted.opacity(0.25))
                .child(div().h_full().w(relative(part)).rounded_full().bg(ui.accent)),
        )
        .child(
            div()
                .absolute()
                .left(relative(part))
                .ml(px(-THUMB * part))
                .size(px(THUMB))
                .rounded_full()
                .bg(ui.accent)
                .border_2()
                .border_color(ui.raised)
                .shadow_sm(),
        )
}

pub fn bar(part: Option<f32>, color: Hsla, ui: &Rc<Ui>, id: impl Into<ElementId>) -> AnyElement {
    let track = div().w_full().h(px(4.)).rounded_full().overflow_hidden().bg(ui.muted.opacity(0.22));
    match part {
        Some(part) => track.child(div().h_full().w(relative(part)).rounded_full().bg(color)).into_any_element(),
        None => track.child(running(color, id, ui)).into_any_element(),
    }
}

/// A light that runs along a line while nobody knows how long something will take.
pub fn running(color: Hsla, id: impl Into<ElementId>, ui: &Rc<Ui>) -> AnyElement {
    let light = div().absolute().top_0().h_full().w(relative(0.3)).rounded_full().bg(color);
    if ui.pace == 0.0 {
        return light.w_full().opacity(0.6).into_any_element();
    }
    let cycle = Animation::new(std::time::Duration::from_millis(1100)).repeat().with_easing(ease_in_out);
    div()
        .relative()
        .size_full()
        .child(light.with_animation(id, cycle, |d, t| d.left(relative(t * 1.3 - 0.3))))
        .into_any_element()
}

/// Keys, drawn as small caps.
pub fn key(text: impl Into<SharedString>, ui: &Rc<Ui>) -> Div {
    div().flex_none().text_size(ui.small()).text_color(ui.muted).child(text.into())
}

/// The box around a text field.
pub fn field(ui: &Rc<Ui>, focused: bool) -> Div {
    div()
        .flex()
        .items_center()
        .gap_1p5()
        .h(ui.px(28.))
        .px_2()
        .rounded(ui.radius)
        .bg(ui.field)
        .border_1()
        .border_color(if focused { ui.accent } else { ui.border })
}

/// The same at the bottom, for what scrolls sideways
pub fn bar_sideways(id: &'static str, handle: &ScrollHandle, ui: &Rc<Ui>) -> impl IntoElement {
    let (handle, color) = (handle.clone(), ui.muted);
    let (bounds, hidden) = (handle.bounds(), handle.max_offset().x);
    let width = bounds.size.width;
    let needed = hidden > px(1.) && width > px(40.);
    struct Held(Bounds<Pixels>);
    let long = if needed { (width * (width / (width + hidden))).max(px(28.)) } else { px(0.) };
    let left = if needed { (width - long) * (-handle.offset().x / hidden).clamp(0.0, 1.0) } else { px(0.) };
    let go = Rc::new(move |x: Pixels, window: &mut Window| {
        let part = ((x - bounds.left() - long / 2.) / (width - long)).clamp(0.0, 1.0);
        handle.set_offset(point(-hidden * part, handle.offset().y));
        window.refresh();
    });
    let drag = go.clone();
    div().id(SharedString::from(format!("{id}-bar"))).absolute().bottom_0().left_0().w_full().h(px(11.)).when(
        needed,
        |d| {
            d.occlude()
                .on_mouse_down(MouseButton::Left, move |e, window, cx| {
                    cx.stop_propagation();
                    go(e.position.x, window)
                })
                .on_drag(Held(bounds), |_, _, _, cx| cx.new(|_| Empty))
                .on_drag_move::<Held>(move |e, window, cx| {
                    if e.drag(cx).0 == bounds {
                        drag(e.event.position.x, window)
                    }
                })
                .group("sideways")
                .child(
                    div()
                        .absolute()
                        .left(left)
                        .bottom(px(2.))
                        .h(px(6.))
                        .w(long)
                        .rounded_full()
                        .bg(color.opacity(0.35))
                        .group_hover("sideways", move |d| d.bg(color.opacity(0.6))),
                )
        },
    )
}

/// A bar that shows and sets how far a list is scrolled. Only there while the list doesn't fit.
pub fn scrollbar(id: &'static str, handle: &ScrollHandle, ui: &Rc<Ui>) -> impl IntoElement {
    let (handle, color) = (handle.clone(), ui.muted);
    let (bounds, hidden) = (handle.bounds(), handle.max_offset().y);
    let height = bounds.size.height;
    let needed = hidden > px(1.) && height > px(40.);
    /// By where it is, because both halves of the window have bars with the same name.
    struct Held(Bounds<Pixels>);
    let long = if needed { (height * (height / (height + hidden))).max(px(28.)) } else { px(0.) };
    let top = if needed { (height - long) * (-handle.offset().y / hidden).clamp(0.0, 1.0) } else { px(0.) };
    let go = move |y: Pixels, window: &mut Window| {
        let part = ((y - bounds.top() - long / 2.) / (height - long)).clamp(0.0, 1.0);
        handle.set_offset(point(handle.offset().x, -hidden * part));
        window.refresh();
    };
    let go = Rc::new(go);
    let drag = go.clone();
    let track = div().id(id).absolute().top_0().right_0().h_full().w(px(11.));
    track.when(needed, |d| {
        d.occlude()
            .on_mouse_down(MouseButton::Left, move |e, window, cx| {
                cx.stop_propagation();
                go(e.position.y, window)
            })
            .on_drag(Held(bounds), |_, _, _, cx| cx.new(|_| Empty))
            .on_drag_move::<Held>(move |e, window, cx| {
                if e.drag(cx).0 == bounds {
                    drag(e.event.position.y, window)
                }
            })
            .group("scrollbar")
            .child(
                div()
                    .absolute()
                    .top(top)
                    .right(px(2.))
                    .w(px(6.))
                    .h(long)
                    .rounded_full()
                    .bg(color.opacity(0.35))
                    .group_hover("scrollbar", move |d| d.bg(color.opacity(0.6))),
            )
    })
}

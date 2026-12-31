//! The larger tools, such as the comparison of two folders: one at a time, in the middle of the window.

use crate::icons::{Icon, icon};
use crate::input::Input;
use crate::shell::Shell;
use crate::style::Ui;
use crate::widgets::tool;
use futures::StreamExt;
use gpui::{prelude::*, *};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

/// What is open now
#[derive(Clone)]
pub struct Sheet {
    pub view: AnyView,
    pub focus: FocusHandle,
    /// Small ones are only as tall as what is in them.
    pub small: bool,
    pub unsaved: Option<Unsaved>,
}

pub type Act = Box<dyn FnOnce(&mut Window, &mut App)>;

/// Gets what is to happen afterwards
pub type Save = Rc<dyn Fn(Act, &mut Window, &mut App)>;

/// Work that would be lost if the sheet just went away
#[derive(Clone)]
pub struct Unsaved {
    /// What it is, such as the name of a file
    pub name: SharedString,
    pub is_there: Rc<dyn Fn(&App) -> bool>,
    /// Saves it and then goes on. Doesn't go on if that fails.
    pub save: Save,
}

pub fn open<V: Render + Focusable>(view: Entity<V>, small: bool, window: &mut Window, cx: &mut App) {
    show(Sheet { focus: view.focus_handle(cx), view: view.into(), small, unsaved: None }, window, cx);
}

/// For those in which something can be changed. They don't go away before that is saved, or meant to be lost.
pub fn open_with_work<V: Render + Focusable>(view: Entity<V>, work: Unsaved, window: &mut Window, cx: &mut App) {
    show(Sheet { focus: view.focus_handle(cx), view: view.into(), small: false, unsaved: Some(work) }, window, cx);
}

fn show(sheet: Sheet, window: &mut Window, cx: &mut App) {
    let Some(shell) = Shell::of(window) else { return };
    // Later, because the window itself may be what is asking.
    window.defer(cx, move |window, cx| shell.update(cx, |shell, cx| shell.show_sheet(sheet, window, cx)));
}

pub fn close(window: &mut Window, cx: &mut App) {
    if let Some(shell) = Shell::of(window) {
        window.defer(cx, move |window, cx| shell.update(cx, |shell, cx| shell.close_sheet(window, cx)));
    }
}

/// A question with two ways to go on, and one to leave everything as it is
pub fn ask(
    title: impl Into<SharedString>,
    text: impl Into<SharedString>,
    main: (&'static str, Act),
    other: (&'static str, Act),
    window: &mut Window,
    cx: &mut App,
) {
    let Some(shell) = Shell::of(window) else { return };
    let (title, text) = (title.into(), text.into());
    window.defer(cx, move |window, cx| {
        shell.update(cx, |shell, cx| {
            let dialog = cx.new(|cx| crate::dialogs::Dialog::either(title, text, main, other, cx));
            shell.show(dialog, window, cx);
        });
    });
}

/// The line at the top, with what it is about and a way out.
pub fn head(which: Icon, title: impl Into<SharedString>, detail: impl Into<SharedString>, ui: &Rc<Ui>) -> Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap_2()
        .h(ui.px(44.))
        .pl_4()
        .pr_2()
        .border_b_1()
        .border_color(ui.border)
        .child(icon(which, ui.px(18.), ui.accent))
        .child(div().flex_none().font_weight(FontWeight::SEMIBOLD).child(title.into()))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_ellipsis_start()
                .text_size(ui.small())
                .text_color(ui.muted)
                .child(detail.into()),
        )
        .child(
            tool("close-sheet", Icon::close, false, ui).aria_label("Close").on_click(|_, window, cx| close(window, cx)),
        )
}

/// The line at the bottom
pub fn foot(ui: &Rc<Ui>) -> Div {
    div().flex().flex_none().items_center().gap_2().min_h(ui.px(46.)).px_4().py_2().border_t_1().border_color(ui.border)
}

/// Something with a short label in front of it
pub fn labelled(label: impl Into<SharedString>, width: f32, child: impl IntoElement, ui: &Rc<Ui>) -> Div {
    div()
        .flex()
        .items_center()
        .gap_3()
        .child(div().flex_none().w(px(width)).text_color(ui.muted).child(label.into()))
        .child(div().flex_1().min_w_0().child(child))
}

/// A choice that is on or off, as a word to click
pub fn choice(id: impl Into<ElementId>, name: impl Into<SharedString>, on: bool, ui: &Rc<Ui>) -> Stateful<Div> {
    let name = name.into();
    div()
        .id(id)
        .role(Role::CheckBox)
        .aria_label(name.clone())
        .aria_toggled(if on { Toggled::True } else { Toggled::False })
        .flex()
        .flex_none()
        .items_center()
        .h(ui.px(24.))
        .px_2()
        .rounded(ui.inner())
        .bg(if on { ui.accent.opacity(0.2) } else { ui.muted.opacity(0.1) })
        .text_color(if on { ui.text } else { ui.muted })
        .text_size(ui.small())
        .hover(|d| d.opacity(0.8))
        .child(name)
}

/// A row in one of the long lists
pub fn line(at: usize, on: bool, ui: &Rc<Ui>) -> Stateful<Div> {
    div()
        .id(at)
        .w_full()
        .flex()
        .items_center()
        .gap_2()
        .h(ui.row)
        .px_2()
        .rounded(ui.inner())
        .when(on, |d| d.bg(ui.accent.opacity(0.2)))
        .when(!on, |d| d.hover(|d| d.bg(ui.hover)))
}

/// Tab goes from one field to the next. True if that key was meant.
pub fn tab(fields: &[&Entity<Input>], e: &KeyDownEvent, window: &mut Window, cx: &mut App) -> bool {
    if e.keystroke.key != "tab" || fields.is_empty() {
        return false;
    }
    let now = fields.iter().position(|f| f.focus_handle(cx).is_focused(window));
    let next = match (now, e.keystroke.modifiers.shift) {
        (None, _) => 0,
        (Some(at), false) => (at + 1) % fields.len(),
        (Some(at), true) => (at + fields.len() - 1) % fields.len(),
    };
    window.focus(&fields[next].focus_handle(cx), cx);
    // What is there is often to be replaced.
    fields[next].update(cx, |i, cx| i.select(0..usize::MAX, cx));
    cx.stop_propagation();
    true
}

/// Something to call from other threads. Then `act` runs here, but not more often than `pace`.
pub fn waker<V: 'static>(
    pace: Duration,
    act: impl Fn(&mut V, &mut Context<V>) + 'static,
    cx: &mut Context<V>,
) -> (Arc<dyn Fn() + Send + Sync>, Task<()>) {
    let (tx, mut wakes) = futures::channel::mpsc::channel::<()>(1);
    let task = cx.spawn(async move |this, cx| {
        while wakes.next().await.is_some() {
            cx.background_executor().timer(pace).await;
            if this.update(cx, &act).is_err() {
                break;
            }
        }
    });
    (Arc::new(move || _ = tx.clone().try_send(())), task)
}

/// Draws again now and then while something is going on.
pub fn ticking<V: 'static>(busy: impl Fn(&V) -> bool + 'static, cx: &mut Context<V>) {
    cx.spawn(async move |this, cx| {
        loop {
            cx.background_executor().timer(Duration::from_millis(100)).await;
            let more = this.update(cx, |this, cx| {
                cx.notify();
                busy(this)
            });
            if !more.unwrap_or(false) {
                break;
            }
        }
    })
    .detach();
}

/// Whether Yonder runs apart from the person's real files, as in tests.
pub fn is_apart() -> bool {
    std::env::var_os("YONDER_HOME").is_some()
}

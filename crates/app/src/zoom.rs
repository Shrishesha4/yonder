//! Making something larger that is looked at: with two fingers, with the wheel and a key, or with these buttons.

use crate::icons::Icon;
use crate::style::Ui;
use crate::widgets::{Seen, tool};
use gpui::{prelude::*, *};
use std::rc::Rc;

pub const LEAST: f32 = 0.1;
pub const MOST: f32 = 12.;

/// How much the wheel makes something larger, if it is turned for that
pub fn wheel(e: &ScrollEvent) -> Option<f32> {
    let wanted = if cfg!(target_os = "macos") { e.modifiers.platform } else { e.modifiers.control };
    wanted.then(|| (f32::from(e.delta.pixel_delta(px(20.)).y) / 240.).exp())
}

/// Where to scroll to so that what is under `at` stays there. `at` is from the corner of what scrolls.
pub fn keep(offset: Point<Pixels>, at: Point<Pixels>, by: f32) -> Point<Pixels> {
    point(at.x - (at.x - offset.x) * by, at.y - (at.y - offset.y) * by)
}

/// Lies in the corner. `step` is told how much larger things should get, and 0 means that all should fit again.
pub fn buttons(
    about: impl Into<SharedString>,
    now: f32,
    ui: &Rc<Ui>,
    step: impl Fn(f32, &mut Window, &mut App) + 'static,
) -> Div {
    let step = Rc::new(step);
    let act = |by: f32| {
        let step = step.clone();
        move |_: &ClickEvent, window: &mut Window, cx: &mut App| step(by, window, cx)
    };
    let about = about.into();
    div().absolute().bottom_3().right_4().child(
        ui.floating()
            .rounded(ui.radius)
            .flex()
            .items_center()
            .gap_1()
            .px_1()
            .py_0p5()
            .text_size(ui.small())
            .when(!about.is_empty(), |d| d.child(div().px_1p5().text_color(ui.muted).child(about)))
            .child(tool("smaller", Icon::minus, false, ui).aria_label("Smaller").on_click(act(1. / 1.25)))
            .child(
                div()
                    .id("fit")
                    .role(Role::Button)
                    .aria_label("Fit into the window")
                    .min_w(ui.px(40.))
                    .flex()
                    .justify_center()
                    .rounded(ui.inner())
                    .hover(|d| d.bg(ui.hover))
                    .child(format!("{:.0}%", now * 100.))
                    .on_click(act(0.)),
            )
            .child(tool("larger", Icon::plus, false, ui).seen("larger").aria_label("Larger").on_click(act(1.25))),
    )
}

/// Tells how large the place for something is, whenever that changes.
pub fn measure<V: 'static>(
    view: &Entity<V>,
    now: Size<Pixels>,
    set: impl Fn(&mut V, Size<Pixels>, &mut Context<V>) + 'static,
) -> AnyElement {
    let view = view.downgrade();
    let note = move |b: Bounds<Pixels>, window: &mut Window, cx: &mut App| {
        if b.size != now {
            // Not in the middle of drawing
            window.defer(cx, move |_, cx| {
                let _ = view.update(cx, |this, cx| {
                    set(this, b.size, cx);
                    cx.notify();
                });
            });
        }
    };
    canvas(note, |_, _, _, _| {}).absolute().top_0().left_0().size_full().into_any_element()
}

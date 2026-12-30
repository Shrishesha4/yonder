//! A log as it grows: of a file here or on a server, of a container, or what one of the person's own commands writes.

use crate::commands::Cancel;
use crate::icons::{Icon, icon};
use crate::input::{Input, InputEvent};
use crate::sheet::{self, choice, waker};
use crate::state::{Tone, toast, yonder};
use crate::style::ui;
use crate::widgets::{field, segments, tip, tool};
use gpui::{prelude::*, *};
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;
use yonder_core::script::Script;
use yonder_core::ssh::Lane;
use yonder_core::tail::{Level, Line, Tail};
use yonder_core::{Location, Source, text};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Least {
    All,
    Warnings,
    Errors,
}

pub struct LogView {
    title: SharedString,
    detail: SharedString,
    which: Icon,
    tail: Tail,
    /// It ends by itself, unlike a file that is being followed.
    program: bool,
    lines: VecDeque<Line>,
    /// The number of the first line that is still here
    first: u64,
    /// Numbers of the lines that are shown
    shown: VecDeque<u64>,
    filter: Entity<Input>,
    least: Least,
    wrap: bool,
    paused: bool,
    list: ListState,
    _events: Subscription,
    _wakes: Task<()>,
}

impl Focusable for LogView {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.filter.focus_handle(cx)
    }
}

type Wake = Arc<dyn Fn() + Send + Sync>;

/// Follows a file.
pub fn file(place: Location, window: &mut Window, cx: &mut App) {
    let hub = yonder(cx).hub.clone();
    let source = place.source.clone();
    let start = {
        let path = place.path.clone();
        move |wake: Wake| Tail::file(Arc::new(move || hub.fs(&source, Lane::Browse)), path, wake)
    };
    let detail = place.parent().map(|p| yonder(cx).short(&p)).unwrap_or_default();
    open(Icon::log, place.name(), detail, false, start, window, cx);
}

/// Follows what a container writes.
pub fn container(name: &str, window: &mut Window, cx: &mut App) {
    let title = name.to_string();
    let name = title.clone();
    let start = move |wake: Wake| {
        Tail::program(move || Script::start_merged(yonder_core::docker::logs(&name)?, &Source::LOCAL), wake)
    };
    open(Icon::container, title, "The container's log".into(), true, start, window, cx);
}

/// Shows what a program writes.
pub fn program(
    title: String,
    detail: String,
    start: impl FnOnce() -> std::io::Result<Script> + Send + 'static,
    window: &mut Window,
    cx: &mut App,
) {
    open(Icon::play, title, detail, true, move |wake| Tail::program(start, wake), window, cx);
}

fn open(
    which: Icon,
    title: String,
    detail: String,
    program: bool,
    start: impl FnOnce(Wake) -> Tail,
    window: &mut Window,
    cx: &mut App,
) {
    let view = cx.new(|cx| {
        let filter = cx.new(|cx| Input::new("Filter these lines", "Only lines with…", window, cx));
        let events = cx.subscribe(&filter, |this: &mut LogView, _, event, cx| {
            if *event == InputEvent::Changed {
                this.choose(cx);
            }
        });
        let (wake, wakes) = waker(Duration::from_millis(60), |this: &mut LogView, cx| this.more(cx), cx);
        let list = ListState::new(0, ListAlignment::Top, px(300.));
        list.set_follow_mode(FollowMode::Tail);
        LogView {
            title: title.into(),
            detail: detail.into(),
            which,
            tail: start(wake),
            program,
            lines: VecDeque::new(),
            first: 0,
            shown: VecDeque::new(),
            filter,
            least: Least::All,
            wrap: true,
            paused: false,
            list,
            _events: events,
            _wakes: wakes,
        }
    });
    sheet::open(view, false, window, cx);
}

impl LogView {
    /// Takes in what is new, and lets go of what the log has let go of.
    fn more(&mut self, cx: &mut Context<Self>) {
        if self.paused {
            // Counted, but not moved under the eyes of someone who reads.
            return cx.notify();
        }
        let next = self.first + self.lines.len() as u64;
        let (first, new) = self.tail.since(next);
        // Lines may have come and gone faster than anyone looked.
        let from = next.max(first);
        if first > self.first {
            let gone = ((first - self.first) as usize).min(self.lines.len());
            self.lines.drain(..gone);
            self.first = first;
            let gone = self.shown.iter().take_while(|n| **n < first).count();
            self.shown.drain(..gone);
            self.list.splice(0..gone, 0);
        }
        let wanted = self.filter.read(cx).text().trim().to_lowercase();
        let before = self.shown.len();
        for (i, line) in new.into_iter().enumerate() {
            if fits(&line, self.least, &wanted) {
                self.shown.push_back(from + i as u64);
            }
            self.lines.push_back(line);
        }
        self.list.splice(before..before, self.shown.len() - before);
        cx.notify();
    }

    fn choose(&mut self, cx: &mut Context<Self>) {
        let wanted = self.filter.read(cx).text().trim().to_lowercase();
        let first = self.first;
        self.shown = (0..)
            .zip(&self.lines)
            .filter(|(_, l)| fits(l, self.least, &wanted))
            .map(|(i, _): (u64, _)| first + i)
            .collect();
        self.list.reset(self.shown.len());
        self.list.set_follow_mode(FollowMode::Tail);
        cx.notify();
    }

    pub fn show_least(&mut self, least: Least, cx: &mut Context<Self>) {
        self.least = least;
        self.choose(cx);
    }

    fn pause(&mut self, cx: &mut Context<Self>) {
        self.paused = !self.paused;
        if !self.paused {
            self.more(cx);
            self.list.set_follow_mode(FollowMode::Tail);
        }
        cx.notify();
    }

    fn line(&self, at: usize) -> Option<&Line> {
        self.lines.get((*self.shown.get(at)? - self.first) as usize)
    }

    /// The lines that are shown, as text
    pub fn text(&self) -> String {
        (0..self.shown.len()).filter_map(|at| self.line(at)).map(|l| format!("{}\n", l.text)).collect()
    }
}

fn fits(line: &Line, least: Least, wanted: &str) -> bool {
    let level = match least {
        Least::All => true,
        Least::Warnings => matches!(line.level, Level::Warning | Level::Error | Level::Note),
        Least::Errors => matches!(line.level, Level::Error | Level::Note),
    };
    level && (wanted.is_empty() || line.text.to_lowercase().contains(wanted))
}

impl Render for LogView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let ui = ui(cx);
        let this = cx.entity();
        let waiting = if self.paused {
            let (_, new) = self.tail.since(self.first + self.lines.len() as u64);
            new.len()
        } else {
            0
        };
        let ended = self.tail.has_ended();
        let state = match (ended, self.paused, self.list.is_following_tail()) {
            (true, ..) => "Ended".to_string(),
            (_, true, _) => format!("Paused, {} new", text::count(waiting)),
            (_, _, true) => "Live".into(),
            _ => "Live, scrolled up".into(),
        };
        let color = if ended || self.paused { ui.muted } else { ui.success };
        let status = div()
            .flex()
            .flex_none()
            .items_center()
            .gap_1p5()
            .text_size(ui.small())
            .text_color(ui.muted)
            .child(div().size(ui.px(7.)).rounded_full().bg(color))
            .child(state);
        let tools = div()
            .flex()
            .flex_none()
            .items_center()
            .gap_2()
            .px_4()
            .py_2()
            .child(
                field(&ui, self.filter.focus_handle(cx).is_focused(window))
                    .flex_1()
                    .child(icon(Icon::filter, ui.px(14.), ui.muted))
                    .child(self.filter.clone()),
            )
            .child(segments(
                "least",
                self.least,
                &[(Least::All, "All"), (Least::Warnings, "Warnings"), (Least::Errors, "Errors")],
                &ui,
                move |least, _, cx| this.update(cx, |this, cx| this.show_least(least, cx)),
            ))
            .child(choice("wrap", "Wrap", self.wrap, &ui).on_click(cx.listener(|this, _, _, cx| {
                this.wrap = !this.wrap;
                this.list.remeasure();
                cx.notify();
            })))
            .child(
                tool("copy-log", Icon::copy, false, &ui)
                    .aria_label("Copy these lines")
                    .tooltip(tip("Copy these lines"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(this.text()));
                        let count = text::count(this.shown.len());
                        toast(Tone::Good, format!("Copied {count} lines"), None, cx);
                    })),
            )
            .when(!ended, |d| {
                let (which, name) = if self.paused { (Icon::play, "Go on") } else { (Icon::pause, "Pause") };
                d.child(
                    tool("pause", which, self.paused, &ui)
                        .aria_label(name)
                        .tooltip(tip(name))
                        .on_click(cx.listener(|this, _, _, cx| this.pause(cx))),
                )
            });
        let rows = {
            let (this, ui) = (cx.entity(), ui.clone());
            let wrap = self.wrap;
            list(self.list.clone(), move |at, _, cx| {
                let this = this.read(cx);
                let Some(line) = this.line(at) else { return Empty.into_any_element() };
                let color = match line.level {
                    Level::Quiet => ui.muted,
                    Level::Usual => crate::style::hue(ui.theme.code_text),
                    Level::Warning => ui.warning,
                    Level::Error => ui.danger,
                    Level::Note => ui.accent,
                };
                div()
                    .px_4()
                    .w_full()
                    .text_color(color)
                    .when(line.level == Level::Note, |d| d.italic())
                    .when(!wrap, |d| d.whitespace_nowrap().truncate())
                    // An empty line is still a line.
                    .child(if line.text.is_empty() { " ".into() } else { SharedString::from(line.text.clone()) })
                    .into_any_element()
            })
        };
        let empty = self.shown.is_empty().then(|| {
            let text = match (self.lines.is_empty(), self.program && !ended) {
                (false, _) => "No line fits",
                (true, true) => "Nothing yet",
                (true, false) => "Empty so far",
            };
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .text_color(ui.muted)
                .child(text)
        });
        div()
            .id("log")
            .key_context("Sheet")
            .role(Role::Log)
            .aria_label(self.title.clone())
            .flex()
            .flex_col()
            .size_full()
            .on_action(cx.listener(|_, _: &Cancel, window, cx| sheet::close(window, cx)))
            .child(sheet::head(self.which, self.title.clone(), self.detail.clone(), &ui))
            .child(tools)
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .border_t_1()
                    .border_color(ui.border)
                    .py_1()
                    .font_family(ui.mono.clone())
                    .text_size(ui.size * 0.92)
                    .line_height(ui.size * 1.5)
                    .child(rows.size_full())
                    .children(empty)
                    .child(list_bar("log-scroll", &self.list, &ui)),
            )
            .child(
                sheet::foot(&ui)
                    .child(div().flex_1().text_size(ui.small()).text_color(ui.muted).child(match self.shown.len() {
                        n if n == self.lines.len() => format!("{} lines", text::count(n)),
                        n => format!("{} of {} lines", text::count(n), text::count(self.lines.len())),
                    }))
                    .child(status),
            )
    }
}

/// A scrollbar for lists whose rows differ in height
fn list_bar(id: &'static str, state: &ListState, ui: &Rc<crate::style::Ui>) -> impl IntoElement + use<> {
    let (hidden, bounds) = (state.max_offset_for_scrollbar().y, state.viewport_bounds());
    let height = bounds.size.height;
    let needed = hidden > px(1.) && height > ui.px(40.);
    let long = if needed { (height * (height / (height + hidden))).max(ui.px(28.)) } else { px(0.) };
    let at = -state.scroll_px_offset_for_scrollbar().y;
    let top = if needed { (height - long) * (at / hidden).clamp(0.0, 1.0) } else { px(0.) };
    let color = ui.muted;
    struct Held;
    let go = {
        let state = state.clone();
        Rc::new(move |y: Pixels, window: &mut Window| {
            let part = ((y - bounds.top() - long / 2.) / (height - long)).clamp(0.0, 1.0);
            state.set_offset_from_scrollbar(point(px(0.), -hidden * part));
            window.refresh();
        })
    };
    let drag = go.clone();
    div().id(id).absolute().top_0().right_0().h_full().w(ui.px(11.)).when(needed, |d| {
        d.occlude()
            .on_mouse_down(MouseButton::Left, move |e, window, cx| {
                cx.stop_propagation();
                go(e.position.y, window)
            })
            .on_drag(Held, |_, _, _, cx| cx.new(|_| Empty))
            .on_drag_move::<Held>(move |e, window, _| drag(e.event.position.y, window))
            .child(div().absolute().top(top).right(px(2.)).w(ui.px(6.)).h(long).rounded_full().bg(color.opacity(0.4)))
    })
}

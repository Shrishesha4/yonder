//! Two folders side by side: what differs, and what should happen to it.

use crate::commands::Cancel;
use crate::dialogs::Dialog;
use crate::folder::plain;
use crate::icons::{Icon, icon};
use crate::input::{Input, InputEvent};
use crate::jobs;
use crate::sheet::{self, choice, ticking};
use crate::shell::Shell;
use crate::state::{Tone, off, toast, yonder};
use crate::style::{Ui, ui};
use crate::widgets::{Look, bar, button, field, scrollbar, segments, tip};
use gpui::{prelude::*, *};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;
use yonder_core::compare::{self, Looking, Options, Plan, Row, Side, State, Way};
use yonder_core::ops::Choice;
use yonder_core::text::{self, Clock};
use yonder_core::{Kind, Location};

pub struct Compare {
    pub left: Location,
    pub right: Location,
    options: Options,
    without: Entity<Input>,
    looking: Option<Arc<Looking>>,
    /// Goes up with each comparison, so that an old one's result is thrown away.
    turn: usize,
    pub rows: Vec<Row>,
    pub ways: Vec<Way>,
    same: usize,
    show_same: bool,
    order: Vec<u32>,
    plan: Option<Plan>,
    problem: Option<String>,
    working: bool,
    scroll: UniformListScrollHandle,
    focus: FocusHandle,
    _events: Subscription,
}

impl Focusable for Compare {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

pub fn open(left: Location, right: Location, window: &mut Window, cx: &mut App) {
    if left.source == right.source && (left.is_inside(&right) || right.is_inside(&left) || left == right) {
        let text =
            if left == right { "Both halves show the same folder" } else { "One of the folders is inside the other" };
        return toast(Tone::Plain, text, None, cx);
    }
    let view = cx.new(|cx| Compare::new(left, right, window, cx));
    sheet::open(view, false, window, cx);
}

impl Compare {
    fn new(left: Location, right: Location, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let options = Options::default();
        let without = cx.new(|cx| Input::new("Leave out", "Nothing", window, cx));
        without.update(cx, |i, cx| {
            i.set_text(options.without.clone(), cx);
            i.select(0..0, cx);
        });
        let events = cx.subscribe_in(&without, window, |this: &mut Self, input, event, _, cx| {
            if matches!(event, InputEvent::Submitted | InputEvent::Left) {
                let text = input.read(cx).text().to_string();
                this.leave_out(text, cx);
            }
        });
        let mut this = Self {
            left,
            right,
            options,
            without,
            looking: None,
            turn: 0,
            rows: Vec::new(),
            ways: Vec::new(),
            same: 0,
            show_same: false,
            order: Vec::new(),
            plan: Some(Plan::UpdateRight),
            problem: None,
            working: false,
            scroll: UniformListScrollHandle::new(),
            focus: cx.focus_handle(),
            _events: events,
        };
        this.start(cx);
        this
    }

    /// Compares without some files, such as `.git, *.tmp`.
    pub fn leave_out(&mut self, names: String, cx: &mut Context<Self>) {
        if names != self.options.without {
            if self.without.read(cx).text() != names {
                self.without.update(cx, |i, cx| i.set_text(names.clone(), cx));
            }
            self.options.without = names;
            self.start(cx);
        }
    }

    pub fn is_busy(&self) -> bool {
        self.looking.is_some() || self.working
    }

    fn stop(&mut self) {
        if let Some(looking) = self.looking.take() {
            looking.ticker.stop.store(true, Relaxed);
        }
    }

    fn start(&mut self, cx: &mut Context<Self>) {
        self.stop();
        let looking = Arc::new(Looking::default());
        self.looking = Some(looking.clone());
        self.turn += 1;
        self.problem = None;
        let turn = self.turn;
        let (hub, left, right, options) =
            (yonder(cx).hub.clone(), self.left.clone(), self.right.clone(), self.options.clone());
        let work = off(move || compare::compare(&hub, &left, &right, &options, &looking));
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                if this.turn != turn {
                    return;
                }
                this.looking = None;
                match result {
                    Ok(rows) => {
                        this.same = rows.iter().filter(|r| r.state == State::Same).count();
                        this.rows = rows;
                        this.follow_plan(this.plan.unwrap_or(Plan::Nothing), cx);
                    }
                    Err(e) => {
                        (this.rows, this.ways, this.order) = Default::default();
                        this.problem = Some(plain(&e));
                    }
                }
                cx.notify();
            });
        })
        .detach();
        ticking(|this: &Self| this.looking.is_some(), cx);
        cx.notify();
    }

    fn arrange(&mut self) {
        let shown = |r: &Row| self.show_same || r.state != State::Same;
        self.order = (0..self.rows.len() as u32).filter(|&i| shown(&self.rows[i as usize])).collect();
    }

    pub fn follow_plan(&mut self, plan: Plan, cx: &mut Context<Self>) {
        self.plan = Some(plan);
        self.ways = self.rows.iter().map(|r| self.allowed(plan.way(r.state), cx)).collect();
        self.arrange();
        cx.notify();
    }

    /// Nothing is planned where nothing may change.
    fn allowed(&self, way: Way, cx: &App) -> Way {
        let side = match way {
            Way::Leave => return way,
            Way::ToRight | Way::RemoveRight => &self.right,
            Way::ToLeft | Way::RemoveLeft => &self.left,
        };
        if yonder(cx).hub.locks.has(&side.source) { Way::Leave } else { way }
    }

    fn turn_way(&mut self, i: usize, cx: &mut Context<Self>) {
        let state = self.rows[i].state;
        let mut way = self.ways[i];
        for _ in 0..5 {
            way = way.next(state);
            if self.allowed(way, cx) == way {
                break;
            }
        }
        self.ways[i] = self.allowed(way, cx);
        self.plan = None;
        cx.notify();
    }

    fn sums(&self) -> Sums {
        let mut sums = Sums::default();
        for (row, way) in self.rows.iter().zip(&self.ways) {
            let files = |side: Option<Side>| side.map_or(0, |s| if s.kind == Kind::Dir { s.files } else { 1 });
            let bytes = |side: Option<Side>| side.map_or(0, |s| s.size);
            match way {
                Way::Leave => {}
                Way::ToRight => {
                    sums.copies += 1;
                    sums.bytes += bytes(row.left);
                    sums.older += (row.state == State::RightNewer) as usize;
                    sums.replaced += row.right.is_some() as usize;
                }
                Way::ToLeft => {
                    sums.copies += 1;
                    sums.bytes += bytes(row.right);
                    sums.older += (row.state == State::LeftNewer) as usize;
                    sums.replaced += row.left.is_some() as usize;
                }
                Way::RemoveLeft => {
                    sums.removed += files(row.left).max(1);
                    sums.for_good |= self.left.source != yonder_core::Source::LOCAL;
                }
                Way::RemoveRight => {
                    sums.removed += files(row.right).max(1);
                    sums.for_good |= self.right.source != yonder_core::Source::LOCAL;
                }
            }
        }
        sums
    }

    /// Asks before anything newer is replaced or anything goes away, and then does it.
    fn go(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let sums = self.sums();
        if self.is_busy() || sums.copies + sums.removed as usize == 0 {
            return;
        }
        let mut warnings = Vec::new();
        if sums.older > 0 {
            warnings.push(match sums.older {
                1 => "One older file replaces a newer one.".into(),
                n => format!("{} older files replace newer ones.", text::count(n)),
            });
        }
        if sums.removed > 0 {
            let where_to = if sums.for_good { "are deleted for good" } else { "go to the trash" };
            warnings.push(match (sums.removed, sums.for_good) {
                (1, true) => "One file is deleted for good.".into(),
                (1, false) => "One file goes to the trash.".into(),
                (n, _) => format!("{} files {where_to}.", text::count(n as usize)),
            });
        }
        let this = cx.entity();
        if warnings.is_empty() {
            return self.do_it(cx);
        }
        let Some(shell) = Shell::of(window) else { return };
        let dialog = cx.new(|cx| {
            Dialog::confirm(
                "Make these folders alike?",
                format!("{} What is replaced can't be brought back.", warnings.join(" ")),
                "Go ahead",
                true,
                move |_, cx| this.update(cx, |this, cx| this.do_it(cx)),
                cx,
            )
        });
        window.defer(cx, move |window, cx| shell.update(cx, |shell, cx| shell.show(dialog, window, cx)));
    }

    pub fn do_it(&mut self, cx: &mut Context<Self>) {
        let chosen: Vec<(&Row, Way)> = self.rows.iter().zip(self.ways.iter().copied()).collect();
        let tasks = compare::tasks(&self.left, &self.right, &chosen);
        self.working = true;
        let this = cx.weak_entity();
        // Deferred, because work can end while this is still being changed.
        cx.defer(move |cx| {
            let done = Box::new(move |fine: bool, cx: &mut App| {
                if fine {
                    toast(Tone::Good, "Both folders are up to date", None, cx);
                }
                let _ = this.update(cx, |this, cx| {
                    this.working = false;
                    this.start(cx);
                });
            });
            jobs::start_all(tasks, Choice::Replace, done, cx)
        });
        cx.notify();
    }

    fn swap(&mut self, cx: &mut Context<Self>) {
        if !self.is_busy() {
            std::mem::swap(&mut self.left, &mut self.right);
            self.start(cx);
        }
    }

    fn side(&self, side: Option<Side>, newer: bool, clock: &Clock, ui: &Rc<Ui>) -> Div {
        let text = match side {
            None => String::new(),
            Some(s) if s.kind == Kind::Dir => format!("{}, {}", text::items(s.files as usize), text::size(s.size)),
            Some(s) => format!("{}, {}", text::size(s.size), clock.relative(s.modified)),
        };
        div()
            .flex_none()
            .w(ui.px(170.))
            .truncate()
            .text_size(ui.small())
            .text_color(if newer { ui.text } else { ui.muted })
            .when(newer, |d| d.font_weight(FontWeight::MEDIUM))
            .child(text)
    }

    fn row(&self, at: usize, clock: &Clock, ui: &Rc<Ui>, cx: &mut Context<Self>) -> AnyElement {
        let Some(&i) = self.order.get(at) else { return Empty.into_any_element() };
        let i = i as usize;
        let (row, way) = (&self.rows[i], self.ways[i]);
        let dir = row.left.or(row.right).is_some_and(|s| s.kind == Kind::Dir);
        let (which, color, about) = match way {
            Way::ToRight => (Icon::forward, ui.accent, "Copy to the right"),
            Way::ToLeft => (Icon::back, ui.accent, "Copy to the left"),
            Way::RemoveLeft => (Icon::trash, ui.danger, "Remove on the left"),
            Way::RemoveRight => (Icon::trash, ui.danger, "Remove on the right"),
            Way::Leave if row.state == State::Same => (Icon::check, ui.success, "The same"),
            Way::Leave if row.state == State::Clash => {
                (Icon::warning, ui.warning, "A file on one side, a folder on the other")
            }
            Way::Leave => (Icon::close, ui.muted, "Leave as it is"),
        };
        let fixed = matches!(row.state, State::Same | State::Clash);
        let name = row.path.rsplit('/').next().unwrap_or(&row.path).to_string();
        let above = row.path.strip_suffix(&name).unwrap_or_default().to_string();
        let class = if dir { yonder_core::Class::Folder } else { yonder_core::entry::class_of(name.as_bytes()) };
        sheet::line(at, false, ui)
            .role(Role::ListItem)
            .aria_label(format!("{}: {about}", row.path))
            .child(icon(crate::icons::of_class(class), ui.px(15.), ui.class(class)))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .flex_shrink_1()
                            .min_w_0()
                            .truncate()
                            .text_ellipsis_start()
                            .text_color(ui.muted)
                            .child(above),
                    )
                    .child(div().flex_none().max_w(relative(0.8)).truncate().child(name)),
            )
            .child(self.side(row.left, row.state == State::LeftNewer, clock, ui))
            .child(
                div()
                    .id(("way", i))
                    .role(Role::Button)
                    .aria_label(about)
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .w(ui.px(44.))
                    .h(ui.px(20.))
                    .rounded_full()
                    .bg(color.opacity(0.14))
                    .tooltip(tip(about))
                    .child(icon(which, ui.px(13.), color))
                    .when(!fixed, |d| {
                        d.hover(|d| d.bg(color.opacity(0.3)))
                            .on_click(cx.listener(move |this, _, _, cx| this.turn_way(i, cx)))
                    }),
            )
            .child(self.side(row.right, row.state == State::RightNewer, clock, ui))
            .into_any_element()
    }
}

#[derive(Default)]
struct Sums {
    copies: usize,
    bytes: u64,
    replaced: usize,
    /// Older files that replace newer ones
    older: usize,
    removed: u64,
    for_good: bool,
}

impl Drop for Compare {
    fn drop(&mut self) {
        self.stop();
    }
}

impl Render for Compare {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let ui = ui(cx);
        let this = cx.entity();
        let end = |place: &Location| {
            let (which, color) = crate::pane::mark_of(place, &ui);
            let locked = yonder(cx).hub.locks.has(&place.source);
            div()
                .flex()
                .flex_1()
                .min_w_0()
                .items_center()
                .gap_2()
                .h(ui.px(30.))
                .px_2()
                .rounded(ui.radius)
                .bg(ui.muted.opacity(0.1))
                .child(icon(which, ui.px(15.), color))
                .child(div().flex_1().min_w_0().truncate().text_ellipsis_start().child(yonder(cx).short(place)))
                .when(locked, |d| d.child(icon(Icon::lock, ui.px(13.), ui.warning)))
        };
        let plans = segments(
            "plan",
            self.plan,
            &[
                (Some(Plan::UpdateRight), "Update the right"),
                (Some(Plan::UpdateLeft), "Update the left"),
                (Some(Plan::Both), "Newest wins"),
                (Some(Plan::MirrorRight), "Mirror to the right"),
                (Some(Plan::Nothing), "Nothing"),
            ],
            &ui,
            move |plan, _, cx| {
                if let Some(plan) = plan {
                    this.update(cx, |this, cx| this.follow_plan(plan, cx))
                }
            },
        );
        let sums = self.sums();
        let progress = self.looking.as_ref().map(|looking| {
            let total = looking.total.load(Relaxed);
            let seen = text::count(looking.sum.files.load(Relaxed) as usize);
            match total {
                0 => (None, format!("Comparing… {seen} files so far")),
                total => {
                    let done = looking.ticker.bytes.load(Relaxed).min(total);
                    (Some(done as f32 / total as f32), format!("Reading {} of {}", text::size(done), text::size(total)))
                }
            }
        });
        let status = match (&self.problem, &progress) {
            (Some(problem), _) => problem.clone(),
            (_, Some((_, text))) => text.clone(),
            _ if self.working => "Working on it…".into(),
            _ if self.rows.iter().all(|r| r.state == State::Same) => {
                format!("Nothing differs. The same: {}.", text::files(self.same))
            }
            _ => {
                let mut parts = Vec::new();
                if sums.copies > 0 {
                    parts.push(format!("{} to copy, {}", text::count(sums.copies), text::size(sums.bytes)));
                }
                if sums.replaced > 0 {
                    parts.push(format!("{} replaced", text::count(sums.replaced)));
                }
                if sums.removed > 0 {
                    parts.push(format!("{} removed", text::count(sums.removed as usize)));
                }
                let differ = self.rows.iter().filter(|r| r.state != State::Same).count();
                let left = differ - self.ways.iter().filter(|w| **w != Way::Leave).count();
                if left > 0 {
                    parts.push(format!("{} left as they are", text::count(left)));
                }
                parts.join(", ")
            }
        };
        let ready = !self.is_busy() && sums.copies + sums.removed as usize > 0;
        let rows = {
            let (ui, clock) = (ui.clone(), Clock::default());
            uniform_list(
                "differences",
                self.order.len(),
                cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                    range.map(|at| this.row(at, &clock, &ui, cx)).collect::<Vec<_>>()
                }),
            )
        };
        let handle = self.scroll.0.borrow().base_handle.clone();
        div()
            .id("compare")
            .key_context("Sheet")
            .track_focus(&self.focus)
            .role(Role::Dialog)
            .aria_label("Compare two folders")
            .flex()
            .flex_col()
            .size_full()
            .on_action(cx.listener(|_, _: &Cancel, window, cx| sheet::close(window, cx)))
            .child(sheet::head(Icon::compare, "Compare two folders", "", &ui))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_none()
                    .gap_2()
                    .p_4()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(end(&self.left))
                            .child(
                                crate::widgets::tool("swap", Icon::swap, false, &ui)
                                    .aria_label("Swap the sides")
                                    .tooltip(tip("Swap the sides"))
                                    .on_click(cx.listener(|this, _, _, cx| this.swap(cx))),
                            )
                            .child(end(&self.right)),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(plans)
                            .child(div().flex_1())
                            .child(
                                choice("contents", "Read the contents", self.options.contents, &ui)
                                    .tooltip(tip("Compares every byte. Otherwise size and date are enough."))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.options.contents = !this.options.contents;
                                        this.start(cx);
                                    })),
                            )
                            .child(choice("same", "Show the same", self.show_same, &ui).on_click(cx.listener(
                                |this, _, _, cx| {
                                    this.show_same = !this.show_same;
                                    this.arrange();
                                    cx.notify();
                                },
                            )))
                            .child(div().text_color(ui.muted).child("Without"))
                            .child(
                                field(&ui, self.without.focus_handle(cx).is_focused(window))
                                    .w(ui.px(150.))
                                    .child(self.without.clone()),
                            ),
                    ),
            )
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .border_t_1()
                    .border_color(ui.border)
                    .px_2()
                    .py_1()
                    .child(rows.track_scroll(&self.scroll).size_full())
                    .child(scrollbar("differences-scroll", &handle, &ui)),
            )
            .child(
                sheet::foot(&ui)
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .gap_1()
                            .text_color(if self.problem.is_some() { ui.danger } else { ui.muted })
                            .child(status)
                            .children(progress.map(|(part, _)| bar(part, ui.accent, &ui, "comparing"))),
                    )
                    .child(
                        button("again", "Compare again", Look::Plain, &ui)
                            .on_click(cx.listener(|this, _, _, cx| this.start(cx))),
                    )
                    .child(
                        button("go", "Apply", Look::Main, &ui)
                            .when(!ready, |d| d.opacity(0.4))
                            .on_click(cx.listener(|this, _, window, cx| this.go(window, cx))),
                    ),
            )
    }
}

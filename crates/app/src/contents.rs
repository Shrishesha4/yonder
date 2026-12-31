//! Searching inside files, here or on a server.

use crate::commands::Cancel;
use crate::icons::{self, Icon, icon};
use crate::input::{Input, InputEvent};
use crate::sheet::{self, choice, waker};
use crate::shell::Shell;
use crate::state::yonder;
use crate::style::{Ui, ui};
use crate::system;
use crate::widgets::{field, running, scrollbar, tip};
use gpui::{prelude::*, *};
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;
use yonder_core::entry::class_of;
use yonder_core::grep::{Query, Search};
use yonder_core::{Location, text};

/// A file that was found (`u32::MAX`), or one of its lines
type Row = (u32, u32);
const FILE: u32 = u32::MAX;

pub struct Contents {
    pub base: Location,
    wanted: Entity<Input>,
    files: Entity<Input>,
    case: bool,
    regex: bool,
    hidden: bool,
    search: Option<Search>,
    problem: Option<String>,
    rows: Vec<Row>,
    pub marked: usize,
    scroll: UniformListScrollHandle,
    due: Task<()>,
    wake: Arc<dyn Fn() + Send + Sync>,
    _wakes: Task<()>,
    _events: Vec<Subscription>,
}

impl Focusable for Contents {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.wanted.focus_handle(cx)
    }
}

impl Contents {
    pub fn new(base: Location, hidden: bool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let wanted = cx.new(|cx| Input::new("Text to look for", "Text to look for", window, cx));
        let files = cx.new(|cx| Input::new("Only in these files", "In all files, or in *.rs, -target", window, cx));
        let events = [&wanted, &files].map(|input| {
            cx.subscribe_in(input, window, |this: &mut Self, _, event, window, cx| match event {
                InputEvent::Changed => this.changed(cx),
                InputEvent::Submitted => this.open_marked(false, window, cx),
                InputEvent::Left => {}
            })
        });
        let (wake, wakes) = waker(Duration::from_millis(80), |this: &mut Self, cx| this.arrange(cx), cx);
        Self {
            base,
            wanted,
            files,
            case: false,
            regex: false,
            hidden,
            search: None,
            problem: None,
            rows: Vec::new(),
            marked: 0,
            scroll: UniformListScrollHandle::new(),
            due: Task::ready(()),
            wake,
            _wakes: wakes,
            _events: events.into(),
        }
    }

    /// The results stay until another folder is searched.
    pub fn look_in(&mut self, base: Location, cx: &mut Context<Self>) {
        self.wanted.update(cx, |i, cx| i.select(0..usize::MAX, cx));
        if self.base != base {
            self.base = base;
            self.changed(cx);
        }
    }

    #[cfg(feature = "tour")]
    pub fn is_done(&self) -> bool {
        self.search.as_ref().is_some_and(|s| s.counts().done)
    }

    #[cfg(feature = "tour")]
    pub fn hits(&self) -> usize {
        self.search.as_ref().map_or(0, |s| s.counts().hits)
    }

    fn changed(&mut self, cx: &mut Context<Self>) {
        let typed = self.wanted.read(cx).text().to_string();
        self.problem = None;
        // A single letter is in every file.
        if typed.trim().chars().count() < 2 {
            self.search = None;
            self.arrange(cx);
            return;
        }
        // Each search costs a server some work, so there it waits for a longer pause.
        let wait = if self.base.source.is_remote() { 450 } else { 180 };
        self.due = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(wait)).await;
            let _ = this.update(cx, |this, cx| this.start(cx));
        });
        cx.notify();
    }

    fn start(&mut self, cx: &mut Context<Self>) {
        let query = Query {
            text: self.wanted.read(cx).text().to_string(),
            regex: self.regex,
            case: self.case,
            files: self.files.read(cx).text().to_string(),
            hidden: self.hidden,
        };
        // The one before ends by itself.
        self.search = None;
        self.marked = 0;
        self.scroll.scroll_to_item(0, ScrollStrategy::Top);
        match Search::start(&yonder(cx).hub, self.base.clone(), query, self.wake.clone()) {
            Ok(search) => self.search = Some(search),
            Err(why) => self.problem = Some(why),
        }
        self.arrange(cx);
    }

    fn arrange(&mut self, cx: &mut Context<Self>) {
        // While it searches, files are added at the end. When it is done they are put in order.
        let marked = self.rows.get(self.marked).copied();
        self.rows.clear();
        if let Some(search) = &self.search {
            if let Some(why) = search.problem() {
                self.problem = Some(why);
            }
            search.with(|files| {
                for (at, file) in files.iter().enumerate() {
                    self.rows.push((at as u32, FILE));
                    self.rows.extend((0..file.hits.len() as u32).map(|hit| (at as u32, hit)));
                }
            });
            let place = marked.filter(|_| !search.counts().done).and_then(|m| self.rows.iter().position(|r| *r == m));
            self.marked = place.unwrap_or(self.rows.len().min(1));
        }
        self.marked = self.marked.min(self.rows.len().saturating_sub(1));
        cx.notify();
    }

    fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        if self.rows.is_empty() {
            return;
        }
        let last = self.rows.len() as isize - 1;
        let mut at = (self.marked as isize + by).clamp(0, last);
        // The names of files are passed over, because their first line says the same.
        while self.rows[at as usize].1 == FILE && (1..last).contains(&at) {
            at += by.signum();
        }
        self.marked = at as usize;
        self.scroll.scroll_to_item(self.marked, ScrollStrategy::Nearest);
        cx.notify();
    }

    /// The file and line under the mark
    fn at(&self, row: usize) -> Option<(Location, Option<u32>)> {
        let (file, hit) = *self.rows.get(row)?;
        self.search.as_ref()?.with(|files| {
            let file = files.get(file as usize)?;
            let place = place(&self.base, &file.path);
            Some((place, file.hits.get(hit as usize).map(|h| h.line)))
        })
    }

    fn open_marked(&mut self, edit: bool, window: &mut Window, cx: &mut Context<Self>) {
        // What was found just now may not be listed yet.
        self.arrange(cx);
        let Some((place, line)) = self.at(self.marked) else {
            // Enter before the pause is over means now.
            if self.search.is_none() && self.wanted.read(cx).text().trim().chars().count() > 1 {
                self.due = Task::ready(());
                self.start(cx);
            }
            return;
        };
        if edit {
            let (here, handle) = (yonder(cx).settings.apps.edit_here, window.window_handle());
            let then = move |place, entry, cx: &mut App| {
                if !here {
                    return system::open_at(place, entry, line, cx);
                }
                let _ = handle.update(cx, |_, window, cx| crate::editor::open(place, entry, line, window, cx));
            };
            return system::with_entry(place, then, cx);
        }
        sheet::close(window, cx);
        window.defer(cx, move |window, cx| Shell::go_to_line(place, line, window, cx));
    }

    fn row(&self, at: usize, ui: &Rc<Ui>, cx: &mut Context<Self>) -> AnyElement {
        let Some(&(file, hit)) = self.rows.get(at) else { return Empty.into_any_element() };
        let Some(search) = &self.search else { return Empty.into_any_element() };
        let on = at == self.marked;
        let base = sheet::line(at, on, ui)
            .role(Role::ListItem)
            .aria_selected(on)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| {
                    this.marked = at;
                    cx.notify();
                }),
            )
            .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                this.marked = at;
                let edit = e.modifiers().secondary(cx);
                if edit || e.click_count() == 2 {
                    this.open_marked(edit, window, cx);
                }
            }));
        let row = search.with(|files| {
            let file = files.get(file as usize)?;
            if hit == FILE {
                let path = Path::new(&*file.path);
                let class = class_of(path.file_name().unwrap_or_default().as_encoded_bytes());
                let dir = path.parent().map(|p| p.display().to_string()).unwrap_or_default();
                return Some(
                    base.child(icon(icons::of_class(class), ui.px(15.), ui.class(class)))
                        .child(
                            div()
                                .flex_none()
                                .max_w(relative(0.6))
                                .truncate()
                                .font_weight(FontWeight::MEDIUM)
                                .child(path.file_name().map(text::show).unwrap_or_default()),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_ellipsis_start()
                                .text_size(ui.small())
                                .text_color(ui.muted)
                                .child(dir),
                        )
                        .child(
                            div()
                                .flex_none()
                                .text_size(ui.small())
                                .text_color(ui.muted)
                                .child(text::count(file.hits.len())),
                        ),
                );
            }
            let hit = file.hits.get(hit as usize)?;
            let mark = HighlightStyle {
                color: Some(ui.text),
                font_weight: Some(FontWeight::BOLD),
                background_color: Some(ui.accent.opacity(0.28)),
                ..Default::default()
            };
            let spans: Vec<_> = hit
                .spans
                .iter()
                .map(|&(from, to)| (from as usize..to as usize, mark))
                .filter(|(r, _)| hit.text.get(r.clone()).is_some())
                .collect();
            let line = StyledText::new(hit.text.to_string()).with_highlights(spans);
            Some(
                base.pl_8()
                    .font_family(ui.mono.clone())
                    .text_size(ui.size * 0.92)
                    .child(
                        div()
                            .flex_none()
                            .w(ui.px(44.))
                            .flex()
                            .justify_end()
                            .text_color(ui.muted.opacity(0.7))
                            .child(hit.line.to_string()),
                    )
                    .child(div().flex_1().min_w_0().truncate().child(line)),
            )
        });
        row.map_or_else(|| Empty.into_any_element(), |r| r.into_any_element())
    }
}

/// A file below a folder, from the path that a search or a comparison gives
pub fn place(base: &Location, below: &str) -> Location {
    below.split('/').filter(|n| !n.is_empty()).fold(base.clone(), |place, name| place.join(name.as_ref()))
}

impl Render for Contents {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let ui = ui(cx);
        let input = |input: &Entity<Input>, which: Icon| {
            field(&ui, input.focus_handle(cx).is_focused(window))
                .h(ui.px(32.))
                .child(icon(which, ui.px(15.), ui.muted))
                .child(input.clone())
        };
        let counts = self.search.as_ref().map(Search::counts);
        let busy = counts.is_some_and(|c| !c.done);
        let status = match counts {
            _ if self.problem.is_some() => self.problem.clone().unwrap_or_default(),
            None => "Finds text in files, also on servers, without downloading them.".into(),
            Some(c) => {
                let mut text = match c.hits {
                    0 if c.done => "Nothing found".to_string(),
                    0 => "Searching…".into(),
                    n if n >= yonder_core::grep::MOST => format!("The first {} lines", text::count(n)),
                    1 => "1 line".into(),
                    n => format!("{} lines in {}", text::count(n), text::files(c.files)),
                };
                if c.looked > 0 {
                    text += &format!(", {} searched", text::files(c.looked));
                }
                if c.skipped > 0 {
                    text += &format!(", {} left out because they are large or not text", text::count(c.skipped));
                }
                text
            }
        };
        let options = [
            ("case", "Aa", "Tell large and small letters apart", self.case),
            ("regex", ".*", "A pattern (regular expression)", self.regex),
            ("hidden", "Hidden", "Look in hidden files too", self.hidden),
        ];
        let options = options.map(|(id, name, about, on)| {
            choice(id, name, on, &ui).tooltip(tip(about)).on_click(cx.listener(move |this, _, _, cx| {
                match id {
                    "case" => this.case = !this.case,
                    "regex" => this.regex = !this.regex,
                    _ => this.hidden = !this.hidden,
                }
                this.changed(cx);
            }))
        });
        let rows = {
            let ui = ui.clone();
            uniform_list(
                "hits",
                self.rows.len(),
                cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                    range.map(|at| this.row(at, &ui, cx)).collect::<Vec<_>>()
                }),
            )
        };
        let handle = self.scroll.0.borrow().base_handle.clone();
        div()
            .id("contents")
            .key_context("Sheet")
            .role(Role::Dialog)
            .aria_label("Search inside files")
            .flex()
            .flex_col()
            .size_full()
            .on_action(cx.listener(|_, _: &Cancel, window, cx| sheet::close(window, cx)))
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| {
                match e.keystroke.key.as_str() {
                    "down" => this.step(1, cx),
                    "up" => this.step(-1, cx),
                    "pagedown" => this.step(15, cx),
                    "pageup" => this.step(-15, cx),
                    "enter" if e.keystroke.modifiers.secondary(cx) => this.open_marked(true, window, cx),
                    "tab" => _ = sheet::tab(&[&this.wanted, &this.files], e, window, cx),
                    _ => return,
                }
                cx.stop_propagation();
            }))
            .child(sheet::head(Icon::text_search, "Search inside files", yonder(cx).short(&self.base), &ui))
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap_2()
                    .px_4()
                    .py_3()
                    .child(input(&self.wanted, Icon::search).flex_1())
                    .child(input(&self.files, Icon::filter).w(ui.px(230.)))
                    .children(options),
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
                    .child(scrollbar("hits-scroll", &handle, &ui))
                    .when(busy, |d| {
                        d.child(div().absolute().top_0().left_0().w_full().h(px(2.)).child(running(
                            ui.accent,
                            "searching",
                            &ui,
                        )))
                    }),
            )
            .child(
                sheet::foot(&ui)
                    .text_size(ui.small())
                    .text_color(if self.problem.is_some() { ui.danger } else { ui.muted })
                    .child(div().flex_1().min_w_0().child(status))
                    .when(!self.rows.is_empty(), |d| {
                        d.child(div().flex_none().child(if cfg!(target_os = "macos") {
                            "↩ show    ⌘↩ edit"
                        } else {
                            "Enter: show    Ctrl+Enter: edit"
                        }))
                    }),
            )
    }
}

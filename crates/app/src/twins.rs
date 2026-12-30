//! Files that are there more than once, and a safe way to get rid of the extra ones.

use crate::commands::Cancel;
use crate::folder::plain;
use crate::icons::{self, Icon, icon};
use crate::jobs;
use crate::sheet::{self, choice, ticking};
use crate::shell::Shell;
use crate::state::{Tone, off, toast, yonder};
use crate::style::{Ui, ui};
use crate::widgets::{Look, bar, button, scrollbar, segments, tip};
use gpui::{prelude::*, *};
use std::collections::HashSet;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;
use yonder_core::dupes::{self, Group, Looking};
use yonder_core::entry::class_of;
use yonder_core::ops::{Action as Work, Task as Order};
use yonder_core::ssh::Lane;
use yonder_core::text::{self, Clock};
use yonder_core::{Location, Source};

/// A group (`None`), or one of its files
type Row = (u32, Option<u32>);

pub struct Twins {
    base: Location,
    least: u64,
    hidden: bool,
    looking: Option<Arc<Looking>>,
    turn: usize,
    pub groups: Vec<Group>,
    /// What is marked to go, as group and file
    pub gone: HashSet<(u32, u32)>,
    rows: Vec<Row>,
    problem: Option<String>,
    unread: usize,
    scroll: UniformListScrollHandle,
    focus: FocusHandle,
}

impl Focusable for Twins {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

pub fn open(base: Location, hidden: bool, window: &mut Window, cx: &mut App) {
    let view = cx.new(|cx| {
        let mut this = Twins {
            base,
            least: 1 << 20,
            hidden,
            looking: None,
            turn: 0,
            groups: Vec::new(),
            gone: HashSet::new(),
            rows: Vec::new(),
            problem: None,
            unread: 0,
            scroll: UniformListScrollHandle::new(),
            focus: cx.focus_handle(),
        };
        this.start(cx);
        this
    });
    sheet::open(view, false, window, cx);
}

impl Twins {
    pub fn is_busy(&self) -> bool {
        self.looking.is_some()
    }

    fn stop(&mut self) {
        if let Some(looking) = self.looking.take() {
            looking.ticker.stop.store(true, Relaxed);
        }
    }

    pub fn look_from(&mut self, least: u64, cx: &mut Context<Self>) {
        self.least = least;
        self.start(cx);
    }

    fn start(&mut self, cx: &mut Context<Self>) {
        self.stop();
        let looking = Arc::new(Looking::default());
        self.looking = Some(looking.clone());
        self.turn += 1;
        self.problem = None;
        (self.groups, self.rows, self.gone) = Default::default();
        let turn = self.turn;
        let (hub, base, least, hidden) = (yonder(cx).hub.clone(), self.base.clone(), self.least, self.hidden);
        let work = off(move || {
            let found = dupes::find(&hub, &base, least, hidden, &looking);
            (found, looking.unread.load(Relaxed))
        });
        cx.spawn(async move |this, cx| {
            let (found, unread) = work.await;
            let _ = this.update(cx, |this, cx| {
                if this.turn != turn {
                    return;
                }
                this.looking = None;
                this.unread = unread;
                match found {
                    Ok(groups) => this.take(groups),
                    Err(e) => this.problem = Some(plain(&e)),
                }
                cx.notify();
            });
        })
        .detach();
        ticking(|this: &Self| this.looking.is_some(), cx);
        cx.notify();
    }

    fn take(&mut self, mut groups: Vec<Group>) {
        groups.sort_by_key(|g| std::cmp::Reverse(g.waste()));
        self.rows = groups
            .iter()
            .enumerate()
            .flat_map(|(g, group)| {
                let files = (0..group.files.len() as u32).map(move |f| (g as u32, Some(f)));
                [(g as u32, None)].into_iter().chain(files)
            })
            .collect();
        self.groups = groups;
    }

    /// Marks a file to go, but never the last one of its kind.
    pub fn flip(&mut self, group: u32, file: u32, cx: &mut Context<Self>) {
        if !self.gone.remove(&(group, file)) {
            let marked = self.gone.iter().filter(|(g, _)| *g == group).count();
            if marked + 1 >= self.groups[group as usize].files.len() {
                return toast(Tone::Plain, "One of them has to stay", None, cx);
            }
            self.gone.insert((group, file));
        }
        cx.notify();
    }

    /// Keeps the first of each group, which is the most likely original.
    pub fn mark_all(&mut self, cx: &mut Context<Self>) {
        let all = |(g, group): (usize, &Group)| (1..group.files.len() as u32).map(move |f| (g as u32, f));
        self.gone = self.groups.iter().enumerate().flat_map(all).collect();
        cx.notify();
    }

    fn freed(&self) -> u64 {
        self.gone.iter().map(|(g, _)| self.groups[*g as usize].size).sum()
    }

    /// Looks once more whether each group is still what it was, and then lets the marked ones go.
    pub fn remove(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.gone.is_empty() || self.is_busy() || crate::state::refuses(&self.base.source, cx) {
            return;
        }
        let mut groups: Vec<(Group, Vec<usize>)> = Vec::new();
        for (g, group) in self.groups.iter().enumerate() {
            let gone: Vec<usize> =
                (0..group.files.len()).filter(|f| self.gone.contains(&(g as u32, *f as u32))).collect();
            if !gone.is_empty() {
                groups.push((group.clone(), gone));
            }
        }
        let (hub, source) = (yonder(cx).hub.clone(), self.base.source.clone());
        let work = off(move || {
            let fs = hub.fs(&source, Lane::Transfer)?;
            let mut items = Vec::new();
            for (group, gone) in &groups {
                dupes::is_safe(&*fs, group, gone)?;
                items.extend(gone.iter().map(|&f| Location::new(source.clone(), group.files[f].path.clone())));
            }
            Ok::<_, std::io::Error>(items)
        });
        cx.spawn_in(window, async move |this, cx| {
            let items = work.await;
            let _ = this.update_in(cx, |this, window, cx| match items {
                Err(e) => toast(Tone::Bad, plain(&e), None, cx),
                Ok(items) if this.base.source == Source::LOCAL => {
                    let this = cx.weak_entity();
                    let then: jobs::Then = Box::new(move |outcome, cx| {
                        let gone: HashSet<_> = outcome.done.iter().map(|(from, _)| from.path.clone()).collect();
                        let _ = this.update(cx, |this, cx| this.forget(&gone, cx));
                    });
                    let how = jobs::How { then: Some(then), ..Default::default() };
                    cx.defer(move |cx| jobs::start_how(Order::new(Work::Trash, items, None), how, cx));
                }
                Ok(items) => {
                    // There is no trash on a server. After the question, a new search tells how it is.
                    sheet::close(window, cx);
                    window.defer(cx, move |window, cx| crate::dialogs::before_deleting(items, false, window, cx));
                }
            });
        })
        .detach();
    }

    fn forget(&mut self, gone: &HashSet<std::path::PathBuf>, cx: &mut Context<Self>) {
        let mut groups = std::mem::take(&mut self.groups);
        for group in &mut groups {
            group.files.retain(|f| !gone.contains(&f.path));
        }
        groups.retain(|g| g.files.len() > 1);
        self.gone.clear();
        self.take(groups);
        cx.notify();
    }

    fn row(&self, at: usize, clock: &Clock, ui: &Rc<Ui>, cx: &mut Context<Self>) -> AnyElement {
        let Some(&(g, file)) = self.rows.get(at) else { return Empty.into_any_element() };
        let group = &self.groups[g as usize];
        let Some(f) = file else {
            let name = group.files[0].path.file_name().unwrap_or_default();
            let class = class_of(name.as_encoded_bytes());
            return div()
                .w_full()
                .flex()
                .items_center()
                .gap_2()
                .h(ui.row)
                .px_2()
                .child(icon(icons::of_class(class), ui.px(15.), ui.class(class)))
                .child(div().flex_1().min_w_0().truncate().font_weight(FontWeight::MEDIUM).child(text::show(name)))
                .child(div().flex_none().text_size(ui.small()).text_color(ui.muted).child(format!(
                    "{} times {}, {} too much",
                    group.files.len(),
                    text::size(group.size),
                    text::size(group.waste())
                )))
                .into_any_element();
        };
        let file = &group.files[f as usize];
        let going = self.gone.contains(&(g, f));
        let below = file.path.strip_prefix(&self.base.path).unwrap_or(&file.path).display().to_string();
        let place = Location::new(self.base.source.clone(), file.path.clone());
        sheet::line(at, false, ui)
            .role(Role::CheckBox)
            .aria_label(below.clone())
            .aria_toggled(if going { Toggled::True } else { Toggled::False })
            .pl_6()
            .on_click(cx.listener(move |this, _, _, cx| this.flip(g, f, cx)))
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .size(ui.px(16.))
                    .rounded(px(4.))
                    .border_1()
                    .border_color(if going { ui.danger } else { ui.muted.opacity(0.5) })
                    .when(going, |d| d.bg(ui.danger.opacity(0.18)).child(icon(Icon::trash, ui.px(11.), ui.danger))),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_ellipsis_start()
                    .text_color(if going { ui.muted } else { ui.text })
                    .when(going, |d| d.line_through())
                    .child(below),
            )
            .child(div().flex_none().text_size(ui.small()).text_color(ui.muted).child(clock.date(file.modified)))
            .child(
                crate::widgets::tool(("show-twin", at), Icon::folder, false, ui)
                    .size(ui.px(20.))
                    .aria_label("Show in its folder")
                    .tooltip(tip("Show in its folder"))
                    .on_click(move |_, window, cx| {
                        cx.stop_propagation();
                        sheet::close(window, cx);
                        let place = place.clone();
                        window.defer(cx, move |window, cx| Shell::go_to_file(place, window, cx));
                    }),
            )
            .into_any_element()
    }
}

impl Drop for Twins {
    fn drop(&mut self) {
        self.stop();
    }
}

impl Render for Twins {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let ui = ui(cx);
        let this = cx.entity();
        let sizes = segments(
            "least",
            self.least,
            &[(1, "Any size"), (1 << 20, "From 1 MB"), (10 << 20, "From 10 MB"), (100 << 20, "From 100 MB")],
            &ui,
            move |least, _, cx| this.update(cx, |this, cx| this.look_from(least, cx)),
        );
        let progress = self.looking.as_ref().map(|looking| {
            let files = text::count(looking.files.load(Relaxed));
            match looking.total.load(Relaxed) {
                0 => (None, format!("Looking at {files} files")),
                total => {
                    let done = looking.ticker.bytes.load(Relaxed).min(total);
                    (
                        Some(done as f32 / total as f32),
                        format!("Comparing contents, {} of up to {}", text::size(done), text::size(total)),
                    )
                }
            }
        });
        let waste: u64 = self.groups.iter().map(Group::waste).sum();
        let mut status = match (&self.problem, &progress) {
            (Some(problem), _) => problem.clone(),
            (_, Some((_, text))) => text.clone(),
            _ if self.groups.is_empty() => "Nothing here is there twice.".into(),
            _ if self.gone.is_empty() => {
                format!(
                    "There more than once: {}. {} could be free.",
                    text::files(self.groups.len()),
                    text::size(waste)
                )
            }
            _ => format!("{} marked, which frees {}", text::items(self.gone.len()), text::size(self.freed())),
        };
        if self.unread > 0 && progress.is_none() {
            status += &format!(" {} couldn't be read.", text::files(self.unread));
        }
        let ready = !self.gone.is_empty();
        let local = self.base.source == Source::LOCAL;
        let rows = {
            let (ui, clock) = (ui.clone(), Clock::default());
            uniform_list(
                "twins",
                self.rows.len(),
                cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                    range.map(|at| this.row(at, &clock, &ui, cx)).collect::<Vec<_>>()
                }),
            )
        };
        let handle = self.scroll.0.borrow().base_handle.clone();
        div()
            .id("duplicates")
            .key_context("Sheet")
            .track_focus(&self.focus)
            .role(Role::Dialog)
            .aria_label("Find duplicates")
            .flex()
            .flex_col()
            .size_full()
            .on_action(cx.listener(|_, _: &Cancel, window, cx| sheet::close(window, cx)))
            .child(sheet::head(Icon::twins, "Duplicates", yonder(cx).short(&self.base), &ui))
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap_2()
                    .px_4()
                    .py_3()
                    .child(sizes)
                    .child(choice("hidden", "Hidden files too", self.hidden, &ui).on_click(cx.listener(
                        |this, _, _, cx| {
                            this.hidden = !this.hidden;
                            this.start(cx);
                        },
                    )))
                    .child(div().flex_1())
                    .when(!self.groups.is_empty(), |d| {
                        d.child(
                            button("mark", "Mark all but the oldest", Look::Plain, &ui)
                                .h(ui.px(24.))
                                .on_click(cx.listener(|this, _, _, cx| this.mark_all(cx))),
                        )
                        .child(
                            button("unmark", "Mark none", Look::Plain, &ui).h(ui.px(24.)).on_click(cx.listener(
                                |this, _, _, cx| {
                                    this.gone.clear();
                                    cx.notify();
                                },
                            )),
                        )
                    }),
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
                    .child(scrollbar("twins-scroll", &handle, &ui)),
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
                            .children(progress.map(|(part, _)| bar(part, ui.accent, &ui, "twins-busy"))),
                    )
                    .child(
                        button("remove", if local { "Move to the trash" } else { "Delete…" }, Look::Danger, &ui)
                            .when(!ready, |d| d.opacity(0.4))
                            .on_click(cx.listener(|this, _, window, cx| this.remove(window, cx))),
                    ),
            )
    }
}

//! Giving many files new names at once, with a look at the result before anything happens.

use crate::commands::Cancel;
use crate::folder::plain;
use crate::icons::{Icon, icon};
use crate::input::{Input, InputEvent};
use crate::jobs;
use crate::sheet::{self, choice, labelled};
use crate::state::{Tone, off, toast, yonder};
use crate::style::{Ui, ui};
use crate::widgets::{Look, button, field, scrollbar, segments, tip};
use gpui::{prelude::*, *};
use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
use std::rc::Rc;
use yonder_core::ops::{Action as Work, Task as Order};
use yonder_core::rename::{self, Item, Letters, Rules};
use yonder_core::ssh::Lane;
use yonder_core::{Entry, Location, text};

pub struct Names {
    dir: Location,
    items: Vec<Item>,
    /// The names in the folder that stay. None until they have been read.
    others: Option<HashSet<OsString>>,
    find: Entity<Input>,
    replace: Entity<Input>,
    pattern: Entity<Input>,
    first: Entity<Input>,
    rules: Rules,
    new: Result<Vec<String>, String>,
    problems: Vec<Option<&'static str>>,
    scroll: UniformListScrollHandle,
    _events: Vec<Subscription>,
}

impl Focusable for Names {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.find.focus_handle(cx)
    }
}

pub fn open(chosen: Vec<(Location, Entry)>, window: &mut Window, cx: &mut App) {
    let Some(dir) = chosen.first().and_then(|(p, _)| p.parent()) else { return };
    if crate::state::refuses(&dir.source, cx) {
        return;
    }
    let view = cx.new(|cx| Names::new(dir, chosen, window, cx));
    sheet::open(view, false, window, cx);
}

impl Names {
    fn new(dir: Location, chosen: Vec<(Location, Entry)>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let items: Vec<Item> = chosen
            .iter()
            .filter_map(|(place, entry)| Some(rename::item(place.path.file_name()?, entry.kind, entry.modified)))
            .collect();
        let mut events = Vec::new();
        let mut input = |label: &'static str, hint: &'static str, value: &str, cx: &mut Context<Self>| {
            let input = cx.new(|cx| Input::new(label, hint, window, cx));
            input.update(cx, |i, cx| i.set_text(value, cx));
            events.push(cx.subscribe_in(&input, window, |this: &mut Self, _, event, window, cx| match event {
                InputEvent::Changed => this.work_out(cx),
                InputEvent::Submitted => this.rename(window, cx),
                InputEvent::Left => {}
            }));
            input
        };
        let mut this = Self {
            find: input("Find", "Text in the names", "", cx),
            replace: input("Replace with", "Nothing", "", cx),
            pattern: input("Name", "{name}", "{name}", cx),
            first: input("Count from", "1", "1", cx),
            rules: Rules::default(),
            new: Ok(Vec::new()),
            problems: Vec::new(),
            others: None,
            scroll: UniformListScrollHandle::new(),
            _events: events,
            dir: dir.clone(),
            items: items.clone(),
        };
        let hub = yonder(cx).hub.clone();
        let work = off(move || rename::others(&*hub.fs(&dir.source, Lane::Browse)?, &dir.path, &items));
        cx.spawn(async move |this, cx| {
            let others = work.await;
            let _ = this.update(cx, |this, cx| {
                match others {
                    Ok(others) => this.others = Some(others),
                    Err(e) => this.new = Err(plain(&e)),
                }
                this.work_out(cx);
            });
        })
        .detach();
        this.work_out(cx);
        this
    }

    fn work_out(&mut self, cx: &mut Context<Self>) {
        let text = |input: &Entity<Input>| input.read(cx).text().to_string();
        self.rules.find = text(&self.find);
        self.rules.replace = text(&self.replace);
        self.rules.pattern = Some(text(&self.pattern)).filter(|p| !p.trim().is_empty()).unwrap_or("{name}".into());
        // `001` means numbers with three digits.
        let first = text(&self.first);
        let first = first.trim();
        self.rules.first = first.parse().unwrap_or(1);
        self.rules.digits = if first.starts_with('0') { first.len().min(9) } else { 1 };
        self.new = self.rules.names(&self.items);
        self.problems = match (&self.new, &self.others) {
            (Ok(new), Some(others)) => rename::problems(&self.items, new, others),
            _ => Vec::new(),
        };
        cx.notify();
    }

    fn changed(&self) -> usize {
        let Ok(new) = &self.new else { return 0 };
        self.items.iter().zip(new).filter(|(i, n)| *i.name != ***n).count()
    }

    fn is_ready(&self) -> bool {
        self.others.is_some() && self.changed() > 0 && self.problems.iter().all(Option::is_none)
    }

    fn rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (true, Ok(new)) = (self.is_ready(), &self.new) else { return };
        let targets: Vec<(Location, Location)> = self
            .items
            .iter()
            .zip(new)
            .filter(|(item, new)| *item.name != ***new)
            .map(|(item, new)| (self.dir.join(&item.name), self.dir.join(OsStr::new(new))))
            .collect();
        let items = targets.iter().map(|(from, _)| from.clone()).collect();
        jobs::start(Order { targets, ..Order::new(Work::Rename, items, None) }, cx);
        sheet::close(window, cx);
    }

    fn row(&self, at: usize, ui: &Rc<Ui>) -> AnyElement {
        let old = text::show(&self.items[at].name);
        let new = self.new.as_ref().ok().and_then(|n| n.get(at));
        let problem = self.problems.get(at).copied().flatten();
        let same = new.is_none_or(|n| *self.items[at].name == **n);
        div()
            .w_full()
            .flex()
            .items_center()
            .gap_3()
            .h(ui.row)
            .px_2()
            .child(div().flex_1().min_w_0().truncate().text_ellipsis_middle().text_color(ui.muted).child(old))
            .child(icon(Icon::right, ui.px(11.), ui.muted.opacity(if same { 0.3 } else { 0.9 })))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_ellipsis_middle()
                            .text_color(match (problem, same) {
                                (Some(_), _) => ui.danger,
                                (_, true) => ui.muted,
                                _ => ui.text,
                            })
                            .child(new.cloned().unwrap_or_default()),
                    )
                    .children(problem.map(|why| {
                        div().flex_none().text_size(ui.small()).text_color(ui.danger).child(format!("({why})"))
                    })),
            )
            .into_any_element()
    }
}

impl Render for Names {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let ui = ui(cx);
        let input = |input: &Entity<Input>| {
            field(&ui, input.focus_handle(cx).is_focused(window)).h(ui.px(30.)).child(input.clone())
        };
        let flips = [
            ("case", "Aa", "Tell large and small letters apart", self.rules.case),
            ("regex", ".*", "A pattern. $1 is what the first brackets found.", self.rules.regex),
            ("ending", "Ending too", "Also look in the ending, such as .txt", self.rules.ending),
        ];
        let flips = flips.map(|(id, name, about, on)| {
            choice(id, name, on, &ui).tooltip(tip(about)).on_click(cx.listener(move |this, _, _, cx| {
                let rules = &mut this.rules;
                let flag = match id {
                    "case" => &mut rules.case,
                    "regex" => &mut rules.regex,
                    _ => &mut rules.ending,
                };
                *flag = !*flag;
                this.work_out(cx);
            }))
        });
        let parts = [
            ("{name}", "The name so far, after replacing"),
            ("{n}", "A number that counts up"),
            ("{date}", "The day the file was changed"),
            ("{ext}", "The ending, which stays anyway"),
        ];
        let parts = parts.map(|(part, about)| {
            choice(part, part, false, &ui).tooltip(tip(about)).on_click(cx.listener(move |this, _, _, cx| {
                this.pattern.update(cx, |i, cx| {
                    let (mut text, at) = (i.text().to_string(), i.cursor());
                    text.insert_str(at, part);
                    i.set_text(text, cx);
                });
                this.work_out(cx);
            }))
        });
        let this = cx.entity();
        let letters = segments(
            "letters",
            self.rules.letters,
            &[
                (Letters::Keep, "As they are"),
                (Letters::Lower, "small"),
                (Letters::Upper, "LARGE"),
                (Letters::Title, "Each Word"),
            ],
            &ui,
            move |letters, _, cx| {
                this.update(cx, |this, cx| {
                    this.rules.letters = letters;
                    this.work_out(cx);
                })
            },
        );
        let wrong = self.problems.iter().flatten().count();
        let changed = self.changed();
        let (status, color) = match &self.new {
            Err(why) => (why.clone(), ui.danger),
            Ok(_) if wrong == 1 => ("One name can't be used".into(), ui.danger),
            Ok(_) if wrong > 0 => (format!("{} names can't be used", text::count(wrong)), ui.danger),
            Ok(_) if changed == 0 => ("No name changes yet".into(), ui.muted),
            Ok(_) => (format!("{} of {} change", text::count(changed), text::items(self.items.len())), ui.muted),
        };
        let ready = self.is_ready();
        let rows = {
            let ui = ui.clone();
            uniform_list(
                "names",
                self.items.len(),
                cx.processor(move |this, range: std::ops::Range<usize>, _, _| {
                    range.map(|at| this.row(at, &ui)).collect::<Vec<_>>()
                }),
            )
        };
        let handle = self.scroll.0.borrow().base_handle.clone();
        const W: f32 = 92.;
        div()
            .id("rename-many")
            .key_context("Sheet")
            .role(Role::Dialog)
            .aria_label("Rename several at once")
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| {
                _ = sheet::tab(&[&this.find, &this.replace, &this.pattern, &this.first], e, window, cx)
            }))
            .flex()
            .flex_col()
            .size_full()
            .on_action(cx.listener(|_, _: &Cancel, window, cx| sheet::close(window, cx)))
            .child(sheet::head(
                Icon::pencil,
                format!("Rename {}", text::items(self.items.len())),
                yonder(cx).short(&self.dir),
                &ui,
            ))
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
                            .gap_3()
                            .child(labelled("Find", W, input(&self.find), &ui).flex_1())
                            .child(div().text_color(ui.muted).child("Replace with"))
                            .child(input(&self.replace).flex_1())
                            .children(flips),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .child(labelled("New name", W, input(&self.pattern), &ui).flex_1())
                            .children(parts)
                            .child(div().text_color(ui.muted).child("Count from"))
                            .child(input(&self.first).w(ui.px(70.))),
                    )
                    .child(labelled("Letters", W, div().flex().child(letters), &ui)),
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
                    .child(scrollbar("names-scroll", &handle, &ui)),
            )
            .child(
                sheet::foot(&ui)
                    .child(div().flex_1().min_w_0().text_color(color).child(status))
                    .child(
                        button("cancel", "Cancel", Look::Plain, &ui).on_click(|_, window, cx| sheet::close(window, cx)),
                    )
                    .child(button("rename", "Rename", Look::Main, &ui).when(!ready, |d| d.opacity(0.4)).on_click(
                        cx.listener(|this, _, window, cx| {
                            if !this.is_ready() {
                                return toast(Tone::Plain, "Change something first", None, cx);
                            }
                            this.rename(window, cx)
                        }),
                    )),
            )
    }
}

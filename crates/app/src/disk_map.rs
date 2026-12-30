//! What fills a folder, as a picture to click through. The larger the area, the more space it takes.

use crate::commands::Cancel;
use crate::folder::plain;
use crate::icons::{Icon, icon};
use crate::jobs;
use crate::sheet::{self, ticking};
use crate::shell::Shell;
use crate::state::{off, yonder};
use crate::style::{Ui, ui};
use crate::widgets::{Look, button, running, scrollbar, tip};
use gpui::{prelude::*, *};
use std::ffi::OsString;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use yonder_core::entry::{Class, class_of};
use yonder_core::ops::{Action as Work, Task as Order};
use yonder_core::ssh::Lane;
use yonder_core::usage::{self, Node, Rect};
use yonder_core::walk::Counting;
use yonder_core::{Location, Source, text};

pub struct DiskMap {
    base: Location,
    pub tree: Option<Rc<Node>>,
    /// The way from the top to what is shown
    pub at: Vec<OsString>,
    /// Something in there, below `at`
    pub picked: Option<Vec<OsString>>,
    looking: Option<(Arc<AtomicBool>, Arc<Counting>)>,
    unread: u64,
    problem: Option<String>,
    scroll: ScrollHandle,
    focus: FocusHandle,
}

impl Focusable for DiskMap {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

/// Any two areas can lie side by side, and only three colours can be told apart by everyone then. The rest is grey, and
/// everything large enough has its name on it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Sort {
    Media,
    Packed,
    Code,
    Other,
}

const SORTS: [(Sort, &str); 4] = [
    (Sort::Media, "Pictures, sound, video"),
    (Sort::Packed, "Archives and disk images"),
    (Sort::Code, "Code and data"),
    (Sort::Other, "Everything else"),
];

fn sort_of(node: &Node) -> Sort {
    if node.rest || node.dir {
        return Sort::Other;
    }
    match class_of(node.name.as_encoded_bytes()) {
        Class::Image | Class::Video | Class::Audio => Sort::Media,
        Class::Archive | Class::Disk => Sort::Packed,
        Class::Code | Class::Data => Sort::Code,
        _ => Sort::Other,
    }
}

fn color_of(sort: Sort, ui: &Ui) -> Hsla {
    let (light, dark) = match sort {
        Sort::Media => (0x257de0ff, 0x338cedff),
        Sort::Packed => (0xf47230ff, 0xe76624ff),
        Sort::Code => (0x00b894ff, 0x00a888ff),
        Sort::Other => return ui.muted,
    };
    rgba(if ui.theme.dark { dark } else { light }).into()
}

pub fn open(base: Location, window: &mut Window, cx: &mut App) {
    let view = cx.new(|cx| {
        let mut this = DiskMap {
            base,
            tree: None,
            at: Vec::new(),
            picked: None,
            looking: None,
            unread: 0,
            problem: None,
            scroll: ScrollHandle::new(),
            focus: cx.focus_handle(),
        };
        this.start(cx);
        this
    });
    sheet::open(view, false, window, cx);
}

impl DiskMap {
    fn start(&mut self, cx: &mut Context<Self>) {
        let (stop, sum) = (Arc::new(AtomicBool::new(false)), Arc::new(Counting::default()));
        self.looking = Some((stop.clone(), sum.clone()));
        let (hub, base) = (yonder(cx).hub.clone(), self.base.clone());
        let work = off(move || {
            let fs = hub.fs(&base.source, Lane::Transfer)?;
            let path = fs.resolve(&base.path);
            fs.list(&path)?;
            Ok::<_, std::io::Error>((usage::measure(&*fs, &path, &stop, &sum), sum.get().unread))
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                this.looking = None;
                match result {
                    Ok((tree, unread)) => (this.tree, this.unread) = (Some(Rc::new(tree)), unread),
                    Err(e) => this.problem = Some(plain(&e)),
                }
                cx.notify();
            });
        })
        .detach();
        ticking(|this: &Self| this.looking.is_some(), cx);
    }

    fn shown(&self) -> Option<&Node> {
        self.tree.as_ref()?.at(&self.at)
    }

    fn place(&self, names: &[OsString]) -> Location {
        names.iter().fold(self.base.clone(), |place, name| place.join(name))
    }

    pub fn enter(&mut self, names: Vec<OsString>, cx: &mut Context<Self>) {
        self.at = names;
        self.picked = None;
        self.scroll = ScrollHandle::new();
        cx.notify();
    }

    fn up(&mut self, cx: &mut Context<Self>) {
        let mut at = self.at.clone();
        if at.pop().is_some() {
            self.enter(at, cx);
        }
    }

    /// Clicking marks it. Clicking a marked folder goes into it.
    pub fn click(&mut self, names: Vec<OsString>, dir: bool, twice: bool, cx: &mut Context<Self>) {
        if dir && (twice || self.picked.as_ref() == Some(&names)) {
            return self.enter(names, cx);
        }
        self.picked = Some(names);
        cx.notify();
    }

    pub fn trash(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(names) = self.picked.clone() else { return };
        if crate::state::refuses(&self.base.source, cx) {
            return;
        }
        let place = self.place(&names);
        if place.source != Source::LOCAL {
            sheet::close(window, cx);
            return window.defer(cx, move |window, cx| crate::dialogs::before_deleting(vec![place], true, window, cx));
        }
        let this = cx.weak_entity();
        let then: jobs::Then = Box::new(move |outcome, cx| {
            if outcome.done.is_empty() {
                return;
            }
            let _ = this.update(cx, |this, cx| {
                if let Some(tree) = &mut this.tree {
                    Rc::make_mut(tree).remove(&names);
                }
                this.picked = None;
                cx.notify();
            });
        });
        let how = jobs::How { then: Some(then), ..Default::default() };
        cx.defer(move |cx| jobs::start_how(Order::new(Work::Trash, vec![place], None), how, cx));
    }

    /// The areas for a folder's parts, with their own parts in them as long as there is room.
    #[allow(clippy::too_many_arguments)]
    fn areas(
        &self,
        node: &Node,
        names: &[OsString],
        area: Rect,
        depth: usize,
        ui: &Rc<Ui>,
        out: &mut Vec<AnyElement>,
        cx: &mut Context<Self>,
    ) {
        let weights: Vec<f64> = node.parts.iter().map(|p| p.bytes as f64).collect();
        for (part, rect) in node.parts.iter().zip(usage::squares(&weights, area)) {
            // What can't be seen isn't drawn.
            if rect.w < 3.0 || rect.h < 3.0 {
                continue;
            }
            // Two points of space between any two
            let rect = Rect { w: rect.w - 2.0, h: rect.h - 2.0, ..rect };
            let mut path = names.to_vec();
            path.push(part.name.clone());
            let picked = self.picked.as_ref() == Some(&path);
            let color = color_of(sort_of(part), ui);
            let (label, open) =
                (rect.w > 46.0 && rect.h > 18.0, part.dir && depth > 0 && rect.w > 60.0 && rect.h > 46.0);
            let name = name_of(part);
            let about = format!("{name}\n{}, {}", text::size(part.bytes), text::files(part.files as usize));
            let (dir, rest) = (part.dir, part.rest);
            let key = SharedString::from(format!("{path:?}{rest}"));
            let target = path.clone();
            out.push(
                div()
                    .id(ElementId::Name(key))
                    .absolute()
                    .left(px(rect.x))
                    .top(px(rect.y))
                    .w(px(rect.w))
                    .h(px(rect.h))
                    .rounded(px(3.))
                    .overflow_hidden()
                    .border_1()
                    .border_color(if picked { ui.text } else { color.opacity(if open { 0.35 } else { 0.0 }) })
                    .bg(color.opacity(match (open, dir) {
                        (true, _) => 0.08,
                        (_, true) => 0.26,
                        _ => 0.42,
                    }))
                    .hover(|d| d.border_color(ui.text.opacity(0.7)))
                    .tooltip(tip(about))
                    .when(!rest, |d| {
                        d.on_click(cx.listener(move |this, e: &ClickEvent, _, cx| {
                            cx.stop_propagation();
                            this.click(target.clone(), dir, e.click_count() == 2, cx)
                        }))
                    })
                    .when(label, |d| {
                        d.child(
                            div().px(ui.px(5.)).pt(px(1.)).truncate().text_size(ui.small()).text_color(ui.text).child(
                                if rect.w > 130.0 { format!("{name}  {}", text::size(part.bytes)) } else { name },
                            ),
                        )
                    })
                    .into_any_element(),
            );
            if open {
                let inner = Rect { x: rect.x + 4.0, y: rect.y + 20.0, w: rect.w - 6.0, h: rect.h - 22.0 };
                self.areas(part, &path, inner, depth - 1, ui, out, cx);
            }
        }
    }

    fn map(&mut self, size: Size<Pixels>, cx: &mut Context<Self>) -> AnyElement {
        let ui = ui(cx);
        let Some(tree) = self.tree.clone() else { return Empty.into_any_element() };
        let Some(node) = tree.at(&self.at) else { return Empty.into_any_element() };
        let mut out = Vec::new();
        let area = Rect { x: 0.0, y: 0.0, w: f32::from(size.width), h: f32::from(size.height) };
        self.areas(node, &self.at.clone(), area, 2, &ui, &mut out, cx);
        div().relative().size_full().children(out).into_any_element()
    }

    /// The same as a list, for those who'd rather read
    fn list(&self, node: &Node, ui: &Rc<Ui>, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let most = node.parts.first().map_or(1, |p| p.bytes.max(1));
        let rows: Vec<_> = node
            .parts
            .iter()
            .take(200)
            .enumerate()
            .map(|(at, part)| {
                let mut path = self.at.clone();
                path.push(part.name.clone());
                let on = self.picked.as_ref() == Some(&path) && !part.rest;
                let (dir, rest) = (part.dir, part.rest);
                let color = color_of(sort_of(part), ui);
                sheet::line(at, on, ui)
                    .role(Role::ListItem)
                    .aria_label(format!("{}, {}", name_of(part), text::size(part.bytes)))
                    .h(ui.row + ui.px(6.))
                    .flex_col()
                    .items_stretch()
                    .justify_center()
                    .gap(px(3.))
                    .when(!rest, |d| {
                        d.on_click(cx.listener(move |this, e: &ClickEvent, _, cx| {
                            this.click(path.clone(), dir, e.click_count() == 2, cx)
                        }))
                    })
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .when(dir, |d| d.child(icon(Icon::folder, ui.px(14.), ui.folder)))
                            .when(!dir, |d| {
                                d.child(div().flex_none().size(ui.px(8.)).mx(px(3.)).rounded(px(2.)).bg(color))
                            })
                            .child(div().flex_1().min_w_0().truncate().child(name_of(part)))
                            .child(
                                div()
                                    .flex_none()
                                    .text_size(ui.small())
                                    .text_color(ui.muted)
                                    .child(text::size(part.bytes)),
                            ),
                    )
                    .child(
                        div()
                            .h(px(3.))
                            .rounded_full()
                            .w(relative((part.bytes as f32 / most as f32).max(0.01)))
                            .bg(color.opacity(0.7)),
                    )
            })
            .collect();
        div()
            .relative()
            .flex_none()
            .w(ui.px(250.))
            .h_full()
            .child(
                div()
                    .id("usage-list")
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .pr(ui.px(8.))
                    .children(rows),
            )
            .child(scrollbar("usage-scroll", &self.scroll, ui))
    }
}

fn name_of(node: &Node) -> String {
    if node.rest { format!("{} smaller files", text::count(node.files as usize)) } else { text::show(&node.name) }
}

impl Drop for DiskMap {
    fn drop(&mut self) {
        if let Some((stop, _)) = &self.looking {
            stop.store(true, Relaxed);
        }
    }
}

impl Render for DiskMap {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let ui = ui(cx);
        let this = cx.entity();
        let mut steps = vec![(Vec::new(), yonder(cx).name_of(&self.base))];
        for (i, name) in self.at.iter().enumerate() {
            steps.push((self.at[..=i].to_vec(), text::show(name)));
        }
        let last = steps.len() - 1;
        let steps = steps.into_iter().enumerate().map(|(i, (names, name))| {
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap_1()
                .when(i > 0, |d| d.child(icon(Icon::right, ui.px(10.), ui.muted)))
                .child(
                    div()
                        .id(("map-step", i))
                        .px_1()
                        .rounded(ui.inner())
                        .text_color(if i == last { ui.text } else { ui.muted })
                        .hover(|d| d.bg(ui.hover))
                        .child(name)
                        .on_click(cx.listener(move |this, _, _, cx| this.enter(names.clone(), cx))),
                )
        });
        let legend = SORTS.iter().map(|(sort, name)| {
            div()
                .flex()
                .items_center()
                .gap_1p5()
                .text_size(ui.small())
                .text_color(ui.muted)
                .child(div().size(ui.px(9.)).rounded(px(2.)).bg(color_of(*sort, &ui).opacity(0.6)))
                .child(*name)
        });
        let total = self
            .shown()
            .map(|n| format!("{} in {}", text::size(n.bytes), text::files(n.files as usize)))
            .unwrap_or_default();
        let top = div()
            .flex()
            .flex_none()
            .items_center()
            .gap_3()
            .px_4()
            .py_2()
            .child(div().flex().flex_1().min_w_0().overflow_hidden().items_center().children(steps))
            .child(div().flex_none().text_color(ui.muted).child(total));
        let node = self.shown().cloned();
        let body = match (&node, &self.problem, &self.looking) {
            (_, Some(problem), _) => div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .text_color(ui.danger)
                .child(problem.clone())
                .into_any_element(),
            (_, _, Some((_, sum))) => {
                let sum = sum.get();
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap_3()
                    .child(div().text_size(ui.size * 1.6).child(text::size(sum.bytes)))
                    .child(div().text_color(ui.muted).child(format!("in {} so far", text::files(sum.files as usize))))
                    .child(div().w(ui.px(220.)).h(px(3.)).child(running(ui.accent, "measuring", &ui)))
                    .into_any_element()
            }
            (Some(node), _, _) if node.parts.is_empty() => div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .text_color(ui.muted)
                .child("Nothing in here")
                .into_any_element(),
            (Some(node), _, _) => div()
                .flex()
                .gap_4()
                .size_full()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .child(container_query(move |size, _, cx| this.update(cx, |this, cx| this.map(size, cx)))),
                )
                .child(self.list(node, &ui, cx))
                .into_any_element(),
            _ => Empty.into_any_element(),
        };
        let picked = self.picked.clone().and_then(|names| {
            let node = self.tree.as_ref()?.at(&names)?;
            Some((names, name_of(node), node.bytes, node.files, node.dir))
        });
        let local = self.base.source == Source::LOCAL;
        let foot = sheet::foot(&ui).child(match &picked {
            Some((_, name, bytes, count, dir)) => {
                let more = if *dir { format!(" in {}", text::files(*count as usize)) } else { String::new() };
                div().flex_1().min_w_0().truncate().child(format!("{name}: {}{more}", text::size(*bytes)))
            }
            None => {
                let mut left = div().flex().flex_1().min_w_0().flex_wrap().gap_3().children(legend);
                if self.unread > 0 {
                    let text = format!("{} couldn't be read", text::folders(self.unread as usize));
                    left = left.child(div().text_size(ui.small()).text_color(ui.warning).child(text));
                }
                left
            }
        });
        let foot = match picked {
            None => foot,
            Some((names, _, _, _, dir)) => {
                let place = self.place(&names);
                foot.when(dir, |d| {
                    d.child(
                        button("into", "Look inside", Look::Plain, &ui)
                            .on_click(cx.listener(move |this, _, _, cx| this.enter(names.clone(), cx))),
                    )
                })
                .child(button("show", "Show in its folder", Look::Plain, &ui).on_click(move |_, window, cx| {
                    sheet::close(window, cx);
                    let place = place.clone();
                    window.defer(cx, move |window, cx| Shell::go_to_file(place, window, cx));
                }))
                .child(
                    button("trash", if local { "Move to the trash" } else { "Delete…" }, Look::Danger, &ui)
                        .on_click(cx.listener(|this, _, window, cx| this.trash(window, cx))),
                )
            }
        };
        div()
            .id("disk-map")
            .key_context("Sheet")
            .track_focus(&self.focus)
            .role(Role::Dialog)
            .aria_label("What fills this folder")
            .flex()
            .flex_col()
            .size_full()
            .on_action(cx.listener(|_, _: &Cancel, window, cx| sheet::close(window, cx)))
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| {
                match e.keystroke.key.as_str() {
                    "backspace" if e.keystroke.modifiers.secondary(cx) => this.trash(window, cx),
                    "backspace" | "left" | "up" => this.up(cx),
                    "enter" => match this.picked.clone() {
                        Some(names) if this.tree.as_ref().and_then(|t| t.at(&names)).is_some_and(|n| n.dir) => {
                            this.enter(names, cx)
                        }
                        _ => {}
                    },
                    _ => return,
                }
                cx.stop_propagation();
            }))
            .child(sheet::head(Icon::map, "What fills this folder", yonder(cx).short(&self.base), &ui))
            .child(top)
            .child(div().flex_1().min_h_0().px_4().pb_3().child(body))
            .child(foot)
    }
}

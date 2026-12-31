//! One box for finding things by typing: places to go, files below a folder, and everything Yonder can do.

use crate::commands::{COMMANDS, Cancel, Command, RunOwn};
use crate::icons::{self, Icon, icon};
use crate::input::{Input, InputEvent};
use crate::pane::mark_of;
use crate::shell::Shell;
use crate::state::{Tone, off, toast, yonder};
use crate::style::{Ui, ui};
use crate::widgets::{key, keys_of, running};
use futures::StreamExt;
use gpui::{prelude::*, *};
use std::rc::Rc;
use std::sync::Arc;
use yonder_core::config::View;
use yonder_core::entry::class_of;
use yonder_core::find::{Finder, Found, rank};
use yonder_core::ssh::Lane;
use yonder_core::tags::Colour;
use yonder_core::{Location, Source, text};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    Go,
    Find,
    Commands,
    /// Files with this colour, or with any colour or note
    Tagged(Option<Colour>),
}

#[derive(Clone)]
enum Act {
    Command(&'static Command),
    Go(Location),
    View(View),
    /// One of the person's own commands
    Own(usize),
    File(Location),
}

#[derive(Clone)]
struct Row {
    icon: Icon,
    color: Hsla,
    title: String,
    detail: String,
    act: Act,
}

pub struct Palette {
    pub mode: Mode,
    pub input: Entity<Input>,
    base: Location,
    rows: Vec<Row>,
    finder: Option<Finder>,
    marked: usize,
    scroll: UniformListScrollHandle,
    /// The folder whose contents are offered to complete a path, and the names of the folders in it
    completing: Option<(Location, Vec<String>)>,
    loading: Option<(Location, Task<()>)>,
    _events: Subscription,
    _wakes: Task<()>,
}

pub struct Closed;
impl EventEmitter<Closed> for Palette {}

const MOST: usize = 5000;

impl Palette {
    pub fn new(mode: Mode, base: Location, hidden: bool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let hint = match mode {
            Mode::Go => "Go to a path, a place or a server",
            Mode::Find => "Find files by name",
            Mode::Commands => "What would you like to do?",
            Mode::Tagged(_) => "Find by name, folder or note",
        };
        let input = cx.new(|cx| Input::new(hint, hint, window, cx));
        let events = cx.subscribe_in(&input, window, |this: &mut Self, _, event, window, cx| match event {
            InputEvent::Changed => this.changed(cx),
            InputEvent::Submitted => this.accept(false, window, cx),
            InputEvent::Left => {}
        });
        let (tx, mut wakes) = futures::channel::mpsc::channel::<()>(1);
        let finder = (mode == Mode::Find).then(|| {
            let fs = yonder(cx).hub.open(&base.source).or_else(|| {
                yonder(cx).hub.fs(&Source::LOCAL, Lane::Browse).ok().filter(|_| base.source == Source::LOCAL)
            });
            let wake = Arc::new(move || _ = tx.clone().try_send(()));
            let index = yonder(cx).index.clone();
            fs.map(|fs| Finder::start(fs, base.path.clone(), hidden, index, wake))
        });
        let waking = cx.spawn(async move |this, cx| {
            while wakes.next().await.is_some() {
                // Not more often than anyone can see
                cx.background_executor().timer(std::time::Duration::from_millis(16)).await;
                let more = this.update(cx, |this: &mut Self, cx| {
                    if let Some(finder) = &mut this.finder {
                        finder.update();
                        cx.notify();
                    }
                });
                if more.is_err() {
                    break;
                }
            }
        });
        let mut this = Self {
            mode,
            input,
            base,
            rows: Vec::new(),
            finder: finder.flatten(),
            marked: 0,
            scroll: UniformListScrollHandle::new(),
            completing: None,
            loading: None,
            _events: events,
            _wakes: waking,
        };
        if let Some(finder) = &mut this.finder {
            finder.search("");
            finder.update();
        }
        this.changed(cx);
        this
    }

    fn changed(&mut self, cx: &mut Context<Self>) {
        self.marked = 0;
        let typed = self.input.read(cx).text().to_string();
        match self.mode {
            Mode::Find => {
                if let Some(finder) = &mut self.finder {
                    finder.search(typed.trim());
                    finder.update();
                }
            }
            Mode::Commands => {
                let ui = ui(cx);
                let commands = COMMANDS.iter().filter(|c| !c.group.is_empty());
                let found = rank(commands, typed.trim(), |c| format!("{} {}", c.title, c.group));
                let own = yonder(cx).settings.commands.iter().enumerate();
                let own = own.filter(|(_, c)| !c.name.is_empty() && !c.run.trim().is_empty());
                let own = rank(own, typed.trim(), |(_, c)| c.name.clone()).into_iter().map(|(at, c)| Row {
                    icon: Icon::play,
                    color: ui.accent,
                    title: c.name.clone(),
                    detail: c.run.clone(),
                    act: Act::Own(at),
                });
                self.rows = own
                    .chain(found.into_iter().map(|c| Row {
                        icon: Icon::right,
                        color: ui.muted,
                        title: c.title.into(),
                        detail: c.group.into(),
                        act: Act::Command(c),
                    }))
                    .collect();
            }
            Mode::Tagged(colour) => {
                let ui = ui(cx);
                let y = yonder(cx);
                let mut all: Vec<_> =
                    y.tags.all().filter(|(_, tag)| colour.is_none() || tag.colour == colour).collect();
                all.sort_by(|a, b| a.0.cmp(&b.0));
                let rows = all.into_iter().map(|(place, tag)| Row {
                    icon: if tag.colour.is_some() { Icon::tag } else { Icon::note },
                    color: tag.colour.map_or(ui.muted, |c| ui.tag(c)),
                    title: place.name(),
                    detail: match (&*tag.note, place.parent().map(|p| y.short(&p)).unwrap_or_default()) {
                        ("", dir) => dir,
                        (note, dir) => format!("{note}  ({dir})"),
                    },
                    act: Act::File(place),
                });
                self.rows = rank(rows, typed.trim(), |r| format!("{} {}", r.title, r.detail));
            }
            Mode::Go => self.places(&typed, cx),
        }
        self.scroll.scroll_to_item(0, ScrollStrategy::Top);
        cx.notify();
    }

    fn parse(&self, typed: &str, cx: &App) -> Option<Location> {
        let y = yonder(cx);
        let home = match y.hub.open(&self.base.source) {
            Some(fs) => fs.home(),
            None => yonder_core::config::home(),
        };
        Location::parse(typed, Some(&self.base), &home, |name| y.is_host(name))
    }

    fn places(&mut self, typed: &str, cx: &mut Context<Self>) {
        let ui = ui(cx);
        let row = |place: Location, title: String, cx: &App| {
            let (icon, color) = mark_of(&place, &ui);
            let detail = yonder(cx).short(&place);
            let title = if title.is_empty() { yonder(cx).name_of(&place) } else { title };
            Row { icon, color, title, detail, act: Act::Go(place) }
        };
        let path_like = typed.starts_with(['/', '~', '.']) || typed.contains('/') || typed.contains(':');
        if path_like {
            // Everything up to the last slash is a folder, and what follows is the start of a name in it.
            let cut = typed.rfind(['/', ':']).map_or(typed.len(), |i| i + 1);
            let (dir, start) = typed.split_at(cut);
            let dir = if dir.is_empty() { typed } else { dir };
            self.rows.clear();
            let Some(dir) = self.parse(dir, cx) else { return };
            self.complete(dir.clone(), cx);
            if let Some((at, names)) = &self.completing
                && *at == dir
            {
                let wanted = start.to_lowercase();
                let shown = names.iter().filter(|n| start.starts_with('.') || !n.starts_with('.'));
                let mut fits: Vec<&String> = shown.filter(|n| n.to_lowercase().starts_with(&wanted)).collect();
                fits.extend(names.iter().filter(|n| {
                    !wanted.is_empty()
                        && !n.starts_with('.')
                        && !n.to_lowercase().starts_with(&wanted)
                        && n.to_lowercase().contains(&wanted)
                }));
                self.rows = fits.into_iter().take(500).map(|n| row(dir.join(n.as_ref()), n.clone(), cx)).collect();
            }
            return;
        }
        let y = yonder(cx);
        let mut all: Vec<Row> = Vec::new();
        for view in &y.places.views {
            all.push(Row {
                icon: Icon::bookmark,
                color: ui.accent,
                title: view.name.clone(),
                detail: y.short(&view.place),
                act: Act::View(view.clone()),
            });
        }
        let mut known: Vec<Location> = Vec::new();
        for place in y.state.recent.iter().chain(&y.places.favourites) {
            if !known.contains(place) && *place != self.base {
                known.push(place.clone());
            }
        }
        all.extend(known.iter().map(|p| row(p.clone(), String::new(), cx)));
        let home = y.hub.open(&self.base.source).map(|fs| fs.home());
        let home = home.or_else(|| (self.base.source == Source::LOCAL).then(yonder_core::config::home));
        for (path, title, which) in [
            ((cfg!(unix) || self.base.source.is_remote()).then(|| "/".into()), y.top_of(&self.base.source), None),
            (home, "Home".into(), Some(Icon::home)),
        ] {
            let place = path.map(|path: std::path::PathBuf| Location::new(self.base.source.clone(), path));
            let Some(place) = place.filter(|p| !known.contains(p) && *p != self.base) else { continue };
            let detail = y.short(&place);
            let (icon, color) = mark_of(&place, &ui);
            all.push(Row { icon: which.unwrap_or(icon), color, title, detail, act: Act::Go(place) });
        }
        let far = y.settings.storage.iter().map(|s| Location::new(Source::s3(&s.name), "/"));
        let far = far.chain(y.containers.iter().flatten().map(|c| Location::new(Source::docker(&c.name), "/")));
        for place in far {
            let (title, detail) = (place.source.label().to_string(), place.source.kind().to_string());
            all.push(Row {
                icon: crate::pane::icon_of(&place.source),
                color: ui.remote,
                title,
                detail,
                act: Act::Go(place),
            });
        }
        for host in &y.hosts {
            let place = Location::new(Source::ssh(&host.name), "~");
            all.push(Row {
                icon: Icon::server,
                color: ui.remote,
                title: host.name.clone(),
                detail: host.address.clone().unwrap_or_default(),
                act: Act::Go(place),
            });
        }
        self.rows = rank(all, typed.trim(), |r| format!("{} {}", r.title, r.detail));
    }

    /// Reads a folder's names for completing, unless that would mean connecting to a server.
    fn complete(&mut self, dir: Location, cx: &mut Context<Self>) {
        let there = self.completing.as_ref().is_some_and(|(at, _)| *at == dir)
            || self.loading.as_ref().is_some_and(|(at, _)| *at == dir);
        let hub = yonder(cx).hub.clone();
        if there || (dir.source != Source::LOCAL && !hub.is_open(&dir.source)) {
            return;
        }
        let at = dir.clone();
        let work = off(move || {
            let fs = hub.fs(&at.source, Lane::Browse).ok()?;
            let listing = fs.list(&fs.resolve(&at.path)).ok()?;
            let mut order: Vec<u32> =
                (0..listing.len() as u32).filter(|&i| listing.entries[i as usize].is_dir()).collect();
            yonder_core::sort::sort(&listing, &mut order, Default::default(), &|_| None);
            Some(order.into_iter().map(|i| listing.name(i as usize).to_string_lossy().into_owned()).collect::<Vec<_>>())
        });
        let place = dir.clone();
        let task = cx.spawn(async move |this, cx| {
            let names = work.await.unwrap_or_default();
            let _ = this.update(cx, |this, cx| {
                this.completing = Some((place, names));
                this.loading = None;
                let typed = this.input.read(cx).text().to_string();
                this.places(&typed, cx);
                cx.notify();
            });
        });
        self.loading = Some((dir, task));
    }

    fn count(&self) -> usize {
        match &self.finder {
            Some(finder) => finder.counts().0.min(MOST),
            None => self.rows.len(),
        }
    }

    fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        let n = self.count();
        if n > 0 {
            let to = self.marked as isize + by;
            // Single steps go round, large ones stop at the ends.
            self.marked = if by.abs() == 1 { to.rem_euclid(n as isize) } else { to.clamp(0, n as isize - 1) } as usize;
            self.scroll.scroll_to_item(self.marked, ScrollStrategy::Nearest);
            cx.notify();
        }
    }

    fn found(&self, at: usize) -> Option<(Location, bool)> {
        let Found { path, dir } = self.finder.as_ref()?.get(at..at + 1).pop()?;
        Some((Location::new(self.base.source.clone(), self.base.path.join(&*path)), dir))
    }

    /// Fills in the marked place, so that one can go on typing below it.
    fn fill(&mut self, cx: &mut Context<Self>) {
        if let (Mode::Go, Some(Row { act: Act::Go(place), .. })) = (self.mode, self.rows.get(self.marked)) {
            let mut text = match place.source.is_remote() {
                true => place.to_string(),
                false => yonder(cx).short(place),
            };
            if !text.ends_with('/') {
                text.push('/');
            }
            self.input.update(cx, |i, cx| i.set_text(text, cx));
            self.changed(cx);
        }
    }

    fn accept(&mut self, in_tab: bool, window: &mut Window, cx: &mut Context<Self>) {
        let typed = self.input.read(cx).text().trim().to_string();
        let act = match self.mode {
            Mode::Find => match self.found(self.marked) {
                Some((place, dir)) => {
                    cx.emit(Closed);
                    window.defer(cx, move |window, cx| match dir {
                        true => Shell::go(place, in_tab, window, cx),
                        false => Shell::go_to_file(place, window, cx),
                    });
                    return;
                }
                None => return,
            },
            // A whole path is meant as it stands, whatever is marked below it.
            Mode::Go
                if typed.ends_with('/')
                    || (self.rows.is_empty() && !typed.is_empty())
                    || typed == "~"
                    || typed == ".." =>
            {
                match self.parse(&typed, cx) {
                    Some(place) => Act::Go(place),
                    None => return toast(Tone::Bad, format!("“{typed}” isn't a path or a known server"), None, cx),
                }
            }
            _ => match self.rows.get(self.marked) {
                Some(row) => row.act.clone(),
                None => return,
            },
        };
        cx.emit(Closed);
        window.defer(cx, move |window, cx| match act {
            Act::Command(command) => window.dispatch_action((command.build)(), cx),
            Act::Go(place) => Shell::go(place, in_tab, window, cx),
            Act::View(view) => Shell::show_view(view, window, cx),
            Act::Own(at) => window.dispatch_action(Box::new(RunOwn(at)), cx),
            Act::File(place) => Shell::go_to_file(place, window, cx),
        });
    }

    fn row(&self, at: usize, ui: &Rc<Ui>, cx: &mut Context<Self>) -> AnyElement {
        let row = match &self.finder {
            Some(_) => {
                let Some((place, dir)) = self.found(at) else { return Empty.into_any_element() };
                let class = if dir {
                    yonder_core::entry::Class::Folder
                } else {
                    class_of(place.path.file_name().unwrap_or_default().as_encoded_bytes())
                };
                let detail = place
                    .path
                    .parent()
                    .and_then(|p| p.strip_prefix(&self.base.path).ok())
                    .map(|p| p.display().to_string())
                    .unwrap_or_default();
                Row {
                    icon: icons::of_class(class),
                    color: ui.class(class),
                    title: place.name(),
                    detail,
                    act: Act::Go(place),
                }
            }
            None => match self.rows.get(at) {
                Some(row) => row.clone(),
                None => return Empty.into_any_element(),
            },
        };
        let on = at == self.marked;
        let keys = match &row.act {
            Act::Command(command) => keys_of(command, cx),
            _ => None,
        };
        div()
            .id(at)
            .role(Role::ListBoxOption)
            .aria_label(row.title.clone())
            .aria_selected(on)
            .flex()
            .items_center()
            .gap(ui.px(10.))
            .h(ui.px(ROW))
            .px_2()
            .rounded(ui.inner())
            .when(on, |d| d.bg(ui.accent.opacity(0.2)))
            .on_mouse_move(cx.listener(move |this, _, _, cx| {
                if this.marked != at {
                    this.marked = at;
                    cx.notify();
                }
            }))
            .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                this.marked = at;
                this.accept(e.modifiers().secondary(cx), window, cx)
            }))
            .child(icon(row.icon, ui.px(16.), row.color))
            .child(div().flex_none().max_w(relative(0.62)).truncate().child(text::show(row.title.as_ref())))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_ellipsis_start()
                    .text_color(ui.muted)
                    .text_size(ui.small())
                    .child(text::show(row.detail.as_ref())),
            )
            .children(keys.map(|k| key(k, ui)))
            .map(|row| div().w_full().px_2().child(row))
            .into_any_element()
    }
}

const ROW: f32 = 32.;

impl Render for Palette {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let ui = ui(cx);
        let count = self.count();
        self.marked = self.marked.min(count.saturating_sub(1));
        let busy = self.finder.as_ref().is_some_and(Finder::is_busy) || self.loading.is_some();
        let which = match self.mode {
            Mode::Go => Icon::signpost,
            Mode::Find => Icon::search,
            Mode::Commands => Icon::right,
            Mode::Tagged(_) => Icon::tag,
        };
        let status = match (&self.finder, self.mode) {
            (Some(finder), _) => {
                let (matches, all) = finder.counts();
                Some(format!("{} of {} in {}", text::count(matches), text::count(all), self.base.name()))
            }
            (None, Mode::Find) => Some("Connect to this server first".into()),
            (None, Mode::Tagged(_)) if count == 0 => {
                Some("No file has a colour or note. Give one with a right click on the file.".into())
            }
            _ => None,
        };
        // What is above and below the rows has to fit in the window as well.
        let most = (window.viewport_size().height - px(74.) - ui.px(110.)) / ui.px(ROW);
        let height = ui.px(ROW) * (count.min(11) as f32).min(most.floor().max(1.));
        let rows = {
            let ui = ui.clone();
            uniform_list(
                "found",
                count,
                cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                    range.map(|at| this.row(at, &ui, cx)).collect::<Vec<_>>()
                }),
            )
        };
        ui.floating()
            .id("palette")
            .key_context("Palette")
            .role(Role::Dialog)
            .w(ui.px(620.))
            .flex()
            .flex_col()
            .overflow_hidden()
            .on_action(cx.listener(|_, _: &Cancel, _, cx| cx.emit(Closed)))
            .on_mouse_down_out(cx.listener(|_, _, _, cx| cx.emit(Closed)))
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| {
                let m = e.keystroke.modifiers;
                match e.keystroke.key.as_str() {
                    "down" => this.step(1, cx),
                    "up" => this.step(-1, cx),
                    "n" if m.control => this.step(1, cx),
                    "p" if m.control => this.step(-1, cx),
                    "pagedown" => this.step(10, cx),
                    "pageup" => this.step(-10, cx),
                    "tab" => this.fill(cx),
                    "enter" if m.secondary(cx) => this.accept(true, window, cx),
                    _ => return,
                }
                cx.stop_propagation();
            }))
            .child(
                div()
                    .relative()
                    .flex()
                    .items_center()
                    .gap(ui.px(10.))
                    .h(ui.px(46.))
                    .px_4()
                    .text_size(ui.size * 1.15)
                    .child(icon(which, ui.px(18.), ui.accent))
                    .child(self.input.clone())
                    .when(busy, |d| {
                        d.child(div().absolute().bottom_0().left_0().w_full().h(px(2.)).child(running(
                            ui.accent,
                            "palette-busy",
                            &ui,
                        )))
                    }),
            )
            .when(count > 0, |d| {
                d.child(
                    div()
                        .border_t_1()
                        .border_color(ui.border)
                        .py_2()
                        .child(div().h(height).child(rows.track_scroll(&self.scroll).size_full())),
                )
            })
            .children(status.map(|s| {
                div()
                    .px_4()
                    .py_1p5()
                    .border_t_1()
                    .border_color(ui.border)
                    .text_size(ui.small())
                    .text_color(ui.muted)
                    .child(s)
            }))
    }
}

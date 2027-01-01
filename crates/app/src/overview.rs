//! All servers on a board without edges, and a closer look at each of them: how busy it is, what runs on it, and its
//! containers.
//!
//! Yonder only knocks by itself, to see whether a server answers. It signs in at one when the person clicks on it, and
//! looks at it only for as long as that is in sight.

use crate::icons::{Icon, icon};
use crate::menu;
use crate::pane::icon_of;
use crate::shell::Shell;
use crate::state::{change_state, off, yonder};
use crate::style::{Ui, ui};
use crate::widgets::{Look, Seen, button, running, tip, tool};
use crate::zoom;
use futures::StreamExt;
use futures::channel::mpsc::unbounded;
use gpui::{prelude::*, *};
use std::cell::Cell;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::{Duration, Instant};
use yonder_core::health::{self, Container, Containers, Health, Knock, Part, Running, Wanted};
use yonder_core::{Location, Source, text};

/// How often to knock again while the board is in sight
const AGAIN: Duration = Duration::from_secs(30);
/// How many reports a small chart holds
const KEPT: usize = 90;
const GAP: f32 = 16.;

/// The address and port of a server. None if that can't be known without signing in.
type Way = Option<(String, u16)>;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Level {
    All,
    One(Source),
    /// A container, and on which machine it is
    Container(Source, String),
}

impl Level {
    fn machine(&self) -> Option<&Source> {
        match self {
            Level::All => None,
            Level::One(source) | Level::Container(source, _) => Some(source),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Area {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

impl Area {
    fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    fn with(self, o: Self) -> Self {
        let (x, y) = (self.x.min(o.x), self.y.min(o.y));
        Self { x, y, w: (self.x + self.w).max(o.x + o.w) - x, h: (self.y + self.h).max(o.y + o.h) - y }
    }

    fn middle(self) -> [f32; 2] {
        [self.x + self.w / 2., self.y + self.h / 2.]
    }

    fn holds(self, [x, y]: [f32; 2]) -> bool {
        x >= self.x && y >= self.y && x <= self.x + self.w && y <= self.y + self.h
    }

    fn grown(self, by: f32) -> Self {
        Self { x: self.x - by, y: self.y - by, w: self.w + 2. * by, h: self.h + 2. * by }
    }
}

/// From where the board is looked at
#[derive(Clone, Copy, Debug, PartialEq)]
struct Eye {
    /// Where the board's zero is in the window
    at: Point<Pixels>,
    zoom: f32,
}

enum Pull {
    Board(Point<Pixels>, Point<Pixels>),
    /// A server on its way, where the mouse was pressed, and where the card was. It only moves once the mouse has.
    Card(Source, Point<Pixels>, [f32; 2], bool),
}

/// What is known of a server without signing in
#[derive(Clone, Copy, PartialEq)]
enum Known {
    Asking,
    Told(Knock),
}

struct Watched {
    source: Source,
    wanted: Wanted,
    health: Option<Health>,
    history: VecDeque<Moment>,
    problem: Option<SharedString>,
    /// Tells the one who reads to stop
    stop: Arc<AtomicBool>,
    _task: Task<()>,
}

impl Drop for Watched {
    fn drop(&mut self) {
        self.stop.store(true, Relaxed);
    }
}

#[derive(Clone, Copy, Default)]
struct Moment {
    cpu: f32,
    memory: f32,
    gpu: f32,
    network: f32,
}

#[derive(Clone, Copy, PartialEq)]
enum Order {
    Cpu,
    Memory,
}

pub struct Overview {
    pub focus: FocusHandle,
    pub level: Level,
    look: Option<Eye>,
    /// From where the other levels were looked at, to come back to that
    looks: HashMap<Level, Eye>,
    bounds: Rc<Cell<Bounds<Pixels>>>,
    room: Size<Pixels>,
    known: HashMap<Source, Known>,
    ways: HashMap<Source, Way>,
    watched: Option<Watched>,
    pull: Option<Pull>,
    marked: Option<Source>,
    order: Order,
    /// How far down the containers of a server begin
    low: Cell<f32>,
    /// Since when this level is shown, and from where it grows
    came: (Instant, Point<Pixels>),
    awake: bool,
    _knocking: Task<()>,
    _front: Subscription,
}

/// One server, container or storage on the board
#[derive(Clone)]
struct Card {
    place: Location,
    about: String,
    area: Area,
}

struct Frame {
    name: SharedString,
    /// The group of servers that it stands for. What is in none stands with its own kind.
    group: Option<String>,
    area: Area,
}

#[derive(Default)]
struct Board {
    here: Area,
    frames: Vec<Frame>,
    cards: Vec<Card>,
}

const CARD: (f32, f32) = (212., 84.);

/// The name of a group, whether the person made it, and what is in it
type Group = (String, bool, Vec<(Location, String)>);

/// Lays out groups: cards side by side in each, and the groups in rows below this computer. `moved` is where the person
/// put some of the cards, and `held` the one on its way, with the place that it came from.
fn lay_out(groups: Vec<Group>, moved: &BTreeMap<String, [f32; 2]>, held: Option<(&Source, [f32; 2])>) -> Board {
    const WIDEST: f32 = 1240.;
    let mut board = Board::default();
    let (mut x, mut y, mut high) = (0f32, 0f32, 0f32);
    for (name, made, members) in groups {
        let columns = match members.len() {
            0..=2 => members.len().max(1),
            3..=6 => 2,
            7..=12 => 3,
            _ => 5,
        };
        let rows = members.len().div_ceil(columns).max(1);
        let (w, h) = (columns as f32 * (CARD.0 + GAP) + GAP, rows as f32 * (CARD.1 + GAP) + GAP + 26.);
        if x > 0. && x + w > WIDEST {
            (x, y, high) = (0., y + high + 44., 0.);
        }
        let mut frame: Option<Area> = None;
        for (n, (place, about)) in members.into_iter().enumerate() {
            let usual = [
                x + GAP + (n % columns) as f32 * (CARD.0 + GAP),
                y + 26. + GAP + (n / columns) as f32 * (CARD.1 + GAP),
            ];
            let [cx, cy] = moved.get(&key(&place.source)).copied().unwrap_or(usual);
            let area = Area::new(cx, cy, CARD.0, CARD.1);
            // A card on its way doesn't pull its group along.
            let held = held.filter(|h| *h.0 == place.source).map(|h| Area { x: h.1[0], y: h.1[1], ..area });
            let stands = held.unwrap_or(area);
            frame = Some(frame.map_or(stands, |f| f.with(stands)));
            board.cards.push(Card { place, about, area });
        }
        let frame = frame.map_or(Area::new(x, y, w, h), |f| {
            let f = f.grown(GAP);
            Area { y: f.y - 26., h: f.h + 26., ..f }
        });
        board.frames.push(Frame { group: made.then(|| name.clone()), name: name.into(), area: frame });
        (x, high) = (x + w + 32., high.max(h));
    }
    let whole = board.frames.iter().map(|f| f.area).reduce(Area::with).unwrap_or_default();
    board.here = Area::new(whole.x + whole.w / 2. - CARD.0 / 2., whole.y - CARD.1 - 90., CARD.0, CARD.1);
    board
}

fn key(source: &Source) -> String {
    Location::new(source.with_root(false), "/").to_string()
}

/// Everything on the board grows with this.
struct Pen<'a> {
    zoom: f32,
    /// The zoom at which text has its usual size
    usual: f32,
    ui: &'a Rc<Ui>,
}

impl Pen<'_> {
    fn px(&self, length: f32) -> Pixels {
        px(length * self.zoom)
    }

    fn text(&self) -> Pixels {
        self.ui.size * (self.zoom / self.usual)
    }

    fn small(&self) -> Pixels {
        self.text() * 0.86
    }

    /// A box with what belongs together
    fn sheet(&self) -> Div {
        div()
            .flex()
            .flex_col()
            .size_full()
            .overflow_hidden()
            .rounded(self.ui.outer() * self.zoom)
            .border_1()
            .border_color(self.ui.border)
            .bg(self.ui.raised)
            .text_size(self.text())
            .p(self.px(12.))
    }

    fn title(&self, name: impl Into<SharedString>) -> Div {
        div().text_size(self.small()).font_weight(FontWeight::SEMIBOLD).text_color(self.ui.muted).child(name.into())
    }

    fn note(&self, text: impl Into<SharedString>) -> Div {
        div().text_size(self.small()).text_color(self.ui.muted).child(text.into())
    }

    /// How full something is. Nearly full is said in words as well, not only in colour.
    fn meter(&self, share: f32) -> Div {
        let (color, _) = self.alarm(share);
        div()
            .w_full()
            .h(self.px(6.))
            .rounded_full()
            .overflow_hidden()
            .bg(color.opacity(0.2))
            .child(div().h_full().w(relative(share.clamp(0., 1.))).rounded_full().bg(color))
    }

    fn alarm(&self, share: f32) -> (Hsla, Option<&'static str>) {
        match share {
            s if s >= 0.95 => (self.ui.danger, Some("Almost all of it")),
            s if s >= 0.85 => (self.ui.warning, Some("Much of it")),
            _ => (self.ui.accent, None),
        }
    }

    /// A number with its name, and how it was in the last minutes
    fn tile(&self, name: &str, value: String, under: String, share: Option<f32>, line: Option<Vec<f32>>) -> Div {
        let alarm = share.and_then(|s| {
            let (color, words) = self.alarm(s);
            words.map(|w| {
                div()
                    .flex()
                    .items_center()
                    .gap(self.px(4.))
                    .text_size(self.small())
                    .text_color(color)
                    .child(icon(Icon::warning, self.px(13.), color))
                    .child(w)
            })
        });
        self.sheet()
            .gap(self.px(3.))
            .child(div().flex().justify_between().child(self.title(name.to_string())).children(alarm))
            .child(div().text_size(self.text() * 1.55).font_weight(FontWeight::MEDIUM).truncate().child(value))
            .child(self.note(under).truncate())
            .child(div().flex_1().min_h_0().children(line.map(|l| self.curve(l))))
            .children(share.map(|s| self.meter(s)))
    }

    /// The last minutes as a line, with the newest at the right edge. `values` go from 0 to 1.
    fn curve(&self, values: Vec<f32>) -> impl IntoElement + use<> {
        let (color, thick) = (self.ui.accent, px((1.6 * self.zoom).max(1.)));
        let draw = move |b: Bounds<Pixels>, _: (), window: &mut Window, _: &mut App| {
            if values.len() < 2 || b.size.height < px(6.) {
                return;
            }
            let step = b.size.width / (KEPT - 1) as f32;
            let first = b.right() - step * (values.len() - 1) as f32;
            let high = b.size.height - px(4.);
            let at =
                |(n, v): (usize, &f32)| point(first + step * n as f32, b.bottom() - px(2.) - high * v.clamp(0., 1.));
            let points: Vec<Point<Pixels>> = values.iter().enumerate().map(at).collect();
            let mut area = PathBuilder::fill();
            area.move_to(point(points[0].x, b.bottom()));
            points.iter().for_each(|p| area.line_to(*p));
            area.line_to(point(b.right(), b.bottom()));
            area.close();
            let mut line = PathBuilder::stroke(thick);
            line.move_to(points[0]);
            points[1..].iter().for_each(|p| line.line_to(*p));
            if let Ok(path) = area.build() {
                window.paint_path(path, color.opacity(0.12));
            }
            if let Ok(path) = line.build() {
                window.paint_path(path, color);
            }
        };
        canvas(|_, _, _| {}, draw).size_full()
    }

    /// A button that grows with the board
    fn button(&self, id: impl Into<ElementId>, which: Icon, name: impl Into<SharedString>) -> Stateful<Div> {
        let name = name.into();
        div()
            .id(id)
            .role(Role::Button)
            .aria_label(name.clone())
            .flex()
            .items_center()
            .gap(self.px(7.))
            .px(self.px(9.))
            .h(self.px(26.))
            .rounded(self.ui.inner() * self.zoom)
            .bg(self.ui.muted.opacity(0.14))
            .hover(|d| d.bg(self.ui.hover))
            .active(|d| d.opacity(0.75))
            .child(icon(which, self.px(14.), self.ui.muted))
            .child(div().truncate().child(name))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
    }
}

fn percent(share: f32) -> String {
    format!("{:.0} %", share * 100.)
}

fn of(part: Part) -> String {
    format!("{} of {}", text::size(part.used), text::size(part.total))
}

fn since(seconds: u64) -> String {
    let (days, hours, minutes) = (seconds / 86_400, seconds / 3600 % 24, seconds / 60 % 60);
    match (days, hours) {
        (0, 0) => format!("{minutes} min"),
        (0, h) => format!("{h} h {minutes} min"),
        (1, h) => format!("1 day {h} h"),
        (d, _) => format!("{d} days"),
    }
}

impl Overview {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let knocking = cx.spawn(async move |this, cx| {
            loop {
                let Ok(all) = this.update(cx, |this: &mut Self, cx| this.unasked(cx)) else { break };
                let asked: Vec<_> = all
                    .into_iter()
                    .map(|(source, way)| {
                        let this = this.clone();
                        let mut cx = cx.clone();
                        async move {
                            let Ok(work) = this.update(&mut cx, |this, cx| this.ask(source.clone(), way, cx)) else {
                                return;
                            };
                            let (way, told) = work.await;
                            let _ = this.update(&mut cx, |this, cx| {
                                this.ways.insert(source.clone(), way);
                                this.known.insert(source, Known::Told(told));
                                cx.notify();
                            });
                        }
                    })
                    .collect();
                // A few at a time, so that a hundred servers don't keep this computer busy.
                futures::stream::iter(asked).buffer_unordered(8).collect::<Vec<()>>().await;
                cx.background_executor().timer(AGAIN).await;
            }
        });
        let front = cx.observe_window_activation(window, |this, window, cx| this.wake(window.is_window_active(), cx));
        Self {
            focus: cx.focus_handle(),
            level: Level::All,
            look: None,
            looks: HashMap::new(),
            bounds: Rc::default(),
            room: Size::default(),
            known: HashMap::new(),
            ways: HashMap::new(),
            watched: None,
            pull: None,
            marked: None,
            order: Order::Cpu,
            low: Cell::new(0.),
            came: (Instant::now(), Point::default()),
            awake: true,
            _knocking: knocking,
            _front: front,
        }
    }

    /// While another program is in front, Yonder doesn't knock, and doesn't keep this computer busy with looking at itself.
    /// A server goes on telling, because it may be in sight on another screen.
    fn wake(&mut self, awake: bool, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.awake, awake) == awake {
            return;
        }
        match (awake, &mut self.watched) {
            (false, Some(watched)) if watched.source == Source::LOCAL => watched.stop.store(true, Relaxed),
            (true, Some(watched)) if watched.source == Source::LOCAL => self.follow(true, cx),
            _ => {}
        }
        cx.notify();
    }

    // ---- Knocking

    /// The servers to knock at now
    fn unasked(&self, cx: &App) -> Vec<(Source, Option<Way>)> {
        if !self.awake || self.level != Level::All {
            return Vec::new();
        }
        let y = yonder(cx);
        let sources = y.far().into_iter().map(|f| f.place.source);
        let sources = sources.filter(|s| !matches!(s, Source::Docker { .. }) && !y.hub.is_open(s));
        // In the walk through the window, nobody is contacted but the test server, which has a configuration of its own.
        let testing = cfg!(feature = "tour");
        let sources = sources.filter(|s| !testing || (y.settings.ssh.config.is_some() && !s.is_storage()));
        let settings = &y.settings.servers;
        let sources: Vec<Source> = sources.filter(|s| !settings.is_off(s) && !settings.is_hidden(s)).collect();
        sources.into_iter().map(|s| (s.clone(), self.ways.get(&s).cloned())).collect()
    }

    fn ask(&mut self, source: Source, way: Option<Way>, cx: &mut Context<Self>) -> blocking::Task<(Way, Knock)> {
        self.known.entry(source.clone()).or_insert(Known::Asking);
        cx.notify();
        let hub = yonder(cx).hub.clone();
        let storage = yonder(cx).settings.storage.iter().find(|s| Source::s3(&s.name) == source).cloned();
        off(move || {
            let way = way.unwrap_or_else(|| match (&storage, source.host()) {
                (Some(storage), _) => yonder_core::s3::address_of(storage),
                (_, Some(host)) => health::way_to(&hub, host).ok().flatten(),
                _ => None,
            });
            let told = way.as_ref().map_or(Knock::Behind, |(a, port)| health::knock(a, *port, storage.is_none()));
            (way, told)
        })
    }

    // ---- Going in and out

    pub fn enter(&mut self, level: Level, from: Point<Pixels>, cx: &mut Context<Self>) {
        if let Some(look) = self.look.take() {
            self.looks.insert(self.level.clone(), look);
        }
        self.look = self.looks.get(&level).copied().filter(|_| level == Level::All);
        (self.level, self.came) = (level, (Instant::now(), from));
        self.follow(false, cx);
        cx.notify();
    }

    /// One level up. False if this is the first one.
    pub fn back(&mut self, cx: &mut Context<Self>) -> bool {
        let level = match &self.level {
            Level::All => return false,
            Level::Container(source, _) if *source != Source::LOCAL || self.came_from_here() => {
                Level::One(source.clone())
            }
            _ => Level::All,
        };
        let middle = self.middle();
        self.enter(level, middle, cx);
        true
    }

    /// Whether this computer itself was looked at before one of its containers was
    fn came_from_here(&self) -> bool {
        self.looks.contains_key(&Level::One(Source::LOCAL))
    }

    fn middle(&self) -> Point<Pixels> {
        point(self.room.width / 2., self.room.height / 2.)
    }

    /// A click on a card, or Enter
    fn open(&mut self, place: &Location, from: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let source = &place.source;
        if yonder(cx).settings.servers.is_off(source) {
            return crate::servers::offer_to_turn_on(place, cx);
        }
        let level = match source {
            Source::Docker { name, .. } => Level::Container(Source::LOCAL, name.to_string()),
            // It has files, but no processor to look at.
            Source::S3 { .. } => {
                let place = place.clone();
                return window.defer(cx, move |window, cx| Shell::go(place, false, window, cx));
            }
            _ => Level::One(source.clone()),
        };
        self.looks.remove(&Level::One(Source::LOCAL));
        self.enter(level, from, cx);
    }

    /// Looks at the server of this level, and at no other one.
    fn follow(&mut self, again: bool, cx: &mut Context<Self>) {
        let Some(source) = self.level.machine().cloned() else {
            self.watched = None;
            return;
        };
        let docker = yonder(cx).settings.docker.enabled;
        let wanted = Wanted {
            // Containers of this computer are only looked at if the person wants that.
            containers: source != Source::LOCAL || docker,
            use_of_containers: matches!(self.level, Level::Container(..)),
        };
        let same = self.watched.as_ref().is_some_and(|w| w.source == source);
        if same && !again && self.watched.as_ref().is_some_and(|w| w.wanted == wanted && w.problem.is_none()) {
            return;
        }
        let old = self.watched.take().filter(|_| same);
        let (health, history) =
            old.map_or((None, VecDeque::new()), |mut o| (o.health.take(), std::mem::take(&mut o.history)));
        let stop = Arc::new(AtomicBool::new(false));
        let (sender, mut reports) = unbounded();
        let (hub, place, ended) = (yonder(cx).hub.clone(), source.clone(), stop.clone());
        off(move || {
            let tell = |report: std::io::Result<Health>| _ = sender.unbounded_send(report);
            let mut watching = match health::watch(&hub, &place, wanted) {
                Ok(watching) => watching,
                Err(e) => return tell(Err(e)),
            };
            while !ended.load(Relaxed) {
                match watching.report() {
                    Ok(health) => tell(Ok(health)),
                    Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => {
                        let why = watching.why().map(|said| yonder_core::ssh::explain_words(&said, &place));
                        return tell(Err(why.map_or(e, std::io::Error::other)));
                    }
                    Err(e) => return tell(Err(e)),
                }
            }
        })
        .detach();
        let task = cx.spawn(async move |this, cx| {
            while let Some(report) = reports.next().await {
                if this.update(cx, |this, cx| this.told(report, cx)).is_err() {
                    break;
                }
            }
        });
        self.watched = Some(Watched { source, wanted, health, history, problem: None, stop, _task: task });
    }

    fn told(&mut self, report: std::io::Result<Health>, cx: &mut Context<Self>) {
        let Some(watched) = &mut self.watched else { return };
        match report {
            Ok(health) => {
                let network = health.network.map_or(0, |(i, o)| i + o) as f32;
                let gpu = health.gpus.iter().filter_map(|g| g.busy).fold(0., f32::max);
                let memory = health.memory.map_or(0., Part::share);
                watched.history.push_back(Moment { cpu: health.cpu.unwrap_or(0.), memory, gpu, network });
                if watched.history.len() > KEPT {
                    watched.history.pop_front();
                }
                (watched.health, watched.problem) = (Some(health), None);
            }
            Err(e) => watched.problem = Some(crate::folder::plain(&e).into()),
        }
        cx.notify();
    }

    /// For the tour, which has no servers to ask
    #[cfg(feature = "tour")]
    pub fn pretend(&mut self, source: Source, health: Health, known: Vec<(Source, Knock)>, cx: &mut Context<Self>) {
        self._knocking = Task::ready(());
        self.known = known.into_iter().map(|(s, k)| (s, Known::Told(k))).collect();
        let stop = Arc::new(AtomicBool::new(false));
        let history = (0..KEPT)
            .map(|n| {
                let wave = (n as f32 / 7.).sin() * 0.5 + 0.5;
                let cpu = 0.18 + wave * 0.25 + if n % 23 > 19 { 0.3 } else { 0. };
                Moment { cpu, memory: 0.5 + n as f32 / 900., gpu: 0.2 + wave * 0.4, network: 3e5 + wave * 2e6 }
            })
            .collect();
        let wanted = Wanted { containers: true, use_of_containers: false };
        let problem = None;
        self.watched =
            Some(Watched { source, wanted, health: Some(health), history, problem, stop, _task: Task::ready(()) });
        cx.notify();
    }

    /// Shows a level without signing in.
    #[cfg(feature = "tour")]
    pub fn show_made_up(&mut self, level: Level, cx: &mut Context<Self>) {
        (self.level, self.look, self.watched) = (level, None, None);
        cx.notify();
    }

    /// What its card says about a server
    #[cfg(feature = "tour")]
    pub fn says(&self, host: &str, cx: &App) -> String {
        self.status(&Source::ssh(host), &ui(cx), cx).2
    }

    #[cfg(feature = "tour")]
    pub fn health(&self) -> Option<&Health> {
        self.watched.as_ref()?.health.as_ref()
    }

    // ---- The board

    fn board(&self, cx: &App) -> Board {
        let y = yonder(cx);
        let all = y.far();
        let sources: Vec<Source> = all.iter().map(|f| f.place.source.clone()).collect();
        let arranged = y.settings.servers.arrange(&sources);
        let find = |source: &Source| {
            all.iter().find(|f| f.place.source == *source).map(|f| (f.place.clone(), f.about.clone()))
        };
        let gather = |members: &[Source]| members.iter().filter_map(find).collect::<Vec<_>>();
        let mut groups: Vec<Group> =
            arranged.groups.iter().map(|(name, members)| (name.clone(), true, gather(members))).collect();
        groups.retain(|g| !g.2.is_empty());
        // What is in no group stands with its own kind.
        let kind = |source: &Source| match source {
            Source::Docker { .. } => "Containers here",
            Source::S3 { .. } => "Storage",
            _ => "Servers",
        };
        for name in ["Servers", "Containers here", "Storage"] {
            let members: Vec<Source> = arranged.rest.iter().filter(|s| kind(s) == name).cloned().collect();
            let shown = if name == "Servers" && !groups.is_empty() { "Other servers" } else { name };
            if !members.is_empty() {
                groups.push((shown.into(), false, gather(&members)));
            }
        }
        let held = match &self.pull {
            Some(Pull::Card(source, _, was, true)) => Some((source, *was)),
            _ => None,
        };
        lay_out(groups, &y.state.overview, held)
    }

    /// Shows all of it, but not larger than usual.
    fn fit(&self, whole: Area, ui: &Ui) -> Eye {
        let usual = f32::from(ui.px(100.)) / 100.;
        let (w, h) = (f32::from(self.room.width), f32::from(self.room.height));
        let zoom = match self.level {
            Level::All => ((w - 60.) / whole.w).min((h - 60.) / whole.h).clamp(0.45 * usual, 1.1 * usual),
            _ => ((w - 40.) / whole.w).clamp(0.72 * usual, usual),
        };
        let x = (w - whole.w * zoom) / 2. - whole.x * zoom;
        let y = match self.level {
            Level::All => ((h - whole.h * zoom) / 2.).max(20.) - whole.y * zoom,
            _ => 20. - whole.y * zoom,
        };
        Eye { at: point(px(x.max(20. - whole.x * zoom)), px(y)), zoom }
    }

    fn resize(&mut self, by: f32, at: Option<Point<Pixels>>, cx: &mut Context<Self>) {
        let at = at.unwrap_or_else(|| self.middle());
        if by == 0. {
            self.look = None;
        } else if let Some(look) = &mut self.look {
            let before = look.zoom;
            look.zoom = (look.zoom * by).clamp(0.2, 4.);
            look.at = zoom::keep(look.at, at, look.zoom / before);
        }
        cx.notify();
    }

    /// From the window to the board
    fn place_of(&self, at: Point<Pixels>) -> [f32; 2] {
        let look = self.look.unwrap_or(Eye { at: Point::default(), zoom: 1. });
        let at = at - self.bounds.get().origin - look.at;
        [f32::from(at.x) / look.zoom, f32::from(at.y) / look.zoom]
    }

    fn moved(&mut self, e: &MouseMoveEvent, cx: &mut Context<Self>) {
        if e.pressed_button != Some(MouseButton::Left) {
            self.pull = None;
            return;
        }
        let Some(zoom) = self.look.map(|l| l.zoom) else { return };
        match &mut self.pull {
            Some(Pull::Board(from, was)) => {
                if let Some(look) = &mut self.look {
                    look.at = *was + (e.position - *from);
                }
                cx.notify();
            }
            Some(Pull::Card(source, from, was, goes)) => {
                let by = e.position - *from;
                if !*goes && f32::from(by.x).hypot(f32::from(by.y)) < 5. {
                    return;
                }
                *goes = true;
                let at = [was[0] + f32::from(by.x) / zoom, was[1] + f32::from(by.y) / zoom];
                let name = key(source);
                change_state(|s| _ = s.overview.insert(name, at), cx);
                cx.notify();
            }
            None => {}
        }
    }

    /// The frame of another group that a card on its way is over
    fn over<'a>(&self, board: &'a Board, source: &Source, at: [f32; 2], cx: &App) -> Option<&'a Frame> {
        let now = yonder(cx).settings.servers.group_of(source);
        board.frames.iter().rev().find(|f| f.area.holds(at)).filter(|f| f.group.as_deref() != now)
    }

    fn let_go(&mut self, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let board = self.board(cx);
        let Some(Pull::Card(source, _, _, moved)) = self.pull.take() else { return };
        cx.notify();
        if !moved {
            let Some(card) = board.cards.iter().find(|c| c.place.source == source) else { return };
            return self.open(&card.place, at - self.bounds.get().origin, window, cx);
        }
        // Dropped onto another group, it belongs to that one from now on, and gets its place there.
        let at = self.place_of(at);
        let Some(group) = self.over(&board, &source, at, cx).map(|f| f.group.clone()) else { return };
        let mut others = board.cards.iter().filter(|c| c.place.source != source);
        let before = others.find(|c| c.area.holds(at)).map(|c| &c.place.source);
        change_state(|s| _ = s.overview.remove(&key(&source)), cx);
        crate::servers::put(&source, group.as_deref(), before, cx);
    }

    /// Marks the next card in a direction.
    fn step(&mut self, by: [f32; 2], cx: &mut Context<Self>) {
        let board = self.board(cx);
        let now = self.marked.as_ref().and_then(|m| board.cards.iter().find(|c| c.place.source == *m));
        let Some(now) = now else {
            self.marked = board.cards.first().map(|c| c.place.source.clone());
            return cx.notify();
        };
        let from = now.area.middle();
        let far = |c: &Card| {
            let to = c.area.middle();
            let (x, y) = (to[0] - from[0], to[1] - from[1]);
            let (along, aside) = (x * by[0] + y * by[1], (x * by[1] - y * by[0]).abs());
            (along > 1.).then_some(along + aside * 2.)
        };
        let next = board.cards.iter().filter_map(|c| Some((far(c)?, c))).min_by(|a, b| a.0.total_cmp(&b.0));
        if let Some((_, card)) = next {
            self.marked = Some(card.place.source.clone());
        }
        cx.notify();
    }

    fn key(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if e.keystroke.modifiers.modified() && !e.keystroke.modifiers.shift {
            return;
        }
        match e.keystroke.key.as_str() {
            "left" => self.step([-1., 0.], cx),
            "right" => self.step([1., 0.], cx),
            "up" => self.step([0., -1.], cx),
            "down" => self.step([0., 1.], cx),
            "enter" if self.level == Level::All => {
                let board = self.board(cx);
                let card = board.cards.iter().find(|c| Some(&c.place.source) == self.marked.as_ref());
                let Some(place) = card.map(|c| c.place.clone()) else { return };
                self.open(&place, self.middle(), window, cx);
            }
            "backspace" => _ = self.back(cx),
            "0" => self.resize(0., None, cx),
            "=" | "+" => self.resize(1.25, None, cx),
            "-" => self.resize(0.8, None, cx),
            _ => return,
        }
        cx.stop_propagation();
    }

    // ---- Drawing

    /// What is known about a server, in a colour, with a sign and in words
    fn status(&self, source: &Source, ui: &Ui, cx: &App) -> (Hsla, Icon, String) {
        let y = yonder(cx);
        if y.settings.servers.is_off(source) {
            return (ui.muted, Icon::power, "Turned off".into());
        }
        let watched = self.watched.as_ref().is_some_and(|w| w.source == *source && w.health.is_some());
        if y.hub.is_open(source) || watched {
            return (ui.success, Icon::check, "Connected".into());
        }
        if matches!(source, Source::Docker { .. }) {
            return (ui.success, Icon::play, "Running".into());
        }
        match self.known.get(source) {
            Some(Known::Told(Knock::Answers(time))) => {
                (ui.success, Icon::right, format!("Answers in {} ms", time.as_millis().max(1)))
            }
            Some(Known::Told(Knock::Silent)) => (ui.danger, Icon::warning, "No answer".into()),
            Some(Known::Told(Knock::Behind)) => (ui.muted, Icon::info, "Behind another server".into()),
            _ => (ui.muted, Icon::clock, "Knocking…".into()),
        }
    }

    fn card(&self, card: &Card, pen: &Pen, cx: &mut Context<Self>) -> AnyElement {
        let (ui, source) = (pen.ui, card.place.source.clone());
        let (color, sign, words) = self.status(&source, ui, cx);
        let off = yonder(cx).settings.servers.is_off(&source);
        let on = self.marked.as_ref() == Some(&source);
        let connected = yonder(cx).hub.is_open(&source);
        let (pressed, at) = (source.clone(), [card.area.x, card.area.y]);
        let (menu_place, enter) = (card.place.clone(), source.clone());
        pen.sheet()
            .id(SharedString::from(format!("card-{}", key(&source))))
            .seen(&format!("card-{}", source.label()))
            .role(Role::Button)
            .aria_label(format!("{}: {words}", source.label()))
            .justify_between()
            .cursor_pointer()
            .when(off, |d| d.opacity(0.6))
            .when(connected, |d| d.border_color(ui.success.opacity(0.7)))
            .when(on, |d| d.border_color(ui.accent).shadow_md())
            .hover(|d| d.border_color(ui.accent))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(pen.px(8.))
                    .child(icon(icon_of(&source), pen.px(17.), if connected { ui.remote } else { ui.muted }))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(div().truncate().font_weight(FontWeight::SEMIBOLD).child(source.label()))
                            .when(card.about != source.label(), |d| d.child(pen.note(card.about.clone()).truncate())),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(pen.px(5.))
                    .text_size(pen.small())
                    .child(icon(sign, pen.px(13.), color))
                    .child(words),
            )
            .on_hover(cx.listener(move |this, over: &bool, _, cx| {
                if *over && this.pull.is_none() {
                    this.marked = Some(enter.clone());
                    cx.notify();
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    this.pull = Some(Pull::Card(pressed.clone(), e.position, at, false));
                }),
            )
            .on_mouse_down(MouseButton::Right, move |e, window, cx| {
                cx.stop_propagation();
                menu::open(e.position, crate::servers::menu_of(&menu_place, e.position, cx), window, cx);
            })
            .into_any_element()
    }

    /// This computer, which everything else is seen from
    fn here(&self, pen: &Pen, cx: &mut Context<Self>) -> AnyElement {
        let ui = pen.ui;
        pen.sheet()
            .id("card-here")
            .seen("card-here")
            .role(Role::Button)
            .aria_label("This computer")
            .cursor_pointer()
            .justify_center()
            .border_color(ui.accent.opacity(0.6))
            .hover(|d| d.border_color(ui.accent))
            .child(
                div().flex().items_center().gap(pen.px(8.)).child(icon(Icon::desktop, pen.px(19.), ui.accent)).child(
                    div()
                        .child(div().font_weight(FontWeight::SEMIBOLD).child("This computer"))
                        .child(pen.note("See how busy it is")),
                ),
            )
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(|this, e: &ClickEvent, window, cx| {
                let from = e.position() - this.bounds.get().origin;
                this.open(&Location::local("/"), from, window, cx)
            }))
            .into_any_element()
    }

    /// The boxes for one server, each with its place
    fn closer(
        &self,
        source: &Source,
        pen: &Pen,
        wide: f32,
        cx: &mut Context<Self>,
    ) -> (Vec<(Area, AnyElement)>, Vec<Area>) {
        let ui = pen.ui;
        let Some(watched) = &self.watched else { return Default::default() };
        let mut out: Vec<(Area, AnyElement)> = Vec::new();
        let health = watched.health.clone().unwrap_or_default();
        let told = watched.health.is_some();
        const SIDE: f32 = 264.;
        const TILE: (f32, f32) = (236., 128.);
        // ── The server itself
        let fact = |name: &str, value: String| {
            div()
                .flex()
                .justify_between()
                .gap(pen.px(10.))
                .child(pen.note(name.to_string()).flex_none())
                .child(div().min_w_0().truncate().text_size(pen.small()).child(value))
        };
        let (color, sign, words) = match (&watched.problem, told) {
            (Some(_), _) => (ui.danger, Icon::warning, "It can't be looked at".to_string()),
            (None, false) if *source == Source::LOCAL => (ui.muted, Icon::clock, "Looking…".into()),
            (None, false) => (ui.muted, Icon::clock, "Signing in…".into()),
            _ if *source != Source::LOCAL => (ui.success, Icon::check, "Connected".into()),
            _ if !self.awake => (ui.muted, Icon::pause, "Paused while Yonder is in the background".into()),
            _ => (ui.success, Icon::check, "Right here".into()),
        };
        let mut facts = Vec::new();
        if told {
            let told = [("System", &health.system), ("Kernel", &health.kernel), ("Processor", &health.chip)];
            facts.extend(told.into_iter().filter(|t| !t.1.is_empty()).map(|t| fact(t.0, t.1.clone())));
            facts.push(fact("Cores", health.cores.to_string()));
            facts.extend(health.up.map(|up| fact("Running for", since(up))));
            facts.extend(health.load.map(|l| fact("Load", format!("{:.2}  {:.2}  {:.2}", l[0], l[1], l[2]))));
            facts.extend(health.files.map(|f| fact("Open files", text::count(f.used as usize))));
            let names: HashSet<&str> = health.people.iter().map(|p| p.0.as_str()).collect();
            if !names.is_empty() {
                let mut names: Vec<&str> = names.into_iter().collect();
                names.sort();
                facts.push(fact("Signed in", names.join(", ")));
            }
        }
        let files = if *source == Source::LOCAL { Location::local("/") } else { Location::new(source.clone(), "~") };
        let terminal = files.clone();
        let mut acts = vec![
            pen.button("go-files", Icon::folder, "Open its files")
                .on_click(move |_, window, cx| {
                    let place = files.clone();
                    window.defer(cx, move |window, cx| Shell::go(place, false, window, cx));
                })
                .into_any_element(),
            pen.button("go-terminal", Icon::terminal, "Open a terminal")
                .on_click(move |_, _, cx| crate::system::terminal(&terminal, cx))
                .into_any_element(),
        ];
        if let Containers::All(all) = &health.containers
            && !all.is_empty()
        {
            let on = all.iter().filter(|c| c.running == Running::Yes).count();
            let show = cx.listener(|this, _, _, cx| {
                if let Some(look) = &mut this.look {
                    look.at.y = px(16. - this.low.get() * look.zoom);
                }
                cx.notify();
            });
            let name = format!("Containers: {on} of {} running", all.len());
            acts.insert(
                0,
                pen.button("go-containers", Icon::container, name)
                    .seen("go-containers")
                    .on_click(show)
                    .into_any_element(),
            );
        }
        if watched.problem.is_some() {
            let again = cx.listener(|this, _, _, cx| {
                this.follow(true, cx);
                cx.notify();
            });
            acts.insert(0, pen.button("try-again", Icon::undo, "Try again").on_click(again).into_any_element());
        }
        let about = yonder(cx).far().into_iter().find(|f| f.place.source == *source).map(|f| f.about);
        let about = about.filter(|a| *a != source.label());
        let node = pen
            .sheet()
            .seen("node")
            .gap(pen.px(5.))
            .border_color(color.opacity(0.6))
            .child(
                div().flex().items_center().gap(pen.px(8.)).child(icon(icon_of(source), pen.px(20.), ui.remote)).child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(
                            div()
                                .truncate()
                                .text_size(pen.text() * 1.15)
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(source.label()),
                        )
                        .children(about.map(|a| pen.note(a).truncate())),
                ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(pen.px(5.))
                    .text_size(pen.small())
                    .child(icon(sign, pen.px(13.), color))
                    .child(words),
            )
            .children(watched.problem.clone().map(|p| pen.note(p)))
            .children(facts)
            .child(div().flex_1())
            .child(div().flex().flex_col().gap(pen.px(5.)).children(acts));
        let high = if told { 372. } else { 210. };
        out.push((Area::new(0., 0., SIDE, high), node.into_any_element()));
        if !told {
            return (out, Vec::new());
        }
        // ── Numbers
        let line = |of: fn(&Moment) -> f32| Some(watched.history.iter().map(of).collect::<Vec<f32>>());
        let mut tiles: Vec<Div> = Vec::new();
        if let Some(cpu) = health.cpu {
            let under = match health.cores {
                1 => "1 core".to_string(),
                n => format!("{n} cores, {} processes", text::count(health.process_count)),
            };
            tiles.push(pen.tile("Processor", percent(cpu), under, Some(cpu), line(|m| m.cpu)));
        }
        if let Some(memory) = health.memory {
            let under = match health.swap {
                Some(swap) if swap.used > 0 => format!("{} swapped out", text::size(swap.used)),
                _ => percent(memory.share()),
            };
            tiles.push(pen.tile("Memory", of(memory), under, Some(memory.share()), line(|m| m.memory)));
        }
        for gpu in &health.gpus {
            let value = gpu.busy.map_or("There".into(), percent);
            let mut under = vec![gpu.name.clone()];
            under.extend(gpu.memory.map(of));
            under.extend(gpu.heat.map(|h| format!("{h:.0} °C")));
            tiles.push(pen.tile("Graphics", value, under.join(", "), gpu.busy, line(|m| m.gpu)));
        }
        if let Some((come, go)) = health.network {
            let most = watched.history.iter().map(|m| m.network).fold(1e5, f32::max);
            let line = watched.history.iter().map(|m| m.network / most).collect();
            let under = format!("{}/s out", text::size(go));
            tiles.push(pen.tile("Network", format!("{}/s in", text::size(come)), under, None, Some(line)));
        }
        let left = SIDE + 48.;
        let whole = wide - left;
        let across = ((whole + GAP) / (TILE.0 + GAP)).floor().clamp(2., 5.) as usize;
        let tile_wide = (whole + GAP) / across as f32 - GAP;
        let (mut y, count) = (0., tiles.len());
        for (n, tile) in tiles.into_iter().enumerate() {
            let (column, row) = (n % across, n / across);
            let at = (left + column as f32 * (tile_wide + GAP), row as f32 * (TILE.1 + GAP));
            out.push((Area::new(at.0, at.1, tile_wide, TILE.1), tile.into_any_element()));
        }
        y += count.div_ceil(across) as f32 * (TILE.1 + GAP);
        // Disks and processes side by side, if there is room for both
        let beside = whole >= 700.;
        let half = if beside { (whole - GAP) * 0.42 } else { whole };
        let mut targets = vec![Area::new(left, 0., whole, y - GAP)];
        // ── Disks
        let shown = health.disks.iter().take(6);
        let traffic = health.traffic.map(|(r, w)| format!("{}/s read, {}/s written", text::size(r), text::size(w)));
        let disks: Vec<Div> = shown
            .map(|disk| {
                let share = disk.space.share();
                let (color, words) = pen.alarm(share);
                div()
                    .flex()
                    .flex_col()
                    .gap(pen.px(4.))
                    .child(
                        div()
                            .flex()
                            .justify_between()
                            .gap(pen.px(8.))
                            .child(div().min_w_0().truncate().child(disk.at.clone()))
                            .child(
                                div()
                                    .flex()
                                    .flex_none()
                                    .items_center()
                                    .gap(pen.px(4.))
                                    .children(words.map(|_| icon(Icon::warning, pen.px(13.), color)))
                                    .child(pen.note(of(disk.space))),
                            ),
                    )
                    .child(pen.meter(share))
            })
            .collect();
        let disks_high = 44. + disks.len() as f32 * 36. + if traffic.is_some() { 20. } else { 0. };
        let sheet = pen
            .sheet()
            .gap(pen.px(9.))
            .child(pen.title("Disks"))
            .children(disks)
            .children(traffic.map(|t| pen.note(t)));
        out.push((Area::new(left, y, half, disks_high), sheet.into_any_element()));
        // ── Processes
        let (list, list_high) = self.processes(&health, pen, cx);
        targets.push(Area::new(left, y, whole, disks_high));
        let low = if beside {
            out.push((Area::new(left + half + GAP, y, whole - half - GAP, list_high), list));
            y + disks_high.max(list_high) + GAP
        } else {
            out.push((Area::new(left, y + disks_high + GAP, whole, list_high), list));
            y + disks_high + list_high + 2. * GAP
        };
        // ── Containers
        match &health.containers {
            Containers::None => {}
            Containers::Refused(why) => {
                let sheet = pen.sheet().gap(pen.px(5.)).child(pen.title("Containers")).child(pen.note(why.clone()));
                out.push((Area::new(left, low, whole, 62.), sheet.into_any_element()));
            }
            Containers::All(all) => {
                self.low.set(low);
                let frames = self.containers(source, all, pen, (left, low, whole), cx);
                let frame = frames.iter().map(|f| f.0).reduce(Area::with);
                targets.extend(frame);
                out.extend(frames);
            }
        }
        (out, targets)
    }

    fn processes(&self, health: &Health, pen: &Pen, cx: &mut Context<Self>) -> (AnyElement, f32) {
        const SHOWN: usize = 14;
        let ui = pen.ui;
        let mut all = health.processes.clone();
        if self.order == Order::Memory {
            all.sort_by_key(|p| std::cmp::Reverse(p.memory));
        }
        all.truncate(SHOWN);
        let order = |id: &'static str, name: &'static str, order: Order, cx: &mut Context<Self>| {
            let on = self.order == order;
            div()
                .id(id)
                .role(Role::Button)
                .w(pen.px(84.))
                .flex()
                .flex_none()
                .justify_end()
                .text_color(if on { ui.text } else { ui.muted })
                .hover(|d| d.text_color(ui.text))
                .child(if on { format!("{name} ↓") } else { name.to_string() })
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.order = order;
                    cx.notify();
                }))
        };
        let head = div()
            .flex()
            .items_center()
            .text_size(pen.small())
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(ui.muted)
            .child(div().flex_1().min_w_0().truncate().child("Busiest processes"))
            .child(order("by-cpu", "Processor", Order::Cpu, cx))
            .child(order("by-memory", "Memory", Order::Memory, cx));
        let rows = all.iter().map(|p| {
            let number = |text: String| div().w(pen.px(84.)).flex().flex_none().justify_end().child(text);
            div()
                .flex()
                .items_center()
                .gap(pen.px(4.))
                .h(pen.px(21.))
                .text_size(pen.small())
                .child(
                    div()
                        .flex()
                        .flex_1()
                        .min_w_0()
                        .gap(pen.px(6.))
                        .child(div().min_w_0().truncate().child(p.name.clone()))
                        .child(div().flex_none().text_color(ui.muted).child(p.user.clone())),
                )
                .child(number(format!("{:.1} %", p.cpu * 100.)))
                .child(number(text::size(p.memory)))
        });
        let high = 48. + all.len().max(1) as f32 * 21.;
        let empty = all.is_empty().then(|| pen.note("This account may not see what runs there."));
        (
            pen.sheet().seen("processes").gap(pen.px(4.)).child(head).children(rows).children(empty).into_any_element(),
            high,
        )
    }

    /// The containers of a server, those of one project together
    fn containers(
        &self,
        source: &Source,
        all: &[Container],
        pen: &Pen,
        (left, top, whole): (f32, f32, f32),
        cx: &mut Context<Self>,
    ) -> Vec<(Area, AnyElement)> {
        const HIGH: f32 = 62.;
        let ui = pen.ui;
        let columns = ((whole + GAP) / (236. + GAP)).floor().max(1.) as usize;
        let wide = (whole + GAP) / columns as f32 - GAP;
        let mut projects: Vec<(Option<&String>, Vec<&Container>)> = Vec::new();
        for one in all {
            match projects.iter_mut().find(|p| p.0 == one.project.as_ref()) {
                Some(project) => project.1.push(one),
                None => projects.push((one.project.as_ref(), vec![one])),
            }
        }
        // Those without a project come last.
        projects.sort_by_key(|p| (p.0.is_none(), p.0.cloned()));
        let running = all.iter().filter(|c| c.running == Running::Yes).count();
        let head = match all.len() {
            0 => "No containers".to_string(),
            n => format!("Containers: {running} of {n} running"),
        };
        let mut out =
            vec![(Area::new(left, top, whole, 20.), pen.title(head).text_size(pen.small()).into_any_element())];
        let mut y = top + 24.;
        for (project, members) in projects {
            if let Some(project) = project {
                let name = pen.note(project.clone()).into_any_element();
                out.push((Area::new(left, y, whole, 18.), name));
                y += 20.;
            }
            for (n, one) in members.iter().enumerate() {
                let (color, sign, _) = look_of(one, ui);
                let (place, name) = (source.clone(), one.name.clone());
                let card =
                    pen.sheet()
                        .id(SharedString::from(format!("container-{}", one.name)))
                        .seen(&format!("container-{}", one.name))
                        .role(Role::Button)
                        .aria_label(format!("The container {}: {}", one.name, one.status))
                        .cursor_pointer()
                        .gap(pen.px(2.))
                        .hover(|d| d.border_color(ui.accent))
                        .when(one.running == Running::No, |d| d.opacity(0.65))
                        .child(
                            div().flex().items_center().gap(pen.px(6.)).child(icon(sign, pen.px(13.), color)).child(
                                div().min_w_0().truncate().font_weight(FontWeight::MEDIUM).child(one.name.clone()),
                            ),
                        )
                        .child(pen.note(one.status.clone()).truncate())
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, e: &ClickEvent, _, cx| {
                            let from = e.position() - this.bounds.get().origin;
                            this.enter(Level::Container(place.clone(), name.clone()), from, cx);
                        }));
                let (column, row) = (n % columns, n / columns);
                let area =
                    Area::new(left + column as f32 * (wide + GAP), y + row as f32 * (HIGH + GAP * 0.6), wide, HIGH);
                out.push((area, card.into_any_element()));
            }
            y += members.len().div_ceil(columns) as f32 * (HIGH + GAP * 0.6) + 8.;
        }
        out
    }

    fn container(&self, source: &Source, name: &str, pen: &Pen) -> Vec<(Area, AnyElement)> {
        let ui = pen.ui;
        let Some(watched) = &self.watched else { return Vec::new() };
        let all = match watched.health.as_ref().map(|h| &h.containers) {
            Some(Containers::All(all)) => all.as_slice(),
            _ => &[],
        };
        let one = all.iter().find(|c| c.name == name).cloned();
        let here = *source == Source::LOCAL;
        let (color, sign, words) = match &one {
            Some(one) => look_of(one, ui),
            None if watched.problem.is_some() || watched.health.is_some() => {
                (ui.danger, Icon::warning, "It isn't there any more")
            }
            None => (ui.muted, Icon::clock, "Looking…"),
        };
        let one = one.unwrap_or_else(|| Container { name: name.into(), ..Default::default() });
        let fact = |name: &str, value: String| {
            div().flex().flex_col().child(pen.note(name.to_string())).child(div().truncate().child(value))
        };
        let mut facts = vec![fact("Image", one.image.clone())];
        facts.extend(one.project.clone().map(|p| fact("Project", p)));
        facts.push(fact("State", one.status.clone()));
        facts.push(fact("Ports", if one.ports.is_empty() { "None open".into() } else { one.ports.clone() }));
        facts.push(fact("On", source.label()));
        let (log_name, log_source) = (one.name.clone(), source.clone());
        let mut acts = vec![pen.button("container-log", Icon::log, "Follow its log").on_click(move |_, window, cx| {
            if here {
                return crate::log_view::container(&log_name, window, cx);
            }
            let Some(script) = health::log_of(&log_name) else { return };
            let (hub, source) = (yonder(cx).hub.clone(), log_source.clone());
            let about = format!("The container's log on {}", source.label());
            crate::log_view::program(log_name.clone(), about, move || hub.script(&source, &script), window, cx)
        })];
        if here && one.running == Running::Yes {
            let place = Location::new(Source::docker(&one.name), "/");
            acts.push(pen.button("container-files", Icon::folder, "Open its files").on_click(move |_, window, cx| {
                let place = place.clone();
                window.defer(cx, move |window, cx| Shell::go(place, false, window, cx));
            }));
        }
        let node = pen
            .sheet()
            .seen("node")
            .gap(pen.px(7.))
            .border_color(color.opacity(0.6))
            .child(
                div().flex().items_center().gap(pen.px(8.)).child(icon(Icon::container, pen.px(20.), ui.remote)).child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(pen.text() * 1.15)
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(one.name.clone()),
                ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(pen.px(5.))
                    .text_size(pen.small())
                    .child(icon(sign, pen.px(13.), color))
                    .child(words),
            )
            .children(watched.problem.clone().map(|p| pen.note(p)))
            .children(facts)
            .child(div().flex_1())
            .child(div().flex().flex_col().gap(pen.px(5.)).children(acts));
        let mut out = vec![(Area::new(0., 0., 300., 380.), node.into_any_element())];
        let health = watched.health.clone().unwrap_or_default();
        let cpu = match one.cpu {
            // Docker counts a whole core as 100 %.
            Some(cpu) => {
                let share = cpu / health.cores.max(1) as f32;
                pen.tile(
                    "Processor",
                    percent(cpu),
                    match health.cores {
                        0 | 1 => "of the only core".to_string(),
                        n => format!("of one core, and there are {n}"),
                    },
                    Some(share),
                    None,
                )
            }
            None => pen.tile("Processor", "…".into(), "Docker counts for two seconds".into(), None, None),
        };
        let memory = match (one.memory, health.memory) {
            (Some(used), Some(whole)) => {
                let share = Part { used, total: whole.total }.share();
                pen.tile("Memory", text::size(used), format!("{} of all there is", percent(share)), Some(share), None)
            }
            _ => pen.tile("Memory", "…".into(), String::new(), None, None),
        };
        if one.running == Running::Yes {
            out.push((Area::new(348., 0., 236., 104.), cpu.into_any_element()));
            out.push((Area::new(348. + 236. + GAP, 0., 236., 104.), memory.into_any_element()));
        }
        out
    }

    /// Dots that show how the board moves, and lines between what belongs together
    fn ground(&self, look: Eye, lines: Vec<(Area, Area, Hsla)>, ui: &Ui) -> impl IntoElement + use<> {
        let dot = ui.muted.opacity(0.22);
        let draw = move |b: Bounds<Pixels>, _: (), window: &mut Window, _: &mut App| {
            let mut step = 26. * look.zoom;
            while step < 18. {
                step *= 2.;
            }
            let start = |at: Pixels| px(f32::from(at).rem_euclid(step));
            let (mut x, size) = (start(look.at.x), px(1.5));
            while x < b.size.width {
                let mut y = start(look.at.y);
                while y < b.size.height {
                    window.paint_quad(fill(Bounds::new(b.origin + point(x, y), gpui::size(size, size)), dot));
                    y += px(step);
                }
                x += px(step);
            }
            let at = |x: f32, y: f32| b.origin + look.at + point(px(x * look.zoom), px(y * look.zoom));
            for (from, to, color) in &lines {
                let mut path = PathBuilder::stroke(px((1.5 * look.zoom).max(1.)));
                if to.y > from.y + from.h {
                    let (a, c) = (at(from.middle()[0], from.y + from.h), at(to.middle()[0], to.y));
                    let bend = (c.y - a.y) * 0.5;
                    path.move_to(a);
                    path.cubic_bezier_to(c, a + point(px(0.), bend), c - point(px(0.), bend));
                } else {
                    let (a, c) = (at(from.x + from.w, from.y + 40.), at(to.x, to.y + 40.));
                    let bend = (c.x - a.x) * 0.5;
                    path.move_to(a);
                    path.cubic_bezier_to(c, a + point(bend, px(0.)), c - point(bend, px(0.)));
                }
                if let Ok(path) = path.build() {
                    window.paint_path(path, *color);
                }
            }
        };
        canvas(|_, _, _| {}, draw).absolute().top_0().left_0().size_full()
    }

    /// The way here, each step of which can be gone back to
    fn way(&self, ui: &Rc<Ui>, cx: &mut Context<Self>) -> Div {
        let mut steps = vec![(Level::All, "Servers".to_string())];
        match &self.level {
            Level::All => {}
            Level::One(source) => steps.push((self.level.clone(), source.label())),
            Level::Container(source, name) => {
                if *source != Source::LOCAL || self.came_from_here() {
                    steps.push((Level::One(source.clone()), source.label()));
                }
                steps.push((self.level.clone(), name.clone()));
            }
        }
        let last = steps.len() - 1;
        let steps = steps.into_iter().enumerate().map(|(n, (level, name))| {
            let step = div()
                .id(("step", n))
                .role(Role::Button)
                .px_1p5()
                .rounded(ui.inner())
                .truncate()
                .when(n == last, |d| d.font_weight(FontWeight::SEMIBOLD))
                .when(n < last, |d| d.text_color(ui.muted).hover(|d| d.bg(ui.hover).text_color(ui.text)))
                .child(name)
                .when(n < last, |d| {
                    d.on_click(cx.listener(move |this, _, _, cx| {
                        let middle = this.middle();
                        this.enter(level.clone(), middle, cx)
                    }))
                });
            div()
                .flex()
                .items_center()
                .min_w_0()
                .when(n > 0, |d| d.child(icon(Icon::right, ui.px(12.), ui.muted)))
                .child(step)
        });
        div().flex().items_center().min_w_0().children(steps)
    }

    /// How many there are of each kind, in words
    fn summary(&self, board: &Board, ui: &Ui, cx: &App) -> String {
        let mut counts = [0; 4];
        for card in &board.cards {
            let words = self.status(&card.place.source, ui, cx).2;
            let at = match words.as_str() {
                "Connected" => 0,
                "No answer" => 2,
                "Turned off" => 3,
                w if w.starts_with("Answers") || w == "Running" => 1,
                _ => continue,
            };
            counts[at] += 1;
        }
        let words = ["connected", "answering", "without an answer", "turned off"];
        let some = counts.iter().zip(words).filter(|(n, _)| **n > 0).map(|(n, w)| format!("{n} {w}"));
        some.collect::<Vec<_>>().join(", ")
    }
}

/// How a container is, in a colour, with a sign and in words
fn look_of(one: &Container, ui: &Ui) -> (Hsla, Icon, &'static str) {
    match one.running {
        Running::Yes if one.ill => (ui.danger, Icon::warning, "Running, but not well"),
        Running::Yes => (ui.success, Icon::play, "Running"),
        Running::Paused => (ui.warning, Icon::pause, "Paused"),
        Running::Restarting => (ui.warning, Icon::warning, "Starts again and again"),
        Running::No => (ui.muted, Icon::power, "Not running"),
    }
}

impl Focusable for Overview {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for Overview {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let ui = ui(cx);
        // ── What is on the board
        let fleet = (self.level == Level::All).then(|| self.board(cx));
        let usual = f32::from(ui.px(100.)) / 100.;
        let wide = (f32::from(self.room.width) / usual - 40.).clamp(820., 1560.);
        let whole = match &fleet {
            Some(board) => board.frames.iter().map(|f| f.area).fold(board.here, Area::with),
            None => Area::new(0., 0., wide, 600.),
        };
        if self.look.is_none() && self.room.width > px(0.) {
            self.look = Some(self.fit(whole, &ui));
        }
        let mut look = self.look.unwrap_or(Eye { at: Point::default(), zoom: usual });
        // ── It grows out of what was clicked.
        let grown = self.came.0.elapsed().as_secs_f32() / ui.time(230).as_secs_f32();
        let strength = if grown < 1. {
            window.request_animation_frame();
            let t = 1. - (1. - grown).powi(3);
            let from = self.came.1;
            let by = 0.7 + 0.3 * t;
            look.at = from + (look.at - from) * by;
            look.zoom *= by;
            t
        } else {
            1.
        };
        let pen = Pen { zoom: look.zoom, usual, ui: &ui };
        let mut lines = Vec::new();
        let mut pieces: Vec<(Area, AnyElement)> = Vec::new();
        let mut summary = String::new();
        let level = self.level.clone();
        match (&level, &fleet) {
            (Level::All, Some(board)) => {
                summary = self.summary(board, &ui, cx);
                let mouse = self.place_of(window.mouse_position());
                let target = match &self.pull {
                    Some(Pull::Card(source, _, _, true)) => self.over(board, source, mouse, cx).map(|f| &f.group),
                    _ => None,
                };
                for frame in &board.frames {
                    let inside = board.cards.iter().filter(|c| frame.area.holds(c.area.middle()));
                    let open = inside.filter(|c| yonder(cx).hub.is_open(&c.place.source)).count() > 0;
                    let color = if open { ui.success.opacity(0.7) } else { ui.muted.opacity(0.35) };
                    lines.push((board.here, frame.area, color));
                    let on = target == Some(&frame.group);
                    let back = div()
                        .size_full()
                        .rounded(ui.outer() * look.zoom * 1.4)
                        .border_1()
                        .border_color(if on { ui.accent } else { ui.border })
                        .bg(if on { ui.background.blend(ui.accent.opacity(0.12)) } else { ui.sidebar.opacity(0.94) })
                        .px(pen.px(GAP))
                        .pt(pen.px(9.))
                        .child(pen.title(frame.name.clone()));
                    pieces.push((frame.area, back.into_any_element()));
                }
                pieces.push((board.here, self.here(&pen, cx)));
                // The one on its way lies above the others.
                let held = |c: &&Card| matches!(&self.pull, Some(Pull::Card(s, ..)) if *s == c.place.source);
                let (above, others): (Vec<&Card>, Vec<&Card>) = board.cards.iter().partition(held);
                for card in others.into_iter().chain(above) {
                    pieces.push((card.area, self.card(card, &pen, cx)));
                }
            }
            (Level::One(source), _) => {
                let (all, targets) = self.closer(source, &pen, wide, cx);
                if let Some(node) = all.first().map(|p| p.0) {
                    lines.extend(targets.into_iter().map(|t| {
                        let t = if t.y > 0. { Area { h: 80., ..t } } else { t };
                        (Area { h: 9000., ..node }, t, ui.muted.opacity(0.35))
                    }));
                }
                pieces = all;
            }
            (Level::Container(source, name), _) => pieces = self.container(source, name, &pen),
            _ => {}
        }
        let pieces = pieces.into_iter().map(|(area, piece)| {
            div()
                .absolute()
                .left(look.at.x + pen.px(area.x))
                .top(look.at.y + pen.px(area.y))
                .w(pen.px(area.w))
                .h(pen.px(area.h))
                .child(piece)
        });
        let ground = self.ground(look, lines, &ui);
        // ── The mouse, wherever it goes while it is held
        let (bounds, view) = (self.bounds.clone(), cx.entity());
        let listen = move |b: Bounds<Pixels>, _: (), window: &mut Window, _: &mut App| {
            bounds.set(b);
            let this = view.clone();
            window.on_mouse_event(move |e: &MouseMoveEvent, phase, _, cx| {
                if phase == DispatchPhase::Bubble && this.read(cx).pull.is_some() {
                    this.update(cx, |this, cx| this.moved(e, cx));
                }
            });
            let this = view.clone();
            window.on_mouse_event(move |e: &MouseUpEvent, phase, window, cx| {
                if phase == DispatchPhase::Bubble && e.button == MouseButton::Left && this.read(cx).pull.is_some() {
                    this.update(cx, |this, cx| this.let_go(e.position, window, cx));
                }
            });
        };
        let listen = canvas(|_, _, _| {}, listen).absolute().top_0().left_0().size_full();
        let empty = fleet.as_ref().is_some_and(|b| b.cards.is_empty()).then(|| {
            let enabled = yonder(cx).settings.ssh.enabled;
            let text = match enabled {
                true => "Your SSH configuration names no servers.",
                false => "Yonder can list the servers that your SSH configuration names.",
            };
            div()
                .absolute()
                .bottom(ui.px(70.))
                .w_full()
                .flex()
                .flex_col()
                .items_center()
                .gap_2()
                .text_color(ui.muted)
                .child(text)
                .when(!enabled, |d| {
                    let show = |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                        crate::state::change_settings(|s| s.ssh.enabled = true, cx)
                    };
                    d.child(button("show-ssh", "Show SSH servers", Look::Main, &ui).on_click(show))
                })
        });
        let busy = self.watched.as_ref().is_some_and(|w| w.health.is_none() && w.problem.is_none());
        let moved = fleet.is_some() && !yonder(cx).state.overview.is_empty();
        let top = div()
            .flex()
            .flex_none()
            .items_center()
            .gap_2()
            .h(ui.px(44.))
            .px_3()
            .border_b_1()
            .border_color(ui.border)
            .child(icon(Icon::network, ui.px(17.), ui.accent))
            .child(self.way(&ui, cx))
            .child(div().flex_1())
            .child(div().flex_none().text_size(ui.small()).text_color(ui.muted).child(summary))
            .when(moved, |d| {
                d.child(
                    button("tidy", "Put back in order", Look::Plain, &ui)
                        .tooltip(tip("Cards that you moved go back to where they were"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            change_state(|s| s.overview.clear(), cx);
                            this.look = None;
                            cx.notify();
                        })),
                )
            })
            .child(tool("close-overview", Icon::close, false, &ui).aria_label("Close").tooltip(tip("Close")).on_click(
                |_, window, cx| {
                    if let Some(shell) = Shell::of(window) {
                        shell.update(cx, |s, cx| s.close_overview(window, cx));
                    }
                },
            ));
        let buttons = cx.entity();
        div()
            .id("overview")
            .seen("overview")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key))
            .flex()
            .flex_col()
            .size_full()
            .child(top)
            .child(
                div()
                    .id("board")
                    .seen("board")
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .cursor_grab()
                    .child(zoom::measure(&cx.entity(), self.room, |this, size, _| {
                        // What was moved by hand stays there.
                        this.room = size;
                    }))
                    .child(listen)
                    .child(div().absolute().top_0().left_0().size_full().opacity(strength).child(ground))
                    .child(div().absolute().top_0().left_0().size_full().opacity(strength).children(pieces))
                    .children(empty)
                    .when(busy, |d| {
                        let bar = running(ui.accent, "overview-busy", &ui);
                        d.child(div().absolute().top_0().left_0().w_full().h(px(2.)).child(bar))
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, e: &MouseDownEvent, window, cx| {
                            window.focus(&this.focus, cx);
                            let at = this.look.map(|l| l.at).unwrap_or_default();
                            this.pull = Some(Pull::Board(e.position, at));
                        }),
                    )
                    .on_scroll(cx.listener(|this, e: &ScrollEvent, _, cx| {
                        cx.stop_propagation();
                        let at = e.position - this.bounds.get().origin;
                        match zoom::wheel(e) {
                            Some(by) => this.resize(by, Some(at), cx),
                            None => {
                                if let Some(look) = &mut this.look {
                                    look.at += e.delta.pixel_delta(px(20.));
                                }
                                cx.notify();
                            }
                        }
                    }))
                    .on_pinch(cx.listener(|this, e: &PinchEvent, _, cx| {
                        let at = e.position - this.bounds.get().origin;
                        this.resize(1. + e.delta, Some(at), cx);
                    }))
                    .child(zoom::buttons("", look.zoom / usual, &ui, move |by, _, cx| {
                        buttons.update(cx, |this, cx| this.resize(by, None, cx));
                    })),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{Area, CARD, lay_out, since};
    use std::collections::BTreeMap;
    use yonder_core::{Location, Source};

    fn some(names: &[&str]) -> Vec<(Location, String)> {
        names.iter().map(|n| (Location::new(Source::ssh(n), "~"), String::new())).collect()
    }

    #[test]
    fn nothing_lies_on_anything_else() {
        let many: Vec<String> = (0..40).map(|n| format!("s{n}")).collect();
        let many: Vec<&str> = many.iter().map(String::as_str).collect();
        let groups = vec![
            ("Home".to_string(), true, some(&["a", "b", "c"])),
            ("Work".into(), true, some(&many)),
            ("One".into(), false, some(&["z"])),
        ];
        let board = lay_out(groups, &BTreeMap::new(), None);
        let apart = |a: Area, b: Area| a.x + a.w <= b.x || b.x + b.w <= a.x || a.y + a.h <= b.y || b.y + b.h <= a.y;
        let frames: Vec<Area> = board.frames.iter().map(|f| f.area).chain([board.here]).collect();
        for (n, a) in frames.iter().enumerate() {
            assert!(frames[n + 1..].iter().all(|b| apart(*a, *b)), "{frames:?}");
        }
        for (n, a) in board.cards.iter().enumerate() {
            assert!(board.cards[n + 1..].iter().all(|b| apart(a.area, b.area)));
            assert!(frames.iter().filter(|f| f.holds(a.area.middle())).count() == 1);
        }
        assert_eq!(board.cards.len(), 44);
    }

    #[test]
    fn a_moved_card_takes_its_frame_along() {
        let moved = BTreeMap::from([("ssh://b/".to_string(), [900., 500.])]);
        let groups = || vec![("Home".to_string(), true, some(&["a", "b"]))];
        let board = lay_out(groups(), &moved, None);
        assert_eq!(board.cards[1].area, Area::new(900., 500., CARD.0, CARD.1));
        let frame = board.frames[0].area;
        assert!(frame.holds(board.cards[0].area.middle()) && frame.holds([1000., 550.]));
        // But not while it is on its way
        let b = Source::ssh("b");
        let board = lay_out(groups(), &moved, Some((&b, [250., 42.])));
        assert_eq!(board.cards[1].area.x, 900.);
        assert!(!board.frames[0].area.holds([1000., 550.]));
    }

    #[test]
    fn says_how_long() {
        assert_eq!(
            [since(59), since(7300), since(90_000), since(900_000)],
            ["0 min", "2 h 1 min", "1 day 1 h", "10 days"]
        );
    }
}

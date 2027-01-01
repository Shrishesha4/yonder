//! Copies, moves and deletions while they run, and how to take them back.

use crate::commands;
use crate::dialogs::Dialog;
use crate::state::{Asking, NeedsAdmin, Tone, change_state, change_tags, may_be_admin, off, toast, toast_with, yonder};
use gpui::*;
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;
use std::time::{Duration, Instant};
use yonder_core::config::{self, Unfinished};
use yonder_core::heavy::{self, Weight};
use yonder_core::ops::{self, Action as Work, Choice, Outcome, Progress, Task as Order};
use yonder_core::ssh::{Hub, Lane};
use yonder_core::{Location, Source, text};

/// Goes on with a copy that broke off, by the number of its job.
#[derive(Clone, PartialEq, Debug, gpui::Action)]
#[action(namespace = yonder, no_json)]
pub struct GoOn(pub usize);

pub struct Job {
    pub id: usize,
    pub title: String,
    pub into: Option<Location>,
    pub progress: Arc<Progress>,
    pub started: Instant,
    pub ended: Option<Instant>,
    pub problems: Vec<(Location, String)>,
    pub stopped: bool,
    /// Bytes per second, smoothed
    pub speed: f64,
    last: (Instant, u64),
    /// What is written down while a copy to or from a server runs, in case Yonder or the computer stops
    journal: Option<Unfinished>,
    /// It broke off, and this is how to go on.
    pub unfinished: Option<Unfinished>,
    /// What an administrator could still do, if the person said not now
    pub refused: Option<Order>,
    /// Makes new files. Then the ticker counts to a thousand for each of them, and not bytes.
    makes: bool,
}

/// How to do a piece of work
#[derive(Default)]
pub struct How {
    /// Decided already, so nobody is asked about what is in the way.
    pub always: Option<Choice>,
    /// Only a step of something else, which says itself how it went. Problems are always told.
    pub quiet: bool,
    pub then: Option<Then>,
}

pub enum Undo {
    /// Where things are now, and where they were
    PutBack { items: Vec<(Location, Location)>, what: String },
    /// Names that were changed together, as they are now and as they were
    Names { items: Vec<(Location, Location)>, what: String },
    /// Things that weren't there before
    Remove { items: Vec<Location>, what: String },
}

#[derive(Default)]
pub struct Jobs {
    pub list: Vec<Job>,
    pub undo: Vec<Undo>,
    /// Something is being put back
    undoing: bool,
    next: usize,
    ticking: bool,
    ticks: usize,
    /// When an administrator's rights were last used for a single step
    rights: HashMap<Source, Instant>,
}

/// How long the rights for a single step last, so that the next one doesn't need the password again
const RIGHTS: Duration = Duration::from_secs(if cfg!(feature = "tour") { 2 } else { 5 * 60 });

pub enum JobEvent {
    /// These folders have changed.
    Changed(Vec<Location>),
    /// These things are now there.
    Arrived(Vec<Location>),
}

impl EventEmitter<JobEvent> for Jobs {}

pub type Then = Box<dyn FnOnce(&Outcome, &mut App)>;
/// Told whether everything went well
pub type AllDone = Box<dyn FnOnce(bool, &mut App)>;

impl Job {
    pub fn is_running(&self) -> bool {
        self.ended.is_none()
    }

    /// Between 0 and 1, or none while nobody can know.
    pub fn part(&self) -> Option<f32> {
        let p = &self.progress;
        let (bytes, all) = (p.ticker.bytes.load(Relaxed), p.total_bytes.load(Relaxed));
        let (files, all_files) = (p.files.load(Relaxed), p.total_files.load(Relaxed));
        if self.makes {
            let done = files as f64 + (bytes as f64 / 1000.).min(1.);
            return (all_files > 0).then(|| (done / all_files as f64).clamp(0., 1.) as f32);
        }
        if p.counting.load(Relaxed) || (all == 0 && all_files == 0) {
            return None;
        }
        let part = if all > 0 { bytes as f64 / all as f64 } else { files as f64 / all_files as f64 };
        Some(part.clamp(0.0, 1.0) as f32)
    }

    pub fn detail(&self) -> String {
        let p = &self.progress;
        let (bytes, all) = (p.ticker.bytes.load(Relaxed), p.total_bytes.load(Relaxed));
        let (files, all_files) = (p.files.load(Relaxed) as usize, p.total_files.load(Relaxed) as usize);
        if self.unfinished.is_some() {
            let so_far = if bytes > 0 { format!(" after {}", text::size(bytes)) } else { String::new() };
            return format!("Broke off{so_far}. It can go on where it stopped.");
        }
        if self.ended.is_some() {
            let mut out = if self.stopped { "Stopped after ".to_string() } else { String::new() };
            out += &text::items(files);
            if bytes > 0 && !self.makes {
                out += &format!(", {}", text::size(bytes));
            }
            if !self.problems.is_empty() {
                out += &format!(", {} failed", text::count(self.problems.len()));
            }
            return out;
        }
        if let Some(note) = p.note.lock().clone() {
            return note;
        }
        if self.makes
            && let Some(part) = self.part()
        {
            let mut out = format!("{} %", (part * 100.) as u32);
            if all_files > 1 {
                out = format!("{} of {}, {out}", text::count(files + 1), text::count(all_files));
            }
            let passed = self.started.elapsed().as_secs_f64();
            if passed > 3. && part > 0.02 {
                out += &format!(", {} left", span(passed * (1. / part as f64 - 1.)));
            }
            return out;
        }
        if all == 0 {
            return if all_files > 1 {
                format!("{} of {}", text::count(files), text::count(all_files))
            } else {
                "Working…".into()
            };
        }
        let mut out = format!("{} of {}", text::size(bytes), text::size(all));
        if self.speed > 1.0 {
            out += &format!(", {}/s", text::size(self.speed as u64));
            let left = all.saturating_sub(bytes) as f64 / self.speed;
            if !p.counting.load(Relaxed) && self.started.elapsed() > Duration::from_secs(3) {
                out += &format!(", {} left", span(left));
            }
        }
        out
    }
}

fn span(seconds: f64) -> String {
    match seconds.ceil() as u64 {
        s @ 0..60 => format!("{s} s"),
        s @ 60..3600 => format!("{} min", s.div_ceil(60)),
        s => format!("{} h {} min", s / 3600, s % 3600 / 60),
    }
}

fn named(items: &[Location]) -> String {
    match items {
        [one] => format!("“{}”", yonder_core::text::show(one.path.file_name().unwrap_or(one.path.as_os_str()))),
        many => text::items(many.len()),
    }
}

impl Jobs {
    pub fn running(&self) -> usize {
        self.list.iter().filter(|j| j.is_running()).count()
    }

    pub fn clear_finished(&mut self, cx: &mut Context<Self>) {
        self.list.retain(|j| j.is_running() || j.unfinished.is_some());
        cx.notify();
    }

    /// Writes down what isn't finished, so that it can go on after the next start.
    fn write_down(&mut self, cx: &mut Context<Self>) {
        for job in self.list.iter_mut().filter(|j| j.is_running()) {
            if let Some(journal) = &mut job.journal {
                journal.targets = job.progress.targets.lock().clone();
                journal.parts = job.progress.parts.lock().iter().cloned().collect();
                journal.parts.sort();
            }
        }
        let open = |j: &Job| if j.is_running() { j.journal.clone() } else { j.unfinished.clone() };
        let all: Vec<Unfinished> = self.list.iter().filter_map(open).collect();
        if yonder(cx).state.unfinished != all {
            change_state(|s| s.unfinished = all, cx);
        }
    }

    fn add(&mut self, title: String, into: Option<Location>, progress: Arc<Progress>) -> &mut Job {
        self.next += 1;
        let now = Instant::now();
        self.list.push(Job {
            id: self.next,
            title,
            into,
            progress,
            started: now,
            ended: None,
            problems: Vec::new(),
            stopped: false,
            speed: 0.0,
            last: (now, 0),
            journal: None,
            unfinished: None,
            refused: None,
            makes: false,
        });
        let idle = |j: &Job| !j.is_running() && j.unfinished.is_none();
        if self.list.iter().filter(|j| idle(j)).count() > 20
            && let Some(at) = self.list.iter().position(idle)
        {
            self.list.remove(at);
        }
        self.list.last_mut().expect("it was just added")
    }

    pub fn stop(&mut self, id: usize) {
        if let Some(job) = self.list.iter().find(|j| j.id == id) {
            job.progress.ticker.stop.store(true, Relaxed);
        }
    }

    fn tick(&mut self, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.ticking, true) {
            return;
        }
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(100)).await;
                let more = this.update(cx, |this, cx| {
                    for job in this.list.iter_mut().filter(|j| j.is_running()) {
                        let (now, bytes) = (Instant::now(), job.progress.ticker.bytes.load(Relaxed));
                        let passed = now.duration_since(job.last.0).as_secs_f64();
                        if passed > 0.25 {
                            let speed = bytes.saturating_sub(job.last.1) as f64 / passed;
                            job.speed = if job.speed == 0.0 { speed } else { job.speed * 0.8 + speed * 0.2 };
                            job.last = (now, bytes);
                        }
                    }
                    this.ticks += 1;
                    if this.ticks.is_multiple_of(20) && this.list.iter().any(|j| j.is_running() && j.journal.is_some())
                    {
                        this.write_down(cx);
                    }
                    cx.notify();
                    this.ticking = this.running() > 0;
                    this.ticking
                });
                if !more.unwrap_or(false) {
                    break;
                }
            }
        })
        .detach();
    }
}

/// Brings back copies that hadn't finished when Yonder ended.
pub fn recall(cx: &mut App) {
    let left = yonder(cx).state.unfinished.clone();
    if left.is_empty() {
        return;
    }
    let titles: Vec<String> = left
        .iter()
        .map(|u| {
            let doing = if u.moving { "Moving" } else { "Copying" };
            format!("{doing} {} to {}", named(&u.items), yonder(cx).name_of(&u.into))
        })
        .collect();
    let text = match &titles[..] {
        [one] => format!("{one} isn't finished"),
        many => format!("{} copies aren't finished", many.len()),
    };
    let jobs = yonder(cx).jobs.clone();
    jobs.update(cx, |jobs, _| {
        for (title, unfinished) in titles.into_iter().zip(left) {
            let job = jobs.add(title, Some(unfinished.into.clone()), Default::default());
            (job.ended, job.unfinished) = (Some(Instant::now()), Some(unfinished));
        }
    });
    toast(Tone::Plain, text, Some(("Show".into(), Box::new(commands::ToggleTransfers))), cx);
}

/// Does what the usual user wasn't allowed to, after all.
pub fn as_admin(id: usize, cx: &mut App) {
    let jobs = yonder(cx).jobs.clone();
    let found = jobs.update(cx, |jobs, _| {
        let at = jobs.list.iter().position(|j| j.id == id && j.refused.is_some())?;
        jobs.list.remove(at).refused
    });
    if let Some(order) = found {
        start(order, cx);
    }
}

/// Lets go of an administrator's rights a while after they were last used for a single step. Administrator mode that is
/// on in a folder stays on.
pub fn end_rights_later(root: Source, cx: &mut App) {
    let jobs = yonder(cx).jobs.clone();
    jobs.update(cx, |jobs, _| jobs.rights.insert(root.clone(), Instant::now()));
    cx.spawn(async move |cx| {
        loop {
            cx.background_executor().timer(RIGHTS).await;
            let over = cx.update(|cx| {
                let y = yonder(cx);
                let jobs = y.jobs.read(cx);
                let Some(last) = jobs.rights.get(&root) else { return true };
                let shown = y.open.iter().filter_map(|f| f.upgrade()).any(|f| f.read(cx).heading().source == root);
                // Not in the middle of something. Then it is looked at again later.
                if last.elapsed() < RIGHTS || shown || jobs.running() > 0 {
                    return false;
                }
                y.hub.end_root(&root);
                y.jobs.clone().update(cx, |jobs, _| jobs.rights.remove(&root));
                true
            });
            if over {
                break;
            }
        }
    })
    .detach();
}

/// Goes on with a copy that broke off.
pub fn go_on(id: usize, cx: &mut App) {
    let jobs = yonder(cx).jobs.clone();
    let found = jobs.update(cx, |jobs, _| {
        let at = jobs.list.iter().position(|j| j.id == id && j.unfinished.is_some())?;
        jobs.list.remove(at).unfinished
    });
    if let Some(unfinished) = found {
        start(Order::again(unfinished), cx);
    }
}

/// Nobody wants the rest of a copy any more, so its incomplete files go too.
pub fn give_up(id: usize, cx: &mut App) {
    let jobs = yonder(cx).jobs.clone();
    let found = jobs.update(cx, |jobs, cx| {
        let at = jobs.list.iter().position(|j| j.id == id && j.unfinished.is_some())?;
        let found = jobs.list.remove(at).unfinished;
        jobs.write_down(cx);
        cx.notify();
        found
    });
    if let Some(unfinished) = found {
        clean_up(unfinished, cx);
    }
}

fn clean_up(unfinished: Unfinished, cx: &mut App) {
    if unfinished.parts.is_empty() {
        return;
    }
    let hub = yonder(cx).hub.clone();
    let work = off(move || ops::forget(&hub, &unfinished));
    cx.spawn(async move |cx| {
        if let Err(e) = work.await {
            let text = format!("An incomplete file couldn't be removed: {}", crate::folder::plain(&e));
            cx.update(|cx| toast(Tone::Bad, text, None, cx));
        }
    })
    .detach();
}

/// Copies, moves or deletes, and shows how it goes.
pub fn start(order: Order, cx: &mut App) {
    start_how(order, How::default(), cx)
}

/// Copies, but asks first if it is more than anyone would expect from two keys.
pub fn start_asking(order: Order, cx: &mut App) {
    let files = yonder(cx).settings.files.clone();
    let (Some(into), true) = (order.into.clone(), order.action == Work::Copy && files.ask_before_large) else {
        return start(order, cx);
    };
    let hub = yonder(cx).hub.clone();
    let items = order.items.clone();
    let count = off(move || {
        let mut all = Weight::default();
        // Nearly always they come from one place.
        let source = &items.first()?.source;
        let paths: Vec<_> = items.iter().filter(|i| i.source == *source).map(|i| i.path.clone()).collect();
        let fs = hub.fs(source, Lane::Browse).ok()?;
        let near = *source == Source::LOCAL && into.source == Source::LOCAL;
        let free = near && paths.iter().all(|p| yonder_core::local::copies_are_free(p, &into.path));
        all.clone_from(&heavy::weigh(&*fs, &paths, heavy::PATIENCE));
        // What was picked one by one is meant.
        let inside = all.items > items.len() as u64;
        let heavy = all.is_heavy(files.large_items.into(), u64::from(files.large_gb) * 1_000_000_000, free);
        (inside && heavy).then_some(all)
    });
    cx.spawn(async move |cx| {
        let heavy = count.await;
        cx.update(|cx| match heavy.zip(crate::state::front(cx)) {
            None => start(order, cx),
            Some((weight, (window, shell))) => {
                let _ = window.update(cx, |_, window, cx| {
                    let dialog = cx.new(|cx| Dialog::heavy(order, &weight, cx));
                    shell.update(cx, |shell, cx| shell.show(dialog, window, cx));
                });
            }
        });
    })
    .detach();
}

/// A step of something that says itself how it went.
pub fn start_then(order: Order, then: Then, cx: &mut App) {
    start_how(order, How { quiet: true, then: Some(then), ..Default::default() }, cx)
}

/// One after the other, for as long as nothing goes wrong. Tells at the end whether everything went well.
pub fn start_all(mut orders: Vec<Order>, always: Choice, done: AllDone, cx: &mut App) {
    if orders.is_empty() {
        return done(true, cx);
    }
    let first = orders.remove(0);
    let then: Then = Box::new(move |outcome, cx| {
        if outcome.problems.is_empty() && !outcome.stopped && outcome.unfinished.is_none() {
            start_all(orders, always, done, cx)
        } else {
            done(false, cx)
        }
    });
    start_how(first, How { always: Some(always), quiet: true, then: Some(then) }, cx)
}

pub fn start_how(order: Order, how: How, cx: &mut App) {
    if order.items.is_empty() {
        return;
    }
    let (doing, done) = match order.action {
        Work::Copy => ("Copying", "Copied"),
        Work::Move => ("Moving", "Moved"),
        Work::Trash => ("Moving to the trash:", "Moved to the trash:"),
        Work::Delete => ("Deleting", "Deleted"),
        Work::Rename => ("Renaming", "Renamed"),
        Work::Extract => ("Unpacking", "Unpacked"),
        Work::Compress(_) => ("Packing", "Packed"),
    };
    let what = named(&order.items);
    let mut title = format!("{doing} {what}");
    let copies = matches!(order.action, Work::Copy | Work::Move);
    if let Some(into) = order.into.as_ref().filter(|_| copies) {
        title += &format!(" to {}", yonder(cx).name_of(into));
    }
    if order.raised {
        title += AS_ADMIN;
    }
    let cannot = cannot(&order, cx);
    // Copies of server files that are only looked at can be fetched again.
    let far = |l: &Location| l.source.is_remote();
    let passing =
        order.into.as_ref().is_some_and(|i| i.source == Source::LOCAL && i.path.starts_with(config::cache_dir()));
    let journal = match &order.into {
        Some(into) if copies && !passing && (far(into) || order.items.iter().any(far)) => Some(Unfinished {
            moving: order.action == Work::Move,
            items: order.items.clone(),
            into: into.clone(),
            targets: order.targets.clone(),
            parts: order.again.iter().flat_map(|a| a.parts.clone()).collect(),
            without_made: order.without_made,
        }),
        _ => None,
    };
    let progress = Arc::new(Progress::default());
    let jobs = yonder(cx).jobs.clone();
    let id = jobs.update(cx, |jobs, cx| {
        let job = jobs.add(title, order.into.clone(), progress.clone());
        job.journal = journal;
        let id = job.id;
        jobs.tick(cx);
        cx.notify();
        id
    });
    let (hub, asker) = (yonder(cx).hub.clone(), yonder(cx).asker());
    let mut changed: Vec<Location> = order.into.iter().cloned().collect();
    if order.action != Work::Copy {
        changed.extend(order.items.iter().filter_map(Location::parent));
    }
    changed.extend(order.targets.iter().filter_map(|(_, to)| to.parent()));
    changed.sort();
    changed.dedup();
    let action = order.action;
    let How { always, quiet, then } = how;
    let mut order = order;
    let work = off(move || {
        let judge = |clash: &ops::Clash| {
            if let Some(always) = always {
                return Some((always, true));
            }
            let (tx, rx) = crossbeam_channel::bounded(1);
            asker.unbounded_send(Asking::Clash(Box::new(clash.clone()), tx)).ok()?;
            rx.recv().ok().flatten()
        };
        let mut outcome = ops::run(&hub, &order, &progress, &judge);
        let mut answer = None;
        if let Some(more) = order.as_admin(&outcome, &progress) {
            let source = outcome.refused.first().cloned().unwrap_or(Source::LOCAL);
            *progress.note.lock() = Some("Waiting for your answer".into());
            let trash = order.action == Work::Trash;
            let yes = may_be_admin(&asker, NeedsAdmin { source, what: cannot, deletes: trash });
            *progress.note.lock() = None;
            if yes && !trash {
                progress.reset();
                let refused = std::mem::take(&mut outcome.refused);
                outcome.then(ops::run(&hub, &more, &progress, &judge));
                outcome.refused = refused;
            } else if yes {
                // From here on it's a deletion, and not something for the trash.
                outcome.problems.retain(|(place, _)| !more.items.iter().any(|i| place.is_inside(i)));
            }
            answer = Some(yes);
            order = more;
        }
        (outcome, answer, order)
    });
    cx.spawn(async move |cx| {
        let (mut outcome, answer, more) = work.await;
        cx.update(|cx| {
            if passing && let Some(rest) = outcome.unfinished.take() {
                clean_up(rest, cx);
            }
            if answer == Some(true) {
                let roots = outcome.refused.iter().map(|s| s.with_root(true)).collect::<Vec<_>>();
                roots.into_iter().for_each(|root| end_rights_later(root, cx));
            }
            let said = match (action, &outcome.done[..]) {
                (Work::Compress(_), [(_, Some(made))]) => format!("{done} {what} into “{}”", made.name()),
                _ => format!("{done} {what}"),
            };
            let how = Ended { quiet, declined: answer == Some(false) };
            finished(id, action, &said, &outcome, changed, how, cx);
            match answer {
                Some(true) if action == Work::Trash => return start_how(more, How { always, quiet, then }, cx),
                // What was meant for the trash is asked about each time.
                Some(false) if !quiet && action != Work::Trash => yonder(cx).jobs.clone().update(cx, |jobs, cx| {
                    if let Some(job) = jobs.list.iter_mut().find(|j| j.id == id) {
                        job.refused = Some(more);
                        cx.notify();
                    }
                }),
                _ => {}
            }
            if let Some(then) = then {
                then(&outcome, cx);
            }
        });
    })
    .detach();
}

/// Makes new files, and shows how it goes. The work tells what came out of it, and how to say that.
pub fn start_making(
    title: String,
    files: usize,
    changed: Vec<Location>,
    work: impl FnOnce(&Hub, &Progress) -> (Outcome, String) + Send + 'static,
    then: impl FnOnce(&Outcome, &mut App) + 'static,
    cx: &mut App,
) {
    let progress = Arc::new(Progress::default());
    progress.total_files.store(files as u64, Relaxed);
    let (jobs, hub) = (yonder(cx).jobs.clone(), yonder(cx).hub.clone());
    let id = jobs.update(cx, |jobs, cx| {
        let job = jobs.add(title, changed.first().cloned(), progress.clone());
        job.makes = true;
        let id = job.id;
        jobs.tick(cx);
        cx.notify();
        id
    });
    let work = off(move || work(&hub, &progress));
    cx.spawn(async move |cx| {
        let (outcome, said) = work.await;
        cx.update(|cx| {
            // What went to a cache first is only on its way.
            let passing = |(_, to): &(Location, Option<Location>)| {
                to.as_ref().is_some_and(|to| to.path.starts_with(config::cache_dir()))
            };
            let how = Ended { quiet: outcome.done.iter().any(passing), declined: false };
            // These are new files like copies are.
            finished(id, Work::Copy, &said, &outcome, changed, how, cx);
            then(&outcome, cx);
        });
    })
    .detach();
}

const AS_ADMIN: &str = " as administrator";

/// What to say if the person isn't allowed to do this
fn cannot(order: &Order, cx: &App) -> String {
    let what = named(&order.items);
    let into = order.into.as_ref().map(|into| {
        let name = yonder(cx).name_of(into);
        if into.source.is_remote() && name != into.source.label() {
            format!("“{name}” on {}", into.source.label())
        } else {
            format!("“{name}”")
        }
    });
    let into = into.unwrap_or_default();
    let to = match order.action {
        Work::Copy => format!("copy {what} to {into}"),
        Work::Move => format!("move {what} to {into}"),
        Work::Trash => format!("move {what} to the trash"),
        Work::Delete => format!("delete {what}"),
        Work::Rename => format!("rename {what}"),
        Work::Extract => format!("unpack {what} in {into}"),
        Work::Compress(_) => format!("pack {what} in {into}"),
    };
    format!("You don't have the rights to {to}.")
}

/// Runs what brings files to a friend, or from one. `work` also tells what to say when it went well.
pub fn start_passing(
    title: String,
    into: Option<Location>,
    work: impl FnOnce(&Hub, &Arc<Progress>) -> (Outcome, String) + Send + 'static,
    cx: &mut App,
) {
    let progress = Arc::new(Progress::default());
    let (jobs, hub) = (yonder(cx).jobs.clone(), yonder(cx).hub.clone());
    let id = jobs.update(cx, |jobs, cx| {
        let id = jobs.add(title, into.clone(), progress.clone()).id;
        jobs.tick(cx);
        cx.notify();
        id
    });
    let work = off(move || work(&hub, &progress));
    cx.spawn(async move |cx| {
        let (outcome, said) = work.await;
        cx.update(|cx| passed(id, into, outcome, said, cx));
    })
    .detach();
}

fn passed(id: usize, into: Option<Location>, outcome: Outcome, said: String, cx: &mut App) {
    let jobs = yonder(cx).jobs.clone();
    let there: Vec<Location> = outcome.done.iter().filter_map(|(_, to)| to.clone()).collect();
    jobs.update(cx, |jobs, cx| {
        if let Some(job) = jobs.list.iter_mut().find(|j| j.id == id) {
            (job.ended, job.stopped) = (Some(Instant::now()), outcome.stopped);
            job.problems = outcome.problems.clone();
        }
        cx.emit(JobEvent::Changed(into.into_iter().collect()));
        cx.emit(JobEvent::Arrived(there.clone()));
        cx.notify();
    });
    let detail = outcome.problems.first().map(|(place, why)| match outcome.problems.len() {
        1 if outcome.done.is_empty() => why.clone(),
        1 => format!("{}: {why}", place.name()),
        n => format!("{}: {why}\nand {} more", place.name(), text::count(n - 1)),
    });
    let show = there.first().map(|place| -> (SharedString, Box<dyn gpui::Action>) {
        ("Show".into(), Box::new(crate::sharing::ShowThere(place.path.clone())))
    });
    let body = match (&detail, outcome.stopped) {
        (Some(detail), _) => {
            let text = if outcome.done.is_empty() { "That didn't work" } else { "Some of it didn't work" };
            toast_with(Tone::Bad, text, Some(detail.clone().into()), show, cx);
            detail.clone()
        }
        (None, true) => return toast(Tone::Plain, "Stopped", None, cx),
        (None, false) => {
            toast(Tone::Good, said.clone(), show, cx);
            said
        }
    };
    notify_outside(id, body, cx);
}

/// Tells someone who is doing something else by now.
fn notify_outside(id: usize, body: String, cx: &mut App) {
    if cx.active_window().is_none() && !cx.is_test() {
        cx.show_system_notification(SystemNotification {
            title: "Yonder".into(),
            body: body.into(),
            tag: format!("job-{id}").into(),
            actions: Vec::new(),
        });
    }
}

struct Ended {
    quiet: bool,
    /// The person was asked and said no, so they know that it didn't work.
    declined: bool,
}

fn finished(id: usize, action: Work, said: &str, outcome: &Outcome, changed: Vec<Location>, how: Ended, cx: &mut App) {
    let Ended { quiet, declined } = how;
    let jobs = yonder(cx).jobs.clone();
    let mut took = Duration::ZERO;
    let there = |(from, to): &(Location, Option<Location>)| Some((from.clone(), to.clone()?));
    let went: Vec<(Location, Location)> = outcome.done.iter().filter_map(there).collect();
    match action {
        Work::Move | Work::Trash | Work::Rename => change_tags(|tags| tags.moved(&went), cx),
        Work::Delete => {
            let gone: Vec<Location> = outcome.done.iter().map(|(from, _)| from.clone()).collect();
            change_tags(|tags| tags.removed(&gone), cx);
        }
        _ => {}
    }
    jobs.update(cx, |jobs, cx| {
        if let Some(job) = jobs.list.iter_mut().find(|j| j.id == id) {
            job.ended = Some(Instant::now());
            job.problems = outcome.problems.clone();
            job.stopped = outcome.stopped;
            job.unfinished = outcome.unfinished.clone();
            took = job.started.elapsed();
        }
        jobs.write_down(cx);
        let undo = undo_of(action, said, outcome);
        if !quiet && let Some(undo) = undo {
            jobs.undo.push(undo);
            if jobs.undo.len() > 50 {
                jobs.undo.remove(0);
            }
        }
        cx.emit(JobEvent::Changed(changed));
        if !matches!(action, Work::Trash | Work::Delete) {
            cx.emit(JobEvent::Arrived(went.into_iter().map(|(_, to)| to).collect()));
        }
        cx.notify();
    });
    if declined || (quiet && outcome.problems.is_empty() && outcome.unfinished.is_none()) {
        return;
    }
    if outcome.unfinished.is_some() {
        let detail = outcome.problems.first().map(|(_, why)| why.clone().into());
        let button: (SharedString, Box<dyn gpui::Action>) = ("Continue".into(), Box::new(GoOn(id)));
        toast_with(Tone::Bad, "The copy broke off, and can go on later", detail, Some(button), cx);
    } else if let Some((place, problem)) = outcome.problems.first() {
        let detail = format!("{}: {problem}", place.name());
        let more = match outcome.problems.len() {
            1 => detail,
            n => format!("{detail}\nand {} more", text::count(n - 1)),
        };
        let text = if outcome.done.is_empty() { "That didn't work" } else { "Some of it didn't work" };
        toast_with(
            Tone::Bad,
            text,
            Some(more.into()),
            Some(("Details".into(), Box::new(commands::ToggleTransfers))),
            cx,
        );
    } else if outcome.stopped {
        toast(Tone::Plain, "Stopped", None, cx);
    } else if !outcome.done.is_empty() {
        let undo = undo_of(action, said, outcome).is_some();
        let button =
            undo.then(|| -> (SharedString, Box<dyn gpui::Action>) { ("Undo".into(), Box::new(commands::Undo)) });
        toast(Tone::Good, said.to_string(), button, cx);
        // Someone who waited long is probably doing something else by now.
        if took > Duration::from_secs(20) {
            notify_outside(id, said.to_string(), cx);
        }
    }
}

fn undo_of(action: Work, what: &str, outcome: &Outcome) -> Option<Undo> {
    // What replaced something else can't be taken apart again.
    if outcome.done.is_empty() || outcome.mixed > 0 {
        return None;
    }
    let what = what.to_string();
    let back = || {
        let items: Vec<_> = outcome.done.iter().filter_map(|(from, to)| Some((to.clone()?, from.clone()))).collect();
        (items.len() == outcome.done.len()).then_some(items)
    };
    match action {
        Work::Copy | Work::Extract | Work::Compress(_) => {
            let items = outcome.done.iter().filter_map(|(_, to)| to.clone()).collect();
            Some(Undo::Remove { items, what })
        }
        Work::Move | Work::Trash => Some(Undo::PutBack { items: back()?, what }),
        Work::Rename => Some(Undo::Names { items: back()?, what }),
        Work::Delete => None,
    }
}

/// Takes the last thing back. Gives what needs to be asked first, if it can't be done without.
pub fn undo(cx: &mut App) -> Option<Vec<Location>> {
    let jobs = yonder(cx).jobs.clone();
    // What is running can't be undone yet, and undoing what came before it is surely not what was meant.
    if jobs.read(cx).undoing || jobs.read(cx).list.iter().any(Job::is_running) {
        toast(
            Tone::Plain,
            "Something is still being copied or moved. Undo it when that is done, or stop it.",
            None,
            cx,
        );
        return None;
    }
    let Some(undo) = jobs.update(cx, |jobs, _| jobs.undo.pop()) else {
        toast(Tone::Plain, "Nothing to undo", None, cx);
        return None;
    };
    match undo {
        // On a server there is no trash, so this deletes.
        Undo::Remove { items, .. } if items.iter().any(|i| i.source != Source::LOCAL) => return Some(items),
        Undo::Remove { items, what } => {
            let then: Then = Box::new(move |outcome, cx| {
                if outcome.problems.is_empty() {
                    toast(Tone::Good, format!("Undone: {what}"), None, cx);
                }
            });
            start_then(Order::new(Work::Trash, items, None), then, cx);
        }
        Undo::Names { items, what } => {
            let then: Then = Box::new(move |outcome, cx| {
                if outcome.problems.is_empty() {
                    toast(Tone::Good, format!("Undone: {what}"), None, cx);
                }
            });
            let now = items.iter().map(|(now, _)| now.clone()).collect();
            start_then(Order { targets: items, ..Order::new(Work::Rename, now, None) }, then, cx);
        }
        Undo::PutBack { items, what } => {
            let hub = yonder(cx).hub.clone();
            let mut changed: Vec<_> = items.iter().flat_map(|(a, b)| [a.parent(), b.parent()]).flatten().collect();
            changed.sort();
            changed.dedup();
            let count = items.len();
            let all = items.clone();
            jobs.update(cx, |jobs, _| jobs.undoing = true);
            let work =
                off(move || items.iter().filter_map(|(now, was)| put_back(&hub, now, was).err()).collect::<Vec<_>>());
            cx.spawn(async move |cx| {
                let problems = work.await;
                cx.update(|cx| {
                    jobs.update(cx, |jobs, cx| {
                        jobs.undoing = false;
                        cx.emit(JobEvent::Changed(changed));
                    });
                    if problems.is_empty() {
                        change_tags(|tags| tags.moved(&all), cx);
                    }
                    match problems.first() {
                        None => toast(Tone::Good, format!("Undone: {what}"), None, cx),
                        Some(first) => {
                            let text = format!("{} of {count} could not be put back", problems.len());
                            toast_with(Tone::Bad, text, Some(first.to_string().into()), None, cx)
                        }
                    }
                });
            })
            .detach();
        }
    }
    None
}

fn put_back(hub: &Hub, now: &Location, was: &Location) -> std::io::Result<()> {
    if now.source == was.source {
        let fs = hub.fs(&now.source, Lane::Transfer)?;
        match fs.rename(&now.path, &was.path, false) {
            Ok(()) => return Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::CrossesDevices => {}
            Err(e) => return Err(std::io::Error::new(e.kind(), format!("{}: {e}", was.name()))),
        }
    }
    let into = was.parent().ok_or(std::io::ErrorKind::InvalidInput)?;
    let order = Order::new(Work::Move, vec![now.clone()], Some(into.clone()));
    let outcome = ops::run(hub, &order, &Progress::default(), &|_| Some((ops::Choice::KeepBoth, true)));
    if let Some((_, problem)) = outcome.problems.first() {
        return Err(std::io::Error::other(format!("{}: {problem}", was.name())));
    }
    if let Some((_, Some(at))) = outcome.done.first()
        && at.path != was.path
    {
        hub.fs(&was.source, Lane::Transfer)?.rename(&at.path, &was.path, false)?;
    }
    Ok(())
}

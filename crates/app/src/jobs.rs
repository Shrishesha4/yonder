//! Copies, moves and deletions while they run, and how to take them back.

use crate::commands;
use crate::state::{Asking, Tone, off, toast, toast_with, yonder};
use gpui::*;
use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;
use std::time::{Duration, Instant};
use yonder_core::ops::{self, Action as Work, Outcome, Progress, Task as Order};
use yonder_core::ssh::{Hub, Lane};
use yonder_core::{Location, Source, text};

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
}

pub enum Undo {
    /// Where things are now, and where they were
    PutBack { items: Vec<(Location, Location)>, what: String },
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
}

pub enum JobEvent {
    /// These folders have changed.
    Changed(Vec<Location>),
    /// These things are now there.
    Arrived(Vec<Location>),
}

impl EventEmitter<JobEvent> for Jobs {}

pub type Then = Box<dyn FnOnce(&Outcome, &mut App)>;

impl Job {
    pub fn is_running(&self) -> bool {
        self.ended.is_none()
    }

    /// Between 0 and 1, or none while nobody can know.
    pub fn part(&self) -> Option<f32> {
        let p = &self.progress;
        let (bytes, all) = (p.ticker.bytes.load(Relaxed), p.total_bytes.load(Relaxed));
        let (files, all_files) = (p.files.load(Relaxed), p.total_files.load(Relaxed));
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
        if self.ended.is_some() {
            let mut out = if self.stopped { "Stopped after ".to_string() } else { String::new() };
            out += &text::items(files);
            if bytes > 0 {
                out += &format!(", {}", text::size(bytes));
            }
            if !self.problems.is_empty() {
                out += &format!(", {} failed", text::count(self.problems.len()));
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
        self.list.retain(Job::is_running);
        cx.notify();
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

fn begin(title: String, into: Option<Location>, progress: Arc<Progress>, cx: &mut App) -> usize {
    let jobs = yonder(cx).jobs.clone();
    jobs.update(cx, |jobs, cx| {
        jobs.next += 1;
        let now = Instant::now();
        jobs.list.push(Job {
            id: jobs.next,
            title,
            into,
            progress,
            started: now,
            ended: None,
            problems: Vec::new(),
            stopped: false,
            speed: 0.0,
            last: (now, 0),
        });
        let finished = jobs.list.iter().filter(|j| !j.is_running()).count();
        if finished > 20
            && let Some(at) = jobs.list.iter().position(|j| !j.is_running())
        {
            jobs.list.remove(at);
        }
        jobs.tick(cx);
        cx.notify();
        jobs.next
    })
}

/// Copies, moves or deletes, and shows how it goes.
pub fn start(order: Order, cx: &mut App) {
    start_then(order, None, cx)
}

pub fn start_then(order: Order, then: Option<Then>, cx: &mut App) {
    if order.items.is_empty() {
        return;
    }
    let (doing, done) = match order.action {
        Work::Copy => ("Copying", "Copied"),
        Work::Move => ("Moving", "Moved"),
        Work::Trash => ("Moving to the trash:", "Moved to the trash:"),
        Work::Delete => ("Deleting", "Deleted"),
    };
    let what = named(&order.items);
    let mut title = format!("{doing} {what}");
    if let Some(into) = &order.into {
        title += &format!(" to {}", yonder(cx).name_of(into));
    }
    let progress = Arc::new(Progress::default());
    let id = begin(title, order.into.clone(), progress.clone(), cx);
    let (hub, asker) = (yonder(cx).hub.clone(), yonder(cx).asker());
    let mut changed: Vec<Location> = order.into.iter().cloned().collect();
    if order.action != Work::Copy {
        changed.extend(order.items.iter().filter_map(Location::parent));
    }
    changed.sort();
    changed.dedup();
    let action = order.action;
    let work = off(move || {
        let judge = |clash: &ops::Clash| {
            let (tx, rx) = crossbeam_channel::bounded(1);
            asker.unbounded_send(Asking::Clash(Box::new(clash.clone()), tx)).ok()?;
            rx.recv().ok().flatten()
        };
        ops::run(&hub, &order, &progress, &judge)
    });
    cx.spawn(async move |cx| {
        let outcome = work.await;
        cx.update(|cx| {
            finished(id, action, &format!("{done} {what}"), &outcome, changed, then.is_none(), cx);
            if let Some(then) = then {
                then(&outcome, cx);
            }
        });
    })
    .detach();
}

fn finished(id: usize, action: Work, said: &str, outcome: &Outcome, changed: Vec<Location>, tell: bool, cx: &mut App) {
    let jobs = yonder(cx).jobs.clone();
    let mut took = Duration::ZERO;
    jobs.update(cx, |jobs, cx| {
        if let Some(job) = jobs.list.iter_mut().find(|j| j.id == id) {
            job.ended = Some(Instant::now());
            job.problems = outcome.problems.clone();
            job.stopped = outcome.stopped;
            took = job.started.elapsed();
        }
        let undo = undo_of(action, said, outcome);
        if tell && let Some(undo) = undo {
            jobs.undo.push(undo);
            if jobs.undo.len() > 50 {
                jobs.undo.remove(0);
            }
        }
        cx.emit(JobEvent::Changed(changed));
        if matches!(action, Work::Copy | Work::Move) {
            cx.emit(JobEvent::Arrived(outcome.done.iter().filter_map(|(_, to)| to.clone()).collect()));
        }
        cx.notify();
    });
    if !tell && outcome.problems.is_empty() {
        return;
    }
    if let Some((place, problem)) = outcome.problems.first() {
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
        if took > Duration::from_secs(20) && cx.active_window().is_none() && !cx.is_test() {
            let note = SystemNotification {
                title: "Yonder".into(),
                body: said.to_string().into(),
                tag: format!("job-{id}").into(),
                actions: Vec::new(),
            };
            cx.show_system_notification(note);
        }
    }
}

fn undo_of(action: Work, what: &str, outcome: &Outcome) -> Option<Undo> {
    // What replaced something else can't be taken apart again.
    if outcome.done.is_empty() || outcome.mixed > 0 {
        return None;
    }
    let what = what.to_string();
    match action {
        Work::Copy => {
            let items = outcome.done.iter().filter_map(|(_, to)| to.clone()).collect();
            Some(Undo::Remove { items, what })
        }
        Work::Move | Work::Trash => {
            let items: Vec<_> =
                outcome.done.iter().filter_map(|(from, to)| Some((to.clone()?, from.clone()))).collect();
            (items.len() == outcome.done.len()).then_some(Undo::PutBack { items, what })
        }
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
            start_then(Order { action: Work::Trash, items, into: None }, Some(then), cx);
        }
        Undo::PutBack { items, what } => {
            let hub = yonder(cx).hub.clone();
            let mut changed: Vec<_> = items.iter().flat_map(|(a, b)| [a.parent(), b.parent()]).flatten().collect();
            changed.sort();
            changed.dedup();
            let count = items.len();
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
    let order = Order { action: Work::Move, items: vec![now.clone()], into: Some(into.clone()) };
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

//! One open folder: what is in it, what is selected, and where it has been. How it looks is in `folder_view`.

use crate::input::{Input, InputEvent};
use crate::jobs::{JobEvent, Jobs};
use crate::state::{self, Tone, Yonder, change_state, off, toast, yonder};
use gpui::{prelude::*, *};
use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::{Duration, Instant};
use yonder_core::config::{Files, Layout, View};
use yonder_core::filter::{self, About, Filter};
use yonder_core::fs::{Fs, Space, is_stopped};
use yonder_core::git::{self, Mark, Status};
use yonder_core::index::Index;
use yonder_core::ops::Clash;
use yonder_core::sort::{Sort, SortKey};
use yonder_core::ssh::Lane;
use yonder_core::tags::{Tag, Tags};
use yonder_core::tree::{self, Branches};
use yonder_core::{Entry, Kind, Listing, Location, Source, text, walk};

/// What went wrong with opening a folder.
#[derive(Clone, Debug)]
pub struct Problem {
    pub text: String,
    /// An administrator might be let in.
    pub denied: bool,
    /// macOS keeps Yonder out, and a switch in the system's settings would change that.
    pub private: bool,
    pub lost: bool,
}

/// How a folder is reached, which decides about the history.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Way {
    New,
    Back,
    Forward,
    Again,
}

/// Whose sizes to work out
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Which {
    /// The selected folders, or all if none is
    Chosen,
    /// Those whose sizes nobody knows yet
    Unknown,
}

struct Loaded {
    place: Location,
    trunk: Arc<Listing>,
    /// What is in the folders that are open in a tree
    branches: Branches,
    /// All of it together
    listing: Arc<Listing>,
    sorted: Vec<u32>,
    space: Option<Space>,
    fs: Arc<dyn Fs>,
    /// The path was a file's, and this is its name.
    file: Option<OsString>,
}

pub struct Loading {
    pub place: Location,
    pub since: Instant,
    _task: Task<()>,
}

pub struct Renaming {
    pub name: OsString,
    pub input: Entity<Input>,
    _events: Subscription,
}

/// What is known about the files here besides what the folder says
struct Known<'a> {
    git: Option<&'a Status>,
    gits: &'a HashMap<OsString, Status>,
    tags: Option<&'a HashMap<String, Tag>>,
    all: &'a Tags,
    place: &'a Location,
}

impl About for Known<'_> {
    fn mark(&self, name: &OsStr) -> Option<Mark> {
        match tree::folder_of(name) {
            None => self.git?.mark(name),
            Some(folder) => self.gits.get(folder)?.mark(tree::leaf(name)),
        }
    }
    fn tag(&self, name: &OsStr) -> Option<&Tag> {
        match tree::folder_of(name) {
            None => self.tags?.get(name.to_str()?),
            Some(folder) => self.all.within(&self.place.join(folder))?.get(tree::leaf(name).to_str()?),
        }
    }
}

/// A folder beside the one that is shown, in columns
pub struct Near {
    pub listing: Arc<Listing>,
    pub order: Vec<u32>,
    pub scroll: UniformListScrollHandle,
    /// What was last brought into sight
    pub marked: Option<OsString>,
    pub problem: Option<String>,
    fresh: bool,
    asked: bool,
}

pub enum FolderEvent {
    /// Somewhere else is shown now, or in another way.
    Moved,
    /// Another file is under the cursor.
    Cursor,
}

pub struct Folder {
    place: Location,
    pub fs: Option<Arc<dyn Fs>>,
    pub listing: Arc<Listing>,
    sorted: Arc<Vec<u32>>,
    /// What is shown, as places in the listing
    pub order: Vec<u32>,
    selected: Vec<bool>,
    pub picked: usize,
    pub picked_bytes: u64,
    /// Places in `order`
    pub cursor: Option<usize>,
    anchor: Option<usize>,
    pub sort: Sort,
    pub layout: Layout,
    pub hidden: bool,
    /// How many files there are that would only show with `hidden`
    pub hidden_files: usize,
    pub filter: Entity<Input>,
    filtering: Filter,
    pub loading: Option<Loading>,
    pub problem: Option<Problem>,
    back: Vec<Location>,
    forward: Vec<Location>,
    /// Which file was under the cursor when a folder was left
    left_at: HashMap<Location, OsString>,
    pub focus: FocusHandle,
    pub scroll: UniformListScrollHandle,
    pub renaming: Option<Renaming>,
    /// Sizes of folders, once measured, by their place in the listing
    pub sizes: Vec<Option<u64>>,
    measuring: Option<Arc<AtomicBool>>,
    pub space: Option<Space>,
    /// What Git says about this folder, if it is part of a project
    pub git: Option<Arc<Status>>,
    /// The same about the folders that are open in a tree
    gits: HashMap<OsString, Status>,
    git_busy: bool,
    git_again: bool,
    /// When it was last read, how long that took, and the next time if that has to wait
    read_at: Instant,
    took: Duration,
    following: Option<Task<()>>,
    git_asked: Option<Instant>,
    typed: (String, Option<Instant>),
    /// Counts folder changes, so that each gets its own little movement
    pub turn: usize,
    pub deeper: bool,
    pub columns: usize,
    pub rows_in_sight: usize,
    /// How many files are below each other where names flow from one column into the next
    pub in_column: usize,
    /// What is in this folder, without what is in others
    trunk: Arc<Listing>,
    branches: Branches,
    pub near: HashMap<Location, Near>,
    /// Shows what is under the cursor, in columns and in the gallery
    pub peek: Option<Entity<crate::look::Quick>>,
    /// For what scrolls sideways, and whether the cursor has to be brought into sight
    pub side: ScrollHandle,
    pub reveal: bool,
    again: bool,
    wanted: Option<Vec<OsString>>,
    rename_when_there: Option<OsString>,
    /// The next change of place is to a saved view, which brings its own filter.
    keep_filter: bool,
    _subscriptions: Vec<Subscription>,
    _refresher: Task<()>,
}

impl EventEmitter<FolderEvent> for Folder {}

impl Focusable for Folder {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

/// Above this many entries, sorting is left to other threads.
const MANY: usize = 20_000;

impl Folder {
    pub fn new(view: &View, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let filter = cx.new(|cx| Input::new("Filter this folder", "Filter", window, cx));
        filter.update(cx, |f, cx| f.set_text(view.filter.clone(), cx));
        let filtered = cx.subscribe_in(&filter, window, |this: &mut Self, _, event, window, cx| match event {
            InputEvent::Changed => this.filter_changed(cx),
            InputEvent::Submitted => {
                if this.cursor.is_none() && !this.order.is_empty() {
                    this.pick_only(0, cx);
                }
                window.focus(&this.focus, cx);
            }
            InputEvent::Left => {}
        });
        let jobs = yonder(cx).jobs.clone();
        let done = cx.subscribe(&jobs, |this: &mut Self, _: Entity<Jobs>, event, cx| match event {
            JobEvent::Changed(places) => {
                if this.dirs().iter().any(|d| places.iter().any(|p| p.is_same_place(d))) {
                    this.near.values_mut().for_each(|n| n.fresh = false);
                    this.refresh(cx);
                }
            }
            JobEvent::Arrived(items) => {
                let here = items.iter().filter(|i| i.parent().is_some_and(|p| p.is_same_place(&this.place)));
                let names: Vec<_> = here.filter_map(|i| i.path.file_name().map(OsStr::to_os_string)).collect();
                if !names.is_empty() {
                    this.wanted = Some(names);
                }
            }
        });
        let handle = cx.weak_entity();
        cx.global_mut::<Yonder>().open.push(handle);
        cx.on_release(|this, cx| {
            if this.place.source.is_root() {
                crate::jobs::end_rights_later(this.place.source.clone(), cx);
            }
        })
        .detach();
        let refresher = cx.spawn(async move |this, cx| {
            loop {
                let seconds = cx.update(|cx| yonder(cx).settings.ssh.refresh_seconds);
                cx.background_executor()
                    .timer(Duration::from_secs(if seconds == 0 { 10 } else { seconds as u64 }))
                    .await;
                let look = |this: &mut Self, cx: &mut Context<Self>| {
                    // Servers don't tell when something changes, so look now and then, but only while someone is watching.
                    if seconds > 0
                        && this.place.source.is_remote()
                        // Each look at a storage is paid for.
                        && !this.place.source.is_storage()
                        && this.problem.is_none()
                        && cx.active_window().is_some()
                    {
                        this.refresh(cx);
                    }
                };
                if this.update(cx, look).is_err() {
                    break;
                }
            }
        });
        let mut this = Self {
            place: view.place.clone(),
            fs: None,
            listing: Arc::default(),
            sorted: Arc::default(),
            order: Vec::new(),
            selected: Vec::new(),
            picked: 0,
            picked_bytes: 0,
            cursor: None,
            anchor: None,
            sort: Sort { folders_first: yonder(cx).settings.files.folders_first, ..view.sort },
            layout: view.layout,
            hidden: view.hidden,
            hidden_files: 0,
            filter,
            filtering: Filter::parse(&view.filter, text::now()),
            loading: None,
            problem: None,
            back: Vec::new(),
            forward: Vec::new(),
            left_at: HashMap::new(),
            focus: cx.focus_handle(),
            scroll: UniformListScrollHandle::new(),
            renaming: None,
            sizes: Vec::new(),
            measuring: None,
            space: None,
            git: None,
            gits: HashMap::new(),
            git_busy: false,
            git_again: false,
            read_at: Instant::now(),
            took: Duration::ZERO,
            following: None,
            git_asked: None,
            typed: (String::new(), None),
            turn: 0,
            deeper: true,
            columns: 1,
            rows_in_sight: 20,
            in_column: 1,
            trunk: Arc::default(),
            branches: Branches::new(),
            near: HashMap::new(),
            peek: None,
            side: ScrollHandle::new(),
            reveal: true,
            again: false,
            wanted: None,
            rename_when_there: None,
            keep_filter: false,
            _subscriptions: vec![filtered, done],
            _refresher: refresher,
        };
        this.open(view.place.clone(), Way::Again, None, cx);
        this
    }

    pub fn place(&self) -> &Location {
        &self.place
    }

    /// Where it is, or where it is going.
    pub fn heading(&self) -> &Location {
        self.loading.as_ref().map_or(&self.place, |l| &l.place)
    }

    pub fn view(&self, name: String, cx: &App) -> View {
        View {
            name,
            place: self.place.clone(),
            layout: self.layout,
            sort: self.sort,
            filter: self.filter.read(cx).text().to_string(),
            hidden: self.hidden,
        }
    }

    /// Shows a saved view here.
    pub fn show_view(&mut self, view: &View, cx: &mut Context<Self>) {
        self.sort = Sort { folders_first: self.sort.folders_first, ..view.sort };
        self.layout = view.layout;
        self.hidden = view.hidden;
        self.filter.update(cx, |f, cx| f.set_text(view.filter.clone(), cx));
        self.filtering = Filter::parse(&view.filter, text::now());
        self.keep_filter = true;
        self.open(view.place.clone(), Way::New, None, cx);
    }

    pub fn can_go_back(&self) -> bool {
        !self.back.is_empty()
    }

    pub fn can_go_forward(&self) -> bool {
        !self.forward.is_empty()
    }

    // ---- Going places

    pub fn go(&mut self, place: Location, cx: &mut Context<Self>) {
        self.open(place, Way::New, None, cx);
    }

    pub fn go_and_select(&mut self, place: Location, name: OsString, cx: &mut Context<Self>) {
        self.open(place, Way::New, Some(vec![name]), cx);
    }

    pub fn go_back(&mut self, cx: &mut Context<Self>) {
        if let Some(place) = self.back.last().cloned() {
            self.open(place, Way::Back, None, cx);
        }
    }

    pub fn go_forward(&mut self, cx: &mut Context<Self>) {
        if let Some(place) = self.forward.last().cloned() {
            self.open(place, Way::Forward, None, cx);
        }
    }

    pub fn go_up(&mut self, cx: &mut Context<Self>) {
        // From where it is going, so that pressing twice goes up twice, however slow the server is.
        let mut from = self.heading().clone();
        if !from.path.has_root()
            && let Some(fs) = yonder(cx).hub.open(&from.source)
        {
            from.path = fs.resolve(&from.path);
        }
        if let Some(parent) = from.parent() {
            let name = from.path.file_name().map(OsStr::to_os_string);
            self.open(parent, Way::New, name.map(|n| vec![n]), cx);
        }
    }

    /// All the way up, to `/`
    pub fn go_top(&mut self, cx: &mut Context<Self>) {
        self.go(top(self.heading()), cx);
    }

    /// Something changed in it, so it is read again. Where that never ends, such as in a program's cache, reading may
    /// only take a small part of the time, and still less while nobody works with Yonder.
    pub fn follow(&mut self, cx: &mut Context<Self>) {
        if self.following.is_some() {
            return;
        }
        let rest = match cx.active_window() {
            Some(_) => self.took * 10,
            None => (self.took * 100).max(Duration::from_secs(2)),
        };
        let wait = (self.read_at + rest.min(Duration::from_secs(60))).saturating_duration_since(Instant::now());
        if wait.is_zero() {
            return self.refresh(cx);
        }
        self.following = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(wait).await;
            let _ = this.update(cx, |this, cx| {
                this.following = None;
                this.refresh(cx);
            });
        }));
    }

    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.loading.is_some() {
            self.again = true;
            return;
        }
        self.open(self.place.clone(), Way::Again, None, cx);
    }

    fn open(&mut self, place: Location, way: Way, select: Option<Vec<OsString>>, cx: &mut Context<Self>) {
        if let Some(names) = select {
            self.wanted = Some(names);
        }
        if way != Way::Again {
            // A folder that was here before is shown at once and brought up to date afterwards.
            let known = cx.global_mut::<Yonder>().folders.get(&place);
            if let Some(listing) = known.filter(|l| l.len() < MANY) {
                let sorted = sorted(&listing, self.sort, &[]);
                let fs = yonder(cx).hub.open(&place.source);
                self.arrive(place.clone(), way, cx);
                self.fs = fs;
                self.trunk = listing.clone();
                self.take(listing, sorted, cx);
                self.load(place, Way::Again, cx);
                return;
            }
        }
        self.load(place, way, cx);
    }

    fn load(&mut self, place: Location, way: Way, cx: &mut Context<Self>) {
        let (hub, sort, target) = (yonder(cx).hub.clone(), self.sort, place.clone());
        let old_sizes = if way == Way::Again { self.sizes.clone() } else { Vec::new() };
        let open = if way == Way::Again { self.branches.keys().cloned().collect() } else { Vec::new() };
        let work = off(move || load(&hub, &target, sort, &old_sizes, open));
        let task = cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                let went = this.loading.take();
                this.read_at = Instant::now();
                this.took = went.as_ref().map_or(Duration::ZERO, |l| l.since.elapsed());
                match result {
                    Ok(loaded) => this.loaded(loaded, way, cx),
                    Err(problem) => {
                        if way != Way::Again {
                            this.arrive(went.map_or_else(|| this.place.clone(), |l| l.place), way, cx);
                        }
                        // What was there may still be useful, but it must be clear that it is old.
                        if way != Way::Again || !problem.lost {
                            this.trunk = Arc::default();
                            this.branches.clear();
                            this.take(Arc::default(), Vec::new(), cx);
                        }
                        this.fs = None;
                        this.problem = Some(problem);
                    }
                }
                if std::mem::take(&mut this.again) {
                    this.refresh(cx);
                }
                cx.notify();
            });
        });
        self.loading = Some(Loading { place, since: Instant::now(), _task: task });
        // Only shows that it's loading if that takes long enough to notice.
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(130)).await;
            let _ = this.update(cx, |_, cx| cx.notify());
        })
        .detach();
    }

    fn loaded(&mut self, loaded: Loaded, way: Way, cx: &mut Context<Self>) {
        cx.global_mut::<Yonder>().folders.put(loaded.place.clone(), loaded.trunk.clone());
        if way != Way::Again || loaded.place != self.place {
            self.arrive(loaded.place, way, cx);
        }
        if let Some(name) = loaded.file {
            self.wanted = Some(vec![name]);
        }
        self.problem = None;
        self.fs = Some(loaded.fs);
        self.space = loaded.space;
        self.trunk = loaded.trunk;
        // Folders that were opened or closed meanwhile are as the person wants them.
        let asked: Vec<_> = self.branches.keys().cloned().collect();
        let same = way != Way::Again || asked.iter().eq(loaded.branches.keys());
        if same {
            self.branches = loaded.branches;
        }
        if way == Way::Again && !self.place.source.is_remote() {
            self.near.values_mut().for_each(|n| n.fresh = false);
        }
        if !same {
            self.regraft(cx);
            return self.look_at_git(cx);
        }
        let changed = !loaded.listing.same_as(&self.listing) || self.sorted.len() != loaded.sorted.len();
        if let Some(index) = yonder(cx).index.as_ref().filter(|_| changed && self.place.source == Source::LOCAL) {
            index.seen(&self.place.path, &self.trunk);
        }
        if self.wanted.is_some() || changed {
            self.take(loaded.listing, loaded.sorted, cx);
        }
        // On a server, an unchanged folder is asked about less often.
        let asked =
            self.git_asked.is_some_and(|t| t.elapsed() < Duration::from_secs(if self.git.is_some() { 15 } else { 60 }));
        if changed || !self.place.source.is_remote() || !asked {
            self.look_at_git(cx);
        }
        self.know_sizes(cx);
        if yonder(cx).settings.files.folder_sizes && way != Way::Again && !self.place.source.is_remote() {
            self.measure(Which::Unknown, cx);
        }
    }

    /// Changes the place, and nothing about what is in it yet.
    fn arrive(&mut self, place: Location, way: Way, cx: &mut Context<Self>) {
        if let Some(name) = self.name_at_cursor() {
            self.left_at.insert(self.place.clone(), name);
        }
        let old = std::mem::replace(&mut self.place, place);
        let same = old == self.place;
        if old.source.is_root() && old.source != self.place.source {
            crate::jobs::end_rights_later(old.source.clone(), cx);
        }
        match way {
            Way::New if !same => {
                self.back.push(old.clone());
                self.forward.clear();
            }
            Way::Back => {
                self.back.pop();
                self.forward.push(old.clone());
            }
            Way::Forward => {
                self.forward.pop();
                self.back.push(old.clone());
            }
            _ => {}
        }
        if self.back.len() > 200 {
            self.back.remove(0);
        }
        if self.wanted.is_none() {
            self.wanted = self.left_at.get(&self.place).map(|n| vec![n.clone()]);
        }
        if !same {
            self.deeper = self.place.is_inside(&old) || !old.is_inside(&self.place);
            self.turn += 1;
            self.renaming = None;
            self.typed = (String::new(), None);
            self.problem = None;
            self.space = None;
            // The branch stays in sight on the way through a project.
            if !self
                .git
                .as_ref()
                .is_some_and(|g| old.source == self.place.source && self.place.path.starts_with(&g.top))
            {
                self.git = None;
            }
            self.git_asked = None;
            self.stop_measuring();
            self.trunk = Arc::default();
            self.branches.clear();
            self.gits.clear();
            // Only the folders above and below are of any use from here.
            let here = self.place.clone();
            self.near.retain(|p, _| here.is_inside(p) || p.is_inside(&here));
            self.side = ScrollHandle::new();
            self.listing = Arc::default();
            self.selected.clear();
            self.sizes.clear();
            self.order.clear();
            self.cursor = None;
            self.anchor = None;
            if !std::mem::take(&mut self.keep_filter) && !self.filter.read(cx).text().is_empty() {
                self.filter.update(cx, |f, cx| f.set_text("", cx));
                self.filtering = Filter::default();
            }
        }
        let place = self.place.clone();
        change_state(|s| s.visited(&place), cx);
        cx.emit(FolderEvent::Moved);
        let this = cx.entity();
        cx.defer(move |cx| {
            let _hold = this;
            state::rewatch(cx)
        });
    }

    /// Takes new contents, and keeps the selection and the cursor on the same names.
    fn take(&mut self, listing: Arc<Listing>, sorted: Vec<u32>, cx: &mut Context<Self>) {
        let old = std::mem::replace(&mut self.listing, listing);
        let mut names: Vec<OsString> = Vec::new();
        let mut at_cursor = None;
        if let Some(wanted) = self.wanted.take() {
            at_cursor = wanted.first().cloned();
            names = wanted;
        } else {
            for (i, _) in self.selected.iter().enumerate().filter(|(_, s)| **s) {
                names.push(old.name(i).to_os_string());
            }
            if let Some(&i) = self.cursor.and_then(|c| self.order.get(c)) {
                at_cursor = Some(old.name(i as usize).to_os_string());
            }
        }
        self.hidden_files = self.listing.entries.iter().filter(|e| e.is_hidden()).count();
        let was = self.cursor;
        let sizes = std::mem::take(&mut self.sizes);
        self.sizes = vec![None; self.listing.len()];
        self.selected = vec![false; self.listing.len()];
        if !names.is_empty() || sizes.iter().any(Option::is_some) {
            let index: HashMap<&[u8], usize> =
                (0..self.listing.len()).map(|i| (self.listing.name_bytes(i), i)).collect();
            for name in &names {
                if let Some(&i) = index.get(name.as_encoded_bytes()) {
                    self.selected[i] = true;
                }
            }
            for (i, size) in sizes.iter().enumerate().filter(|(_, s)| s.is_some()) {
                if let Some(&new) = index.get(old.name_bytes(i)) {
                    self.sizes[new] = *size;
                }
            }
        }
        self.sorted = Arc::new(sorted);
        self.order = self.pick(cx);
        self.reveal = true;
        self.cursor = at_cursor.and_then(|n| self.find(&n));
        if self.cursor.is_none() && was.is_some() && !self.order.is_empty() {
            // The file went away: stay near where it was.
            self.cursor = was.map(|w| w.min(self.order.len() - 1));
        }
        self.anchor = self.cursor;
        self.count();
        if let Some(cursor) = self.cursor {
            self.scroll.scroll_to_item(cursor / self.columns.max(1), ScrollStrategy::Center);
        }
        cx.emit(FolderEvent::Cursor);
        cx.notify();
    }

    // ---- What is shown

    fn filter_changed(&mut self, cx: &mut Context<Self>) {
        self.filtering = Filter::parse(self.filter.read(cx).text(), text::now());
        self.arrange(cx);
        cx.emit(FolderEvent::Moved);
    }

    /// Sets the filter as if it had been typed.
    pub fn set_filter(&mut self, text: &str, cx: &mut Context<Self>) {
        self.filter.update(cx, |f, cx| f.set_text(text, cx));
        self.filter_changed(cx);
    }

    /// Colours, notes or marks have changed, which the filter may ask about.
    pub fn known_changed(&mut self, cx: &mut Context<Self>) {
        if self.filtering.asks_about() {
            self.arrange(cx);
        }
        cx.notify();
    }

    fn known<'a>(&'a self, cx: &'a App) -> Known<'a> {
        let all = &yonder(cx).tags;
        Known { git: self.git.as_deref(), gits: &self.gits, tags: all.within(&self.place), all, place: &self.place }
    }

    /// What fits the filter, in order
    fn pick(&self, cx: &App) -> Vec<u32> {
        filter::pick(&self.filtering, &self.listing, &self.sorted, self.hidden, &self.known(cx))
    }

    pub fn mark_of(&self, index: usize) -> Option<Mark> {
        let name = self.listing.name(index);
        match tree::folder_of(name) {
            None => self.git.as_ref()?.mark(name),
            Some(folder) => self.gits.get(folder)?.mark(self.listing.leaf(index)),
        }
    }

    pub fn tag_of<'a>(&self, index: usize, cx: &'a App) -> Option<&'a Tag> {
        let (name, tags) = (self.listing.name(index), &yonder(cx).tags);
        let tags = match tree::folder_of(name) {
            None => tags.within(&self.place),
            Some(folder) => tags.within(&self.place.join(folder)),
        };
        tags?.get(self.listing.leaf(index).to_str()?)
    }

    /// Where Git writes down what is added and which branch it is, for a project on this computer.
    pub fn git_dir(&self) -> Option<std::path::PathBuf> {
        let git = self.git.as_ref().filter(|_| self.place.source == yonder_core::Source::LOCAL)?;
        Some(git.top.join(".git"))
    }

    /// Asks Git what is new and changed here.
    pub fn look_at_git(&mut self, cx: &mut Context<Self>) {
        if !yonder(cx).settings.files.git || self.place.source.is_storage() {
            if self.git.take().is_some() {
                self.known_changed(cx);
            }
            return;
        }
        // Large projects take their time, and asking twice at once would only make it longer.
        if self.git_busy {
            self.git_again = true;
            return;
        }
        self.git_busy = true;
        self.git_asked = Some(Instant::now());
        let (hub, place) = (yonder(cx).hub.clone(), self.place.clone());
        let asked = place.clone();
        let open: Vec<OsString> = self.branches.keys().take(40).cloned().collect();
        let work = off(move || {
            let about = |place: &Location| git::status(&hub, place).ok().flatten();
            let gits: HashMap<_, _> =
                open.into_iter().filter_map(|f| about(&place.join(&f)).map(|status| (f, status))).collect();
            (about(&place), gits)
        });
        cx.spawn(async move |this, cx| {
            let (found, gits) = work.await;
            let _ = this.update(cx, |this, cx| {
                this.git_busy = false;
                let again = std::mem::take(&mut this.git_again);
                if this.place != asked {
                    return this.look_at_git(cx);
                }
                let top = |git: Option<&Status>| git.map(|g| g.top.clone());
                let moved = top(this.git.as_deref()) != top(found.as_ref());
                if this.git.as_deref() != found.as_ref() || this.gits != gits {
                    (this.git, this.gits) = (found.map(Arc::new), gits);
                    this.known_changed(cx);
                }
                if moved {
                    let this = cx.entity();
                    cx.defer(move |cx| {
                        let _hold = this;
                        state::rewatch(cx)
                    });
                }
                if again {
                    this.look_at_git(cx);
                }
            });
        })
        .detach();
    }

    pub fn is_filtered(&self) -> bool {
        !self.filtering.is_empty()
    }

    /// Filters again, and keeps the cursor on its file if that is still there.
    fn arrange(&mut self, cx: &mut Context<Self>) {
        let name = self.name_at_cursor();
        self.order = self.pick(cx);
        self.reveal = true;
        self.cursor = name.and_then(|n| self.find(&n)).or((!self.order.is_empty() && self.is_filtered()).then_some(0));
        self.anchor = self.cursor;
        // What can't be seen isn't selected: deleting it would be a nasty surprise.
        let mut seen = vec![false; self.selected.len()];
        for &i in &self.order {
            seen[i as usize] = self.selected[i as usize];
        }
        self.selected = seen;
        self.count();
        if let Some(cursor) = self.cursor {
            self.scroll.scroll_to_item(cursor / self.columns.max(1), ScrollStrategy::Center);
        }
        cx.notify();
    }

    pub fn clear_filter(&mut self, cx: &mut Context<Self>) {
        self.filter.update(cx, |f, cx| f.set_text("", cx));
        self.filter_changed(cx);
    }

    pub fn sort_by(&mut self, key: SortKey, cx: &mut Context<Self>) {
        self.sort = self.sort.by(key);
        self.resort(cx);
        cx.emit(FolderEvent::Moved);
    }

    fn resort(&mut self, cx: &mut Context<Self>) {
        let (listing, sort, sizes) = (self.listing.clone(), self.sort, self.sizes.clone());
        if listing.len() < MANY {
            self.sorted = Arc::new(sorted(&listing, sort, &sizes));
            return self.arrange(cx);
        }
        let same = listing.clone();
        let work = off(move || sorted(&listing, sort, &sizes));
        cx.spawn(async move |this, cx| {
            let sorted = work.await;
            let _ = this.update(cx, |this, cx| {
                if Arc::ptr_eq(&this.listing, &same) && this.sort == sort {
                    this.sorted = Arc::new(sorted);
                    this.arrange(cx);
                }
            });
        })
        .detach();
    }

    pub fn set_hidden(&mut self, hidden: bool, cx: &mut Context<Self>) {
        self.hidden = hidden;
        self.arrange(cx);
        cx.emit(FolderEvent::Moved);
    }

    pub fn set_layout(&mut self, layout: Layout, cx: &mut Context<Self>) {
        if !self.branches.is_empty() && layout != Layout::Tree {
            self.branches.clear();
            self.gits.clear();
            self.regraft(cx);
        }
        self.layout = layout;
        self.reveal = true;
        self.near.clear();
        self.peek = None;
        self.rewatch(cx);
        self.turn += 1;
        cx.emit(FolderEvent::Moved);
        cx.notify();
    }

    pub fn settings_changed(&mut self, old: &Files, cx: &mut Context<Self>) {
        let new = &yonder(cx).settings.files;
        let (hidden, first, sizes, git) = (new.show_hidden, new.folders_first, new.folder_sizes, new.git);
        if git != old.git {
            self.look_at_git(cx);
        }
        if hidden != old.show_hidden {
            self.set_hidden(hidden, cx);
        }
        if first != old.folders_first {
            self.sort.folders_first = first;
            self.resort(cx);
        }
        if sizes && !old.folder_sizes && !self.place.source.is_remote() {
            self.measure(Which::Unknown, cx);
        }
    }

    // ---- The files

    pub fn entry(&self, row: usize) -> Option<(usize, Entry)> {
        let i = *self.order.get(row)? as usize;
        Some((i, self.listing.entries[i]))
    }

    pub fn location(&self, index: usize) -> Location {
        self.place.join(self.listing.name(index))
    }

    fn find(&self, name: &OsStr) -> Option<usize> {
        let i = self.listing.find(name)? as u32;
        self.order.iter().position(|&o| o == i)
    }

    fn name_at_cursor(&self) -> Option<OsString> {
        let (i, _) = self.entry(self.cursor?)?;
        Some(self.listing.name(i).to_os_string())
    }

    pub fn at_cursor(&self) -> Option<(Location, Entry)> {
        let (i, entry) = self.entry(self.cursor?)?;
        Some((self.location(i), entry))
    }

    pub fn is_selected(&self, index: usize) -> bool {
        self.selected.get(index).copied().unwrap_or(false)
    }

    /// The selected files in the order shown, or the one under the cursor.
    pub fn chosen(&self) -> Vec<(Location, Entry)> {
        if self.picked == 0 {
            return self.at_cursor().into_iter().collect();
        }
        let picked = self.order.iter().map(|&i| i as usize).filter(|&i| self.selected[i]);
        picked.map(|i| (self.location(i), self.listing.entries[i])).collect()
    }

    /// What is selected, if it is only one thing
    pub fn the_one(&self) -> Option<(Location, Entry)> {
        (self.picked == 1).then(|| self.chosen().pop()).flatten()
    }

    pub fn chosen_places(&self) -> Vec<Location> {
        self.chosen().into_iter().map(|(l, _)| l).collect()
    }

    fn count(&mut self) {
        (self.picked, self.picked_bytes) = (0, 0);
        for (i, _) in self.selected.iter().enumerate().filter(|(_, s)| **s) {
            let entry = &self.listing.entries[i];
            self.picked += 1;
            self.picked_bytes += if entry.is_dir() { self.sizes[i].unwrap_or(0) } else { entry.size };
        }
    }

    // ---- Selecting

    pub fn pick_only(&mut self, row: usize, cx: &mut Context<Self>) {
        self.selected.fill(false);
        if let Some((i, _)) = self.entry(row) {
            self.selected[i] = true;
            self.cursor = Some(row);
        }
        self.anchor = self.cursor;
        self.count();
        self.moved_cursor(cx);
    }

    pub fn toggle(&mut self, row: usize, cx: &mut Context<Self>) {
        if let Some((i, _)) = self.entry(row) {
            self.selected[i] = !self.selected[i];
            self.cursor = Some(row);
            self.anchor = Some(row);
        }
        self.count();
        self.moved_cursor(cx);
    }

    pub fn extend_to(&mut self, row: usize, cx: &mut Context<Self>) {
        let anchor = self.anchor.unwrap_or(row);
        self.selected.fill(false);
        for r in anchor.min(row)..=anchor.max(row) {
            if let Some((i, _)) = self.entry(r) {
                self.selected[i] = true;
            }
        }
        self.anchor = Some(anchor);
        self.cursor = Some(row);
        self.count();
        self.moved_cursor(cx);
    }

    pub fn select_all(&mut self, cx: &mut Context<Self>) {
        for &i in &self.order {
            self.selected[i as usize] = true;
        }
        self.count();
        cx.notify();
    }

    pub fn select_none(&mut self, cx: &mut Context<Self>) {
        self.typed = (String::new(), None);
        self.selected.fill(false);
        self.count();
        cx.notify();
    }

    pub fn invert(&mut self, cx: &mut Context<Self>) {
        for &i in &self.order {
            self.selected[i as usize] = !self.selected[i as usize];
        }
        self.count();
        cx.notify();
    }

    fn moved_cursor(&mut self, cx: &mut Context<Self>) {
        self.reveal = true;
        if let Some(cursor) = self.cursor {
            self.scroll.scroll_to_item(cursor / self.columns.max(1), ScrollStrategy::Nearest);
        }
        cx.emit(FolderEvent::Cursor);
        cx.notify();
    }

    /// Moves the cursor by so many files, and takes the selection along or lets it grow.
    /// To the first or the last file
    pub fn jump(&mut self, last: bool, extend: bool, cx: &mut Context<Self>) {
        if !self.order.is_empty() {
            let to = if last { self.order.len() - 1 } else { 0 };
            if extend { self.extend_to(to, cx) } else { self.pick_only(to, cx) }
        }
    }

    pub fn step(&mut self, by: isize, extend: bool, cx: &mut Context<Self>) {
        if self.order.is_empty() {
            return;
        }
        let last = self.order.len() - 1;
        let to = match self.cursor {
            None => {
                if by < 0 {
                    last
                } else {
                    0
                }
            }
            Some(c) => {
                let to = c.saturating_add_signed(by).min(last);
                // In a grid, going down from the last row but one must not jump sideways.
                if self.columns > 1 && by.unsigned_abs() >= self.columns && c.checked_add_signed(by).is_none() {
                    c
                } else {
                    to
                }
            }
        };
        if extend { self.extend_to(to, cx) } else { self.pick_only(to, cx) }
    }

    pub fn mark(&mut self, cx: &mut Context<Self>) {
        if let Some(cursor) = self.cursor {
            self.toggle(cursor, cx);
            if cursor + 1 < self.order.len() {
                self.cursor = Some(cursor + 1);
                self.moved_cursor(cx);
            }
        }
    }

    /// Jumps to the file whose name starts with what is being typed.
    pub fn type_to_find(&mut self, typed: &str, cx: &mut Context<Self>) {
        let now = Instant::now();
        let going_on = self.typed.1.is_some_and(|t| now - t < Duration::from_millis(900));
        if !going_on {
            self.typed.0.clear();
        }
        self.typed.0.push_str(&typed.to_lowercase());
        self.typed.1 = Some(now);
        // The same letter again goes on to the next file with it.
        let letters = &self.typed.0;
        let first = letters.chars().next().unwrap_or_default();
        let same = letters.chars().count() > 1 && letters.chars().all(|c| c == first);
        let start = self.cursor.map_or(0, |c| if same { c + 1 } else { c });
        let wanted = if same { first.to_string() } else { letters.clone() };
        let n = self.order.len();
        let fits = |row: &usize| {
            let name = self.listing.leaf(self.order[*row] as usize).to_string_lossy().to_lowercase();
            name.starts_with(&wanted)
        };
        if let Some(row) = (start..n).chain(0..start.min(n)).find(fits) {
            self.pick_only(row, cx);
        }
    }

    // ---- Names

    pub fn start_renaming(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((place, entry)) = self.at_cursor() else { return };
        if state::refuses(&place.source, cx) {
            return;
        }
        let Some(name) = self.name_at_cursor() else { return };
        let Some(shown) = tree::leaf(&name).to_str().map(str::to_string) else {
            return toast(Tone::Bad, "This name has characters that can't be typed here", None, cx);
        };
        let input = cx.new(|cx| Input::new("New name", "", window, cx));
        input.update(cx, |input, cx| {
            input.set_text(shown.clone(), cx);
            // The ending is rarely what is to be changed.
            let end = yonder_core::entry::extension(shown.as_bytes()).len();
            let end = if end > 0 && !entry.is_dir() { shown.len() - end - 1 } else { shown.len() };
            input.select(0..end, cx);
        });
        let events = cx.subscribe_in(&input, window, |this: &mut Self, input, event, window, cx| match event {
            InputEvent::Changed => {}
            InputEvent::Submitted => {
                let new = input.read(cx).text().to_string();
                this.finish_renaming(Some(new), window, cx);
            }
            InputEvent::Left => {
                let new = input.read(cx).text().to_string();
                this.finish_renaming(Some(new), window, cx);
            }
        });
        window.focus(&input.focus_handle(cx), cx);
        self.renaming = Some(Renaming { name, input, _events: events });
        cx.notify();
    }

    pub fn finish_renaming(&mut self, new: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(renaming) = self.renaming.take() else { return };
        if renaming.input.focus_handle(cx).is_focused(window) {
            window.focus(&self.focus, cx);
        }
        cx.notify();
        let old = tree::leaf(&renaming.name).to_str();
        let Some(new) = new.filter(|n| !n.is_empty() && old != Some(n)) else { return };
        if new.contains('/') || new == "." || new == ".." || (cfg!(windows) && new.contains(['\\', ':'])) {
            return toast(Tone::Bad, format!("“{new}” can't be a file's name"), None, cx);
        }
        let folder = tree::folder_of(&renaming.name);
        let becomes = folder.map_or_else(|| OsString::from(&new), |f| tree::below(f, OsStr::new(&new)));
        let (from, to) = (self.place.join(&renaming.name), self.place.join(&becomes));
        self.wanted = Some(vec![becomes]);
        let (a, b) = (from.clone(), to.clone());
        let what = format!("You don't have the rights to rename “{}”.", from.name());
        let work = state::small_change(&from, Lane::Browse, what, move |fs| fs.rename(&a.path, &b.path, false), cx);
        self.after(work, cx, move |_, source, cx| {
            let (from, to) = (from.with_root(source.is_root()), to.with_root(source.is_root()));
            let jobs = yonder(cx).jobs.clone();
            let what = format!("Renamed to “{new}”");
            state::change_tags(|tags| tags.moved(&[(from.clone(), to.clone())]), cx);
            jobs.update(cx, |jobs, _| jobs.undo.push(crate::jobs::Undo::PutBack { items: vec![(to, from)], what }));
        });
    }

    /// Waits for a small piece of work, then refreshes, or says what went wrong.
    fn after(
        &mut self,
        work: Task<(std::io::Result<()>, Source)>,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, &Source, &mut Context<Self>) + 'static,
    ) {
        cx.spawn(async move |this, cx| {
            let (result, source) = work.await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(()) => then(this, &source, cx),
                    Err(e) => this.didnt_work(&e, cx),
                }
                this.refresh(cx);
            });
        })
        .detach();
    }

    fn didnt_work(&mut self, e: &std::io::Error, cx: &mut Context<Self>) {
        self.wanted = None;
        // Whoever said no to doing it as administrator knows that it wasn't done.
        if !is_stopped(e) {
            toast(Tone::Bad, plain(e), None, cx);
        }
    }

    /// Makes a folder or an empty file with a free name, and lets the person type the real one.
    pub fn make(&mut self, dir: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.problem.is_some() || state::refuses(&self.place.source, cx) {
            return;
        }
        let base = if dir { "New folder" } else { "New file.txt" };
        let mut name = OsString::from(base);
        let mut n = 1;
        while self.listing.find(&name).is_some() {
            name = yonder_core::ops::copy_name(OsStr::new(base), n, dir);
            n += 1;
        }
        let place = self.place.join(&name);
        self.wanted = Some(vec![name.clone()]);
        let what = format!("You don't have the rights to make something new in “{}”.", self.place.name());
        let path = place.path.clone();
        let make = move |fs: &dyn Fs| if dir { fs.make_dir(&path) } else { fs.writer(&path, 0o644)?.finish() };
        let work = state::small_change(&place, Lane::Browse, what, make, cx);
        cx.spawn_in(window, async move |this, cx| {
            let (result, source) = work.await;
            let _ = this.update_in(cx, |this, window, cx| match result {
                Err(e) => this.didnt_work(&e, cx),
                Ok(()) => {
                    let jobs = yonder(cx).jobs.clone();
                    let made = place.with_root(source.is_root());
                    let what = format!("Made {}", made.name());
                    jobs.update(cx, |jobs, _| jobs.undo.push(crate::jobs::Undo::Remove { items: vec![made], what }));
                    // The name can be changed as soon as the new thing is in the list.
                    this.rename_when_there = Some(name);
                    this.refresh(cx);
                    this.name_new(window, cx);
                }
            });
        })
        .detach();
    }

    fn name_new(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.spawn_in(window, async move |this, cx| {
            for _ in 0..200 {
                cx.background_executor().timer(Duration::from_millis(15)).await;
                let done = this.update_in(cx, |this, window, cx| {
                    let Some(name) = this.rename_when_there.clone() else { return true };
                    if this.name_at_cursor().as_ref() != Some(&name) {
                        return false;
                    }
                    this.rename_when_there = None;
                    this.start_renaming(window, cx);
                    true
                });
                if done.unwrap_or(true) {
                    break;
                }
            }
        })
        .detach();
    }

    // ---- Sizes

    pub fn stop_measuring(&mut self) {
        if let Some(stop) = self.measuring.take() {
            stop.store(true, Relaxed);
        }
    }

    pub fn is_measuring(&self) -> bool {
        self.measuring.is_some()
    }

    /// What the index says about a folder, if it looked into all that is in it
    fn known_size(&self, index: &Index, i: usize) -> Option<u64> {
        let dir = self.listing.entries[i].kind == Kind::Dir;
        dir.then(|| index.sum(&self.location(i).path)).flatten().filter(|s| s.holes == 0).map(|s| s.bytes)
    }

    /// Takes the sizes that are known without any work.
    pub fn know_sizes(&mut self, cx: &mut Context<Self>) {
        let Some(index) = yonder(cx).index.clone().filter(|_| self.place.source == Source::LOCAL) else { return };
        let mut changed = false;
        for i in 0..self.listing.len() {
            // Elsewhere than on a Mac the index may be a bit behind.
            let better = self.sizes[i].is_none() || cfg!(target_os = "macos");
            if let Some(size) = self.known_size(&index, i).filter(|s| better && self.sizes[i] != Some(*s)) {
                self.sizes[i] = Some(size);
                changed = true;
            }
        }
        if changed {
            self.count();
            if self.sort.key == SortKey::Size {
                self.resort(cx);
            }
            cx.notify();
        }
    }

    /// Adds up what is in some folders.
    pub fn measure(&mut self, which: Which, cx: &mut Context<Self>) {
        self.stop_measuring();
        let Some(fs) = self.fs.clone() else { return };
        let wanted = |i: usize| {
            self.listing.entries[i].kind == Kind::Dir
                && match which {
                    Which::Unknown => self.sizes[i].is_none(),
                    Which::Chosen => self.picked == 0 || self.selected[i],
                }
        };
        let dirs: Vec<(usize, Location)> =
            self.order.iter().map(|&i| i as usize).filter(|&i| wanted(i)).map(|i| (i, self.location(i))).collect();
        if dirs.is_empty() {
            return;
        }
        let stop = Arc::new(AtomicBool::new(false));
        self.measuring = Some(stop.clone());
        let listing = self.listing.clone();
        let (tx, mut rx) = futures::channel::mpsc::unbounded();
        off(move || {
            for (i, dir) in dirs {
                let size = walk::measure(&*fs, &dir.path, &stop, &Default::default());
                if stop.load(Relaxed) || tx.unbounded_send((i, size.bytes)).is_err() {
                    break;
                }
            }
        })
        .detach();
        cx.spawn(async move |this, cx| {
            use futures::StreamExt;
            while let Some(first) = rx.next().await {
                let mut sizes = vec![first];
                cx.background_executor().timer(Duration::from_millis(60)).await;
                while let Ok(more) = rx.try_recv() {
                    sizes.push(more);
                }
                let kept = this.update(cx, |this, cx| {
                    let same = Arc::ptr_eq(&this.listing, &listing);
                    for (i, size) in sizes {
                        // The folder may have been read again meanwhile, with its files in other places.
                        let now = if same { Some(i) } else { this.listing.find(listing.name(i)) };
                        if let Some(now) = now {
                            this.sizes[now] = Some(size);
                        }
                    }
                    this.count();
                    cx.notify();
                });
                if kept.is_err() {
                    return;
                }
            }
            let _ = this.update(cx, |this, cx| {
                this.measuring = None;
                if this.sort.key == SortKey::Size {
                    this.resort(cx);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    // ---- Folders opened in a tree, and those beside this one

    /// Every folder whose contents are in sight
    pub fn dirs(&self) -> Vec<Location> {
        let open = self.branches.keys().map(|f| self.place.join(f));
        std::iter::once(self.place.clone()).chain(open).chain(self.near.keys().cloned()).collect()
    }

    fn rewatch(&self, cx: &mut Context<Self>) {
        let this = cx.entity();
        cx.defer(move |cx| {
            let _hold = this;
            state::rewatch(cx)
        });
    }

    pub fn is_unfolded(&self, index: usize) -> bool {
        !self.branches.is_empty() && self.branches.contains_key(self.listing.name(index))
    }

    /// Puts the open folders into the list again.
    fn regraft(&mut self, cx: &mut Context<Self>) {
        let listing = if self.branches.is_empty() {
            self.trunk.clone()
        } else {
            Arc::new(tree::graft(&self.trunk, &self.branches))
        };
        let sorted = sorted(&listing, self.sort, &[]);
        self.take(listing, sorted, cx);
        if self.sort.key == SortKey::Size && self.sizes.iter().any(Option::is_some) {
            self.resort(cx);
        }
    }

    /// Opens a folder where it is.
    pub fn unfold(&mut self, row: usize, cx: &mut Context<Self>) {
        let Some((i, _)) = self.entry(row).filter(|(i, e)| e.is_dir() && !self.is_unfolded(*i)) else { return };
        let (path, dir, here) = (self.listing.name(i).to_os_string(), self.location(i), self.place.clone());
        let hub = yonder(cx).hub.clone();
        let work = off(move || hub.fs(&dir.source, Lane::Browse)?.list(&dir.path));
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                if this.place != here || this.layout != Layout::Tree {
                    return;
                }
                match result {
                    Ok(listing) => {
                        this.branches.insert(path, Arc::new(listing));
                        this.regraft(cx);
                        this.rewatch(cx);
                        this.look_at_git(cx);
                    }
                    Err(e) => toast(Tone::Bad, plain(&e), None, cx),
                }
            });
        })
        .detach();
    }

    pub fn fold(&mut self, row: usize, cx: &mut Context<Self>) {
        let Some((i, _)) = self.entry(row) else { return };
        let path = self.listing.name(i).to_os_string();
        if self.branches.remove(&path).is_some() {
            let inside = tree::below(&path, OsStr::new(""));
            self.branches.retain(|f, _| !f.as_encoded_bytes().starts_with(inside.as_encoded_bytes()));
            // The cursor goes along with what it was in.
            let within = |name: &OsStr| name.as_encoded_bytes().starts_with(inside.as_encoded_bytes());
            if self.name_at_cursor().is_some_and(|n| within(&n)) {
                self.pick_only(row, cx);
            }
            self.regraft(cx);
            self.rewatch(cx);
        }
    }

    /// Into a folder, or out of it
    pub fn fold_sideways(&mut self, by: isize, cx: &mut Context<Self>) {
        let Some(row) = self.cursor else { return };
        let Some((i, entry)) = self.entry(row) else { return };
        match (by > 0, self.is_unfolded(i)) {
            (true, true) => self.step(1, false, cx),
            (true, false) if entry.is_dir() => self.unfold(row, cx),
            (false, true) => self.fold(row, cx),
            (false, false) => {
                let folder = tree::folder_of(self.listing.name(i)).map(OsStr::to_os_string);
                if let Some(row) = folder.and_then(|f| self.find(&f)) {
                    self.pick_only(row, cx);
                }
            }
            _ => {}
        }
    }

    /// Reads a folder beside this one if that wasn't done yet, or if something may have changed.
    pub fn look_beside(&mut self, place: &Location, cx: &mut Context<Self>) {
        let known = cx.global_mut::<Yonder>().folders.get(place);
        let (sort, hidden) = (self.sort, self.hidden);
        let arranged = move |listing: &Listing| {
            let order = sorted(listing, sort, &[]);
            filter::pick(&Filter::default(), listing, &order, hidden, &())
        };
        let near = self.near.entry(place.clone()).or_insert_with(|| {
            let listing = known.filter(|l| l.len() < MANY).unwrap_or_default();
            let order = arranged(&listing);
            let (scroll, marked) = (UniformListScrollHandle::new(), None);
            Near { listing, order, scroll, marked, problem: None, fresh: false, asked: false }
        });
        if near.fresh || near.asked {
            return;
        }
        near.asked = true;
        let (hub, place) = (yonder(cx).hub.clone(), place.clone());
        cx.spawn(async move |this, cx| {
            // Whoever runs through a list with the arrow keys doesn't want each folder read.
            cx.background_executor().timer(Duration::from_millis(50)).await;
            let wanted = this.update(cx, |this, _| this.near.contains_key(&place)).unwrap_or(false);
            if !wanted {
                return;
            }
            let dir = place.clone();
            let read = off(move || {
                let listing = hub.fs(&dir.source, Lane::Browse)?.list(&dir.path)?;
                let order = arranged(&listing);
                std::io::Result::Ok((Arc::new(listing), order))
            });
            let result = read.await;
            let _ = this.update(cx, |this, cx| {
                let Some(near) = this.near.get_mut(&place) else { return };
                (near.fresh, near.asked) = (true, false);
                match result {
                    Ok((listing, order)) => {
                        near.problem = None;
                        if near.order != order || !near.listing.same_as(&listing) {
                            (near.listing, near.order, near.marked) = (listing.clone(), order, None);
                        }
                        cx.global_mut::<Yonder>().folders.put(place, listing);
                    }
                    Err(e) => {
                        (near.listing, near.order) = Default::default();
                        near.problem = Some(plain(&e));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Lets what shows one file show the one under the cursor.
    pub fn peek(&mut self, cx: &mut Context<Self>) -> Entity<crate::look::Quick> {
        let quick = self.peek.get_or_insert_with(|| cx.new(|cx| crate::look::Quick::new(false, cx))).clone();
        let item = self.at_cursor();
        quick.update(cx, |quick, cx| quick.show(item, cx));
        quick
    }

    // ---- Administrator

    /// Opens this folder again with the rights of an administrator, or gives them back.
    pub fn toggle_admin(&mut self, cx: &mut Context<Self>) {
        let root = !self.place.source.is_root();
        let place = Location::new(self.place.source.with_root(root), self.place.path.clone());
        if !root {
            yonder(cx).hub.end_root(&self.place.source);
        }
        self.open(place, Way::New, None, cx);
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        self.stop_measuring();
    }
}

fn sorted(listing: &Listing, by: Sort, sizes: &[Option<u64>]) -> Vec<u32> {
    tree::order(listing, by, &|i| sizes.get(i as usize).copied().flatten())
}

fn load(
    hub: &yonder_core::ssh::Hub,
    place: &Location,
    by: Sort,
    sizes: &[Option<u64>],
    open: Vec<OsString>,
) -> Result<Loaded, Problem> {
    let problem = |e: std::io::Error, fs: Option<&Arc<dyn Fs>>| {
        let private = cfg!(target_os = "macos") && e.raw_os_error() == Some(1);
        Problem {
            denied: e.kind() == std::io::ErrorKind::PermissionDenied && !private,
            private,
            lost: fs.is_some_and(|f| f.lost().is_some()),
            text: plain(&e),
        }
    };
    let fs = hub.fs(&place.source, Lane::Browse).map_err(|e| problem(e, None))?;
    let mut path = fs.resolve(&place.path);
    let mut file = None;
    let listing = match fs.list(&path) {
        Ok(listing) => listing,
        // A path to a file means the file in its folder.
        Err(e) => match (fs.stat(&path, true), path.parent(), path.file_name()) {
            (Ok(meta), Some(parent), Some(name)) if meta.kind != Kind::Dir => {
                file = Some(name.to_os_string());
                let parent = parent.to_path_buf();
                let listing = fs.list(&parent).map_err(|e| problem(e, Some(&fs)))?;
                path = parent;
                listing
            }
            _ => return Err(problem(e, Some(&fs))),
        },
    };
    let (trunk, place) = (Arc::new(listing), Location::new(place.source.clone(), path));
    // A folder that can't be read any more closes.
    let read = |f: OsString| fs.list(&place.join(&f).path).ok().map(|l| (f, Arc::new(l)));
    let branches: Branches = open.into_iter().filter_map(read).collect();
    let listing = if branches.is_empty() { trunk.clone() } else { Arc::new(tree::graft(&trunk, &branches)) };
    let sorted = sorted(&listing, by, if sizes.len() == listing.len() { sizes } else { &[] });
    let space = fs.space(&place.path).ok();
    Ok(Loaded { place, trunk, branches, listing, sorted, space, fs, file })
}

/// The top of the disk or server that `place` is on
pub fn top(place: &Location) -> Location {
    let top = place.way().swap_remove(0);
    // Where `~` leads isn't known yet, but every server has a `/`.
    if top.path.has_root() { top } else { Location::new(top.source, "/") }
}

/// An error in words, without the number.
pub fn plain(e: &std::io::Error) -> String {
    yonder_core::fs::plain(e, &yonder_core::config::home())
}

/// For the question whether to replace something.
pub fn describe(clash: &Clash, new: bool) -> String {
    let meta = if new { &clash.new } else { &clash.old };
    let clock = text::Clock::default();
    match meta.kind {
        Kind::Dir => format!("Folder, changed {}", clock.date(meta.modified)),
        _ => format!("{}, changed {}", text::size(meta.size), clock.date(meta.modified)),
    }
}

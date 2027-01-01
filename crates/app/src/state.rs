//! What all windows share: settings, places, connections, and the questions that come up while working.

use crate::folder::Folder;
use crate::jobs::Jobs;
use crate::sharing::Sharing;
use crate::shell::Shell;
use crate::style;
use futures::StreamExt;
use futures::channel::mpsc::{UnboundedSender, unbounded};
use gpui::{prelude::*, *};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;
use yonder_core::cache::Folders;
use yonder_core::config::{self, PLACES, Places, SETTINGS, STATE, Settings, State, TAGS, View};
use yonder_core::docker::Container;
use yonder_core::index::Index;
use yonder_core::ops::{Clash, ClashAnswer};
use yonder_core::s3::Key;
use yonder_core::ssh::{self, Host, Hub, Lane, Options, Question};
use yonder_core::tags::{Tag, Tags};
use yonder_core::theme::{self, Choice};
use yonder_core::watch::Watch;
use yonder_core::{Fs, Location, Source};
use zeroize::Zeroizing;

/// A question from a thread that waits for the answer.
pub enum Asking {
    Ssh(Question, crossbeam_channel::Sender<Option<Zeroizing<String>>>),
    Clash(Box<Clash>, crossbeam_channel::Sender<ClashAnswer>),
    /// Whether to do something as administrator, after the usual user was refused
    Admin(NeedsAdmin, crossbeam_channel::Sender<bool>),
    /// The key for a storage account, which only the window's thread can get from the system
    Key(String, crossbeam_channel::Sender<std::io::Result<Key>>),
}

/// Something the usual user isn't allowed to do
pub struct NeedsAdmin {
    /// The place that refused
    pub source: Source,
    /// What couldn't be done, as a sentence
    pub what: String,
    /// It deletes for good.
    pub deletes: bool,
}

/// Asks whether to do something as administrator, from the thread that wants to do it. No if nobody can answer.
pub fn may_be_admin(asker: &UnboundedSender<Asking>, needs: NeedsAdmin) -> bool {
    let (tx, rx) = crossbeam_channel::bounded(1);
    asker.unbounded_send(Asking::Admin(needs, tx)).is_ok() && rx.recv().unwrap_or(false)
}

/// Does something short with a file. If the person has too few rights, asks whether to do it as administrator, and says
/// `what` couldn't be done. Also tells as who it was done, or fails as stopped if the answer was no.
pub fn small_change<T: Send + 'static>(
    place: &Location,
    lane: Lane,
    what: String,
    work: impl Fn(&dyn Fs) -> std::io::Result<T> + Send + 'static,
    cx: &App,
) -> Task<(std::io::Result<T>, Source)> {
    let (hub, asker, place) = (yonder(cx).hub.clone(), yonder(cx).asker(), place.clone());
    let usual = place.source.clone();
    let work = off(move || {
        let may = |refused: &Source| {
            may_be_admin(&asker, NeedsAdmin { source: refused.clone(), what: what.clone(), deletes: false })
        };
        yonder_core::ops::with_rights(&hub, &place.source, lane, &place.path, may, work)
    });
    cx.spawn(async move |cx| {
        let (result, by) = work.await;
        if by != usual {
            cx.update(|cx| crate::jobs::end_rights_later(by.clone(), cx));
        }
        (result, by)
    })
}

pub struct Clip {
    pub items: Vec<Location>,
    pub cut: bool,
    /// The clipboard's count right after copying
    pub turn: Option<isize>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tone {
    Good,
    Plain,
    Bad,
}

pub struct Toast {
    pub id: usize,
    pub tone: Tone,
    pub text: SharedString,
    pub detail: Option<SharedString>,
    pub action: Option<(SharedString, Box<dyn Action>)>,
    _gone: Task<()>,
}

pub struct Yonder {
    pub settings: Settings,
    pub places: Places,
    pub state: State,
    pub themes: Rc<Vec<Choice>>,
    pub hub: Arc<Hub>,
    pub hosts: Vec<Host>,
    /// The containers that are running, or why nobody knows
    pub containers: Result<Vec<Container>, String>,
    pub tags: Tags,
    pub folders: Folders,
    pub clip: Option<Clip>,
    /// What is being dragged from one of our windows
    pub dragged: Rc<Vec<Location>>,
    pub jobs: Entity<Jobs>,
    pub sharing: Entity<Sharing>,
    pub toasts: Vec<Toast>,
    pub closed: Vec<View>,
    pub shells: Vec<(AnyWindowHandle, WeakEntity<Shell>)>,
    pub open: Vec<WeakEntity<Folder>>,
    pub watch: Option<Watch>,
    /// Knows the sizes of folders and the names of files, if the person wants that
    pub index: Option<Arc<Index>>,
    /// For those who show how far it is
    pub index_news: Entity<()>,
    pub edits: crate::system::Edits,
    asking: UnboundedSender<Asking>,
    /// Files that couldn't be read. They may hold something the person can still save, so they aren't written over.
    damaged: HashSet<&'static str>,
    saving: HashMap<&'static str, Task<()>>,
    next: usize,
}

impl Global for Yonder {}

/// A server, a container or a storage, and where to start in it
#[derive(Clone)]
pub struct Far {
    pub place: Location,
    pub about: String,
}

impl Yonder {
    /// All servers, storages and containers that Yonder may show
    pub fn far(&self) -> Vec<Far> {
        let hosts = self.hosts.iter().filter(|_| self.settings.ssh.enabled).map(|host| {
            let about = match (&host.user, &host.address) {
                (Some(user), Some(address)) => format!("{user}@{address}"),
                (None, Some(address)) => address.clone(),
                _ => host.name.clone(),
            };
            Far { place: Location::new(Source::ssh(&host.name), "~"), about }
        });
        let storages = self.settings.storage.iter().map(|storage| {
            let host = storage.endpoint.as_deref().unwrap_or("Amazon S3");
            let about = host.trim_start_matches("https://").to_string();
            Far { place: Location::new(Source::s3(&storage.name), "/"), about }
        });
        let containers = self.containers.iter().flatten().filter(|_| self.settings.docker.enabled).map(|container| {
            let about = match &container.project {
                Some(project) => format!("{project}: {}", container.image),
                None => container.image.clone(),
            };
            Far { place: Location::new(Source::docker(&container.name), "/"), about }
        });
        hosts.chain(storages).chain(containers).collect()
    }
}

pub fn yonder(cx: &App) -> &Yonder {
    cx.global::<Yonder>()
}

/// Runs something that may take long, or wait for a disk or a server, away from the window.
pub fn off<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> blocking::Task<T> {
    blocking::unblock(work)
}

pub fn start(cx: &mut App) {
    let mut damaged = HashSet::new();
    let mut problems = Vec::new();
    let mut read = |name: &'static str, e: std::io::Error| {
        damaged.insert(name);
        problems.push(e.to_string());
    };
    let settings: Settings = config::load(SETTINGS).unwrap_or_else(|e| (read(SETTINGS, e), None).1).unwrap_or_default();
    let places = config::load(PLACES).unwrap_or_else(|e| (read(PLACES, e), None).1).unwrap_or_else(Places::usual);
    let state: State = config::load(STATE).unwrap_or_else(|e| (read(STATE, e), None).1).unwrap_or_default();
    let tags: Tags = config::load(TAGS).unwrap_or_else(|e| (read(TAGS, e), None).1).unwrap_or_default();

    let (asking, mut questions) = unbounded();
    let sender = asking.clone();
    let hub = Arc::new(Hub::new(
        options(&settings),
        Arc::new(move |question| {
            let (tx, rx) = crossbeam_channel::bounded(1);
            sender.unbounded_send(Asking::Ssh(question, tx)).ok()?;
            rx.recv().ok().flatten()
        }),
    ));
    hub.locks.set(locked(&settings));
    hub.off.set(settings.servers.off.iter().map(|p| p.source.clone()));
    let sender = asking.clone();
    hub.set_keys(Arc::new(move |storage| {
        if let Some(profile) = &storage.profile {
            return yonder_core::s3::key_of_profile(profile);
        }
        let (tx, rx) = crossbeam_channel::bounded(1);
        let gone = |_| std::io::Error::other("Yonder is about to end");
        sender.unbounded_send(Asking::Key(storage.name.clone(), tx)).map_err(|_| std::io::ErrorKind::Interrupted)?;
        rx.recv().map_err(gone)?
    }));
    let (changes, mut changed) = unbounded::<HashSet<PathBuf>>();
    let watch = Watch::new(move |dirs| _ = changes.unbounded_send(dirs)).ok();
    let jobs = cx.new(|_| Jobs::default());
    let sharing = cx.new(|_| Sharing::new());
    let index_news = cx.new(|_| ());
    let folders = Folders::new(settings.cache.folders_mb as usize * 1_000_000);
    let hosts = if settings.ssh.enabled { ssh::hosts(&config::ssh_config(&settings)) } else { Vec::new() };
    let themes = Rc::new(theme::all());
    if let Some(problem) = style::apply(&settings, &themes, cx) {
        problems.push(problem);
    }
    problems.extend(crate::commands::bind(&settings, cx).into_iter().map(|k| format!("Unknown shortcut {k}")));
    cx.set_global(Yonder {
        settings,
        places,
        state,
        themes,
        hub,
        hosts,
        containers: Ok(Vec::new()),
        tags,
        folders,
        clip: None,
        dragged: Rc::default(),
        jobs,
        sharing,
        toasts: Vec::new(),
        closed: Vec::new(),
        shells: Vec::new(),
        open: Vec::new(),
        watch,
        index: None,
        index_news,
        edits: Default::default(),
        asking,
        damaged,
        saving: HashMap::new(),
        next: 0,
    });
    for problem in problems {
        toast(Tone::Bad, problem, None, cx);
    }

    cx.spawn(async move |cx| {
        while let Some(question) = questions.next().await {
            cx.update(|cx| ask(question, cx));
        }
    })
    .detach();
    cx.spawn(async move |cx| {
        while let Some(dirs) = changed.next().await {
            cx.update(|cx| something_changed(dirs, cx));
        }
    })
    .detach();
    // Containers come and go without telling.
    cx.spawn(async move |cx| {
        loop {
            cx.update(|cx| {
                if cx.active_window().is_some() {
                    look_for_containers(cx);
                }
            });
            cx.background_executor().timer(Duration::from_secs(10)).await;
        }
    })
    .detach();
    crate::jobs::recall(cx);
    crate::sharing::follow_settings(None, cx);
    crate::indexing::follow_settings(None, cx);
    tidy_caches(cx);
    // Folders that an earlier Yonder was still deleting when it ended
    off(|| yonder_core::away::finish(&yonder_core::away::room())).detach();
}

fn options(settings: &Settings) -> Options {
    Options { config: settings.ssh.config.clone(), reuse: settings.ssh.reuse, storages: settings.storage.clone() }
}

/// This computer can't be locked: Yonder has its own settings there.
fn locked(settings: &Settings) -> Vec<Source> {
    settings.read_only.iter().map(|p| p.source.clone()).filter(Source::is_remote).collect()
}

pub fn look_for_containers(cx: &mut App) {
    if !yonder(cx).settings.docker.enabled {
        return;
    }
    let found = off(yonder_core::docker::containers);
    cx.spawn(async move |cx| {
        let found = found.await.map_err(|e| crate::folder::plain(&e));
        cx.update(|cx| {
            let y = cx.global_mut::<Yonder>();
            if y.containers != found && y.settings.docker.enabled {
                y.containers = found;
                cx.refresh_windows();
            }
        });
    })
    .detach();
}

/// The window in front, or any other if none of ours is
pub fn front(cx: &App) -> Option<(AnyWindowHandle, Entity<Shell>)> {
    let front = cx.active_window();
    let shells = &yonder(cx).shells;
    let (window, shell) = shells.iter().find(|(w, _)| Some(*w) == front).or(shells.last())?;
    Some((*window, shell.upgrade()?))
}

/// Shows a question in the window in front. Without a window nobody can answer, so then the answer is no.
fn ask(question: Asking, cx: &mut App) {
    if let Asking::Key(name, answer) = question {
        return crate::accounts::read_key(&name, answer, cx);
    }
    if let Some((window, shell)) = front(cx) {
        let _ = window.update(cx, |_, window, cx| shell.update(cx, |shell, cx| shell.ask(question, window, cx)));
    }
}

fn something_changed(dirs: HashSet<PathBuf>, cx: &mut App) {
    let folders: Vec<_> = yonder(cx).open.iter().filter_map(|f| f.upgrade()).collect();
    for folder in folders {
        let place = folder.read(cx).place().clone();
        let y = yonder(cx);
        let Some(watch) = y.watch.as_ref().filter(|_| place.source == Source::LOCAL) else { continue };
        if folder.read(cx).dirs().iter().any(|d| watch.concerns(&d.path, &dirs)) {
            folder.update(cx, |folder, cx| folder.follow(cx));
        } else if folder.read(cx).git_dir().is_some_and(|dir| watch.concerns(&dir, &dirs)) {
            folder.update(cx, |folder, cx| folder.look_at_git(cx));
        }
    }
    crate::system::copies_changed(&dirs, cx);
    let config_dir = config::config_dir();
    if yonder(cx).watch.as_ref().is_some_and(|w| w.concerns(&config_dir, &dirs)) {
        reread_settings(cx);
    }
}

/// Somebody edited the settings by hand.
fn reread_settings(cx: &mut App) {
    if yonder(cx).saving.contains_key(SETTINGS) {
        return;
    }
    match config::load::<Settings>(SETTINGS) {
        Ok(Some(new)) => {
            let y = cx.global_mut::<Yonder>();
            y.damaged.remove(SETTINGS);
            if new != y.settings {
                let old = std::mem::replace(&mut y.settings, new);
                settings_changed(&old, cx);
            }
        }
        Ok(None) => {}
        Err(e) => {
            if cx.global_mut::<Yonder>().damaged.insert(SETTINGS) {
                toast(Tone::Bad, e.to_string(), None, cx);
            }
        }
    }
}

/// Watches the folders that are open, and no others.
pub fn rewatch(cx: &mut App) {
    let mut dirs: Vec<PathBuf> = Vec::new();
    let y = cx.global_mut::<Yonder>();
    y.open.retain(|f| f.upgrade().is_some());
    let open: Vec<_> = y.open.iter().filter_map(|f| f.upgrade()).collect();
    for folder in open {
        let place = folder.read(cx).place();
        if place.source == Source::LOCAL {
            dirs.extend(folder.read(cx).dirs().into_iter().map(|d| d.path));
            dirs.extend(folder.read(cx).git_dir());
        }
    }
    dirs.push(config::config_dir());
    let y = cx.global_mut::<Yonder>();
    dirs.extend(y.edits.dirs());
    if let Some(watch) = &mut y.watch {
        watch.set(&dirs);
    }
}

pub fn change_settings(change: impl FnOnce(&mut Settings), cx: &mut App) {
    let y = cx.global_mut::<Yonder>();
    let old = y.settings.clone();
    change(&mut y.settings);
    if y.settings != old {
        settings_changed(&old, cx);
        save(SETTINGS, cx);
    }
}

fn settings_changed(old: &Settings, cx: &mut App) {
    let settings = yonder(cx).settings.clone();
    let y = cx.global_mut::<Yonder>();
    y.folders.set_limit(settings.cache.folders_mb as usize * 1_000_000);
    y.hub.locks.set(locked(&settings));
    y.hub.off.set(settings.servers.off.iter().map(|p| p.source.clone()));
    for place in settings.servers.off.iter().filter(|p| !old.servers.off.contains(p)) {
        y.hub.close(&place.source);
    }
    if settings.ssh != old.ssh || settings.storage != old.storage {
        y.hub.set_options(options(&settings));
        for storage in old.storage.iter().filter(|s| !settings.storage.contains(s)) {
            y.hub.close(&Source::s3(&storage.name));
        }
    }
    if settings.docker != old.docker {
        y.containers = Ok(Vec::new());
        look_for_containers(cx);
    }
    let y = cx.global_mut::<Yonder>();
    if settings.ssh != old.ssh {
        y.hosts = if settings.ssh.enabled { ssh::hosts(&config::ssh_config(&settings)) } else { Vec::new() };
    }
    crate::sharing::follow_settings(Some(old), cx);
    crate::indexing::follow_settings(Some(old), cx);
    if settings.theme != old.theme || settings.look != old.look {
        restyle(cx);
    }
    if (&settings.keys, settings.vim_keys, &settings.commands) != (&old.keys, old.vim_keys, &old.commands) {
        for key in crate::commands::bind(&settings, cx) {
            toast(Tone::Bad, format!("Unknown shortcut {key}"), None, cx);
        }
    }
    if settings.files != old.files {
        let open: Vec<_> = yonder(cx).open.iter().filter_map(|f| f.upgrade()).collect();
        for folder in open {
            folder.update(cx, |folder, cx| folder.settings_changed(&old.files, cx));
        }
    }
    cx.refresh_windows();
}

/// Uses the theme that fits now, after a change of settings or when the system switches between light and dark.
pub fn restyle(cx: &mut App) {
    let (settings, themes) = (yonder(cx).settings.clone(), yonder(cx).themes.clone());
    if let Some(problem) = style::apply(&settings, &themes, cx) {
        toast(Tone::Bad, problem, None, cx);
    }
    let background = style::ui(cx).window_background();
    let windows: Vec<_> = yonder(cx).shells.iter().map(|(w, _)| *w).collect();
    // Windows that are being drawn or changed right now can't be reached at once.
    cx.defer(move |cx| {
        for window in windows {
            let _ = window.update(cx, |_, window, _| window.set_background_appearance(background));
        }
    });
}

/// Finds themes again after some were added or removed.
pub fn reload_themes(cx: &mut App) {
    cx.global_mut::<Yonder>().themes = Rc::new(theme::all());
}

/// Writes one of our files, a moment later, so that dragging a slider doesn't write a hundred times.
pub fn save(name: &'static str, cx: &mut App) {
    let task = cx.spawn(async move |cx| {
        cx.background_executor().timer(Duration::from_millis(400)).await;
        cx.update(|cx| save_now(name, cx));
    });
    cx.global_mut::<Yonder>().saving.insert(name, task);
}

pub fn save_now(name: &'static str, cx: &mut App) {
    let y = cx.global_mut::<Yonder>();
    // Dropped only at the end: this may be running inside it.
    let task = y.saving.remove(name);
    if y.damaged.contains(name) {
        let text =
            format!("{name} could not be read earlier, so changes to it are not saved. Repair or remove it first.");
        toast(Tone::Bad, text, None, cx);
    } else {
        let result = match name {
            SETTINGS => config::save(name, &y.settings),
            PLACES => config::save(name, &y.places),
            TAGS => config::save(name, &y.tags),
            _ => config::save(name, &y.state),
        };
        if let Err(e) = result {
            toast(Tone::Bad, format!("Could not save {name}: {e}"), None, cx);
        }
    }
    if let Some(task) = task {
        task.detach();
    }
}

/// Writes what is still waiting to be written, before the app ends.
pub fn save_all(cx: &mut App) {
    let waiting: Vec<_> = yonder(cx).saving.keys().copied().collect();
    for name in waiting {
        save_now(name, cx);
    }
}

pub fn change_places(change: impl FnOnce(&mut Places), cx: &mut App) {
    change(&mut cx.global_mut::<Yonder>().places);
    save(PLACES, cx);
    cx.refresh_windows();
}

pub fn change_state(change: impl FnOnce(&mut State), cx: &mut App) {
    change(&mut cx.global_mut::<Yonder>().state);
    save(STATE, cx);
}

/// Changes colours and notes. `change` tells whether anything did.
pub fn change_tags(change: impl FnOnce(&mut Tags) -> bool, cx: &mut App) {
    if !change(&mut cx.global_mut::<Yonder>().tags) {
        return;
    }
    save(TAGS, cx);
    let open: Vec<_> = yonder(cx).open.iter().filter_map(|f| f.upgrade()).collect();
    // One of them may be what is changing them.
    cx.defer(move |cx| {
        for folder in open {
            folder.update(cx, |folder, cx| folder.known_changed(cx));
        }
    });
    cx.refresh_windows();
}

pub fn set_tag(items: &[Location], change: impl Fn(&mut Tag), cx: &mut App) {
    change_tags(
        |tags| {
            for item in items {
                let mut tag = tags.get(item).cloned().unwrap_or_default();
                change(&mut tag);
                tags.set(item, tag);
            }
            true
        },
        cx,
    );
}

/// Whether nothing may be changed there. If so, it says that.
pub fn refuses(source: &Source, cx: &mut App) -> bool {
    let locked = yonder(cx).hub.locks.has(source);
    if locked {
        let text = format!("{} is read-only in Yonder", source.label());
        toast_with(
            Tone::Plain,
            text,
            Some(format!("You can switch that off with a right click on the {} in the sidebar.", source.kind()).into()),
            None,
            cx,
        );
    }
    locked
}

pub fn toast(tone: Tone, text: impl Into<SharedString>, action: Option<(SharedString, Box<dyn Action>)>, cx: &mut App) {
    toast_with(tone, text, None, action, cx)
}

pub fn toast_with(
    tone: Tone,
    text: impl Into<SharedString>,
    detail: Option<SharedString>,
    action: Option<(SharedString, Box<dyn Action>)>,
    cx: &mut App,
) {
    let y = cx.global_mut::<Yonder>();
    y.next += 1;
    let id = y.next;
    let time = Duration::from_secs(if tone == Tone::Bad { 14 } else { 6 });
    let gone = cx.spawn(async move |cx| {
        cx.background_executor().timer(time).await;
        cx.update(|cx| dismiss(id, cx));
    });
    let y = cx.global_mut::<Yonder>();
    // Good news replaces older good news. Bad news stays until it was seen.
    if tone != Tone::Bad {
        let old: Vec<Toast> = y.toasts.extract_if(.., |t| t.tone != Tone::Bad).collect();
        // One of them may be what is running this.
        old.into_iter().for_each(|t| t._gone.detach());
    }
    y.toasts.push(Toast { id, tone, text: text.into(), detail, action, _gone: gone });
    if y.toasts.len() > 4 {
        y.toasts.remove(0);
    }
    cx.refresh_windows();
}

pub fn dismiss(id: usize, cx: &mut App) {
    let y = cx.global_mut::<Yonder>();
    if let Some(at) = y.toasts.iter().position(|t| t.id == id) {
        let toast = y.toasts.remove(at);
        // This may be running inside its own task.
        toast._gone.detach();
        cx.refresh_windows();
    }
}

impl Yonder {
    pub fn asker(&self) -> UnboundedSender<Asking> {
        self.asking.clone()
    }

    pub fn is_host(&self, name: &str) -> bool {
        self.hosts.iter().any(|h| h.name == name)
    }

    /// What the top of a disk or a server is called.
    pub fn top_of(&self, source: &Source) -> String {
        static DISK: std::sync::LazyLock<Option<String>> = std::sync::LazyLock::new(|| {
            yonder_core::local::volumes().into_iter().find(|v| v.path == std::path::Path::new("/")).map(|v| v.name)
        });
        match source {
            Source::Local { .. } => DISK.clone().unwrap_or_else(|| source.label()),
            _ => source.label(),
        }
    }

    /// The name of a saved view or favourite, or the folder's own.
    pub fn name_of(&self, place: &Location) -> String {
        if place.source == Source::LOCAL && place.path == config::home() { "Home".into() } else { place.name() }
    }

    /// A place as people write it, with `~` for the home folder.
    pub fn short(&self, place: &Location) -> String {
        match place.path.strip_prefix(config::home()) {
            Ok(rest) if place.source == Source::LOCAL && rest.as_os_str().is_empty() => "~".into(),
            Ok(rest) if place.source == Source::LOCAL => format!("~{}{}", std::path::MAIN_SEPARATOR, rest.display()),
            _ => place.to_string(),
        }
    }
}

/// Keeps the caches on disk within their limits.
pub fn tidy_caches(cx: &mut App) {
    let limits = yonder(cx).settings.cache.clone();
    let keep: Vec<PathBuf> = yonder(cx).edits.dirs();
    off(move || {
        crate::thumbs::shelf().trim(limits.thumbnails_mb as u64 * 1_000_000, None, &[]);
        let age = Duration::from_secs(limits.server_files_days.max(1) as u64 * 86400);
        crate::system::server_files().trim(limits.server_files_mb as u64 * 1_000_000, Some(age), &keep);
    })
    .detach();
}

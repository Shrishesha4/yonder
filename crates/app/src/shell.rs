//! A window: the sidebar, one or two halves, the preview, and whatever floats above them.

use crate::commands::*;
use crate::contents::Contents;
use crate::dialogs::{self, Dialog};
use crate::folder::Folder;
use crate::folder_view::Dragged;
use crate::icons::{Icon, icon};
use crate::jobs::{self, Jobs};
use crate::look::{self, Quick, Way, way};
use crate::menu::Menu;
use crate::overview::{Level, Overview as Board};
use crate::palette::{self, Mode, Palette};
use crate::pane::{Pane, PaneEvent};
use crate::prefs::{Prefs, Section};
use crate::sheet::Sheet;
use crate::sidebar::Sidebar;
use crate::state::{self, Asking, Tone, Yonder, change_places, change_settings, change_state, dismiss, toast, yonder};
use crate::style::{Ui, ui};
use crate::system;
use crate::widgets::{Hints, Look, bar, button, command_tool, scrollbar, tool};
use gpui::{prelude::*, *};
use std::collections::VecDeque;
use std::ffi::OsStr;
use std::rc::Rc;
use std::time::Duration;
use yonder_core::archive::is_archive;
use yonder_core::config::{Layout, View};
use yonder_core::ops::{Action as Work, Task as Order};
use yonder_core::sort::SortKey;
use yonder_core::tags::Colour;
use yonder_core::{Entry, Location, Source, config};

pub struct Shell {
    pub panes: Vec<Entity<Pane>>,
    pub lead: usize,
    sidebar: Entity<Sidebar>,
    pub menu: Option<Entity<Menu>>,
    pub dialogs: VecDeque<Entity<Dialog>>,
    pub palette: Option<Entity<Palette>>,
    pub prefs: Option<Entity<Prefs>>,
    /// All servers, and a closer look at one
    pub overview: Option<Entity<Board>>,
    /// Waits a moment before the keys are shown
    hinting: Option<Task<()>>,
    /// Quick look in the middle
    pub quick: Option<Entity<Quick>>,
    /// One of the larger tools
    pub sheet: Option<Sheet>,
    /// The last search inside files, whose results stay
    pub contents: Option<Entity<Contents>>,
    /// The preview at the side
    dock: Option<Entity<Quick>>,
    pub transfers: bool,
    transfers_scroll: ScrollHandle,
    /// Where the line between the halves is
    split_at: f32,
    _subscriptions: Vec<Subscription>,
}

#[derive(Clone, Copy, PartialEq)]
enum Edge {
    Sidebar,
    Split,
}

struct Pull(Edge);

const NARROW: f32 = 150.;
const WIDE: f32 = 420.;

impl Shell {
    pub fn new(views: Vec<View>, active: usize, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let pane = cx.new(|cx| Pane::new(&views, active, window, cx));
        let jobs = yonder(cx).jobs.clone();
        let handle = (window.window_handle(), cx.weak_entity());
        cx.global_mut::<Yonder>().shells.push(handle);
        let subscriptions = vec![
            cx.observe(&jobs, |_, _, cx| cx.notify()),
            cx.observe_window_appearance(window, |_, _, cx| state::restyle(cx)),
            cx.observe_window_activation(window, |this: &mut Self, window, cx| {
                // Letting go of a key isn't told to a window in the background.
                if !window.is_window_active() {
                    this.hint(Modifiers::default(), window, cx);
                }
            }),
            cx.observe_window_bounds(window, |_, window, cx| {
                if let WindowBounds::Windowed(b) = window.window_bounds() {
                    let at = [b.origin.x, b.origin.y, b.size.width, b.size.height].map(f32::from);
                    if yonder(cx).state.window != Some(at) {
                        change_state(|s| s.window = Some(at), cx);
                    }
                }
            }),
        ];
        let mut this = Self {
            panes: Vec::new(),
            lead: 0,
            sidebar: cx.new(Sidebar::new),
            menu: None,
            dialogs: VecDeque::new(),
            palette: None,
            prefs: None,
            overview: None,
            hinting: None,
            quick: None,
            sheet: None,
            contents: None,
            dock: None,
            transfers: false,
            transfers_scroll: ScrollHandle::new(),
            split_at: 0.5,
            _subscriptions: subscriptions,
        };
        this.adopt(pane, window, cx);
        window.on_window_should_close(cx, |window, cx| {
            let shell = Shell::of(window).filter(|s| s.read(cx).has_work(cx));
            if let Some(shell) = shell {
                shell.update(cx, |shell, cx| shell.leaving(window, cx, |_, window, _| window.remove_window()));
                return false;
            }
            state::save_all(cx);
            true
        });
        this.focus_files(window, cx);
        this.moved(window, cx);
        this
    }

    pub fn of(window: &Window) -> Option<Entity<Shell>> {
        window.root::<Shell>().flatten()
    }

    fn adopt(&mut self, pane: Entity<Pane>, window: &mut Window, cx: &mut Context<Self>) {
        let events = cx.subscribe_in(&pane, window, |this: &mut Self, pane, event, window, cx| match event {
            PaneEvent::Moved => this.moved(window, cx),
            PaneEvent::Cursor => this.follow(cx),
            PaneEvent::Empty => {
                if this.panes.len() > 1 {
                    this.panes.retain(|p| p != pane);
                    this.lead = 0;
                    this.focus_files(window, cx);
                    this.moved(window, cx);
                } else if !pane.update(cx, |pane, cx| pane.start_over(window, cx)) {
                    let command = crate::commands::find("close_window").expect("a command");
                    let keys = crate::widgets::keys_of(command, cx).map(|keys| format!(" {keys} closes the window."));
                    toast(Tone::Plain, format!("This is the last tab.{}", keys.unwrap_or_default()), None, cx);
                }
            }
        });
        self._subscriptions.push(events);
        self.panes.push(pane);
        self.lead = self.panes.len() - 1;
        cx.notify();
    }

    pub fn pane(&self) -> &Entity<Pane> {
        &self.panes[self.lead.min(self.panes.len() - 1)]
    }

    pub fn folder(&self, cx: &App) -> Entity<Folder> {
        self.pane().read(cx).folder().clone()
    }

    fn other_folder(&self, cx: &App) -> Option<Entity<Folder>> {
        (self.panes.len() > 1).then(|| self.panes[1 - self.lead].read(cx).folder().clone())
    }

    /// Makes a half the one that commands go to.
    pub fn lead(&mut self, pane: EntityId, cx: &mut Context<Self>) {
        if let Some(at) = self.panes.iter().position(|p| p.entity_id() == pane)
            && at != self.lead
        {
            self.lead = at;
            self.follow(cx);
            cx.notify();
        }
    }

    pub fn focus_files(&self, window: &mut Window, cx: &mut App) {
        let focus = self.folder(cx).read(cx).focus.clone();
        window.focus(&focus, cx);
    }

    fn moved(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let folder = self.folder(cx);
        let place = folder.read(cx).place().clone();
        let title = yonder(cx).name_of(&place);
        window.set_window_title(&title);
        window.set_document_path((place.source == Source::LOCAL).then_some(place.path.as_path()));
        self.sidebar.update(cx, |s, cx| {
            s.here = Some(place);
            cx.notify();
        });
        let pane = self.panes[0].read(cx);
        let (views, active) = (pane.views(cx), pane.active);
        let views: Vec<View> = views
            .into_iter()
            .map(|mut v| {
                // Nobody wants to be asked for a password when starting.
                v.place.source = v.place.source.with_root(false);
                v
            })
            .collect();
        change_state(|s| (s.tabs, s.active) = (views, active), cx);
        self.follow(cx);
        cx.notify();
    }

    /// Lets the previews show what is under the cursor.
    fn follow(&mut self, cx: &mut Context<Self>) {
        let item = self.folder(cx).read(cx).at_cursor();
        for quick in self.quick.iter().chain(&self.dock) {
            quick.update(cx, |q, cx| q.show(item.clone(), cx));
        }
    }

    // ---- Called from elsewhere

    pub fn go(place: Location, in_tab: bool, window: &mut Window, cx: &mut App) {
        let Some(shell) = Shell::of(window) else { return };
        shell.update(cx, |shell, cx| {
            (shell.prefs, shell.overview) = (None, None);
            if in_tab {
                shell.open_tab(place, true, window, cx);
            } else {
                shell.folder(cx).update(cx, |f, cx| f.go(place, cx));
                shell.focus_files(window, cx);
            }
            cx.notify();
        });
    }

    /// Shows a folder in the half that isn't in front.
    pub fn go_beside(place: Location, window: &mut Window, cx: &mut App) {
        let Some(shell) = Shell::of(window) else { return };
        shell.update(cx, |shell, cx| {
            let lead = shell.lead;
            if let Some(pane) = shell.panes.iter().enumerate().find(|(at, _)| *at != lead).map(|(_, p)| p.clone()) {
                pane.read(cx).folder().clone().update(cx, |f, cx| f.go(place, cx));
            }
        });
    }

    pub fn go_to_file(place: Location, window: &mut Window, cx: &mut App) {
        let (Some(shell), Some(parent), Some(name)) = (Shell::of(window), place.parent(), place.path.file_name())
        else {
            return;
        };
        let name = name.to_os_string();
        shell.update(cx, |shell, cx| {
            shell.folder(cx).update(cx, |f, cx| f.go_and_select(parent, name, cx));
            shell.focus_files(window, cx);
        });
    }

    /// Shows a file with quick look at one of its lines.
    pub fn go_to_line(place: Location, line: Option<u32>, window: &mut Window, cx: &mut App) {
        Shell::go_to_file(place.clone(), window, cx);
        let (Some(line), Some(shell)) = (line, Shell::of(window)) else { return };
        let look = move |place: Location, entry: Entry, cx: &mut App| {
            shell.update(cx, |shell, cx| {
                let quick = cx.new(|cx| Quick::new(true, cx));
                quick.update(cx, |q, cx| {
                    q.at_line(place.clone(), line);
                    q.show(Some((place, entry)), cx);
                });
                shell.quick = Some(quick);
                cx.notify();
            });
        };
        system::with_entry(place, look, cx);
    }

    /// Lists the files with a colour.
    pub fn show_tagged(colour: Option<Colour>, window: &mut Window, cx: &mut App) {
        let Some(shell) = Shell::of(window) else { return };
        shell.update(cx, |shell, cx| shell.open_palette(Mode::Tagged(colour), window, cx));
    }

    pub fn show_sheet(&mut self, sheet: Sheet, window: &mut Window, cx: &mut Context<Self>) {
        self.leaving(window, cx, move |shell, window, cx| {
            (shell.palette, shell.prefs, shell.quick) = (None, None, None);
            window.focus(&sheet.focus.clone(), cx);
            shell.sheet = Some(sheet);
            cx.notify();
        });
    }

    pub fn close_sheet(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.leaving(window, cx, |shell, window, cx| {
            if shell.sheet.take().is_some() {
                shell.refocus(window, cx);
                cx.notify();
            }
        });
    }

    /// Whether something in the open sheet isn't saved yet
    pub fn has_work(&self, cx: &App) -> bool {
        self.sheet.as_ref().and_then(|s| s.unsaved.as_ref()).is_some_and(|u| (u.is_there)(cx))
    }

    /// Goes on with what makes the open sheet go away. If something in it isn't saved, asks what to do with that first.
    pub fn leaving(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) {
        type Then = Box<dyn FnOnce(&mut Shell, &mut Window, &mut Context<Shell>)>;
        let work = self.sheet.as_ref().and_then(|s| s.unsaved.clone()).filter(|u| (u.is_there)(cx));
        let Some(work) = work else { return then(self, window, cx) };
        // Only one of the two answers is given.
        let then: Rc<std::cell::Cell<Option<Then>>> = Rc::new(std::cell::Cell::new(Some(Box::new(then))));
        let go_on = {
            let shell = cx.weak_entity();
            move |then: Rc<std::cell::Cell<Option<Then>>>| {
                let shell = shell.clone();
                move |window: &mut Window, cx: &mut App| {
                    let Some(then) = then.take() else { return };
                    let _ = shell.update(cx, |shell: &mut Self, cx| {
                        shell.sheet = None;
                        then(shell, window, cx);
                        shell.refocus(window, cx);
                        cx.notify();
                    });
                }
            }
        };
        let (saved, dropped) = (go_on.clone()(then.clone()), go_on(then));
        let title = format!("Save the changes to “{}”?", work.name);
        let save: crate::sheet::Act = Box::new(move |window, cx| (work.save)(Box::new(saved), window, cx));
        let text = "They get lost if you don't.";
        crate::sheet::ask(title, text, ("Save", save), ("Don't save", Box::new(dropped)), window, cx);
    }

    /// Gives the keyboard to whatever is in front.
    fn refocus(&self, window: &mut Window, cx: &mut App) {
        if let Some(dialog) = self.dialogs.front() {
            window.focus(&dialog.focus_handle(cx), cx);
        } else if self.prefs.is_some() {
            self.focus_prefs(window, cx);
        } else if let Some(sheet) = &self.sheet {
            window.focus(&sheet.focus.clone(), cx);
        } else if let Some(overview) = &self.overview {
            window.focus(&overview.focus_handle(cx), cx);
        } else {
            self.focus_files(window, cx);
        }
    }

    /// Shows the keys next to what they do once Cmd or Ctrl was held for a moment, and nothing else with it.
    fn hint(&mut self, held: Modifiers, window: &mut Window, cx: &mut Context<Self>) {
        const PATIENCE: Duration = Duration::from_millis(450);
        let main = |m: Modifiers| if cfg!(target_os = "macos") { m.platform } else { m.control };
        let shown = cx.try_global::<Hints>().is_some_and(|h| h.0);
        if !main(held) {
            self.hinting = None;
            if shown {
                cx.set_global(Hints(false));
                window.refresh();
            }
            return;
        }
        if shown {
            return;
        }
        // With another one, it is the start of a shortcut that the person knows.
        let alone = held.number_of_modifiers() == 1 && yonder(cx).settings.look.key_hints;
        self.hinting = alone.then(|| {
            cx.spawn_in(window, async move |this, cx| {
                cx.background_executor().timer(PATIENCE).await;
                let _ = this.update_in(cx, |this, window, cx| {
                    this.hinting = None;
                    if main(window.modifiers()) {
                        cx.set_global(Hints(true));
                        window.refresh();
                    }
                });
            })
        });
    }

    /// Shows all servers, or the files again.
    fn toggle_overview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.leaving(window, cx, |shell, window, cx| {
            if shell.overview.is_some() && shell.prefs.is_none() {
                return shell.close_overview(window, cx);
            }
            (shell.palette, shell.prefs, shell.quick, shell.sheet) = (None, None, None, None);
            if shell.overview.is_none() {
                shell.overview = Some(cx.new(|cx| Board::new(window, cx)));
            }
            shell.refocus(window, cx);
            cx.notify();
        });
    }

    /// Shows how one server is doing.
    pub fn look_at(source: Source, window: &mut Window, cx: &mut App) {
        let Some(shell) = Shell::of(window) else { return };
        shell.update(cx, |shell, cx| {
            if shell.overview.is_none() || shell.prefs.is_some() {
                shell.toggle_overview(window, cx);
            }
            // Not if something unsaved is in the way
            if let Some(overview) = shell.overview.clone() {
                overview.update(cx, |o, cx| o.enter(Level::One(source), Point::default(), cx));
            }
        });
    }

    pub fn close_overview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.overview = None;
        self.refocus(window, cx);
        cx.notify();
    }

    pub fn show_view(view: View, window: &mut Window, cx: &mut App) {
        let Some(shell) = Shell::of(window) else { return };
        shell.update(cx, |shell, cx| {
            (shell.prefs, shell.overview) = (None, None);
            shell.folder(cx).update(cx, |f, cx| f.show_view(&view, cx));
            shell.focus_files(window, cx);
        });
    }

    pub fn open_tab(&mut self, place: Location, show: bool, window: &mut Window, cx: &mut Context<Self>) {
        let hidden = yonder(cx).settings.files.show_hidden;
        let layout = self.folder(cx).read(cx).layout;
        let view = View { name: String::new(), place, layout, sort: Default::default(), filter: String::new(), hidden };
        self.pane().clone().update(cx, |pane, cx| pane.add(&view, show, window, cx));
    }

    /// A question from a thread that waits for the answer.
    pub fn ask(&mut self, asking: Asking, window: &mut Window, cx: &mut Context<Self>) {
        let dialog = cx.new(|cx| Dialog::ask(asking, window, cx));
        window.activate_window();
        self.show(dialog, window, cx);
    }

    pub fn show(&mut self, dialog: Entity<Dialog>, window: &mut Window, cx: &mut Context<Self>) {
        self.palette = None;
        self.menu = None;
        let closed = cx.subscribe_in(&dialog, window, |this: &mut Self, dialog, _: &dialogs::Closed, window, cx| {
            this.dialogs.retain(|d| d != dialog);
            this.refocus(window, cx);
            cx.notify();
        });
        self._subscriptions.push(closed);
        self.dialogs.push_back(dialog);
        let first = self.dialogs[0].focus_handle(cx);
        window.focus(&first, cx);
        cx.notify();
    }

    fn focus_prefs(&self, window: &mut Window, cx: &mut App) {
        if let Some(prefs) = &self.prefs {
            let focus = prefs.read(cx).focus.clone();
            window.focus(&focus, cx);
        }
    }

    /// Asks for a view's name, and saves it as new or in place of another.
    pub fn name_view(&mut self, view: View, at: Option<usize>, window: &mut Window, cx: &mut Context<Self>) {
        let (title, yes) = if at.is_some() { ("Rename this view", "Rename") } else { ("Save this view", "Save") };
        let save = {
            let view = view.clone();
            move |name: String, _: &mut Window, cx: &mut App| {
                let view = View { name: name.clone(), ..view };
                change_places(
                    |p| match at.and_then(|at| p.views.get_mut(at)) {
                        Some(old) => *old = view,
                        None => p.views.push(view),
                    },
                    cx,
                );
                if at.is_none() {
                    toast(Tone::Good, format!("Saved “{name}”. It's in the sidebar."), None, cx);
                }
            }
        };
        let dialog = cx.new(|cx| Dialog::name(title, yes, view.name, save, window, cx));
        self.show(dialog, window, cx);
    }

    // ---- Commands

    fn open_palette(&mut self, mode: Mode, window: &mut Window, cx: &mut Context<Self>) {
        if self.palette.as_ref().is_some_and(|p| p.read(cx).mode == mode) {
            return self.close_palette(window, cx);
        }
        let folder = self.folder(cx);
        let (base, hidden) = (folder.read(cx).place().clone(), folder.read(cx).hidden);
        let palette = cx.new(|cx| Palette::new(mode, base, hidden, window, cx));
        let closed = cx.subscribe_in(&palette, window, |this: &mut Self, _, _: &palette::Closed, window, cx| {
            this.close_palette(window, cx)
        });
        self._subscriptions.push(closed);
        let focus = palette.read(cx).input.focus_handle(cx);
        window.focus(&focus, cx);
        self.palette = Some(palette);
        cx.notify();
    }

    fn close_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.palette = None;
        self.refocus(window, cx);
        cx.notify();
    }

    pub fn open_prefs(&mut self, section: Section, window: &mut Window, cx: &mut Context<Self>) {
        self.leaving(window, cx, move |shell, window, cx| shell.open_prefs_now(section, window, cx));
    }

    fn open_prefs_now(&mut self, section: Section, window: &mut Window, cx: &mut Context<Self>) {
        match &self.prefs {
            Some(prefs) if prefs.read(cx).section == section => self.prefs = None,
            Some(prefs) => prefs.update(cx, |p, cx| p.show(section, window, cx)),
            None => self.prefs = Some(cx.new(|cx| Prefs::new(section, window, cx))),
        }
        self.quick = None;
        self.sheet = None;
        self.refocus(window, cx);
        cx.notify();
    }

    fn cancel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let folder = self.folder(cx);
        if let Some(dialog) = self.dialogs.front().cloned() {
            dialog.update(cx, |d, cx| d.cancel(cx));
        } else if self.palette.is_some() {
            self.close_palette(window, cx);
        } else if self.prefs.is_some() {
            self.prefs = None;
            self.refocus(window, cx);
        } else if self.quick.is_some() {
            self.quick = None;
        } else if self.sheet.is_some() {
            self.close_sheet(window, cx);
        } else if let Some(overview) = self.overview.clone() {
            // Out of one server first, and then out of all of them
            if !overview.update(cx, |o, cx| o.back(cx)) {
                self.close_overview(window, cx);
            }
        } else if folder.read(cx).renaming.is_some() {
            folder.update(cx, |f, cx| f.finish_renaming(None, window, cx));
        } else if self.transfers {
            self.transfers = false;
        } else if !folder.read(cx).focus.is_focused(window) {
            // Out of the filter, and the filter stays.
            self.focus_files(window, cx);
        } else if folder.read(cx).picked > 1 {
            folder.update(cx, |f, cx| f.select_none(cx));
        } else if folder.read(cx).is_filtered() {
            folder.update(cx, |f, cx| f.clear_filter(cx));
        } else if yonder(cx).clip.as_ref().is_some_and(|c| c.cut) {
            cx.global_mut::<Yonder>().clip = None;
            cx.refresh_windows();
        } else {
            folder.update(cx, |f, cx| f.select_none(cx));
        }
        cx.notify();
    }

    fn quick_look(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.quick.take().is_some() {
            return cx.notify();
        }
        let Some((place, entry)) = self.folder(cx).read(cx).at_cursor() else { return };
        if look::is_for_system(&place, &entry) {
            return self.full_quick_look(window, cx);
        }
        let quick = cx.new(|cx| Quick::new(true, cx));
        quick.update(cx, |q, cx| q.show(Some((place, entry)), cx));
        self.quick = Some(quick);
        cx.notify();
    }

    fn chosen_files(&self, cx: &App) -> Vec<(Location, Entry)> {
        self.folder(cx).read(cx).chosen().into_iter().filter(|(_, e)| !e.is_dir()).collect()
    }

    /// Opens what can change this kind of file.
    fn edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let chosen = self.chosen_files(cx);
        if let [(place, entry)] = &chosen[..]
            && yonder(cx).settings.apps.edit_here
        {
            let (place, entry) = (place.clone(), *entry);
            match way(&place, &entry) {
                Some(Way::Picture) => return crate::retouch::open(place, entry, window, cx),
                Some(Way::Film | Way::Sound) => return crate::trim::open(place, entry, window, cx),
                None | Some(Way::Rows | Way::Written(_)) => return crate::editor::open(place, entry, None, window, cx),
                Some(_) => {}
            }
        }
        for (place, entry) in chosen.into_iter().take(10) {
            system::open(place, entry, true, cx);
        }
    }

    /// The system's own viewer. A server's file is fetched for it.
    fn full_quick_look(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((place, entry)) = self.folder(cx).read(cx).at_cursor() else { return };
        if !window.can_preview_files() {
            return toast(Tone::Plain, "This system has no viewer of its own", None, cx);
        }
        if place.source == Source::LOCAL {
            return window.preview_file(&place.path, &FullQuickLook);
        }
        if entry.is_dir() {
            return;
        }
        let handle = window.window_handle();
        system::fetch(
            place,
            entry,
            move |copy, cx| {
                let copy = copy.to_path_buf();
                let _ = handle.update(cx, |_, window, _| window.preview_file(&copy, &FullQuickLook));
            },
            cx,
        );
    }

    fn send_to_other(&mut self, action: Work, cx: &mut Context<Self>) {
        let Some(other) = self.other_folder(cx) else {
            return toast(Tone::Plain, "Split the window first, to have another half", None, cx);
        };
        let (items, into) = (self.folder(cx).read(cx).chosen_places(), other.read(cx).place().clone());
        jobs::start_asking(Order::new(action, items, Some(into)), cx);
    }

    // ---- The larger tools

    fn search_inside(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let folder = self.folder(cx).read(cx);
        let (base, hidden) = (folder.place().clone(), folder.hidden);
        let contents = match &self.contents {
            Some(contents) => {
                contents.update(cx, |c, cx| c.look_in(base, cx));
                contents.clone()
            }
            None => cx.new(|cx| Contents::new(base, hidden, window, cx)),
        };
        self.contents = Some(contents.clone());
        crate::sheet::open(contents, false, window, cx);
    }

    /// Compares both halves, or two folders that are selected.
    fn compare(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let folder = self.folder(cx);
        let chosen = folder.read(cx).chosen();
        let dirs: Vec<Location> = chosen.iter().filter(|(_, e)| e.is_dir()).map(|(p, _)| p.clone()).collect();
        let (left, right) = match (&dirs[..], self.panes.len()) {
            ([one, two], _) => (one.clone(), two.clone()),
            (_, 2) => {
                let place = |at: usize| self.panes[at].read(cx).folder().read(cx).place().clone();
                (place(0), place(1))
            }
            _ => {
                let split: (SharedString, Box<dyn Action>) = ("Split the window".into(), Box::new(ToggleSplit));
                let text = "Select two folders, or open the second one in the other half";
                return toast(Tone::Plain, text, Some(split), cx);
            }
        };
        crate::compare_view::open(left, right, window, cx);
    }

    /// The folder under the cursor if it alone is selected, or else the one that is open
    fn folder_meant(&self, cx: &App) -> Location {
        let folder = self.folder(cx).read(cx);
        match &folder.chosen()[..] {
            [(place, entry)] if entry.is_dir() && folder.picked == 1 => place.clone(),
            _ => folder.place().clone(),
        }
    }

    fn follow_log(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.folder(cx).read(cx).at_cursor() {
            Some((place, entry)) if !entry.is_dir() && !place.source.is_storage() => {
                crate::log_view::file(place, window, cx)
            }
            _ => toast(Tone::Plain, "Select a file first", None, cx),
        }
    }

    fn extract(&mut self, cx: &mut Context<Self>) {
        let folder = self.folder(cx).read(cx);
        let into = folder.place().clone();
        let items: Vec<Location> =
            folder.chosen().into_iter().filter(|(p, e)| !e.is_dir() && is_archive(&p.name())).map(|(p, _)| p).collect();
        if items.is_empty() {
            return toast(Tone::Plain, "Select a .zip or .tar file first", None, cx);
        }
        jobs::start(Order::new(Work::Extract, items, Some(into)), cx);
    }

    fn compress(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let folder = self.folder(cx).read(cx);
        let (chosen, into) = (folder.chosen(), folder.place().clone());
        let Some((first, entry)) = chosen.first() else { return };
        if state::refuses(&into.source, cx) {
            return;
        }
        let name = match &chosen[..] {
            [_] if entry.is_dir() => first.name(),
            [_] => first.path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default(),
            _ => into.name(),
        };
        let about = match chosen.len() {
            1 => first.name(),
            n => yonder_core::text::items(n),
        };
        let items = chosen.into_iter().map(|(p, _)| p).collect();
        let then = move |name: String, format, cx: &mut App| {
            jobs::start(Order { name, ..Order::new(Work::Compress(format), items, Some(into)) }, cx);
        };
        let dialog = cx.new(|cx| Dialog::pack(about, name.trim_start_matches('/').to_string(), then, window, cx));
        self.show(dialog, window, cx);
    }

    fn write_note(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let items = self.folder(cx).read(cx).chosen_places();
        let Some(first) = items.first() else { return };
        let old = yonder(cx).tags.get(first).map(|t| t.note.clone()).unwrap_or_default();
        let title = match items.len() {
            1 => format!("Note on “{}”", first.name()),
            n => format!("Note on {}", yonder_core::text::items(n)),
        };
        let then =
            move |note: String, _: &mut Window, cx: &mut App| state::set_tag(&items, |t| t.note = note.clone(), cx);
        let dialog = cx.new(|cx| Dialog::note(title, old, then, window, cx));
        self.show(dialog, window, cx);
    }

    fn disconnect(&mut self, cx: &mut Context<Self>) {
        let source = self.folder(cx).read(cx).place().source.clone();
        if source.is_remote() {
            yonder(cx).hub.close(&source);
            toast(Tone::Good, format!("Disconnected from {}", source.label()), None, cx);
            self.act_on_folder(cx, |f, cx| f.go(Location::local(config::home()), cx));
        }
    }

    fn trash(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let items = self.folder(cx).read(cx).chosen_places();
        let Some(first) = items.first() else { return };
        if first.source != Source::LOCAL {
            // No trash on servers, and none for the administrator.
            return self.ask_to_delete(window, cx);
        }
        let order = Order::new(Work::Trash, items, None);
        if yonder(cx).settings.files.confirm_trash {
            let what = if order.items.len() == 1 {
                format!("“{}”", order.items[0].name())
            } else {
                yonder_core::text::items(order.items.len())
            };
            let dialog = cx.new(|cx| {
                Dialog::confirm(
                    format!("Move {what} to the trash?"),
                    "You can take it back with Undo.",
                    "Move to the trash",
                    false,
                    move |_, cx| jobs::start(order, cx),
                    cx,
                )
            });
            return self.show(dialog, window, cx);
        }
        jobs::start(order, cx);
    }

    fn undo(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(items) = jobs::undo(cx) {
            dialogs::before_deleting(items, true, window, cx);
        }
    }

    fn ask_to_delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let chosen = self.folder(cx).read(cx).chosen();
        let folders = chosen.iter().any(|(_, e)| e.kind == yonder_core::Kind::Dir);
        dialogs::before_deleting(chosen.into_iter().map(|(p, _)| p).collect(), folders, window, cx);
    }

    fn toggle_split(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.panes.len() > 1 {
            // The half in front is the one to keep.
            let keep = self.pane().clone();
            self.panes = vec![keep];
            self.lead = 0;
            self.focus_files(window, cx);
        } else {
            let view = self.folder(cx).read(cx).view(String::new(), cx);
            let pane = cx.new(|cx| Pane::new(&[view], 0, window, cx));
            self.adopt(pane, window, cx);
        }
        self.moved(window, cx);
    }

    /// Closes one thing: what lies above the files if there is something, and otherwise the tab. The window stays.
    fn close_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let covered = !self.dialogs.is_empty()
            || self.palette.is_some()
            || self.prefs.is_some()
            || self.overview.is_some()
            || self.quick.is_some()
            || self.sheet.is_some();
        if covered {
            return self.cancel(window, cx);
        }
        self.pane().clone().update(cx, |pane, cx| pane.close(pane.active, window, cx));
    }

    /// What a command does that shows the files in another way
    fn shows<A: 'static>(layout: Layout, cx: &mut Context<Self>) -> impl Fn(&A, &mut Window, &mut App) + use<A> {
        let shell = cx.weak_entity();
        move |_, _, cx| {
            let _ = shell.update(cx, |shell, cx| shell.act_on_folder(cx, |f, cx| f.set_layout(layout, cx)));
        }
    }

    fn close_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.leaving(window, cx, |_, window, cx| {
            state::save_all(cx);
            window.remove_window();
        });
    }

    fn reopen_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(view) = cx.global_mut::<Yonder>().closed.pop() {
            self.pane().clone().update(cx, |pane, cx| pane.add(&view, true, window, cx));
        }
    }

    fn pull(&mut self, e: &DragMoveEvent<Pull>, window: &mut Window, cx: &mut Context<Self>) {
        let x = e.event.position.x;
        match e.drag(cx).0 {
            Edge::Sidebar => {
                let width = f32::from(x).clamp(NARROW, WIDE);
                change_state(|s| s.sidebar = Some(width), cx);
            }
            Edge::Split => {
                let state = &yonder(cx).state;
                let left = if state.sidebar_hidden { px(0.) } else { sidebar_width(state.sidebar, &ui(cx)) };
                let room = window.viewport_size().width - left;
                self.split_at = ((x - left) / room).clamp(0.2, 0.8);
            }
        }
        cx.notify();
    }

    // ---- Parts

    /// A line that can be pulled to change the width of what is beside it.
    fn edge(&self, edge: Edge, ui: &Rc<Ui>) -> impl IntoElement + use<> {
        let color = ui.accent;
        let id = if edge == Edge::Sidebar { "pull-sidebar" } else { "pull-split" };
        div().relative().flex_none().w(px(1.)).h_full().bg(ui.border).child(
            div()
                .id(id)
                .absolute()
                .left(px(-3.))
                .w(ui.px(7.))
                .h_full()
                .occlude()
                .cursor_col_resize()
                .hover(move |d| d.bg(color.opacity(0.35)))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_drag(Pull(edge), |_, _, _, cx| cx.new(|_| Empty)),
        )
    }

    fn toasts(&self, ui: &Rc<Ui>, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let toasts: Vec<_> =
            yonder(cx)
                .toasts
                .iter()
                .map(|t| {
                    let (which, color) = match t.tone {
                        Tone::Good => (Icon::check, ui.success),
                        Tone::Plain => (Icon::info, ui.accent),
                        Tone::Bad => (Icon::warning, ui.danger),
                    };
                    let id = t.id;
                    let action = t.action.as_ref().map(|(name, action)| (name.clone(), action.boxed_clone()));
                    ui.floating()
                        .id(("toast-box", id))
                        .role(Role::Alert)
                        .aria_label(t.text.clone())
                        .flex()
                        .items_center()
                        .gap_2()
                        .py_2()
                        .pl_3()
                        .pr_2()
                        .max_w(ui.px(480.))
                        .child(icon(which, ui.px(17.), color))
                        .child(div().flex_1().min_w_0().child(t.text.clone()).children(
                            t.detail.clone().map(|d| div().text_size(ui.small()).text_color(ui.muted).child(d)),
                        ))
                        .children(action.map(|(name, action)| {
                            button(("toast-action", id), name, Look::Plain, ui).h(ui.px(24.)).on_click(
                                move |_, window, cx| {
                                    dismiss(id, cx);
                                    window.dispatch_action(action.boxed_clone(), cx);
                                },
                            )
                        }))
                        .child(
                            tool(("toast-close", id), Icon::close, false, ui)
                                .aria_label("Close")
                                .size(ui.px(22.))
                                .on_click(move |_, _, cx| dismiss(id, cx)),
                        )
                        .with_animation(
                            ("toast", id),
                            Animation::new(ui.time(190)).with_easing(ease_out_quint()),
                            |d, t| d.opacity(t).mt(px(14. * (1. - t))),
                        )
                })
                .collect();
        // Over the lines below the files, so that the last files stay in sight
        let up = if self.sheet.as_ref().is_some_and(|s| !s.small) { px(10.) } else { px(5.) };
        div()
            .absolute()
            .bottom(up)
            .left_0()
            .w_full()
            .flex()
            .flex_col()
            .items_center()
            .gap_2()
            .children(crate::sharing::cards(ui, cx))
            .children(toasts)
    }

    fn transfers(&self, ui: &Rc<Ui>, cx: &mut Context<Self>) -> Option<AnyElement> {
        let jobs = yonder(cx).jobs.clone();
        let list = &jobs.read(cx).list;
        // Work that is done in a blink needs no attention.
        let slow = list.iter().any(|j| j.is_running() && j.started.elapsed() > Duration::from_millis(500));
        if !self.transfers && !slow {
            return None;
        }
        let shown: Vec<_> = list
            .iter()
            .rev()
            .filter(|j| self.transfers || j.is_running())
            .map(|job| {
                let id = job.id;
                let running = job.is_running();
                let waits = job.unfinished.is_some();
                let color = if waits {
                    ui.warning
                } else if !job.problems.is_empty() {
                    ui.danger
                } else if running {
                    ui.accent
                } else {
                    ui.success
                };
                let part = if running { job.part() } else { Some(if waits { 0.5 } else { 1.0 }) };
                let problems = job.problems.iter().take(if self.transfers { 8 } else { 0 }).map(|(place, why)| {
                    div().text_size(ui.small()).text_color(ui.danger).child(format!("{}: {why}", place.name()))
                });
                let into = job.into.clone();
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .px_3()
                    .py_2()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .child(div().flex_1().min_w_0().truncate().child(job.title.clone()))
                            .when(running, |d| {
                                let jobs = jobs.clone();
                                d.child(
                                    tool(("stop", id), Icon::close, false, ui)
                                        .aria_label("Stop")
                                        .size(ui.px(20.))
                                        .on_click(move |_, _, cx| jobs.update(cx, |j, _| j.stop(id))),
                                )
                            })
                            .when(waits, |d| {
                                d.child(
                                    button(("go-on", id), "Continue", Look::Plain, ui)
                                        .h(ui.px(22.))
                                        .on_click(move |_, _, cx| jobs::go_on(id, cx)),
                                )
                                .child(
                                    tool(("give-up", id), Icon::trash, false, ui)
                                        .aria_label("Forget it, and remove what is incomplete")
                                        .tooltip(crate::widgets::tip("Forget it, and remove what is incomplete"))
                                        .size(ui.px(20.))
                                        .on_click(move |_, _, cx| jobs::give_up(id, cx)),
                                )
                            })
                            .when_some(into.filter(|_| !running && !waits), |d, into| {
                                d.child(
                                    tool(("show", id), Icon::folder, false, ui)
                                        .aria_label("Show")
                                        .size(ui.px(20.))
                                        .on_click(move |_, window, cx| Shell::go(into.clone(), false, window, cx)),
                                )
                            }),
                    )
                    .child(bar(part, color, ui, ("bar", id)))
                    .child(div().text_size(ui.small()).text_color(ui.muted).child(job.detail()))
                    .children(problems)
                    .when(job.refused.is_some(), |d| {
                        d.child(
                            div().flex().pt_1().child(
                                button(("as-admin", id), "Do it as administrator", Look::Plain, ui)
                                    .h(ui.px(24.))
                                    .on_click(move |_, _, cx| jobs::as_admin(id, cx)),
                            ),
                        )
                    })
            })
            .collect();
        let empty = shown.is_empty();
        // The list that was asked for leaves the path below the files free. What comes by itself leaves the files free.
        let below = ui.px(26.) + if yonder(cx).settings.look.path_bar { ui.px(24.) } else { px(0.) };
        let up = if self.transfers { below + px(8.) } else { px(5.) };
        let clear = {
            let jobs: Entity<Jobs> = jobs.clone();
            button("clear", "Clear the list", Look::Plain, ui)
                .h(ui.px(24.))
                .on_click(move |_, _, cx| jobs.update(cx, |j, cx| j.clear_finished(cx)))
        };
        let box_ = ui
            .floating()
            .absolute()
            .right(ui.px(14.))
            .w(ui.px(330.))
            .when(self.transfers, |d| {
                d.child(
                    div()
                        .flex()
                        .items_center()
                        .px_3()
                        .py_2()
                        .border_b_1()
                        .border_color(ui.border)
                        .child(div().flex_1().child(ui.heading("Transfers")))
                        .when(!empty, |d| d.child(clear))
                        .child(command_tool("toggle_transfers", Icon::close, false, true, ui).size(ui.px(22.))),
                )
            })
            .child(
                div()
                    .relative()
                    .child(
                        div()
                            .id("jobs")
                            .max_h(ui.px(320.))
                            .overflow_y_scroll()
                            .track_scroll(&self.transfers_scroll)
                            .py_1()
                            .children(shown)
                            .when(empty, |d| {
                                d.child(
                                    div().px_3().py_3().text_color(ui.muted).child("Nothing is being copied or moved."),
                                )
                            }),
                    )
                    .child(scrollbar("jobs-scroll", &self.transfers_scroll, ui)),
            )
            .with_animation("transfers-in", Animation::new(ui.time(160)).with_easing(ease_out_quint()), move |d, t| {
                d.opacity(t).bottom(up - px(10. * (1. - t)))
            });
        Some(box_.into_any_element())
    }

    /// Something in the middle of the window, with the rest darkened behind it.
    fn over(&self, id: &'static str, top: bool, child: AnyElement, ui: &Rc<Ui>) -> AnyElement {
        let shade = if ui.theme.dark { 0.45 } else { 0.22 };
        // As wide as it wants to be, but never wider than the window
        let box_ = div().flex().min_w_0().child(child).with_animation(
            id,
            Animation::new(ui.time(140)).with_easing(ease_out_quint()),
            |d, t| d.opacity(t).mt(px(-10. * (1. - t))),
        );
        div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .flex()
            .justify_center()
            .px(px(10.))
            .when(top, |d| d.items_start().pt(px(74.)))
            .when(!top, |d| d.items_center())
            .bg(black().opacity(if top { 0.0 } else { shade }))
            .occlude()
            .child(box_)
            .into_any_element()
    }

    fn act_on_folder(&self, cx: &mut Context<Self>, act: impl FnOnce(&mut Folder, &mut Context<Folder>)) {
        self.folder(cx).update(cx, act);
    }

    /// Buttons for the window itself, where the system leaves drawing them to us.
    fn controls(&self, window: &Window, ui: &Rc<Ui>) -> Option<impl IntoElement + use<>> {
        if cfg!(target_os = "macos") || !matches!(window.window_decorations(), Decorations::Client { .. }) {
            return None;
        }
        let can = window.window_controls();
        Some(
            div()
                .absolute()
                .top(ui.px(6.))
                .right(ui.px(8.))
                .flex()
                .gap_1()
                .when(can.minimize, |d| {
                    d.child(
                        tool("minimise", Icon::down, false, ui)
                            .aria_label("Minimise")
                            .on_click(|_, window, _| window.minimize_window()),
                    )
                })
                .when(can.maximize, |d| {
                    d.child(
                        tool("maximise", Icon::up, false, ui)
                            .aria_label("Maximise")
                            .on_click(|_, window, _| window.zoom_window()),
                    )
                })
                .child(
                    tool("close-window", Icon::close, false, ui)
                        .aria_label("Close")
                        .on_click(|_, window, _| window.remove_window()),
                ),
        )
    }
}

/// The empty parts at the top move the window, as a title bar would.
pub fn moves_window<E: InteractiveElement>(element: E) -> E {
    element.window_control_area(WindowControlArea::Drag).on_mouse_down(MouseButton::Left, |e, window, _| {
        if e.click_count == 2 { window.titlebar_double_click() } else { window.start_window_move() }
    })
}

/// As it was pulled, or else as wide as the usual names need
fn sidebar_width(pulled: Option<f32>, ui: &Ui) -> Pixels {
    pulled.map_or(ui.px(212.), px).clamp(px(NARROW), px(WIDE))
}

impl Render for Shell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // After a key press, the toolkit takes no notice of the pointer until the mouse moves. Dragging something in from
        // another app doesn't count as that, and the drop would be lost.
        if cx.has_active_drag() && window.last_input_was_keyboard() {
            window.defer(cx, |window, cx| {
                let position = window.mouse_position();
                let (pressed_button, modifiers) = (Some(MouseButton::Left), window.modifiers());
                window.dispatch_event(
                    PlatformInput::MouseMove(MouseMoveEvent { position, pressed_button, modifiers }),
                    cx,
                );
            });
        }
        let ui = ui(cx);
        let mac = cfg!(target_os = "macos") && !window.is_fullscreen();
        // Lengths in the layout that go with the size of the text
        window.set_rem_size(ui.px(16.));
        let state = &yonder(cx).state;
        let (hidden, width) = (state.sidebar_hidden, sidebar_width(state.sidebar, &ui));
        let sidebar = div()
            .flex_none()
            .h_full()
            .overflow_hidden()
            .bg(ui.sheet(ui.sidebar))
            .child(
                div()
                    .w(width)
                    .h_full()
                    .flex()
                    .flex_col()
                    .child(moves_window(div().id("sidebar-top")).flex_none().h(px(if mac { 38. } else { 10. })))
                    .child(div().flex_1().min_h_0().child(self.sidebar.clone())),
            )
            .with_spring(
                "sidebar",
                SpringAnimation::new(ui.spring()).to(if hidden { px(0.) } else { width }),
                |d, w: Pixels| d.w(w.max(px(0.))),
            );
        let lead = self.lead;
        let split = self.panes.len() > 1;
        let tabs: Vec<bool> = self.panes.iter().map(|p| p.read(cx).tabs.len() > 1).collect();
        for (at, pane) in self.panes.iter().enumerate() {
            let beside = split && tabs[1 - at];
            if pane.read(cx).beside_tabs != beside {
                pane.update(cx, |p, cx| {
                    p.beside_tabs = beside;
                    cx.notify();
                });
            }
        }
        let panes: Vec<AnyElement> =
            self.panes
                .iter()
                .enumerate()
                .flat_map(|(at, pane)| {
                    let share = if at == 0 { self.split_at } else { 1.0 - self.split_at };
                    let edge = (at > 0).then(|| self.edge(Edge::Split, &ui).into_any_element());
                    let half = div()
                        .flex()
                        .h_full()
                        .min_w_0()
                        .map(|d| {
                            if split { d.flex_basis(relative(share)).flex_grow_1().flex_shrink_1() } else { d.flex_1() }
                        })
                        .when(split && at != lead, |d| d.opacity(0.8))
                        // Whoever works with the files wants to copy them, and not what was selected beside them.
                        .capture_any_mouse_down(cx.listener(|this, _, _, cx| {
                            if let Some(dock) = this.dock.clone() {
                                dock.update(cx, |d, cx| d.select_none(cx));
                            }
                        }))
                        .child(pane.clone())
                        .into_any_element();
                    edge.into_iter().chain([half])
                })
                .collect();
        let dock_width = ui.px(340.).min(window.viewport_size().width * 0.4);
        let dock = self.dock.clone().map(|dock| {
            div()
                .flex_none()
                .h_full()
                .overflow_hidden()
                .border_l_1()
                .border_color(ui.border)
                .bg(ui.sheet(ui.background))
                .child(div().w(dock_width).h_full().child(dock))
                .with_spring("dock", SpringAnimation::new(ui.spring()).to(dock_width).from(px(0.)), |d, w: Pixels| {
                    d.w(w.max(px(0.)))
                })
        });
        let quick = self.quick.clone().map(|quick| {
            let size = window.viewport_size();
            let look = ui.floating().w(size.width * 0.72).h(size.height * 0.78).overflow_hidden().child(quick);
            let close = cx.listener(|this: &mut Self, _: &MouseDownEvent, _, cx| {
                this.quick = None;
                cx.notify();
            });
            self.over("quick-in", false, look.on_mouse_down_out(close).into_any_element(), &ui)
        });
        let sheet = self.sheet.clone().map(|sheet| {
            let size = window.viewport_size();
            let look = ui.floating().overflow_hidden().max_h(size.height * 0.94).child(sheet.view.clone());
            let look =
                if sheet.small { look } else { look.w((size.width * 0.86).min(px(1180.))).h(size.height * 0.84) };
            self.over("sheet-in", false, look.into_any_element(), &ui)
        });
        let palette = self.palette.clone().map(|p| self.over("palette-in", true, p.into_any_element(), &ui));
        let dialog = self.dialogs.front().cloned().map(|d| self.over("dialog-in", false, d.into_any_element(), &ui));
        let overview = self.overview.clone().map(|o| {
            let whole = div().absolute().top_0().left_0().size_full().bg(ui.background).occlude();
            whole.when(mac && hidden, |d| d.pt(px(26.))).child(o)
        });
        let prefs = self.prefs.clone().map(|p| {
            div().absolute().top_0().left_0().size_full().bg(ui.background).occlude().child(p).with_animation(
                "prefs-in",
                Animation::new(ui.time(170)).with_easing(ease_out_quint()),
                |d, t| d.opacity(t).left(px(18. * (1. - t))),
            )
        });
        let main = div()
            .relative()
            .flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .bg(ui.sheet(ui.bar))
            // Without the sidebar, the window's own buttons are above the files.
            .when(mac && hidden, |d| d.pt(px(26.)))
            .children(panes)
            .children(dock)
            .children(overview)
            .children(prefs);
        div()
            .id("yonder")
            .key_context("Yonder")
            .on_modifiers_changed(
                cx.listener(|this, e: &ModifiersChangedEvent, window, cx| this.hint(e.modifiers, window, cx)),
            )
            .capture_key_down(cx.listener(|this, _, _, _| this.hinting = None))
            .capture_any_mouse_down(cx.listener(|this, _, _, _| this.hinting = None))
            .relative()
            .flex()
            .size_full()
            .font_family(ui.font.clone())
            .text_size(ui.size)
            .line_height(relative(1.4))
            .text_color(ui.text)
            .when(!ui.see_through, |d| d.bg(ui.background))
            .on_drag_move::<Pull>(cx.listener(Self::pull))
            .on_action(cx.listener(|this, _: &Cancel, window, cx| this.cancel(window, cx)))
            .on_action(cx.listener(|this, _: &QuickLook, window, cx| this.quick_look(window, cx)))
            .on_action(cx.listener(|this, _: &FullQuickLook, window, cx| this.full_quick_look(window, cx)))
            .on_action(cx.listener(|this, _: &Edit, window, cx| this.edit(window, cx)))
            .on_action(
                cx.listener(|this, _: &Convert, window, cx| crate::convert::open(this.chosen_files(cx), window, cx)),
            )
            .on_action(cx.listener(|this, _: &EditOutside, _, cx| {
                for (place, entry) in this.chosen_files(cx).into_iter().take(10) {
                    system::open(place, entry, true, cx);
                }
            }))
            .on_action(
                cx.listener(|this, _: &NewFolder, window, cx| this.act_on_folder(cx, |f, cx| f.make(true, window, cx))),
            )
            .on_action(
                cx.listener(|this, _: &NewFile, window, cx| this.act_on_folder(cx, |f, cx| f.make(false, window, cx))),
            )
            .on_action(cx.listener(|this, _: &Copy, _, cx| {
                // Text that is selected in what is looked at, and otherwise the files
                let looked = this.quick.clone().or_else(|| this.dock.clone());
                if !looked.is_some_and(|q| q.update(cx, |q, cx| q.copy(cx))) {
                    system::copy(this.folder(cx).read(cx).chosen_places(), false, cx);
                }
            }))
            .on_action(
                cx.listener(|this, _: &Cut, _, cx| system::copy(this.folder(cx).read(cx).chosen_places(), true, cx)),
            )
            .on_action(
                cx.listener(|this, _: &Paste, _, cx| {
                    system::paste(this.folder(cx).read(cx).place().clone(), false, cx)
                }),
            )
            .on_action(cx.listener(|this, _: &MoveHere, _, cx| {
                system::paste(this.folder(cx).read(cx).place().clone(), true, cx)
            }))
            .on_action(cx.listener(|this, _: &CopyToOther, _, cx| this.send_to_other(Work::Copy, cx)))
            .on_action(cx.listener(|this, _: &MoveToOther, _, cx| this.send_to_other(Work::Move, cx)))
            .on_action(cx.listener(|this, _: &Duplicate, _, cx| {
                let folder = this.folder(cx);
                let (items, into) = (folder.read(cx).chosen_places(), folder.read(cx).place().clone());
                jobs::start_asking(Order::new(Work::Copy, items, Some(into)), cx);
            }))
            .on_action(cx.listener(|this, _: &CopyPath, _, cx| {
                let folder = this.folder(cx).read(cx);
                let items = if folder.picked == 0 && folder.cursor.is_none() {
                    vec![folder.place().clone()]
                } else {
                    folder.chosen_places()
                };
                system::copy_paths(&items, cx);
            }))
            .on_action(cx.listener(|this, _: &Trash, window, cx| this.trash(window, cx)))
            .on_action(cx.listener(|this, _: &Delete, window, cx| this.ask_to_delete(window, cx)))
            .on_action(cx.listener(|this, _: &Undo, window, cx| this.undo(window, cx)))
            .on_action(cx.listener(|this, _: &Info, window, cx| {
                let items = this.folder(cx).read(cx).chosen();
                if !items.is_empty() {
                    let dialog = cx.new(|cx| Dialog::info(items, cx));
                    this.show(dialog, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &Reveal, _, cx| {
                let folder = this.folder(cx).read(cx);
                let place = folder.at_cursor().map_or_else(|| folder.place().clone(), |(p, _)| p);
                system::reveal(&place, cx);
            }))
            .on_action(
                cx.listener(|this, _: &Terminal, _, cx| {
                    system::terminal(&this.folder(cx).read(cx).place().clone(), cx)
                }),
            )
            .on_action(cx.listener(|this, _: &Back, _, cx| this.act_on_folder(cx, |f, cx| f.go_back(cx))))
            .on_action(cx.listener(|this, _: &Forward, _, cx| this.act_on_folder(cx, |f, cx| f.go_forward(cx))))
            .on_action(cx.listener(|this, _: &Refresh, _, cx| this.act_on_folder(cx, |f, cx| f.refresh(cx))))
            .on_action(
                cx.listener(|_, _: &GoHome, window, cx| Shell::go_later(Location::local(config::home()), window, cx)),
            )
            .on_action(cx.listener(|this, _: &GoTo, window, cx| this.open_palette(Mode::Go, window, cx)))
            .on_action(cx.listener(|this, _: &Find, window, cx| this.open_palette(Mode::Find, window, cx)))
            .on_action(cx.listener(|this, _: &Commands, window, cx| this.open_palette(Mode::Commands, window, cx)))
            .on_action(cx.listener(|this, _: &FocusFilter, window, cx| {
                let input = this.folder(cx).read(cx).filter.clone();
                input.update(cx, |i, cx| i.select(0..usize::MAX, cx));
                window.focus(&input.focus_handle(cx), cx);
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &Admin, _, cx| {
                if cfg!(unix) || this.folder(cx).read(cx).place().source.is_remote() {
                    this.act_on_folder(cx, |f, cx| f.toggle_admin(cx));
                } else {
                    toast(Tone::Plain, "On Windows, start Yonder as an administrator instead", None, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &Disconnect, _, cx| this.disconnect(cx)))
            .on_action(cx.listener(|this, _: &ReadOnly, _, cx| {
                let source = this.folder(cx).read(cx).place().source.clone();
                if !source.is_remote() {
                    return toast(Tone::Plain, "Only servers, containers and storage can be read-only", None, cx);
                }
                let on = !yonder(cx).hub.locks.has(&source);
                crate::sidebar::set_read_only(&source, on, cx);
            }))
            .on_action(cx.listener(|this, _: &RenameMany, window, cx| {
                let chosen = this.folder(cx).read(cx).chosen();
                crate::names::open(chosen, window, cx);
            }))
            .on_action(cx.listener(|this, _: &Extract, _, cx| this.extract(cx)))
            .on_action(cx.listener(|this, _: &Compress, window, cx| this.compress(window, cx)))
            .on_action(cx.listener(|this, _: &PickColour, window, cx| {
                let chosen = this.folder(cx).read(cx).chosen();
                if !chosen.is_empty() {
                    crate::menu::colours(chosen, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &EditNote, window, cx| this.write_note(window, cx)))
            .on_action(cx.listener(|this, _: &Follow, window, cx| this.follow_log(window, cx)))
            .on_action(cx.listener(|this, _: &SearchInside, window, cx| this.search_inside(window, cx)))
            .on_action(cx.listener(|this, _: &Tagged, window, cx| this.open_palette(Mode::Tagged(None), window, cx)))
            .on_action(cx.listener(|this, _: &Compare, window, cx| this.compare(window, cx)))
            .on_action(
                cx.listener(|this, _: &DiskMap, window, cx| crate::disk_map::open(this.folder_meant(cx), window, cx)),
            )
            .on_action(cx.listener(|this, _: &Duplicates, window, cx| {
                let hidden = this.folder(cx).read(cx).hidden;
                crate::twins::open(this.folder_meant(cx), hidden, window, cx)
            }))
            .on_action(cx.listener(|this, _: &Overview, window, cx| this.toggle_overview(window, cx)))
            .on_action(cx.listener(|this, _: &OwnCommands, window, cx| this.open_prefs(Section::Commands, window, cx)))
            .on_action(cx.listener(|_, _: &AddStorage, window, cx| crate::accounts::NewStorage::open(window, cx)))
            .on_action(cx.listener(|_, _: &Welcome, window, cx| crate::welcome::open(window, cx)))
            .on_action(cx.listener(|_, _: &LookForUpdates, _, cx| crate::welcome::look_for_updates(true, cx)))
            .on_action(cx.listener(|_, page: &OpenPage, _, cx| cx.open_url(&page.0)))
            .on_action(cx.listener(|_, own: &RunOwn, window, cx| {
                // Later, because it asks this window what is selected.
                let (at, shell) = (own.0, cx.entity());
                window.defer(cx, move |window, cx| crate::own::run(at, &shell, window, cx));
            }))
            .on_action(cx.listener(|this, _: &SendTo, window, cx| {
                let items = this.folder(cx).read(cx).chosen().into_iter().map(|(place, _)| place).collect();
                crate::people::open(items, window, cx)
            }))
            .on_action(cx.listener(|_, _: &Friends, window, cx| crate::people::open(Vec::new(), window, cx)))
            .on_action(
                cx.listener(|this, _: &SharingSettings, window, cx| this.open_prefs(Section::Sharing, window, cx)),
            )
            .on_action(cx.listener(|_, there: &crate::sharing::ShowThere, window, cx| {
                let path = there.0.clone();
                window.defer(cx, move |window, cx| crate::sharing::show_there(&path, window, cx));
            }))
            .on_action(cx.listener(|_, go: &jobs::GoOn, _, cx| {
                let id = go.0;
                cx.defer(move |cx| jobs::go_on(id, cx));
            }))
            .on_action(Self::shows::<AsList>(Layout::List, cx))
            .on_action(Self::shows::<AsGrid>(Layout::Grid, cx))
            .on_action(Self::shows::<AsCards>(Layout::Cards, cx))
            .on_action(Self::shows::<AsCompact>(Layout::Compact, cx))
            .on_action(Self::shows::<AsTree>(Layout::Tree, cx))
            .on_action(Self::shows::<AsColumns>(Layout::Columns, cx))
            .on_action(Self::shows::<AsGallery>(Layout::Gallery, cx))
            .on_action(|_: &BiggerTiles, _, cx| change_settings(|s| s.look.tiles = s.look.tiles.step(1), cx))
            .on_action(|_: &SmallerTiles, _, cx| change_settings(|s| s.look.tiles = s.look.tiles.step(-1), cx))
            .on_action(
                cx.listener(|this, _: &SortByName, _, cx| this.act_on_folder(cx, |f, cx| f.sort_by(SortKey::Name, cx))),
            )
            .on_action(cx.listener(|this, _: &SortByModified, _, cx| {
                this.act_on_folder(cx, |f, cx| f.sort_by(SortKey::Modified, cx))
            }))
            .on_action(
                cx.listener(|this, _: &SortBySize, _, cx| this.act_on_folder(cx, |f, cx| f.sort_by(SortKey::Size, cx))),
            )
            .on_action(
                cx.listener(|this, _: &SortByKind, _, cx| this.act_on_folder(cx, |f, cx| f.sort_by(SortKey::Kind, cx))),
            )
            .on_action(
                cx.listener(|this, _: &ToggleHidden, _, cx| {
                    this.act_on_folder(cx, |f, cx| f.set_hidden(!f.hidden, cx))
                }),
            )
            .on_action(cx.listener(|_, _: &ToggleSidebar, _, cx| {
                change_state(|s| s.sidebar_hidden = !s.sidebar_hidden, cx);
                cx.notify();
            }))
            .on_action(cx.listener(|_, _: &TogglePathBar, _, cx| {
                change_settings(|s| s.look.path_bar = !s.look.path_bar, cx);
            }))
            .on_action(cx.listener(|this, _: &TogglePreview, _, cx| {
                this.dock = match this.dock.take() {
                    Some(_) => None,
                    None => Some(cx.new(|cx| Quick::new(false, cx))),
                };
                this.follow(cx);
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &ToggleSplit, window, cx| this.toggle_split(window, cx)))
            .on_action(cx.listener(|this, _: &ToggleTransfers, _, cx| {
                this.transfers = !this.transfers;
                cx.notify();
            }))
            .on_action(cx.listener(|_, _: &Bigger, _, cx| {
                change_settings(|s| s.look.font_size = (s.look.font_size + 1.).min(24.), cx)
            }))
            .on_action(cx.listener(|_, _: &Smaller, _, cx| {
                change_settings(|s| s.look.font_size = (s.look.font_size - 1.).max(10.), cx)
            }))
            .on_action(cx.listener(|_, _: &UsualSize, _, cx| change_settings(|s| s.look.font_size = 13., cx)))
            .on_action(|_: &FullScreen, window, _| window.toggle_fullscreen())
            .on_action(cx.listener(|this, _: &SaveView, window, cx| {
                let folder = this.folder(cx).read(cx);
                let filter = folder.filter.read(cx).text().to_string();
                let name = if filter.is_empty() {
                    folder.place().name()
                } else {
                    format!("{}: {filter}", folder.place().name())
                };
                let view = folder.view(name, cx);
                this.name_view(view, None, window, cx);
            }))
            .on_action(cx.listener(|this, _: &AddFavourite, _, cx| {
                let folder = this.folder(cx).read(cx);
                let place = match folder.at_cursor() {
                    Some((place, entry)) if entry.is_dir() && folder.picked == 1 => place,
                    _ => folder.place().clone(),
                };
                system::add_favourite(place, cx);
            }))
            .on_action(cx.listener(|this, _: &NewTab, window, cx| {
                let place = this.folder(cx).read(cx).place().clone();
                this.open_tab(place, true, window, cx);
            }))
            .on_action(cx.listener(|this, _: &CloseTab, window, cx| this.close_tab(window, cx)))
            .on_action(cx.listener(|this, _: &CloseWindow, window, cx| this.close_window(window, cx)))
            .on_action(cx.listener(|this, _: &ReopenTab, window, cx| this.reopen_tab(window, cx)))
            .on_action(cx.listener(|this, _: &NextTab, window, cx| {
                this.pane().clone().update(cx, |p, cx| p.cycle(1, window, cx))
            }))
            .on_action(cx.listener(|this, _: &PreviousTab, window, cx| {
                this.pane().clone().update(cx, |p, cx| p.cycle(-1, window, cx))
            }))
            .on_action(|e: &TurnOn, window, cx| {
                crate::servers::turn_off(&e.0.source, false, cx);
                let place = e.0.clone();
                window.defer(cx, move |window, cx| Shell::go(place, false, window, cx));
            })
            .on_action(cx.listener(|this, tab: &ToTab, window, cx| {
                this.pane().clone().update(cx, |p, cx| p.show(tab.0, window, cx))
            }))
            .on_action(cx.listener(|this, _: &OtherHalf, window, cx| {
                if this.panes.len() > 1 {
                    this.lead = 1 - this.lead;
                    this.focus_files(window, cx);
                    this.moved(window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &Settings, window, cx| this.open_prefs(Section::Look, window, cx)))
            .on_action(cx.listener(|this, _: &Storage, window, cx| this.open_prefs(Section::Storage, window, cx)))
            .on_action(cx.listener(|this, _: &Shortcuts, window, cx| this.open_prefs(Section::Keys, window, cx)))
            .on_action(cx.listener(|this, _: &About, window, cx| this.open_prefs(Section::About, window, cx)))
            .on_action(cx.listener(|_, action: &system::ReplaceOriginal, _, cx| {
                if let Some(place) = Location::parse(&action.0, None, OsStr::new("/").as_ref(), |_| true) {
                    system::send_back(place, true, cx);
                }
            }))
            .child(sidebar)
            .when(!hidden, |d| d.child(self.edge(Edge::Sidebar, &ui)))
            .child(main)
            .children(sheet)
            .children(quick)
            .children(self.transfers(&ui, cx))
            .children(palette)
            .children(dialog)
            .child(self.toasts(&ui, cx))
            .children(self.controls(window, &ui))
            .children(self.menu.clone())
            .on_drop::<Dragged>(|_, _, _| {})
    }
}

impl Shell {
    /// For use inside a change of the shell itself.
    fn go_later(place: Location, window: &mut Window, cx: &mut Context<Self>) {
        window.defer(cx, move |window, cx| Shell::go(place, false, window, cx));
    }
}

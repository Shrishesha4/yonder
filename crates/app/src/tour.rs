//! A walk through the real window without showing it: presses keys, checks what happened, and saves pictures.
//! `packaging/tour.sh` runs it on a made-up home folder, and nothing else should.

mod index;
mod media;
mod sharing;
mod views;

use crate::compare_view::Compare;
use crate::contents::Contents;
use crate::disk_map::DiskMap;
use crate::log_view::{Least, LogView};
use crate::names::Names;
use crate::shell::Shell;
use crate::state::{self, Tone, toast, yonder};
use crate::twins::Twins;
use crate::{icons, prefs::Section};
use gpui::{
    AnyWindowHandle, App, AppContext, Bounds, Context, Entity, FileDropEvent, Modifiers, MouseButton, Pixels, Point,
    Window, WindowHandle, point, px, size,
};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};
use yonder_core::compare::{Plan, State as Same};
use yonder_core::config::{self, Layout, OwnCommand, View};
use yonder_core::git::Mark;
use yonder_core::ssh::Host;
use yonder_core::{Location, Source};

struct Tour {
    cx: gpui::VisualTestAppContext,
    window: WindowHandle<Shell>,
    out: PathBuf,
    only: Option<String>,
    failed: usize,
    checks: usize,
}

type Part = fn(&mut Tour, &Path);
type Look<'a> = &'a dyn Fn(&Shell, &App) -> bool;

impl Tour {
    /// Lets time pass, for the window and for the threads behind it.
    fn wait(&mut self, ms: u64) {
        let start = Instant::now();
        let mut last = start;
        loop {
            // macOS's own player works on this thread while nothing else does.
            // SAFETY: only lets the system do what is waiting.
            #[cfg(target_os = "macos")]
            unsafe {
                use objc2_core_foundation::{CFRunLoop, kCFRunLoopDefaultMode};
                CFRunLoop::run_in_mode(kCFRunLoopDefaultMode, 0.001, true);
            }
            std::thread::sleep(Duration::from_millis(4));
            let now = Instant::now();
            self.cx.advance_clock(now - last);
            last = now;
            self.cx.run_until_parked();
            if start.elapsed() >= Duration::from_millis(ms) {
                return;
            }
        }
    }

    fn any(&self) -> AnyWindowHandle {
        self.window.into()
    }

    fn with<R>(&mut self, f: impl FnOnce(&mut Shell, &mut Window, &mut Context<Shell>) -> R) -> R {
        let window = self.window;
        let result = self.cx.update(|cx| window.update(cx, f)).expect("the window is open");
        self.cx.run_until_parked();
        result
    }

    fn keys(&mut self, keys: &str) {
        let window = self.any();
        self.cx.simulate_keystrokes(window, keys);
        self.wait(30);
    }

    fn write(&mut self, text: &str) {
        let window = self.any();
        self.cx.simulate_input(window, text);
        self.wait(30);
    }

    fn drag(&mut self, from: Point<Pixels>, to: Point<Pixels>, picture: &str) {
        let (window, none) = (self.any(), Modifiers::default());
        self.cx.simulate_mouse_move(window, from, None, none);
        self.cx.simulate_mouse_down(window, from, MouseButton::Left, none);
        for step in 1..=6 {
            let at = from + (to - from) * (step as f32 / 6.);
            self.cx.simulate_mouse_move(window, at, MouseButton::Left, none);
            self.wait(20);
        }
        self.picture(picture);
        self.cx.simulate_mouse_up(window, to, MouseButton::Left, none);
        self.wait(50);
    }

    fn click(&mut self, at: Point<Pixels>) {
        let window = self.any();
        self.cx.simulate_mouse_move(window, at, None, Modifiers::default());
        self.cx.simulate_click(window, at, Modifiers::default());
        self.wait(50);
    }

    /// Where something is drawn right now
    fn at(&mut self, name: &str) -> Option<Bounds<Pixels>> {
        crate::widgets::SEEN.with_borrow_mut(|seen| seen.clear());
        for _ in 0..3 {
            self.wait(20);
            self.with(|_, window, cx| {
                window.refresh();
                window.defer(cx, |window, cx| window.draw(cx).clear(cx));
            });
        }
        crate::widgets::SEEN.with_borrow(|seen| seen.get(name).copied())
    }

    /// Nothing above the files lies on top of something else, and the path can be read.
    fn check_tools(&mut self, when: &str) {
        // The sidebar may still be on its way.
        let mut settled = false;
        for _ in 0..40 {
            self.at("steps");
            let same = self.with(|s, _, cx| s.panes.iter().all(|p| p.read(cx).is_settled()));
            if same && settled {
                break;
            }
            settled = same;
        }
        let room = f32::from(self.at("steps").expect("the steps").size.width);
        self.check(&format!("{when}, there is room for the path ({room})"), room >= 40.);
        let row = ["path", "filter", "more"].map(|name| self.at(name).unwrap_or_else(|| panic!("{name} is there")));
        self.check(&format!("{when}, it isn't drawn again and again"), settled);
        self.check(&format!("{when}, nothing covers the path"), row[0].right() <= row[1].left());
        self.check(&format!("{when}, nothing covers the filter"), row[1].right() <= row[2].left());
        let bar = self.at("path-bar").expect("the path bar");
        let top = self.at("way-0").expect("its first step");
        self.check(
            &format!("{when}, the way to the top is in sight"),
            top.left() >= bar.left() && top.right() < bar.right(),
        );
        self.check(&format!("{when}, the buttons stay in their half"), row[2].right() <= bar.right());
        for chip in ["end-admin", "host", "read-only", "branch"] {
            if let Some(chip) = self.at(chip) {
                let inside = chip.left() >= row[0].left() && chip.right() <= row[0].right();
                self.check(&format!("{when}, {chip:?} stays in the field"), inside);
            }
        }
    }

    fn drop_from_outside(&mut self, paths: gpui::ExternalPaths, at: Point<Pixels>) {
        let window = self.any();
        self.cx.simulate_event(window, FileDropEvent::Entered { position: at, paths });
        self.cx.simulate_event(window, FileDropEvent::Pending { position: at });
        self.wait(30);
        self.cx.simulate_event(window, FileDropEvent::Submit { position: at });
        self.wait(50);
    }

    /// Undoes the last step, once everything is done.
    fn undo(&mut self) {
        self.see("nothing is running", &|_, cx| yonder(cx).jobs.read(cx).list.iter().all(|j| !j.is_running()));
        self.keys("cmd-z");
    }

    /// Waits until something is so, and counts it as a failure if it never is.
    fn see(&mut self, what: &str, look: Look) -> bool {
        self.checks += 1;
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(3) {
            if self.with(|shell, _, cx| look(shell, cx)) {
                return true;
            }
            self.wait(15);
        }
        self.failed += 1;
        eprintln!("NOT SO: {what}");
        self.picture(&format!("failed-{}", what.replace(' ', "-")));
        false
    }

    fn check(&mut self, what: &str, so: bool) {
        self.checks += 1;
        if !so {
            self.failed += 1;
            eprintln!("NOT SO: {what}");
        }
    }

    fn draw(&mut self) {
        self.with(|_, window, cx| {
            window.refresh();
            window.defer(cx, |window, cx| window.draw(cx).clear(cx));
        });
    }

    fn picture(&mut self, name: &str) {
        let window = self.any();
        // Movements only go on when something is drawn, and nobody draws a window that can't be seen.
        for _ in 0..8 {
            self.wait(60);
            self.draw();
        }
        match self.cx.capture_screenshot(window) {
            Ok(picture) => picture.save(self.out.join(format!("{name}.png"))).expect("saves a picture"),
            Err(e) => {
                eprintln!("no picture of {name}: {e}");
                self.failed += 1;
            }
        }
    }

    fn go(&mut self, place: impl Into<PathBuf>) {
        let place = Location::local(place.into());
        let to = place.clone();
        let window = self.window;
        self.cx
            .update(|cx| {
                window.update(cx, |_, window, cx| window.defer(cx, move |window, cx| Shell::go(to, false, window, cx)))
            })
            .expect("open");
        self.see(&format!("{place} is shown"), &|s, cx| {
            let folder = s.folder(cx);
            let folder = folder.read(cx);
            *folder.place() == place && folder.loading.is_none()
        });
    }

    /// Runs one part, unless only another one was asked for.
    fn part(&mut self, name: &str, run: impl FnOnce(&mut Self)) {
        if self.only.as_deref().is_some_and(|o| !name.contains(o)) {
            return;
        }
        let (start, before) = (Instant::now(), self.failed);
        run(self);
        // Back to a plain window, whatever the part left open
        for _ in 0..4 {
            self.keys("escape");
        }
        let word = if self.failed == before { "ok" } else { "FAILED" };
        println!("{word:<7} {name} ({:.1} s)", start.elapsed().as_secs_f32());
    }
}

fn names(shell: &Shell, cx: &App) -> Vec<String> {
    let folder = shell.folder(cx);
    let folder = folder.read(cx);
    folder.order.iter().map(|&i| folder.listing.name(i as usize).to_string_lossy().into_owned()).collect()
}

fn chosen(shell: &Shell, cx: &App) -> Vec<String> {
    shell.folder(cx).read(cx).chosen_places().iter().map(|p| p.name()).collect()
}

pub fn run(out: PathBuf) -> i32 {
    assert!(std::env::var_os("YONDER_HOME").is_some(), "only on a made-up home folder");
    let home = config::home();
    samples(&home).expect("makes the samples");
    let mut cx = gpui::VisualTestAppContext::with_asset_source(
        gpui_platform::current_platform(false),
        std::sync::Arc::new(icons::Icons),
    );
    cx.executor().allow_parking();
    cx.update(state::start);
    let view = |place: PathBuf| View {
        name: String::new(),
        place: Location::local(place),
        layout: Layout::List,
        sort: Default::default(),
        filter: String::new(),
        hidden: false,
    };
    let views = vec![view(home.join("Projects/lighthouse")), view(home.join("Pictures"))];
    let window = cx
        .open_offscreen_window(size(px(1120.), px(720.)), |window, cx| cx.new(|cx| Shell::new(views, 0, window, cx)))
        .expect("a window");
    let only = std::env::var("ONLY").ok().filter(|o| !o.is_empty());
    let mut t = Tour { cx, window, out, only, failed: 0, checks: 0 };
    t.wait(300);
    // Each group can run by itself, so that several can at the same time.
    let group = std::env::var("GROUP").unwrap_or_default();
    let all: [(&str, Part); 15] = [
        ("looking", looking),
        ("views", views::views),
        ("viewing", media::viewing),
        ("editing", media::editing),
        ("making", media::making),
        ("sharing", sharing::sharing),
        ("moving", moving),
        ("working", working),
        ("settings", settings),
        ("index", index::index),
        ("tools", tools),
        ("places", places),
        ("servers", servers),
        ("large", large),
        ("pictures", pictures),
    ];
    for (_, run) in all.iter().filter(|(name, _)| group.is_empty() || group == *name) {
        run(&mut t, &home);
    }
    println!("{} checks, {} failed", t.checks, t.failed);
    i32::from(t.failed > 0)
}

fn looking(t: &mut Tour, home: &Path) {
    let project = home.join("Projects/lighthouse");
    t.part("start", |t| {
        t.keys("down");
        t.see("the keyboard works before any click", &|s, cx| chosen(s, cx) == ["assets"]);
        let title = t.with(|_, window, _| window.window_title());
        t.check("the window has the folder's name", title == "lighthouse");
    });
    t.part("list", |t| {
        t.go(&project);
        t.see("folders come first, by name", &|s, cx| {
            names(s, cx).starts_with(&["assets".into(), "docs".into(), "src".into()])
        });
        t.keys("down down down down");
        t.picture("list");
        t.keys("cmd-shift-.");
        t.see("hidden files are shown", &|s, cx| names(s, cx).contains(&".gitignore".into()));
        t.keys("cmd-shift-.");
        t.see("and hidden again", &|s, cx| !names(s, cx).contains(&".gitignore".into()));
        t.keys("ctrl-cmd-3");
        t.see("sorted by size, largest first", &|s, cx| s.folder(cx).read(cx).sort.descending);
        t.keys("ctrl-cmd-1");
    });
    t.part("filter", |t| {
        t.go(&project);
        t.keys("cmd-f");
        t.write("*.toml");
        t.see("only what fits is shown", &|s, cx| names(s, cx) == ["Cargo.toml"]);
        t.picture("filter");
        t.keys("escape escape");
        t.see("escape clears it", &|s, cx| names(s, cx).len() > 4);
        t.keys("r e a");
        t.see("typing a name jumps to it", &|s, cx| chosen(s, cx) == ["README.md"]);
    });
    t.part("quick look", |t| {
        t.go(project.join("src"));
        t.keys("r e n");
        t.see("the file is selected", &|s, cx| chosen(s, cx) == ["render.rs"]);
        t.keys("space");
        t.see("quick look is open", &|s, _| s.quick.is_some());
        t.wait(400);
        t.picture("quick-look-code");
        let colours = |s: &Shell, cx: &App| s.quick.as_ref().is_some_and(|q| q.read(cx).fits(cx));
        for (name, mode) in [("light", config::Mode::Light), ("dark", config::Mode::Dark)] {
            t.cx.update(|cx| state::change_settings(|s| s.theme.mode = mode, cx));
            t.see(&format!("open code gets the colours of the {name} theme"), &colours);
        }
        t.keys("down");
        t.wait(200);
        t.keys("space");
        t.go(home.join("Pictures"));
        t.keys("down space");
        t.see("quick look is open again", &|s, _| s.quick.is_some());
        t.wait(500);
        t.picture("quick-look-picture");
        t.keys("space cmd-alt-p");
        t.go(&project);
        t.keys("end");
        t.wait(400);
        t.picture("preview");
        t.keys("cmd-alt-p");
    });
    t.part("grid", |t| {
        t.go(home.join("Pictures"));
        t.keys("cmd-alt-2");
        t.wait(1800);
        t.keys("right right down");
        t.picture("grid");
        t.keys("cmd-alt-1");
    });
}

fn moving(t: &mut Tour, home: &Path) {
    let project = home.join("Projects/lighthouse");
    t.part("history and keys", |t| {
        t.go(home.join("Projects"));
        t.keys("home enter");
        t.see("enter opens a folder", &|s, cx| {
            s.folder(cx).read(cx).place().path.parent() == Some(&home.join("Projects"))
        });
        t.keys("cmd-up");
        t.see("up goes to the enclosing folder, with the last one selected", &|s, cx| {
            s.folder(cx).read(cx).place().path == home.join("Projects") && chosen(s, cx).len() == 1
        });
        t.keys("cmd-[");
        t.see("back", &|s, cx| s.folder(cx).read(cx).place().path != home.join("Projects"));
        t.keys("cmd-]");
        t.see("forward", &|s, cx| s.folder(cx).read(cx).place().path == home.join("Projects"));
        t.go(&project);
        t.keys("home shift-down shift-down");
        t.see("shift extends the selection", &|s, cx| chosen(s, cx).len() == 3);
        t.keys("cmd-a");
        t.see("all are selected", &|s, cx| chosen(s, cx).len() == names(s, cx).len());
        t.keys("escape");
        t.see("escape selects only one", &|s, cx| chosen(s, cx).len() <= 1);
    });
    t.part("too few rights", |t| {
        let shut = home.join("Documents/shut");
        fs::create_dir_all(&shut).expect("makes a folder");
        fs::write(shut.join("keep.txt"), "stays").expect("writes");
        let close = |mode| {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&shut, fs::Permissions::from_mode(mode)).expect("changes the rights");
        };
        close(0o555);
        t.go(&project);
        t.keys("r e a cmd-c");
        t.go(&shut);
        t.keys("cmd-v");
        t.see("a copy that is refused asks for more rights", &|s, _| s.dialogs.len() == 1);
        t.picture("needs-admin");
        let toasts = t.cx.update(|cx| yonder(cx).toasts.len());
        t.keys("escape");
        t.see("the answer can be no", &|s, cx| {
            s.dialogs.is_empty() && yonder(cx).jobs.read(cx).list.last().is_some_and(|j| !j.is_running())
        });
        let same = t.cx.update(|cx| yonder(cx).toasts.len()) <= toasts;
        t.check("and then nobody complains about it", same);
        t.keys("cmd-j");
        t.see("the list keeps the offer", &|s, cx| {
            s.transfers && yonder(cx).jobs.read(cx).list.last().is_some_and(|j| j.refused.is_some())
        });
        t.picture("needs-admin-later");
        t.keys("cmd-j");
        t.keys("cmd-shift-n");
        t.see("so does a new folder", &|s, _| s.dialogs.len() == 1);
        t.keys("escape");
        t.keys("home f2 x enter");
        t.see("and a new name", &|s, _| s.dialogs.len() == 1);
        t.keys("escape");
        t.keys("home cmd-backspace");
        t.see("and what is meant for the trash", &|s, _| s.dialogs.len() == 1);
        t.picture("needs-admin-trash");
        t.keys("escape");
        t.check("nothing was changed", fs::read_to_string(shut.join("keep.txt")).is_ok_and(|t| t == "stays"));
        t.check("nothing was added", fs::read_dir(&shut).expect("reads").count() == 1);
        close(0o755);
        t.go(home.join("Documents"));
        fs::remove_dir_all(&shut).expect("removes it");
    });
    t.part("tabs", |t| {
        let before = t.with(|s, _, cx| s.pane().read(cx).tabs.len());
        t.keys("cmd-t");
        t.see("a new tab", &|s, cx| s.pane().read(cx).tabs.len() == before + 1);
        t.keys("cmd-w");
        t.see("closed", &|s, cx| s.pane().read(cx).tabs.len() == before);
        t.keys("cmd-shift-t");
        t.see("and back", &|s, cx| s.pane().read(cx).tabs.len() == before + 1);
        t.keys("cmd-w ctrl-tab");
        t.keys("ctrl-shift-tab");
    });
    t.part("go to", |t| {
        t.keys("cmd-l");
        t.wait(150);
        t.picture("go-to");
        t.write("~/Pro");
        t.wait(200);
        t.keys("tab");
        t.wait(200);
        t.write("light");
        t.wait(200);
        t.picture("go-to-path");
        t.keys("enter");
        t.see("the typed path is shown", &|s, cx| s.folder(cx).read(cx).place().path == project);
        t.keys("cmd-l");
        t.write("/nowhere/at/all/");
        t.keys("enter");
        t.wait(200);
        t.picture("missing-folder");
        t.keys("cmd-[");
    });
    t.part("the whole way up", |t| {
        let top = |s: &Shell, cx: &App| s.folder(cx).read(cx).place().path == Path::new("/");
        t.go(&project);
        t.keys("cmd-l");
        t.write("/");
        t.keys("enter");
        t.see("a typed / is the top of the disk", &top);
        t.check_tools("at the top");
        t.go(home);
        t.keys("cmd-up");
        let above = home.parent().expect("a folder above").to_path_buf();
        t.see("home isn't the end", &|s, cx| s.folder(cx).read(cx).place().path == above);
        t.go(&project);
        t.keys("home down");
        t.picture("path-bar");
        let first = t.at("way-0").expect("the first step of the path bar");
        t.click(first.center());
        t.see("the path bar leads to the top", &top);
        t.keys("cmd-[");
        t.see("and back", &|s, cx| s.folder(cx).read(cx).place().path == project);
        t.keys("cmd-alt-up");
        t.see("keys do too", &top);
        t.go(&project);
        t.cx.update(|cx| state::change_settings(|s| s.look.path_bar = false, cx));
        let gone = t.at("path-bar").is_none();
        t.check("it can be hidden", gone);
        t.cx.update(|cx| state::change_settings(|s| s.look.path_bar = true, cx));
    });
    t.part("narrow halves", |t| {
        t.go(&project);
        t.keys("cmd-\\");
        for (sidebar, name) in [(212., "narrow"), (320., "narrower"), (420., "narrowest")] {
            t.cx.update(|cx| state::change_state(|s| s.sidebar = Some(sidebar), cx));
            t.wait(300);
            t.check_tools(name);
            t.keys("cmd-f");
            t.write("a");
            t.check_tools(&format!("{name} with a filter"));
            t.picture(name);
            t.keys("escape escape");
        }
        t.keys("cmd-\\");
        t.cx.update(|cx| state::change_state(|s| s.sidebar = None, cx));
    });
    t.part("find", |t| {
        t.go(home.join("Projects"));
        t.keys("cmd-p");
        t.write("rendrs");
        t.wait(500);
        t.picture("find");
        t.keys("enter");
        t.see("the found file is selected", &|s, cx| chosen(s, cx) == ["render.rs"]);
    });
    t.part("commands", |t| {
        t.keys("cmd-shift-p");
        t.write("hidden");
        t.wait(150);
        t.picture("commands");
        t.keys("enter");
        t.see("the command ran", &|s, cx| s.folder(cx).read(cx).hidden);
        t.keys("cmd-shift-.");
    });
    t.part("saved views", |t| {
        t.go(home.join("Projects/lighthouse/src"));
        t.keys("cmd-f");
        t.write("*.rs");
        t.keys("ctrl-cmd-2 cmd-shift-d");
        t.wait(150);
        t.picture("save-view");
        t.write("Latest code");
        t.keys("enter");
        t.see("the view is saved", &|_, cx| {
            yonder(cx).places.views.iter().any(|v| v.name == "Latest code" && v.filter == "*.rs")
        });
        t.go(home);
        t.keys("cmd-l");
        t.write("latest");
        t.wait(100);
        t.keys("enter");
        t.see("the view is back, with its filter", &|s, cx| {
            names(s, cx).len() == 3 && names(s, cx).iter().all(|n| n.ends_with(".rs"))
        });
        t.picture("view");
        t.keys("ctrl-cmd-1");
    });
}

fn working(t: &mut Tour, home: &Path) {
    let desk = home.join("Documents");
    let there = |path: PathBuf| move |_: &Shell, _: &App| path.exists();
    let gone = |path: PathBuf| move |_: &Shell, _: &App| !path.exists();
    t.part("new, rename and undo", |t| {
        t.go(&desk);
        t.keys("cmd-shift-n");
        t.see("a new folder waits for its name", &|s, cx| s.folder(cx).read(cx).renaming.is_some());
        t.picture("renaming");
        t.write("Plans");
        t.keys("enter");
        t.see("the folder has its name", &there(desk.join("Plans")));
        t.see("and is selected", &|s, cx| chosen(s, cx) == ["Plans"]);
        t.keys("f2");
        t.write("Drafts");
        t.keys("enter");
        t.see("renamed", &there(desk.join("Drafts")));
        t.undo();
        t.see("and undone", &there(desk.join("Plans")));
        t.keys("escape");
        t.cx.update(|cx| state::change_settings(|s| s.vim_keys = true, cx));
        t.keys("g g r");
        t.picture("renaming-vim");
        t.keys("cmd-a");
        t.write("a jolly keg");
        t.keys("enter");
        t.see("spaces and Vim's letters can be typed in a name", &there(desk.join("a jolly keg")));
        t.cx.update(|cx| state::change_settings(|s| s.vim_keys = false, cx));
        t.undo();
        t.see("and undone", &gone(desk.join("a jolly keg")));
    });
    t.part("dragging", |t| {
        t.go(&desk);
        let row = |t: &mut Tour, name: &str| {
            let at = t.with(|s, _, cx| names(s, cx).iter().position(|n| n == name)).expect("a row");
            point(px(420.), px(118. + 27. * at as f32))
        };
        let (letter, archive) = (row(t, "Letter.txt"), row(t, "Archive"));
        t.drag(letter, archive, "dragging");
        t.see("a file dragged onto a folder is in it", &there(desk.join("Archive/Letter.txt")));
        t.see("and no longer here", &gone(desk.join("Letter.txt")));
        t.undo();
        t.see("and back again", &there(desk.join("Letter.txt")));
        let paths = gpui::ExternalPaths([home.join("Projects/tide-tables/tides.py")].into_iter().collect());
        t.drop_from_outside(paths, archive);
        t.see("a file from another app is copied into the folder", &there(desk.join("Archive/tides.py")));
        t.check("and stays where it was", home.join("Projects/tide-tables/tides.py").exists());
        t.undo();
        t.see("which can be undone", &gone(desk.join("Archive/tides.py")));
    });
    t.part("copy, cut and paste", |t| {
        t.go(&desk);
        t.keys("l e t t cmd-c");
        t.go(desk.join("Archive"));
        t.keys("cmd-v");
        t.see("the copy is there", &there(desk.join("Archive/Letter.txt")));
        t.see("and is selected", &|s, cx| chosen(s, cx) == ["Letter.txt"]);
        t.keys("cmd-v");
        t.see("asks what to do with the one that is there", &|s, _| !s.dialogs.is_empty());
        t.keys("cmd-z");
        t.check("undo waits for what is running", desk.join("Archive/Letter.txt").exists());
        t.picture("already-there");
        t.keys("escape");
        t.wait(100);
        t.undo();
        t.see("undo takes the copy away", &gone(desk.join("Archive/Letter.txt")));
        t.go(&desk);
        t.keys("l e t t cmd-x");
        t.go(desk.join("Archive"));
        t.keys("cmd-v");
        t.see("moved here", &there(desk.join("Archive/Letter.txt")));
        t.see("and away from there", &gone(desk.join("Letter.txt")));
        t.undo();
        t.see("moved back", &there(desk.join("Letter.txt")));
        t.go(&desk);
        t.keys("l e t t cmd-d");
        t.see("duplicated", &there(desk.join("Letter copy.txt")));
        t.undo();
        t.see("the duplicate is gone", &gone(desk.join("Letter copy.txt")));
    });
    t.part("delete", |t| {
        fs::write(desk.join("old.txt"), "old").expect("writes");
        t.go(&desk);
        t.see("a new file shows up by itself", &|s, cx| names(s, cx).contains(&"old.txt".into()));
        t.keys("escape o l d");
        t.see("it is selected", &|s, cx| chosen(s, cx) == ["old.txt"]);
        t.keys("cmd-alt-backspace");
        t.wait(200);
        t.picture("delete");
        t.check("nothing is deleted before the answer", desk.join("old.txt").exists());
        t.keys("escape");
        t.wait(100);
        t.check("no means no", desk.join("old.txt").exists());
        t.keys("cmd-alt-backspace");
        t.wait(100);
        t.keys("enter");
        t.see("deleted", &gone(desk.join("old.txt")));
    });
    t.part("large folders", |t| {
        let shop = desk.join("webshop");
        for n in 0..40 {
            let dir = shop.join(format!("node_modules/part-{n}"));
            fs::create_dir_all(&dir).expect("makes a folder");
            fs::write(dir.join("index.js"), "module.exports = 1;").expect("writes");
        }
        fs::write(shop.join("main.js"), "1").expect("writes");
        t.cx.update(|cx| state::change_settings(|s| s.files.large_items = 50, cx));
        let asks = |s: &Shell, _: &App| !s.dialogs.is_empty();
        let copy = desk.join("webshop copy");
        t.go(&desk);
        t.see("the folder is there", &|s, cx| names(s, cx).contains(&"webshop".into()));
        t.keys("w e b s cmd-d");
        t.see("asks before very much is copied", &asks);
        t.picture("large-copy");
        t.check("nothing is copied before the answer", !copy.exists());
        t.keys("escape");
        t.wait(200);
        t.check("and nothing after a no", !copy.exists());
        t.keys("cmd-d");
        t.see("asks each time", &asks);
        let without = t.at("other").expect("a way to leave them out").center();
        t.click(without);
        t.see("copied without what tools have made", &there(copy.join("main.js")));
        t.wait(200);
        t.check("which isn't there", !copy.join("node_modules").exists());
        t.undo();
        t.see("undone", &gone(copy.clone()));
        t.go(&desk);
        t.keys("w e b s cmd-d");
        t.see("asks once more", &asks);
        let again = t.at("again").expect("a switch").center();
        t.click(again);
        t.keys("enter");
        t.see("copied completely", &there(copy.join("node_modules/part-39/index.js")));
        t.see("and it won't ask again", &|_, cx| !yonder(cx).settings.files.ask_before_large);
        t.see("the copy is selected", &|s, cx| chosen(s, cx) == ["webshop copy"]);
        t.keys("up");
        t.see("and the original is above it", &|s, cx| chosen(s, cx) == ["webshop"]);
        t.keys("cmd-alt-backspace");
        t.see("asks before it deletes", &asks);
        t.keys("enter");
        t.see("the folder is gone", &gone(shop));
        t.see("and nothing waits to be deleted", &|_, _| {
            fs::read_dir(yonder_core::away::room()).map_or(0, |d| d.count()) == 0
        });
        t.cx.update(|cx| state::change_settings(|s| s.files = Default::default(), cx));
        fs::remove_dir_all(copy).expect("cleans up");
    });
    t.part("two halves", |t| {
        t.go(&desk);
        t.keys("cmd-\\");
        t.see("two halves", &|s, _| s.panes.len() == 2);
        t.go(home.join("Pictures"));
        t.wait(300);
        t.picture("split");
        t.keys("tab l e t t f5");
        t.see("copied to the other half", &there(home.join("Pictures/Letter.txt")));
        t.undo();
        t.see("undone", &gone(home.join("Pictures/Letter.txt")));
        t.keys("cmd-\\");
        t.see("one half again", &|s, _| s.panes.len() == 1);
    });
    t.part("information", |t| {
        t.go(home.join("Projects/lighthouse"));
        t.keys("home cmd-i");
        t.wait(500);
        t.picture("information");
    });
    t.part("menu", |t| {
        t.go(home.join("Projects/lighthouse"));
        t.keys("r e a");
        let window = t.any();
        for (name, y) in [("menu-file", 281.), ("menu-folder", 400.)] {
            t.cx.simulate_mouse_down(
                window,
                gpui::point(px(480.), px(y)),
                gpui::MouseButton::Right,
                Default::default(),
            );
            t.wait(100);
            t.see("a menu is open", &|s, _| s.menu.is_some());
            t.picture(name);
            t.keys("escape");
            t.see("escape closes it", &|s, _| s.menu.is_none());
        }
    });
}

fn settings(t: &mut Tour, _: &Path) {
    let sections = [
        (Section::Look, "settings-look"),
        (Section::Files, "settings-files"),
        (Section::Servers, "settings-servers"),
        (Section::Keys, "settings-shortcuts"),
        (Section::Storage, "settings-storage"),
        (Section::About, "settings-about"),
    ];
    t.part("settings", |t| {
        t.cx.update(|cx| {
            state::change_settings(|s| s.ssh.enabled = true, cx);
            let host =
                |name: &str, address: &str| Host { name: name.into(), address: Some(address.into()), user: None };
            cx.global_mut::<state::Yonder>().hosts =
                vec![host("garden", "garden.example.org"), host("workshop", "192.0.2.14")];
        });
        for (section, name) in sections {
            t.with(|shell, window, cx| shell.open_prefs(section, window, cx));
            t.wait(500);
            t.picture(name);
        }
        t.keys("escape");
        t.see("escape closes the settings", &|s, _| s.prefs.is_none());
    });
    t.part("keys while the main key is held", |t| {
        let hints = |_: &Shell, cx: &App| cx.try_global::<crate::widgets::Hints>().is_some_and(|h| h.0);
        t.keys("cmd-t cmd-t");
        let held = |t: &mut Tour, modifiers: Modifiers| {
            let change = gpui::ModifiersChangedEvent { modifiers, capslock: gpui::Capslock::default() };
            let window = t.any();
            let change = gpui::PlatformInput::ModifiersChanged(change);
            t.cx.update(|cx| window.update(cx, |_, window, cx| window.dispatch_event(change, cx))).expect("a window");
            t.wait(700);
        };
        let main = t.cx.update(|cx| Modifiers::secondary_key(cx));
        held(t, main);
        t.see("holding Cmd shows the keys", &hints);
        t.picture("key-hints");
        held(t, Modifiers::default());
        t.see("letting go hides them", &|s, cx| !hints(s, cx));
        held(t, Modifiers { shift: true, ..main });
        t.see("with Shift, it is the start of a shortcut", &|s, cx| !hints(s, cx));
        held(t, Modifiers::default());
        t.keys("cmd-w cmd-w");
    });
    t.part("the sidebar", |t| {
        made_up_servers(t);
        let settings = |cx: &App| yonder(cx).settings.clone();
        t.cx.update(|cx| {
            crate::servers::put(&Source::ssh("garden"), Some("Home"), None, cx);
            crate::servers::put(&Source::ssh("attic"), Some("Home"), None, cx);
            crate::servers::put(&Source::ssh("harbor"), Some("Work"), None, cx);
        });
        let (from, to) = (t.at("far-cellar").expect("a server"), t.at("group-Work").expect("a group"));
        t.drag(from.center(), to.center(), "sidebar-dragging");
        t.see("a server can be dragged into a group", &|_, cx| {
            settings(cx).servers.group_of(&Source::ssh("cellar")) == Some("Work")
        });
        let (from, to) = (t.at("far-attic").expect("a server"), t.at("far-garden").expect("a server"));
        t.drag(from.center(), to.center(), "sidebar-dragging-up");
        t.see("and in front of another one", &|_, cx| {
            settings(cx).servers.groups[0].servers[0].source == Source::ssh("attic")
        });
        t.picture("sidebar-groups");
        let at = t.at("group-Work").expect("a group").center();
        t.click(at);
        t.see("a click closes a group", &|_, cx| yonder(cx).state.folded == ["group Work"]);
        let gone = t.at("far-harbor").is_none();
        t.check("and its servers aren't there any more", gone);
        t.click(at);
        t.cx.update(|cx| crate::servers::hide(&Source::ssh("harbor"), true, cx));
        let gone = t.at("far-harbor").is_none();
        t.check("a hidden server isn't listed", gone);
        let at = t.at("hidden-servers").expect("that some are hidden").center();
        t.click(at);
        let back = t.at("far-harbor").is_some();
        t.check("until someone wants to see the hidden ones", back);
        t.cx.update(|cx| crate::servers::turn_off(&Source::ssh("garden"), true, cx));
        let at = t.at("far-garden").expect("a server").center();
        t.click(at);
        t.see("one that is turned off isn't connected to", &|s, cx| {
            !s.folder(cx).read(cx).place().source.is_remote()
                && yonder(cx).toasts.iter().any(|t| t.text.contains("garden is turned off"))
        });
        let refused = t.cx.update(|cx| yonder(cx).hub.fs(&Source::ssh("garden"), yonder_core::ssh::Lane::Browse).err());
        t.check(
            &format!("whoever asks ({refused:?})"),
            refused.is_some_and(|e| e.kind() == std::io::ErrorKind::ConnectionRefused),
        );
        t.picture("sidebar-off");
        t.cx.update(|cx| {
            state::change_settings(
                |s| {
                    s.sidebar.shift(config::Part::Servers, -1);
                    s.sidebar.shift(config::Part::Servers, -1);
                    s.sidebar.hide(config::Part::Views, true);
                },
                cx,
            )
        });
        let order = (t.at("servers-title").expect("a title").top(), t.at("far-garden").expect("a server").top());
        t.check("parts can be moved", order.0 < px(80.) && order.0 < order.1);
        t.picture("sidebar-other-order");
        t.cx.update(|cx| state::change_settings(|s| (s.servers, s.sidebar) = Default::default(), cx));
    });
    t.part("servers in the settings", |t| {
        made_up_servers(t);
        let open = |t: &mut Tour, section| t.with(move |s, window, cx| s.open_prefs(section, window, cx));
        open(t, crate::prefs::Section::Servers);
        t.wait(400);
        // How far down the page is
        let scroll = |t: &mut Tour, to: f32| {
            t.with(|s, _, cx| {
                let prefs = s.prefs.clone().expect("the settings");
                prefs.update(cx, |p, cx| {
                    p.scroll.set_offset(point(px(0.), px(-to)));
                    cx.notify();
                });
            });
            t.wait(200);
        };
        scroll(t, 420.);
        t.picture("settings-servers");
        let way = t.at("way-garden").expect("the choices for a server");
        t.click(point(way.right() - px(12.), way.center().y));
        t.see("a server can be turned off in the settings", &|_, cx| {
            yonder(cx).settings.servers.is_off(&Source::ssh("garden"))
        });
        t.click(way.center());
        t.see("or only hidden", &|_, cx| {
            let servers = &yonder(cx).settings.servers;
            servers.is_hidden(&Source::ssh("garden")) && !servers.is_off(&Source::ssh("garden"))
        });
        t.cx.update(|cx| state::change_settings(|s| s.servers = Default::default(), cx));
        open(t, crate::prefs::Section::Look);
        t.wait(300);
        scroll(t, 0.);
        let part = t.at("part-5").expect("a part of the sidebar");
        scroll(t, f32::from(part.top()) - 400.);
        t.picture("settings-sidebar");
        let part = t.at("part-5").expect("a part of the sidebar");
        t.click(part.center());
        t.see("a part of the sidebar can be hidden in the settings", &|_, cx| {
            yonder(cx).settings.sidebar.hidden == [yonder_core::config::Part::Disks]
        });
        t.click(part.center());
        t.see("and shown again", &|_, cx| yonder(cx).settings.sidebar.hidden.is_empty());
        scroll(t, 0.);
        // Made up, because tests never ask the registry.
        t.with(|s, _, cx| {
            use yonder_core::theme::{self, Online, Preview};
            let like = |names: &[(&str, &str)]| -> Vec<Preview> {
                let all = theme::all();
                let of = |&(name, like): &(&str, &str)| {
                    let theme = all.iter().find(|c| c.name == like)?.load().ok()?;
                    Some(Preview { name: name.into(), dark: theme.dark, theme })
                };
                names.iter().filter_map(of).collect()
            };
            let found = vec![
                (
                    Online::made_up("keeper", "lamplight", "Lamplight", 48_210),
                    like(&[("Lamplight Dusk", "Yonder Dusk"), ("Lamplight Paper", "Yonder Paper")]),
                ),
                (Online::made_up("keeper", "harbour", "Harbour at Night", 9_120), like(&[("Harbour", "Yonder Night")])),
                (Online::made_up("ada", "beacon", "Beacon", 310), like(&[("Beacon", "Yonder Contrast")])),
                (Online::made_up("bob", "fog", "Fog", 12), Vec::new()),
            ];
            s.prefs.clone().expect("the settings").update(cx, |p, cx| p.show_made_up(found, cx));
        });
        t.wait(300);
        let card = t.at("online-0").expect("what was found");
        scroll(t, f32::from(card.top()) - 320.);
        t.picture("settings-more-themes");
    });
    t.part("overview", |t| {
        use crate::overview::Level;
        use yonder_core::health::Knock;
        made_up_servers(t);
        let level = |s: &Shell, cx: &App| s.overview.as_ref().map(|o| o.read(cx).level.clone());
        t.cx.update(|cx| {
            crate::servers::put(&Source::ssh("garden"), Some("Home"), None, cx);
            crate::servers::put(&Source::ssh("attic"), Some("Home"), None, cx);
            crate::servers::turn_off(&Source::ssh("cellar"), true, cx);
            cx.global_mut::<state::Yonder>().toasts.clear();
        });
        let at = t.at("servers-title").expect("the title").origin + point(px(20.), px(8.));
        t.click(at);
        t.see("the title of the servers opens the overview", &|s, cx| level(s, cx) == Some(Level::All));
        // These servers exist nowhere, so what they say is made up.
        let pretend = |t: &mut Tour| {
            t.with(|s, _, cx| {
                let answers = |ms| Knock::Answers(Duration::from_millis(ms));
                let known = [("harbor", answers(23)), ("garden", answers(8)), ("attic", Knock::Silent)];
                let known = known.into_iter().chain([("lighthouse", Knock::Behind)]);
                let known = known.map(|(n, k)| (Source::ssh(n), k)).collect();
                let board = s.overview.clone().expect("the overview");
                board.update(cx, |o, cx| o.pretend(Source::ssh("harbor"), made_up_health(), known, cx));
            })
        };
        pretend(t);
        t.wait(400);
        t.picture("overview");
        let (from, to) = (t.at("card-harbor").expect("a card"), t.at("card-garden").expect("a card"));
        t.drag(from.center(), to.center(), "overview-dragging");
        t.see("a card dropped on another group's goes into that group", &|_, cx| {
            yonder(cx).settings.servers.group_of(&Source::ssh("harbor")) == Some("Home")
        });
        t.picture("overview-dropped");
        let from = t.at("card-lighthouse").expect("a card");
        t.drag(from.center(), from.center() + point(px(40.), px(120.)), "overview-moved");
        let now = t.at("card-lighthouse").expect("a card");
        t.check("a card stays where it is put", (now.top() - from.top() - px(120.)).abs() < px(3.));
        t.keys("escape");
        t.see("escape closes the overview", &|s, _| s.overview.is_none());
        t.keys("cmd-shift-o");
        t.see("and keys open it", &|s, cx| level(s, cx) == Some(Level::All));
        let now = t.at("card-cellar").expect("a card").center();
        t.click(now);
        t.see("one that is turned off isn't signed in to", &|s, cx| {
            level(s, cx) == Some(Level::All) && yonder(cx).toasts.iter().any(|t| t.text.contains("turned off"))
        });
        t.cx.update(|cx| cx.global_mut::<state::Yonder>().toasts.clear());
        t.with(|s, _, cx| {
            let board = s.overview.clone().expect("the overview");
            board.update(cx, |o, cx| o.enter(Level::One(Source::LOCAL), Point::default(), cx));
        });
        t.see("this computer tells how it is", &|s, cx| {
            let board = s.overview.as_ref().expect("the overview").read(cx);
            board.health().is_some_and(|h| h.cpu.is_some() && h.memory.is_some())
        });
        let show = |t: &mut Tour, level: Level| {
            t.with(|s, _, cx| {
                let board = s.overview.clone().expect("the overview");
                board.update(cx, |o, cx| o.show_made_up(level, cx));
            });
            pretend(t);
            t.wait(500);
        };
        show(t, Level::One(Source::ssh("harbor")));
        t.picture("overview-server");
        let now = t.at("go-containers").expect("the way to the containers").center();
        t.click(now);
        t.picture("overview-containers");
        let now = t.at("container-lighthouse-db").expect("a container").center();
        t.click(now);
        let one = Level::Container(Source::ssh("harbor"), "lighthouse-db".into());
        t.see("a click on a container goes to it", &|s, cx| level(s, cx).as_ref() == Some(&one));
        show(t, one.clone());
        t.picture("overview-container");
        t.keys("escape");
        t.see("escape goes back to its server", &|s, cx| level(s, cx) == Some(Level::One(Source::ssh("harbor"))));
        t.keys("escape");
        t.see("and from there to all of them", &|s, cx| level(s, cx) == Some(Level::All));
        t.cx.update(|cx| {
            state::change_settings(|s| s.servers = Default::default(), cx);
            state::change_state(|s| s.overview.clear(), cx);
        });
        t.with(|s, window, cx| s.close_overview(window, cx));
    });
    t.part("sliders", |t| {
        t.with(|shell, window, cx| shell.open_prefs(Section::Look, window, cx));
        t.wait(500);
        let look = |t: &mut Tour| t.cx.update(|cx| yonder(cx).settings.look.clone());
        let before = look(t);
        let slider = t.at("font-size").expect("the slider for the size of the text");
        let part =
            |b: Bounds<Pixels>, part: f32| point(b.left() + px(7.) + (b.size.width - px(14.)) * part, b.center().y);
        t.drag(part(slider, 3. / 14.), part(slider, 1.), "slider-held");
        let after = look(t);
        t.check(&format!("the text is as large as it gets ({})", after.font_size), after.font_size == 24.);
        t.check(&format!("and the corners stay as they were ({})", after.radius), after.radius == before.radius);
        t.picture("text-largest-settings");
        t.cx.update(|cx| state::change_settings(|s| s.look.font_size = 13., cx));
        let slider = t.at("radius").expect("the slider for the corners");
        t.drag(part(slider, 7. / 16.), part(slider, 0.), "slider-corners");
        let after = look(t);
        t.check(&format!("square corners ({})", after.radius), after.radius == 0. && after.font_size == 13.);
        t.keys("escape");
        t.cx.update(|cx| state::change_settings(|s| s.look.font_size = 24., cx));
        t.go(config::home().join("Projects/lighthouse"));
        t.keys("home down");
        t.check_tools("with the largest text");
        t.picture("text-largest");
        t.keys("cmd-l");
        t.picture("text-largest-go-to");
        t.keys("escape");
        t.cx.update(|cx| state::change_settings(|s| (s.look.font_size, s.look.radius) = (10., 16.), cx));
        t.check_tools("with the smallest text");
        t.picture("text-smallest");
        t.cx.update(|cx| state::change_settings(|s| s.look = before, cx));
    });
    t.part("themes", |t| {
        let themes = t.cx.update(|cx| {
            yonder(cx).themes.iter().filter(|c| c.name.starts_with("Yonder")).cloned().collect::<Vec<_>>()
        });
        t.check("five themes come with it", themes.len() == 5);
        t.go(config::home().join("Projects/lighthouse"));
        t.keys("home down");
        for theme in themes {
            t.cx.update(|cx| {
                state::change_settings(
                    |s| {
                        if theme.dark {
                            s.theme.dark = theme.name.clone()
                        } else {
                            s.theme.light = theme.name.clone()
                        }
                        s.theme.mode = if theme.dark { config::Mode::Dark } else { config::Mode::Light };
                    },
                    cx,
                )
            });
            t.picture(&format!("theme-{}", theme.name.to_lowercase().replace(' ', "-")));
        }
        t.cx.update(|cx| state::change_settings(|s| s.theme = Default::default(), cx));
    });
    t.part("messages", |t| {
        t.cx.update(|cx| {
            toast(Tone::Good, "Saved notes.md on garden", None, cx);
            state::toast_with(
                Tone::Bad,
                "notes.md was not saved",
                Some("Someone else changed the original.".into()),
                None,
                cx,
            );
        });
        t.picture("messages");
    });
}

/// One of the larger tools, if it is what is open
fn tool<T: 'static>(shell: &Shell) -> Option<Entity<T>> {
    shell.sheet.as_ref()?.view.clone().downcast::<T>().ok()
}

fn tools(t: &mut Tour, home: &Path) {
    let desk = home.join("Documents");
    let project = home.join("Projects/lighthouse");
    let there = |path: PathBuf| move |_: &Shell, _: &App| path.exists();
    let gone = |path: PathBuf| move |_: &Shell, _: &App| !path.exists();
    let write = |path: PathBuf, text: &str| {
        fs::create_dir_all(path.parent().expect("a folder")).expect("makes a folder");
        fs::write(path, text).expect("writes");
    };
    t.part("git", |t| {
        let Some(git) = yonder_core::programs::git() else { return println!("        without Git") };
        let run = |args: &[&str]| {
            let who = ["-c", "user.name=Ada", "-c", "user.email=ada@example.org", "-c", "commit.gpgsign=false"];
            let out = Command::new(&git).current_dir(&project).args(who).args(args).output().expect("runs git");
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        };
        run(&["init", "-q", "-b", "main"]);
        run(&["add", "."]);
        run(&["commit", "-q", "-m", "The lamp works"]);
        write(project.join("README.md"), "# Lighthouse\n\nTurns a lamp, quickly.\n");
        write(project.join("src/fog.rs"), "// A horn for foggy nights\n");
        write(project.join("target/lighthouse"), "a program");
        t.go(&project);
        let mark = |name: &'static str, want: Mark| {
            move |s: &Shell, cx: &App| {
                let folder = s.folder(cx);
                let folder = folder.read(cx);
                let at = folder.order.iter().find(|&&i| folder.listing.name(i as usize) == name);
                at.is_some_and(|&i| folder.mark_of(i as usize) == Some(want))
            }
        };
        t.see("a changed file is marked", &mark("README.md", Mark::Changed));
        t.see("a folder with something new too", &mark("src", Mark::Changed));
        t.see("what Git ignores is dimmed", &mark("target", Mark::Ignored));
        t.keys("escape down");
        t.picture("git");
        t.keys("cmd-f");
        t.write("git:changed");
        t.see("and can be filtered", &|s, cx| names(s, cx) == ["src", "README.md"]);
        t.keys("escape escape");
        run(&["checkout", "-q", "README.md"]);
        t.see("the marks follow by themselves", &|s, cx| !mark("README.md", Mark::Changed)(s, cx));
    });
    t.part("search inside", |t| {
        t.go(home.join("Projects"));
        t.keys("cmd-shift-f");
        t.see("the search is open", &|s, _| tool::<Contents>(s).is_some());
        t.write("lamp");
        t.see("the text is found in several files", &|s, cx| {
            tool::<Contents>(s).is_some_and(|c| c.read(cx).is_done() && c.read(cx).hits() >= 5)
        });
        t.picture("search-inside");
        t.keys("cmd-a");
        t.write("rem_euclid");
        t.see("only one place has this", &|s, cx| {
            tool::<Contents>(s).is_some_and(|c| c.read(cx).is_done() && c.read(cx).hits() == 1)
        });
        t.keys("enter");
        t.see("enter shows the file", &|s, cx| chosen(s, cx) == ["render.rs"] && s.sheet.is_none());
        t.see("and the line in quick look", &|s, _| s.quick.is_some());
        t.wait(500);
        t.picture("search-inside-line");
        t.keys("space cmd-shift-f");
        t.see("the results are still there", &|s, cx| {
            tool::<Contents>(s).is_some_and(|c| c.read(cx).base.path == project.join("src"))
        });
        t.keys("escape");
        t.see("escape closes it", &|s, _| s.sheet.is_none());
    });
    t.part("archives", |t| {
        t.go(&desk);
        t.keys("escape l e t t shift-down cmd-alt-a");
        t.see("the name is asked for", &|s, _| !s.dialogs.is_empty());
        t.picture("pack");
        t.write("Papers");
        t.keys("enter");
        t.see("packed", &there(desk.join("Papers.zip")));
        t.see("and selected", &|s, cx| chosen(s, cx) == ["Papers.zip"]);
        t.keys("space");
        t.wait(400);
        t.picture("archive-look");
        t.keys("space cmd-alt-e");
        t.see("unpacked into its own folder", &there(desk.join("Papers/Letter.txt")));
        t.undo();
        t.see("undo takes that away", &gone(desk.join("Papers")));
        t.undo();
        t.see("and then the archive", &gone(desk.join("Papers.zip")));
    });
    t.part("rename many", |t| {
        let pictures = home.join("Pictures");
        t.go(&pictures);
        t.keys("home shift-down shift-down cmd-shift-r");
        t.see("the names are listed", &|s, _| tool::<Names>(s).is_some());
        t.keys("tab tab cmd-a");
        t.write("Coast {n}");
        t.wait(150);
        t.picture("rename-many");
        t.check("nothing happens before enter", pictures.join("Bay.png").exists());
        t.keys("enter");
        t.see("all have new names", &there(pictures.join("Coast 3.png")));
        t.see("and the old ones are gone", &gone(pictures.join("Bay.png")));
        t.undo();
        t.see("one undo brings all back", &there(pictures.join("Bay.png")));
        t.see("without the new ones", &gone(pictures.join("Coast 1.png")));
    });
    t.part("log", |t| {
        use std::io::Write;
        let log = desk.join("lamp.log");
        write(log.clone(), "08:00 INFO lamp is on\n08:01 WARN oil is low\n08:02 ERROR lamp went out\n");
        t.go(&desk);
        t.see("the log is listed", &|s, cx| names(s, cx).contains(&"lamp.log".into()));
        t.keys("escape l a m p cmd-alt-f");
        let has = |text: &'static str| {
            move |s: &Shell, cx: &App| tool::<LogView>(s).is_some_and(|l| l.read(cx).text().contains(text))
        };
        t.see("its lines are shown", &has("lamp went out"));
        let mut file = fs::OpenOptions::new().append(true).open(&log).expect("opens");
        for minute in 3..40 {
            writeln!(file, "08:{minute:02} INFO the lamp turned {} times", minute * 4).expect("writes");
        }
        writeln!(file, "08:41 ERROR a gull sits on the lens").expect("writes");
        t.see("new lines arrive", &has("gull"));
        t.picture("log");
        t.with(|s, _, cx| {
            let log = tool::<LogView>(s).expect("the log");
            log.update(cx, |l, cx| l.show_least(Least::Errors, cx));
        });
        t.see("only errors are left", &|s, cx| {
            tool::<LogView>(s).is_some_and(|l| l.read(cx).text().lines().count() == 2)
        });
        t.picture("log-errors");
        t.keys("escape");
        fs::remove_file(log).expect("removes");
    });
    t.part("compare", |t| {
        let (left, right) = (home.join("Movies/Ours"), home.join("Movies/Theirs"));
        for (path, text) in [("a.txt", "one"), ("b/c.txt", "two"), ("same.txt", "same")] {
            write(left.join(path), text);
        }
        for (path, text) in [("a.txt", "an older one"), ("same.txt", "same"), ("extra.txt", "only here")] {
            write(right.join(path), text);
        }
        let old = std::time::SystemTime::now() - Duration::from_secs(9000);
        fs::File::options()
            .write(true)
            .open(right.join("a.txt"))
            .and_then(|f| f.set_modified(old))
            .expect("sets a date");
        t.go(home.join("Movies"));
        t.keys("home shift-down cmd-shift-c");
        t.see("both folders are compared", &|s, cx| {
            tool::<Compare>(s).is_some_and(|c| !c.read(cx).is_busy() && c.read(cx).rows.len() >= 4)
        });
        t.picture("compare");
        t.with(|s, _, cx| {
            let view = tool::<Compare>(s).expect("the comparison");
            view.update(cx, |c, cx| {
                c.follow_plan(Plan::MirrorRight, cx);
                c.do_it(cx);
            });
        });
        t.see("the right is like the left", &|_, _| {
            fs::read_to_string(right.join("a.txt")).is_ok_and(|t| t == "one")
                && right.join("b/c.txt").exists()
                && !right.join("extra.txt").exists()
        });
        t.see("and the new comparison finds nothing", &|s, cx| {
            tool::<Compare>(s).is_some_and(|c| {
                let c = c.read(cx);
                !c.is_busy() && c.rows.iter().all(|r| r.state == Same::Same)
            })
        });
        t.picture("compare-done");
        t.keys("escape");
    });
    t.part("duplicates", |t| {
        let place = home.join("Music");
        for name in ["Shanty.mp3", "Copies/Shanty (1).mp3", "Copies/Shanty (2).mp3"] {
            write(place.join(name), &"heave ho ".repeat(9000));
        }
        write(place.join("Other.mp3"), &"heave no ".repeat(9000));
        t.go(&place);
        t.keys("escape cmd-shift-u");
        t.see("the search is open", &|s, _| tool::<Twins>(s).is_some());
        t.with(|s, _, cx| tool::<Twins>(s).expect("it").update(cx, |v, cx| v.look_from(1, cx)));
        t.see("three are the same", &|s, cx| {
            tool::<Twins>(s).is_some_and(|v| {
                let v = v.read(cx);
                !v.is_busy() && v.groups.len() == 1 && v.groups[0].files.len() == 3
            })
        });
        t.with(|s, _, cx| {
            let view = tool::<Twins>(s).expect("it");
            view.update(cx, |v, cx| {
                v.mark_all(cx);
                v.flip(0, 0, cx);
                assert_eq!(v.gone.len(), 2, "one always stays");
            });
        });
        t.picture("duplicates");
        t.with(|s, window, cx| tool::<Twins>(s).expect("it").update(cx, |v, cx| v.remove(window, cx)));
        let left = || {
            ["Shanty.mp3", "Copies/Shanty (1).mp3", "Copies/Shanty (2).mp3"]
                .iter()
                .filter(|n| place.join(n).exists())
                .count()
        };
        t.see("one is left", &|_, _| left() == 1);
        t.see("and nothing is there twice now", &|s, cx| {
            tool::<Twins>(s).is_some_and(|v| v.read(cx).groups.is_empty())
        });
        t.keys("escape");
        t.undo();
        t.see("undo brings them back", &|_, _| left() == 3);
    });
    t.part("disk map", |t| {
        t.go(home);
        t.keys("escape cmd-shift-.");
        t.keys("cmd-shift-m");
        t.see("the folder is measured", &|s, cx| tool::<DiskMap>(s).is_some_and(|m| m.read(cx).tree.is_some()));
        t.picture("disk-map");
        write(home.join("Downloads/old/disk.img"), &"0".repeat(3_000_000));
        t.keys("escape");
        t.go(home.join("Downloads"));
        t.keys("cmd-shift-m");
        t.see("measured again", &|s, cx| tool::<DiskMap>(s).is_some_and(|m| m.read(cx).tree.is_some()));
        t.with(|s, window, cx| {
            let map = tool::<DiskMap>(s).expect("the map");
            map.update(cx, |m, cx| {
                m.click(vec!["old".into()], true, true, cx);
                assert_eq!(m.at, ["old"]);
                m.click(vec!["old".into(), "disk.img".into()], false, false, cx);
                m.trash(window, cx);
            });
        });
        t.see("a large file goes to the trash from there", &gone(home.join("Downloads/old/disk.img")));
        t.see("and leaves the picture", &|s, cx| {
            tool::<DiskMap>(s).is_some_and(|m| m.read(cx).tree.as_ref().is_some_and(|t| t.bytes < 1000))
        });
        t.keys("escape cmd-shift-.");
        t.undo();
    });
    t.part("colours and notes", |t| {
        t.go(&desk);
        t.keys("escape l e t t cmd-alt-l");
        t.see("the colours are offered", &|s, _| s.menu.is_some());
        t.picture("colours");
        t.keys("down enter");
        let letter = Location::local(desk.join("Letter.txt"));
        let colour = |place: Location| {
            move |_: &Shell, cx: &App| yonder(cx).tags.get(&place).is_some_and(|t| t.colour.is_some())
        };
        t.see("the file has a colour", &colour(letter.clone()));
        t.keys("cmd-alt-o");
        t.write("Send before Friday");
        t.keys("enter");
        t.see("and a note", &|_, cx| yonder(cx).tags.get(&letter).is_some_and(|t| t.note == "Send before Friday"));
        t.wait(200);
        t.picture("tags");
        t.keys("f2");
        t.write("Answer");
        t.keys("enter");
        t.see("both follow a new name", &colour(Location::local(desk.join("Answer.txt"))));
        t.undo();
        t.see("and back", &colour(letter.clone()));
        t.keys("cmd-f");
        t.write("note:friday");
        t.see("notes can be searched", &|s, cx| names(s, cx) == ["Letter.txt"]);
        t.keys("escape escape");
        t.with(|_, window, cx| window.defer(cx, |window, cx| Shell::show_tagged(None, window, cx)));
        t.see("all of them in one list", &|s, _| s.palette.is_some());
        t.wait(200);
        t.picture("tagged");
        t.keys("escape");
    });
    t.part("own commands", |t| {
        let own = |name: &str, run: &str, keys: &str, show| OwnCommand {
            name: name.into(),
            run: run.into(),
            keys: Some(keys.into()),
            show,
        };
        t.cx.update(|cx| {
            state::change_settings(
                |s| {
                    s.commands = vec![
                        own("Count lines", "wc -l \"$@\" > counted.txt", "cmd-alt-7", false),
                        own(
                            "Say hello",
                            "for f in \"$@\"; do echo \"hello $f\"; done; echo ERROR no more >&2",
                            "cmd-alt-8",
                            true,
                        ),
                    ]
                },
                cx,
            )
        });
        t.go(&desk);
        t.keys("escape l e t t cmd-alt-7");
        t.see("it ran on the selected file", &|_, _| {
            fs::read_to_string(desk.join("counted.txt")).is_ok_and(|t| t.contains("Letter.txt"))
        });
        t.keys("escape l e t t cmd-alt-8");
        t.see("what it writes can be watched", &|s, cx| {
            tool::<LogView>(s).is_some_and(|l| {
                let text = l.read(cx).text();
                text.contains("hello") && text.contains("Letter.txt") && text.contains("no more")
            })
        });
        t.picture("own-command");
        t.keys("escape");
        t.with(|shell, window, cx| shell.open_prefs(Section::Commands, window, cx));
        t.with(|shell, window, cx| {
            shell.prefs.clone().expect("the settings").update(cx, |p, cx| p.edit_own(Some(1), window, cx))
        });
        t.wait(200);
        t.picture("settings-commands");
        t.keys("escape");
        fs::remove_file(desk.join("counted.txt")).expect("removes");
    });
    t.part("going on", |t| {
        // As if Yonder had been stopped in the middle of a copy
        let unfinished = config::Unfinished {
            moving: false,
            items: vec![Location::local(desk.join("Budget.csv"))],
            into: Location::local(home.join("Desktop")),
            targets: Vec::new(),
            parts: Vec::new(),
            without_made: false,
        };
        t.cx.update(|cx| {
            state::change_state(|s| s.unfinished = vec![unfinished], cx);
            crate::jobs::recall(cx);
        });
        t.with(|s, _, cx| {
            s.transfers = true;
            cx.notify();
        });
        t.picture("going-on");
        let id = t.cx.update(|cx| yonder(cx).jobs.read(cx).list.iter().find(|j| j.unfinished.is_some()).map(|j| j.id));
        t.check("the copy is offered again", id.is_some());
        t.cx.update(|cx| crate::jobs::go_on(id.unwrap_or_default(), cx));
        t.see("and ends well", &there(home.join("Desktop/Budget.csv")));
        t.see("nothing is left to do", &|_, cx| yonder(cx).state.unfinished.is_empty());
        t.with(|s, _, _| s.transfers = false);
        t.undo();
    });
    t.part("first start", |t| {
        t.with(|_, window, cx| window.defer(cx, crate::welcome::open));
        t.see("it can be opened", &|s, _| s.sheet.is_some());
        t.picture("welcome");
        t.keys("escape");
        t.see("and closed", &|s, _| s.sheet.is_none());
        let off = t.cx.update(|cx| !yonder(cx).settings.look_for_updates);
        t.check("nobody is asked for updates unless that is switched on", off);
    });
}

/// Needs containers and a storage, which `packaging/test-places.sh --window` starts.
/// A server as it could be, with everything there is to see
fn made_up_health() -> yonder_core::health::Health {
    use yonder_core::health::{Container, Containers, Disk, Gpu, Health, Part, Process, Running};
    let gb = |n: f64| (n * 1e9) as u64;
    let process = |id, name: &str, user: &str, cpu, mb: u64| Process {
        id,
        name: name.into(),
        user: user.into(),
        cpu,
        memory: mb * 1_000_000,
    };
    let container = |name: &str, image: &str, project: &str, status: &str, ports: &str| Container {
        name: name.into(),
        image: image.into(),
        project: Some(project.to_string()).filter(|p| !p.is_empty()),
        running: if status.starts_with("Up") { Running::Yes } else { Running::No },
        ill: status.contains("unhealthy"),
        status: status.into(),
        ports: ports.into(),
        cpu: Some(0.31),
        memory: Some(640_000_000),
    };
    Health {
        name: "harbor".into(),
        system: "Debian GNU/Linux 13".into(),
        kernel: "6.12.41".into(),
        chip: "Neoverse-N1".into(),
        cores: 8,
        up: Some(41 * 86_400 + 7200),
        load: Some([1.42, 1.18, 0.97]),
        cpu: Some(0.34),
        memory: Some(Part { used: gb(21.4), total: gb(33.6) }),
        swap: Some(Part { used: gb(0.4), total: gb(8.) }),
        disks: vec![
            Disk { at: "/".into(), space: Part { used: gb(61.), total: gb(160.) } },
            Disk { at: "/srv".into(), space: Part { used: gb(1740.), total: gb(2000.) } },
        ],
        gpus: vec![Gpu {
            name: "RTX 4000".into(),
            busy: Some(0.47),
            memory: Some(Part { used: gb(9.2), total: gb(20.) }),
            heat: Some(61.),
        }],
        network: Some((2_300_000, 740_000)),
        traffic: Some((12_000_000, 3_400_000)),
        files: Some(Part { used: 18_240, total: 0 }),
        processes: vec![
            process(811, "postgres", "db", 0.92, 2140),
            process(1402, "node", "web", 0.55, 410),
            process(977, "lamp-controller", "keeper", 0.31, 96),
            process(640, "dockerd", "root", 0.08, 180),
            process(300, "nginx", "www", 0.04, 34),
            process(1, "systemd", "root", 0.0, 14),
        ],
        process_count: 214,
        people: vec![("ada".into(), "here".into()), ("bob".into(), "192.0.2.7".into())],
        containers: Containers::All(vec![
            container("lighthouse-db", "postgres:18", "lighthouse", "Up 6 days (healthy)", "5432 (only there)"),
            container("lighthouse-web", "lighthouse/web:4", "lighthouse", "Up 6 days", "443, 8080 → 80"),
            container("lighthouse-queue", "valkey:9", "lighthouse", "Up 2 hours (unhealthy)", ""),
            container("tides-import", "tides:2", "", "Exited (0) 3 hours ago", ""),
        ]),
    }
}

/// Servers that exist nowhere. Nothing may connect to them.
fn made_up_servers(t: &mut Tour) {
    t.cx.update(|cx| {
        state::change_settings(|s| s.ssh.enabled = true, cx);
        let host = |name: &str| yonder_core::ssh::Host {
            name: name.into(),
            address: Some(format!("{name}.example.org")),
            user: Some("ada".into()),
        };
        cx.global_mut::<state::Yonder>().hosts =
            ["harbor", "garden", "attic", "cellar", "lighthouse"].map(host).to_vec();
    });
}

fn overview_for_docs(t: &mut Tour) {
    use crate::overview::Level;
    use yonder_core::health::Knock;
    made_up_servers(t);
    t.cx.update(|cx| {
        let host = |name: &str| yonder_core::ssh::Host {
            name: name.into(),
            address: Some(format!("{name}.example.org")),
            user: Some("ada".into()),
        };
        cx.global_mut::<state::Yonder>().hosts.extend(["tower", "buoy", "ferry"].map(host));
        for (group, members) in [("Coast", ["lighthouse", "buoy", "ferry"]), ("Home", ["garden", "attic", "cellar"])] {
            for name in members {
                crate::servers::put(&Source::ssh(name), Some(group), None, cx);
            }
        }
        crate::servers::turn_off(&Source::ssh("cellar"), true, cx);
        cx.global_mut::<state::Yonder>().toasts.clear();
    });
    t.keys("cmd-shift-o");
    for (level, picture) in [(Level::All, "docs-overview"), (Level::One(Source::ssh("harbor")), "docs-server")] {
        t.with(|s, _, cx| {
            let answers = |ms| Knock::Answers(Duration::from_millis(ms));
            let known = [
                ("harbor", answers(23)),
                ("garden", answers(8)),
                ("attic", Knock::Silent),
                ("lighthouse", answers(31)),
                ("buoy", Knock::Behind),
                ("ferry", answers(46)),
                ("tower", answers(19)),
            ];
            let mut known = known.map(|(n, k)| (Source::ssh(n), k)).to_vec();
            known.push((Source::s3("backups"), answers(38)));
            let board = s.overview.clone().expect("the overview");
            board.update(cx, |o, cx| {
                o.show_made_up(level, cx);
                o.pretend(Source::ssh("harbor"), made_up_health(), known, cx);
            });
        });
        t.wait(600);
        t.picture(picture);
    }
    t.keys("escape escape");
    t.cx.update(|cx| state::change_settings(|s| s.servers = Default::default(), cx));
}

fn places(t: &mut Tour, home: &Path) {
    let env = |name: &str| std::env::var(name).ok();
    let (Some(alpine), Some(endpoint), Some(keys)) =
        (env("YONDER_TEST_ALPINE"), env("YONDER_TEST_S3"), env("YONDER_TEST_KEYS"))
    else {
        return;
    };
    let show = |t: &mut Tour, place: Location| {
        let (window, to) = (t.window, place.clone());
        t.cx.update(|cx| {
            window.update(cx, |_, window, cx| window.defer(cx, move |window, cx| Shell::go(to, false, window, cx)))
        })
        .expect("open");
        t.see(&format!("{} is shown", place.path.display()), &|s, cx| {
            let folder = s.folder(cx);
            let folder = folder.read(cx);
            *folder.place() == place && folder.loading.is_none() && folder.problem.is_none()
        });
    };
    let container = Source::docker(&alpine);
    t.part("containers", |t| {
        // Only ours: whatever else runs on this computer is nobody's business here.
        let found = yonder_core::docker::containers().expect("lists containers");
        let ours: Vec<_> = found.into_iter().filter(|c| c.name == alpine).collect();
        t.check("ours is running", ours.len() == 1);
        t.cx.update(|cx| cx.global_mut::<state::Yonder>().containers = Ok(ours));
        show(t, Location::new(container.clone(), "/etc"));
        t.see("its files are listed", &|s, cx| names(s, cx).contains(&"alpine-release".into()));
        t.picture("container");
        t.go(home.join("Projects"));
        t.keys("home cmd-c");
        show(t, Location::new(container.clone(), "/tmp"));
        t.keys("cmd-v");
        t.see("a folder is copied into it", &|s, cx| names(s, cx).contains(&"lighthouse".into()));
        t.keys("cmd-shift-f");
        t.write("rem_euclid");
        t.see("the search runs inside the container", &|s, cx| {
            tool::<Contents>(s).is_some_and(|c| c.read(cx).is_done() && c.read(cx).hits() == 1)
        });
        t.keys("escape");
    });
    t.part("rights in a container", |t| {
        let Some(user) = env("YONDER_TEST_USER") else { return t.check("a container with a usual user", false) };
        let user = Source::docker(&user);
        t.go(home.join("Projects"));
        t.keys("home cmd-c");
        show(t, Location::new(user.clone(), "/"));
        t.keys("cmd-v");
        t.see("copying to its top needs more rights", &|s, _| s.dialogs.len() == 1);
        t.picture("container-needs-admin");
        t.keys("enter");
        t.see("and is done as root", &|s, cx| names(s, cx).contains(&"lighthouse".into()));
        t.keys("cmd-j");
        t.picture("container-did-as-admin");
        t.keys("cmd-j");
    });
    t.part("a container's log", |t| {
        let docker = yonder_core::programs::docker().expect("Docker is here");
        let say = |text: &str| {
            let line = format!("echo '{text}' > /proc/1/fd/1");
            let out = Command::new(&docker).args(["exec", &alpine, "sh", "-c", &line]).output().expect("runs docker");
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        };
        let has = |text: &'static str| {
            move |s: &Shell, cx: &App| tool::<LogView>(s).is_some_and(|l| l.read(cx).text().contains(text))
        };
        say("INFO lamp is on");
        let name = alpine.clone();
        t.with(|_, window, cx| window.defer(cx, move |window, cx| crate::log_view::container(&name, window, cx)));
        t.see("what it wrote before is shown", &has("lamp is on"));
        say("ERROR lamp went out");
        t.see("and what it writes now", &has("lamp went out"));
        t.picture("container-log");
        t.keys("escape");
        t.see("closed", &|s, _| s.sheet.is_none());
    });
    t.part("own commands there", |t| {
        let own = OwnCommand {
            name: "Stamp".into(),
            run: "touch \"stamped by $(hostname)\" && for f in \"$@\"; do touch \"$f/seen\"; done".into(),
            keys: Some("cmd-alt-9".into()),
            show: false,
        };
        t.cx.update(|cx| state::change_settings(|s| s.commands = vec![own], cx));
        show(t, Location::new(container.clone(), "/tmp"));
        t.keys("escape l i g cmd-alt-9");
        t.see("the command ran in the container, not here", &|s, cx| {
            names(s, cx).iter().any(|n| n.starts_with("stamped by "))
        });
        t.keys("enter");
        t.see("on the file that was selected", &|s, cx| names(s, cx).contains(&"seen".into()));
    });
    t.part("read-only", |t| {
        show(t, Location::new(container.clone(), "/tmp"));
        let before = t.with(|s, _, cx| names(s, cx));
        t.cx.update(|cx| crate::sidebar::set_read_only(&container, true, cx));
        t.see("the source is locked", &|_, cx| yonder(cx).hub.locks.has(&container));
        t.keys("escape cmd-alt-9 cmd-alt-a cmd-v cmd-d");
        t.wait(600);
        t.see("commands, archives and copies are refused", &|s, cx| s.dialogs.is_empty() && names(s, cx) == before);
        t.cx.update(|cx| cx.global_mut::<state::Yonder>().toasts.clear());
        t.keys("escape l i g cmd-alt-backspace");
        t.wait(200);
        t.see("deleting isn't even asked about", &|s, _| s.dialogs.is_empty());
        t.keys("f2 cmd-shift-n");
        t.see("no renaming and no new folder", &|s, cx| {
            s.folder(cx).read(cx).renaming.is_none() && !names(s, cx).iter().any(|n| n.contains("ntitled"))
        });
        t.picture("read-only");
        t.cx.update(|cx| crate::sidebar::set_read_only(&container, false, cx));
        t.see("and open again", &|_, cx| !yonder(cx).hub.locks.has(&container));
    });
    t.part("storage", |t| {
        fs::create_dir_all(home.join(".aws")).expect("makes a folder");
        fs::copy(keys, home.join(".aws/credentials")).expect("copies the made-up keys");
        let storage = config::Storage {
            name: "harbour".into(),
            endpoint: Some(endpoint),
            region: "us-east-1".into(),
            bucket: None,
            profile: Some("default".into()),
        };
        t.cx.update(|cx| state::change_settings(|s| s.storage = vec![storage], cx));
        show(t, Location::new(Source::s3("harbour"), "/"));
        t.see("its buckets are listed", &|s, cx| names(s, cx).contains(&"lighthouse".into()));
        t.go(home.join("Projects/lighthouse"));
        t.keys("escape r e a shift-down cmd-c");
        let many = t.with(|s, _, cx| chosen(s, cx).len());
        show(t, Location::new(Source::s3("harbour"), "/lighthouse"));
        t.keys("cmd-v");
        t.see("files are copied there", &|s, cx| names(s, cx).len() == many);
        t.keys("escape r e a space");
        t.wait(700);
        t.picture("storage");
        t.keys("space");
        t.with(|shell, window, cx| shell.open_prefs(Section::Servers, window, cx));
        t.wait(200);
        t.picture("settings-places");
        t.keys("escape");
        t.with(|_, window, cx| window.defer(cx, crate::accounts::NewStorage::open));
        t.see("another one can be added", &|s, _| s.sheet.is_some());
        t.picture("new-storage");
        t.keys("escape");
    });
}

/// Needs a server, which `packaging/test-ssh.sh --window` starts.
fn servers(t: &mut Tour, home: &Path) {
    let Some(config) = std::env::var_os("YONDER_TEST_SSH") else { return };
    let show = |t: &mut Tour, host: &str, path: &str| {
        let place = Location::new(Source::ssh(host), path);
        let window = t.window;
        t.cx.update(|cx| {
            window.update(cx, |_, window, cx| window.defer(cx, move |window, cx| Shell::go(place, false, window, cx)))
        })
        .expect("open");
    };
    let at = |host: &'static str, path: &'static str| {
        move |s: &Shell, cx: &App| {
            let folder = s.folder(cx);
            let folder = folder.read(cx);
            folder.place().source.host() == Some(host)
                && folder.place().path == Path::new(path)
                && folder.loading.is_none()
                && folder.problem.is_none()
        }
    };
    t.part("servers", |t| {
        let none = t.cx.update(|cx| yonder(cx).hosts.is_empty());
        t.check("none are listed before that is switched on", none);
        t.cx.update(|cx| {
            state::change_settings(
                |s| {
                    s.ssh.enabled = true;
                    s.ssh.config = Some(config.into());
                },
                cx,
            )
        });
        t.see("the names in the configuration are listed", &|_, cx| yonder(cx).hosts.iter().any(|h| h.name == "bob"));
        show(t, "bob", "~");
        t.see("a server's home folder is shown", &at("bob", "/home/bob"));
        t.go(home.join("Projects"));
        t.keys("l i g cmd-c");
        show(t, "bob", "~");
        t.see("back on the server", &at("bob", "/home/bob"));
        t.keys("cmd-v");
        t.see("a whole folder was copied there", &|s, cx| names(s, cx).contains(&"lighthouse".into()));
        t.keys("enter");
        t.see("and can be opened", &|s, cx| names(s, cx).contains(&"README.md".into()));
        t.keys("r e a space");
        t.wait(700);
        t.picture("server-quick-look");
        t.keys("space");
    });
    t.part("editing on a server", |t| {
        show(t, "bob", "~/lighthouse");
        t.see("the folder is there", &at("bob", "/home/bob/lighthouse"));
        t.keys("escape r e a");
        t.see("the file is selected", &|s, cx| chosen(s, cx) == ["README.md"]);
        let (tx, rx) = std::sync::mpsc::channel();
        t.with(|s, _, cx| {
            let (place, entry) = s.folder(cx).read(cx).at_cursor().expect("a file");
            // As if an editor had been opened, but without one
            crate::system::fetch(place, entry, move |copy, _| tx.send(copy.to_path_buf()).expect("sends"), cx);
        });
        let mut copy = None;
        for _ in 0..200 {
            t.wait(10);
            copy = rx.try_recv().ok();
            if copy.is_some() {
                break;
            }
        }
        let Some(copy) = copy else { return t.check("the file was fetched", false) };
        t.wait(300);
        let text = "# Lighthouse\n\nChanged here, for the server.\n";
        fs::write(&copy, text).expect("writes the copy");
        t.see("a change goes back to the server", &|_, cx| {
            yonder(cx).toasts.iter().any(|t| t.text.starts_with("Saved README.md"))
        });
        t.see("and the list shows its new size", &|s, cx| {
            s.folder(cx).read(cx).at_cursor().is_some_and(|(_, e)| e.size == text.len() as u64)
        });
        t.picture("server-saved");
    });
    t.part("administrator", |t| {
        show(t, "by-password", "~");
        t.see("the password is asked for", &|s, _| !s.dialogs.is_empty());
        t.picture("server-password");
        t.write("right password");
        t.keys("enter");
        t.see("signed in", &at("by-password", "/home/ada"));
        show(t, "by-password", "/root");
        t.see("root's folder is closed to others", &|s, cx| {
            s.folder(cx).read(cx).problem.as_ref().is_some_and(|p| p.denied)
        });
        t.picture("server-denied");
        t.keys("ctrl-cmd-a");
        t.see("sudo asks as well", &|s, _| !s.dialogs.is_empty());
        t.picture("server-sudo");
        t.write("right password");
        t.keys("enter");
        t.see("the administrator may look", &at("by-password", "/root"));
        t.keys("cmd-shift-.");
        t.see("and sees what is there", &|s, cx| names(s, cx).contains(&".bashrc".into()));
        t.picture("server-root");
        t.keys("cmd-shift-. ctrl-cmd-a");
    });
    t.part("rights on a server", |t| {
        let asked = |s: &Shell, _: &App| s.dialogs.len() == 1;
        let quiet =
            |s: &Shell, cx: &App| s.dialogs.is_empty() && yonder(cx).jobs.read(cx).list.iter().all(|j| !j.is_running());
        t.go(home.join("Projects"));
        t.keys("l i g cmd-c");
        show(t, "bob", "/opt");
        t.see("a folder of root's", &at("bob", "/opt"));
        t.keys("cmd-v");
        t.see("copying there needs more rights", &asked);
        t.picture("server-needs-admin");
        t.keys("enter");
        t.see("with a yes it is done", &|s, cx| names(s, cx).contains(&"lighthouse".into()));
        t.see("and nothing more is asked", &quiet);
        t.see("still as the usual user here", &|s, cx| !s.folder(cx).read(cx).place().source.is_root());
        t.picture("server-did-as-admin");
        t.keys("cmd-shift-n");
        t.see("a new folder needs them too", &asked);
        t.keys("enter");
        t.see("and is made", &|s, cx| s.folder(cx).read(cx).renaming.is_some());
        t.write("lamps");
        t.keys("enter");
        t.see("its name asks again", &asked);
        t.keys("enter");
        t.see("and is changed", &|s, cx| names(s, cx).contains(&"lamps".into()));
        t.keys("l a m cmd-alt-backspace");
        t.see("deleting is confirmed", &asked);
        t.keys("enter");
        t.wait(300);
        t.see("and needs more rights", &asked);
        t.keys("enter");
        t.see("then it is gone", &|s, cx| !names(s, cx).contains(&"lamps".into()));
        t.keys("home cmd-i");
        t.see("what is known about it is shown", &asked);
        t.keys("escape");
        let given_back = |_: &Shell, cx: &App| {
            !yonder(cx).hub.is_open(&Source::ssh("bob").with_root(true)) && yonder(cx).hub.is_open(&Source::ssh("bob"))
        };
        t.wait(2000);
        t.see("the rights are given back by themselves", &given_back);
        // In both halves, as administrator, and hardly any room
        t.go(home.join("Projects"));
        t.keys("cmd-\\");
        show(t, "bob", "/srv/lighthouse");
        t.see("the server is in one half", &at("bob", "/srv/lighthouse"));
        t.keys("ctrl-cmd-a");
        t.see("as administrator", &|s, cx| {
            let folder = s.folder(cx).read(cx);
            folder.place().source.is_root() && folder.loading.is_none() && !folder.listing.is_empty()
        });
        for (sidebar, name) in [(212., "narrow-server"), (330., "narrower-server"), (420., "narrowest-server")] {
            t.cx.update(|cx| state::change_state(|s| s.sidebar = Some(sidebar), cx));
            t.wait(300);
            t.check_tools(name);
            t.picture(name);
        }
        t.cx.update(|cx| state::change_state(|s| s.sidebar = None, cx));
        let top = t.at("host").expect("the server's name");
        t.click(top.center());
        t.see("a click on its name leads to the top", &|s, cx| {
            let place = s.folder(cx).read(cx).place();
            place.path == Path::new("/") && place.source.host() == Some("bob")
        });
        t.keys("cmd-\\");
        show(t, "bob", "~");
        t.see("at home on the server", &at("bob", "/home/bob"));
        t.wait(2000);
        t.see("leaving administrator mode gives them back as well", &given_back);
        t.keys("cmd-l");
        t.write("/");
        t.keys("enter");
        t.see("a typed / is the top of the server", &at("bob", "/"));
        t.picture("server-top");
        t.keys("cmd-[ cmd-up cmd-up");
        t.see("and going up ends there", &at("bob", "/"));
    });
    t.part("the overview of real servers", |t| {
        use crate::overview::Level;
        t.keys("cmd-shift-o");
        t.see("knocking finds the ones that answer", &|s, cx| {
            let Some(board) = &s.overview else { return false };
            let board = board.read(cx);
            board.says("garden", cx).starts_with("Answers") && board.says("nowhere", cx) == "No answer"
        });
        t.picture("overview-real");
        let card = t.at("card-garden").expect("a card").center();
        t.click(card);
        t.see("a click signs in and tells how it is", &|s, cx| {
            let Some(board) = &s.overview else { return false };
            let board = board.read(cx);
            board.level == Level::One(Source::ssh("garden"))
                && board.health().is_some_and(|h| h.cpu.is_some() && h.processes.iter().any(|p| p.name == "sshd"))
        });
        t.wait(600);
        t.picture("overview-real-server");
        t.keys("escape");
        t.see("and it is connected from then on", &|s, cx| {
            s.overview.as_ref().is_some_and(|b| b.read(cx).says("garden", cx) == "Connected")
        });
        t.keys("escape");
        t.see("the files are back", &|s, _| s.overview.is_none());
    });
    t.part("unreachable", |t| {
        show(t, "nowhere", "~");
        t.see("says so", &|s, cx| s.folder(cx).read(cx).problem.is_some());
        t.picture("server-unreachable");
    });
}

/// The pictures in the documentation. `packaging/test-ssh.sh --window pictures`
fn pictures(t: &mut Tour, home: &Path) {
    use yonder_core::config::Mode;
    let Some(config) = std::env::var_os("YONDER_TEST_SSH") else { return };
    let project = home.join("Projects/lighthouse");
    let look = |t: &mut Tour, light: &str, dark: &str, mode: Mode| {
        t.cx.update(|cx| {
            let change = |s: &mut config::Settings| {
                (s.theme.light, s.theme.dark, s.theme.mode) = (light.into(), dark.into(), mode);
            };
            state::change_settings(change, cx)
        })
    };
    t.part("pictures", |t| {
        t.cx.update(|cx| {
            state::change_settings(
                |s| {
                    s.ssh.enabled = true;
                    s.ssh.config = Some(config.into());
                    // The machine they are made on shouldn't show.
                    s.files.relative_dates = true;
                },
                cx,
            );
            state::change_places(
                |p| {
                    let view = |name: &str, place: Location, filter: &str| View {
                        name: name.into(),
                        place,
                        layout: Layout::List,
                        sort: Default::default(),
                        filter: filter.into(),
                        hidden: false,
                    };
                    p.views = vec![
                        view("Rust sources", Location::local(project.join("src")), "ext:rs"),
                        view("Big logs", Location::new(Source::ssh("harbor"), "/var/log"), "size:>1mb"),
                    ];
                },
                cx,
            );
        });
        t.wait(600);
        t.cx.update(|cx| {
            let y = cx.global_mut::<state::Yonder>();
            y.hosts.retain(|h| ["harbor", "garden"].contains(&&*h.name));
            // Not from this computer, whose own containers are nobody's business
            y.settings.docker.enabled = true;
            y.containers = Ok(vec![yonder_core::docker::Container {
                name: "lighthouse-db".into(),
                image: "postgres:18".into(),
                project: None,
            }]);
            y.settings.storage = vec![config::Storage { name: "backups".into(), ..Default::default() }];
        });
        let git = yonder_core::programs::git().expect("Git is here");
        let run = |args: &[&str]| {
            let who = ["-c", "user.name=Ada", "-c", "user.email=ada@example.org", "-c", "commit.gpgsign=false"];
            let out = Command::new(&git).current_dir(&project).args(who).args(args).output().expect("runs git");
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        };
        run(&["init", "-q", "-b", "main"]);
        run(&["add", "."]);
        run(&["commit", "-q", "-m", "The lamp works"]);
        fs::write(project.join("docs/fog.md"), "# When there is fog\n").expect("writes");
        fs::write(project.join("Cargo.toml"), "[package]\nname = \"lighthouse\"\nversion = \"0.4.0\"\n")
            .expect("writes");
        t.cx.update(|cx| {
            let set = |name: &str, colour, note: &str, cx: &mut App| {
                let place = Location::local(project.join(name));
                state::set_tag(&[place], |t| (t.colour, t.note) = (Some(colour), note.into()), cx)
            };
            set("docs", yonder_core::tags::Colour::Blue, "", cx);
            set("CHANGELOG.md", yonder_core::tags::Colour::Orange, "Write down what is new", cx);
        });
        t.go(&project);
        t.keys("cmd-a cmd-c escape cmd-\\");
        let there = Location::new(Source::ssh("harbor"), "/srv/lighthouse");
        let window = t.window;
        t.cx.update(|cx| {
            window.update(cx, |_, window, cx| window.defer(cx, move |window, cx| Shell::go(there, false, window, cx)))
        })
        .expect("open");
        t.see("the server is shown", &|s, cx| {
            s.folder(cx).read(cx).place().source.is_remote() && !names(s, cx).is_empty()
        });
        t.keys("r e a tab r e a");
        t.cx.update(|cx| cx.global_mut::<state::Yonder>().toasts.clear());
        for (name, mode) in [("light", Mode::Light), ("dark", Mode::Dark)] {
            look(t, "Yonder Day", "Yonder Night", mode);
            t.picture(&format!("docs-main-{name}"));
        }
        t.keys("tab cmd-\\");
        t.go(project.join("src"));
        t.keys("r e n space");
        t.wait(500);
        for (name, mode) in [("light", Mode::Light), ("dark", Mode::Dark)] {
            look(t, "Yonder Day", "Yonder Night", mode);
            t.see("the code has the right colours", &|s, cx| s.quick.as_ref().is_some_and(|q| q.read(cx).fits(cx)));
            t.picture(&format!("docs-look-{name}"));
        }
        t.keys("space");
        t.go(&project);
        t.keys("cmd-shift-f");
        t.write("beam");
        t.see("it is found", &|s, cx| tool::<Contents>(s).is_some_and(|c| c.read(cx).is_done()));
        t.picture("docs-search");
        t.keys("escape cmd-\\");
        let there = Location::new(Source::ssh("harbor"), "/srv/lighthouse");
        t.cx.update(|cx| {
            window.update(cx, |_, window, cx| window.defer(cx, move |window, cx| Shell::go(there, false, window, cx)))
        })
        .expect("open");
        t.see("the server is there again", &|s, cx| !names(s, cx).is_empty());
        t.keys("escape cmd-shift-c");
        t.see("both are compared", &|s, cx| tool::<Compare>(s).is_some_and(|c| !c.read(cx).is_busy()));
        t.with(|s, _, cx| {
            tool::<Compare>(s).expect("it").update(cx, |c, cx| c.leave_out(".git, .gitignore".into(), cx))
        });
        t.see("without what Git keeps", &|s, cx| tool::<Compare>(s).is_some_and(|c| !c.read(cx).is_busy()));
        t.with(|s, _, cx| tool::<Compare>(s).expect("it").update(cx, |c, cx| c.follow_plan(Plan::Both, cx)));
        t.picture("docs-compare");
        t.keys("escape cmd-\\");
        // As if each were a thousand times as large
        let media = home.join("Media");
        for (path, kilobytes) in [
            ("Videos/Harbour tour.mov", 3200),
            ("Videos/Night sky.mov", 1900),
            ("Videos/Old/Regatta.mp4", 900),
            ("Videos/Old/Storm.mp4", 640),
            ("Pictures/2025/Panorama.tiff", 480),
            ("Pictures/2025/Cliffs.dng", 160),
            ("Pictures/2025/Dawn.dng", 150),
            ("Pictures/2026/Fog.dng", 210),
            ("Pictures/2026/Island.dng", 190),
            ("Sound/Shanties.flac", 520),
            ("Sound/Foghorn.wav", 260),
            ("Backups/2024.zip", 1500),
            ("Backups/2025.tar.gz", 2100),
            ("Backups/Charts.dmg", 700),
            ("Data/tides.sqlite", 1300),
            ("Data/weather.csv", 420),
            ("Data/ships.json", 260),
            ("Papers/Logbook.pdf", 340),
            ("Papers/Plans.pdf", 180),
            ("Machines/keeper.vmdk", 1700),
        ] {
            let path = media.join(path);
            fs::create_dir_all(path.parent().expect("a folder")).expect("makes a folder");
            fs::write(path, vec![7u8; kilobytes * 1000]).expect("makes a file");
        }
        t.go(&media);
        t.keys("escape cmd-shift-m");
        t.see("it is measured", &|s, cx| tool::<DiskMap>(s).is_some_and(|m| m.read(cx).tree.is_some()));
        t.picture("docs-map");
        t.keys("escape");
        t.go(home.join("Pictures"));
        look(t, "Yonder Day", "Yonder Dusk", Mode::Dark);
        t.keys("cmd-alt-2 cmd-alt-p down");
        t.wait(700);
        t.picture("docs-grid");
        t.keys("cmd-alt-p cmd-alt-7");
        t.wait(700);
        t.picture("docs-gallery");
        t.keys("cmd-alt-1");
        look(t, "Yonder Day", "Yonder Night", Mode::Dark);
        t.with(|shell, window, cx| shell.open_prefs(Section::Look, window, cx));
        t.wait(400);
        // Down to the themes
        let themes = t.at("themes").expect("the themes").top();
        t.with(move |shell, _, cx| {
            shell.prefs.as_ref().expect("the settings").read(cx).scroll.set_offset(point(px(0.), px(150.) - themes))
        });
        t.picture("docs-themes");
        t.keys("escape");
        overview_for_docs(t);
        index::for_docs(t);
        media::for_docs(t, home);
        sharing::for_docs(t, home);
    });
}

fn large(t: &mut Tour, home: &Path) {
    t.part("100,000 files", |t| {
        let dir = home.join("Large");
        fs::create_dir_all(&dir).expect("makes a folder");
        for i in 0..100_000 {
            fs::File::create(dir.join(format!("file-{:06}.txt", (i * 7919) % 100_000))).expect("makes a file");
        }
        let start = Instant::now();
        let window = t.window;
        let place = Location::local(&dir);
        t.cx.update(|cx| {
            window.update(cx, |_, window, cx| window.defer(cx, move |window, cx| Shell::go(place, false, window, cx)))
        })
        .expect("open");
        while !t.with(|s, _, cx| names(s, cx).len() == 100_000) && start.elapsed().as_secs() < 10 {
            t.cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(1));
        }
        println!("        shown after {} ms", start.elapsed().as_millis());
        let any = t.any();
        let start = Instant::now();
        for _ in 0..100 {
            t.cx.simulate_keystrokes(any, "pagedown");
        }
        println!("        a page further takes {:.1} ms, drawing included", start.elapsed().as_secs_f32() * 10.);
        t.keys("end");
        t.see("the last one is selected", &|s, cx| chosen(s, cx) == ["file-099999.txt"]);
        t.picture("large");
        let start = Instant::now();
        t.keys("cmd-f");
        t.write("9999");
        t.see("filtered", &|s, cx| names(s, cx).len() == 19);
        println!("        filtered after {} ms, with 60 ms of waiting", start.elapsed().as_millis());
        t.keys("escape");
    });
}

/// A home folder that belongs to nobody
fn samples(home: &Path) -> std::io::Result<()> {
    let write = |path: &str, text: &str| -> std::io::Result<()> {
        let path = home.join(path);
        fs::create_dir_all(path.parent().expect("a folder"))?;
        fs::write(path, text)
    };
    for dir in [
        "Desktop",
        "Documents/Archive",
        "Downloads",
        "Music",
        "Movies",
        "Pictures",
        "Projects/lighthouse/assets",
        "Projects/lighthouse/docs",
        "Projects/tide-tables",
    ] {
        fs::create_dir_all(home.join(dir))?;
    }
    write("Documents/Letter.txt", "Dear lighthouse keeper,\n\nthe lamp works again.\n")?;
    write("Documents/Shopping.md", "# Shopping\n\n- rope\n- lamp oil\n- biscuits\n")?;
    write("Documents/Budget.csv", "month,oil,rope\nJan,12,3\nFeb,11,0\n")?;
    write("Projects/tide-tables/tides.py", "def height(hour: float) -> float:\n    return 2.4 * hour\n")?;
    write("Projects/lighthouse/.gitignore", "target\n")?;
    write(
        "Projects/lighthouse/README.md",
        "# Lighthouse\n\nTurns a lamp, slowly.\n\n- `cargo run` starts it\n- press `q` to stop\n",
    )?;
    write(
        "Projects/lighthouse/Cargo.toml",
        "[package]\nname = \"lighthouse\"\nversion = \"0.3.1\"\nedition = \"2024\"\n",
    )?;
    write("Projects/lighthouse/LICENSE", "MIT\n")?;
    write("Projects/lighthouse/docs/keeping.md", "Keep the glass clean.\n")?;
    write(
        "Projects/lighthouse/src/main.rs",
        "mod lamp;\nmod render;\n\nfn main() {\n    lamp::Lamp::new(12.0).turn();\n}\n",
    )?;
    write(
        "Projects/lighthouse/src/lamp.rs",
        "/// Turns once in so many seconds.\npub struct Lamp {\n    seconds: f32,\n}\n",
    )?;
    let code = r#"//! Draws the beam of the lighthouse.

use std::f32::consts::TAU;

const WIDTH: usize = 72;

/// Where the light falls at a given time.
#[derive(Clone, Copy, Debug)]
pub struct Beam {
    pub angle: f32,
    pub reach: f32,
}

impl Beam {
    pub fn at(seconds: f32, period: f32) -> Self {
        let angle = (seconds / period).fract() * TAU;
        Self { angle, reach: 18.0 }
    }

    // Everything within a few degrees is lit.
    fn lights(&self, x: f32, y: f32) -> bool {
        let off = (y.atan2(x) - self.angle).rem_euclid(TAU);
        off < 0.12 && x.hypot(y) < self.reach
    }
}

pub fn draw(beam: &Beam) -> String {
    let mut out = String::with_capacity(WIDTH * 24);
    for row in -12..12 {
        for column in 0..WIDTH {
            let x = column as f32 / 2.0 - 18.0;
            out.push(if beam.lights(x, row as f32) { '*' } else { ' ' });
        }
        out.push('\n');
    }
    out
}
"#;
    write("Projects/lighthouse/src/render.rs", code)?;
    for (cache, size) in
        [(".npm/_cacache/a", 900_000), (".cache/pip/b", 2_300_000), ("Library/Caches/Homebrew/c", 5_100_000)]
    {
        write(cache, &"x".repeat(size))?;
    }
    write("Projects/lighthouse/CHANGELOG.md", "# Changes\n\n## 0.3.1\n\n- The lamp no longer stops at midnight\n")?;
    fs::write(home.join("Projects/lighthouse/assets/lamp.bin"), vec![7u8; 1_400_000])?;
    for (i, name) in ["Bay", "Cliffs", "Dawn", "Dunes", "Fog", "Harbour", "Island", "Lighthouse", "Night", "Storm"]
        .iter()
        .enumerate()
    {
        landscape(i as u32).save(home.join(format!("Pictures/{name}.png"))).map_err(std::io::Error::other)?;
    }
    // Different ages, so that the dates say something
    let now = std::time::SystemTime::now();
    for (path, hours) in [
        ("Projects/lighthouse/Cargo.toml", 5),
        ("Projects/lighthouse/README.md", 30),
        ("Projects/lighthouse/LICENSE", 5000),
        ("Projects/lighthouse/docs", 200),
        ("Projects/lighthouse/src/lamp.rs", 60),
        ("Pictures/Bay.png", 700),
    ] {
        fs::File::open(home.join(path))?.set_modified(now - Duration::from_secs(hours * 3600))?;
    }
    Ok(())
}

/// Hills in front of a sky, different each time
fn landscape(seed: u32) -> image::RgbImage {
    let hues = [
        [255, 176, 124],
        [120, 190, 255],
        [255, 140, 160],
        [250, 214, 140],
        [170, 190, 200],
        [90, 170, 190],
        [130, 220, 200],
        [250, 190, 90],
        [60, 70, 140],
        [110, 120, 150],
    ];
    let sky = hues[seed as usize % hues.len()];
    let (w, h) = (900, 600 + 60 * (seed % 4));
    image::RgbImage::from_fn(w, h, |x, y| {
        let (fx, fy) = (x as f32 / w as f32, y as f32 / h as f32);
        let mut color = sky.map(|c| c as f32 * (1.15 - 0.5 * fy));
        let sun = (fx - 0.2 - 0.06 * seed as f32).hypot((fy - 0.28) * h as f32 / w as f32);
        if sun < 0.055 {
            color = [255., 248., 225.];
        }
        for layer in 0..3 {
            let l = layer as f32;
            let top = 0.52
                + 0.14 * l
                + 0.05 * (fx * (5. + l * 2.) + seed as f32 * 1.7 + l).sin()
                + 0.018 * (fx * 23. + seed as f32 + l * 3.).sin();
            if fy > top {
                color = sky.map(|c| c as f32 * (0.55 - 0.16 * l));
            }
        }
        image::Rgb(color.map(|c| c.clamp(0., 255.) as u8))
    })
}

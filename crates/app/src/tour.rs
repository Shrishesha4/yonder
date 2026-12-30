//! A walk through the real window without showing it: presses keys, checks what happened, and saves pictures.
//! `packaging/tour.sh` runs it on a made-up home folder, and nothing else should.

use crate::shell::Shell;
use crate::state::{self, Tone, toast, yonder};
use crate::{icons, prefs::Section};
use gpui::{
    AnyWindowHandle, App, AppContext, Context, FileDropEvent, Modifiers, MouseButton, Pixels, Point, Window,
    WindowHandle, point, px, size,
};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use yonder_core::config::{self, Layout, View};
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

    fn picture(&mut self, name: &str) {
        let window = self.any();
        // Movements only go on when something is drawn, and nobody draws a window that can't be seen.
        for _ in 0..8 {
            self.wait(60);
            self.with(|_, window, cx| {
                window.refresh();
                window.defer(cx, |window, cx| window.draw(cx).clear(cx));
            });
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
    let all: [(&str, Part); 7] = [
        ("looking", looking),
        ("moving", moving),
        ("working", working),
        ("settings", settings),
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
        t.cx.update(|cx| cx.global_mut::<state::Yonder>().hosts.retain(|h| ["harbor", "garden"].contains(&&*h.name)));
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
            t.picture(&format!("docs-look-{name}"));
        }
        t.keys("space");
        t.go(home.join("Pictures"));
        look(t, "Yonder Day", "Yonder Dusk", Mode::Dark);
        t.keys("cmd-alt-2 cmd-alt-p down");
        t.wait(700);
        t.picture("docs-grid");
        t.keys("cmd-alt-p");
        look(t, "Yonder Day", "Yonder Night", Mode::Dark);
        t.with(|shell, window, cx| shell.open_prefs(Section::Look, window, cx));
        t.wait(400);
        t.picture("docs-themes");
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

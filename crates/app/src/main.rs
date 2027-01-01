#![cfg_attr(windows, windows_subsystem = "windows")]
//! Yonder's window. What it does with files is in `yonder-core`.

mod accounts;
mod beside;
mod cells;
mod commands;
mod compare_view;
mod complaints;
mod contents;
mod convert;
mod dialogs;
mod disk_map;
mod editor;
mod film_view;
mod folder;
mod folder_view;
mod grid;
mod icons;
mod indexing;
mod input;
mod jobs;
mod log_view;
mod look;
#[cfg(target_os = "macos")]
mod mac;
mod make;
mod menu;
mod names;
mod overview;
mod own;
mod pages;
mod palette;
mod pane;
mod paper;
mod people;
mod photo_view;
mod prefs;
mod relay;
mod retouch;
mod select;
mod servers;
mod sharing;
mod sheet;
mod shell;
mod shots;
mod sidebar;
mod state;
mod style;
mod system;
mod thumbs;
#[cfg(feature = "tour")]
mod tour;
mod trim;
mod twins;
mod views;
#[cfg(target_os = "macos")]
mod web;
mod welcome;
mod widgets;
mod written;
mod zoom;

use gpui::*;
use shell::Shell;
use state::yonder;
use yonder_core::config::{self, View};
use yonder_core::{Location, Source};

fn main() {
    // ssh runs this same program to ask for a password. Then it only passes the question on.
    if let Some(code) = yonder_core::ssh::askpass::run() {
        std::process::exit(code);
    }
    #[cfg(feature = "tour")]
    if let Some(out) = std::env::var_os("YONDER_TOUR") {
        std::process::exit(tour::run(out.into()));
    }
    complaints::to_the_terminal();
    let mut places = Vec::new();
    for arg in std::env::args().skip(1) {
        match arg.as_str() {
            "-h" | "--help" => {
                println!("yonder [FOLDER, FILE or ssh://SERVER/PATH]...\n\nOpens each in a tab.");
                return;
            }
            "-V" | "--version" => {
                println!("yonder {}", env!("CARGO_PKG_VERSION"));
                return;
            }
            // Finder adds these to apps it starts.
            a if a.starts_with("-psn") => {}
            _ => places.push(arg),
        }
    }
    let app = gpui_platform::application().with_assets(icons::Icons);
    let (tx, rx) = futures::channel::mpsc::unbounded::<Vec<String>>();
    app.on_open_urls(move |urls| _ = tx.unbounded_send(urls));
    app.on_reopen(|cx| {
        if cx.windows().is_empty() {
            open_window(Vec::new(), cx);
        }
    });
    app.run(move |cx| {
        state::start(cx);
        cx.on_action(|_: &commands::Quit, cx| quit(cx));
        cx.on_action(|_: &commands::NewWindow, cx| open_window(Vec::new(), cx));
        cx.on_app_quit(|cx| {
            state::save_all(cx);
            if let Some(index) = &state::yonder(cx).index {
                index.write();
            }
            sharing::end(cx);
            async {}
        })
        .detach();
        cx.on_window_closed(|cx, _| {
            // On a Mac, apps stay without a window. Elsewhere they end.
            if cx.windows().is_empty() && !cfg!(target_os = "macos") {
                state::save_all(cx);
                cx.quit();
            }
        })
        .detach();
        cx.set_menus(menus());
        let places = places.iter().filter_map(|p| place(p)).collect();
        open_window(places, cx);
        welcome::keep_looking(cx);
        cx.activate(true);
        listen(rx, cx);
    });
}

/// Folders dropped on the app's icon, or opened with it
fn listen(mut urls: futures::channel::mpsc::UnboundedReceiver<Vec<String>>, cx: &mut App) {
    use futures::StreamExt;
    cx.spawn(async move |cx| {
        while let Some(urls) = urls.next().await {
            cx.update(|cx| {
                let places: Vec<Location> = urls.iter().filter_map(|u| place(u)).collect();
                let window = cx.active_window().or_else(|| cx.windows().first().copied());
                match window {
                    None => open_window(places, cx),
                    Some(window) => {
                        let _ = window.update(cx, |_, window, cx| {
                            for place in places {
                                Shell::go(place, true, window, cx);
                            }
                        });
                    }
                }
            });
        }
    })
    .detach();
}

/// From an argument: a path, `file://` or `ssh://`.
fn place(text: &str) -> Option<Location> {
    let text = match text.strip_prefix("file://") {
        Some(path) => decode(path),
        None => text.to_string(),
    };
    let here = Location::local(std::env::current_dir().unwrap_or_else(|_| config::home()));
    Location::parse(&text, Some(&here), &config::home(), |_| false)
}

fn decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = bytes.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(std::str::from_utf8(h).ok()?, 16).ok());
        match (bytes[i], hex) {
            (b'%', Some(byte)) => {
                out.push(byte);
                i += 3;
            }
            (byte, _) => {
                out.push(byte);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub fn open_window(places: Vec<Location>, cx: &mut App) {
    let (state, files) = (yonder(cx).state.clone(), yonder(cx).settings.files.clone());
    let view = |place: Location| View {
        name: String::new(),
        place,
        layout: Default::default(),
        sort: Default::default(),
        filter: String::new(),
        hidden: files.show_hidden,
    };
    let first = cx.windows().is_empty();
    let (views, active) = if !places.is_empty() {
        (places.into_iter().map(view).collect(), 0)
    } else if first && files.reopen_tabs && !state.tabs.is_empty() {
        // A server may be out of reach, or ask for a password, so only local folders come back by themselves.
        let local: Vec<View> =
            state.tabs.iter().filter(|v| v.place.source == Source::LOCAL && v.place.path.is_dir()).cloned().collect();
        if local.is_empty() { (vec![view(Location::local(config::home()))], 0) } else { (local, state.active) }
    } else {
        (vec![view(Location::local(config::home()))], 0)
    };
    let size = size(px(1120.), px(720.));
    let bounds = match state.window.filter(|_| first) {
        Some([x, y, w, h]) => {
            let bounds = Bounds::new(point(px(x), px(y)), gpui::size(px(w.max(480.)), px(h.max(320.))));
            // The display it was on may be gone.
            let seen = cx.displays().iter().any(|d| d.bounds().intersects(&bounds));
            if seen { bounds } else { Bounds::centered(None, size, cx) }
        }
        None => Bounds::centered(None, size, cx),
    };
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        window_min_size: Some(gpui::size(px(480.), px(320.))),
        window_background: style::ui(cx).window_background(),
        app_id: Some("yonder".into()),
        titlebar: Some(TitlebarOptions {
            title: Some("Yonder".into()),
            appears_transparent: cfg!(target_os = "macos"),
            traffic_light_position: Some(point(px(13.), px(13.))),
        }),
        ..Default::default()
    };
    let opened = cx.open_window(options, move |window, cx| cx.new(|cx| Shell::new(views, active, window, cx)));
    cx.spawn(async move |cx| match opened.await {
        Ok(window) => _ = window.update(cx, |_, window, cx| window.defer(cx, welcome::greet)),
        Err(e) => {
            eprintln!("Yonder can't open a window: {e}");
            cx.update(|cx| cx.quit());
        }
    })
    .detach();
}

/// Asks first in every window in which something isn't saved.
fn quit(cx: &mut App) {
    let shells = yonder(cx).shells.clone();
    for (window, shell) in shells {
        let asked = window.update(cx, |_, window, cx| {
            let shell = shell.upgrade().filter(|s| s.read(cx).has_work(cx))?;
            window.activate_window();
            shell.update(cx, |shell, cx| {
                shell.leaving(window, cx, |_, window, cx| window.defer(cx, |_, cx| quit(cx)));
            });
            Some(())
        });
        if matches!(asked, Ok(Some(()))) {
            return;
        }
    }
    state::save_all(cx);
    cx.quit();
}

fn menus() -> Vec<Menu> {
    use commands::COMMANDS;
    let group = |name: &str| -> Vec<MenuItem> {
        let of = |c: &&commands::Command| {
            c.group == name
                && !["quit", "about", "settings", "undo", "cut", "copy", "paste", "select_all"].contains(&c.name)
        };
        COMMANDS
            .iter()
            .filter(of)
            .map(|c| MenuItem::Action {
                name: c.title.into(),
                action: (c.build)(),
                os_action: None,
                checked: false,
                disabled: false,
            })
            .collect()
    };
    let one = |name: &str| {
        let c = commands::find(name).expect("a command");
        MenuItem::Action { name: c.title.into(), action: (c.build)(), os_action: None, checked: false, disabled: false }
    };
    vec![
        Menu::new("Yonder").items([
            one("about"),
            MenuItem::separator(),
            one("settings"),
            MenuItem::separator(),
            MenuItem::os_submenu("Services", SystemMenuType::Services),
            MenuItem::separator(),
            one("quit"),
        ]),
        Menu::new("File").items(group("Files")),
        Menu::new("Edit").items([
            one("undo"),
            MenuItem::separator(),
            one("cut"),
            one("copy"),
            one("paste"),
            one("select_all"),
        ]),
        Menu::new("View").items(group("View")),
        Menu::new("Go").items(group("Go").into_iter().chain([MenuItem::separator()]).chain(group("Places"))),
        Menu::new("Tools").items(group("Tools")),
        Menu::new("Window").items(group("Window")),
    ]
}

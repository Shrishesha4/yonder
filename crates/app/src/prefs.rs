//! The settings page, and with it the page about caches and storage.

use crate::commands::{COMMANDS, Cancel, is_shortcut};
use crate::dialogs::Dialog;
use crate::folder::plain;
use crate::icons::{Icon, icon};
use crate::indexing;
use crate::input::{Input, InputEvent};
use crate::shell::{Shell, moves_window};
use crate::state::{self, Tone, Yonder, change_settings, off, toast, yonder};
use crate::style::{self, Ui, hue, ui};
use crate::thumbs;
use crate::widgets::{Look, Seen, button, field, pretty_keys, running, scrollbar, segments, slider, switch, tip, tool};
use gpui::{prelude::*, *};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use yonder_core::cache::{self, Known, Shelf};
use yonder_core::config::{Density, Mode, Motion, OwnCommand, SETTINGS, Settings, config_dir, ssh_config};
use yonder_core::index::Doing;
use yonder_core::theme::{Choice, Color, Colors, Online, Preview, Theme};
use yonder_core::{find, text, walk};
use yonder_share::{FOR_ALL, Server};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Section {
    Look,
    Files,
    Index,
    Servers,
    Sharing,
    Keys,
    Commands,
    Storage,
    About,
}

/// Who introduces friends in different networks to each other
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Relay {
    None,
    /// The one that is there for everybody
    Shared,
    Own,
}

const SECTIONS: [(Section, &str, Icon); 9] = [
    (Section::Look, "Look", Icon::palette),
    (Section::Files, "Files", Icon::folder),
    (Section::Index, "Index", Icon::search),
    (Section::Servers, "Servers", Icon::server),
    (Section::Sharing, "Sharing", Icon::people),
    (Section::Keys, "Shortcuts", Icon::keyboard),
    (Section::Commands, "Commands", Icon::play),
    (Section::Storage, "Storage", Icon::gauge),
    (Section::About, "About", Icon::info),
];

struct Measured {
    known: Known,
    size: Option<u64>,
    emptying: bool,
}

struct OwnForm {
    at: Option<usize>,
    name: Entity<Input>,
    run: Entity<Input>,
    keys: Entity<Input>,
    show: bool,
}

pub struct Prefs {
    pub section: Section,
    pub focus: FocusHandle,
    pub scroll: ScrollHandle,
    /// Themes that were read, to show their colours
    samples: HashMap<String, Theme>,
    find_theme: Entity<Input>,
    search: Entity<Input>,
    online: Option<Result<Vec<Online>, String>>,
    /// How the themes of those look. None while that is being fetched.
    previews: HashMap<String, Option<Vec<Preview>>>,
    /// Extensions that only have icons
    colourless: HashSet<String>,
    /// Which theme of an extension is drawn, if it isn't the first
    shown: HashMap<String, usize>,
    searching: bool,
    installing: Option<String>,
    /// The colour being changed
    color: Option<&'static str>,
    hex: Entity<Input>,
    font: Entity<Input>,
    mono: Entity<Input>,
    editor: Entity<Input>,
    terminal: Entity<Input>,
    ssh_config: Entity<Input>,
    /// The relay server, its password, its certificate, and the folder for received files
    relay: Entity<Input>,
    /// The person said that they have one, and hasn't said yet where it is.
    own_relay: bool,
    relay_word: Entity<Input>,
    certificate: Entity<Input>,
    received: Entity<Input>,
    find_key: Entity<Input>,
    /// A name or a path that the index is to treat in another way
    exception: Entity<Input>,
    /// The size of the text while its slider is held
    text_size: Option<f32>,
    /// The command that waits for its new keys
    recording: Option<(&'static str, Subscription)>,
    /// The own command being written, and its place if it isn't new
    own: Option<OwnForm>,
    others: Vec<Measured>,
    disk: [(u64, usize); 2],
    stop: Arc<AtomicBool>,
    _events: Vec<Subscription>,
}

impl Prefs {
    pub fn new(section: Section, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let settings = yonder(cx).settings.clone();
        let mut events = Vec::new();
        let field =
            |label: &'static str, hint: &'static str, value: String, window: &mut Window, cx: &mut Context<Self>| {
                let input = cx.new(|cx| Input::new(label, hint, window, cx));
                input.update(cx, |i, cx| i.set_text(value, cx));
                input
            };
        let find_theme = field("Find a theme", "Find a theme", String::new(), window, cx);
        let search = field("Search Open VSX", "Search Open VSX for themes", String::new(), window, cx);
        let hex = field("Colour as hex", "#rrggbb", String::new(), window, cx);
        let font = field("Font", "The system's font", settings.look.font.unwrap_or_default(), window, cx);
        let mono = field("Font for code", "The system's font", settings.look.mono_font.unwrap_or_default(), window, cx);
        let editor = field("Editor", "The usual app", settings.apps.editor.unwrap_or_default(), window, cx);
        let terminal = field("Terminal", "The usual terminal", settings.apps.terminal.unwrap_or_default(), window, cx);
        let config = settings.ssh.config.map(|p| p.display().to_string()).unwrap_or_default();
        let ssh_config = field("SSH configuration", "~/.ssh/config", config, window, cx);
        let path = |p: &Option<PathBuf>| p.as_ref().map(|p| p.display().to_string()).unwrap_or_default();
        let sharing = &settings.sharing;
        let own_relay = sharing.relay.clone().filter(|r| r != FOR_ALL);
        let relay = field("Relay server", "relay.example.org", own_relay.unwrap_or_default(), window, cx);
        let certificate = field("Certificate", "A file, if it needs one", path(&sharing.certificate), window, cx);
        let received = field("Received files", "Downloads", path(&sharing.folder), window, cx);
        let relay_word = cx.new(|cx| Input::new("Password of the server", "Unchanged", window, cx).secret());
        events.push(cx.subscribe(&relay_word, |_, input, event, cx| {
            if matches!(event, InputEvent::Submitted | InputEvent::Left) && !input.read(cx).text().is_empty() {
                let word = input.update(cx, |i, _| i.take_secret());
                crate::sharing::set_password(&word, cx);
            }
        }));
        let find_key = field("Find a shortcut", "Find a command or its keys", String::new(), window, cx);

        let exception = field("Add an exception", "*.tmp or ~/Machines", String::new(), window, cx);
        events.push(cx.subscribe(&exception, |_, input, event, cx| {
            let text = input.read(cx).text().trim().to_string();
            if *event == InputEvent::Submitted && !text.is_empty() {
                input.update(cx, |i, cx| i.set_text("", cx));
                indexing::except(&text, Some(true), cx);
            }
        }));
        // A server that was just set up isn't in the field yet.
        events.push(cx.observe(&yonder(cx).sharing.clone(), |this, _, cx| {
            let own = yonder(cx).settings.sharing.relay.clone().filter(|r| r != FOR_ALL);
            if let Some(own) = own.filter(|o| this.relay.read(cx).text().trim() != o) {
                this.relay.update(cx, |i, cx| i.set_text(own, cx));
            }
            cx.notify();
        }));
        events.push(cx.observe(&yonder(cx).index_news.clone(), |this, _, cx| {
            if this.section == Section::Index {
                cx.notify();
            }
        }));
        for input in [&find_theme, &find_key] {
            events.push(cx.subscribe(input, |_, _, _: &InputEvent, cx| cx.notify()));
        }
        events.push(cx.subscribe(&search, |this: &mut Self, _, event, cx| {
            if *event == InputEvent::Submitted {
                this.search_online(cx);
            }
        }));
        events.push(cx.subscribe(&hex, |this: &mut Self, input, event, cx| {
            if *event == InputEvent::Changed
                && let (Some(color), Some(name)) = (Color::parse(input.read(cx).text().trim()), this.color)
            {
                change_settings(|s| _ = s.theme.colors.insert(name.into(), color.to_string()), cx);
            }
        }));
        type Set = fn(&mut Settings, Option<String>);
        let texts: [(&Entity<Input>, Set); 8] = [
            (&font, |s, v| s.look.font = v),
            (&mono, |s, v| s.look.mono_font = v),
            (&editor, |s, v| s.apps.editor = v),
            (&terminal, |s, v| s.apps.terminal = v),
            (&ssh_config, |s, v| s.ssh.config = v.map(PathBuf::from)),
            (&relay, |s, v| s.sharing.relay = v),
            (&certificate, |s, v| s.sharing.certificate = v.map(whole_path)),
            (&received, |s, v| s.sharing.folder = v.map(whole_path)),
        ];
        for (input, set) in texts {
            // Half a font's name is no font, so these wait until the person is done.
            events.push(cx.subscribe(input, move |_, input, event, cx| {
                if matches!(event, InputEvent::Submitted | InputEvent::Left) {
                    let value = input.read(cx).text().trim().to_string();
                    change_settings(|s| set(s, (!value.is_empty()).then_some(value)), cx);
                }
            }));
        }
        let mut this = Self {
            section,
            focus: cx.focus_handle(),
            scroll: ScrollHandle::new(),
            samples: HashMap::new(),
            find_theme,
            search,
            online: None,
            previews: HashMap::new(),
            colourless: HashSet::new(),
            shown: HashMap::new(),
            searching: false,
            installing: None,
            color: None,
            hex,
            font,
            mono,
            editor,
            terminal,
            ssh_config,
            relay,
            own_relay: false,
            relay_word,
            certificate,
            received,
            find_key,
            exception,
            text_size: None,
            recording: None,
            own: None,
            others: Vec::new(),
            disk: Default::default(),
            stop: Arc::default(),
            _events: events,
        };
        this.show(section, window, cx);
        this
    }

    pub fn show(&mut self, section: Section, window: &mut Window, cx: &mut Context<Self>) {
        self.section = section;
        self.recording = None;
        self.scroll = ScrollHandle::new();
        match section {
            Section::Look => self.sample_themes(cx),
            Section::Storage => self.measure(cx),
            _ => {}
        }
        window.focus(&self.focus, cx);
        cx.notify();
    }

    // ---- Look

    fn sample_themes(&mut self, cx: &mut Context<Self>) {
        let missing: Vec<Choice> =
            yonder(cx).themes.iter().filter(|c| !self.samples.contains_key(&c.name)).cloned().collect();
        let work =
            off(move || missing.into_iter().filter_map(|c| Some((c.name.clone(), c.load().ok()?))).collect::<Vec<_>>());
        cx.spawn(async move |this, cx| {
            let themes = work.await;
            let _ = this.update(cx, |this, cx| {
                this.samples.extend(themes);
                cx.notify();
            });
        })
        .detach();
    }

    fn use_theme(choice: &Choice, cx: &mut App) {
        let (name, dark) = (choice.name.clone(), choice.dark);
        let shown = style::wants_dark(&yonder(cx).settings, cx.window_appearance());
        let by_system = yonder(cx).settings.theme.mode == Mode::System;
        change_settings(
            |s| {
                if dark {
                    s.theme.dark = name.clone()
                } else {
                    s.theme.light = name.clone()
                }
                if !by_system {
                    s.theme.mode = if dark { Mode::Dark } else { Mode::Light };
                }
            },
            cx,
        );
        if by_system && dark != shown {
            let when = if dark { "dark" } else { "light" };
            toast(Tone::Plain, format!("{name} will be used while your system is {when}"), None, cx);
        }
    }

    fn search_online(&mut self, cx: &mut Context<Self>) {
        let typed = self.search.read(cx).text().trim().to_string();
        self.searching = true;
        let work = off(move || yonder_core::theme::search_online(&typed));
        cx.spawn(async move |this, cx| {
            let found = work.await;
            let _ = this.update(cx, |this, cx| {
                this.searching = false;
                this.online = Some(found.map_err(|e| plain(&e)));
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Adds an extension's themes, and uses the one with this name or the first.
    fn install(
        &mut self,
        title: String,
        wanted: Option<String>,
        work: blocking::Task<std::io::Result<Vec<Choice>>>,
        cx: &mut Context<Self>,
    ) {
        self.installing = Some(title.clone());
        cx.spawn(async move |this, cx| {
            let added = work.await;
            let _ = this.update(cx, |this, cx| {
                this.installing = None;
                match added {
                    Err(e) => toast(Tone::Bad, format!("{title}: {}", plain(&e)), None, cx),
                    Ok(themes) if themes.is_empty() => {
                        toast(Tone::Bad, format!("{title} has no colour themes in it"), None, cx)
                    }
                    Ok(themes) => {
                        state::reload_themes(cx);
                        let chosen = themes.iter().find(|t| Some(&t.name) == wanted.as_ref()).unwrap_or(&themes[0]);
                        Self::use_theme(chosen, cx);
                        this.sample_themes(cx);
                        toast(
                            Tone::Good,
                            format!("Added {}", text::items(themes.len()).replace("item", "theme")),
                            None,
                            cx,
                        );
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn add_file(&mut self, cx: &mut Context<Self>) {
        let options =
            PathPromptOptions { files: true, directories: false, multiple: false, prompt: Some("Add".into()) };
        let chosen = cx.prompt_for_paths(options);
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = chosen.await else { return };
            let Some(path) = paths.into_iter().next() else { return };
            let _ = this.update(cx, |this, cx| {
                let title = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
                let work = off(move || {
                    // An extension with themes is small. Anything else is a mistake.
                    if std::fs::metadata(&path)?.len() > 64 << 20 {
                        return Err(std::io::Error::other("That is too large for a theme"));
                    }
                    yonder_core::theme::install(&std::fs::read(&path)?)
                });
                this.install(title, None, work, cx);
            });
        })
        .detach();
    }

    fn themes(&self, ui: &Rc<Ui>, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let settings = &yonder(cx).settings.theme;
        let (light, dark) = (settings.light.clone(), settings.dark.clone());
        let themes = yonder(cx).themes.clone();
        let wanted = self.find_theme.read(cx).text().trim().to_string();
        let shown = find::rank(themes.iter().cloned(), &wanted, |c| format!("{} {}", c.name, c.from));
        let cards = shown.into_iter().take(150).enumerate().map(|(at, choice)| {
            let on = choice.name == if choice.dark { &dark } else { &light }.as_str();
            let sample = self.samples.get(&choice.name).map(sample);
            let blank = || div().h(px(64.)).bg(ui.muted.opacity(0.1)).into_any_element();
            let (name, from) = (choice.name.clone(), choice.from.clone());
            div()
                .id(("theme", at))
                .role(Role::RadioButton)
                .aria_label(name.clone())
                .aria_toggled(if on { Toggled::True } else { Toggled::False })
                .w(ui.px(158.))
                .rounded(ui.radius)
                .overflow_hidden()
                .border_2()
                .border_color(if on { ui.accent } else { ui.border })
                .hover(|d| d.border_color(if on { ui.accent } else { ui.muted }))
                .child(sample.unwrap_or_else(blank))
                .child(
                    div()
                        .px_2()
                        .py_1p5()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_1()
                                .child(div().flex_1().min_w_0().truncate().child(name))
                                .child(icon(if choice.dark { Icon::moon } else { Icon::sun }, ui.px(12.), ui.muted)),
                        )
                        .child(div().truncate().text_size(ui.small()).text_color(ui.muted).child(from)),
                )
                .on_click(move |_, _, cx| Self::use_theme(&choice, cx))
        });
        div().seen("themes").flex().flex_wrap().gap_3().children(cards.collect::<Vec<_>>())
    }

    /// Gets the colours of an extension that came into sight. A few at a time, and each once.
    fn preview(&mut self, online: &Online, cx: &mut Context<Self>) {
        const AT_ONCE: usize = 6;
        let id = online.id();
        let busy = self.previews.values().filter(|p| p.is_none()).count();
        if self.previews.contains_key(&id) || busy >= AT_ONCE {
            return;
        }
        self.previews.insert(id.clone(), None);
        let online = online.clone();
        let work = off(move || online.previews());
        cx.spawn(async move |this, cx| {
            let found = work.await;
            let _ = this.update(cx, |this, cx| {
                if found.as_ref().is_err_and(|e| e.kind() == std::io::ErrorKind::Unsupported) {
                    this.colourless.insert(id.clone());
                }
                let found = found.unwrap_or_default();
                this.previews.insert(id, Some(found));
                // There is room for the next one now.
                cx.notify();
            });
        })
        .detach();
    }

    /// What the search found, each with a drawing of how it looks
    fn online(&self, ui: &Rc<Ui>, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let results: Vec<AnyElement> = match &self.online {
            None => Vec::new(),
            Some(Err(e)) => vec![div().text_color(ui.danger).child(e.clone()).into_any_element()],
            Some(Ok(found)) if found.is_empty() => {
                vec![div().text_color(ui.muted).child("Nothing found").into_any_element()]
            }
            Some(Ok(found)) => found.iter().enumerate().map(|(at, one)| self.online_card(at, one, ui, cx)).collect(),
        };
        div().flex().flex_wrap().gap_3().children(results)
    }

    fn online_card(&self, at: usize, online: &Online, ui: &Rc<Ui>, cx: &mut Context<Self>) -> AnyElement {
        let id = online.id();
        let title = online.title.clone().unwrap_or_else(|| online.name.clone());
        let previews = self.previews.get(&id).and_then(|p| p.as_deref());
        let shown = self.shown.get(&id).copied().unwrap_or(0);
        let preview = previews.and_then(|p| p.get(shown).or(p.first()));
        let words = match (self.previews.get(&id), preview) {
            (_, Some(_)) => "",
            _ if self.colourless.contains(&id) => "Only icons, no colours",
            (Some(Some(_)), None) => "No picture of this one",
            _ => "Looking…",
        };
        let blank = || {
            let back = div().h(px(64.)).flex().items_center().justify_center().bg(ui.muted.opacity(0.1));
            back.text_size(ui.small()).text_color(ui.muted).child(words).into_any_element()
        };
        // Its colours are only asked for once it is in sight.
        let (view, wanted) = (cx.entity(), online.clone());
        let known = self.previews.contains_key(&id);
        let sight = canvas(
            move |bounds, window, cx| {
                if !known && window.content_mask().bounds.intersects(&bounds) {
                    view.update(cx, |this, cx| this.preview(&wanted, cx));
                }
            },
            |_, _, _, _| {},
        );
        // The themes in it, to look at each
        let some = previews.filter(|p| p.len() > 1).unwrap_or_default();
        let dots = some.iter().enumerate().map(|(n, one)| {
            let (c, id) = (&one.theme.colors, id.clone());
            div()
                .id(("preview", n))
                .role(Role::Button)
                .aria_label(one.name.clone())
                .tooltip(tip(one.name.clone()))
                .size(ui.px(18.))
                .rounded_full()
                .border_2()
                .border_color(if n == shown { ui.accent } else { ui.border })
                .bg(hue(c.background))
                .flex()
                .items_center()
                .justify_center()
                .child(div().size(ui.px(7.)).rounded_full().bg(hue(c.accent)))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.shown.insert(id.clone(), n);
                    cx.notify();
                }))
        });
        let name = preview.map_or(title.clone(), |p| p.name.clone());
        let here = preview.and_then(|p| yonder(cx).themes.iter().find(|c| c.name == p.name).cloned());
        let busy = self.installing.as_ref() == Some(&title);
        let (about, downloads) = (online.namespace.clone(), text::count(online.downloads as usize));
        let (wanted, heading, description) = (online.clone(), title.clone(), online.description.clone());
        let add = button(
            ("install", at),
            match (busy, here.is_some()) {
                (true, _) => "Adding…",
                (_, true) => "Use",
                _ => "Add",
            },
            Look::Plain,
            ui,
        )
        .on_click(cx.listener(move |this, _, _, cx| {
            if let Some(here) = &here {
                return Self::use_theme(here, cx);
            }
            if this.installing.is_none() {
                let (online, name) = (wanted.clone(), Some(name.clone()));
                this.install(heading.clone(), name, off(move || online.install()), cx);
            }
        }));
        let add = (!self.colourless.contains(&id)).then_some(add);
        div()
            .id(("online", at))
            .seen(&format!("online-{at}"))
            .w(ui.px(214.))
            .flex()
            .flex_col()
            .rounded(ui.radius)
            .overflow_hidden()
            .border_1()
            .border_color(ui.border)
            .child(div().absolute().size_full().child(sight.size_full()))
            .child(preview.map_or_else(blank, |p| sample(&p.theme)))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .px_2()
                    .py_1p5()
                    .child(
                        div()
                            .id("title")
                            .truncate()
                            .child(title)
                            .when_some(description, |d, about| d.tooltip(tip(about))),
                    )
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .text_size(ui.small())
                            .text_color(ui.muted)
                            .child(div().flex_1().min_w_0().truncate().child(about))
                            .child(div().flex_none().child(format!("{downloads} downloads"))),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .h(ui.px(30.))
                            .children(dots)
                            .child(div().flex_1())
                            .children(add),
                    ),
            )
            .into_any_element()
    }

    /// For the tour, which never asks the registry
    #[cfg(feature = "tour")]
    pub fn show_made_up(&mut self, found: Vec<(Online, Vec<Preview>)>, cx: &mut Context<Self>) {
        self.previews = found.iter().map(|(o, p)| (o.id(), Some(p.clone()))).collect();
        self.online = Some(Ok(found.into_iter().map(|f| f.0).collect()));
        cx.notify();
    }

    fn pick_color(&mut self, name: &'static str, cx: &mut Context<Self>) {
        self.color = if self.color == Some(name) { None } else { Some(name) };
        let color = ui(cx).theme.colors.get(name).unwrap_or_default();
        self.hex.update(cx, |i, cx| i.set_text(color.to_string(), cx));
        cx.notify();
    }

    fn colors(&self, ui: &Rc<Ui>, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let own = yonder(cx).settings.theme.colors.clone();
        let swatches: Vec<_> = Colors::NAMES
            .iter()
            .map(|&(name, what)| {
                let color = ui.theme.colors.get(name).unwrap_or_default();
                let on = self.color == Some(name);
                div()
                    .id(name)
                    .role(Role::Button)
                    .aria_label(name.replace('_', " "))
                    .tooltip(tip(what))
                    .flex()
                    .items_center()
                    .gap_2()
                    .w(ui.px(158.))
                    .h(ui.px(30.))
                    .px_2()
                    .rounded(ui.radius)
                    .border_1()
                    .border_color(if on { ui.accent } else { ui.border })
                    .hover(|d| d.bg(ui.hover))
                    .child(
                        div()
                            .size(ui.px(16.))
                            .flex_none()
                            .rounded(px(4.))
                            .bg(hue(color))
                            .border_1()
                            .border_color(ui.border),
                    )
                    .child(div().flex_1().truncate().child(name.replace('_', " ")))
                    .when(own.contains_key(name), |d| d.child(div().size(ui.px(6.)).rounded_full().bg(ui.accent)))
                    .on_click(cx.listener(move |this, _, _, cx| this.pick_color(name, cx)))
            })
            .collect();
        let editor = self.color.map(|name| {
            let color = hue(ui.theme.colors.get(name).unwrap_or_default());
            let set = |change: fn(&mut Hsla, f32)| {
                let hex = self.hex.clone();
                move |value: f32, _: &mut Window, cx: &mut App| {
                    let mut new = hue(style::ui(cx).theme.colors.get(name).unwrap_or_default());
                    change(&mut new, value);
                    let text = to_color(new).to_string();
                    hex.update(cx, |i, cx| i.set_text(text.clone(), cx));
                    change_settings(|s| _ = s.theme.colors.insert(name.into(), text), cx);
                }
            };
            let part = |title: &'static str, slider: AnyElement| {
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().w(ui.px(76.)).text_color(ui.muted).child(title))
                    .child(slider)
            };
            let what = Colors::NAMES.iter().find(|(n, _)| *n == name).map_or("", |(_, w)| w);
            div()
                .flex()
                .gap_6()
                .mt_2()
                .p_3()
                .rounded(ui.radius)
                .bg(ui.muted.opacity(0.08))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(part(
                            "Hue",
                            slider("hue", color.h * 360., 0.0..=360., 1., ui, set(|c, v| c.h = v / 360.))
                                .into_any_element(),
                        ))
                        .child(part(
                            "Strength",
                            slider("saturation", color.s * 100., 0.0..=100., 1., ui, set(|c, v| c.s = v / 100.))
                                .into_any_element(),
                        ))
                        .child(part(
                            "Lightness",
                            slider("lightness", color.l * 100., 0.0..=100., 1., ui, set(|c, v| c.l = v / 100.))
                                .into_any_element(),
                        )),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(div().text_color(ui.muted).child(what))
                        .child(field(ui, false).w(ui.px(130.)).child(self.hex.clone()))
                        .child(button("reset-color", "Back to the theme's", Look::Plain, ui).on_click(cx.listener(
                            move |this, _, _, cx| {
                                change_settings(|s| _ = s.theme.colors.remove(name), cx);
                                this.color = None;
                                this.pick_color(name, cx);
                            },
                        ))),
                )
        });
        div().flex().flex_col().child(div().flex().flex_wrap().gap_2().children(swatches)).children(editor)
    }

    fn look(&self, ui: &Rc<Ui>, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let s = yonder(cx).settings.clone();
        let mode = segments(
            "mode",
            s.theme.mode,
            &[(Mode::System, "As the system"), (Mode::Light, "Light"), (Mode::Dark, "Dark")],
            ui,
            |v, _, cx| change_settings(|s| s.theme.mode = v, cx),
        );
        let density = segments(
            "density",
            s.look.density,
            &[(Density::Compact, "Compact"), (Density::Normal, "Normal"), (Density::Roomy, "Roomy")],
            ui,
            |v, _, cx| change_settings(|s| s.look.density = v, cx),
        );
        let motion = segments(
            "motion",
            s.look.motion,
            &[(Motion::Off, "None"), (Motion::Quick, "Quick"), (Motion::Normal, "Normal")],
            ui,
            |v, _, cx| change_settings(|s| s.look.motion = v, cx),
        );
        // The new size counts once the slider is let go. Otherwise everything would move below the pointer, the slider too.
        let shown_size = self.text_size.unwrap_or(s.look.font_size);
        let me = cx.entity();
        let size = slider("font-size", shown_size, 10.0..=24., 1., ui, move |v, _, cx| {
            me.update(cx, |this, cx| {
                this.text_size = Some(v);
                cx.notify();
            })
        });
        let let_go = |this: &mut Self, _: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>| {
            if let Some(size) = this.text_size.take() {
                change_settings(|s| s.look.font_size = size, cx);
                cx.notify();
            }
        };
        let size = size
            .on_mouse_up(MouseButton::Left, cx.listener(let_go))
            .on_mouse_up_out(MouseButton::Left, cx.listener(let_go));
        let example = div()
            .h(px(30.))
            .flex()
            .items_center()
            .line_height(px(30.))
            .text_size(px(shown_size))
            .text_color(ui.text)
            .child("Aa");
        let radius =
            slider("radius", s.look.radius, 0.0..=16., 1., ui, |v, _, cx| change_settings(|s| s.look.radius = v, cx));
        let changed = !s.theme.colors.is_empty();
        vec![
            line("Appearance", "", mode, ui),
            line(
                "See-through",
                "Lets what is behind the window shine through.",
                on_off("see-through", s.theme.see_through, |s, v| s.theme.see_through = v, ui),
                ui,
            ),
            title("Text and shape", ui),
            line(
                "Text size",
                "",
                div().flex().items_center().gap_3().child(example).child(valued(size, format!("{shown_size:.0}"), ui)),
                ui,
            ),
            line(
                "Font",
                "The name of an installed font.",
                field(ui, false).w(ui.px(200.)).child(self.font.clone()),
                ui,
            ),
            line("Font for code", "", field(ui, false).w(ui.px(200.)).child(self.mono.clone()), ui),
            line("Space between rows", "", density, ui),
            line("Round corners", "", valued(radius, format!("{:.0}", s.look.radius), ui), ui),
            line(
                "Colourful icons",
                "Shows the kind of a file by the colour of its icon.",
                on_off("colorful", s.look.colorful_icons, |s, v| s.look.colorful_icons = v, ui),
                ui,
            ),
            line(
                "Path bar",
                "Shows the whole way to a folder below its files.",
                on_off("path-bar", s.look.path_bar, |s, v| s.look.path_bar = v, ui),
                ui,
            ),
            line(
                if cfg!(target_os = "macos") { "Keys while Cmd is held" } else { "Keys while Ctrl is held" },
                "Shows them next to tabs and tools after a moment.",
                on_off("key-hints", s.look.key_hints, |s, v| s.look.key_hints = v, ui),
                ui,
            ),
            line(
                "Movement",
                if cfg!(target_os = "macos") { "None if the Mac is set to reduce motion." } else { "" },
                motion,
                ui,
            ),
            title("Sidebar", ui),
            self.sidebar(ui, cx),
            title("Theme", ui),
            div()
                .flex()
                .gap_2()
                .pb_3()
                .child(
                    field(ui, false)
                        .w(ui.px(260.))
                        .child(icon(Icon::search, ui.px(14.), ui.muted))
                        .child(self.find_theme.clone()),
                )
                .child(
                    button("add-vsix", "Add a .vsix file…", Look::Plain, ui)
                        .on_click(cx.listener(|this, _, _, cx| this.add_file(cx))),
                )
                .into_any_element(),
            self.themes(ui, cx).into_any_element(),
            title("More themes", ui),
            note(
                "Themes for VS Code work here. Those of editors on this computer are already in the list above. Searching asks open-vsx.org.",
                ui,
            ),
            div()
                .relative()
                .flex()
                .gap_2()
                .py_2()
                .child(
                    field(ui, false)
                        .w(ui.px(260.))
                        .child(icon(Icon::search, ui.px(14.), ui.muted))
                        .child(self.search.clone()),
                )
                .child(
                    button("search", if self.searching { "Searching…" } else { "Search" }, Look::Plain, ui)
                        .on_click(cx.listener(|this, _, _, cx| this.search_online(cx))),
                )
                .into_any_element(),
            self.online(ui, cx).into_any_element(),
            title("Single colours", ui),
            note("These go on top of whichever theme is chosen.", ui),
            div().pt_2().child(self.colors(ui, cx)).into_any_element(),
            div()
                .pt_2()
                .when(changed, |d| {
                    d.child(div().flex().child(
                        button("reset-colors", "Remove all my colours", Look::Plain, ui).on_click(cx.listener(
                            |this, _, _, cx| {
                                this.color = None;
                                change_settings(|s| s.theme.colors.clear(), cx);
                            },
                        )),
                    ))
                })
                .into_any_element(),
        ]
    }

    /// The parts of the sidebar, to hide or move each
    fn sidebar(&self, ui: &Rc<Ui>, cx: &mut Context<Self>) -> AnyElement {
        let sidebar = &yonder(cx).settings.sidebar;
        let parts = sidebar.parts();
        let last = parts.len() - 1;
        let rows = parts.into_iter().enumerate().map(|(at, part)| {
            let shown = !sidebar.hidden.contains(&part);
            let shift = |id: &'static str, which, name: &'static str, by: isize, can: bool| {
                tool((id, at), which, false, ui)
                    .aria_label(format!("{name}: {}", part.label()))
                    .tooltip(tip(name))
                    .when(!can, |d| d.opacity(0.3))
                    .on_click(move |_, _, cx| change_settings(|s| s.sidebar.shift(part, by), cx))
            };
            div()
                .flex()
                .items_center()
                .gap_2()
                .h(ui.px(32.))
                .border_b_1()
                .border_color(ui.border)
                .child(div().flex_1().when(!shown, |d| d.text_color(ui.muted)).child(part.label()))
                .child(shift("part-up", Icon::up, "Move up", -1, at > 0))
                .child(shift("part-down", Icon::down, "Move down", 1, at < last))
                .child(
                    switch(("part", at), shown, part.label(), ui)
                        .seen(&format!("part-{at}"))
                        .on_click(move |_, _, cx| change_settings(|s| s.sidebar.hide(part, shown), cx)),
                )
        });
        div().flex().flex_col().children(rows.collect::<Vec<_>>()).into_any_element()
    }

    /// Everything elsewhere, in its groups, to show, hide or turn off each
    fn fleet(&self, ui: &Rc<Ui>, cx: &mut Context<Self>) -> Vec<AnyElement> {
        #[derive(Clone, Copy, PartialEq)]
        enum Way {
            Shown,
            Hidden,
            Off,
        }
        let y = yonder(cx);
        let all = y.far();
        if all.is_empty() {
            return Vec::new();
        }
        let servers = &y.settings.servers;
        let mut rows = vec![
            title("All of them", ui),
            note(
                "What is hidden stays out of the sidebar, but can be opened. Yonder doesn't connect to what is turned off. In the sidebar, servers can be dragged into groups.",
                ui,
            ),
            div()
                .flex()
                .gap_2()
                .py_2()
                .child(
                    button("show-overview", "See what they do", Look::Plain, ui)
                        .on_click(|_, window, cx| window.dispatch_action(Box::new(crate::commands::Overview), cx)),
                )
                .child(
                    button("new-group", "New group…", Look::Plain, ui)
                        .on_click(|_, window, cx| crate::servers::new_group(None, window, cx)),
                )
                .into_any_element(),
        ];
        for (at, far) in all.into_iter().enumerate() {
            let source = far.place.source.clone();
            let now = match (servers.is_off(&source), servers.is_hidden(&source)) {
                (true, _) => Way::Off,
                (_, true) => Way::Hidden,
                _ => Way::Shown,
            };
            let what = source.clone();
            let way = segments(
                "ways",
                now,
                &[(Way::Shown, "Shown"), (Way::Hidden, "Hidden"), (Way::Off, "Off")],
                ui,
                move |way, _, cx| {
                    change_settings(
                        |s| {
                            s.servers.hide(&what, way == Way::Hidden);
                            s.servers.turn_off(&what, way == Way::Off);
                        },
                        cx,
                    )
                },
            );
            // Each has buttons of the same names, so each gets a name of its own.
            let way = div().id(("way", at)).seen(&format!("way-{}", source.label())).child(way);
            let group = servers.group_of(&source).map(str::to_string);
            let what = source.clone();
            let group = button(("group", at), group.unwrap_or_else(|| "No group".into()), Look::Plain, ui).on_click(
                move |e, window, cx| {
                    let items = crate::servers::groups_for(&what, cx);
                    crate::menu::open(e.position(), items, window, cx)
                },
            );
            let about = Some(far.about).filter(|a| *a != source.label()).unwrap_or_default();
            rows.push(line(&source.label(), &about, div().flex().items_center().gap_2().child(group).child(way), ui));
        }
        rows
    }

    // ---- Files and servers

    fn files(&self, ui: &Rc<Ui>, _: &mut Context<Self>, s: &Settings) -> Vec<AnyElement> {
        let f = &s.files;
        let amounts = [(2_000, "2,000"), (10_000, "10,000"), (50_000, "50,000"), (200_000, "200,000")];
        let large =
            segments("large", f.large_items, &amounts, ui, |v, _, cx| change_settings(|s| s.files.large_items = v, cx));
        let mut rows = vec![
            line(
                "Show hidden files",
                "Files whose names start with a dot.",
                on_off("hidden", f.show_hidden, |s, v| s.files.show_hidden = v, ui),
                ui,
            ),
            line(
                "Folders first",
                "",
                on_off("folders-first", f.folders_first, |s, v| s.files.folders_first = v, ui),
                ui,
            ),
            line(
                "Dates as time passed",
                "“5 min ago” instead of the full date.",
                on_off("relative", f.relative_dates, |s, v| s.files.relative_dates = v, ui),
                ui,
            ),
            line(
                "Small pictures in the grid",
                "",
                on_off("thumbnails", f.thumbnails, |s, v| s.files.thumbnails = v, ui),
                ui,
            ),
            line(
                "Show what Git says",
                "In projects, what is new and changed, and which branch it is. Needs Git, here or on the server.",
                on_off("git", f.git, |s, v| s.files.git = v, ui),
                ui,
            ),
            line(
                "Ask before using the trash",
                "Deleting for good always asks.",
                on_off("confirm", f.confirm_trash, |s, v| s.files.confirm_trash = v, ui),
                ui,
            ),
            line(
                "Ask before copying very much",
                "So that a slip of the finger doesn't copy a hundred thousand files. Counts for duplicating, pasting and dropping.",
                on_off("ask-large", f.ask_before_large, |s, v| s.files.ask_before_large = v, ui),
                ui,
            ),
            line(
                "Very much is more items than",
                &format!(
                    "Or more than {} GB, unless a copy takes no room, as on one and the same Mac disk.",
                    f.large_gb
                ),
                large,
                ui,
            ),
            line(
                "Open the last tabs at the start",
                "",
                on_off("reopen", f.reopen_tabs, |s, v| s.files.reopen_tabs = v, ui),
                ui,
            ),
            title("Apps", ui),
            line(
                "Edit in Yonder",
                "Texts, pictures and films. Otherwise in the app below.",
                on_off("edit-here", s.apps.edit_here, |s, v| s.apps.edit_here = v, ui),
                ui,
            ),
            line(
                "Editor",
                "For “Edit in another program”. An app's name, or the path to a program.",
                field(ui, false).w(ui.px(220.)).child(self.editor.clone()),
                ui,
            ),
            line("Terminal", "", field(ui, false).w(ui.px(220.)).child(self.terminal.clone()), ui),
        ];
        if let Some(access) = crate::welcome::has_access() {
            let about = if access {
                "Yonder may see all files."
            } else {
                "macOS asks for some folders separately, and hides others."
            };
            rows.extend([
                title("Access", ui),
                line(
                    "All files on this Mac",
                    about,
                    button("access", if access { "Show" } else { "Allow…" }, Look::Plain, ui)
                        .on_click(|_, window, cx| crate::welcome::open(window, cx)),
                    ui,
                ),
            ]);
        }
        rows
    }

    // ---- Index

    fn add_folder(&self, take: fn(String, &mut App), cx: &mut Context<Self>) {
        let options =
            PathPromptOptions { files: false, directories: true, multiple: true, prompt: Some("Choose".into()) };
        let chosen = cx.prompt_for_paths(options);
        cx.spawn(async move |_, cx| {
            let Ok(Ok(Some(paths))) = chosen.await else { return };
            cx.update(|cx| paths.iter().for_each(|p| take(indexing::written(p), cx)));
        })
        .detach();
    }

    /// How far the index is, and what is in it
    fn progress(&self, ui: &Rc<Ui>, cx: &mut Context<Self>) -> Option<AnyElement> {
        let y = yonder(cx);
        let status = y.index.as_ref()?.status();
        let first = status.full == 0;
        let clock = text::Clock::default();
        let state = match status.doing {
            Doing::Starting => "Starting…".into(),
            Doing::Reading if first => format!("Reading for the first time, {:.0} %", status.part * 100.),
            Doing::Reading => format!("Reading everything again, {:.0} %", status.part * 100.),
            Doing::Resting => "Up to date".into(),
            Doing::Paused => "Paused".into(),
        };
        let when = match status.doing {
            Doing::Reading => y.short(&yonder_core::Location::local(&status.now)),
            Doing::Paused => "Changes are taken in once it goes on.".into(),
            _ if first => String::new(),
            _ => {
                let took = match status.took.as_secs() {
                    0 => "less than a second".into(),
                    s @ 1..60 => format!("{s} s"),
                    s => format!("{} min {} s", s / 60, s % 60),
                };
                format!("Everything was read {}, in {took}.", clock.relative(status.full).to_lowercase())
            }
        };
        let paused = status.doing == Doing::Paused;
        let pause = button("index-pause", if paused { "Go on" } else { "Pause" }, Look::Plain, ui)
            .seen("index-pause")
            .on_click(move |_, _, cx| {
                if let Some(index) = &yonder(cx).index {
                    index.pause(!paused);
                }
            });
        let again = button("index-again", "Read again", Look::Plain, ui).on_click(|_, _, cx| {
            if let Some(index) = &yonder(cx).index {
                index.again();
            }
        });
        let sum = status.sum;
        let what = format!(
            "{} in {}, {}",
            text::files(sum.files as usize),
            text::folders(sum.dirs as usize),
            text::size(sum.bytes)
        );
        let cost =
            format!("Takes {} of memory, {} on the disk", text::size(status.memory as u64), text::size(status.on_disk));
        let small = |text: String| div().min_w_0().truncate().text_size(ui.small()).text_color(ui.muted).child(text);
        let block = div()
            .flex()
            .flex_col()
            .gap_2()
            .my_3()
            .p_3()
            .rounded(ui.radius)
            .bg(ui.muted.opacity(0.08))
            .seen("index-progress")
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().flex_1().min_w_0().child(state).child(small(when)))
                    .when(status.doing != Doing::Starting, |d| d.child(pause))
                    .when(status.doing == Doing::Resting, |d| d.child(again)),
            )
            .when(status.doing == Doing::Reading || paused && status.part < 1. && first, |d| {
                d.child(crate::widgets::bar(Some(status.part), ui.accent, ui, "index-bar"))
            })
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .justify_between()
                    .gap_x_4()
                    .child(small(what))
                    .when(!first, |d| d.child(small(cost))),
            );
        Some(block.into_any_element())
    }

    fn index(&self, ui: &Rc<Ui>, cx: &mut Context<Self>, s: &Settings) -> Vec<AnyElement> {
        let i = &s.index;
        let mut rows = vec![line(
            "Keep an index of my folders",
            "Yonder reads the folders below once, after everything else that wants the disk, and then only what changes. So folder sizes are there at once, and files are found without searching the disk. All of it stays on this computer.",
            on_off("index", i.enabled, |s, v| s.index.enabled = v, ui).seen("index-switch"),
            ui,
        )];
        rows.extend(self.progress(ui, cx));
        let (name, about) = if i.enabled {
            (
                "Work out all other folder sizes",
                "For folders that aren't in the index, whenever you open what they are in. This costs some work each time.",
            )
        } else {
            (
                "Work out folder sizes",
                "Reads everything below each folder you open on this computer, so it costs some work each time.",
            )
        };
        rows.push(line(name, about, on_off("sizes", s.files.folder_sizes, |s, v| s.files.folder_sizes = v, ui), ui));
        if !i.enabled {
            return rows;
        }
        if crate::welcome::has_access() == Some(false) {
            rows.push(line(
                "Some folders are left out",
                "macOS keeps Desktop, Documents, Library and a few others from Yonder, or asks about each. Allow access to all files to have them in the index too.",
                button("index-access", "Allow…", Look::Plain, ui)
                    .on_click(|_, window, cx| crate::welcome::open(window, cx)),
                ui,
            ));
        }

        rows.push(title("Folders in the index", ui));
        for (at, folder) in i.folders.iter().enumerate() {
            let path = yonder_core::index::whole_path(&folder.to_string_lossy());
            let sum = yonder(cx).index.as_ref().and_then(|x| x.sum(&path));
            let about =
                sum.map_or(String::new(), |s| format!("{}, {}", text::files(s.files as usize), text::size(s.bytes)));
            let folder = folder.clone();
            let end = button(("index-folder", at), "Remove", Look::Plain, ui)
                .on_click(move |_, _, cx| change_settings(|s| s.index.folders.retain(|f| *f != folder), cx));
            rows.push(line(&i.folders[at].display().to_string(), &about, end, ui));
        }
        let add = |text: String, cx: &mut App| {
            change_settings(
                |s| {
                    if !s.index.folders.contains(&PathBuf::from(&text)) {
                        s.index.folders.push(text.into());
                    }
                },
                cx,
            )
        };
        let none = if i.folders.is_empty() { "None yet." } else { "" };
        let more = button("index-add", "Add a folder…", Look::Plain, ui)
            .on_click(cx.listener(move |this, _, _, cx| this.add_folder(add, cx)));
        rows.push(line(none, "", more, ui));

        rows.push(title("Exceptions", ui));
        rows.push(note(
            "A name counts wherever it occurs, and can have * and ? in it. A path counts for that one folder. “Only its size”: what is in it isn't found by name. “Not at all”: it isn't read, so the folders around it have no size either.",
            ui,
        ));
        let all = i.leave_out.iter().map(|t| (t, true)).chain(i.only_sizes.iter().map(|t| (t, false)));
        for (at, (text, out)) in all.enumerate() {
            let (picked, gone) = (text.clone(), text.clone());
            let choice = segments("index-how", out, &[(false, "Only its size"), (true, "Not at all")], ui, {
                move |out, _, cx| indexing::except(&picked, Some(out), cx)
            });
            let remove = tool(("index-back", at), Icon::close, false, ui)
                .aria_label(format!("Remove {gone}"))
                .on_click(move |_, _, cx| indexing::except(&gone, None, cx));
            let end = div().id(("exception", at)).flex().items_center().gap_2().child(choice).child(remove);
            rows.push(line(text, "", end, ui));
        }
        let choose = button("index-except", "Choose a folder…", Look::Plain, ui).on_click(
            cx.listener(|this, _, _, cx| this.add_folder(|text, cx| indexing::except(&text, Some(true), cx), cx)),
        );
        let write = field(ui, false).w(ui.px(200.)).seen("index-exception").child(self.exception.clone());
        rows.push(line("Add another", "", div().flex().items_center().gap_2().child(write).child(choose), ui));

        let refused = yonder(cx).index.as_ref().map_or(Vec::new(), |x| x.status().refused);
        if !refused.is_empty() {
            let y = yonder(cx);
            let some: Vec<_> = refused.iter().take(6).map(|r| y.short(&yonder_core::Location::local(r))).collect();
            let more = refused.len().saturating_sub(some.len());
            let more = if more > 0 { format!(" and {more} more") } else { String::new() };
            rows.push(title("Yonder may not read", ui));
            rows.push(note(&format!("{}{more}. They are missing in the sizes.", some.join(", ")), ui));
        }
        rows
    }

    fn servers(&self, ui: &Rc<Ui>, cx: &mut Context<Self>, s: &Settings) -> Vec<AnyElement> {
        let mut rows = vec![line(
            "Show SSH servers",
            "Reads the names in your SSH configuration and lists them in the sidebar. Nothing connects until you open one.",
            on_off("ssh", s.ssh.enabled, |s, v| s.ssh.enabled = v, ui),
            ui,
        )];
        if s.ssh.enabled {
            let hosts = yonder(cx).hosts.len();
            let file = yonder(cx).short(&yonder_core::Location::local(ssh_config(s)));
            let found = match hosts {
                0 => format!("No servers found in {file}"),
                1 => format!("1 server found in {file}"),
                n => format!("{n} servers found in {file}"),
            };
            let every = slider("refresh", s.ssh.refresh_seconds as f32, 0.0..=60., 5., ui, |v, _, cx| {
                change_settings(|s| s.ssh.refresh_seconds = v as u32, cx)
            });
            let shown =
                if s.ssh.refresh_seconds == 0 { "never".into() } else { format!("{} s", s.ssh.refresh_seconds) };
            rows.extend([
                note(&found, ui),
                line("Configuration", "", field(ui, false).w(ui.px(260.)).child(self.ssh_config.clone()), ui),
                line(
                    "One connection for everything",
                    "Copying uses the connection that is already open, so you sign in once.",
                    on_off("reuse", s.ssh.reuse, |s, v| s.ssh.reuse = v, ui),
                    ui,
                ),
                line(
                    "Look for changes",
                    "Servers don't tell when a folder changes, so Yonder looks again now and then.",
                    valued(every, shown, ui),
                    ui,
                ),
            ]);
        }
        rows.push(title("Containers", ui));
        rows.push(line(
            "Show Docker containers",
            "Lists the containers that are running in the sidebar, to open them like folders. Works with Podman too.",
            on_off("docker", s.docker.enabled, |s, v| s.docker.enabled = v, ui),
            ui,
        ));
        if let (true, Err(why)) = (s.docker.enabled, &yonder(cx).containers) {
            rows.push(note(why, ui));
        }
        rows.push(title("S3 and R2 storage", ui));
        for (at, storage) in s.storage.iter().enumerate() {
            let name = storage.name.clone();
            let key = match &storage.profile {
                Some(profile) => format!("Key from the profile {profile}"),
                None => "Key kept by the system".into(),
            };
            let host = storage.endpoint.clone().unwrap_or_else(|| "Amazon S3".into());
            let remove = button(("forget-storage", at), "Remove", Look::Plain, ui)
                .on_click(move |_, _, cx| crate::accounts::remove(&name, cx));
            rows.push(line(&storage.name, &format!("{host}. {key}."), remove, ui));
        }
        rows.push(line(
            if s.storage.is_empty() { "None yet" } else { "Another one" },
            "",
            button("add-storage", "Add a storage…", Look::Plain, ui)
                .on_click(|_, window, cx| crate::accounts::NewStorage::open(window, cx)),
            ui,
        ));
        rows.extend(self.fleet(ui, cx));
        rows.push(title("Read-only", ui));
        rows.push(note(
            "On these, Yonder changes nothing: no copying to them, no renaming, no deleting, and none of your own commands. Right-click a server in the sidebar to add or remove it.",
            ui,
        ));
        for (at, place) in s.read_only.iter().enumerate() {
            let source = place.source.clone();
            let end = button(("allow-again", at), "Allow changes", Look::Plain, ui)
                .on_click(move |_, _, cx| crate::sidebar::set_read_only(&source, false, cx));
            rows.push(line(&place.source.label(), place.source.kind(), end, ui));
        }
        rows.extend([
            title("How it works", ui),
            note("Yonder uses the ssh program of your system. So your keys, agents, jump hosts and known hosts work as they do in a terminal, and Yonder never sees your keys.", ui),
            note("Administrator mode runs the server's own file service with sudo. Yonder asks for the password when the server does, passes it on, and doesn't keep it.", ui),
        ]);
        rows
    }

    // ---- Shortcuts

    fn sharing(&self, ui: &Rc<Ui>, cx: &mut Context<Self>, s: &Settings) -> Vec<AnyElement> {
        let mut rows = vec![line(
            "Send files to friends",
            "Straight from one Yonder to the other, encrypted. Before this is on, Yonder neither listens nor looks for anyone.",
            on_off("sharing", s.sharing.enabled, |s, v| s.sharing.enabled = v, ui),
            ui,
        )];
        if !s.sharing.enabled {
            return rows;
        }
        let wide = |input: &Entity<Input>| field(ui, false).w(ui.px(260.)).child(input.clone());
        let phase = yonder(cx).sharing.read(cx);
        let state = match (phase.share().map(|s| s.server()), &phase.phase) {
            (_, crate::sharing::Phase::Failed(why)) => format!("Sharing can't start: {why}"),
            (None, _) => "Starting…".into(),
            (Some(Server::Without), _) => "Without one, you reach friends on the same network.".into(),
            (Some(Server::Trying), _) => "It isn't reached yet.".into(),
            (Some(Server::Reached), _) => "It is reached.".into(),
            (Some(Server::Failed(why)), _) => format!("It isn't reached: {why}"),
        };
        let kind = match s.sharing.relay.as_deref() {
            Some(FOR_ALL) => Relay::Shared,
            Some(_) => Relay::Own,
            None if self.own_relay => Relay::Own,
            None => Relay::None,
        };
        let state = if kind == Relay::Own && s.sharing.relay.is_none() { "It needs an address.".into() } else { state };
        let this = cx.entity();
        let which = segments(
            "relay-kind",
            kind,
            &[(Relay::None, "None"), (Relay::Shared, "Yonder's"), (Relay::Own, "My own")],
            ui,
            move |kind, _, cx| {
                let typed = this.update(cx, |this, cx| {
                    this.own_relay = kind == Relay::Own;
                    cx.notify();
                    this.relay.read(cx).text().trim().to_string()
                });
                let server = match kind {
                    Relay::None => None,
                    Relay::Shared => Some(FOR_ALL.to_string()),
                    Relay::Own => Some(typed).filter(|t| !t.is_empty()),
                };
                crate::sharing::use_server(server, cx);
            },
        );
        let friends = button("show-friends", "Show friends", Look::Plain, ui)
            .on_click(|_, window, cx| window.dispatch_action(Box::new(crate::commands::Friends), cx));
        rows.extend([
            line("Friends and people nearby", "", friends, ui),
            line("Received files go to", "Nothing that is there is ever replaced.", wide(&self.received), ui),
            title("Friends in other networks", ui),
            note("Two computers behind routers need someone who introduces them: a relay server. Yonder uses none before you choose one. Your friends use the same one, and learn of it through your invitation.", ui),
            line("Relay server", &state, which, ui),
        ]);
        match kind {
            Relay::None => {}
            Relay::Shared => rows.push(note(
                "Yonder's author runs it for everybody, on a small machine and without any promise. It sees your network address, the random number you are known by, when you are there, and to whom you send how much. It can't see names of files or what is in them. Most files go directly from you to your friend. What has to go over the server is limited to 2 MB/s for each person.",
                ui,
            )),
            Relay::Own => rows.extend([
                line("Its address", "", wide(&self.relay), ui),
                line("Its password", "Kept in a file that only you can read. Your invitations hold it as well.", wide(&self.relay_word), ui),
                line("Its certificate", "Only if it isn't from one of the companies that everybody trusts.", wide(&self.certificate), ui),
                line(
                    "Don't have one yet?",
                    "Yonder brings the program along, and can set it up on a server of yours with Linux.",
                    div()
                        .flex()
                        .gap_2()
                        .child(button("relay-guide", "By hand", Look::Plain, ui).on_click(|_, window, cx| {
                            window.dispatch_action(Box::new(crate::commands::OpenPage(crate::relay::GUIDE.into())), cx)
                        }))
                        .child(
                            button("relay-set-up", "Set one up…", Look::Plain, ui)
                                .seen("relay-set-up")
                                .on_click(|_, window, cx| crate::relay::SetUp::open(window, cx)),
                        ),
                    ui,
                ),
            ]),
        }
        rows.extend([
            title("How it works", ui),
            note("Whoever knows an address and a key can see that this Yonder is there. Only friends can offer files, and only what you accept is written. A relay server sees who is there and how much is sent, but not what.", ui),
        ]);
        rows
    }

    fn record(&mut self, name: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        let this = cx.weak_entity();
        let heard = cx.intercept_keystrokes(move |event, _, cx| {
            let key = event.keystroke.clone();
            // Only a modifier so far
            if ["shift", "control", "alt", "platform", "function", ""].contains(&key.key.as_str()) {
                return;
            }
            cx.stop_propagation();
            let this = this.clone();
            cx.defer(move |cx| {
                let _ = this.update(cx, |this, cx| {
                    this.recording = None;
                    cx.notify();
                });
                if key.key != "escape" {
                    let text = key.unparse(cx.platform_info().os);
                    change_settings(
                        |s| {
                            s.keys.retain(|_, n| n != name);
                            s.keys.insert(text, name.into());
                        },
                        cx,
                    );
                }
            });
        });
        self.recording = Some((name, heard));
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn keys(&self, ui: &Rc<Ui>, cx: &mut Context<Self>, s: &Settings) -> Vec<AnyElement> {
        let wanted = self.find_key.read(cx).text().trim().to_lowercase();
        let mut rows = vec![
            line(
                "Keys as in Vim",
                "h j k l to move, gg and G, yy, dd and p to copy, cut and paste. Typing a name to jump to it is off then.",
                on_off("vim", s.vim_keys, |s, v| s.vim_keys = v, ui),
                ui,
            ),
            div()
                .flex()
                .gap_2()
                .py_3()
                .child(
                    field(ui, false)
                        .w(ui.px(260.))
                        .child(icon(Icon::search, ui.px(14.), ui.muted))
                        .child(self.find_key.clone()),
                )
                .child(
                    button("keys-file", "Edit settings.json", Look::Plain, ui)
                        .on_click(|_, _, cx| crate::system::open_settings_file(SETTINGS, cx)),
                )
                .into_any_element(),
        ];
        let mut group = "";
        for command in COMMANDS {
            let own: Vec<&String> = s.keys.iter().filter(|(_, n)| *n == command.name).map(|(k, _)| k).collect();
            let usual = command.keys().iter().map(|k| k.to_string());
            let keys: Vec<String> =
                own.iter().map(|k| k.to_string()).chain(usual).map(|k| pretty_keys(&k, cx)).collect();
            let about = format!("{} {} {}", command.title, command.group, keys.join(" ")).to_lowercase();
            if !wanted.is_empty() && !wanted.split_whitespace().all(|w| about.contains(w)) {
                continue;
            }
            let now = if command.group.is_empty() { "Moving about" } else { command.group };
            if now != group {
                group = now;
                rows.push(title(now, ui));
            }
            let name = command.name;
            let recording = self.recording.as_ref().is_some_and(|(n, _)| *n == name);
            let shown = if recording { "Press the new keys, or esc".to_string() } else { keys.join("   ") };
            let changed = !own.is_empty();
            rows.push(
                div()
                    .id(name)
                    .group("key")
                    .flex()
                    .items_center()
                    .gap_2()
                    .h(ui.px(30.))
                    .border_b_1()
                    .border_color(ui.border.opacity(0.6))
                    .child(div().flex_1().child(command.title))
                    .child(div().text_color(if recording { ui.accent } else { ui.muted }).child(shown))
                    .child(
                        tool(("record", rows.len()), Icon::pencil, recording, ui)
                            .size(ui.px(22.))
                            .aria_label("Change these keys")
                            .tooltip(tip("Change these keys"))
                            .on_click(cx.listener(move |this, _, window, cx| this.record(name, window, cx))),
                    )
                    .child(
                        tool(("usual", rows.len()), Icon::undo, false, ui)
                            .size(ui.px(22.))
                            .aria_label("Back to the usual keys")
                            .when(!changed, |d| d.invisible())
                            .tooltip(tip("Back to the usual keys"))
                            .on_click(move |_, _, cx| change_settings(|s| s.keys.retain(|_, n| n != name), cx)),
                    )
                    .into_any_element(),
            );
        }
        rows
    }

    // ---- Storage

    // ---- The person's own commands

    pub fn edit_own(&mut self, at: Option<usize>, window: &mut Window, cx: &mut Context<Self>) {
        let old = at.and_then(|at| yonder(cx).settings.commands.get(at).cloned()).unwrap_or_default();
        let mut input = |label: &'static str, hint: &'static str, value: String, cx: &mut Context<Self>| {
            let input = cx.new(|cx| Input::new(label, hint, window, cx));
            input.update(cx, |i, cx| {
                i.set_text(value, cx);
                i.select(0..0, cx);
            });
            input
        };
        let form = OwnForm {
            at,
            name: input("Name", "Make smaller pictures", old.name, cx),
            run: input("Command", "for f in \"$@\"; do …; done", old.run, cx),
            keys: input("Keys", "cmd-alt-1", old.keys.unwrap_or_default(), cx),
            show: old.show,
        };
        window.focus(&form.name.focus_handle(cx), cx);
        self.own = Some(form);
        cx.notify();
    }

    fn save_own(&mut self, cx: &mut Context<Self>) {
        let Some(form) = &self.own else { return };
        let text = |input: &Entity<Input>| input.read(cx).text().trim().to_string();
        let command = OwnCommand {
            name: text(&form.name),
            run: text(&form.run),
            keys: Some(text(&form.keys)).filter(|k| !k.is_empty()),
            show: form.show,
        };
        if command.name.is_empty() || command.run.is_empty() {
            return toast(Tone::Plain, "It needs a name and a command", None, cx);
        }
        if let Some(keys) = command.keys.as_ref()
            && !is_shortcut(keys, cx)
        {
            return toast(Tone::Bad, format!("“{keys}” isn't a shortcut. Write it like cmd-alt-1."), None, cx);
        }
        let at = form.at;
        change_settings(
            |s| match at.and_then(|at| s.commands.get_mut(at)) {
                Some(old) => *old = command,
                None => s.commands.push(command),
            },
            cx,
        );
        self.own = None;
        cx.notify();
    }

    fn commands(&self, ui: &Rc<Ui>, cx: &mut Context<Self>, s: &Settings) -> Vec<AnyElement> {
        let mut rows = vec![note(
            "A line for the shell that runs on the files you selected, here or on their server. \"$@\" stands for the files, and it starts in their folder. Your commands are in the menu of a right click and in the command list.",
            ui,
        )];
        for (at, command) in s.commands.iter().enumerate() {
            let keys = command
                .keys
                .as_ref()
                .map(|k| div().text_size(ui.small()).text_color(ui.muted).child(pretty_keys(k, cx)));
            rows.push(line(
                &command.name,
                &command.run,
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .children(keys)
                    .child(
                        button(("edit-own", at), "Change", Look::Plain, ui)
                            .on_click(cx.listener(move |this, _, window, cx| this.edit_own(Some(at), window, cx))),
                    )
                    .child(
                        tool(("remove-own", at), Icon::trash, false, ui)
                            .aria_label("Remove")
                            .tooltip(tip("Remove"))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.own = None;
                                change_settings(
                                    |s| {
                                        if at < s.commands.len() {
                                            s.commands.remove(at);
                                        }
                                    },
                                    cx,
                                );
                            })),
                    ),
                ui,
            ));
        }
        let Some(form) = &self.own else {
            rows.push(
                div()
                    .pt_3()
                    .flex()
                    .child(
                        button("add-own", "Add a command", Look::Main, ui)
                            .on_click(cx.listener(|this, _, window, cx| this.edit_own(None, window, cx))),
                    )
                    .into_any_element(),
            );
            return rows;
        };
        let wide = |input: &Entity<Input>| field(ui, false).w(ui.px(380.)).child(input.clone());
        let show = form.show;
        rows.extend([
            title(if form.at.is_some() { "Change this command" } else { "A new command" }, ui),
            line("Name", "", wide(&form.name), ui),
            line("Command", "", wide(&form.run).font_family(ui.mono.clone()), ui),
            line(
                "Keys",
                "Not needed. Written like cmd-alt-1.",
                field(ui, false).w(ui.px(160.)).child(form.keys.clone()),
                ui,
            ),
            line(
                "Show what it writes",
                "In a window that follows along, with a way to stop it.",
                switch("own-show", show, "Show what it writes", ui).on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(form) = &mut this.own {
                        form.show = !show;
                    }
                    cx.notify();
                })),
                ui,
            ),
            div()
                .pt_3()
                .flex()
                .gap_2()
                .child(button("cancel-own", "Cancel", Look::Plain, ui).on_click(cx.listener(|this, _, _, cx| {
                    this.own = None;
                    cx.notify();
                })))
                .child(
                    button("save-own", "Save", Look::Main, ui)
                        .on_click(cx.listener(|this, _, _, cx| this.save_own(cx))),
                )
                .into_any_element(),
        ]);
        rows
    }

    // ---- Storage

    fn measure(&mut self, cx: &mut Context<Self>) {
        self.stop.store(true, Relaxed);
        self.stop = Arc::new(AtomicBool::new(false));
        self.others = cache::known().into_iter().map(|known| Measured { known, size: None, emptying: false }).collect();
        let paths: Vec<PathBuf> = self.others.iter().map(|m| m.known.path.clone()).collect();
        let stop = self.stop.clone();
        let (tx, mut rx) = futures::channel::mpsc::unbounded();
        off(move || {
            for path in paths {
                let size = walk::measure(&yonder_core::local::Local, &path, &stop, &Default::default());
                if stop.load(Relaxed) || tx.unbounded_send((path, size.bytes)).is_err() {
                    break;
                }
            }
        })
        .detach();
        cx.spawn(async move |this, cx| {
            use futures::StreamExt;
            while let Some((path, size)) = rx.next().await {
                let kept = this.update(cx, |this, cx| {
                    if let Some(m) = this.others.iter_mut().find(|m| m.known.path == path) {
                        m.size = Some(size);
                    }
                    cx.notify();
                });
                if kept.is_err() {
                    return;
                }
            }
        })
        .detach();
        self.measure_own(cx);
    }

    fn measure_own(&mut self, cx: &mut Context<Self>) {
        let own = off(|| [thumbs::shelf().used(), crate::system::server_files().used()]);
        cx.spawn(async move |this, cx| {
            let disk = own.await;
            let _ = this.update(cx, |this, cx| {
                this.disk = disk;
                cx.notify();
            });
        })
        .detach();
    }

    fn clear_shelf(&mut self, shelf: Shelf, keep: Vec<PathBuf>, cx: &mut Context<Self>) {
        let work = off(move || shelf.clear(&keep));
        cx.spawn(async move |this, cx| {
            let freed = work.await;
            let _ = this.update(cx, |this, cx| {
                toast(Tone::Good, format!("Freed {}", text::size(freed)), None, cx);
                this.measure_own(cx);
            });
        })
        .detach();
    }

    fn empty(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let Some(m) = self.others.iter_mut().find(|m| m.known.path == path) else { return };
        m.emptying = true;
        let (known, before) =
            (Known { name: m.known.name.clone(), path: path.clone(), note: m.known.note }, m.size.unwrap_or(0));
        let name = known.name.clone();
        let work = off(move || {
            let problems = cache::empty(&known, &Default::default());
            let left =
                walk::measure(&yonder_core::local::Local, &known.path, &AtomicBool::new(false), &Default::default());
            (problems, left.bytes)
        });
        cx.spawn(async move |this, cx| {
            let (problems, left) = work.await;
            let _ = this.update(cx, |this, cx| {
                if let Some(m) = this.others.iter_mut().find(|m| m.known.path == path) {
                    m.emptying = false;
                    m.size = Some(left);
                }
                let freed = text::size(before.saturating_sub(left));
                match problems {
                    Err(e) => toast(Tone::Bad, format!("{name}: {}", plain(&e)), None, cx),
                    Ok(p) if p.is_empty() => toast(Tone::Good, format!("Emptied {name}, {freed} freed"), None, cx),
                    Ok(p) => toast(
                        Tone::Plain,
                        format!("{name}: {freed} freed, and {} in use or protected", text::items(p.len())),
                        None,
                        cx,
                    ),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn storage(&self, ui: &Rc<Ui>, cx: &mut Context<Self>, s: &Settings) -> Vec<AnyElement> {
        let y = yonder(cx);
        let ((bytes, folders), hits, misses) = (y.folders.used(), y.folders.hits, y.folders.misses);
        let asked = hits + misses;
        let rate = if asked > 0 {
            format!(", {} of {} visits came from it", text::count(hits as usize), text::count(asked as usize))
        } else {
            String::new()
        };
        let editing = y.edits.dirs();
        let (count, memory) = thumbs::used(cx);
        let [(thumb_bytes, thumb_files), (server_bytes, server_files)] = self.disk;
        let limit = |id: &'static str, value: u32, most: f32, step: f32, set: fn(&mut Settings, u32)| {
            let slide = slider(id, value as f32, step..=most, step, ui, move |v, _, cx| {
                change_settings(|s| set(s, v as u32), cx)
            });
            valued(slide, text::size(value as u64 * 1_000_000), ui)
        };
        let own = |name: &'static str, about: String, used: u64, most: u32, clear: Stateful<Div>, limit: Div| {
            let part = (used as f32 / (most as f32 * 1e6)).clamp(0.0, 1.0);
            div()
                .flex()
                .flex_col()
                .gap_2()
                .py_3()
                .border_b_1()
                .border_color(ui.border.opacity(0.6))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_3()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(name)
                                .child(div().text_size(ui.small()).text_color(ui.muted).child(about)),
                        )
                        .child(div().child(text::size(used)))
                        .child(clear),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_4()
                        .child(div().flex_1().child(crate::widgets::bar(Some(part), ui.accent, ui, name)))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(div().text_color(ui.muted).child("Limit"))
                                .child(limit),
                        ),
                )
                .into_any_element()
        };
        let mut rows = vec![
            title("Yonder's own", ui),
            note(
                "Everything here is made again when it's needed. Old things go by themselves when a limit is reached.",
                ui,
            ),
            own(
                "Folder contents, in memory",
                format!("{} folders{rate}", text::count(folders)),
                bytes as u64,
                s.cache.folders_mb,
                button("clear-folders", "Empty", Look::Plain, ui).on_click(cx.listener(|_, _, _, cx| {
                    cx.global_mut::<Yonder>().folders.clear();
                    cx.notify();
                })),
                limit("limit-folders", s.cache.folders_mb, 512., 16., |s, v| s.cache.folders_mb = v),
            ),
            own(
                "Small pictures",
                format!(
                    "{} on disk, and {} in memory with {}",
                    text::items(thumb_files),
                    text::items(count),
                    text::size(memory as u64)
                ),
                thumb_bytes,
                s.cache.thumbnails_mb,
                button("clear-thumbs", "Empty", Look::Plain, ui).on_click(cx.listener(|this, _, _, cx| {
                    thumbs::clear(cx);
                    this.clear_shelf(thumbs::shelf(), Vec::new(), cx);
                })),
                limit("limit-thumbs", s.cache.thumbnails_mb, 2048., 64., |s, v| s.cache.thumbnails_mb = v),
            ),
            own(
                "Copies of server files",
                format!("{}. Those you are working on ({}) are kept.", text::items(server_files), editing.len()),
                server_bytes,
                s.cache.server_files_mb,
                button("clear-server", "Empty", Look::Plain, ui).on_click(cx.listener(move |this, _, _, cx| {
                    let keep = yonder(cx).edits.dirs();
                    this.clear_shelf(crate::system::server_files(), keep, cx);
                })),
                limit("limit-server", s.cache.server_files_mb, 10_240., 256., |s, v| s.cache.server_files_mb = v),
            ),
            line(
                "Keep copies of server files",
                "",
                valued(
                    slider("days", s.cache.server_files_days as f32, 1.0..=60., 1., ui, |v, _, cx| {
                        change_settings(|s| s.cache.server_files_days = v as u32, cx)
                    }),
                    if s.cache.server_files_days == 1 {
                        "1 day".into()
                    } else {
                        format!("{} days", s.cache.server_files_days)
                    },
                    ui,
                ),
                ui,
            ),
            title("Other programs' caches on this computer", ui),
            note("Their programs make them again, which takes time or a download. Emptying one always asks first.", ui),
        ];
        let mut others: Vec<&Measured> = self.others.iter().filter(|m| m.size != Some(0)).collect();
        others.sort_by_key(|m| std::cmp::Reverse(m.size));
        let largest = others.iter().filter_map(|m| m.size).max().unwrap_or(1).max(1);
        let total: u64 = others.iter().filter_map(|m| m.size).sum();
        let waiting = others.iter().any(|m| m.size.is_none());
        if others.is_empty() {
            rows.push(note("None found.", ui));
        }
        for (at, m) in others.into_iter().enumerate() {
            let path = m.known.path.clone();
            let (name, size, about) = (m.known.name.clone(), m.size, m.known.note);
            let shown = match size {
                Some(size) => text::size(size),
                None => "…".into(),
            };
            let part = size.unwrap_or(0) as f32 / largest as f32;
            let ask = cx.listener(move |_, _, window, cx| {
                let (this, path, name) = (cx.weak_entity(), path.clone(), name.clone());
                let text = format!(
                    "{about} This deletes what is in {}, {}.",
                    path.display(),
                    size.map(text::size).unwrap_or_default()
                );
                let Some(shell) = Shell::of(window) else { return };
                window.defer(cx, move |window, cx| {
                    let yes = move |_: &mut Window, cx: &mut App| _ = this.update(cx, |this, cx| this.empty(path, cx));
                    let dialog = cx
                        .new(|cx| Dialog::confirm(format!("Empty the cache of {name}?"), text, "Empty", true, yes, cx));
                    shell.update(cx, |shell, cx| shell.show(dialog, window, cx));
                });
            });
            rows.push(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .h(ui.px(46.))
                    .border_b_1()
                    .border_color(ui.border.opacity(0.6))
                    .child(
                        div().flex_1().min_w_0().child(m.known.name.clone()).child(
                            div()
                                .truncate()
                                .text_size(ui.small())
                                .text_color(ui.muted)
                                .child(yonder(cx).short(&yonder_core::Location::local(&m.known.path))),
                        ),
                    )
                    .child(div().w(ui.px(110.)).child(crate::widgets::bar(
                        size.map(|_| part),
                        ui.archive,
                        ui,
                        ("other", at),
                    )))
                    .child(div().w(ui.px(70.)).flex().justify_end().child(shown))
                    .child(
                        button(("empty", at), if m.emptying { "Emptying…" } else { "Empty…" }, Look::Plain, ui)
                            .when(!m.emptying && size.is_some(), |d| d.on_click(ask)),
                    )
                    .into_any_element(),
            );
        }
        if total > 0 {
            rows.push(note(&format!("{}{} together", text::size(total), if waiting { " so far" } else { "" }), ui));
        }
        rows
    }

    fn about(&self, ui: &Rc<Ui>, s: &Settings) -> Vec<AnyElement> {
        let link = |id: &'static str, name: &'static str, url: &'static str| {
            button(id, name, Look::Plain, ui).on_click(move |_, _, cx| cx.open_url(url))
        };
        vec![
            div()
                .flex()
                .items_center()
                .gap_4()
                .py_4()
                .child(icon(Icon::signpost, ui.px(54.), ui.accent))
                .child(
                    div()
                        .child(div().text_size(ui.size * 1.7).font_weight(FontWeight::SEMIBOLD).child("Yonder"))
                        .child(div().text_color(ui.muted).child(format!("Version {}", env!("CARGO_PKG_VERSION")))),
                )
                .into_any_element(),
            note("A fast file explorer for this computer and your servers. Free and open, under the MIT licence.", ui),
            div()
                .flex()
                .gap_2()
                .py_3()
                .child(link("source", "Source code", env!("CARGO_PKG_REPOSITORY")))
                .child(link("problem", "Report a problem", concat!(env!("CARGO_PKG_REPOSITORY"), "/issues")))
                .child(link("coffee", "Buy me a coffee", "https://buymeacoffee.com/shrishesha4"))
                .child(
                    button("folder", "Open the settings folder", Look::Plain, ui).on_click(|_, window, cx| {
                        Shell::go(yonder_core::Location::local(config_dir()), true, window, cx)
                    }),
                )
                .into_any_element(),
            title("New versions", ui),
            line(
                "Tell me about new versions",
                "Asks GitHub once a day. Nothing installs by itself.",
                on_off("updates", s.look_for_updates, |s, v| s.look_for_updates = v, ui),
                ui,
            ),
            line(
                "Look now",
                "",
                button("look-now", "Look for a new version", Look::Plain, ui)
                    .on_click(|_, _, cx| crate::welcome::look_for_updates(true, cx)),
                ui,
            ),
            title("What leaves this computer", ui),
            note(
                "Yonder has no accounts and sends nothing about you or your files to anyone. It talks to your own servers and storage when you open them, to open-vsx.org when you search for or add themes there, and to GitHub when you want to know about new versions.",
                ui,
            ),
        ]
    }
}

impl Drop for Prefs {
    fn drop(&mut self) {
        self.stop.store(true, Relaxed);
    }
}

pub fn to_color(color: Hsla) -> Color {
    let c = Rgba::from(color);
    let byte = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u32;
    Color(byte(c.r) << 24 | byte(c.g) << 16 | byte(c.b) << 8 | byte(c.a))
}

/// A tiny window in the colours of a theme.
fn sample(theme: &Theme) -> AnyElement {
    let c = &theme.colors;
    let bar = |color: Color, width: f32| div().h(px(4.)).w(px(width)).rounded_full().bg(hue(color));
    let row = |mark: Color, name: Color, width: f32, on: bool| {
        div()
            .flex()
            .items_center()
            .gap_1()
            .h(px(11.))
            .px_1()
            .rounded(px(2.))
            .when(on, |d| d.bg(hue(c.selection)))
            .child(div().size(px(6.)).rounded(px(1.5)).bg(hue(mark)))
            .child(bar(name, width))
    };
    div()
        .flex()
        .h(px(64.))
        .bg(hue(c.background))
        .child(
            div()
                .w(px(40.))
                .h_full()
                .bg(hue(c.sidebar))
                .p_1()
                .flex()
                .flex_col()
                .gap_1()
                .child(bar(c.muted, 18.))
                .child(bar(c.accent, 24.))
                .child(bar(c.muted, 14.)),
        )
        .child(
            div()
                .flex_1()
                .p_1()
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(row(c.folder, c.text, 46., false))
                .child(row(c.folder, c.on_selection, 58., true))
                .child(row(c.image, c.text, 38., false))
                .child(row(c.code, c.text, 52., false)),
        )
        .into_any_element()
}

/// With the home folder for `~`
fn whole_path(text: String) -> PathBuf {
    match text.strip_prefix("~/") {
        Some(rest) => yonder_core::config::home().join(rest),
        None => PathBuf::from(text),
    }
}

fn title(text: &str, ui: &Rc<Ui>) -> AnyElement {
    div()
        .pt_6()
        .pb_2()
        .text_size(ui.size * 1.1)
        .font_weight(FontWeight::SEMIBOLD)
        .child(text.to_string())
        .into_any_element()
}

fn note(text: &str, ui: &Rc<Ui>) -> AnyElement {
    div().max_w(ui.px(620.)).py_1().text_color(ui.muted).child(text.to_string()).into_any_element()
}

fn line(name: &str, about: &str, control: impl IntoElement, ui: &Rc<Ui>) -> AnyElement {
    div()
        .flex()
        // With large text in a small window, the control goes below its name.
        .flex_wrap()
        .justify_between()
        .items_center()
        .gap_x_4()
        .gap_y_2()
        .min_h(ui.px(44.))
        .py_2()
        .border_b_1()
        .border_color(ui.border.opacity(0.6))
        .child(div().flex_1().min_w(ui.px(130.)).child(name.to_string()).when(!about.is_empty(), |d| {
            d.child(div().text_size(ui.small()).text_color(ui.muted).child(about.to_string()))
        }))
        .child(control)
        .into_any_element()
}

fn valued(control: impl IntoElement, value: String, ui: &Rc<Ui>) -> Div {
    // The value comes first, so that the control ends where all the others do.
    div().flex().items_center().gap_3().child(div().text_color(ui.muted).child(value)).child(control)
}

fn on_off(id: &'static str, on: bool, set: fn(&mut Settings, bool), ui: &Rc<Ui>) -> Stateful<Div> {
    switch(id, on, id.replace('-', " "), ui).on_click(move |_, _, cx| change_settings(|s| set(s, !on), cx))
}

impl Render for Prefs {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let ui = ui(cx);
        let settings = yonder(cx).settings.clone();
        let rows = match self.section {
            Section::Look => self.look(&ui, cx),
            Section::Files => self.files(&ui, cx, &settings),
            Section::Index => self.index(&ui, cx, &settings),
            Section::Servers => self.servers(&ui, cx, &settings),
            Section::Sharing => self.sharing(&ui, cx, &settings),
            Section::Keys => self.keys(&ui, cx, &settings),
            Section::Commands => self.commands(&ui, cx, &settings),
            Section::Storage => self.storage(&ui, cx, &settings),
            Section::About => self.about(&ui, &settings),
        };
        let (name, _) =
            SECTIONS.iter().find(|(s, _, _)| *s == self.section).map_or(("", Icon::gear), |(_, n, i)| (*n, *i));
        let tabs = SECTIONS.iter().map(|&(section, name, which)| {
            let on = section == self.section;
            div()
                .id(name)
                .role(Role::Tab)
                .aria_label(name)
                .aria_selected(on)
                .flex()
                .items_center()
                .gap_2()
                .h(ui.px(30.))
                .px_2()
                .rounded(ui.radius)
                .text_color(if on { ui.text } else { ui.muted })
                .when(on, |d| d.bg(ui.selection_idle))
                .when(!on, |d| d.hover(|d| d.bg(ui.hover)))
                .child(icon(which, ui.px(16.), if on { ui.accent } else { ui.muted }))
                .child(name)
                .on_click(cx.listener(move |this, _, window, cx| this.show(section, window, cx)))
        });
        let busy = self.searching || self.installing.is_some();
        div()
            .id("prefs")
            .key_context("Prefs")
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| {
                if let (Section::Commands, Some(form)) = (this.section, &this.own) {
                    _ = crate::sheet::tab(&[&form.name, &form.run, &form.keys], e, window, cx)
                }
            }))
            .track_focus(&self.focus)
            .flex()
            .flex_col()
            .size_full()
            .child(
                moves_window(div().id("prefs-top"))
                    .relative()
                    .flex()
                    .flex_none()
                    .items_center()
                    .h(ui.px(46.))
                    .px_4()
                    .border_b_1()
                    .border_color(ui.border)
                    .child(div().flex_1().text_size(ui.size * 1.2).font_weight(FontWeight::SEMIBOLD).child(name))
                    .child(
                        tool("close-prefs", Icon::close, false, &ui)
                            .aria_label("Close the settings")
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(|_, window, cx| window.dispatch_action(Box::new(Cancel), cx)),
                    )
                    .when(busy, |d| {
                        d.child(div().absolute().bottom_0().left_0().w_full().h(px(2.)).child(running(
                            ui.accent,
                            "prefs-busy",
                            &ui,
                        )))
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .child(
                        div()
                            .flex_none()
                            .w(ui.px(150.))
                            .p_3()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .children(tabs.collect::<Vec<_>>()),
                    )
                    .child(
                        div()
                            .relative()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .child(
                                div()
                                    .id("prefs-scroll")
                                    .size_full()
                                    .overflow_y_scroll()
                                    .track_scroll(&self.scroll)
                                    .pl_4()
                                    .pr_8()
                                    .pt_2()
                                    .pb_8()
                                    .child(div().max_w(ui.px(700.)).children(rows)),
                            )
                            .child(scrollbar("prefs-bar", &self.scroll, &ui)),
                    ),
            )
    }
}

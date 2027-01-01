//! Quick look: what is in a file, without opening it. In the middle of the window, or beside the files.

use crate::film_view::{FilmView, describe};
use crate::grid::{self, Grid};
use crate::icons::{self, Icon, icon};
use crate::pages::Pages;
use crate::paper::{Deck, Paper};
use crate::photo_view::{Finer, PhotoView};
use crate::select::{self, Picking, Picks, Said};
use crate::shell::Shell;
use crate::shots::drawn;
use crate::state::{off, yonder};
use crate::style::{Ui, ui};
use crate::system;
use crate::widgets::{Look, Seen, button, running, scrollbar, tip, tool};
use crate::written::{self, Written, written};
use gpui::{prelude::*, *};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;
use yonder_core::entry::{Class, class_of};
use yonder_core::highlight::Line;
use yonder_core::preview::{self, Preview};
use yonder_core::ssh::Lane;
use yonder_core::theme::Theme;
use yonder_core::{Entry, Kind, Location, Source, text};
use yonder_media::office::{Align, Document, Slides};
use yonder_media::pdf::{Pdf, Problem};
use yonder_media::player::{self, Opened};
use yonder_media::{photo, table};

/// Larger files of a server are only read when the person says so.
const FROM_SERVER: u64 = 30 << 20;
/// The window can't draw larger ones.
const LARGEST: u32 = 16_000;

enum Shown {
    Lines {
        lines: Rc<Vec<Line>>,
        whole: bool,
        digits: usize,
    },
    Photo(Entity<PhotoView>),
    Pages(Entity<Pages>),
    Grid(Entity<Grid>),
    Paper(Entity<Paper>),
    Deck(Entity<Deck>),
    Film(Entity<FilmView>),
    Svg(Arc<Image>),
    /// `more` are the ones that aren't listed.
    Names {
        about: String,
        rows: Rc<Vec<(Icon, String, String)>>,
        more: usize,
    },
    Bytes(SharedString),
    Text(SharedString),
    /// Only an administrator may read it.
    Refused(SharedString),
    /// It is on a server, and all of it has to come here first.
    Far {
        film: bool,
    },
    /// It has a password, and `wrong` was not it.
    Locked {
        wrong: bool,
    },
}

pub struct Quick {
    pub item: Option<(Location, Entry)>,
    shown: Option<Shown>,
    busy: bool,
    task: Task<()>,
    lines_at: UniformListScrollHandle,
    at: ScrollHandle,
    /// A line to go to in one of the files
    wanted: Option<(Location, u32)>,
    /// Code has the colours of this theme
    theme: Option<Rc<Theme>>,
    asked: Asked,
    /// Films start by themselves.
    plays: bool,
    /// What is shown now tells when it changes.
    _watch: Option<Subscription>,
    /// What is selected, if it is shown here and not in a view of its own
    picking: Picking,
}

/// What the person said about this one file. It counts until something else is shown.
#[derive(Clone, Default)]
struct Asked {
    /// Read it with an administrator's rights.
    as_admin: bool,
    /// Read all of it, however large it is.
    whole: bool,
    /// Show a table or a page as the text that it is.
    as_text: bool,
    password: Option<String>,
    /// A copy of a server's file
    copy: Option<std::path::PathBuf>,
}

enum Made {
    Plain(Preview),
    Photo {
        picture: Arc<RenderImage>,
        size: (u32, u32),
        finer: Option<Finer>,
    },
    Svg(Vec<u8>),
    Pdf(Pdf),
    Grid(grid::Read),
    Paper(Document),
    Page(Document, Location),
    /// A web page, as text. The Mac draws it afterwards.
    #[cfg(target_os = "macos")]
    Web(String, Location),
    Deck(Slides),
    Film(Box<Opened>, Option<Arc<RenderImage>>),
    Far {
        film: bool,
    },
    Locked {
        wrong: bool,
    },
}

/// How a file is shown that isn't text
#[derive(Clone, Copy, PartialEq)]
pub enum Way {
    Picture,
    Pdf,
    Rows,
    Book,
    Word,
    Slides,
    Film,
    Sound,
    /// Written as text, but it looks like something
    Written(Written),
}

pub fn way(place: &Location, entry: &Entry) -> Option<Way> {
    if entry.is_dir() {
        return None;
    }
    if let Some(kind) = written(&place.path) {
        return Some(Way::Written(kind));
    }
    let ending = place.path.extension().unwrap_or_default().to_string_lossy().to_lowercase();
    Some(match &ending[..] {
        "csv" | "tsv" | "tab" => Way::Rows,
        "xlsx" | "xlsm" | "xltx" | "xlsb" | "xls" | "ods" => Way::Book,
        "docx" | "docm" | "dotx" => Way::Word,
        "pptx" | "pptm" | "ppsx" | "potx" => Way::Slides,
        "cr3" | "arw" | "raf" | "orf" | "rw2" | "exr" | "hdr" | "tga" | "jp2" => Way::Picture,
        "3gp" | "mts" | "m2ts" | "ogv" | "vob" => Way::Film,
        "aif" | "amr" | "caf" | "oga" | "mka" => Way::Sound,
        // Nothing here plays notes.
        "mid" => return None,
        _ => match class(place, entry) {
            Class::Image => Way::Picture,
            Class::Pdf => Way::Pdf,
            Class::Video => Way::Film,
            Class::Audio => Way::Sound,
            _ => return None,
        },
    })
}

impl Quick {
    /// `plays` is for the one in the middle, where films start by themselves.
    pub fn new(plays: bool, _: &mut Context<Self>) -> Self {
        Self {
            item: None,
            shown: None,
            busy: false,
            task: Task::ready(()),
            lines_at: UniformListScrollHandle::new(),
            at: ScrollHandle::new(),
            wanted: None,
            theme: None,
            asked: Asked::default(),
            plays,
            _watch: None,
            picking: Picking::default(),
        }
    }

    /// Shows a line of a file, as soon as that file is what this shows.
    pub fn at_line(&mut self, place: Location, line: u32) {
        self.wanted = Some((place, line));
    }

    /// Whether code has the colours of the theme in use. For the tour.
    #[cfg(feature = "tour")]
    pub fn fits(&self, cx: &App) -> bool {
        !self.busy && self.theme.as_deref() == Some(&*ui(cx).theme)
    }

    /// What is shown, in one word. For the tour.
    #[cfg(feature = "tour")]
    pub fn shows(&self, cx: &App) -> &'static str {
        match &self.shown {
            _ if self.busy => "busy",
            None => "nothing",
            Some(Shown::Lines { .. }) => "lines",
            Some(Shown::Photo(_)) => "photo",
            Some(Shown::Pages(p)) if p.read(cx).drawn() > 0 => "pages",
            Some(Shown::Pages(_)) => "blank pages",
            Some(Shown::Grid(g)) if g.read(cx).is_there() => "grid",
            Some(Shown::Grid(_)) => "empty grid",
            Some(Shown::Paper(p)) if p.read(cx).is_page() => "page",
            Some(Shown::Paper(_)) => "paper",
            Some(Shown::Deck(_)) => "deck",
            Some(Shown::Film(f)) if f.read(cx).has_picture() || f.read(cx).info().size.is_none() => "film",
            Some(Shown::Film(_)) => "dark film",
            Some(Shown::Svg(_)) => "svg",
            Some(Shown::Names { .. }) => "names",
            Some(Shown::Bytes(_)) => "bytes",
            Some(Shown::Text(_)) => "text",
            Some(Shown::Refused(_)) => "refused",
            Some(Shown::Far { .. }) => "far",
            Some(Shown::Locked { .. }) => "locked",
        }
    }

    #[cfg(feature = "tour")]
    pub fn paper(&self) -> Option<Entity<Paper>> {
        if let Some(Shown::Paper(paper)) = &self.shown { Some(paper.clone()) } else { None }
    }

    #[cfg(feature = "tour")]
    pub fn pages(&self) -> Option<Entity<Pages>> {
        if let Some(Shown::Pages(pages)) = &self.shown { Some(pages.clone()) } else { None }
    }

    #[cfg(feature = "tour")]
    pub fn grid(&self) -> Option<Entity<Grid>> {
        if let Some(Shown::Grid(grid)) = &self.shown { Some(grid.clone()) } else { None }
    }

    #[cfg(feature = "tour")]
    pub fn film(&self) -> Option<Entity<FilmView>> {
        if let Some(Shown::Film(film)) = &self.shown { Some(film.clone()) } else { None }
    }

    #[cfg(feature = "tour")]
    pub fn unlock(&mut self, password: &str, cx: &mut Context<Self>) {
        self.asked.password = Some(password.into());
        self.load(false, cx);
    }

    fn line(&self) -> Option<usize> {
        let (place, line) = self.wanted.as_ref()?;
        (self.item.as_ref()?.0 == *place).then_some((*line as usize).saturating_sub(1))
    }

    pub fn show(&mut self, item: Option<(Location, Entry)>, cx: &mut Context<Self>) {
        let same = |a: &Option<(Location, Entry)>, b: &Option<(Location, Entry)>| match (a, b) {
            (Some((a, x)), Some((b, y))) => a == b && x.modified == y.modified && x.size == y.size,
            (None, None) => true,
            _ => false,
        };
        if same(&self.item, &item) {
            return;
        }
        self.item = item;
        self.asked = Asked::default();
        self.load(false, cx);
    }

    fn show_as_admin(&mut self, cx: &mut Context<Self>) {
        self.asked.as_admin = true;
        if let Some((place, _)) = &self.item {
            crate::jobs::end_rights_later(place.source.with_root(true), cx);
        }
        self.load(false, cx);
    }

    /// Gets all of a server's file.
    fn show_far(&mut self, film: bool, cx: &mut Context<Self>) {
        let Some((place, entry)) = self.item.clone() else { return };
        if !film {
            self.asked.whole = true;
            return self.load(false, cx);
        }
        let this = cx.weak_entity();
        let then = {
            let place = place.clone();
            move |copy: &std::path::Path, cx: &mut App| {
                let _ = this.update(cx, |this, cx| {
                    if this.item.as_ref().is_some_and(|i| i.0 == place) {
                        this.asked.copy = Some(copy.into());
                        this.load(false, cx);
                    }
                });
            }
        };
        system::fetch(place, entry, then, cx);
    }

    fn ask_password(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some((place, _)), Some(shell)) = (self.item.clone(), Shell::of(window)) else { return };
        let this = cx.weak_entity();
        let title = format!("The password of “{}”", place.name());
        let then = move |password: String, _: &mut Window, cx: &mut App| {
            let _ = this.update(cx, |this, cx| {
                this.asked.password = Some(password);
                this.load(false, cx);
            });
        };
        window.defer(cx, move |window, cx| {
            let dialog = cx.new(|cx| crate::dialogs::Dialog::password(title, then, window, cx));
            shell.update(cx, |shell, cx| shell.show(dialog, window, cx));
        });
    }

    /// `again` is for new colours of the same file. Then what is shown stays where it is until they are there.
    fn load(&mut self, again: bool, cx: &mut Context<Self>) {
        let Some((mut place, entry)) = self.item.clone() else {
            self.shown = None;
            return cx.notify();
        };
        let asked = self.asked.clone();
        if let Some(copy) = &asked.copy {
            place = Location::local(copy);
        } else if asked.as_admin {
            place = place.with_root(true);
        }
        let path = place.path.clone();
        self.busy = true;
        let (hub, theme) = (yonder(cx).hub.clone(), ui(cx).theme.clone());
        self.theme = Some(theme.clone());
        let theme = (*theme).clone();
        // Beside the files there is less room, and pages are made for that too.
        #[cfg(target_os = "macos")]
        let width = if self.plays { 1000. } else { 560. };
        self.task = cx.spawn(async move |this, cx| {
            if !again {
                // Whoever runs through a list with the arrow keys doesn't want each file read.
                cx.background_executor().timer(Duration::from_millis(45)).await;
            }
            #[cfg(target_os = "macos")]
            let (servers, colours) = (hub.clone(), theme.clone());
            let made = off(move || make(&hub, place, entry, &theme, &asked)).await;
            #[cfg(target_os = "macos")]
            let made = match made {
                Ok(Made::Web(text, place)) => {
                    match written::drawn(&text, &place, servers.clone(), Default::default(), width, cx).await {
                        Some(pdf) => Ok(Made::Pdf(pdf)),
                        // Then it is read like any other text with headings and lists.
                        None => {
                            let read = move || {
                                let fs = servers.fs(&place.source, Lane::Browse)?;
                                let page =
                                    written::page(Written::Web, &text, &place, &*fs, &Default::default(), &colours)?;
                                Ok(Made::Page(page, place))
                            };
                            off(read).await
                        }
                    }
                }
                made => made,
            };
            let _ = this.update(cx, |this, cx| {
                this.shown = Some(match made {
                    Ok(made) => this.shown(made, cx),
                    Err(e) if yonder_core::ops::helped_by_admin(&e, &path).is_some() => {
                        Shown::Refused(yonder_core::fs::plain(&e, &path).into())
                    }
                    Err(e) => Shown::Text(crate::folder::plain(&e).into()),
                });
                if !again {
                    this.picking.clear();
                    this.lines_at = UniformListScrollHandle::new();
                    this.at = ScrollHandle::new();
                    if let Some(line) = this.line() {
                        this.lines_at.scroll_to_item(line, ScrollStrategy::Center);
                    }
                }
                this.busy = false;
                cx.notify();
            });
        });
        cx.notify();
    }

    fn body(&self, ui: &Rc<Ui>, cx: &mut Context<Self>) -> AnyElement {
        let middle = || div().flex().size_full().items_center().justify_center().p_4();
        let Some(shown) = &self.shown else {
            return if self.busy {
                middle().into_any_element()
            } else {
                middle().text_color(ui.muted).child("Select a file to see it here").into_any_element()
            };
        };
        match shown {
            Shown::Lines { lines, digits, .. } => {
                let (lines, digits, count) = (lines.clone(), *digits, lines.len());
                let wanted = self.line();
                let base = ui.clone();
                let picking = self.picking.clone();
                let list = uniform_list("lines", count, move |range, window, _| {
                    let style = window.text_style();
                    let mark = base.accent.opacity(0.2);
                    range
                        .map(|n| {
                            code_line(&lines[n], n + 1, digits, &style, &picking, &base)
                                .w_full()
                                .when(wanted == Some(n), |d| d.bg(mark))
                        })
                        .collect::<Vec<_>>()
                });
                let handle = self.lines_at.0.borrow().base_handle.clone();
                div()
                    .relative()
                    .size_full()
                    .py_2()
                    .font_family(ui.mono.clone())
                    .text_size(ui.size * 0.92)
                    .line_height(ui.size * 1.5)
                    .text_color(crate::style::hue(ui.theme.code_text))
                    .child(select::area(self, cx))
                    .child(list.track_scroll(&self.lines_at).size_full())
                    .child(scrollbar("lines-scroll", &handle, ui))
                    .into_any_element()
            }
            Shown::Photo(view) => view.clone().into_any_element(),
            Shown::Pages(view) => view.clone().into_any_element(),
            Shown::Grid(view) => view.clone().into_any_element(),
            Shown::Paper(view) => view.clone().into_any_element(),
            Shown::Deck(view) => view.clone().into_any_element(),
            Shown::Film(view) => view.clone().into_any_element(),
            &Shown::Far { film } => {
                let size = self.item.as_ref().map(|i| text::size(i.1.size)).unwrap_or_default();
                let (what, which) = match film {
                    true => ("To play it, all of it has to come from the server first", Icon::video),
                    false => ("This is a large file on a server", Icon::cloud),
                };
                middle()
                    .flex_col()
                    .gap_3()
                    .text_color(ui.muted)
                    .child(icon(which, ui.px(46.), ui.muted.opacity(0.7)))
                    .child(what)
                    .child(
                        button("get-it", format!("Get it ({size})"), Look::Main, ui)
                            .on_click(cx.listener(move |this, _, _, cx| this.show_far(film, cx))),
                    )
                    .into_any_element()
            }
            &Shown::Locked { wrong } => middle()
                .flex_col()
                .gap_3()
                .text_color(ui.muted)
                .child(icon(Icon::lock, ui.px(38.), ui.muted))
                .child(if wrong { "That isn't its password" } else { "It has a password" })
                .child(
                    button("unlock", "Enter the password", Look::Main, ui)
                        .on_click(cx.listener(|this, _, window, cx| this.ask_password(window, cx))),
                )
                .into_any_element(),
            Shown::Svg(image) => {
                middle().child(img(image.clone()).size_full().object_fit(ObjectFit::Contain)).into_any_element()
            }
            Shown::Names { rows, more, .. } => {
                let rows_ = rows.iter().enumerate().map(|(n, (which, name, detail))| {
                    let text = StyledText::new(name.clone());
                    let text = self.picking.text((n, 0), Align::Left, text.layout().clone(), text);
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .h(ui.row)
                        .px_4()
                        .child(icon(*which, ui.px(15.), if *which == Icon::folder { ui.folder } else { ui.muted }))
                        .child(div().flex_1().min_w_0().truncate().child(text))
                        .child(div().flex_none().text_color(ui.muted).child(detail.clone()))
                });
                let more = (*more > 0).then(|| {
                    div().px_4().py_1().text_color(ui.muted).child(format!("and {} more", text::count(*more)))
                });
                div()
                    .relative()
                    .size_full()
                    .child(select::area(self, cx))
                    .child(
                        div()
                            .id("names")
                            .size_full()
                            .py_2()
                            .overflow_y_scroll()
                            .track_scroll(&self.at)
                            .children(rows_)
                            .children(more),
                    )
                    .child(scrollbar("names-scroll", &self.at, ui))
                    .into_any_element()
            }
            Shown::Bytes(hex) => {
                let text = StyledText::new(hex.clone());
                let bytes = div()
                    .id("bytes")
                    .size_full()
                    .p_4()
                    .overflow_scroll()
                    .track_scroll(&self.at)
                    .font_family(ui.mono.clone())
                    .text_size(ui.small())
                    .text_color(ui.muted)
                    .child(self.picking.text((0, 0), Align::Left, text.layout().clone(), text));
                div().relative().size_full().child(select::area(self, cx)).child(bytes).into_any_element()
            }
            Shown::Refused(text) => middle()
                .flex_col()
                .gap_3()
                .text_color(ui.muted)
                .child(icon(Icon::lock, ui.px(38.), ui.warning))
                .child(text.clone())
                .child(
                    button("as-admin", "Show it as administrator", Look::Main, ui)
                        .on_click(cx.listener(|this, _, _, cx| this.show_as_admin(cx))),
                )
                .into_any_element(),
            Shown::Text(text) => {
                let which = self.item.as_ref().map_or(Icon::file, |(p, e)| icons::of_class(class(p, e)));
                middle()
                    .flex_col()
                    .gap_3()
                    .text_color(ui.muted)
                    .child(icon(which, ui.px(56.), ui.muted.opacity(0.7)))
                    .child(text.clone())
                    .into_any_element()
            }
        }
    }

    /// What can be said about it in one line
    fn about(&self, cx: &App) -> String {
        let Some((_, entry)) = &self.item else { return String::new() };
        let size = text::size(entry.size);
        match &self.shown {
            Some(Shown::Photo(view)) => {
                let (w, h) = view.read(cx).size();
                format!("{w} × {h}, {size}")
            }
            Some(Shown::Pages(view)) => format!("{}, {size}", view.read(cx).about()),
            Some(Shown::Grid(view)) => format!("{}, {size}", view.read(cx).about()),
            Some(Shown::Paper(view)) => format!("{}, {size}", view.read(cx).about()),
            Some(Shown::Deck(view)) => format!("{}, {size}", view.read(cx).about()),
            Some(Shown::Film(view)) => describe(view.read(cx).info(), entry.size),
            Some(Shown::Names { about, .. }) => about.clone(),
            Some(Shown::Lines { lines, whole, .. }) if *whole => format!("{} lines, {size}", text::count(lines.len())),
            Some(Shown::Lines { .. }) => format!("The start of {size}"),
            Some(Shown::Bytes(_)) => format!("The first bytes of {size}"),
            _ if entry.is_dir() => String::new(),
            _ => size,
        }
    }
}

fn class(place: &Location, entry: &Entry) -> Class {
    if entry.is_dir() { Class::Folder } else { class_of(place.path.file_name().unwrap_or_default().as_encoded_bytes()) }
}

/// Kinds that only the system's own viewer can show, such as fonts and the documents of its own programs
pub fn is_for_system(place: &Location, entry: &Entry) -> bool {
    cfg!(target_os = "macos")
        && !entry.is_dir()
        && matches!(class(place, entry), Class::Font | Class::Document)
        && way(place, entry).is_none()
        && !is_plain_text(place)
}

fn is_plain_text(place: &Location) -> bool {
    let ending = place.path.extension().unwrap_or_default().to_string_lossy().to_lowercase();
    ["md", "txt", "markdown", "rst", "adoc", "tex", "log", "org"].contains(&ending.as_str())
}

/// The first page or a picture of it, as the Mac draws it
fn drawing(place: &Location, pixels: u32) -> Option<(Arc<RenderImage>, (u32, u32))> {
    #[cfg(target_os = "macos")]
    if !place.source.is_remote() && !place.source.is_root() {
        let (w, h, data) = crate::mac::thumbnail(&place.path, pixels)?;
        return Some((crate::thumbs::picture(w, h, data)?, (w, h)));
    }
    let _ = (place, pixels);
    None
}

fn make(
    hub: &yonder_core::ssh::Hub,
    place: Location,
    entry: Entry,
    theme: &yonder_core::theme::Theme,
    asked: &Asked,
) -> std::io::Result<Made> {
    let fs = hub.fs(&place.source, Lane::Browse)?;
    let meta = fs.stat(&place.path, true).or_else(|_| fs.stat(&place.path, false))?;
    let way = way(&place, &entry).filter(|_| meta.kind == Kind::File && meta.size > 0);
    let as_text = |w: &Way| match w {
        Way::Rows => asked.as_text,
        Way::Written(Written::Drawing) => asked.as_text || meta.size > preview::PICTURE,
        Way::Written(_) => asked.as_text || meta.size > written::LARGEST,
        _ => false,
    };
    if let Some(way) = way.filter(|w| !as_text(w)) {
        match look(fs, &place, meta.size, way, asked, theme) {
            // For anything it can't read itself, the Mac's own drawing of the first page is better than nothing.
            Err(e) => {
                return match drawing(&place, 1600) {
                    Some((picture, size)) => Ok(Made::Photo { picture, size, finer: None }),
                    None => Err(e),
                };
            }
            made => return made,
        }
    }
    let ending = place.path.extension().unwrap_or_default().to_string_lossy().to_lowercase();
    if !entry.is_dir()
        && meta.size > 0
        && (["icns", "ai", "eps"].contains(&&ending[..])
            || matches!(class(&place, &entry), Class::Font | Class::Document | Class::App) && !is_plain_text(&place))
        && let Some((picture, size)) = drawing(&place, 1600)
    {
        return Ok(Made::Photo { picture, size, finer: None });
    }
    match preview::load(&*fs, &place.path, &meta, theme)? {
        Preview::Picture(data) => Ok(Made::Svg(data)),
        other => Ok(Made::Plain(other)),
    }
}

/// Opens a file with what can show it.
fn look(
    fs: Arc<dyn yonder_core::Fs>,
    place: &Location,
    size: u64,
    way: Way,
    asked: &Asked,
    theme: &Theme,
) -> std::io::Result<Made> {
    let here = place.source == Source::LOCAL;
    let film = matches!(way, Way::Film | Way::Sound);
    if film && !here {
        return Ok(Made::Far { film });
    }
    if way == Way::Rows {
        return Ok(Made::Grid(grid::Read::Text { text: table::Text::open(fs, &place.path, size)?, far: !here }));
    }
    if film {
        let opened = player::open(&place.path)?;
        // Songs often have a picture.
        let cover = opened.info.size.is_none().then(|| yonder_media::film::cover(&place.path)).flatten();
        let cover = cover.and_then(|data| Some(drawn(photo::read(&data).ok()?.usual().within(900).pixels)));
        return Ok(Made::Film(Box::new(opened), cover));
    }
    if !here && size > FROM_SERVER && !asked.whole {
        return Ok(Made::Far { film });
    }
    let whole = |fs: &dyn yonder_core::Fs| {
        // Only so much at once is asked of a server.
        let mut data = Vec::with_capacity(size as usize);
        std::io::Read::read_to_end(&mut std::io::Read::take(fs.reader(&place.path)?, 2 << 30), &mut data)?;
        std::io::Result::Ok(data)
    };
    Ok(match way {
        Way::Pdf => {
            let password = asked.password.as_deref();
            let opened = if here { Pdf::open_file(&place.path, password) } else { Pdf::open(whole(&*fs)?, password) };
            match opened {
                Ok(pdf) => Made::Pdf(pdf),
                Err(Problem::Locked) => Made::Locked { wrong: password.is_some() },
                Err(Problem::Broken(e)) => return Err(e),
            }
        }
        Way::Book => Made::Grid(grid::Read::Book(Box::new(table::Book::open(whole(&*fs)?)?))),
        Way::Word => Made::Paper(Document::open(whole(&*fs)?)?),
        Way::Slides => Made::Deck(Slides::open(whole(&*fs)?)?),
        Way::Written(Written::Drawing) => Made::Svg(whole(&*fs)?),
        Way::Written(kind) => {
            let text = String::from_utf8_lossy(&whole(&*fs)?).into_owned();
            match kind {
                #[cfg(target_os = "macos")]
                Written::Web => Made::Web(text, place.clone()),
                _ => Made::Page(written::page(kind, &text, place, &*fs, &Default::default(), theme)?, place.clone()),
            }
        }
        _ => {
            let data = whole(&*fs)?;
            if let Some((frames, size)) = moving(&data) {
                return Ok(Made::Photo { picture: frames, size, finer: None });
            }
            let picture = photo::read(&data)?.usual();
            let size = picture.size();
            let finer: Option<Finer> = (size.0.max(size.1) > 2400).then(|| {
                let again = move || Some(drawn(photo::read(&data).ok()?.usual().within(LARGEST).pixels));
                Box::new(again) as Finer
            });
            Made::Photo { picture: drawn(picture.within(2400).pixels), size, finer }
        }
    })
}

/// The pictures of one that moves, if there are several and they aren't too many
pub fn moving(data: &[u8]) -> Option<(Arc<RenderImage>, (u32, u32))> {
    use image::AnimationDecoder;
    use image::codecs::{gif::GifDecoder, webp::WebPDecoder};
    const MOST: usize = 400 << 20;
    let read = std::io::Cursor::new(data);
    let frames = if data.starts_with(b"GIF8") {
        GifDecoder::new(read).ok()?.into_frames()
    } else if data.starts_with(b"RIFF") {
        WebPDecoder::new(read).ok().filter(|d| d.has_animation())?.into_frames()
    } else {
        return None;
    };
    let (mut all, mut bytes) = (Vec::new(), 0);
    for frame in frames {
        let mut frame = frame.ok()?;
        frame.buffer_mut().as_chunks_mut::<4>().0.iter_mut().for_each(|p| p.swap(0, 2));
        bytes += frame.buffer().as_raw().len();
        all.push(frame);
        if bytes > MOST {
            break;
        }
    }
    let size = all.first()?.buffer().dimensions();
    (all.len() > 1).then(|| (Arc::new(RenderImage::new(all)), size))
}

impl Quick {
    /// Makes the view for it. From here on it is on the window's own thread.
    fn shown(&mut self, made: Made, cx: &mut Context<Self>) -> Shown {
        fn watch<T: 'static>(view: Entity<T>, cx: &mut Context<Quick>) -> (Entity<T>, Option<Subscription>) {
            // The line above it says which page it is, and so on.
            let watch = cx.observe(&view, |_, _, cx| cx.notify());
            (view, Some(watch))
        }
        let (shown, watch) = match made {
            Made::Photo { picture, size, finer } => {
                (Shown::Photo(cx.new(|cx| PhotoView::new(picture, size, finer, cx))), None)
            }
            Made::Pdf(pdf) => {
                let (view, watch) = watch(cx.new(|cx| Pages::new(pdf, cx)), cx);
                (Shown::Pages(view), watch)
            }
            Made::Grid(read) => {
                let (view, watch) = watch(cx.new(|cx| Grid::new(read, cx)), cx);
                (Shown::Grid(view), watch)
            }
            Made::Paper(document) => (Shown::Paper(cx.new(|cx| Paper::new(document, cx))), None),
            Made::Page(document, place) => (Shown::Paper(cx.new(|cx| Paper::page(document, Some(place), cx))), None),
            #[cfg(target_os = "macos")]
            Made::Web(text, _) => (Shown::Text(text.into()), None),
            Made::Deck(slides) => (Shown::Deck(cx.new(|cx| Deck::new(slides, cx))), None),
            Made::Film(film, cover) => match FilmView::open(*film, cover, self.plays, cx) {
                Ok(view) => (Shown::Film(view), None),
                Err(e) => (Shown::Text(e.to_string().into()), None),
            },
            Made::Far { film } => (Shown::Far { film }, None),
            Made::Locked { wrong } => (Shown::Locked { wrong }, None),
            Made::Svg(data) => (Shown::Svg(Arc::new(Image::from_bytes(ImageFormat::Svg, data))), None),
            Made::Plain(plain) => (shown_plain(plain), None),
        };
        self._watch = watch;
        shown
    }
}

/// Text, folders, archives, and what can only be told
fn shown_plain(plain: Preview) -> Shown {
    match plain {
        Preview::Text { lines, whole } => {
            Shown::Lines { digits: lines.len().max(1).ilog10() as usize + 1, lines: Rc::new(lines), whole }
        }
        Preview::Folder { items, folders, bytes, first } => {
            let mut about = text::items(items);
            if folders > 0 {
                about += &format!(", {} of them folders", text::count(folders));
            }
            if bytes > 0 {
                about += &format!(", {} in files", text::size(bytes));
            }
            let more = items.saturating_sub(first.len());
            let rows = first.into_iter().map(|(name, dir)| {
                (if dir { Icon::folder } else { icons::of_class(class_of(name.as_bytes())) }, name, String::new())
            });
            Shown::Names { about, rows: Rc::new(rows.collect()), more: if more > 0 && items > 60 { more } else { 0 } }
        }
        Preview::Archive { items, bytes, first, whole } => {
            let more = items.saturating_sub(first.len());
            let rows = first.into_iter().map(|(name, size)| {
                if name.ends_with('/') {
                    (Icon::folder, name, String::new())
                } else {
                    (icons::of_class(class_of(name.as_bytes())), name, text::size(size))
                }
            });
            Shown::Names {
                about: match whole {
                    true => format!("{}, {} unpacked", text::items(items), text::size(bytes)),
                    // A large one on a server is only read as far as needed for a look.
                    false => format!("The first {}", text::items(items)),
                },
                rows: Rc::new(rows.collect()),
                more,
            }
        }
        Preview::Bytes(hex) => Shown::Bytes(hex.into()),
        Preview::Link(target) => Shown::Text(format!("Points to {}, which isn't there", target.display()).into()),
        Preview::None(why) => Shown::Text(why.into()),
        Preview::Picture(_) => Shown::Text("This picture can't be shown".into()),
    }
}

/// How the parts of a line of code look
pub fn colours(line: &Line) -> impl Iterator<Item = (std::ops::Range<usize>, HighlightStyle)> + '_ {
    line.spans.iter().map(|s| {
        let look = HighlightStyle {
            color: Some(crate::style::hue(s.color)),
            font_weight: s.bold.then_some(FontWeight::BOLD),
            font_style: s.italic.then_some(FontStyle::Italic),
            ..Default::default()
        };
        (s.range.clone(), look)
    })
}

fn code_line(line: &Line, number: usize, digits: usize, style: &TextStyle, picking: &Picking, ui: &Rc<Ui>) -> Div {
    let text = StyledText::new(line.text.clone()).with_default_highlights(style, colours(line));
    let text = picking.text((number - 1, 0), Align::Left, text.layout().clone(), text).flex_1();
    div()
        .flex()
        .whitespace_nowrap()
        .child(
            div()
                .flex_none()
                .w(ui.size * (0.6 * digits as f32 + 2.2))
                .pr_4()
                .flex()
                .justify_end()
                .text_color(ui.muted.opacity(0.55))
                .child(number.to_string()),
        )
        .child(text)
}

impl Picks for Quick {
    fn picking(&self) -> &Picking {
        &self.picking
    }

    fn pieces(&self) -> usize {
        match &self.shown {
            Some(Shown::Lines { lines, .. }) => lines.len(),
            Some(Shown::Names { rows, .. }) => rows.len(),
            Some(Shown::Bytes(_)) => 1,
            _ => 0,
        }
    }

    fn texts(&self, piece: usize) -> Vec<Said> {
        let text = match &self.shown {
            Some(Shown::Lines { lines, .. }) => lines.get(piece).map(|l| l.text.to_string()),
            Some(Shown::Names { rows, .. }) => rows.get(piece).map(|r| r.1.clone()),
            Some(Shown::Bytes(hex)) => Some(hex.to_string()),
            _ => None,
        };
        text.map(|text| Said { text, after: "\n".into(), ..Default::default() }).into_iter().collect()
    }

    fn roll(&mut self, by: Pixels) {
        let handle = match &self.shown {
            Some(Shown::Lines { .. }) => self.lines_at.0.borrow().base_handle.clone(),
            _ => self.at.clone(),
        };
        let (at, most) = (handle.offset(), handle.max_offset().y);
        handle.set_offset(point(at.x, (at.y - by).clamp(-most, px(0.))));
    }
}

/// Copying what is selected in whatever is shown
impl Quick {
    /// Copies what is selected. False if nothing is.
    pub fn copy(&mut self, cx: &mut Context<Self>) -> bool {
        let text = match &self.shown {
            Some(Shown::Pages(view)) => return view.update(cx, |v, cx| v.copy_selected(cx)),
            Some(Shown::Grid(view)) => {
                let some = view.read(cx).range().is_some();
                if some {
                    view.update(cx, |v, cx| v.copy(cx));
                }
                return some;
            }
            Some(Shown::Paper(view)) => view.read(cx).selected(),
            Some(Shown::Deck(view)) => view.read(cx).selected(),
            _ => self.selected(),
        };
        let some = text.is_some();
        text.into_iter().for_each(|t| select::copied(t, "The selected text is", cx));
        some
    }

    /// Whether there is text in it that could be copied
    pub fn has_text(&self) -> bool {
        use Shown::*;
        matches!(self.shown, Some(Lines { .. } | Names { .. } | Bytes(_) | Pages(_) | Paper(_) | Deck(_) | Grid(_)))
    }

    /// Copies what is selected, or all of it.
    pub fn copy_any(&mut self, cx: &mut Context<Self>) {
        if self.copy(cx) {
            return;
        }
        let text = match &self.shown {
            Some(Shown::Pages(view)) => return view.update(cx, |v, cx| v.copy_all(cx)),
            Some(Shown::Grid(view)) => {
                return view.update(cx, |v, cx| {
                    v.select_all(cx);
                    v.copy(cx);
                });
            }
            Some(Shown::Paper(view)) => view.read(cx).everything(),
            Some(Shown::Deck(view)) => view.read(cx).everything(),
            _ => self.everything(),
        };
        select::copied(text, "All of the text is", cx);
    }

    /// False if there is nothing to select.
    pub fn select_all(&mut self, cx: &mut Context<Self>) -> bool {
        match &self.shown {
            Some(Shown::Pages(view)) => view.update(cx, |v, cx| v.select_all(cx)),
            Some(Shown::Grid(view)) => view.update(cx, |v, cx| v.select_all(cx)),
            Some(Shown::Paper(view)) => view.update(cx, |v, cx| {
                v.picking().all(v.pieces());
                cx.notify();
            }),
            Some(Shown::Deck(view)) => view.update(cx, |v, cx| {
                v.picking().all(v.pieces());
                cx.notify();
            }),
            _ => self.picking.all(self.pieces()),
        }
        cx.notify();
        self.has_text()
    }

    pub fn select_none(&mut self, cx: &mut Context<Self>) {
        let cleared = match &self.shown {
            Some(Shown::Pages(view)) => return view.update(cx, |v, cx| v.select_none(cx)),
            Some(Shown::Grid(view)) => return view.update(cx, |v, cx| v.select_none(cx)),
            Some(Shown::Paper(view)) => view.read(cx).picking().clear(),
            Some(Shown::Deck(view)) => view.read(cx).picking().clear(),
            _ => self.picking.clear(),
        };
        if cleared {
            cx.refresh_windows();
        }
    }
}

impl Render for Quick {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let ui = ui(cx);
        // What is shown reaches into the corners, and can't be cut round.
        let edge = if self.plays { ui.outer() * 0.3 } else { px(0.) };
        if self.theme.as_ref().is_some_and(|t| !Rc::ptr_eq(t, &ui.theme) && **t != *ui.theme) {
            match self.shown {
                Some(Shown::Lines { .. }) => self.load(true, cx),
                Some(Shown::Paper(ref p)) if p.read(cx).is_page() => self.load(true, cx),
                _ if self.busy => self.load(false, cx),
                _ => self.theme = Some(ui.theme.clone()),
            }
        }
        let body = self.body(&ui, cx);
        // Tables and pages can also be looked at as text, and back.
        let as_text = self.asked.as_text;
        let two = self.item.as_ref().and_then(|(p, e)| match way(p, e)? {
            Way::Rows => Some((Icon::table, "Show it as a table")),
            Way::Written(_) => Some((Icon::eye, "Show what it looks like")),
            _ => None,
        });
        let rows = two.map(|made| {
            let (which, name) = if as_text { made } else { (Icon::log, "Show it as text") };
            tool("as-text", which, false, &ui).seen("as-text").aria_label(name).tooltip(tip(name)).on_click(
                cx.listener(|this, _, _, cx| {
                    this.asked.as_text = !this.asked.as_text;
                    this.load(false, cx);
                }),
            )
        });
        let can_edit = self.item.as_ref().is_some_and(|(place, entry)| {
            let texts = matches!(self.shown, Some(Shown::Lines { .. }));
            !entry.is_dir()
                && (texts || !matches!(way(place, entry), None | Some(Way::Pdf | Way::Book | Way::Word | Way::Slides)))
        });
        let copy = self.has_text().then(|| {
            let about = "Copy the text. What is selected with the mouse, or all of it.";
            tool("copy-text", Icon::copy, false, &ui)
                .seen("copy-text")
                .aria_label("Copy the text")
                .tooltip(tip(about))
                .on_click(cx.listener(|this, _, _, cx| this.copy_any(cx)))
        });
        let edit = can_edit.then(|| crate::widgets::command_tool("edit", Icon::pencil, false, true, &ui).seen("edit"));
        let (name, mark) = match &self.item {
            Some((place, entry)) => {
                let class = class(place, entry);
                (
                    place.path.file_name().map(text::show).unwrap_or_else(|| place.name()),
                    Some(icon(icons::of_class(class), ui.px(16.), ui.class(class))),
                )
            }
            None => ("Preview".into(), None),
        };
        div()
            .flex()
            .flex_col()
            .size_full()
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap_2()
                    .h(ui.px(38.))
                    .px_3()
                    .border_b_1()
                    .border_color(ui.border)
                    .children(mark)
                    .child(div().flex_1().min_w_0().truncate().font_weight(FontWeight::MEDIUM).child(name))
                    .child(div().flex_none().text_size(ui.small()).text_color(ui.muted).child(self.about(cx)))
                    .children(copy)
                    .children(rows)
                    .children(edit),
            )
            .child(div().relative().flex_1().min_h_0().mx(edge).mb(edge).seen("look-body").child(body).when(
                self.busy,
                |d| {
                    d.child(div().absolute().top_0().left_0().w_full().h(px(2.)).child(running(
                        ui.accent,
                        "look-busy",
                        &ui,
                    )))
                },
            ))
    }
}

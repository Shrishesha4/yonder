//! Quick look: what is in a file, without opening it. In the middle of the window, or beside the files.

use crate::icons::{self, Icon, icon};
use crate::state::{off, yonder};
use crate::style::{Ui, ui};
use crate::thumbs;
use crate::widgets::{Look, button, running, scrollbar};
use gpui::{prelude::*, *};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;
use yonder_core::entry::{Class, class_of};
use yonder_core::highlight::Line;
use yonder_core::preview::{self, Preview};
use yonder_core::ssh::Lane;
use yonder_core::theme::Theme;
use yonder_core::{Entry, Location, text};

enum Shown {
    Lines {
        lines: Rc<Vec<Line>>,
        whole: bool,
        digits: usize,
    },
    Picture {
        picture: Arc<RenderImage>,
        width: u32,
        height: u32,
    },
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
    /// Read with an administrator's rights, until something else is shown
    as_admin: bool,
}

enum Made {
    Plain(Preview),
    Drawn { data: (u32, u32, Vec<u8>), width: u32, height: u32 },
    Svg(Vec<u8>),
}

impl Quick {
    pub fn new(_: &mut Context<Self>) -> Self {
        Self {
            item: None,
            shown: None,
            busy: false,
            task: Task::ready(()),
            lines_at: UniformListScrollHandle::new(),
            at: ScrollHandle::new(),
            wanted: None,
            theme: None,
            as_admin: false,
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
        self.as_admin = false;
        self.load(false, cx);
    }

    fn show_as_admin(&mut self, cx: &mut Context<Self>) {
        self.as_admin = true;
        if let Some((place, _)) = &self.item {
            crate::jobs::end_rights_later(place.source.with_root(true), cx);
        }
        self.load(false, cx);
    }

    /// `again` is for new colours of the same file. Then what is shown stays where it is until they are there.
    fn load(&mut self, again: bool, cx: &mut Context<Self>) {
        let Some((mut place, entry)) = self.item.clone() else {
            self.clear(cx);
            return cx.notify();
        };
        if self.as_admin {
            place = place.with_root(true);
        }
        let path = place.path.clone();
        self.busy = true;
        let (hub, theme) = (yonder(cx).hub.clone(), ui(cx).theme.clone());
        self.theme = Some(theme.clone());
        let theme = (*theme).clone();
        self.task = cx.spawn(async move |this, cx| {
            if !again {
                // Whoever runs through a list with the arrow keys doesn't want each file read.
                cx.background_executor().timer(Duration::from_millis(45)).await;
            }
            let made = off(move || make(&hub, place, entry, &theme)).await;
            let _ = this.update(cx, |this, cx| {
                this.clear(cx);
                this.shown = Some(match made {
                    Ok(made) => shown(made),
                    Err(e) if yonder_core::ops::helped_by_admin(&e, &path).is_some() => {
                        Shown::Refused(yonder_core::fs::plain(&e, &path).into())
                    }
                    Err(e) => Shown::Text(crate::folder::plain(&e).into()),
                });
                if !again {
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

    fn clear(&mut self, cx: &mut Context<Self>) {
        if let Some(Shown::Picture { picture, .. }) = self.shown.take() {
            cx.drop_image(picture, None);
        }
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
                let list = uniform_list("lines", count, move |range, window, _| {
                    let style = window.text_style();
                    let mark = base.accent.opacity(0.2);
                    range
                        .map(|n| {
                            code_line(&lines[n], n + 1, digits, &style, &base)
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
                    .child(list.track_scroll(&self.lines_at).size_full())
                    .child(scrollbar("lines-scroll", &handle, ui))
                    .into_any_element()
            }
            Shown::Picture { picture, .. } => middle()
                .child(
                    img(ImageSource::Render(picture.clone()))
                        .max_w_full()
                        .max_h_full()
                        .object_fit(ObjectFit::ScaleDown),
                )
                .into_any_element(),
            Shown::Svg(image) => {
                middle().child(img(image.clone()).size_full().object_fit(ObjectFit::Contain)).into_any_element()
            }
            Shown::Names { rows, more, .. } => {
                let rows_ = rows.iter().map(|(which, name, detail)| {
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .h(ui.row)
                        .px_4()
                        .child(icon(*which, ui.px(15.), if *which == Icon::folder { ui.folder } else { ui.muted }))
                        .child(div().flex_1().min_w_0().truncate().child(name.clone()))
                        .child(div().flex_none().text_color(ui.muted).child(detail.clone()))
                });
                let more = (*more > 0).then(|| {
                    div().px_4().py_1().text_color(ui.muted).child(format!("and {} more", text::count(*more)))
                });
                div()
                    .relative()
                    .size_full()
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
            Shown::Bytes(hex) => div()
                .id("bytes")
                .size_full()
                .p_4()
                .overflow_scroll()
                .font_family(ui.mono.clone())
                .text_size(ui.small())
                .text_color(ui.muted)
                .child(hex.clone())
                .into_any_element(),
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
                let _ = cx;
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
    fn about(&self) -> String {
        let Some((_, entry)) = &self.item else { return String::new() };
        let size = text::size(entry.size);
        match &self.shown {
            Some(Shown::Picture { width, height, .. }) => format!("{width} × {height}, {size}"),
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

/// Kinds that the Mac's own viewer shows much better, with pages, playback and all.
pub fn is_for_system(place: &Location, entry: &Entry) -> bool {
    cfg!(target_os = "macos")
        && !entry.is_dir()
        && matches!(class(place, entry), Class::Pdf | Class::Video | Class::Audio | Class::Font | Class::Document)
        && !is_plain_text(place)
}

fn is_plain_text(place: &Location) -> bool {
    let ending = place.path.extension().unwrap_or_default().to_string_lossy().to_lowercase();
    ["md", "txt", "markdown", "rst", "adoc", "tex", "log", "org"].contains(&ending.as_str())
}

fn make(
    hub: &yonder_core::ssh::Hub,
    place: Location,
    #[cfg_attr(not(target_os = "macos"), allow(unused_variables))] entry: Entry,
    theme: &yonder_core::theme::Theme,
) -> std::io::Result<Made> {
    let fs = hub.fs(&place.source, Lane::Browse)?;
    let meta = fs.stat(&place.path, false)?;
    let ending = place.path.extension().unwrap_or_default().to_string_lossy().to_lowercase();
    // For anything it can't read itself, the Mac's own drawing of the first page is better than bytes.
    #[cfg(target_os = "macos")]
    if !place.source.is_remote() && !entry.is_dir() && class(&place, &entry) != Class::Archive {
        let own = matches!(class(&place, &entry), Class::Image | Class::Code | Class::Data | Class::Plain | Class::Key)
            || is_plain_text(&place);
        let strange = ["heic", "heif", "avif", "cr2", "nef", "arw", "dng", "raf", "psd", "ai", "icns", "exr", "hdr"]
            .contains(&ending.as_str());
        if (!own || strange)
            && let Some(data) = crate::mac::thumbnail(&place.path, 1600)
        {
            let (width, height) = (data.0, data.1);
            return Ok(Made::Drawn { data, width, height });
        }
    }
    match preview::load(&*fs, &place.path, &meta, theme)? {
        Preview::Picture(data) if ending == "svg" => Ok(Made::Svg(data)),
        Preview::Picture(data) => match thumbs::decode(&data) {
            None => Ok(Made::Plain(Preview::None("This picture can't be read"))),
            Some(picture) => {
                let (width, height) = (picture.width(), picture.height());
                let picture = if width > 2400 || height > 2400 { picture.thumbnail(2400, 2400) } else { picture };
                Ok(Made::Drawn { data: thumbs::raw(picture), width, height })
            }
        },
        other => Ok(Made::Plain(other)),
    }
}

fn shown(made: Made) -> Shown {
    match made {
        Made::Svg(data) => Shown::Svg(Arc::new(Image::from_bytes(ImageFormat::Svg, data))),
        Made::Drawn { data: (w, h, data), width, height } => match thumbs::picture(w, h, data) {
            Some(picture) => Shown::Picture { picture, width, height },
            None => Shown::Text("This picture can't be shown".into()),
        },
        Made::Plain(plain) => match plain {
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
                Shown::Names {
                    about,
                    rows: Rc::new(rows.collect()),
                    more: if more > 0 && items > 60 { more } else { 0 },
                }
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
        },
    }
}

fn code_line(line: &Line, number: usize, digits: usize, style: &TextStyle, ui: &Rc<Ui>) -> Div {
    let spans = line.spans.iter().map(|s| {
        let look = HighlightStyle {
            color: Some(crate::style::hue(s.color)),
            font_weight: s.bold.then_some(FontWeight::BOLD),
            font_style: s.italic.then_some(FontStyle::Italic),
            ..Default::default()
        };
        (s.range.clone(), look)
    });
    let text = StyledText::new(line.text.clone()).with_default_highlights(style, spans);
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

impl Render for Quick {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let ui = ui(cx);
        if self.theme.as_ref().is_some_and(|t| !Rc::ptr_eq(t, &ui.theme) && **t != *ui.theme) {
            match self.shown {
                Some(Shown::Lines { .. }) => self.load(true, cx),
                _ if self.busy => self.load(false, cx),
                _ => self.theme = Some(ui.theme.clone()),
            }
        }
        let body = self.body(&ui, cx);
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
                    .child(div().flex_none().text_size(ui.small()).text_color(ui.muted).child(self.about())),
            )
            .child(div().relative().flex_1().min_h_0().child(body).when(self.busy, |d| {
                d.child(div().absolute().top_0().left_0().w_full().h(px(2.)).child(running(
                    ui.accent,
                    "look-busy",
                    &ui,
                )))
            }))
    }
}

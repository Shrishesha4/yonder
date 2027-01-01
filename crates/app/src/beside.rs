//! What a text looks like, beside the editor in which it is written. It follows what is typed after a short pause, and
//! goes to where the text is.

#[cfg(target_os = "macos")]
use crate::pages::Pages;
use crate::paper::Paper;
use crate::select::{Picks, copied};
use crate::state::{off, yonder};
use crate::style::ui;
use crate::widgets::{Seen, running};
use crate::written::{self, Kept, Written};
use gpui::{prelude::*, *};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;
use yonder_core::Location;
use yonder_core::ssh::Lane;
use yonder_core::theme::Theme;

/// Longer texts are only drawn when nothing was typed for a while.
const LONG: usize = 400_000;

enum Side {
    Paper(Entity<Paper>),
    #[cfg(target_os = "macos")]
    Pages(Entity<Pages>),
    Drawing(Arc<Image>),
    /// It can't be shown, and why
    Not(SharedString),
}

enum Made {
    Page(yonder_media::office::Document),
    #[cfg(target_os = "macos")]
    Pages(yonder_media::pdf::Pdf),
    Drawing(Vec<u8>),
}

/// Gives the text as it is now, if there is one
pub type Asked = Rc<dyn Fn(&App) -> Option<String>>;

pub struct Beside {
    pub kind: Written,
    place: Location,
    side: Option<Side>,
    /// Asks the editor for what is written now.
    text: Asked,
    /// How long that was the last time
    long: usize,
    theme: Rc<Theme>,
    kept: Arc<Kept>,
    busy: bool,
    task: Task<()>,
}

impl Beside {
    pub fn new(kind: Written, place: Location, text: Asked, cx: &mut Context<Self>) -> Self {
        let mut this = Self {
            kind,
            place,
            side: None,
            text,
            long: 0,
            theme: ui(cx).theme.clone(),
            kept: Arc::default(),
            busy: false,
            task: Task::ready(()),
        };
        this.draw(Duration::ZERO, cx);
        this
    }

    /// Something else is written now.
    pub fn changed(&mut self, cx: &mut Context<Self>) {
        let pause = match self.kind {
            _ if self.long > LONG => 1200,
            Written::Web => 450,
            _ => 180,
        };
        self.draw(Duration::from_millis(pause), cx);
    }

    /// Goes to a line of the text. `part` is how far down that is, from 0 to 1.
    pub fn go_to(&self, line: usize, part: f32, cx: &mut App) {
        match &self.side {
            Some(Side::Paper(paper)) => paper.update(cx, |p, cx| p.show_line(line, part, cx)),
            #[cfg(target_os = "macos")]
            Some(Side::Pages(pages)) => pages.update(cx, |p, cx| p.show_part(part, cx)),
            _ => {}
        }
    }

    /// Copies what is selected on the page. False if nothing is.
    pub fn copy(&self, cx: &mut Context<Self>) -> bool {
        match &self.side {
            Some(Side::Paper(paper)) => {
                let text = paper.read(cx).selected();
                let some = text.is_some();
                text.into_iter().for_each(|t| copied(t, "The selected text is", cx));
                some
            }
            #[cfg(target_os = "macos")]
            Some(Side::Pages(pages)) => pages.update(cx, |p, cx| p.copy_selected(cx)),
            _ => false,
        }
    }

    pub fn select_all(&self, cx: &mut Context<Self>) {
        match &self.side {
            Some(Side::Paper(paper)) => paper.update(cx, |p, cx| {
                p.picking().all(p.pieces());
                cx.notify();
            }),
            #[cfg(target_os = "macos")]
            Some(Side::Pages(pages)) => pages.update(cx, |p, cx| p.select_all(cx)),
            _ => {}
        }
    }

    pub fn select_none(&self, cx: &mut Context<Self>) {
        match &self.side {
            Some(Side::Paper(paper)) => paper.update(cx, |p, cx| {
                if p.picking().clear() {
                    cx.notify();
                }
            }),
            #[cfg(target_os = "macos")]
            Some(Side::Pages(pages)) => pages.update(cx, |p, cx| p.select_none(cx)),
            _ => {}
        }
    }

    #[cfg(feature = "tour")]
    pub fn paper(&self) -> Option<&Entity<Paper>> {
        if let Some(Side::Paper(paper)) = &self.side { Some(paper) } else { None }
    }

    #[cfg(feature = "tour")]
    pub fn is_there(&self, cx: &App) -> bool {
        match &self.side {
            #[cfg(target_os = "macos")]
            Some(Side::Pages(p)) => p.read(cx).drawn() > 0,
            Some(Side::Not(_)) | None => false,
            Some(_) => !self.busy,
        }
    }

    fn draw(&mut self, pause: Duration, cx: &mut Context<Self>) {
        let (kind, text, place, kept) = (self.kind, self.text.clone(), self.place.clone(), self.kept.clone());
        let (hub, theme) = (yonder(cx).hub.clone(), (*self.theme).clone());
        self.task = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(pause).await;
            let text = this.update(cx, |this, cx| {
                let text = text(cx)?;
                (this.busy, this.long) = (true, text.len());
                cx.notify();
                Some(text)
            });
            let Ok(Some(text)) = text else { return };
            #[cfg(target_os = "macos")]
            let web = match kind {
                Written::Web => written::drawn(&text, &place, hub.clone(), kept.clone(), 800., cx).await,
                _ => None,
            };
            #[cfg(target_os = "macos")]
            let ready = web.map(|pdf| Ok(Made::Pages(pdf)));
            #[cfg(not(target_os = "macos"))]
            let ready: Option<std::io::Result<Made>> = None;
            let made = match ready {
                Some(made) => made,
                None => {
                    let work = move || match kind {
                        Written::Drawing => Ok(Made::Drawing(text.into_bytes())),
                        _ => {
                            let fs = hub.fs(&place.source, Lane::Browse)?;
                            written::page(kind, &text, &place, &*fs, &kept, &theme).map(Made::Page)
                        }
                    };
                    off(work).await
                }
            };
            let _ = this.update(cx, |this, cx| {
                this.busy = false;
                this.show(made, cx);
                cx.notify();
            });
        });
    }

    /// What is there already only gets new contents, so that it stays where it is.
    fn show(&mut self, made: std::io::Result<Made>, cx: &mut Context<Self>) {
        match (made, &self.side) {
            (Ok(Made::Page(new)), Some(Side::Paper(paper))) => paper.update(cx, |p, cx| p.replace(new, cx)),
            (Ok(Made::Page(new)), _) => self.side = Some(Side::Paper(cx.new(|cx| Paper::page(new, None, cx)))),
            #[cfg(target_os = "macos")]
            (Ok(Made::Pages(new)), Some(Side::Pages(pages))) => pages.update(cx, |p, cx| p.replace(new, cx)),
            #[cfg(target_os = "macos")]
            (Ok(Made::Pages(new)), _) => self.side = Some(Side::Pages(cx.new(|cx| Pages::new(new, cx)))),
            (Ok(Made::Drawing(data)), _) => {
                // Half a drawing is usual while someone writes. Then the last whole one stays.
                if cx.svg_renderer().parse_svg(&data).is_ok() {
                    self.side = Some(Side::Drawing(Arc::new(Image::from_bytes(ImageFormat::Svg, data))));
                } else if self.side.is_none() {
                    self.side = Some(Side::Not("This isn't a drawing yet".into()));
                }
            }
            (Err(e), Some(Side::Not(_)) | None) => {
                self.side = Some(Side::Not(crate::folder::plain(&e).into()));
            }
            // The same is true for notebooks.
            (Err(_), _) => {}
        }
    }
}

impl Render for Beside {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let ui = ui(cx);
        if !Rc::ptr_eq(&self.theme, &ui.theme) {
            let other = *self.theme != *ui.theme;
            self.theme = ui.theme.clone();
            if other {
                self.draw(Duration::ZERO, cx);
            }
        }
        let middle = || div().flex().size_full().items_center().justify_center().p_4();
        let side = match &self.side {
            Some(Side::Paper(paper)) => paper.clone().into_any_element(),
            #[cfg(target_os = "macos")]
            Some(Side::Pages(pages)) => pages.clone().into_any_element(),
            Some(Side::Drawing(image)) => {
                middle().child(img(image.clone()).size_full().object_fit(ObjectFit::Contain)).into_any_element()
            }
            Some(Side::Not(why)) => middle().text_color(ui.muted).child(why.clone()).into_any_element(),
            None => middle().into_any_element(),
        };
        div().relative().size_full().seen("beside").child(side).when(self.busy, |d| {
            let bar = running(ui.accent, "beside-busy", &ui);
            d.child(div().absolute().top_0().left_0().w_full().h(px(2.)).child(bar))
        })
    }
}

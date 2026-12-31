//! Pictures on their way to the window: read in the background when they are wanted, and dropped when there are too many.

use crate::state::off;
use gpui::*;
use std::collections::HashMap;
use std::sync::Arc;
use yonder_media::office::Pictures;
use yonder_media::photo;

/// Together, in memory
const LIMIT: usize = 240 << 20;

/// In the order of colours that the window wants. Best called away from the window's own thread.
pub fn drawn(mut picture: image::RgbaImage) -> Arc<RenderImage> {
    picture.as_chunks_mut::<4>().0.iter_mut().for_each(|p| p.swap(0, 2));
    Arc::new(RenderImage::new(vec![image::Frame::new(picture)]))
}

struct Kept {
    /// None while it is read, or if it can't be
    picture: Option<Arc<RenderImage>>,
    bytes: usize,
    used: u64,
}

/// The pictures of a document
pub struct Shots {
    from: Arc<Pictures>,
    kept: HashMap<String, Kept>,
    turn: u64,
}

impl Shots {
    pub fn new(from: Pictures, cx: &mut Context<Self>) -> Self {
        cx.on_release(|this: &mut Self, cx| {
            for picture in this.kept.drain().filter_map(|(_, k)| k.picture) {
                cx.drop_image(picture, None);
            }
        })
        .detach();
        Self { from: Arc::new(from), kept: HashMap::new(), turn: 0 }
    }

    /// The picture if it is there. If not, it will be soon, and whoever watches this hears of it.
    pub fn get(&mut self, name: &str, cx: &mut Context<Self>) -> Option<Arc<RenderImage>> {
        self.turn += 1;
        if let Some(kept) = self.kept.get_mut(name) {
            kept.used = self.turn;
            return kept.picture.clone();
        }
        let data = self.from.get(name)?.clone();
        self.kept.insert(name.into(), Kept { picture: None, bytes: 0, used: self.turn });
        let name = name.to_string();
        let work = off(move || {
            let picture = photo::read(&data).ok()?.usual().within(1600);
            let bytes = picture.pixels.as_raw().len();
            Some((drawn(picture.pixels), bytes))
        });
        cx.spawn(async move |this, cx| {
            let made = work.await;
            let _ = this.update(cx, |this, cx| {
                if let (Some((picture, bytes)), Some(kept)) = (made, this.kept.get_mut(&name)) {
                    (kept.picture, kept.bytes) = (Some(picture), bytes);
                }
                this.make_room(cx);
                cx.notify();
            });
        })
        .detach();
        None
    }

    fn make_room(&mut self, cx: &mut Context<Self>) {
        let mut all: usize = self.kept.values().map(|k| k.bytes).sum();
        while all > LIMIT {
            let oldest = self.kept.iter().filter(|(_, k)| k.bytes > 0).min_by_key(|(_, k)| k.used);
            let Some(name) = oldest.map(|(n, _)| n.clone()) else { break };
            let Some(gone) = self.kept.remove(&name) else { break };
            all -= gone.bytes;
            if let Some(picture) = gone.picture {
                cx.drop_image(picture, None);
            }
        }
    }
}

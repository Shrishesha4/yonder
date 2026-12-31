//! Small pictures of files. They are made in the background, newest wish first, and kept within a limit.

use crate::state::{off, yonder};
use gpui::*;
use std::collections::HashMap;
use std::sync::Arc;
use yonder_core::cache::Shelf;
use yonder_core::entry::Class;
use yonder_core::ssh::{Hub, Lane};
use yonder_core::{Entry, Location};

/// For tiles of the usual size, and for large ones
pub const USUAL: u32 = 192;
pub const LARGE: u32 = 512;
/// In memory, on top of what is on disk
const LIMIT: usize = 96_000_000;
/// Larger pictures aren't fetched from a server only to show them small.
const FROM_SERVER: u64 = 6_000_000;

type Key = (Location, i64, u64, u32);
type Raw = Option<(u32, u32, Vec<u8>)>;

struct Kept {
    picture: Option<Arc<RenderImage>>,
    bytes: usize,
    used: u64,
}

#[derive(Default)]
pub struct Thumbs {
    kept: HashMap<Key, Kept>,
    wanted: Vec<Key>,
    making: Vec<Key>,
    bytes: usize,
    turn: u64,
}

impl Global for Thumbs {}

pub fn shelf() -> Shelf {
    Shelf::new("thumbnails")
}

/// The picture if it is there. If not, it will be, soon, and then the window is drawn again.
pub fn get(place: &Location, entry: &Entry, class: Class, pixels: u32, cx: &mut App) -> Option<Arc<RenderImage>> {
    let far = place.source.is_remote() || place.source.is_root();
    let possible = match class {
        Class::Image => !far || entry.size <= FROM_SERVER,
        Class::Folder | Class::Plain | Class::Archive | Class::Disk | Class::Key | Class::Data | Class::Code => false,
        // The Mac can draw nearly anything.
        _ => cfg!(target_os = "macos") && !far,
    };
    if !possible || (entry.is_dir() && class != Class::App) {
        return None;
    }
    let key = (place.clone(), entry.modified, entry.size, pixels);
    let thumbs = cx.default_global::<Thumbs>();
    thumbs.turn += 1;
    if let Some(kept) = thumbs.kept.get_mut(&key) {
        kept.used = thumbs.turn;
        return kept.picture.clone();
    }
    if !thumbs.making.contains(&key) {
        thumbs.wanted.retain(|k| *k != key);
        thumbs.wanted.push(key);
        // What was scrolled past long ago isn't wanted any more.
        if thumbs.wanted.len() > 300 {
            thumbs.wanted.remove(0);
        }
        cx.defer(work);
    }
    None
}

fn work(cx: &mut App) {
    let hub = yonder(cx).hub.clone();
    loop {
        let thumbs = cx.default_global::<Thumbs>();
        if thumbs.making.len() >= 4 {
            return;
        }
        let Some(key) = thumbs.wanted.pop() else { return };
        thumbs.making.push(key.clone());
        let (hub, wish) = (hub.clone(), key.clone());
        let made = off(move || make(&hub, &wish));
        cx.spawn(async move |cx| {
            let made = made.await;
            cx.update(|cx| {
                keep(key, made, cx);
                work(cx);
            });
        })
        .detach();
    }
}

fn keep(key: Key, made: Raw, cx: &mut App) {
    let (picture, bytes) = match made {
        Some((w, h, data)) => (picture(w, h, data), (w * h * 4) as usize),
        None => (None, 0),
    };
    let thumbs = cx.default_global::<Thumbs>();
    thumbs.making.retain(|k| *k != key);
    thumbs.bytes += bytes;
    let used = thumbs.turn;
    thumbs.kept.insert(key, Kept { picture, bytes: bytes + 200, used });
    let mut gone = Vec::new();
    if thumbs.bytes > LIMIT {
        let mut by_age: Vec<(u64, Key)> = thumbs.kept.iter().map(|(k, v)| (v.used, k.clone())).collect();
        by_age.sort_by_key(|(used, _)| *used);
        for (_, key) in by_age {
            if thumbs.bytes <= LIMIT * 3 / 4 {
                break;
            }
            if let Some(old) = thumbs.kept.remove(&key) {
                thumbs.bytes = thumbs.bytes.saturating_sub(old.bytes);
                gone.extend(old.picture);
            }
        }
    }
    for picture in gone {
        cx.drop_image(picture, None);
    }
    cx.refresh_windows();
}

pub fn picture(w: u32, h: u32, bgra: Vec<u8>) -> Option<Arc<RenderImage>> {
    let buffer = image::RgbaImage::from_raw(w, h, bgra)?;
    Some(Arc::new(RenderImage::new(vec![image::Frame::new(buffer)])))
}

/// How many are in memory, and how large they are together.
pub fn used(cx: &App) -> (usize, usize) {
    cx.try_global::<Thumbs>().map_or((0, 0), |t| (t.kept.len(), t.bytes))
}

pub fn clear(cx: &mut App) {
    let old = std::mem::take(cx.default_global::<Thumbs>());
    for kept in old.kept.into_values() {
        if let Some(picture) = kept.picture {
            cx.drop_image(picture, None);
        }
    }
    cx.refresh_windows();
}

fn make(hub: &Hub, (place, modified, size, pixels): &Key) -> Raw {
    // The Mac keeps its own, so a second copy on disk would only take room.
    #[cfg(target_os = "macos")]
    if !place.source.is_remote() && !place.source.is_root() {
        return crate::mac::thumbnail(&place.path, *pixels);
    }
    let shelf = shelf();
    let key = Shelf::key(&[&place.to_string(), modified, size]);
    let kept = shelf.dir.join(if *pixels == USUAL { format!("{key}.png") } else { format!("{key}-{pixels}.png") });
    if let Ok(data) = std::fs::read(&kept) {
        // Reading it counts as using it.
        let _ = std::fs::File::options()
            .append(true)
            .open(&kept)
            .and_then(|f| f.set_modified(std::time::SystemTime::now()));
        return small(&data, *pixels).map(raw);
    }
    let fs = hub.fs(&place.source, Lane::Transfer).ok()?;
    let picture = small(&fs.read_range(&place.path, 0, *size as usize).ok()?, *pixels)?;
    let mut png = std::io::Cursor::new(Vec::new());
    if picture.write_to(&mut png, image::ImageFormat::Png).is_ok() && std::fs::create_dir_all(&shelf.dir).is_ok() {
        let _ = yonder_core::config::write_whole(&kept, png.get_ref());
    }
    Some(raw(picture))
}

/// Reads a picture safely: a small file can claim to be gigantic.
pub fn decode(data: &[u8]) -> Option<image::DynamicImage> {
    let mut reader = image::ImageReader::new(std::io::Cursor::new(data)).with_guessed_format().ok()?;
    let mut limits = image::Limits::default();
    (limits.max_image_width, limits.max_image_height) = (Some(20_000), Some(20_000));
    limits.max_alloc = Some(512 << 20);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().ok()?;
    let turned = image::ImageDecoder::orientation(&mut decoder).ok();
    let mut picture = image::DynamicImage::from_decoder(decoder).ok()?;
    if let Some(turned) = turned {
        picture.apply_orientation(turned);
    }
    Some(picture)
}

fn small(data: &[u8], pixels: u32) -> Option<image::DynamicImage> {
    let picture = decode(data)?;
    let large = picture.width() > pixels || picture.height() > pixels;
    Some(if large { picture.thumbnail(pixels, pixels) } else { picture })
}

/// In the order of colours the window wants.
pub fn raw(picture: image::DynamicImage) -> (u32, u32, Vec<u8>) {
    let picture = picture.into_rgba8();
    let (w, h) = picture.dimensions();
    let mut data = picture.into_raw();
    data.as_chunks_mut::<4>().0.iter_mut().for_each(|p| p.swap(0, 2));
    (w, h, data)
}

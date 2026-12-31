//! Makes new files out of pictures and films: other kinds, smaller ones, or only a part. The originals stay as they are.

use crate::folder::plain;
use crate::jobs::{self, How as Pace};
use crate::system;
use gpui::App;
use std::ffi::{OsStr, OsString};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use yonder_core::cache::Shelf;
use yonder_core::fs::{Ticker, is_stopped};
use yonder_core::ops::{Action, Choice, Outcome, Progress, Task as Order, free_name};
use yonder_core::ssh::{Hub, Lane};
use yonder_core::{Fs, Location, Source, text};
use yonder_media::film::{self, Recipe};
use yonder_media::photo::{self, Edits, Picture, Save};

#[derive(Clone)]
pub enum How {
    Photo(Edits, Save),
    Film(Recipe),
}

#[derive(Clone)]
pub struct Item {
    pub place: Location,
    pub how: How,
    /// The picture, if it was read already
    pub picture: Option<Arc<Picture>>,
}

/// Pictures larger than this are surely something else.
pub const LARGEST_PICTURE: u64 = 1 << 30;

impl How {
    fn ending(&self) -> &'static str {
        match self {
            How::Photo(_, save) => save.format.ending(),
            How::Film(recipe) => recipe.kind.ending(),
        }
    }

    fn name(&self) -> &'static str {
        match self {
            How::Photo(_, save) => save.format.name(),
            How::Film(recipe) => recipe.kind.name(),
        }
    }
}

/// `Dusk.webm` made into an MP4 is `Dusk.mp4`. One that stays what it is keeps its own way of writing the ending.
fn new_name(old: &OsStr, how: &How) -> OsString {
    let path = Path::new(old);
    let ending = path.extension().unwrap_or_default().to_string_lossy();
    let same = match how {
        How::Photo(_, save) => photo::Format::of(&ending) == Some(save.format),
        How::Film(recipe) => ending.eq_ignore_ascii_case(recipe.kind.ending()),
    };
    if same { old.to_os_string() } else { path.with_extension(how.ending()).into_os_string() }
}

/// Starts it. Without `into`, each one is put next to its original.
pub fn start(items: Vec<Item>, into: Option<Location>, cx: &mut App) {
    let Some(first) = items.first() else { return };
    let title = match &items[..] {
        [one] => format!("Making {} of “{}”", one.how.name(), one.place.name()),
        many => format!("Converting {}", text::items(many.len())),
    };
    let target = move |place: &Location| into.clone().or_else(|| place.parent());
    let mut changed: Vec<Location> = items.iter().filter_map(|i| target(&i.place)).collect();
    changed.sort();
    changed.dedup();
    if changed.is_empty() {
        changed.extend(first.place.parent());
    }
    // One film keeps the whole computer busy, pictures don't.
    let films = items.iter().any(|i| matches!(i.how, How::Film(_)));
    let threads = std::thread::available_parallelism().map_or(2, |n| (n.get() / 2).clamp(1, 4));
    let threads = if films { 1 } else { threads.min(items.len()) };
    let (count, then_target) = (items.len(), target.clone());
    let work = move |hub: &Hub, progress: &Progress| {
        let (next, outcome, sizes) = (AtomicUsize::new(0), Mutex::new(Outcome::default()), Mutex::new((0_u64, 0_u64)));
        let run = || {
            while let Some(item) = items.get(next.fetch_add(1, Relaxed)) {
                let into = target(&item.place).ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput));
                let made = into.and_then(|into| make(hub, item, &into, progress));
                let mut outcome = outcome.lock().unwrap_or_else(|e| e.into_inner());
                match made {
                    Ok((place, was, now)) => {
                        outcome.done.push((item.place.clone(), Some(place)));
                        let mut sizes = sizes.lock().unwrap_or_else(|e| e.into_inner());
                        *sizes = (sizes.0 + was, sizes.1 + now);
                        progress.files.fetch_add(1, Relaxed);
                    }
                    Err(e) if is_stopped(&e) => return outcome.stopped = true,
                    Err(e) => outcome.problems.push((item.place.clone(), plain(&e))),
                }
                // The next one counts from the start.
                progress.ticker.bytes.store(0, Relaxed);
            }
        };
        std::thread::scope(|scope| {
            (1..threads).for_each(|_| _ = scope.spawn(run));
            run();
        });
        let outcome = outcome.into_inner().unwrap_or_else(|e| e.into_inner());
        let (was, now) = sizes.into_inner().unwrap_or_else(|e| e.into_inner());
        let what = match &outcome.done[..] {
            [(_, Some(one))] => format!("“{}”", one.name()),
            many => text::items(many.len()),
        };
        (outcome, format!("Made {what}: {}, and it was {}", text::size(now), text::size(was)))
    };
    let then = move |outcome: &Outcome, cx: &mut App| {
        // What belongs on a server was made here, and is now sent there.
        let mut sent: Vec<(Location, Vec<Location>)> = Vec::new();
        for (from, made) in &outcome.done {
            let (Some(into), Some(made)) = (then_target(from), made) else { continue };
            if into.source == Source::LOCAL {
                continue;
            }
            match sent.iter_mut().find(|(to, _)| *to == into) {
                Some((_, all)) => all.push(made.clone()),
                None => sent.push((into, vec![made.clone()])),
            }
        }
        for (into, made) in sent {
            let how = Pace { always: Some(Choice::KeepBoth), ..Default::default() };
            jobs::start_how(Order::new(Action::Move, made, Some(into)), how, cx);
        }
    };
    jobs::start_making(title, count, changed, work, then, cx);
}

/// A folder of its own for something that is only passing through
fn passing() -> io::Result<PathBuf> {
    let shelf = system::server_files();
    system::private_dir(&shelf.dir)?;
    let unique = format!("{:?}{:?}", std::time::SystemTime::now(), std::thread::current().id());
    let dir = shelf.dir.join(Shelf::key(&[&unique]));
    system::private_dir(&dir)?;
    Ok(dir)
}

/// Removes a folder with what is in it, once it is done with. Only for those made by `passing`.
struct Passing(PathBuf);
impl Drop for Passing {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Makes one, and tells where it is, how large the original is and how large this one.
fn make(hub: &Hub, item: &Item, into: &Location, progress: &Progress) -> io::Result<(Location, u64, u64)> {
    let ticker = &progress.ticker;
    ticker.check()?;
    let fs = hub.fs(&item.place.source, Lane::Transfer)?;
    let was = fs.stat(&item.place.path, true)?.size;
    let to = hub.fs(&into.source, Lane::Transfer)?;
    if to.read_only() {
        return Err(io::Error::other(format!("{} is read-only", into.source.label())));
    }
    let name = new_name(item.place.path.file_name().unwrap_or_default(), &item.how);
    let here = into.source == Source::LOCAL;
    let dir = if here { into.path.clone() } else { passing()? };
    // Under another name until it is complete
    let part = {
        let key =
            Shelf::key(&[&item.place.to_string(), &dir.to_string_lossy(), &format!("{:?}", std::time::Instant::now())]);
        dir.join(format!(".yonder-{}.{}", &key[..16], item.how.ending()))
    };
    let result = write(&*fs, item, was, &part, progress)
        .and_then(|_| Ok(std::fs::metadata(&part)?.len()))
        .and_then(|size| Ok((settle(hub, &part, &dir.join(&name))?, was, size)));
    if result.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    result
}

/// Gives it its own name, or the next one that is free.
fn settle(hub: &Hub, part: &Path, to: &Path) -> io::Result<Location> {
    let fs = hub.fs(&Source::LOCAL, Lane::Transfer)?;
    let mut name = to.to_path_buf();
    for _ in 0..100 {
        match fs.rename(part, &name, false) {
            // Several at once may want the same name.
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => name = free_name(&*fs, to, false)?,
            other => return other.map(|_| Location::local(&name)),
        }
    }
    Err(io::ErrorKind::AlreadyExists.into())
}

fn write(fs: &dyn Fs, item: &Item, size: u64, part: &Path, progress: &Progress) -> io::Result<()> {
    let ticker = &progress.ticker;
    match &item.how {
        How::Photo(edits, save) => {
            let picture = match &item.picture {
                Some(picture) => picture.clone(),
                None => Arc::new(photo::read(&whole(fs, &item.place.path, size, ticker)?)?),
            };
            std::fs::write(part, photo_file(&picture, edits, save, ticker)?)
        }
        How::Film(recipe) => {
            if item.place.source == Source::LOCAL {
                return film::make(&item.place.path, part, recipe, ticker);
            }
            // The makers of films need a file that is here.
            let dir = Passing(passing()?);
            let copy = dir.0.join(item.place.path.file_name().unwrap_or(OsStr::new("film")));
            let mut from = fs.reader(&item.place.path)?;
            let mut to = std::fs::File::create_new(&copy)?;
            let (mut buffer, mut got) = (vec![0; 1 << 20], 0);
            loop {
                ticker.check()?;
                let n = from.read(&mut buffer)?;
                if n == 0 {
                    break;
                }
                to.write_all(&buffer[..n])?;
                got += n as u64;
                let so_far = format!("Fetching “{}”: {} of {}", item.place.name(), text::size(got), text::size(size));
                *progress.note.lock() = Some(so_far);
            }
            *progress.note.lock() = None;
            film::make(&copy, part, recipe, ticker)
        }
    }
}

/// The changed picture as a file
pub fn photo_file(picture: &Picture, edits: &Edits, save: &Save, ticker: &Ticker) -> io::Result<Vec<u8>> {
    if *edits == Edits::default() {
        return photo::write(picture, save, ticker);
    }
    photo::write(&edits.apply(picture), save, ticker)
}

pub fn whole(fs: &dyn Fs, path: &Path, size: u64, ticker: &Ticker) -> io::Result<Vec<u8>> {
    if size > LARGEST_PICTURE {
        return Err(io::Error::other("It is too large for a picture"));
    }
    let mut data = Vec::with_capacity(size as usize);
    let mut from = fs.reader(path)?.take(LARGEST_PICTURE);
    while from.by_ref().take(4 << 20).read_to_end(&mut data)? > 0 {
        ticker.check()?;
    }
    Ok(data)
}

#[cfg(test)]
mod tests {
    use super::*;
    use yonder_core::ssh::Options;
    use yonder_media::photo::Format;

    fn save(format: Format) -> How {
        How::Photo(Edits::default(), Save::new(format))
    }

    #[test]
    fn names_change_only_with_the_kind() {
        let name = |old: &str, how: &How| new_name(OsStr::new(old), how).to_string_lossy().into_owned();
        assert_eq!(name("a.JPEG", &save(Format::Jpeg)), "a.JPEG");
        assert_eq!(name("a.b.png", &save(Format::Webp)), "a.b.webp");
        let film = |kind| How::Film(Recipe::new(kind, film::Quality::Medium));
        assert_eq!(name("a.webm", &film(film::Kind::Hevc)), "a.mp4");
        assert_eq!(name("a.MOV", &film(film::Kind::Mov)), "a.MOV");
        assert_eq!(name("plain", &film(film::Kind::Gif)), "plain.gif");
    }

    #[test]
    fn nothing_that_is_there_is_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let picture = image::RgbaImage::from_fn(40, 30, |x, y| image::Rgba([x as u8 * 6, y as u8 * 8, 90, 255]));
        picture.save(dir.path().join("a.png")).unwrap();
        std::fs::write(dir.path().join("a.jpg"), "something else").unwrap();
        let hub = Hub::new(Options::default(), Arc::new(|_| None));
        let item =
            |name: &str| Item { place: Location::local(dir.path().join(name)), how: save(Format::Jpeg), picture: None };
        let progress = Progress::default();
        let into = Location::local(dir.path());
        let (made, was, now) = make(&hub, &item("a.png"), &into, &progress).unwrap();
        assert_eq!(made.name(), "a copy.jpg");
        assert_eq!(was, std::fs::metadata(dir.path().join("a.png")).unwrap().len());
        assert_eq!(now, std::fs::metadata(&made.path).unwrap().len());
        assert_eq!(std::fs::read(dir.path().join("a.jpg")).unwrap(), b"something else");
        assert_eq!(photo::read(&std::fs::read(&made.path).unwrap()).unwrap().size(), (40, 30));
        assert!(make(&hub, &item("a.jpg"), &into, &progress).is_err(), "that isn't a picture");
        progress.ticker.stop.store(true, Relaxed);
        assert!(is_stopped(&make(&hub, &item("a.png"), &into, &progress).unwrap_err()));
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 3, "nothing incomplete stays");
    }
}

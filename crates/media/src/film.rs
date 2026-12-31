//! Films and sounds: what they are, single pictures of them, and making them shorter, smaller or something else.

use crate::{bad, ffmpeg};
use image::RgbaImage;
use std::io;
use std::path::Path;
use yonder_core::fs::Ticker;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Info {
    pub seconds: f64,
    /// As it is shown, so already turned. None for sounds
    pub size: Option<(u32, u32)>,
    /// Pictures per second
    pub rate: f32,
    /// How it is packed, such as H.264
    pub video: String,
    pub audio: String,
}

impl Info {
    pub fn has_sound(&self) -> bool {
        !self.audio.is_empty()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// H.264, which everything plays
    Mp4,
    /// About half as large, for devices of the last ten years
    Hevc,
    Mov,
    Webm,
    Mkv,
    Gif,
    M4a,
    Mp3,
    Wav,
}

impl Kind {
    pub const ALL: &[Kind] =
        &[Kind::Mp4, Kind::Hevc, Kind::Mov, Kind::Webm, Kind::Mkv, Kind::Gif, Kind::M4a, Kind::Mp3, Kind::Wav];

    pub fn name(self) -> &'static str {
        match self {
            Kind::Mp4 => "MP4",
            Kind::Hevc => "MP4 (HEVC)",
            Kind::Mov => "MOV",
            Kind::Webm => "WebM",
            Kind::Mkv => "MKV",
            Kind::Gif => "GIF",
            Kind::M4a => "M4A",
            Kind::Mp3 => "MP3",
            Kind::Wav => "WAV",
        }
    }

    pub fn ending(self) -> &'static str {
        match self {
            Kind::Mp4 | Kind::Hevc => "mp4",
            Kind::Mov => "mov",
            Kind::Webm => "webm",
            Kind::Mkv => "mkv",
            Kind::Gif => "gif",
            Kind::M4a => "m4a",
            Kind::Mp3 => "mp3",
            Kind::Wav => "wav",
        }
    }

    pub fn is_sound(self) -> bool {
        matches!(self, Kind::M4a | Kind::Mp3 | Kind::Wav)
    }

    /// Whether only ffmpeg can make it
    pub fn needs_ffmpeg(self) -> bool {
        !cfg!(target_os = "macos") || matches!(self, Kind::Webm | Kind::Mkv | Kind::Mp3 | Kind::Wav)
    }

    /// The kind that can hold what is in a file as it is
    pub fn like(ending: &str) -> Kind {
        match ending.to_lowercase().as_str() {
            "mov" => Kind::Mov,
            "mkv" | "avi" | "wmv" | "flv" | "mpg" | "mpeg" => Kind::Mkv,
            "webm" => Kind::Webm,
            "m4a" | "aac" => Kind::M4a,
            "mp3" => Kind::Mp3,
            "wav" => Kind::Wav,
            _ => Kind::Mp4,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Quality {
    /// Nothing is packed again. Quick, and loses nothing
    Same,
    /// As large as it is
    High,
    /// At most 1080 lines
    Medium,
    /// At most 720 lines
    Small,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Recipe {
    pub kind: Kind,
    pub quality: Quality,
    /// Seconds from the start
    pub from: f64,
    pub to: Option<f64>,
    pub mute: bool,
    /// At most this many bytes
    pub limit: Option<u64>,
    /// How much of its width and height stays, for the smallest ones
    part: f32,
}

impl Recipe {
    pub fn new(kind: Kind, quality: Quality) -> Self {
        Self { kind, quality, from: 0., to: None, mute: false, limit: None, part: 1. }
    }

    /// How long the result is
    pub fn seconds(&self, whole: f64) -> f64 {
        (self.to.unwrap_or(whole).min(whole) - self.from).max(0.)
    }

    /// The size of the result
    pub fn size(&self, (w, h): (u32, u32)) -> (u32, u32) {
        let lines = match (self.kind, self.quality) {
            (Kind::Gif, Quality::Small) => 320,
            (Kind::Gif, _) => 480,
            (_, Quality::Medium) => 1080,
            (_, Quality::Small) => 720,
            _ => u32::MAX,
        };
        let part = (lines as f64 / w.min(h).max(1) as f64).min(1.) * self.part as f64;
        if part == 1. {
            return (w, h);
        }
        let part = |n: u32| ((n as f64 * part / 2.).round() as u32 * 2).max(2);
        (part(w), part(h))
    }
}

/// Bytes for a second of sound
pub(crate) const SOUND: u64 = 16_000;

pub const NEEDS_FFMPEG: &str = "This needs ffmpeg, a free program that isn't installed on this computer";

/// Whether the system itself can read this film
#[cfg(target_os = "macos")]
fn is_for_system(path: &Path) -> bool {
    crate::apple::film::opens(path)
}

pub fn info(path: &Path) -> io::Result<Info> {
    #[cfg(target_os = "macos")]
    if let Some(info) = crate::apple::film::info(path) {
        return Ok(info);
    }
    ffmpeg::info(path)
}

/// Pictures at these times, at most this high. They are given one after the other as they are made.
pub fn frames(path: &Path, times: &[f64], height: u32, each: &mut dyn FnMut(usize, RgbaImage)) -> io::Result<()> {
    #[cfg(target_os = "macos")]
    if is_for_system(path) {
        return crate::apple::film::frames(path, times, height, each);
    }
    ffmpeg::frames(path, times, height, each)
}

/// The picture that comes with a song, as a file
pub fn cover(path: &Path) -> Option<Vec<u8>> {
    #[cfg(target_os = "macos")]
    if is_for_system(path) {
        return crate::apple::film::cover(path);
    }
    ffmpeg::cover(path)
}

/// Makes a new file. `to` must not be there yet. The ticker counts to a thousand.
pub fn make(from: &Path, to: &Path, how: &Recipe, ticker: &Ticker) -> io::Result<()> {
    if to.exists() {
        return Err(io::ErrorKind::AlreadyExists.into());
    }
    let info = info(from)?;
    if how.kind.is_sound() && !info.has_sound() {
        return Err(bad("There is no sound in it"));
    }
    if !how.kind.is_sound() && info.size.is_none() {
        return Err(bad("There are no pictures in it"));
    }
    if how.seconds(info.seconds) < 0.05 {
        return Err(bad("There is nothing left of it"));
    }
    let made = within_limit(from, to, how, &info, ticker);
    if made.is_err() {
        let _ = std::fs::remove_file(to);
    }
    made
}

/// A limit is only a wish for the encoders, so what comes out is looked at, and made again if it is too much, or much
/// less than it may be.
fn within_limit(from: &Path, to: &Path, how: &Recipe, info: &Info, ticker: &Ticker) -> io::Result<()> {
    let Some(limit) = how.limit else { return attempt(from, to, how, info, ticker) };
    let kept = to.with_extension(format!("fits.{}", how.kind.ending()));
    let mut now = *how;
    let (mut fits, mut last) = (0, u64::MAX);
    let mut result = Ok(());
    for _ in 0..6 {
        result = attempt(from, to, &now, info, ticker);
        if result.is_err() {
            break;
        }
        let (size, wish) = (std::fs::metadata(to)?.len(), now.limit.unwrap_or(limit));
        if size <= limit && size > fits {
            fits = size;
            std::fs::rename(to, &kept)?;
        } else {
            std::fs::remove_file(to)?;
        }
        // As it is, or close enough
        if size <= limit && (now.quality == Quality::Same || size > limit / 10 * 7) || size.abs_diff(last) < 1000 {
            break;
        }
        // Without packing it again there is nothing to choose.
        if now.quality == Quality::Same {
            now.quality = Quality::High;
        } else if size > limit && wish < limit / 5 * 3 {
            // It was asked for much less already. Pictures full of detail only get lighter by getting smaller.
            now.part = (now.part * (limit as f32 * 0.8 / size as f32).sqrt()).clamp(0.1, 0.9);
            now.limit = Some(limit / 10 * 9);
        } else {
            let wanted = wish as f64 * (limit as f64 * 0.92 / size as f64).clamp(0.2, 2.5);
            now.limit = Some(wanted.clamp(limit as f64 / 20., limit as f64 * 3.) as u64);
        }
        last = size;
    }
    if fits > 0 && ticker.check().is_ok() {
        return std::fs::rename(&kept, to);
    }
    let _ = std::fs::remove_file(&kept);
    result.and(Err(bad("It can't be made that small")))
}

fn attempt(from: &Path, to: &Path, how: &Recipe, info: &Info, ticker: &Ticker) -> io::Result<()> {
    ticker.bytes.store(0, std::sync::atomic::Ordering::Relaxed);
    #[cfg(target_os = "macos")]
    if !how.kind.needs_ffmpeg() && is_for_system(from) {
        return match how.kind {
            Kind::Gif => gif(from, to, how, info, ticker),
            _ => crate::apple::film::make(from, to, how, info, ticker),
        };
    }
    ffmpeg::make(from, to, how, info, ticker)
}

/// Pictures per second in a GIF
pub(crate) const GIF_RATE: f64 = 12.;

#[cfg(target_os = "macos")]
fn gif(from: &Path, to: &Path, how: &Recipe, info: &Info, ticker: &Ticker) -> io::Result<()> {
    use image::codecs::gif::{GifEncoder, Repeat};
    use std::sync::atomic::Ordering::Relaxed;
    let count = (how.seconds(info.seconds) * GIF_RATE).ceil().max(1.) as usize;
    if count > 3000 {
        return Err(bad("A GIF can't be longer than four minutes. Choose a part of it"));
    }
    let times: Vec<f64> = (0..count).map(|i| how.from + i as f64 / GIF_RATE).collect();
    let (_, height) = how.size(info.size.unwrap_or((640, 480)));
    let mut encoder = GifEncoder::new_with_speed(io::BufWriter::new(std::fs::File::create_new(to)?), 10);
    encoder.set_repeat(Repeat::Infinite).map_err(bad)?;
    let mut problem = None;
    let pause = image::Delay::from_numer_denom_ms(1000, GIF_RATE as u32);
    frames(from, &times, height, &mut |i, picture| {
        if problem.is_none() && ticker.check().is_ok() {
            problem = encoder.encode_frame(image::Frame::from_parts(picture, 0, 0, pause)).err();
            ticker.bytes.store((i as u64 + 1) * 1000 / count as u64, Relaxed);
        }
    })?;
    ticker.check()?;
    problem.map_or(Ok(()), |e| Err(bad(e)))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::process::Command;
    use std::sync::atomic::Ordering::Relaxed;

    /// Makes a film with ffmpeg, or none if that isn't installed.
    pub fn sample(dir: &Path, name: &str, args: &[&str]) -> Option<PathBuf> {
        let path = dir.join(name);
        let done = Command::new(ffmpeg::program()?)
            .args(["-v", "error", "-f", "lavfi", "-i", "testsrc2=size=640x360:rate=25:duration=4"])
            .args(["-f", "lavfi", "-i", "sine=frequency=440:duration=4"])
            .args(["-pix_fmt", "yuv420p", "-shortest"])
            .args(args)
            .arg(&path)
            .status();
        assert!(done.unwrap().success());
        Some(path)
    }

    fn near(a: f64, b: f64, most: f64) {
        assert!((a - b).abs() <= most, "{a} isn't near {b}");
    }

    #[test]
    fn sizes_keep_their_shape() {
        let medium = Recipe::new(Kind::Mp4, Quality::Medium);
        assert_eq!(medium.size((3840, 2160)), (1920, 1080));
        assert_eq!(medium.size((2160, 3840)), (1080, 1920));
        assert_eq!(medium.size((640, 480)), (640, 480));
        assert_eq!(Recipe::new(Kind::Mp4, Quality::High).size((3840, 2160)), (3840, 2160));
        assert_eq!(Recipe { from: 1., to: Some(9.), ..medium }.seconds(5.), 4.);
    }

    #[test]
    fn cuts_shrinks_and_converts() {
        let dir = tempfile::tempdir().unwrap();
        let Some(film) = sample(dir.path(), "a.mp4", &["-c:v", "libx264", "-c:a", "aac"]) else { return };
        let info = super::info(&film).unwrap();
        assert_eq!((info.size, info.video.as_str(), info.audio.as_str()), (Some((640, 360)), "H.264", "AAC"));
        near(info.seconds, 4., 0.1);
        near(info.rate as f64, 25., 0.1);

        let mut pictures = Vec::new();
        frames(&film, &[0., 2., 3.5], 90, &mut |i, p| pictures.push((i, p.dimensions()))).unwrap();
        assert_eq!(pictures, [(0, (160, 90)), (1, (160, 90)), (2, (160, 90))]);

        let cut = |kind, quality| Recipe { from: 1., to: Some(3.), ..Recipe::new(kind, quality) };
        let mut kinds = vec![
            (cut(Kind::Mp4, Quality::Same), "H.264"),
            (cut(Kind::Mp4, Quality::Small), "H.264"),
            (cut(Kind::Hevc, Quality::Medium), "HEVC"),
            (cut(Kind::Mov, Quality::High), "H.264"),
            (cut(Kind::Webm, Quality::Small), "VP9"),
            (cut(Kind::Mkv, Quality::Same), "H.264"),
            (cut(Kind::M4a, Quality::High), ""),
            (cut(Kind::Mp3, Quality::High), ""),
            (cut(Kind::Wav, Quality::High), ""),
        ];
        kinds.push((Recipe { mute: true, ..kinds[0].0 }, "H.264"));
        kinds.push((Recipe { mute: true, ..kinds[2].0 }, "HEVC"));
        for (at, (how, video)) in kinds.into_iter().enumerate() {
            let to = dir.path().join(format!("{at}.{}", how.kind.ending()));
            let ticker = Ticker::default();
            make(&film, &to, &how, &ticker).unwrap_or_else(|e| panic!("{how:?}: {e}"));
            let made = super::info(&to).unwrap();
            assert_eq!((made.video.as_str(), made.has_sound()), (video, !how.mute), "{how:?}");
            // Without packing it again, a film can only start where a whole picture is.
            near(made.seconds, 2., if how.quality == Quality::Same { 1.2 } else { 0.15 });
            assert_eq!(ticker.bytes.load(Relaxed), 1000);
            assert!(make(&film, &to, &how, &ticker).is_err(), "writes over nothing");
        }
        let gif = dir.path().join("a.gif");
        make(&film, &gif, &Recipe { to: Some(1.), ..Recipe::new(Kind::Gif, Quality::Small) }, &Ticker::default())
            .unwrap();
        assert_eq!(crate::photo::read(&std::fs::read(gif).unwrap()).unwrap().size(), (568, 320));
    }

    #[test]
    fn reads_what_the_system_cannot() {
        let dir = tempfile::tempdir().unwrap();
        let args = ["-c:v", "libvpx-vp9", "-deadline", "realtime", "-cpu-used", "8", "-c:a", "libopus"];
        let Some(film) = sample(dir.path(), "-odd name'.webm", &args) else { return };
        let info = super::info(&film).unwrap();
        assert_eq!((info.size, info.video.as_str(), info.audio.as_str()), (Some((640, 360)), "VP9", "Opus"));
        let to = dir.path().join("out.mp4");
        make(&film, &to, &Recipe::new(Kind::Mp4, Quality::High), &Ticker::default()).unwrap();
        assert_eq!(super::info(&to).unwrap().video, "H.264");
    }

    #[test]
    fn keeps_to_a_limit_and_stops() {
        let dir = tempfile::tempdir().unwrap();
        let args = ["-vf", "noise=alls=60:allf=t", "-c:v", "libx264", "-preset", "ultrafast", "-b:v", "20M"];
        let Some(film) = sample(dir.path(), "noise.mp4", &args) else { return };
        assert!(std::fs::metadata(&film).unwrap().len() > 3_000_000);
        for kind in [Kind::Mp4, Kind::Hevc] {
            let to = dir.path().join(format!("{kind:?}.mp4"));
            let how = Recipe { limit: Some(700_000), ..Recipe::new(kind, Quality::Medium) };
            make(&film, &to, &how, &Ticker::default()).unwrap();
            let size = std::fs::metadata(&to).unwrap().len();
            assert!(size <= 700_000 && size > 250_000, "{kind:?}: {size}");
        }
        // Held upright, as phones do: packed lying down, and turned when it is shown
        let upright = dir.path().join("upright.mp4");
        let turned = Command::new(ffmpeg::program().unwrap())
            .args(["-v", "error", "-display_rotation", "90", "-i"])
            .arg(&film)
            .args(["-c", "copy"])
            .arg(&upright)
            .status();
        assert!(turned.unwrap().success() && info(&upright).unwrap().size == Some((360, 640)));
        for limit in [None, Some(900_000)] {
            let to = dir.path().join(format!("small-{}.mp4", limit.is_some()));
            let how = Recipe { limit, ..Recipe::new(Kind::Hevc, Quality::Small) };
            make(&upright, &to, &how, &Ticker::default()).unwrap();
            let made = info(&to).unwrap();
            assert_eq!((made.size, made.has_sound()), (Some((360, 640)), true));
        }
        let stopped = Ticker::default();
        stopped.stop.store(true, Relaxed);
        for kind in [Kind::Mp4, Kind::Webm, Kind::Gif] {
            let to = dir.path().join(format!("stopped.{}", kind.ending()));
            let e = make(&film, &to, &Recipe::new(kind, Quality::High), &stopped).unwrap_err();
            assert!(yonder_core::fs::is_stopped(&e) && !to.exists(), "{kind:?}: {e}");
        }
    }

    #[test]
    fn says_what_is_wrong() {
        let dir = tempfile::tempdir().unwrap();
        let no = dir.path().join("no.mp4");
        std::fs::write(&no, "not a film").unwrap();
        assert!(info(&no).is_err());
        assert!(info(&dir.path().join("missing.mp4")).is_err());
        let Some(quiet) = sample(dir.path(), "quiet.mp4", &["-an"]) else { return };
        let to = dir.path().join("x.m4a");
        let e = make(&quiet, &to, &Recipe::new(Kind::M4a, Quality::High), &Ticker::default()).unwrap_err();
        assert!(e.to_string().contains("no sound"));
    }
}

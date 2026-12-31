//! ffmpeg, where it is installed, for what the system itself can't read or write.

use crate::bad;
use crate::film::{GIF_RATE, Info, Kind, NEEDS_FFMPEG, Quality, Recipe, SOUND};
use image::RgbaImage;
use std::ffi::OsString;
use std::io::{self, BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::OnceLock;
use std::sync::atomic::Ordering::Relaxed;
use yonder_core::fs::Ticker;
use yonder_core::programs;

pub fn program() -> Option<PathBuf> {
    programs::find("ffmpeg")
}

/// It takes some names for something else, such as a list of films or an address. This one only means a file.
fn plain(path: &Path) -> OsString {
    let mut out = OsString::from("file:");
    out.push(path);
    out
}

fn command(name: &str) -> io::Result<Command> {
    let program =
        programs::find(name).ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, NEEDS_FFMPEG.to_string()))?;
    let mut command = Command::new(program);
    command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    // Some films name other files or addresses to read. Only the file itself may be read.
    command.args(["-v", "error", "-protocol_whitelist", "file,pipe"]);
    Ok(command)
}

/// What it said last, without where in the program that was
fn complaint(text: &str) -> io::Error {
    let line = text.lines().rfind(|l| !l.trim().is_empty()).unwrap_or("ffmpeg didn't say why");
    let line = line.rsplit_once("] ").map_or(line, |(_, l)| l);
    bad(format!("It can't be read or made: {}", line.trim()))
}

fn name_of(codec: &str) -> String {
    match codec {
        "h264" => "H.264",
        "hevc" => "HEVC",
        "vp8" => "VP8",
        "vp9" => "VP9",
        "av1" => "AV1",
        "prores" => "ProRes",
        "mpeg4" => "MPEG-4",
        "mpeg2video" => "MPEG-2",
        "aac" => "AAC",
        "opus" => "Opus",
        "mp3" => "MP3",
        "flac" => "FLAC",
        "vorbis" => "Vorbis",
        "ac3" => "AC-3",
        "eac3" => "E-AC-3",
        pcm if pcm.starts_with("pcm_") => "PCM",
        other => return other.to_uppercase(),
    }
    .into()
}

pub fn info(path: &Path) -> io::Result<Info> {
    let out =
        command("ffprobe")?.args(["-show_streams", "-show_format", "-of", "json", "-i"]).arg(plain(path)).output()?;
    if !out.status.success() {
        return Err(complaint(&String::from_utf8_lossy(&out.stderr)));
    }
    let all: serde_json::Value = serde_json::from_slice(&out.stdout).map_err(bad)?;
    let mut info = Info {
        seconds: all["format"]["duration"].as_str().and_then(|s| s.parse().ok()).unwrap_or(0.),
        ..Default::default()
    };
    for stream in all["streams"].as_array().into_iter().flatten() {
        let codec = stream["codec_name"].as_str().unwrap_or("?");
        match stream["codec_type"].as_str() {
            // The cover of a song is a film of one picture.
            Some("video") if stream["disposition"]["attached_pic"] != 1 && info.size.is_none() => {
                let side = |n: &str| stream[n].as_u64().unwrap_or(0) as u32;
                let (w, h) = (side("width"), side("height"));
                let turned = stream["side_data_list"].as_array().into_iter().flatten();
                let turned = turned.filter_map(|d| d["rotation"].as_i64()).any(|r| r.rem_euclid(180) == 90);
                info.size = Some(if turned { (h, w) } else { (w, h) });
                info.video = name_of(codec);
                info.rate = stream["avg_frame_rate"]
                    .as_str()
                    .and_then(|r| r.split_once('/'))
                    .and_then(|(a, b)| Some(a.parse::<f32>().ok()? / b.parse::<f32>().ok()?))
                    .filter(|r| r.is_finite())
                    .unwrap_or(0.);
            }
            Some("audio") if info.audio.is_empty() => info.audio = name_of(codec),
            _ => {}
        }
    }
    if info.size.is_none() && info.audio.is_empty() {
        return Err(bad("There is neither a film nor sound in it"));
    }
    Ok(info)
}

pub fn frames(path: &Path, times: &[f64], height: u32, each: &mut dyn FnMut(usize, RgbaImage)) -> io::Result<()> {
    for (i, time) in times.iter().enumerate() {
        let out = command("ffmpeg")?
            .args(["-ss", &format!("{time:.3}"), "-i"])
            .arg(plain(path))
            .args(["-frames:v", "1", "-vf", &format!("scale=-2:'min({height},ih)'")])
            .args(["-f", "image2pipe", "-c:v", "png", "-"])
            .output()?;
        // At the very end there may be no picture any more.
        if out.stdout.is_empty() {
            if out.status.success() {
                continue;
            }
            return Err(complaint(&String::from_utf8_lossy(&out.stderr)));
        }
        each(i, crate::photo::read(&out.stdout)?.pixels);
    }
    Ok(())
}

/// The picture that comes with a song. There is none in most of them.
pub fn cover(path: &Path) -> Option<Vec<u8>> {
    let out = command("ffmpeg")
        .ok()?
        .arg("-i")
        .arg(plain(path))
        .args(["-map", "0:v:0", "-frames:v", "1", "-f", "image2pipe", "-c:v", "png", "-"])
        .output()
        .ok()?;
    (out.status.success() && !out.stdout.is_empty()).then_some(out.stdout)
}

pub struct Play {
    pub at: f64,
    /// Size and number per second. None for sounds
    pub pictures: Option<((u32, u32), f32)>,
    /// None if nothing is to be heard
    pub volume: Option<f32>,
    pub speed: f32,
    /// Only one picture, and nothing more
    pub one: bool,
}

/// Starts a run that writes plain pictures as fast as the film goes, and plays its sound.
pub fn play(path: &Path, how: &Play) -> io::Result<Child> {
    let mut command = command("ffmpeg")?;
    command.stderr(Stdio::null());
    if !how.one {
        command.args(["-readrate", &how.speed.to_string()]);
    }
    command.args(["-ss", &format!("{:.3}", how.at), "-i"]).arg(plain(path));
    if let Some(((w, h), rate)) = how.pictures {
        let filter = format!("setpts=PTS/{},scale={w}:{h}", how.speed);
        command.args(["-map", "0:V:0", "-vf", &filter, "-pix_fmt", "bgra", "-f", "rawvideo"]);
        if how.one {
            command.args(["-frames:v", "1"]);
        } else {
            command.args(["-fps_mode", "cfr", "-r", &rate.to_string()]);
        }
        command.arg("pipe:1");
    }
    if let Some(volume) = how.volume {
        let mut filter = format!("volume={volume:.2}");
        if how.speed != 1. {
            filter += &format!(",atempo={:.2}", how.speed.max(0.5));
        }
        command.args(["-map", "0:a:0", "-af", &filter]);
        match () {
            _ if cfg!(target_os = "macos") => command.args(["-f", "audiotoolbox", "-"]),
            _ if can_play("pulse") => command.args(["-f", "pulse", "Yonder"]),
            _ => command.args(["-f", "alsa", "default"]),
        };
    }
    command.spawn()
}

/// Whether it can send sound to this kind of speaker
fn can_play(to: &str) -> bool {
    static ALL: OnceLock<String> = OnceLock::new();
    let all = ALL.get_or_init(|| {
        let out = command("ffmpeg").and_then(|mut c| c.arg("-devices").output());
        out.map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default()
    });
    all.lines().any(|l| l.split_whitespace().take(2).any(|w| w == to))
}

/// Whether this ffmpeg was built with an encoder
fn can(encoder: &str) -> bool {
    static ALL: OnceLock<String> = OnceLock::new();
    let all = ALL.get_or_init(|| {
        let out = command("ffmpeg").and_then(|mut c| c.arg("-encoders").output());
        out.map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default()
    });
    all.split_whitespace().any(|w| w == encoder)
}

/// Ends with whoever started it.
struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn args(how: &Recipe, info: &Info) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut add = |more: &[&str]| out.extend(more.iter().map(|s| s.to_string()));
    let seconds = how.seconds(info.seconds).max(0.1);
    let sound = info.has_sound() && !how.mute;
    if how.kind.is_sound() {
        add(&["-vn", "-map", "0:a:0"]);
        match (how.kind, how.quality) {
            (_, Quality::Same) => add(&["-c:a", "copy"]),
            (Kind::Mp3, q) => add(&["-c:a", "libmp3lame", "-q:a", if q == Quality::Small { "6" } else { "2" }]),
            (Kind::Wav, _) => add(&["-c:a", "pcm_s16le"]),
            (_, q) => add(&["-c:a", "aac", "-b:a", if q == Quality::Small { "96k" } else { "192k" }]),
        }
        return out;
    }
    let (w, h) = how.size(info.size.unwrap_or((2, 2)));
    let scale = format!("scale={}:{}", w / 2 * 2, h / 2 * 2);
    if how.kind == Kind::Gif {
        let filter = format!("fps={GIF_RATE},{scale}:flags=lanczos,split[a][b];[a]palettegen[p];[b][p]paletteuse");
        add(&["-an", "-vf", &filter]);
        return out;
    }
    add(&["-map", "0:v:0"]);
    if sound {
        add(&["-map", "0:a?"]);
    }
    if how.quality == Quality::Same {
        if how.kind == Kind::Mkv {
            add(&["-map", "0:s?"]);
        }
        add(&["-c", "copy", "-avoid_negative_ts", "make_zero"]);
    } else {
        add(&["-vf", &scale, "-pix_fmt", "yuv420p"]);
        let pick = |high: &'static str, medium: &'static str, small: &'static str| match how.quality {
            Quality::Medium => medium,
            Quality::Small => small,
            _ => high,
        };
        let hardware = cfg!(target_os = "macos");
        let rate = how.limit.map(|limit| {
            let room = (limit as f64 * 0.96 / seconds) as u64;
            room.saturating_sub(if sound { SOUND } else { 0 }).max(4_000) * 8
        });
        let crf = match how.kind {
            Kind::Hevc if hardware && can("hevc_videotoolbox") => {
                add(&["-c:v", "hevc_videotoolbox", "-tag:v", "hvc1"]);
                if rate.is_none() {
                    add(&["-q:v", pick("65", "55", "45")]);
                }
                None
            }
            Kind::Hevc => {
                add(&["-c:v", "libx265", "-preset", "fast", "-tag:v", "hvc1", "-x265-params", "log-level=error"]);
                Some(pick("20", "25", "29"))
            }
            Kind::Webm => {
                add(&["-c:v", "libvpx-vp9", "-row-mt", "1", "-deadline", "good", "-cpu-used", "5"]);
                if rate.is_none() {
                    add(&["-b:v", "0"]);
                }
                Some(pick("24", "31", "37"))
            }
            _ if !can("libx264") && can("h264_videotoolbox") => {
                add(&["-c:v", "h264_videotoolbox"]);
                if rate.is_none() {
                    add(&["-q:v", pick("65", "55", "45")]);
                }
                None
            }
            _ => {
                add(&["-c:v", "libx264", "-preset", "veryfast"]);
                Some(pick("18", "22", "27"))
            }
        };
        match (rate, crf) {
            (Some(rate), _) => {
                let (rate, twice) = (rate.to_string(), (rate * 2).to_string());
                add(&["-b:v", &rate, "-maxrate", &rate, "-bufsize", &twice]);
            }
            (None, Some(crf)) => add(&["-crf", crf]),
            _ => {}
        }
        if sound {
            let codec = if how.kind == Kind::Webm { "libopus" } else { "aac" };
            add(&["-c:a", codec, "-ac", "2", "-b:a", "128k"]);
        }
    }
    if !sound {
        add(&["-an"]);
    }
    if matches!(how.kind, Kind::Mp4 | Kind::Hevc | Kind::Mov) {
        add(&["-movflags", "+faststart"]);
    }
    out
}

pub fn make(from: &Path, to: &Path, how: &Recipe, info: &Info, ticker: &Ticker) -> io::Result<()> {
    ticker.check()?;
    let seconds = how.seconds(info.seconds).max(0.1);
    let mut command = command("ffmpeg")?;
    command.args(["-n", "-nostats", "-progress", "pipe:1"]);
    if how.from > 0. {
        command.args(["-ss", &format!("{:.3}", how.from)]);
    }
    command.args(["-t", &format!("{seconds:.3}"), "-i"]).arg(plain(from));
    command.args(args(how, info)).arg(plain(to));
    let mut child = Running(command.spawn()?);
    let mut errors = child.0.stderr.take().expect("it was asked for");
    let errors = std::thread::spawn(move || {
        let mut text = String::new();
        let _ = errors.read_to_string(&mut text);
        text
    });
    // It writes how far it is twice a second.
    for line in BufReader::new(child.0.stdout.take().expect("it was asked for")).lines() {
        ticker.check()?;
        if let Some(at) = line?.strip_prefix("out_time_us=").and_then(|t| t.parse::<f64>().ok()) {
            ticker.bytes.store((at / 1e6 / seconds * 1000.).clamp(0., 999.) as u64, Relaxed);
        }
    }
    let done = child.0.wait()?;
    ticker.check()?;
    if !done.success() {
        return Err(complaint(&errors.join().unwrap_or_default()));
    }
    ticker.bytes.store(1000, Relaxed);
    Ok(())
}

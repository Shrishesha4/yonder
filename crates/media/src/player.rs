//! Playing films and sounds: with the system's own player where there is one that can, and with ffmpeg otherwise.

use crate::ffmpeg;
use crate::film::{self, Info};
use image::RgbaImage;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::Child;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};

/// Told whenever there is a new picture
pub type Wake = Arc<dyn Fn() + Send + Sync>;

pub enum Frame {
    #[cfg(target_os = "macos")]
    Shared(objc2_core_foundation::CFRetained<objc2_core_video::CVPixelBuffer>),
    /// With blue first, as windows want it
    Pixels(RgbaImage),
}

/// A film that was looked at, and can be played. Best made in the background.
pub struct Opened {
    pub info: Info,
    path: PathBuf,
    #[cfg(target_os = "macos")]
    own: Option<crate::apple::player::Ready>,
}

pub fn open(path: &Path) -> io::Result<Opened> {
    let info = film::info(path)?;
    #[cfg(target_os = "macos")]
    let own = if crate::apple::film::opens(path) { crate::apple::player::ready(path) } else { None };
    Ok(Opened {
        info,
        path: path.into(),
        #[cfg(target_os = "macos")]
        own,
    })
}

enum Engine {
    #[cfg(target_os = "macos")]
    Own(crate::apple::player::Player),
    Tool(Tool),
}

pub struct Player {
    pub info: Info,
    engine: Engine,
    playing: bool,
    volume: f32,
    rate: f32,
}

impl Player {
    /// On the window's own thread. It doesn't play yet.
    pub fn new(film: Opened, wake: Wake) -> io::Result<Self> {
        let info = film.info.clone();
        let with = |engine| Self { info: info.clone(), engine, playing: false, volume: 1., rate: 1. };
        #[cfg(target_os = "macos")]
        if let Some(ready) = film.own {
            let thread = objc2::MainThreadMarker::new().ok_or_else(|| crate::bad("Films play in the window only"))?;
            return Ok(with(Engine::Own(crate::apple::player::Player::new(ready, thread))));
        }
        Ok(with(Engine::Tool(Tool::new(film.path, &info, wake)?)))
    }

    pub fn play(&mut self) {
        if self.is_at_end() {
            self.seek(0., true);
        }
        self.playing = true;
        match &mut self.engine {
            #[cfg(target_os = "macos")]
            Engine::Own(own) => own.play(self.rate),
            Engine::Tool(tool) => tool.run(tool.time(), true, self.volume, self.rate),
        }
    }

    pub fn pause(&mut self) {
        self.playing = false;
        match &mut self.engine {
            #[cfg(target_os = "macos")]
            Engine::Own(own) => own.pause(),
            Engine::Tool(tool) => tool.stop(),
        }
    }

    pub fn is_playing(&self) -> bool {
        self.playing && !self.is_at_end()
    }

    pub fn is_at_end(&self) -> bool {
        self.time() >= self.info.seconds - 0.03
            || match &self.engine {
                #[cfg(target_os = "macos")]
                Engine::Own(_) => false,
                Engine::Tool(tool) => self.playing && tool.has_ended(),
            }
    }

    pub fn has_failed(&self) -> bool {
        match &self.engine {
            #[cfg(target_os = "macos")]
            Engine::Own(own) => own.failed(),
            Engine::Tool(tool) => tool.failed.load(Relaxed),
        }
    }

    pub fn time(&self) -> f64 {
        match &self.engine {
            #[cfg(target_os = "macos")]
            Engine::Own(own) => own.time(),
            Engine::Tool(tool) => tool.time(),
        }
    }

    /// Goes to a time. `exact` lands on the very picture, which takes longer.
    pub fn seek(&mut self, to: f64, #[cfg_attr(not(target_os = "macos"), allow(unused_variables))] exact: bool) {
        let to = to.clamp(0., self.info.seconds.max(0.));
        match &mut self.engine {
            #[cfg(target_os = "macos")]
            Engine::Own(own) => own.seek(to, exact),
            Engine::Tool(tool) => tool.run(to, self.playing, self.volume, self.rate),
        }
    }

    pub fn volume(&self) -> f32 {
        self.volume
    }

    pub fn set_volume(&mut self, volume: f32) {
        self.volume = volume.clamp(0., 1.);
        match &mut self.engine {
            #[cfg(target_os = "macos")]
            Engine::Own(own) => own.set_volume(self.volume),
            Engine::Tool(tool) if self.playing => tool.run(tool.time(), true, self.volume, self.rate),
            Engine::Tool(_) => {}
        }
    }

    pub fn rate(&self) -> f32 {
        self.rate
    }

    pub fn set_rate(&mut self, rate: f32) {
        self.rate = rate.clamp(0.25, 4.);
        if self.playing {
            match &mut self.engine {
                #[cfg(target_os = "macos")]
                Engine::Own(own) => own.play(self.rate),
                Engine::Tool(tool) => tool.run(tool.time(), true, self.volume, self.rate),
            }
        }
    }

    /// The picture for now, if there is a newer one than last time
    pub fn frame(&mut self) -> Option<Frame> {
        match &mut self.engine {
            #[cfg(target_os = "macos")]
            Engine::Own(own) => own.frame().map(Frame::Shared),
            Engine::Tool(tool) => {
                let pixels = tool.latest.lock().ok()?.take()?;
                RgbaImage::from_raw(tool.size?.0, tool.size?.1, pixels).map(Frame::Pixels)
            }
        }
    }
}

/// ffmpeg gives the pictures at the speed of the film and sends the sound to the speakers itself.
struct Tool {
    path: PathBuf,
    /// Of the pictures as they come
    size: Option<(u32, u32)>,
    rate: f32,
    sound: bool,
    child: Option<Child>,
    /// Where the present run began, and how many pictures have come since
    from: f64,
    speed: f32,
    count: Arc<AtomicU64>,
    since: Option<std::time::Instant>,
    latest: Arc<Mutex<Option<Vec<u8>>>>,
    ended: Arc<AtomicBool>,
    failed: Arc<AtomicBool>,
    wake: Wake,
}

impl Tool {
    fn new(path: PathBuf, info: &Info, wake: Wake) -> io::Result<Self> {
        if ffmpeg::program().is_none() {
            return Err(io::Error::new(io::ErrorKind::NotFound, film::NEEDS_FFMPEG));
        }
        let size = info.size.map(|(w, h)| {
            let part = (1280. / w.max(h).max(1) as f32).min(1.);
            let side = |s: u32| (((s as f32 * part) / 2.).round() as u32 * 2).max(2);
            (side(w), side(h))
        });
        let mut tool = Self {
            path,
            size,
            rate: if info.rate > 1. { info.rate.min(60.) } else { 25. },
            sound: info.has_sound(),
            child: None,
            from: 0.,
            speed: 1.,
            count: Arc::default(),
            since: None,
            latest: Arc::default(),
            ended: Arc::default(),
            failed: Arc::default(),
            wake,
        };
        tool.run(0., false, 0., 1.);
        Ok(tool)
    }

    fn time(&self) -> f64 {
        let gone = match self.size {
            Some(_) => self.count.load(Relaxed).saturating_sub(1) as f64 / self.rate as f64 * self.speed as f64,
            // Sounds have no pictures to count.
            None => self.since.map_or(0., |s| s.elapsed().as_secs_f64() * self.speed as f64),
        };
        self.from + gone
    }

    fn has_ended(&self) -> bool {
        self.ended.load(Relaxed)
    }

    fn stop(&mut self) {
        let now = self.time();
        self.end();
        (self.from, self.since) = (now, None);
        self.count.store(0, Relaxed);
    }

    fn end(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        // What the old one still has to say isn't heard any more.
        (self.count, self.ended) = (Arc::default(), Arc::default());
    }

    /// Begins at a time. If it doesn't play, only the picture there is made.
    fn run(&mut self, at: f64, playing: bool, volume: f32, speed: f32) {
        self.end();
        (self.from, self.speed, self.since) = (at, speed, None);
        if !playing && self.size.is_none() {
            return;
        }
        let loud = playing && self.sound && volume > 0.;
        let started = ffmpeg::play(
            &self.path,
            &ffmpeg::Play {
                at,
                pictures: self.size.map(|s| (s, self.rate)),
                volume: loud.then_some(volume),
                speed,
                one: !playing,
            },
        );
        let Ok(mut child) = started else { return self.failed.store(true, Relaxed) };
        self.since = playing.then(std::time::Instant::now);
        let Some(mut out) = child.stdout.take() else { return };
        self.child = Some(child);
        let bytes = self.size.map_or(4096, |(w, h)| w as usize * h as usize * 4);
        let (latest, count, ended, wake) =
            (self.latest.clone(), self.count.clone(), self.ended.clone(), self.wake.clone());
        let films = self.size.is_some();
        std::thread::spawn(move || {
            loop {
                let mut picture = vec![0; bytes];
                if out.read_exact(&mut picture).is_err() {
                    break;
                }
                // Nobody waits for this run any more.
                if Arc::strong_count(&count) == 1 {
                    return;
                }
                if films {
                    if let Ok(mut latest) = latest.lock() {
                        *latest = Some(picture);
                    }
                    count.fetch_add(1, Relaxed);
                    wake();
                }
            }
            ended.store(playing, Relaxed);
            wake();
        });
    }
}

impl Drop for Tool {
    fn drop(&mut self) {
        self.end();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn until(what: &str, mut done: impl FnMut() -> bool) {
        let start = Instant::now();
        while !done() {
            assert!(start.elapsed() < Duration::from_secs(20), "{what}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn plays_with_ffmpeg() {
        let dir = tempfile::tempdir().unwrap();
        let args = ["-c:v", "libvpx-vp9", "-deadline", "realtime", "-c:a", "libopus"];
        let Some(path) = film::tests::sample(dir.path(), "a.mkv", &args) else { return };
        let film = open(&path).unwrap();
        #[cfg(target_os = "macos")]
        assert!(film.own.is_none());
        let mut player = Player::new(film, Arc::new(|| {})).unwrap();
        // Nothing may be heard in tests.
        player.volume = 0.;
        let mut first = None;
        until("The first picture", || {
            first = player.frame();
            first.is_some()
        });
        assert!(matches!(&first, Some(Frame::Pixels(p)) if p.dimensions() == (640, 360)));
        assert!(!player.is_playing() && player.time() < 0.1);

        player.seek(2., true);
        until("A picture from the middle", || player.frame().is_some());
        assert!((player.time() - 2.).abs() < 0.1);
        player.play();
        until("It plays", || player.time() > 2.6);
        player.pause();
        let held = player.time();
        std::thread::sleep(Duration::from_millis(120));
        assert_eq!(player.time(), held);
        player.play();
        until("The end", || player.is_at_end());
        assert!(!player.is_playing() && player.time() > 3.8);
        // Once more from the start
        player.play();
        assert!(player.time() < 0.5 && player.is_playing());
    }
}

//! Playing films and sounds with macOS's own player. Films never leave the graphics chip on their way to the window.

use super::film::{asset, time, tracks};
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{AnyThread, MainThreadMarker};
use objc2_av_foundation::*;
use objc2_core_foundation::{CFRetained, CFString};
use objc2_core_media::CMTime;
use objc2_core_video::*;
use objc2_foundation::{NSDictionary, NSNumber, NSString};
use std::path::Path;

/// Read in the background, so that the window doesn't have to wait
pub struct Ready {
    asset: Retained<AVURLAsset>,
    film: bool,
    /// Turns what was filmed upright, if it needs that
    upright: Option<Retained<AVMutableVideoComposition>>,
}

// SAFETY: both are only made here and then handed on, and films may be used from any thread.
unsafe impl Send for Ready {}

#[allow(deprecated)]
pub fn ready(path: &Path) -> Option<Ready> {
    let asset = asset(path)?;
    let films = tracks(&asset, false);
    // SAFETY: these only read from the film.
    let upright = unsafe {
        let turned = films.first().is_some_and(|f| {
            let t = f.preferredTransform();
            t.a != 1. || t.d != 1. || t.b != 0. || t.c != 0.
        });
        turned.then(|| AVMutableVideoComposition::videoCompositionWithPropertiesOfAsset(&asset))
    };
    Some(Ready { asset, film: !films.is_empty(), upright })
}

pub struct Player {
    player: Retained<AVPlayer>,
    item: Retained<AVPlayerItem>,
    output: Option<Retained<AVPlayerItemVideoOutput>>,
}

/// Names of the system's constants, in the two ways that they are written
fn key(name: &CFString) -> Retained<NSString> {
    NSString::from_str(&name.to_string())
}

/// Pictures in the one form that the window can draw as they are
fn output() -> Retained<AVPlayerItemVideoOutput> {
    // SAFETY: the keys and values are those that the system's documentation names.
    unsafe {
        let none = NSDictionary::<NSString, AnyObject>::new();
        let form = NSNumber::new_u32(kCVPixelFormatType_420YpCbCr8BiPlanarFullRange);
        let yes = NSNumber::new_bool(true);
        let (form_key, metal_key, shared_key) = (
            key(kCVPixelBufferPixelFormatTypeKey),
            key(kCVPixelBufferMetalCompatibilityKey),
            key(kCVPixelBufferIOSurfacePropertiesKey),
        );
        let mut keys: Vec<&NSString> = vec![&form_key, &metal_key, &shared_key];
        let mut values: Vec<&AnyObject> = vec![&form, &yes, &none];
        // The window takes all colours for those of old television. Films that are otherwise get converted, those with
        // more light than a usual screen has as well.
        let colours: Option<Retained<NSDictionary<NSString, AnyObject>>> = (|| {
            let keys = [AVVideoColorPrimariesKey?, AVVideoTransferFunctionKey?, AVVideoYCbCrMatrixKey?];
            let values: [&AnyObject; 3] = [
                AVVideoColorPrimaries_ITU_R_709_2?,
                AVVideoTransferFunction_ITU_R_709_2?,
                AVVideoYCbCrMatrix_ITU_R_601_4?,
            ];
            Some(NSDictionary::from_slices(&keys, &values))
        })();
        if let (Some(key), Some(colours)) = (AVVideoColorPropertiesKey, &colours) {
            keys.push(key);
            values.push(colours);
        }
        let settings = NSDictionary::from_slices(&keys, &values);
        AVPlayerItemVideoOutput::initWithOutputSettings(AVPlayerItemVideoOutput::alloc(), Some(&settings))
    }
}

impl Player {
    pub fn new(ready: Ready, thread: MainThreadMarker) -> Self {
        // SAFETY: this is the main thread, as the player wants.
        unsafe {
            let item = AVPlayerItem::playerItemWithAsset(&ready.asset, thread);
            if let Some(upright) = &ready.upright {
                item.setVideoComposition(Some(upright));
            }
            let output = ready.film.then(output);
            if let Some(output) = &output {
                output.setSuppressesPlayerRendering(true);
                item.addOutput(output);
            }
            let player = AVPlayer::playerWithPlayerItem(Some(&item), thread);
            // It is shown here, and nowhere else.
            player.setAllowsExternalPlayback(false);
            Self { player, item, output }
        }
    }

    pub fn play(&self, rate: f32) {
        // SAFETY: plain calls, as all below.
        unsafe { self.player.setRate(rate) }
    }

    pub fn pause(&self) {
        unsafe { self.player.pause() }
    }

    pub fn rate(&self) -> f32 {
        unsafe { self.player.rate() }
    }

    pub fn time(&self) -> f64 {
        let now = unsafe { self.player.currentTime().seconds() };
        if now.is_finite() { now.max(0.) } else { 0. }
    }

    pub fn failed(&self) -> bool {
        unsafe { self.item.status() == AVPlayerItemStatus::Failed }
    }

    /// `exact` lands on the very picture, which takes longer.
    pub fn seek(&self, to: f64, exact: bool) {
        let slack = time(if exact { 0. } else { 0.4 });
        unsafe { self.player.seekToTime_toleranceBefore_toleranceAfter(time(to), slack, slack) }
    }

    pub fn set_volume(&self, volume: f32) {
        unsafe {
            self.player.setVolume(volume);
            self.player.setMuted(volume <= 0.);
        }
    }

    /// The picture for now, if there is a newer one than last time
    pub fn frame(&self) -> Option<CFRetained<CVPixelBuffer>> {
        let output = self.output.as_ref()?;
        // SAFETY: the time comes from the player itself, and nothing is written.
        unsafe {
            let now: CMTime = self.item.currentTime();
            if !output.hasNewPixelBufferForItemTime(now) {
                return None;
            }
            output.copyPixelBufferForItemTime_itemTimeForDisplay(now, std::ptr::null_mut()).map(Into::into)
        }
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.pause();
        // SAFETY: nothing uses it any more.
        unsafe { self.player.replaceCurrentItemWithPlayerItem(None) }
    }
}

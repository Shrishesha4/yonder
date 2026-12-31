//! Films with macOS's own engine, which uses the chip that is made for them.

use crate::bad;
use crate::film::{Info, Kind, Quality, Recipe, SOUND};
use image::RgbaImage;
use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::AnyObject;
use objc2_av_foundation::*;
use objc2_avf_audio::*;
use objc2_core_foundation::CGSize;
use objc2_core_media::{CMTime, CMTimeRange};
use objc2_foundation::{NSArray, NSDictionary, NSError, NSNumber, NSString, NSURL};
use std::io;
use std::path::Path;
use std::sync::atomic::Ordering::Relaxed;
use std::time::Duration;
use yonder_core::fs::Ticker;

/// Fine enough for every usual number of pictures per second
const PARTS: i32 = 60_000;

pub fn time(seconds: f64) -> CMTime {
    // SAFETY: only makes a value.
    unsafe { CMTime::with_seconds(seconds, PARTS) }
}

pub fn asset(path: &Path) -> Option<Retained<AVURLAsset>> {
    let url = NSURL::from_file_path(path)?;
    // SAFETY: the address is one of a file.
    Some(unsafe { AVURLAsset::URLAssetWithURL_options(&url, None) })
}

/// Waits for what is asked of the film. Never on the thread that draws.
#[allow(deprecated)]
pub fn tracks(asset: &AVAsset, sound: bool) -> Vec<Retained<AVAssetTrack>> {
    // SAFETY: the names of the kinds are constants of the system.
    unsafe {
        let kind = if sound { AVMediaTypeAudio } else { AVMediaTypeVideo };
        kind.map(|kind| asset.tracksWithMediaType(kind).to_vec()).unwrap_or_default()
    }
}

pub fn opens(path: &Path) -> bool {
    autoreleasepool(|_| info(path).is_some())
}

/// The four letters by which the system knows how something is packed
#[allow(deprecated)]
fn packing(track: &AVAssetTrack) -> String {
    // SAFETY: the list holds descriptions, as documented.
    let code = unsafe {
        let list = track.formatDescriptions();
        let Some(first) = list.firstObject() else { return String::new() };
        let first = Retained::as_ptr(&first).cast::<objc2_core_media::CMFormatDescription>();
        (*first).media_sub_type()
    };
    let letters = code.to_be_bytes();
    let name = match &letters {
        b"avc1" | b"avc3" => "H.264",
        b"hvc1" | b"hev1" | b"dvh1" => "HEVC",
        b"av01" => "AV1",
        b"vp09" => "VP9",
        b"ap4h" | b"ap4x" | b"apcn" | b"apch" | b"apcs" | b"apco" => "ProRes",
        b"jpeg" => "JPEG",
        b"mp4v" => "MPEG-4",
        b"aac " | b"aach" | b"aacp" => "AAC",
        b"alac" => "Apple Lossless",
        b"lpcm" | b"sowt" | b"twos" => "PCM",
        b".mp3" => "MP3",
        b"flac" => "FLAC",
        b"opus" => "Opus",
        b"ac-3" => "AC-3",
        b"ec-3" => "E-AC-3",
        _ => return String::from_utf8_lossy(&letters).trim().to_uppercase(),
    };
    name.into()
}

#[allow(deprecated)]
pub fn info(path: &Path) -> Option<Info> {
    autoreleasepool(|_| {
        let asset = asset(path)?;
        let (films, sounds) = (tracks(&asset, false), tracks(&asset, true));
        // SAFETY: these only read from the film.
        unsafe {
            if !asset.isPlayable() || (films.is_empty() && sounds.is_empty()) {
                return None;
            }
            let mut info = Info { seconds: asset.duration().seconds(), ..Default::default() };
            if !info.seconds.is_finite() {
                return None;
            }
            if let Some(film) = films.first() {
                let (size, turn) = (film.naturalSize(), film.preferredTransform());
                let w = size.width * turn.a.abs() + size.height * turn.c.abs();
                let h = size.width * turn.b.abs() + size.height * turn.d.abs();
                info.size = Some((w.round() as u32, h.round() as u32));
                info.rate = film.nominalFrameRate();
                info.video = packing(film);
            }
            if let Some(sound) = sounds.first() {
                info.audio = packing(sound);
            }
            Some(info)
        }
    })
}

#[allow(deprecated)]
pub fn cover(path: &Path) -> Option<Vec<u8>> {
    autoreleasepool(|_| {
        let asset = asset(path)?;
        // SAFETY: these only read from the file, and the name is a constant of the system.
        unsafe {
            let wanted = AVMetadataCommonIdentifierArtwork?;
            let found = AVMetadataItem::metadataItemsFromArray_filteredByIdentifier(&asset.commonMetadata(), wanted);
            Some(found.firstObject()?.dataValue()?.to_vec())
        }
    })
}

#[allow(deprecated)]
pub fn frames(path: &Path, times: &[f64], height: u32, each: &mut dyn FnMut(usize, RgbaImage)) -> io::Result<()> {
    let asset = asset(path).ok_or_else(|| bad("The film can't be read"))?;
    // SAFETY: the calls are made one after the other, on this thread only.
    unsafe {
        let maker = AVAssetImageGenerator::assetImageGeneratorWithAsset(&asset);
        maker.setAppliesPreferredTrackTransform(true);
        maker.setMaximumSize(CGSize { width: 0., height: height as f64 });
        // For a strip of small pictures, one nearby is just as good, and much quicker to get.
        let apart = times.windows(2).map(|w| w[1] - w[0]).fold(f64::MAX, f64::min);
        let slack = time(if times.len() < 2 { 0. } else { (apart / 3.).clamp(0., 5.) });
        maker.setRequestedTimeToleranceBefore(slack);
        maker.setRequestedTimeToleranceAfter(slack);
        for (i, at) in times.iter().enumerate() {
            autoreleasepool(|_| {
                let made = maker.copyCGImageAtTime_actualTime_error(time(*at), std::ptr::null_mut());
                if let Some(pixels) = made.ok().and_then(|image| super::pixels_of(&image)) {
                    each(i, pixels);
                }
            });
        }
    }
    Ok(())
}

fn words(e: Option<Retained<NSError>>) -> io::Error {
    match e {
        Some(e) => {
            let why = e.localizedFailureReason().map(|r| format!(" ({r})")).unwrap_or_default();
            bad(format!("{}{why}", e.localizedDescription()))
        }
        None => bad("macOS couldn't make the film, and didn't say why"),
    }
}

/// The same film without its sound
#[allow(deprecated)]
unsafe fn muted(asset: &AVAsset, seconds: f64) -> io::Result<Retained<AVAsset>> {
    // SAFETY: the parts are made here and the times are within the film.
    unsafe {
        let film = tracks(asset, false).into_iter().next().ok_or_else(|| bad("There are no pictures in it"))?;
        let quiet = AVMutableComposition::composition();
        let kind = AVMediaTypeVideo.ok_or_else(|| words(None))?;
        let track = quiet.addMutableTrackWithMediaType_preferredTrackID(kind, 0).ok_or_else(|| words(None))?;
        let whole = CMTimeRange { start: time(0.), duration: time(seconds) };
        track.insertTimeRange_ofTrack_atTime_error(whole, &film, time(0.)).map_err(|e| words(Some(e)))?;
        track.setPreferredTransform(film.preferredTransform());
        Ok(Retained::into_super(Retained::into_super(quiet)))
    }
}

pub fn make(from: &Path, to: &Path, how: &Recipe, info: &Info, ticker: &Ticker) -> io::Result<()> {
    ticker.check()?;
    // The ready-made settings know no limit and no small HEVC.
    let own = how.limit.is_some() || (how.kind, how.quality) == (Kind::Hevc, Quality::Small);
    if own && !how.kind.is_sound() && how.quality != Quality::Same {
        return autoreleasepool(|_| squeeze(from, to, how, info, ticker));
    }
    let seconds = how.seconds(info.seconds);
    autoreleasepool(|_| {
        let source = asset(from).ok_or_else(|| bad("The film can't be read"))?;
        let to = NSURL::from_file_path(to).ok_or_else(|| bad("The new file can't be made there"))?;
        // SAFETY: the session is used on this thread only, and its settings are the documented ones.
        unsafe {
            let source: Retained<AVAsset> =
                if how.mute { muted(&source, info.seconds)? } else { Retained::into_super(source) };
            let preset: &NSString = match (how.kind, how.quality) {
                (Kind::M4a, _) => AVAssetExportPresetAppleM4A,
                (_, Quality::Same) => AVAssetExportPresetPassthrough,
                (Kind::Hevc, Quality::High) => AVAssetExportPresetHEVCHighestQuality,
                (Kind::Hevc, _) => AVAssetExportPresetHEVC1920x1080,
                (_, Quality::High) => AVAssetExportPresetHighestQuality,
                (_, Quality::Medium) => AVAssetExportPreset1920x1080,
                (_, Quality::Small) => AVAssetExportPreset1280x720,
            };
            let session = AVAssetExportSession::exportSessionWithAsset_presetName(&source, preset)
                .ok_or_else(|| bad("macOS can't make this kind of film from it"))?;
            session.setOutputURL(Some(&to));
            session.setOutputFileType(match how.kind {
                Kind::Mov => AVFileTypeQuickTimeMovie,
                Kind::M4a => AVFileTypeAppleM4A,
                _ => AVFileTypeMPEG4,
            });
            session.setShouldOptimizeForNetworkUse(true);
            session.setTimeRange(CMTimeRange { start: time(how.from), duration: time(seconds) });
            let (tx, rx) = crossbeam_channel::bounded(1);
            let done = block2::RcBlock::new(move || _ = tx.try_send(()));
            session.exportAsynchronouslyWithCompletionHandler(&done);
            while rx.recv_timeout(Duration::from_millis(60)).is_err() {
                ticker.bytes.store((session.progress() as f64 * 1000.).clamp(0., 999.) as u64, Relaxed);
                if ticker.stop.load(Relaxed) {
                    session.cancelExport();
                    let _ = rx.recv_timeout(Duration::from_secs(10));
                    break;
                }
            }
            ticker.check()?;
            if session.status() != AVAssetExportSessionStatus::Completed {
                return Err(words(session.error()));
            }
        }
        ticker.bytes.store(1000, Relaxed);
        Ok(())
    })
}

type Settings = Retained<NSDictionary<NSString, AnyObject>>;

fn settings(pairs: &[(Option<&NSString>, &AnyObject)]) -> Settings {
    let (keys, values): (Vec<&NSString>, Vec<&AnyObject>) = pairs.iter().filter_map(|(k, v)| Some(((*k)?, *v))).unzip();
    NSDictionary::from_slices(&keys, &values)
}

/// Bytes per second for the pictures: as many as the limit leaves, or else what fits their size
fn weight(how: &Recipe, info: &Info) -> f64 {
    let sound = if info.has_sound() && !how.mute { SOUND } else { 0 };
    let (w, h) = how.size(info.size.unwrap_or((1280, 720)));
    let dots = w as f64 * h as f64 * info.rate.clamp(10., 60.) as f64;
    let usual = dots * if how.kind == Kind::Hevc { 0.05 } else { 0.09 } / 8.;
    match how.limit {
        Some(limit) => (limit as f64 * 0.95 / how.seconds(info.seconds) - sound as f64).clamp(3_000., usual * 3.),
        None => usual,
    }
}

/// Packs every picture again with a set number of bytes per second.
#[allow(deprecated)]
fn squeeze(from: &Path, to: &Path, how: &Recipe, info: &Info, ticker: &Ticker) -> io::Result<()> {
    let odd = || bad("macOS can't make this kind of film from it");
    let seconds = how.seconds(info.seconds);
    let asset = asset(from).ok_or_else(|| bad("The film can't be read"))?;
    let to = NSURL::from_file_path(to).ok_or_else(|| bad("The new file can't be made there"))?;
    let bytes = weight(how, info);
    // SAFETY: all of it is used on this thread only, with the settings that are documented.
    unsafe {
        let film = tracks(&asset, false).into_iter().next().ok_or_else(odd)?;
        let reader = AVAssetReader::assetReaderWithAsset_error(&asset).map_err(|e| words(Some(e)))?;
        let kind = if how.kind == Kind::Mov { AVFileTypeQuickTimeMovie } else { AVFileTypeMPEG4 }.ok_or_else(odd)?;
        let writer = AVAssetWriter::assetWriterWithURL_fileType_error(&to, kind).map_err(|e| words(Some(e)))?;
        writer.setShouldOptimizeForNetworkUse(true);
        let start = time(how.from);
        reader.setTimeRange(CMTimeRange { start, duration: time(seconds) });

        let mut lanes = Vec::new();
        let mut lane = |track: &AVAssetTrack, read: &Settings, write: &Settings, kind: Option<&'static NSString>| {
            let output = AVAssetReaderTrackOutput::assetReaderTrackOutputWithTrack_outputSettings(track, Some(read));
            output.setAlwaysCopiesSampleData(false);
            let kind = kind.ok_or_else(odd)?;
            if !reader.canAddOutput(&output) || !writer.canApplyOutputSettings_forMediaType(Some(write), kind) {
                return Err(odd());
            }
            let input = AVAssetWriterInput::assetWriterInputWithMediaType_outputSettings(kind, Some(write));
            input.setExpectsMediaDataInRealTime(false);
            reader.addOutput(&output);
            lanes.push((output, input.clone(), false));
            Ok(input)
        };

        // Films in many more colours become usual ones here, since the pictures are packed with 8 bits.
        let text = |t: Option<&'static NSString>| t.map(|t| t.as_ref() as &AnyObject).ok_or_else(odd);
        let colours = settings(&[
            (AVVideoColorPrimariesKey, text(AVVideoColorPrimaries_ITU_R_709_2)?),
            (AVVideoTransferFunctionKey, text(AVVideoTransferFunction_ITU_R_709_2)?),
            (AVVideoYCbCrMatrixKey, text(AVVideoYCbCrMatrix_ITU_R_709_2)?),
        ]);
        let format = NSNumber::new_u32(u32::from_be_bytes(*b"420v"));
        let format_key = NSString::from_str("PixelFormatType");
        let read = settings(&[(Some(&format_key), &format), (AVVideoColorPropertiesKey, &colours)]);
        let turn = film.preferredTransform();
        let (w, h) = {
            // Too few bytes for too many dots look worse than fewer dots.
            let (w, h) = how.size(info.size.unwrap_or((2, 2)));
            let dots = w as f64 * h as f64 * info.rate.clamp(10., 60.) as f64;
            let least = if how.kind == Kind::Hevc { 0.018 } else { 0.035 };
            let part = (bytes * 8. / (dots * least)).sqrt().clamp(0.2, 1.);
            let even = |n: u32| ((n as f64 * part / 2.).round() * 2.).max(16.);
            // The pictures are packed as the camera held them, and turned when they are shown.
            if turn.b.abs() > 0.5 { (even(h), even(w)) } else { (even(w), even(h)) }
        };
        let rate = NSNumber::new_f64(bytes * 8.);
        // Never more than this in any two seconds
        let ceiling = NSArray::from_retained_slice(&[NSNumber::new_f64(bytes * 2. * 1.3), NSNumber::new_f64(2.)]);
        let per_second = NSNumber::new_f64(info.rate.clamp(1., 240.) as f64);
        let ceiling_key = NSString::from_str("DataRateLimits");
        let packing = settings(&[
            (AVVideoAverageBitRateKey, &rate),
            (AVVideoExpectedSourceFrameRateKey, &per_second),
            (Some(&ceiling_key), &ceiling),
        ]);
        let codec = if how.kind == Kind::Hevc { AVVideoCodecTypeHEVC } else { AVVideoCodecTypeH264 };
        let (width, height) = (NSNumber::new_f64(w), NSNumber::new_f64(h));
        let write = settings(&[
            (AVVideoCodecKey, text(codec)?),
            (AVVideoWidthKey, &width),
            (AVVideoHeightKey, &height),
            (AVVideoCompressionPropertiesKey, &packing),
            (AVVideoColorPropertiesKey, &colours),
        ]);
        lane(&film, &read, &write, AVMediaTypeVideo)?.setTransform(turn);

        if !how.mute
            && let Some(sound) = tracks(&asset, true).first()
        {
            let number = |n: u32| NSNumber::new_u32(n);
            let (pcm, aac) = (number(u32::from_be_bytes(*b"lpcm")), number(u32::from_be_bytes(*b"aac ")));
            let (two, fast, rate) = (number(2), number(48_000), number(SOUND as u32 * 8));
            let read = settings(&[(AVFormatIDKey, &pcm), (AVNumberOfChannelsKey, &two), (AVSampleRateKey, &fast)]);
            let write = settings(&[
                (AVFormatIDKey, &aac),
                (AVNumberOfChannelsKey, &two),
                (AVSampleRateKey, &fast),
                (AVEncoderBitRateKey, &rate),
            ]);
            lane(sound, &read, &write, AVMediaTypeAudio)?;
        }
        for (_, input, _) in &lanes {
            if !writer.canAddInput(input) {
                return Err(odd());
            }
            writer.addInput(input);
        }
        if !reader.startReading() {
            return Err(words(reader.error()));
        }
        if !writer.startWriting() {
            return Err(words(writer.error()));
        }
        writer.startSessionAtSourceTime(start);
        while lanes.iter().any(|(.., done)| !done) {
            let mut moved = false;
            for (at, (output, input, done)) in lanes.iter_mut().enumerate() {
                // A few at a time, so that sound and pictures stay side by side.
                for _ in 0..16 {
                    if *done || !input.isReadyForMoreMediaData() {
                        break;
                    }
                    moved = true;
                    let went_on = autoreleasepool(|_| {
                        let next = output.copyNextSampleBuffer()?;
                        if at == 0 {
                            let now = next.presentation_time_stamp().seconds() - how.from;
                            ticker.bytes.store((now / seconds * 1000.).clamp(0., 999.) as u64, Relaxed);
                        }
                        input.appendSampleBuffer(&next).then_some(())
                    });
                    if went_on.is_none() {
                        input.markAsFinished();
                        *done = true;
                    }
                }
            }
            if ticker.stop.load(Relaxed) || writer.status() == AVAssetWriterStatus::Failed {
                break;
            }
            if !moved {
                std::thread::sleep(Duration::from_millis(2));
            }
        }
        if ticker.stop.load(Relaxed) || writer.status() == AVAssetWriterStatus::Failed {
            reader.cancelReading();
            let error = writer.error();
            writer.cancelWriting();
            ticker.check()?;
            return Err(words(error));
        }
        if reader.status() == AVAssetReaderStatus::Failed {
            let error = reader.error();
            writer.cancelWriting();
            return Err(words(error));
        }
        let (tx, rx) = crossbeam_channel::bounded(1);
        let done = block2::RcBlock::new(move || _ = tx.try_send(()));
        writer.finishWritingWithCompletionHandler(&done);
        let _ = rx.recv();
        if writer.status() != AVAssetWriterStatus::Completed {
            return Err(words(writer.error()));
        }
    }
    ticker.bytes.store(1000, Relaxed);
    Ok(())
}

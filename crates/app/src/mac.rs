//! The few things that need macOS itself.

use objc2::AllocAnyThread;
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_app_kit::{NSPasteboard, NSPasteboardWriting, NSWorkspace};
use objc2_core_foundation::CGSize;
use objc2_core_graphics::{
    CGBitmapContextCreate, CGBitmapContextGetData, CGColorSpace, CGContext, CGImage, CGImageAlphaInfo,
    CGImageByteOrderInfo,
};
use objc2_foundation::{NSArray, NSError, NSFileManager, NSString, NSURL};
use objc2_quick_look_thumbnailing::{
    QLThumbnailGenerationRequest, QLThumbnailGenerationRequestRepresentationTypes, QLThumbnailGenerator,
    QLThumbnailRepresentation,
};
use std::path::{Path, PathBuf};
use std::time::Duration;

fn url(path: &Path) -> Option<Retained<NSURL>> {
    NSURL::from_file_path(path)
}

#[cfg_attr(feature = "tour", allow(dead_code))]
pub fn clipboard() -> Retained<NSPasteboard> {
    NSPasteboard::generalPasteboard()
}

/// Changes whenever anyone copies anything.
#[cfg_attr(feature = "tour", allow(dead_code))]
pub fn clipboard_turn() -> isize {
    clipboard().changeCount()
}

/// Files the way the Finder copies them, so that other apps can paste them.
#[cfg_attr(feature = "tour", allow(dead_code))]
pub fn copy_files(board: &NSPasteboard, paths: &[PathBuf]) -> bool {
    let urls: Option<Vec<_>> = paths.iter().map(|p| url(p)).collect();
    let Some(urls) = urls else { return false };
    let writers: Vec<Retained<ProtocolObject<dyn NSPasteboardWriting>>> =
        urls.into_iter().map(ProtocolObject::from_retained).collect();
    board.clearContents();
    board.writeObjects(&NSArray::from_retained_slice(&writers))
}

/// Says that a file came from somewhere else, so that macOS checks it before running it, as it does with downloads.
pub fn quarantine(path: &Path) {
    use std::os::unix::ffi::OsStrExt;
    let Ok(path) = std::ffi::CString::new(path.as_os_str().as_bytes()) else { return };
    let value = format!("0081;{:x};Yonder;", yonder_core::text::now());
    // SAFETY: both strings end with a zero, and the value's length is its own.
    unsafe {
        libc::setxattr(path.as_ptr(), c"com.apple.quarantine".as_ptr(), value.as_ptr().cast(), value.len(), 0, 0);
    }
}

/// The apps that can open a file, the usual one first.
pub fn apps_for(path: &Path) -> Vec<(String, PathBuf)> {
    let Some(url) = url(path) else { return Vec::new() };
    let space = NSWorkspace::sharedWorkspace();
    let first = space.URLForApplicationToOpenURL(&url);
    let all = space.URLsForApplicationsToOpenURL(&url);
    let mut out: Vec<(String, PathBuf)> = Vec::new();
    let manager = NSFileManager::defaultManager();
    for app in first.into_iter().chain(all.iter()) {
        let Some(path) = app.to_file_path() else { continue };
        if out.iter().any(|(_, p)| *p == path) {
            continue;
        }
        let name =
            path.to_str().map(|p| manager.displayNameAtPath(&NSString::from_str(p)).to_string()).unwrap_or_default();
        out.push((name.trim_end_matches(".app").to_string(), path));
    }
    out.truncate(24);
    out
}

/// A small picture of any file macOS knows how to draw, in BGRA.
pub fn thumbnail(path: &Path, pixels: u32) -> Option<(u32, u32, Vec<u8>)> {
    let url = url(path)?;
    let size = CGSize { width: pixels as f64, height: pixels as f64 };
    // SAFETY: the arguments are valid, and the block below only uses the image while it is given one.
    unsafe {
        let request = QLThumbnailGenerationRequest::initWithFileAtURL_size_scale_representationTypes(
            QLThumbnailGenerationRequest::alloc(),
            &url,
            size,
            1.0,
            QLThumbnailGenerationRequestRepresentationTypes::Thumbnail,
        );
        let (tx, rx) = crossbeam_channel::bounded(1);
        let done = block2::RcBlock::new(move |made: *mut QLThumbnailRepresentation, _: *mut NSError| {
            let picture = made.as_ref().and_then(|m| draw(&m.CGImage()));
            let _ = tx.try_send(picture);
        });
        QLThumbnailGenerator::sharedGenerator().generateBestRepresentationForRequest_completionHandler(&request, &done);
        rx.recv_timeout(Duration::from_secs(12)).ok().flatten()
    }
}

/// Draws an image into plain bytes, whatever its own format is.
fn draw(image: &CGImage) -> Option<(u32, u32, Vec<u8>)> {
    let (w, h) = (CGImage::width(Some(image)), CGImage::height(Some(image)));
    if w == 0 || h == 0 || w > 4096 || h > 4096 {
        return None;
    }
    let space = CGColorSpace::new_device_rgb()?;
    let info = CGImageAlphaInfo::PremultipliedFirst.0 | CGImageByteOrderInfo::Order32Little.0;
    // SAFETY: the context makes and owns its memory, which holds `w * 4 * h` bytes and is read before it goes.
    unsafe {
        let context = CGBitmapContextCreate(std::ptr::null_mut(), w, h, 8, w * 4, Some(&space), info)?;
        let whole = objc2_core_foundation::CGRect {
            origin: Default::default(),
            size: CGSize { width: w as f64, height: h as f64 },
        };
        CGContext::draw_image(Some(&context), whole, Some(image));
        let data = CGBitmapContextGetData(Some(&context)).cast::<u8>();
        if data.is_null() {
            return None;
        }
        let mut bytes = std::slice::from_raw_parts(data, w * h * 4).to_vec();
        for p in bytes.as_chunks_mut::<4>().0.iter_mut().filter(|p| p[3] != 0 && p[3] != 255) {
            for i in 0..3 {
                p[i] = (p[i] as u32 * 255 / p[3] as u32).min(255) as u8;
            }
        }
        Some((w as u32, h as u32, bytes))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn other_apps_get_the_copied_files() {
        // A board of its own, so that whatever the person copied stays there
        let board = NSPasteboard::pasteboardWithUniqueName();
        let paths = [PathBuf::from("/tmp/a file.txt"), PathBuf::from("/tmp/é.txt")];
        assert!(copy_files(&board, &paths));
        let items = board.pasteboardItems().expect("something was copied");
        let got: Vec<PathBuf> = items
            .iter()
            .filter_map(|i| i.stringForType(&NSString::from_str("public.file-url")))
            .filter_map(|s| NSURL::URLWithString(&s)?.to_file_path())
            .collect();
        // The system takes accents apart, which means the same file. So names can't tell whether a copy is our own.
        assert_eq!(got, [PathBuf::from("/tmp/a file.txt"), PathBuf::from("/tmp/e\u{301}.txt")]);
    }

    #[test]
    fn a_picture_gets_smaller() {
        let dir = std::env::temp_dir().join(format!("yonder-thumb-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("a folder");
        let path = dir.join("wide.png");
        image::RgbImage::from_pixel(800, 400, image::Rgb([200, 40, 10])).save(&path).expect("a picture");
        let (w, h, data) = thumbnail(&path, 100).expect("a small one");
        std::fs::remove_dir_all(&dir).expect("cleans up");
        assert_eq!((w, h), (100, 50));
        let [b, g, r, a] = data[25 * 400 + 200..][..4] else { panic!("a pixel") };
        assert!(r > 180 && g < 90 && b < 60 && a == 255, "red is {r} {g} {b} {a}");
    }
}

//! What macOS does with pictures, films and PDFs.

pub mod film;
pub mod pdf;
pub mod player;

use image::RgbaImage;
use objc2_core_foundation::{
    CFBoolean, CFData, CFDictionary, CFMutableData, CFNumber, CFRetained, CFString, CFType, CGPoint, CGRect, CGSize,
};
use objc2_core_graphics::*;
use objc2_image_io::*;

/// A context to draw into, whose pixels are read afterwards
pub(crate) struct Canvas {
    pub context: CFRetained<CGContext>,
    w: usize,
    h: usize,
}

impl Canvas {
    pub fn new(w: usize, h: usize) -> Option<Self> {
        // SAFETY: the context makes and owns its memory.
        unsafe {
            let space = CGColorSpace::with_name(Some(kCGColorSpaceSRGB))?;
            let info = CGImageAlphaInfo::PremultipliedLast.0 | CGImageByteOrderInfo::Order32Big.0;
            let context = CGBitmapContextCreate(std::ptr::null_mut(), w, h, 8, w * 4, Some(&space), info)?;
            Some(Self { context, w, h })
        }
    }

    pub fn whole(&self) -> CGRect {
        CGRect { origin: CGPoint::default(), size: CGSize { width: self.w as f64, height: self.h as f64 } }
    }

    pub fn pixels(self) -> Option<RgbaImage> {
        let data = CGBitmapContextGetData(Some(&self.context)).cast::<u8>();
        if data.is_null() {
            return None;
        }
        // SAFETY: the context has `w * 4 * h` bytes and lives until after the copy.
        let mut bytes = unsafe { std::slice::from_raw_parts(data, self.w * self.h * 4) }.to_vec();
        for p in bytes.as_chunks_mut::<4>().0.iter_mut().filter(|p| p[3] != 0 && p[3] != 255) {
            for i in 0..3 {
                p[i] = (p[i] as u32 * 255 / p[3] as u32).min(255) as u8;
            }
        }
        RgbaImage::from_raw(self.w as u32, self.h as u32, bytes)
    }
}

fn options(pairs: &[(&CFString, &CFType)]) -> CFRetained<CFDictionary> {
    let (keys, values): (Vec<&CFString>, Vec<&CFType>) = pairs.iter().copied().unzip();
    let made = CFDictionary::<CFString, CFType>::from_slices(&keys, &values);
    // SAFETY: a dictionary of any kind is a dictionary.
    unsafe { CFRetained::cast_unchecked(made) }
}

/// Reads a picture the right way up, in any format macOS knows.
pub fn read_picture(data: &[u8], longest: u32) -> Option<RgbaImage> {
    let data = CFData::from_bytes(data);
    // SAFETY: the options have the types that are documented for them.
    unsafe {
        let source = CGImageSource::with_data(&data, None)?;
        let yes = CFBoolean::new(true);
        let most = CFNumber::new_i64(longest as i64);
        // The only call that also turns it.
        let how = options(&[
            (kCGImageSourceCreateThumbnailFromImageAlways, yes.as_ref()),
            (kCGImageSourceCreateThumbnailWithTransform, yes.as_ref()),
            (kCGImageSourceThumbnailMaxPixelSize, most.as_ref()),
        ]);
        let image = source.thumbnail_at_index(0, Some(&how))?;
        pixels_of(&image)
    }
}

/// The pixels of one of macOS's pictures
pub(crate) fn pixels_of(image: &CGImage) -> Option<RgbaImage> {
    let canvas = Canvas::new(CGImage::width(Some(image)), CGImage::height(Some(image)))?;
    CGContext::draw_image(Some(&canvas.context), canvas.whole(), Some(image));
    canvas.pixels()
}

/// A picture for macOS, made of our pixels
fn image_of(pixels: &RgbaImage) -> Option<CFRetained<CGImage>> {
    let (w, h) = (pixels.width() as usize, pixels.height() as usize);
    let data = CFData::from_bytes(pixels.as_raw());
    // SAFETY: the data holds `w * 4 * h` bytes and is kept by its provider.
    unsafe {
        let provider = CGDataProvider::with_cf_data(Some(&data))?;
        let space = CGColorSpace::with_name(Some(kCGColorSpaceSRGB))?;
        let info = CGBitmapInfo(CGImageAlphaInfo::Last.0 | CGImageByteOrderInfo::Order32Big.0);
        CGImage::new(
            w,
            h,
            8,
            32,
            w * 4,
            Some(&space),
            info,
            Some(&provider),
            std::ptr::null(),
            false,
            CGColorRenderingIntent::RenderingIntentDefault,
        )
    }
}

pub fn write_heic(pixels: &RgbaImage, quality: f64) -> Option<Vec<u8>> {
    let image = image_of(pixels)?;
    // SAFETY: the options have the types that are documented for them.
    unsafe {
        let out = CFMutableData::new(None, 0)?;
        let kind = CFString::from_static_str("public.heic");
        let to = CGImageDestination::with_data(&out, &kind, 1, None)?;
        let quality = CFNumber::new_f64(quality);
        let how = options(&[(kCGImageDestinationLossyCompressionQuality, quality.as_ref())]);
        to.add_image(&image, Some(&how));
        to.finalize().then(|| out.to_vec())
    }
}

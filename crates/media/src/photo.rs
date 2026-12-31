//! Pictures: reading, small changes, and saving them in another format or smaller.

use crate::bad;
use fast_image_resize as fir;
use image::{DynamicImage, ImageDecoder, ImageEncoder, RgbaImage, metadata::Orientation};
use rayon::prelude::*;
use std::io::{self, Cursor};
use yonder_core::fs::Ticker;

/// The longest side of a picture that is read. A small file can claim to be gigantic.
const LONGEST: u32 = 30_000;
const MEMORY: u64 = 1 << 30;

#[derive(Clone)]
pub struct Picture {
    pub pixels: RgbaImage,
    /// The colours its numbers stand for. None means the usual ones.
    pub colours: Option<Vec<u8>>,
    /// When, where and with what it was taken
    pub details: Option<Vec<u8>>,
}

/// Reads a picture, the right way up.
pub fn read(data: &[u8]) -> io::Result<Picture> {
    let mut reader = image::ImageReader::new(Cursor::new(data)).with_guessed_format()?;
    if reader.format().is_none() {
        return read_other(data);
    }
    let mut limits = image::Limits::default();
    (limits.max_image_width, limits.max_image_height) = (Some(LONGEST), Some(LONGEST));
    limits.max_alloc = Some(MEMORY);
    reader.limits(limits);
    // Some formats have a known start but aren't built in, such as AVIF.
    let Ok(mut decoder) = reader.into_decoder() else { return read_other(data) };
    let turned = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    let colours = decoder.icc_profile().ok().flatten().filter(|p| !is_usual(p));
    let mut details = decoder.exif_metadata().ok().flatten();
    // The pixels are turned below, so nobody may turn them again.
    if let Some(details) = &mut details {
        let _ = Orientation::remove_from_exif_chunk(details);
    }
    let mut picture = DynamicImage::from_decoder(decoder).map_err(bad)?;
    picture.apply_orientation(turned);
    Ok(Picture { pixels: picture.into_rgba8(), colours, details })
}

/// Formats that need the system, such as those of phones and cameras
fn read_other(data: &[u8]) -> io::Result<Picture> {
    #[cfg(target_os = "macos")]
    if let Some(pixels) = crate::apple::read_picture(data, LONGEST) {
        return Ok(Picture { pixels, colours: None, details: None });
    }
    let _ = data;
    Err(bad("This picture can't be read"))
}

/// Whether a colour profile is only another way of saying sRGB
fn is_usual(profile: &[u8]) -> bool {
    let start = &profile[..profile.len().min(4096)];
    let plain: Vec<u8> = start.iter().copied().filter(|b| *b != 0).collect();
    plain.windows(4).any(|w| w == b"sRGB")
}

impl Picture {
    pub fn size(&self) -> (u32, u32) {
        self.pixels.dimensions()
    }

    /// With the usual colours, for screens and for formats that can't say which ones they have.
    pub fn usual(mut self) -> Self {
        use moxcms::{ColorProfile, Layout, TransformOptions};
        let Some(profile) = self.colours.take() else { return self };
        let to = ColorProfile::new_srgb();
        let Ok(from) = ColorProfile::new_from_slice(&profile) else { return self };
        let Ok(change) = from.create_transform_8bit(Layout::Rgba, &to, Layout::Rgba, TransformOptions::default())
        else {
            return self;
        };
        let row = self.pixels.width() as usize * 4;
        let old = std::mem::take(&mut self.pixels);
        let (w, h) = old.dimensions();
        let old = old.into_raw();
        let mut new = vec![0; old.len()];
        let fine =
            new.par_chunks_mut(row).zip(old.par_chunks(row)).all(|(new, old)| change.transform(old, new).is_ok());
        self.pixels = RgbaImage::from_raw(w, h, if fine { new } else { old }).expect("the same size");
        self
    }

    /// Smaller, with its proportions. Never larger.
    pub fn within(&self, longest: u32) -> Self {
        let (w, h) = self.size();
        let most = w.max(h);
        if most <= longest {
            return self.clone();
        }
        let part = |n: u32| ((n as u64 * longest as u64 + most as u64 / 2) / most as u64).max(1) as u32;
        Self { pixels: resize(&self.pixels, part(w), part(h)), ..self.clone() }
    }

    fn see_through(&self) -> bool {
        self.pixels.as_raw().par_chunks(4 * 4096).any(|c| c.as_chunks::<4>().0.iter().any(|p| p[3] != 255))
    }
}

fn resize(pixels: &RgbaImage, w: u32, h: u32) -> RgbaImage {
    let mut out = RgbaImage::new(w, h);
    let from = fir::images::ImageRef::new(pixels.width(), pixels.height(), pixels.as_raw(), fir::PixelType::U8x4);
    let to = fir::images::Image::from_slice_u8(w, h, out.as_mut(), fir::PixelType::U8x4);
    let done = match (from, to) {
        (Ok(from), Ok(mut to)) => fir::Resizer::new().resize(&from, &mut to, None).is_ok(),
        _ => false,
    };
    if done { out } else { image::imageops::thumbnail(pixels, w, h) }
}

/// What to change. Everything at its default changes nothing.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Edits {
    /// Mirrored, before it is turned
    pub mirrored: bool,
    /// Quarter turns to the right
    pub turns: u8,
    /// Made level, in degrees to the right. The corners that would be empty are cut off.
    pub tilt: f32,
    /// What stays: left, top, right and bottom, as parts of the turned picture
    pub crop: [f32; 4],
    /// From -1 to 1, all of them
    pub light: f32,
    pub contrast: f32,
    pub shadows: f32,
    pub highlights: f32,
    pub colour: f32,
    pub warmth: f32,
}

impl Default for Edits {
    fn default() -> Self {
        Self {
            mirrored: false,
            turns: 0,
            tilt: 0.,
            crop: [0., 0., 1., 1.],
            light: 0.,
            contrast: 0.,
            shadows: 0.,
            highlights: 0.,
            colour: 0.,
            warmth: 0.,
        }
    }
}

impl Edits {
    /// The size of the picture once it is turned and level, before anything is cut off
    pub fn turned_size(&self, (w, h): (u32, u32)) -> (u32, u32) {
        let (w, h) = if self.turns % 2 == 1 { (h, w) } else { (w, h) };
        let (kept_w, kept_h) = level(w as f32, h as f32, self.tilt);
        ((kept_w.round() as u32).clamp(1, w), (kept_h.round() as u32).clamp(1, h))
    }

    /// What is cut out, in pixels: left, top, width and height
    fn cut(&self, (w, h): (u32, u32)) -> (u32, u32, u32, u32) {
        let at = |part: f32, of: u32| (part.clamp(0., 1.) * of as f32).round() as u32;
        let [left, top, right, bottom] = self.crop;
        let (x, y) = (at(left, w).min(w - 1), at(top, h).min(h - 1));
        (x, y, at(right, w).clamp(x + 1, w) - x, at(bottom, h).clamp(y + 1, h) - y)
    }

    pub fn final_size(&self, size: (u32, u32)) -> (u32, u32) {
        let (_, _, w, h) = self.cut(self.turned_size(size));
        (w, h)
    }

    fn changes_colours(&self) -> bool {
        [self.light, self.contrast, self.shadows, self.highlights, self.colour, self.warmth].iter().any(|v| *v != 0.)
    }

    /// Without cutting anything off, so that the edges can still be moved
    pub fn uncropped(&self) -> Self {
        Self { crop: [0., 0., 1., 1.], ..*self }
    }

    pub fn apply(&self, picture: &Picture) -> Picture {
        let mut pixels = turn(&picture.pixels, self);
        if self.changes_colours() {
            recolour(&mut pixels, self);
        }
        Picture { pixels, colours: picture.colours.clone(), details: picture.details.clone() }
    }
}

/// The largest upright part with the same proportions inside a picture that is turned by a few degrees
fn level(w: f32, h: f32, tilt: f32) -> (f32, f32) {
    let angle = tilt.abs().to_radians();
    let (sin, cos) = angle.sin_cos();
    let scale = (w / (w * cos + h * sin)).min(h / (w * sin + h * cos));
    (w * scale, h * scale)
}

fn turn(from: &RgbaImage, edits: &Edits) -> RgbaImage {
    use image::imageops::*;
    let size = edits.turned_size(from.dimensions());
    let (x, y, w, h) = edits.cut(size);
    if edits.tilt == 0. {
        let mirrored;
        let from = if edits.mirrored {
            mirrored = flip_horizontal(from);
            &mirrored
        } else {
            from
        };
        let turned = match edits.turns % 4 {
            1 => rotate90(from),
            2 => rotate180(from),
            3 => rotate270(from),
            _ if (w, h) == from.dimensions() => return from.clone(),
            _ => return crop_imm(from, x, y, w, h).to_image(),
        };
        return if (w, h) == turned.dimensions() { turned } else { crop_imm(&turned, x, y, w, h).to_image() };
    }
    // Each new pixel looks up where it was.
    let (sin, cos) = edits.tilt.to_radians().sin_cos();
    let (full_w, full_h) = from.dimensions();
    let (turned_w, turned_h) = if edits.turns % 2 == 1 { (full_h, full_w) } else { (full_w, full_h) };
    let middle = (size.0 as f32 / 2., size.1 as f32 / 2.);
    let mut out = RgbaImage::new(w, h);
    out.par_chunks_mut(w as usize * 4).enumerate().for_each(|(row, line)| {
        let dy = (row as u32 + y) as f32 + 0.5 - middle.1;
        for (column, pixel) in line.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let dx = (column as u32 + x) as f32 + 0.5 - middle.0;
            let (u, v) = (dx * cos + dy * sin + turned_w as f32 / 2., dy * cos - dx * sin + turned_h as f32 / 2.);
            let (u, v) = match edits.turns % 4 {
                1 => (v, full_h as f32 - u),
                2 => (full_w as f32 - u, full_h as f32 - v),
                3 => (full_w as f32 - v, u),
                _ => (u, v),
            };
            let u = if edits.mirrored { full_w as f32 - u } else { u };
            *pixel = between(from, u - 0.5, v - 0.5);
        }
    });
    out
}

/// The colour between four pixels
fn between(from: &RgbaImage, x: f32, y: f32) -> [u8; 4] {
    let (w, h) = from.dimensions();
    let (x, y) = (x.clamp(0., w as f32 - 1.), y.clamp(0., h as f32 - 1.));
    let (left, top) = (x as u32, y as u32);
    let (right, bottom) = ((left + 1).min(w - 1), (top + 1).min(h - 1));
    let (fx, fy) = (x.fract(), y.fract());
    let at = |x: u32, y: u32| from.get_pixel(x, y).0;
    let (a, b, c, d) = (at(left, top), at(right, top), at(left, bottom), at(right, bottom));
    std::array::from_fn(|i| {
        let upper = a[i] as f32 * (1. - fx) + b[i] as f32 * fx;
        let lower = c[i] as f32 * (1. - fx) + d[i] as f32 * fx;
        (upper * (1. - fy) + lower * fy + 0.5) as u8
    })
}

fn recolour(pixels: &mut RgbaImage, e: &Edits) {
    // What happens to a value depends on nothing else, so it is worked out once for each of the 256.
    let curve = |gain: f32| -> [u8; 256] {
        std::array::from_fn(|i| {
            let mut v = i as f32 / 255. * gain;
            // More light moves the middle and leaves black and white where they are.
            v = v.clamp(0., 1.).powf(2f32.powf(-e.light));
            v += e.shadows * 0.6 * v * (1. - v).powi(3) * 2.;
            v += e.highlights * 0.6 * (1. - v) * v.powi(3) * 2.;
            let s = v.clamp(0., 1.);
            let steep = s * s * (3. - 2. * s);
            v = if e.contrast >= 0. { s + (steep - s) * e.contrast * 1.4 } else { s + (0.5 - s) * -e.contrast * 0.7 };
            (v.clamp(0., 1.) * 255. + 0.5) as u8
        })
    };
    let (red, green, blue) = (curve(1. + 0.18 * e.warmth), curve(1.), curve(1. - 0.18 * e.warmth));
    let much = 1. + e.colour;
    let row = pixels.width() as usize * 4;
    pixels.par_chunks_mut(row).for_each(|line| {
        for p in line.as_chunks_mut::<4>().0 {
            let rgb = [red[p[0] as usize], green[p[1] as usize], blue[p[2] as usize]].map(f32::from);
            if much == 1. {
                (p[0], p[1], p[2]) = (rgb[0] as u8, rgb[1] as u8, rgb[2] as u8);
                continue;
            }
            let grey = rgb[0] * 0.299 + rgb[1] * 0.587 + rgb[2] * 0.114;
            for i in 0..3 {
                p[i] = (grey + (rgb[i] - grey) * much + 0.5).clamp(0., 255.) as u8;
            }
        }
    });
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Format {
    Jpeg,
    Png,
    Webp,
    Avif,
    Heic,
    Tiff,
    Bmp,
    Gif,
}

impl Format {
    pub const ALL: &[Format] = &[
        Format::Jpeg,
        Format::Png,
        Format::Webp,
        Format::Avif,
        #[cfg(target_os = "macos")]
        Format::Heic,
        Format::Tiff,
        Format::Bmp,
        Format::Gif,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Format::Jpeg => "JPEG",
            Format::Png => "PNG",
            Format::Webp => "WebP",
            Format::Avif => "AVIF",
            Format::Heic => "HEIC",
            Format::Tiff => "TIFF",
            Format::Bmp => "BMP",
            Format::Gif => "GIF",
        }
    }

    pub fn ending(self) -> &'static str {
        match self {
            Format::Jpeg => "jpg",
            Format::Png => "png",
            Format::Webp => "webp",
            Format::Avif => "avif",
            Format::Heic => "heic",
            Format::Tiff => "tiff",
            Format::Bmp => "bmp",
            Format::Gif => "gif",
        }
    }

    pub fn of(ending: &str) -> Option<Self> {
        Some(match ending.to_lowercase().as_str() {
            "jpg" | "jpeg" => Format::Jpeg,
            "png" => Format::Png,
            "webp" => Format::Webp,
            "avif" => Format::Avif,
            "heic" | "heif" => Format::Heic,
            "tif" | "tiff" => Format::Tiff,
            "bmp" => Format::Bmp,
            "gif" => Format::Gif,
            _ => return None,
        })
    }

    /// Whether it leaves out what eyes hardly notice, more or less of it
    pub fn has_quality(self) -> bool {
        matches!(self, Format::Jpeg | Format::Webp | Format::Avif | Format::Heic)
    }
}

/// How to save a picture
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Save {
    pub format: Format,
    /// From 1 to 100
    pub quality: u8,
    /// The longest side, if it should be smaller
    pub longest: Option<u32>,
    /// At most this many bytes
    pub limit: Option<u64>,
    /// Keeps when, where and with what it was taken.
    pub details: bool,
}

impl Save {
    pub fn new(format: Format) -> Self {
        Self { format, quality: 85, longest: None, limit: None, details: true }
    }
}

/// The picture as a file.
pub fn write(picture: &Picture, how: &Save, ticker: &Ticker) -> io::Result<Vec<u8>> {
    let mut picture = match how.longest {
        Some(longest) => picture.within(longest),
        None => picture.clone(),
    };
    if !how.details {
        picture.details = None;
    }
    // The others can't say which colours they mean.
    if !matches!(how.format, Format::Jpeg | Format::Png) {
        picture = picture.usual();
    }
    ticker.check()?;
    let Some(limit) = how.limit else { return encode(&picture, how.format, how.quality) };
    fit(&picture, how.format, limit, ticker)
}

/// The best quality that fits, and a smaller picture if none does.
fn fit(picture: &Picture, format: Format, limit: u64, ticker: &Ticker) -> io::Result<Vec<u8>> {
    let mut picture = picture.clone();
    loop {
        if format.has_quality() {
            let (mut low, mut high, mut best) = (30, 95, None);
            while low <= high {
                ticker.check()?;
                let quality = (low + high) / 2;
                let data = encode(&picture, format, quality)?;
                if data.len() as u64 <= limit {
                    low = quality + 1;
                    best = Some(data);
                } else {
                    high = quality - 1;
                }
            }
            if let Some(best) = best {
                return Ok(best);
            }
        } else {
            let data = encode(&picture, format, 100)?;
            if data.len() as u64 <= limit {
                return Ok(data);
            }
        }
        let (w, h) = picture.size();
        if w.max(h) <= 64 {
            return Err(bad("It can't be made that small"));
        }
        picture = picture.within(w.max(h) * 4 / 5);
    }
}

fn encode(picture: &Picture, format: Format, quality: u8) -> io::Result<Vec<u8>> {
    let (w, h) = picture.size();
    let raw = picture.pixels.as_raw();
    let quality = quality.clamp(1, 100);
    let mut out = Vec::new();
    match format {
        Format::Jpeg => {
            use jpeg_encoder::{ColorType, Encoder, SamplingFactor};
            let (Ok(w), Ok(h)) = (u16::try_from(w), u16::try_from(h)) else {
                return Err(bad("JPEG can't hold a picture this large"));
            };
            let mut encoder = Encoder::new(&mut out, quality);
            encoder.set_sampling_factor(if quality >= 90 { SamplingFactor::F_1_1 } else { SamplingFactor::F_2_2 });
            encoder.set_progressive(true);
            encoder.set_optimized_huffman_tables(true);
            if let Some(profile) = &picture.colours {
                encoder.add_icc_profile(profile).map_err(bad)?;
            }
            // Longer ones don't fit into a JPEG, and hold little more than another copy of the picture.
            if let Some(details) = picture.details.as_ref().filter(|d| d.len() < 65_000) {
                encoder.add_exif_metadata(details).map_err(bad)?;
            }
            encoder.encode(&on_white(&picture.pixels), w, h, ColorType::Rgb).map_err(bad)?;
        }
        Format::Png => {
            use image::codecs::png::{CompressionType, FilterType, PngEncoder};
            let mut encoder = PngEncoder::new_with_quality(&mut out, CompressionType::Fast, FilterType::Adaptive);
            if let Some(profile) = &picture.colours {
                encoder.set_icc_profile(profile.clone()).map_err(bad)?;
            }
            if let Some(details) = &picture.details {
                encoder.set_exif_metadata(details.clone()).map_err(bad)?;
            }
            encoder.write_image(raw, w, h, image::ExtendedColorType::Rgba8).map_err(bad)?;
            // Loses nothing. Large ones would take too long for the little it saves.
            if (w as u64) * (h as u64) < 30_000_000 {
                let options = oxipng::Options::from_preset(2);
                if let Ok(smaller) = oxipng::optimize_from_memory(&out, &options) {
                    out = smaller;
                }
            }
        }
        Format::Webp => {
            if w > 16_383 || h > 16_383 {
                return Err(bad("WebP can't hold a picture this large"));
            }
            let encoder = webp::Encoder::from_rgba(raw, w, h);
            let made = encoder.encode_simple(quality == 100, quality as f32);
            out = made.map_err(|e| bad(format!("{e:?}")))?.to_vec();
        }
        Format::Avif => {
            let encoder = ravif::Encoder::new().with_quality(quality as f32).with_alpha_quality(90.).with_speed(7);
            let encoder = match &picture.details {
                Some(details) => encoder.with_exif(details.clone()),
                None => encoder,
            };
            out = if picture.see_through() {
                let pixels: Vec<ravif::RGBA8> =
                    raw.as_chunks::<4>().0.iter().map(|p| ravif::RGBA8::new(p[0], p[1], p[2], p[3])).collect();
                encoder.encode_rgba(ravif::Img::new(&pixels, w as usize, h as usize)).map_err(bad)?.avif_file
            } else {
                let pixels: Vec<ravif::RGB8> =
                    raw.as_chunks::<4>().0.iter().map(|p| ravif::RGB8::new(p[0], p[1], p[2])).collect();
                encoder.encode_rgb(ravif::Img::new(&pixels, w as usize, h as usize)).map_err(bad)?.avif_file
            };
        }
        Format::Heic => {
            #[cfg(target_os = "macos")]
            return crate::apple::write_heic(&picture.pixels, quality as f64 / 100.)
                .ok_or_else(|| bad("This Mac can't write HEIC"));
            #[cfg(not(target_os = "macos"))]
            return Err(bad("Only a Mac can write HEIC"));
        }
        Format::Tiff | Format::Bmp | Format::Gif => {
            let kind = match format {
                Format::Tiff => image::ImageFormat::Tiff,
                Format::Bmp => image::ImageFormat::Bmp,
                _ => image::ImageFormat::Gif,
            };
            let picture = DynamicImage::ImageRgba8(picture.pixels.clone());
            picture.write_to(&mut Cursor::new(&mut out), kind).map_err(bad)?;
        }
    }
    Ok(out)
}

/// For formats that can't be see-through
fn on_white(pixels: &RgbaImage) -> Vec<u8> {
    let mut out = vec![0; pixels.width() as usize * pixels.height() as usize * 3];
    let row = pixels.width() as usize;
    out.par_chunks_mut(row * 3).zip(pixels.as_raw().par_chunks(row * 4)).for_each(|(out, line)| {
        for (o, p) in out.as_chunks_mut::<3>().0.iter_mut().zip(line.as_chunks::<4>().0) {
            let a = p[3] as u32;
            for i in 0..3 {
                o[i] = ((p[i] as u32 * a + 255 * (255 - a) + 127) / 255) as u8;
            }
        }
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Red to the right, green downwards, with a blue mark at the top left
    fn sample(w: u32, h: u32) -> Picture {
        let pixels = RgbaImage::from_fn(w, h, |x, y| {
            let blue = if x < w / 8 && y < h / 8 { 255 } else { 0 };
            image::Rgba([(x * 255 / w) as u8, (y * 255 / h) as u8, blue, 255])
        });
        Picture { pixels, colours: None, details: None }
    }

    fn apart(a: &Picture, b: &Picture) -> f64 {
        assert_eq!(a.size(), b.size());
        let sum: u64 = a.pixels.as_raw().iter().zip(b.pixels.as_raw()).map(|(a, b)| a.abs_diff(*b) as u64).sum();
        sum as f64 / a.pixels.as_raw().len() as f64
    }

    #[test]
    fn every_format_comes_back() {
        let picture = sample(320, 200);
        for &format in Format::ALL {
            let data = write(&picture, &Save::new(format), &Ticker::default()).unwrap();
            // Only a Mac can read these two again.
            if cfg!(not(target_os = "macos")) && format == Format::Avif {
                continue;
            }
            let back = read(&data).unwrap_or_else(|e| panic!("{format:?}: {e}"));
            let off = apart(&picture, &back);
            let most = if format == Format::Gif { 12. } else { 4. };
            assert!(off < most, "{format:?} is off by {off}");
        }
    }

    #[test]
    fn turns_and_crops() {
        let picture = sample(80, 40);
        let blue = |p: &Picture, x: u32, y: u32| p.pixels.get_pixel(x, y).0[2] == 255;
        assert!(blue(&picture, 1, 1));
        let right = Edits { turns: 1, ..Default::default() }.apply(&picture);
        assert_eq!(right.size(), (40, 80));
        assert!(blue(&right, 38, 1), "the top left goes to the top right");
        let mirrored = Edits { mirrored: true, ..Default::default() }.apply(&picture);
        assert!(blue(&mirrored, 78, 1) && !blue(&mirrored, 1, 1));
        let four = (0..4).fold(picture.clone(), |p, _| Edits { turns: 1, ..Default::default() }.apply(&p));
        assert_eq!(apart(&four, &picture), 0.);
        let cut = Edits { crop: [0.5, 0.25, 1., 0.75], ..Default::default() };
        assert_eq!((cut.final_size((80, 40)), cut.apply(&picture).size()), ((40, 20), (40, 20)));
        assert_eq!(cut.apply(&picture).pixels.get_pixel(0, 0), picture.pixels.get_pixel(40, 10));
    }

    #[test]
    fn a_level_picture_has_no_empty_corners() {
        let picture = Picture { pixels: RgbaImage::from_pixel(300, 200, image::Rgba([9, 9, 9, 255])), ..sample(1, 1) };
        for tilt in [-30., -3., 2., 12.] {
            for turns in 0..4 {
                let edits = Edits { tilt, turns, ..Default::default() };
                let out = edits.apply(&picture);
                assert_eq!(out.size(), edits.turned_size((300, 200)));
                assert!(out.pixels.pixels().all(|p| p.0 == [9, 9, 9, 255]));
            }
        }
        // A small tilt hardly moves the middle, whichever way the picture was turned.
        let picture = sample(300, 200);
        for turns in 0..4 {
            for mirrored in [false, true] {
                let plain = Edits { turns, mirrored, ..Default::default() }.apply(&picture);
                let tilted = Edits { turns, mirrored, tilt: 0.01, ..Default::default() }.apply(&picture);
                let middle = |p: &Picture| p.pixels.get_pixel(p.size().0 / 3, p.size().1 / 3).0;
                let (a, b) = (middle(&plain), middle(&tilted));
                assert!(a.iter().zip(b).all(|(a, b)| a.abs_diff(b) < 5), "{turns} {mirrored}: {a:?} {b:?}");
            }
        }
    }

    #[test]
    fn colours_change_as_said() {
        let grey = Picture { pixels: RgbaImage::from_pixel(4, 4, image::Rgba([120, 100, 80, 200])), ..sample(1, 1) };
        let after = |e: Edits| e.apply(&grey).pixels.get_pixel(0, 0).0;
        assert_eq!(after(Edits::default()), [120, 100, 80, 200]);
        assert!(after(Edits { light: 0.5, ..Default::default() })[0] > 140);
        assert!(after(Edits { light: -0.5, ..Default::default() })[0] < 100);
        let [r, g, b, a] = after(Edits { colour: -1., ..Default::default() });
        assert!(r.abs_diff(g) < 2 && g.abs_diff(b) < 2 && a == 200);
        let warm = after(Edits { warmth: 1., ..Default::default() });
        assert!(warm[0] > 130 && warm[2] < 75);
        assert!(after(Edits { shadows: 1., ..Default::default() })[2] > 95);
    }

    #[test]
    fn keeps_to_a_limit() {
        // Noise is the hardest to make small.
        let mut seed = 7u32;
        let pixels = RgbaImage::from_fn(600, 400, |_, _| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            image::Rgba([(seed >> 24) as u8, (seed >> 16) as u8, (seed >> 8) as u8, 255])
        });
        let noise = Picture { pixels, colours: None, details: None };
        for format in [Format::Jpeg, Format::Webp, Format::Png] {
            let how = Save { limit: Some(40_000), ..Save::new(format) };
            let data = write(&noise, &how, &Ticker::default()).unwrap();
            assert!(data.len() <= 40_000 && data.len() > 10_000, "{format:?}: {}", data.len());
        }
        let small = Save { longest: Some(100), ..Save::new(Format::Png) };
        assert_eq!(read(&write(&noise, &small, &Ticker::default()).unwrap()).unwrap().size(), (100, 67));
    }

    #[test]
    fn keeps_colours_and_details() {
        let profile = moxcms::ColorProfile::new_display_p3().encode().unwrap();
        // One note: turned to the left. Big-endian, one entry.
        let details = b"MM\0\x2a\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0\x08\0\0\0\0\0\0".to_vec();
        let mut picture = sample(60, 40);
        (picture.colours, picture.details) = (Some(profile), Some(details));
        for format in [Format::Jpeg, Format::Png] {
            let kept = read(&write(&picture, &Save::new(format), &Ticker::default()).unwrap()).unwrap();
            assert!(kept.colours.is_some() && kept.details.is_some(), "{format:?}");
            // It was a sideways picture, so it was turned while it was read, and nobody turns it again.
            assert_eq!(kept.size(), (40, 60));
            let again = read(&write(&kept, &Save::new(format), &Ticker::default()).unwrap()).unwrap();
            assert_eq!(again.size(), (40, 60));
            let how = Save { details: false, ..Save::new(format) };
            assert!(read(&write(&kept, &how, &Ticker::default()).unwrap()).unwrap().details.is_none());
        }
        let usual = picture.clone().usual();
        assert!(usual.colours.is_none() && apart(&usual, &picture) > 1.);
    }

    #[test]
    fn refuses_nonsense() {
        assert!(read(b"not a picture").is_err());
        assert!(read(b"\x89PNG\r\n\x1a\n and then nothing").is_err());
        assert!(read(b"").is_err());
    }
}

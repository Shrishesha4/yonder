//! PDFs: their pages as pictures, and the text on them. macOS draws them where there is one, and Hayro elsewhere.

use crate::bad;
use hayro::hayro_interpret::{self as inside, font::GlyphRun};
use hayro::hayro_syntax::{self as syntax, DecryptionError, LoadPdfError};
use hayro::kurbo::{Affine, BezPath, Rect};
use hayro::vello_cpu::color::palette::css::WHITE;
use hayro::vello_cpu::peniko::ImageAlphaType;
use image::RgbaImage;
use std::io;
use std::path::Path;
#[cfg(target_os = "macos")]
use std::path::PathBuf;
use std::sync::Arc;

/// Pages can say that they are a kilometre wide.
const WIDEST: u32 = 6000;

pub struct Pdf {
    drawn: Drawn,
    /// A web page is one endless page. It is shown in strips: which page, from where on, and how much of it.
    strips: Option<Vec<(usize, f32, f32)>>,
}

/// How high a strip is, in points
#[cfg(target_os = "macos")]
const STRIP: f32 = 900.;

/// Where it comes from, to read the text in it
#[cfg(target_os = "macos")]
struct Origin {
    data: Data,
    password: Option<String>,
    /// Kept once someone wanted to know what is written in it
    read: std::cell::OnceCell<Option<Box<syntax::Pdf>>>,
}

#[cfg(target_os = "macos")]
impl Origin {
    fn new(data: Data, password: Option<&str>) -> Self {
        Self { data, password: password.map(Into::into), read: Default::default() }
    }

    fn read(&self) -> Option<&syntax::Pdf> {
        let read = || {
            let data = match &self.data {
                Data::Here(data) => data.clone(),
                Data::File(path) => Arc::new(std::fs::read(path).ok()?),
            };
            read(&data, self.password.as_deref()).ok().map(Box::new)
        };
        self.read.get_or_init(read).as_deref()
    }
}

#[cfg(target_os = "macos")]
enum Data {
    Here(Arc<Vec<u8>>),
    File(PathBuf),
}

enum Drawn {
    #[cfg(target_os = "macos")]
    Apple(crate::apple::pdf::Pdf, Origin),
    Hayro(Box<syntax::Pdf>),
}

#[derive(Debug)]
pub enum Problem {
    /// It needs a password, or another one
    Locked,
    Broken(io::Error),
}

fn read(data: &Arc<Vec<u8>>, password: Option<&str>) -> Result<syntax::Pdf, Problem> {
    let made = syntax::Pdf::new_with_password(data.clone(), password.unwrap_or(""));
    made.map_err(|e| match e {
        LoadPdfError::Decryption(DecryptionError::PasswordProtected) => Problem::Locked,
        _ => Problem::Broken(bad("This PDF can't be read")),
    })
}

impl Pdf {
    pub fn open(data: Vec<u8>, password: Option<&str>) -> Result<Self, Problem> {
        let data = Arc::new(data);
        #[cfg(target_os = "macos")]
        if let Some(pdf) = crate::apple::pdf::Pdf::open(&data, password)? {
            let from = Origin::new(Data::Here(data), password);
            return Ok(Self { drawn: Drawn::Apple(pdf, from), strips: None });
        }
        Self::with_hayro(data, password)
    }

    /// One that was made of something without pages. It is as if cut into parts that belong together.
    pub fn open_long(data: Vec<u8>) -> Result<Self, Problem> {
        let mut pdf = Self::open(data, None)?;
        #[cfg(target_os = "macos")]
        if matches!(pdf.drawn, Drawn::Apple(..)) {
            let mut strips = Vec::new();
            for page in 0..pdf.pages() {
                let whole = pdf.size(page).1;
                let count = (whole / STRIP).ceil().clamp(1., 2_000.) as usize;
                strips.extend((0..count).map(|n| {
                    let from = n as f32 * STRIP;
                    (page, from, (whole - from).min(STRIP))
                }));
            }
            pdf.strips = Some(strips);
        }
        pdf.strips.get_or_insert_default();
        Ok(pdf)
    }

    /// Whether its pages follow each other without a gap
    pub fn is_long(&self) -> bool {
        self.strips.is_some()
    }

    fn strip(&self, page: usize) -> Option<(usize, f32, f32)> {
        self.strips.as_ref()?.get(page).copied()
    }

    /// The same for a file on this computer. macOS only reads the parts that are looked at.
    pub fn open_file(path: &Path, password: Option<&str>) -> Result<Self, Problem> {
        #[cfg(target_os = "macos")]
        if let Some(pdf) = crate::apple::pdf::Pdf::open_file(path, password)? {
            let from = Origin::new(Data::File(path.into()), password);
            return Ok(Self { drawn: Drawn::Apple(pdf, from), strips: None });
        }
        Self::open(std::fs::read(path).map_err(Problem::Broken)?, password)
    }

    fn with_hayro(data: Arc<Vec<u8>>, password: Option<&str>) -> Result<Self, Problem> {
        let pdf = read(&data, password)?;
        if pdf.pages().is_empty() {
            return Err(Problem::Broken(bad("This PDF has no pages")));
        }
        Ok(Self { drawn: Drawn::Hayro(Box::new(pdf)), strips: None })
    }

    pub fn pages(&self) -> usize {
        if let Some(strips) = self.strips.as_ref().filter(|s| !s.is_empty()) {
            return strips.len();
        }
        match &self.drawn {
            #[cfg(target_os = "macos")]
            Drawn::Apple(pdf, _) => pdf.pages(),
            Drawn::Hayro(pdf) => pdf.pages().len(),
        }
    }

    /// Width and height in points, as the page is shown
    pub fn size(&self, page: usize) -> (f32, f32) {
        let strip = self.strip(page);
        let page = strip.map_or(page, |s| s.0);
        let (w, h) = match &self.drawn {
            #[cfg(target_os = "macos")]
            Drawn::Apple(pdf, _) => pdf.size(page),
            Drawn::Hayro(pdf) => pdf.pages().get(page).map_or((0., 0.), |p| p.render_dimensions()),
        };
        let h = strip.map_or(h, |s| s.2);
        if w >= 1. && h >= 1. { (w, h) } else { (612., 792.) }
    }

    /// A page as a picture of this width
    pub fn draw(&self, page: usize, width: u32) -> Option<RgbaImage> {
        let (w, h) = self.size(page);
        // Very long pages get narrower instead.
        let width = width.min(WIDEST).min((30_000_f32 * w / h) as u32).max(1);
        let height = ((width as f32 * h / w).round() as u32).max(1);
        match &self.drawn {
            #[cfg(target_os = "macos")]
            Drawn::Apple(pdf, _) => {
                let (page, from, much) = self.strip(page).unwrap_or((page, 0., h));
                pdf.draw(page, (from, much), width, height)
            }
            Drawn::Hayro(pdf) => {
                let page = pdf.pages().get(page)?;
                let how = hayro::PixmapSettings {
                    // Half a point more, since the size is cut off to whole numbers.
                    x_scale: (width as f32 + 0.5) / w,
                    y_scale: (height as f32 + 0.5) / h,
                    bg_color: WHITE,
                };
                let map =
                    hayro::render(page, &hayro::RenderCache::new(), &Default::default(), &Default::default(), &how);
                let (w, h) = (map.width() as u32, map.height() as u32);
                RgbaImage::from_raw(w, h, map.take_rgba8(ImageAlphaType::Alpha))
            }
        }
    }

    /// What is written on a page, line by line
    pub fn text(&self, page: usize) -> String {
        written(&self.letters(page))
    }

    /// The letters on a page in the order in which they were written, and where they stand
    pub fn letters(&self, page: usize) -> Vec<Letter> {
        let strip = self.strip(page);
        let page = strip.map_or(page, |s| s.0);
        let pdf = match &self.drawn {
            Drawn::Hayro(pdf) => pdf.as_ref(),
            #[cfg(target_os = "macos")]
            Drawn::Apple(_, from) => {
                let Some(pdf) = from.read() else { return Vec::new() };
                pdf
            }
        };
        let Some(page) = pdf.pages().get(page) else { return Vec::new() };
        let cache = inside::InterpreterCache::new();
        let (w, h) = page.render_dimensions();
        let mut context = inside::Context::new(
            inside::util::TransformExt::to_kurbo(&page.initial_transform(true)),
            Rect::new(0., 0., w as f64, h as f64),
            &cache,
            page.xref(),
            Default::default(),
        );
        let mut words = Words::default();
        inside::interpret_page(page, &mut context, &mut words);
        let mut letters = words.0;
        // How wide a letter is isn't told, but the next one begins where it ends.
        for i in 0..letters.len() {
            let next = letters.get(i + 1).filter(|n| (n.y - letters[i].y).abs() < letters[i].size * 0.5).map(|n| n.x);
            let one = &mut letters[i];
            let usual = one.size * if one.text == " " { 0.28 } else { 0.52 };
            one.wide = next.map(|x| x - one.x).filter(|w| *w > 0. && *w < one.size * 1.35).unwrap_or(usual);
        }
        if let Some((_, from, high)) = strip {
            letters.retain(|l| l.y > from && l.y <= from + high);
            letters.iter_mut().for_each(|l| l.y -= from);
        }
        letters
    }
}

/// Only listens for letters, and where they stand.
#[derive(Default)]
struct Words(Vec<Letter>);

/// A letter on a page. Its place is on the line it stands on, in points from the upper left corner of the page.
#[derive(Clone, Debug, PartialEq)]
pub struct Letter {
    pub text: String,
    pub x: f32,
    pub y: f32,
    pub wide: f32,
    pub size: f32,
}

/// What follows from where two letters stand: a space between them, a new line, or a new paragraph
fn between(last: &Letter, next: &Letter) -> &'static str {
    let (down, on) = ((next.y - last.y).abs(), next.x - last.x);
    let size = last.size.max(next.size).max(1.);
    if down > size * 0.5 || on < -size * 2. {
        if down > size * 1.9 { "\n\n" } else { "\n" }
    } else if on > size * 1.35 && last.text != " " && next.text != " " {
        " "
    } else {
        ""
    }
}

/// Letters as text. A letter's place says which line it is on, and a gap that there is a space.
pub fn written(letters: &[Letter]) -> String {
    let mut out = String::new();
    for (i, letter) in letters.iter().enumerate() {
        if i > 0 {
            out.push_str(between(&letters[i - 1], letter));
        }
        out.push_str(&letter.text);
    }
    let mut lines: Vec<&str> = out.lines().map(str::trim_end).collect();
    lines.dedup_by(|a, b| a.is_empty() && b.is_empty());
    lines.join("\n").trim().to_string()
}

/// The letter that someone points at, or the gap next to it: how many letters come before it. Counts from the nearest
/// line.
pub fn letter_at(letters: &[Letter], x: f32, y: f32) -> Option<usize> {
    let at = letter_under(letters, x, y)?;
    Some(at + usize::from(x > letters[at].x + letters[at].wide / 2.))
}

/// The letter that is nearest
pub fn letter_under(letters: &[Letter], x: f32, y: f32) -> Option<usize> {
    // Most of a letter is above the line that it stands on.
    let away = |l: &Letter| (y - (l.y - l.size * 0.35)).abs();
    // Lines beside each other, as in two columns, are told apart by how far it is to the side.
    let aside = |l: &Letter| (l.x - x).max(x - l.x - l.wide).max(0.);
    let far = |l: &Letter| {
        let down = (away(l) - l.size * 0.6).max(0.);
        down * 4. + aside(l)
    };
    letters.iter().enumerate().min_by(|a, b| far(a.1).total_cmp(&far(b.1))).map(|(at, _)| at)
}

/// The word or the line around a letter
pub fn around(letters: &[Letter], at: usize, line: bool) -> std::ops::Range<usize> {
    let at = at.min(letters.len().saturating_sub(1));
    let part = |i: usize| letters[i].text.chars().all(|c| c.is_alphanumeric() || c == '_');
    let joined = |i: usize| match line {
        // Between this letter and the one before it
        true => !between(&letters[i - 1], &letters[i]).contains('\n'),
        false => part(i - 1) && part(i) && between(&letters[i - 1], &letters[i]).is_empty(),
    };
    if letters.is_empty() {
        return 0..0;
    }
    let (mut from, mut to) = (at, at + 1);
    while from > 0 && joined(from) {
        from -= 1;
    }
    while to < letters.len() && joined(to) {
        to += 1;
    }
    from..to
}

impl inside::Device<'_> for Words {
    fn draw_path(&mut self, _: &BezPath, _: inside::DrawProps<'_>, _: &inside::DrawMode) {}
    fn push_clip_path(&mut self, _: &inside::ClipPath) {}
    fn push_transparency_group(
        &mut self,
        _: f32,
        _: Option<inside::SoftMask<'_>>,
        _: inside::BlendMode,
        _: bool,
        _: bool,
    ) {
    }
    fn draw_glyph_run(&mut self, run: &GlyphRun<'_, '_>, props: inside::DrawProps<'_>, _: &inside::DrawMode) {
        for glyph in run.glyphs() {
            use inside::hayro_cmap::BfString;
            let text = match glyph.as_unicode() {
                Some(BfString::Char(c)) => c.to_string(),
                Some(BfString::String(s)) => s,
                None => continue,
            };
            let place: Affine = props.transform * glyph.transform();
            let [_, _, c, d, x, y] = place.as_coeffs();
            // Letters are drawn on a square of a thousand parts.
            let size = (c.hypot(d) * 1000.) as f32;
            self.0.push(Letter { text, x: x as f32, y: y as f32, wide: 0., size });
        }
    }
    fn draw_image(&mut self, _: inside::Image<'_, '_>, _: inside::ImageDrawProps<'_>) {}
    fn pop_clip(&mut self) {}
    fn pop_transparency_group(&mut self) {}
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A PDF whose pages are 200 by 100 points, with a red square in the lower left corner and some text.
    pub fn sample(pages: &[(&str, u32)]) -> Vec<u8> {
        let mut objects = vec![
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            format!(
                "<< /Type /Pages /Count {} /Kids [{}] >>",
                pages.len(),
                (0..pages.len()).map(|i| format!("{} 0 R ", 4 + i * 2)).collect::<String>()
            ),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".to_string(),
        ];
        for (i, (text, turn)) in pages.iter().enumerate() {
            objects.push(format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Rotate {turn} /Contents {} 0 R \
                 /Resources << /Font << /F1 3 0 R >> >> >>",
                5 + i * 2
            ));
            let lines: String = text.lines().map(|l| format!("({l}) Tj T* ")).collect();
            let draw = format!("1 0 0 rg 0 0 50 50 re f 0 g BT /F1 12 Tf 14 TL 60 70 Td {lines}ET");
            objects.push(format!("<< /Length {} >>\nstream\n{draw}\nendstream", draw.len()));
        }
        let mut out = b"%PDF-1.4\n".to_vec();
        let mut starts = Vec::new();
        for (i, object) in objects.iter().enumerate() {
            starts.push(out.len());
            out.extend(format!("{} 0 obj\n{object}\nendobj\n", i + 1).bytes());
        }
        let table = out.len();
        out.extend(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).bytes());
        for start in starts {
            out.extend(format!("{start:010} 00000 n \n").bytes());
        }
        let end = objects.len() + 1;
        out.extend(format!("trailer\n<< /Size {end} /Root 1 0 R >>\nstartxref\n{table}\n%%EOF\n").bytes());
        out
    }

    #[test]
    fn draws_pages_alike_everywhere() {
        let data = sample(&[("Hello there", 0), ("Turned", 90)]);
        let ways = [Pdf::open(data.clone(), None).unwrap(), Pdf::with_hayro(Arc::new(data), None).unwrap()];
        for pdf in &ways {
            assert_eq!((pdf.pages(), pdf.size(0), pdf.size(1)), (2, (200., 100.), (100., 200.)));
            let page = pdf.draw(0, 400).unwrap();
            assert_eq!(page.dimensions(), (400, 200));
            assert_eq!(page.get_pixel(20, 180).0, [255, 0, 0, 255]);
            assert_eq!(page.get_pixel(20, 20).0, [255, 255, 255, 255]);
            assert!(page.pixels().filter(|p| p.0[0] < 60 && p.0[1] < 60).count() > 100, "no text");
            // Turned to the right, the lower left corner is the upper left one.
            let turned = pdf.draw(1, 100).unwrap();
            assert_eq!(turned.dimensions(), (100, 200));
            assert_eq!(turned.get_pixel(10, 10).0, [255, 0, 0, 255]);
            assert!(pdf.draw(7, 100).is_none());
        }
        let [a, b] = ways.map(|pdf| pdf.draw(0, 200).unwrap());
        let apart: u64 = a.iter().zip(b.iter()).map(|(a, b)| a.abs_diff(*b) as u64).sum();
        assert!(apart / (a.len() as u64) < 8, "{}", apart / a.len() as u64);
    }

    #[test]
    fn finds_the_text() {
        let pdf = Pdf::open(sample(&[("Hello there\nSecond line", 0), ("", 0)]), None).unwrap();
        assert_eq!(pdf.text(0), "Hello there\nSecond line");
        assert_eq!((pdf.text(1), pdf.text(9)), (String::new(), String::new()));
    }

    #[test]
    fn knows_where_letters_stand() {
        let pdf = Pdf::open(sample(&[("Hello there\nSecond line", 0)]), None).unwrap();
        let letters = pdf.letters(0);
        // The text begins 60 points from the left and 30 from the top, in letters of 12 points.
        assert!((letters[0].x - 60.).abs() < 0.1 && (letters[0].y - 30.).abs() < 0.1, "{:?}", letters[0]);
        assert!((letters[0].size - 12.).abs() < 0.1 && letters.iter().all(|l| l.wide > 1. && l.wide < 14.));
        assert_eq!(letter_at(&letters, 0., 0.), Some(0));
        assert_eq!(letter_at(&letters, 190., 26.), Some("Hello there".len()));
        let second = letter_at(&letters, 61., 41.).unwrap();
        assert_eq!(written(&letters[second..]), "Second line");
        let middle = letters[second + 2].x + 1.;
        let at = letter_at(&letters, middle, 41.).unwrap();
        assert_eq!(written(&letters[around(&letters, at, false)]), "Second");
        assert_eq!(written(&letters[around(&letters, at, true)]), "Second line");
        assert_eq!((letter_at(&[], 1., 1.), around(&[], 3, true)), (None, 0..0));
        assert_eq!(around(&letters, 500, true).end, letters.len());
    }

    #[test]
    fn refuses_nonsense() {
        assert!(matches!(Pdf::open(b"%PDF-1.4 no more".to_vec(), None), Err(Problem::Broken(_))));
        assert!(matches!(Pdf::open(Vec::new(), None), Err(Problem::Broken(_))));
    }
}

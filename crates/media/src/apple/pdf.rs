//! PDFs drawn by macOS.

use super::Canvas;
use crate::pdf::Problem;
use image::RgbaImage;
use objc2_core_foundation::{CFData, CFRetained, CFURL};
use objc2_core_graphics::*;
use std::ffi::CString;
use std::path::Path;
use std::ptr::NonNull;

pub struct Pdf(CFRetained<CGPDFDocument>);

// SAFETY: it isn't tied to a thread. It may only be used by one at a time, which is why it isn't `Sync`.
unsafe impl Send for Pdf {}

impl Pdf {
    /// None if macOS can't read it.
    pub fn open(data: &[u8], password: Option<&str>) -> Result<Option<Self>, Problem> {
        let data = CFData::from_bytes(data);
        let made = CGDataProvider::with_cf_data(Some(&data)).and_then(|p| CGPDFDocument::with_provider(Some(&p)));
        made.map_or(Ok(None), |pdf| Self::unlock(pdf, password))
    }

    /// Reads only what it needs, when it needs it.
    pub fn open_file(path: &Path, password: Option<&str>) -> Result<Option<Self>, Problem> {
        let made = CFURL::from_file_path(path).and_then(|url| CGPDFDocument::with_url(Some(&url)));
        made.map_or(Ok(None), |pdf| Self::unlock(pdf, password))
    }

    fn unlock(pdf: CFRetained<CGPDFDocument>, password: Option<&str>) -> Result<Option<Self>, Problem> {
        // It tries the empty password by itself.
        if !CGPDFDocument::is_unlocked(Some(&pdf)) {
            let word = password.and_then(|p| CString::new(p).ok()).ok_or(Problem::Locked)?;
            // SAFETY: the word ends with a zero and lives longer than the call.
            let open = unsafe {
                CGPDFDocument::unlock_with_password(Some(&pdf), NonNull::new_unchecked(word.as_ptr().cast_mut()))
            };
            if !open {
                return Err(Problem::Locked);
            }
        }
        Ok((CGPDFDocument::number_of_pages(Some(&pdf)) > 0).then_some(Self(pdf)))
    }

    pub fn pages(&self) -> usize {
        CGPDFDocument::number_of_pages(Some(&self.0))
    }

    pub fn size(&self, page: usize) -> (f32, f32) {
        let Some(page) = CGPDFDocument::page(Some(&self.0), page + 1) else { return (0., 0.) };
        let size = CGPDFPage::box_rect(Some(&page), CGPDFBox::CropBox).size;
        let turned = CGPDFPage::rotation_angle(Some(&page)).rem_euclid(180) == 90;
        let (w, h) = (size.width as f32, size.height as f32);
        if turned { (h, w) } else { (w, h) }
    }

    /// `part` is what of the page is drawn: from where on, and how much, in points from its top.
    pub fn draw(&self, page: usize, part: (f32, f32), width: u32, height: u32) -> Option<RgbaImage> {
        let page = CGPDFDocument::page(Some(&self.0), page + 1)?;
        let canvas = Canvas::new(width as usize, height as usize)?;
        let context = Some(&*canvas.context);
        CGContext::set_rgb_fill_color(context, 1., 1., 1., 1.);
        CGContext::fill_rect(context, canvas.whole());
        // The ready-made transform never makes a page larger than it is, so the size is changed here.
        let (w, h) = self.size(page_number(&page));
        CGContext::scale_ctm(context, width as f64 / w as f64, height as f64 / part.1 as f64);
        // Pages count from the bottom.
        CGContext::translate_ctm(context, 0., (part.0 + part.1 - h) as f64);
        let mut whole = canvas.whole();
        (whole.size.width, whole.size.height) = (w as f64, h as f64);
        let place = CGPDFPage::drawing_transform(Some(&page), CGPDFBox::CropBox, whole, 0, true);
        CGContext::concat_ctm(context, place);
        CGContext::clip_to_rect(context, CGPDFPage::box_rect(Some(&page), CGPDFBox::CropBox));
        CGContext::draw_pdf_page(context, Some(&page));
        canvas.pixels()
    }
}

/// Counted from zero
fn page_number(page: &CGPDFPage) -> usize {
    CGPDFPage::page_number(Some(page)) - 1
}

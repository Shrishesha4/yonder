//! Files that are written as text but mean something to look at: Markdown, web pages, notebooks and vector drawings.

use std::cell::RefCell;
use std::collections::HashMap;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use yonder_core::fs::Fs;
use yonder_core::place::{clean, percent_decode};
use yonder_core::theme::Theme;
use yonder_core::{Kind, Location, Meta};
use yonder_media::office::Document;
use yonder_media::page;

/// Larger ones are shown as the text that they are.
pub const LARGEST: u64 = 12 << 20;
/// Pictures of a page may be this large, and together so large if they come from a server.
const PICTURE: u64 = 40 << 20;
const FROM_SERVER: u64 = 20 << 20;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Written {
    Markdown,
    Web,
    Notebook,
    Drawing,
}

pub fn written(path: &Path) -> Option<Written> {
    let ending = path.extension()?.to_string_lossy().to_lowercase();
    Some(match &ending[..] {
        "md" | "markdown" | "mdown" | "mkd" | "mdx" => Written::Markdown,
        "html" | "htm" | "xhtml" => Written::Web,
        "ipynb" => Written::Notebook,
        "svg" => Written::Drawing,
        _ => return None,
    })
}

/// The files that belong to a page. They are read once, however often it is drawn, unless they changed.
#[derive(Default)]
pub struct Kept(Mutex<HashMap<PathBuf, Known>>);

/// What a file was like when it was read, and what was in it
type Known = (Meta, Arc<Vec<u8>>);

impl Kept {
    /// Reads a file that a page asks for, if it is a usual one and not too large.
    fn get(&self, fs: &dyn Fs, path: &Path, limit: u64) -> Option<Arc<Vec<u8>>> {
        let meta = fs.stat(path, true).ok()?;
        if meta.kind != Kind::File || meta.size > limit {
            return None;
        }
        let lock = || self.0.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((then, data)) = lock().get(path)
            && (then.size, then.modified) == (meta.size, meta.modified)
        {
            return Some(data.clone());
        }
        let mut data = Vec::with_capacity(meta.size as usize);
        fs.reader(path).ok()?.take(limit).read_to_end(&mut data).ok()?;
        let data = Arc::new(data);
        lock().insert(path.into(), (meta, data.clone()));
        Some(data)
    }
}

/// The file that a page means by a name. On Windows, a name can lead to another computer, and that one would learn that
/// somebody looks at the page. So it has to be on the same disk.
fn meant(dir: &Path, name: &str) -> Option<PathBuf> {
    let slash = |at: usize| matches!(name.as_bytes().get(at), Some(b'/' | b'\\'));
    if slash(0) && slash(1) {
        return None;
    }
    let path = clean(&dir.join(name));
    (path.components().next() == dir.components().next()).then_some(path)
}

/// The text as a page with the pictures that lie beside it
pub fn page(
    kind: Written,
    text: &str,
    place: &Location,
    fs: &dyn Fs,
    kept: &Kept,
    theme: &Theme,
) -> io::Result<Document> {
    let left = RefCell::new(if place.source.is_remote() { FROM_SERVER } else { u64::MAX });
    let parent = place.parent().unwrap_or_else(|| place.clone());
    let picture = |name: &str| {
        let name = percent_decode(name.split(['?', '#']).next()?);
        let limit = PICTURE.min(*left.borrow());
        let data = kept.get(fs, &meant(&parent.path, &name)?, limit)?;
        *left.borrow_mut() -= data.len() as u64;
        Some(data)
    };
    Ok(match kind {
        Written::Markdown => page::markdown(text, theme, &picture),
        Written::Notebook => page::notebook(text, theme, &picture)?,
        Written::Web | Written::Drawing => page::html(text, theme, &picture),
    })
}

/// The page as a browser draws it, where there is one to ask
#[cfg(target_os = "macos")]
pub async fn drawn(
    text: &str,
    place: &Location,
    hub: Arc<yonder_core::ssh::Hub>,
    kept: Arc<Kept>,
    width: f64,
    cx: &mut gpui::AsyncApp,
) -> Option<yonder_media::pdf::Pdf> {
    let source = place.source.clone();
    let read = move |path: &str| {
        let fs = hub.fs(&source, yonder_core::ssh::Lane::Browse).ok()?;
        kept.get(&*fs, Path::new(path), PICTURE)
    };
    let made = crate::web::pdf(text, &place.path, Arc::new(read), width, cx).await?;
    crate::state::off(move || yonder_media::pdf::Pdf::open_long(made).ok()).await
}

#[cfg(test)]
mod tests {
    use super::meant;
    use std::path::{Path, PathBuf};

    #[test]
    fn a_page_only_means_files_on_its_own_disk() {
        let dir = Path::new("/home/ada/docs");
        assert_eq!(meant(dir, "sea.png"), Some(PathBuf::from("/home/ada/docs/sea.png")));
        assert_eq!(meant(dir, "../assets/./sea.png"), Some(PathBuf::from("/home/ada/assets/sea.png")));
        assert_eq!(meant(dir, "/srv/sea.png"), Some(PathBuf::from("/srv/sea.png")));
        for far in ["//far.example/share/sea.png", r"\\far.example\share\sea.png", r"/\far.example\share\sea.png"] {
            assert_eq!(meant(dir, far), None, "{far}");
        }
        #[cfg(windows)]
        for far in [r"\\?\UNC\far.example\share\sea.png", r"D:\sea.png", r"\\.\pipe\x"] {
            assert_eq!(meant(Path::new(r"C:\docs"), far), None, "{far}");
        }
    }
}

//! The index of this computer's folders: starts and ends it as the settings say, and passes on its news.

use crate::state::{Yonder, change_settings, off, yonder};
use futures::StreamExt;
use gpui::*;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use yonder_core::config::{Settings, home};
use yonder_core::index::{self, Index};

/// Without access to all files, macOS would ask the person about each of these.
const GUARDED: [&str; 6] = ["~/Desktop", "~/Documents", "~/Downloads", "~/Library", "~/Pictures", "~/Music"];

pub fn follow_settings(old: Option<&Settings>, cx: &mut App) {
    let mut options = yonder(cx).settings.index.clone();
    if old.is_some_and(|o| o.index == options) {
        return;
    }
    let before = cx.global_mut::<Yonder>().index.take();
    if !options.enabled {
        // It holds the names of all files, so it goes when nobody wants it any more.
        if old.is_some_and(|o| o.index.enabled) {
            off(move || {
                before.iter().for_each(|b| b.end());
                index::forget()
            })
            .detach();
        }
        return tell(cx);
    }
    if crate::welcome::has_access() == Some(false) {
        options.leave_out.extend(GUARDED.map(String::from));
    }
    let (news, mut coming) = futures::channel::mpsc::channel::<()>(1);
    let wake = Arc::new(move || _ = news.clone().try_send(()));
    let index = Index::start(&options, index::file(), wake, before);
    cx.global_mut::<Yonder>().index = Some(Arc::new(index));
    // Ends with the index, which holds the other end.
    cx.spawn(async move |cx| {
        while coming.next().await.is_some() {
            cx.update(tell);
            cx.background_executor().timer(Duration::from_millis(250)).await;
        }
    })
    .detach();
}

/// Tells the open folders and the settings page that something is new.
fn tell(cx: &mut App) {
    let open: Vec<_> = yonder(cx).open.iter().filter_map(|f| f.upgrade()).collect();
    for folder in open {
        folder.update(cx, |folder, cx| folder.know_sizes(cx));
    }
    yonder(cx).index_news.clone().update(cx, |_, cx| cx.notify());
}

/// How an exception to a folder is written
pub fn written(path: &Path) -> String {
    match path.strip_prefix(home()) {
        Ok(rest) if !rest.as_os_str().is_empty() => format!("~{}{}", std::path::MAIN_SEPARATOR, rest.display()),
        _ => path.display().to_string(),
    }
}

/// Puts a name or a path into one of the two lists of exceptions, or into none.
pub fn except(text: &str, left_out: Option<bool>, cx: &mut App) {
    change_settings(
        |s| {
            s.index.leave_out.retain(|t| t != text);
            s.index.only_sizes.retain(|t| t != text);
            match left_out {
                Some(true) => s.index.leave_out.push(text.into()),
                Some(false) => s.index.only_sizes.push(text.into()),
                None => {}
            }
        },
        cx,
    );
}

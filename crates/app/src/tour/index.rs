//! The index: its page in the settings, and what it is good for.

use super::{Tour, names};
use crate::prefs::Section;
use crate::state::{change_settings, yonder};
use gpui::App;
use std::fs;
use std::path::Path;
use yonder_core::index::{self, Doing, Status};

fn status(cx: &App) -> Option<Status> {
    yonder(cx).index.as_ref().map(|i| i.status())
}

fn press(t: &mut Tour, name: &str) {
    match t.at(name) {
        Some(place) => t.click(place.center()),
        None => t.check(&format!("{name} is there"), false),
    }
}

/// For the documentation
pub fn for_docs(t: &mut Tour) {
    t.with(|_, _, cx| change_settings(|s| s.index.enabled = true, cx));
    t.with(|s, window, cx| s.open_prefs(Section::Index, window, cx));
    t.see("the index is ready", &|_, cx| status(cx).is_some_and(|s| s.doing == Doing::Resting && s.full != 0));
    t.wait(400);
    t.picture("docs-index");
    t.keys("escape");
}

pub fn index(t: &mut Tour, home: &Path) {
    let project = home.join("Projects");
    let rests = |cx: &App| status(cx).is_some_and(|s| s.doing == Doing::Resting && s.full != 0);
    t.part("index", |t| {
        t.go(&project);
        t.see("nobody knows how large folders are", &|s, cx| s.folder(cx).read(cx).sizes.iter().all(|s| s.is_none()));
        t.with(|s, window, cx| s.open_prefs(Section::Index, window, cx));
        t.wait(300);
        t.picture("settings-index-off");
        press(t, "index-switch");
        t.see("the switch starts it", &|_, cx| yonder(cx).index.is_some());
        t.see("it reads everything", &|_, cx| rests(cx));
        t.wait(400);
        t.picture("settings-index");
        t.see("and knows how much there is", &|_, cx| {
            status(cx).is_some_and(|s| s.sum.files > 10 && s.sum.bytes > 100)
        });
        t.see("it is on the disk", &|_, cx| status(cx).is_some_and(|s| s.on_disk > 0) && index::file().is_file());

        press(t, "index-pause");
        t.see("it pauses", &|_, cx| status(cx).is_some_and(|s| s.doing == Doing::Paused));
        t.picture("settings-index-paused");
        press(t, "index-pause");
        t.see("and goes on", &|_, cx| rests(cx));
        t.keys("escape");
        t.see("the open folder has all sizes at once", &|s, cx| {
            let folder = s.folder(cx).read(cx);
            !folder.sizes.is_empty()
                && folder.listing.entries.iter().zip(&folder.sizes).all(|(e, s)| !e.is_dir() || s.is_some())
        });
        t.picture("sizes-from-index");
    });
    t.part("index and changes", |t| {
        t.cx.update(|cx| change_settings(|s| s.index.enabled = true, cx));
        t.see("it reads everything", &|_, cx| rests(cx));
        t.go(&project);
        let size = |cx: &App| yonder(cx).index.as_ref().and_then(|i| i.sum(&home.join("Projects"))).map(|s| s.bytes);
        let before = t.cx.update(|cx| size(cx)).unwrap_or(0);
        let new = project.join("lighthouse/deep/down.bin");
        fs::create_dir_all(new.parent().expect("a folder")).expect("a folder");
        fs::write(&new, vec![1; 30_000]).expect("a file");
        // The system tells after some seconds.
        for _ in 0..60 {
            if t.cx.update(|cx| size(cx)) == Some(before + 30_000) {
                break;
            }
            t.wait(250);
        }
        t.see("it hears of a file deep down", &|_, cx| size(cx) == Some(before + 30_000));
        t.keys("cmd-p");
        t.write("downbin");
        t.see("which is found by name", &|s, _| s.palette.is_some());
        t.wait(200);
        t.picture("find-with-index");
        t.keys("escape");
        fs::remove_dir_all(new.parent().expect("a folder")).expect("removes it");
    });
    t.part("exceptions of the index", |t| {
        t.cx.update(|cx| change_settings(|s| s.index.enabled = true, cx));
        t.see("it reads everything", &|_, cx| rests(cx));
        t.with(|s, window, cx| s.open_prefs(Section::Index, window, cx));
        t.wait(200);
        t.with(|s, _, cx| s.prefs.as_ref().map(|p| p.read(cx).scroll.scroll_to_bottom()));
        t.wait(100);
        press(t, "index-exception");
        t.write("lighthouse");
        t.keys("enter");
        t.see("what was typed is an exception", &|_, cx| yonder(cx).settings.index.leave_out == ["lighthouse"]);
        t.see("so it reads again", &|_, cx| rests(cx));
        t.picture("settings-index-exception");
        t.keys("escape");
        t.go(home);
        t.see("folders around it have no size", &|s, cx| {
            let (all, folder) = (names(s, cx), s.folder(cx).read(cx));
            let at = all.iter().position(|n| n == "Projects").expect("the projects");
            let (i, _) = folder.entry(at).expect("the row");
            folder.sizes[i].is_none()
        });
        t.cx.update(|cx| crate::indexing::except("lighthouse", None, cx));
        t.see("until it is no exception any more", &|s, cx| {
            let folder = s.folder(cx).read(cx);
            rests(cx) && folder.listing.entries.iter().zip(&folder.sizes).all(|(e, s)| !e.is_dir() || s.is_some())
        });
        t.cx.update(|cx| change_settings(|s| s.index.enabled = false, cx));
        t.see("switched off, nothing of it stays", &|_, cx| yonder(cx).index.is_none() && !index::file().exists());
    });
}

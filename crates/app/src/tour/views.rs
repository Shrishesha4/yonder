//! The ways to look at a folder, and what `Cmd+W` closes.

use super::{Tour, chosen, names};
use crate::prefs::Section;
use crate::state::yonder;
use std::fs;
use std::path::Path;
use yonder_core::config::{Layout, Tiles};

pub fn views(t: &mut Tour, home: &Path) {
    let project = home.join("Projects/lighthouse");
    t.part("cards", |t| {
        t.go(home.join("Pictures"));
        t.keys("cmd-alt-3");
        t.see("cards are shown", &|s, cx| s.folder(cx).read(cx).layout == Layout::Cards);
        t.keys("home right down");
        t.see("the arrows go in all directions", &|s, cx| {
            let folder = s.folder(cx).read(cx);
            folder.columns > 1 && folder.cursor == Some(folder.columns + 1)
        });
        t.wait(900);
        t.picture("view-cards");
    });
    t.part("names only", |t| {
        let many = home.join("Many");
        fs::create_dir_all(&many).expect("a folder");
        for i in 0..150 {
            fs::write(many.join(format!("leaf {i}.txt")), "green").expect("a file");
        }
        t.go(&many);
        t.keys("cmd-alt-4");
        t.wait(100);
        t.keys("home down right");
        t.see("right goes to the next column", &|s, cx| {
            let folder = s.folder(cx).read(cx);
            folder.in_column > 5 && folder.cursor == Some(folder.in_column + 1)
        });
        t.picture("view-names");
        t.keys("end");
        t.wait(100);
        let moved = t.with(|s, _, cx| s.folder(cx).read(cx).side.offset().x);
        t.check("the last one is brought into sight", f32::from(moved) < -100.);
        t.keys("home");
        t.wait(100);
        let moved = t.with(|s, _, cx| s.folder(cx).read(cx).side.offset().x);
        t.check("and the first one again", f32::from(moved) == 0.);
        t.go(&project);
        fs::remove_dir_all(&many).expect("removes it");
    });
    t.part("tree", |t| {
        t.go(&project);
        t.keys("cmd-alt-5");
        t.keys("home");
        let before = t.with(|s, _, cx| names(s, cx).len());
        t.write("src");
        t.keys("right");
        t.see("a folder opens where it is", &|s, cx| names(s, cx).iter().any(|n| n.starts_with("src/")));
        t.keys("right");
        t.see("right again goes into it", &|s, cx| {
            let folder = s.folder(cx).read(cx);
            folder.at_cursor().is_some_and(|(p, _)| p.path.parent() == Some(&folder.place().path.join("src")))
        });
        t.picture("view-tree");
        let inside = t.with(|s, _, cx| s.folder(cx).read(cx).at_cursor()).expect("a file").0;
        t.keys("f2");
        t.write("keeper");
        t.keys("enter");
        let there = |place: &yonder_core::Location| {
            place.path.with_file_name(format!("keeper.{}", place.path.extension().unwrap_or_default().display()))
        };
        t.see("what is in it can be renamed", &|_, _| there(&inside).exists() && !inside.path.exists());
        t.see("and stays under the cursor", &|s, cx| chosen(s, cx).first().is_some_and(|n| n.starts_with("keeper")));
        t.keys("cmd-z");
        t.see("and back", &|_, _| inside.path.exists());
        fs::write(project.join("src/new here.txt"), "hello").expect("writes");
        t.see("what is new in an open folder shows up", &|s, cx| {
            names(s, cx).contains(&"src/new here.txt".to_string())
        });
        fs::remove_file(project.join("src/new here.txt")).expect("removes it");
        t.see("and what is gone goes", &|s, cx| !names(s, cx).contains(&"src/new here.txt".to_string()));
        t.keys("cmd-f");
        t.write("main");
        t.see("a filter keeps the folders of what it finds", &|s, cx| {
            let names = names(s, cx);
            names.first().is_some_and(|n| n == "src") && names.iter().any(|n| n == "src/main.rs")
        });
        t.keys("escape escape escape");
        t.see("and lets go", &|s, cx| names(s, cx).len() > before);
        t.keys("home");
        t.write("src");
        t.see("the cursor is on the folder", &|s, cx| chosen(s, cx) == ["src"]);
        t.keys("left");
        t.see("left closes it", &|s, cx| names(s, cx).len() == before);
    });
    t.part("columns", |t| {
        t.go(&project);
        t.keys("cmd-alt-6");
        t.keys("home");
        t.see("the folders above and the one under the cursor are there", &|s, cx| {
            let folder = s.folder(cx).read(cx);
            let above = folder.place().parent().expect("a folder above");
            let under = folder.at_cursor().expect("a folder").0;
            [above, under].iter().all(|p| folder.near.get(p).is_some_and(|n| !n.order.is_empty()))
        });
        t.picture("view-columns");
        t.keys("right");
        t.see("right goes in", &|s, cx| s.folder(cx).read(cx).place().path == project.join("assets"));
        t.keys("left");
        t.see("left goes out", &|s, cx| s.folder(cx).read(cx).place().path == project);
        t.write("Cargo.toml");
        t.see("a file is shown beside it", &|s, cx| {
            s.folder(cx).read(cx).peek.as_ref().is_some_and(|q| q.read(cx).shows(cx) == "lines")
        });
        t.picture("view-columns-file");
    });
    t.part("gallery", |t| {
        t.go(home.join("Pictures"));
        t.keys("cmd-alt-7");
        t.keys("end");
        let last = t.with(|s, _, cx| s.folder(cx).read(cx).cursor);
        t.keys("left");
        t.see("left goes to the one before", &|s, cx| s.folder(cx).read(cx).cursor.map(|c| c + 1) == last);
        t.see("and it is shown large", &|s, cx| {
            let folder = s.folder(cx).read(cx);
            folder.peek.as_ref().is_some_and(|q| !["busy", "nothing"].contains(&q.read(cx).shows(cx)))
        });
        t.wait(700);
        t.picture("view-gallery");
    });
    t.part("large pictures", |t| {
        t.go(home.join("Pictures"));
        t.keys("cmd-alt-2 cmd-alt-= cmd-alt-=");
        let tiles = |t: &mut Tour| t.cx.update(|cx| yonder(cx).settings.look.tiles);
        let now = tiles(t);
        t.check("the pictures are larger", now == Tiles::Huge);
        t.wait(1200);
        t.picture("view-huge");
        t.keys("cmd-alt-- cmd-alt--");
        let now = tiles(t);
        t.check("and as before", now == Tiles::Medium);
        let at = t.at("layout").expect("the button for it").center();
        t.click(at);
        t.see("all ways are in one menu", &|s, _| s.menu.is_some());
        t.picture("view-menu");
        t.keys("escape cmd-alt-1");
    });
    t.part("closing", |t| {
        let tabs = |t: &mut Tour| t.with(|s, _, cx| s.pane().read(cx).tabs.len());
        t.go(&project);
        t.keys("home cmd-t");
        t.go(&project);
        let before = tabs(t);
        t.write("Cargo.toml");
        t.keys("space");
        t.see("quick look is open", &|s, _| s.quick.is_some());
        t.keys("cmd-w");
        t.see("the first one closes it", &|s, _| s.quick.is_none());
        t.keys("cmd-e");
        t.see("the editor is open", &|s, _| s.sheet.is_some());
        t.keys("cmd-w");
        t.see("and then the editor", &|s, _| s.sheet.is_none());
        t.with(|s, window, cx| s.open_prefs(Section::Look, window, cx));
        t.keys("cmd-w");
        t.see("and the settings", &|s, _| s.prefs.is_none());
        let now = tabs(t);
        t.check("all tabs are still there", now == before);
        for _ in 1..before {
            t.keys("cmd-w");
        }
        t.see("each closes one tab", &|s, cx| s.pane().read(cx).tabs.len() == 1);
        t.go(&project);
        t.keys("cmd-w");
        t.see("the last one makes room for the home folder", &|s, cx| s.folder(cx).read(cx).place().path == home);
        t.keys("cmd-w");
        t.see("and the window stays", &|_, cx| {
            yonder(cx).toasts.last().is_some_and(|t| t.text.contains("the last tab"))
        });
        t.picture("last-tab");
        t.keys("cmd-shift-t");
        t.see("a closed tab comes back", &|s, cx| s.folder(cx).read(cx).place().path == project);
    });
}

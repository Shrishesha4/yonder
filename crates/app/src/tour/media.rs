//! The part of the walk that looks at pictures, films and documents, and changes them.

use super::*;
use crate::editor::Editor;
use crate::retouch::Retouch;
use crate::trim::Trim;

const SAMPLES: &[(&str, &[u8])] = &[
    ("Aurora.mp4", include_bytes!("../../samples/Aurora.mp4")),
    ("Budget 2026.xlsx", include_bytes!("../../samples/Budget 2026.xlsx")),
    ("Dusk.webm", include_bytes!("../../samples/Dusk.webm")),
    ("Garden plan.docx", include_bytes!("../../samples/Garden plan.docx")),
    ("Hum.m4a", include_bytes!("../../samples/Hum.m4a")),
    ("Locked.pdf", include_bytes!("../../samples/Locked.pdf")),
    ("Night sky.pptx", include_bytes!("../../samples/Night sky.pptx")),
    ("Star atlas.pdf", include_bytes!("../../samples/Star atlas.pdf")),
    ("hills.jpg", include_bytes!("../../samples/hills.jpg")),
    ("stars.csv", include_bytes!("../../samples/stars.csv")),
];

/// Puts the samples into a folder of their own.
pub fn desk(home: &Path) -> PathBuf {
    let desk = home.join("Desk");
    fs::create_dir_all(&desk).expect("makes a folder");
    for (name, data) in SAMPLES {
        fs::write(desk.join(name), data).expect("writes a sample");
    }
    desk
}

fn shows(what: &'static str) -> impl Fn(&Shell, &App) -> bool {
    move |s, cx| s.quick.as_ref().is_some_and(|q| q.read(cx).shows(cx) == what)
}

impl Tour {
    fn select(&mut self, desk: &Path, name: &str) {
        let place = Location::local(desk.join(name));
        self.with(|s, window, cx| {
            s.quick = None;
            window.defer(cx, move |window, cx| Shell::go(place, false, window, cx));
        });
        self.see(&format!("{name} is selected"), &|s, cx| chosen(s, cx) == [name]);
    }

    /// Opens quick look for a file.
    fn look_at(&mut self, desk: &Path, name: &str) {
        self.select(desk, name);
        self.keys("space");
    }

    fn clipboard(&mut self) -> String {
        self.cx.update(|cx| cx.read_from_clipboard().and_then(|c| c.text())).unwrap_or_default()
    }

    /// Selects text in quick look with the mouse, and copies it.
    fn selects_text(&mut self, what: &str, picture: &str) {
        let empty =
            |t: &mut Self| t.cx.update(|cx| cx.write_to_clipboard(gpui::ClipboardItem::new_string(String::new())));
        let body = self.at("look-body").expect("what is looked at");
        let from = body.origin + point(body.size.width * 0.3, body.size.height * 0.2);
        let to = body.origin + point(body.size.width * 0.6, body.size.height * 0.6);
        // So that the letters of a PDF are known
        let window = self.any();
        self.cx.simulate_mouse_move(window, from, None, Modifiers::default());
        self.wait(400);
        empty(self);
        self.drag(from, to, picture);
        self.keys("cmd-c");
        self.wait(300);
        let text = self.clipboard();
        self.check(&format!("text of {what} can be selected and copied ({} letters)", text.len()), text.len() > 20);
        self.copies_all(what, &text);
    }

    /// All of it, with the keyboard and with the button
    fn copies_all(&mut self, what: &str, text: &str) {
        let empty =
            |t: &mut Self| t.cx.update(|cx| cx.write_to_clipboard(gpui::ClipboardItem::new_string(String::new())));
        empty(self);
        self.keys("cmd-a cmd-c");
        self.wait(400);
        let all = self.clipboard();
        let much = all.len() > text.len() && all.contains(text.lines().next().unwrap_or("nothing").trim());
        self.check(&format!("all of {what} can be copied ({} letters)", all.len()), much);
        empty(self);
        let at = self.at("copy-text").expect("the button").center();
        self.click(at);
        self.wait(400);
        let again = self.clipboard();
        self.check(&format!("the button copies {what} too"), again == all);
    }

    /// Like `see`, but the window is drawn all the time, as films need.
    fn watch(&mut self, what: &str, look: Look) {
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(8) && !self.with(|shell, _, cx| look(shell, cx)) {
            self.wait(12);
            self.draw();
        }
        self.see(what, look);
    }
}

pub fn viewing(t: &mut Tour, home: &Path) {
    let desk = desk(home);
    t.part("a pdf", |t| {
        t.look_at(&desk, "Star atlas.pdf");
        t.see("the pages of a PDF are shown", &shows("pages"));
        t.picture("look-pdf");
        let view = t.with(|s, _, cx| s.quick.as_ref().and_then(|q| q.read(cx).pages())).expect("the pages");
        let body = t.at("look-body").expect("what is looked at").center();
        let window = t.any();
        t.cx.simulate_mouse_move(window, body, None, Modifiers::default());
        t.see("the letters of a PDF are found", &|_, cx| view.read(cx).letter(0, 12).is_some());
        let (from, to) = t.with(|_, _, cx| (view.read(cx).letter(0, 0), view.read(cx).letter(0, 9)));
        t.drag(from.expect("a letter"), to.expect("a letter") + point(px(30.), px(0.)), "pdf-selected");
        t.keys("cmd-c");
        t.wait(300);
        let text = t.clipboard();
        t.check(&format!("text of a PDF can be selected and copied ({text:?})"), text == "Star atlas");
        t.copies_all("a PDF", &text);
        for _ in 0..3 {
            let at = t.at("larger").expect("the button").center();
            t.click(at);
        }
        t.wait(300);
        t.picture("pdf-larger");
        t.look_at(&desk, "Locked.pdf");
        t.see("a PDF with a password asks for it", &shows("locked"));
        t.with(|s, _, cx| s.quick.clone().expect("quick look").update(cx, |q, cx| q.unlock("rigel", cx)));
        t.see("a wrong one doesn't open it", &shows("locked"));
        t.with(|s, _, cx| s.quick.clone().expect("quick look").update(cx, |q, cx| q.unlock("vega", cx)));
        t.see("the right one does", &shows("pages"));
        t.keys("space");
    });
    t.part("tables", |t| {
        t.look_at(&desk, "Budget 2026.xlsx");
        t.see("the cells of a workbook are shown", &shows("grid"));
        t.with(|s, _, cx| {
            let grid = s.quick.as_ref().and_then(|q| q.read(cx).grid()).expect("a table");
            grid.update(cx, |g, cx| {
                g.select((1, 0), (2, 2), cx);
                g.copy(cx);
            });
        });
        let copied = t.cx.update(|cx| cx.read_from_clipboard().and_then(|c| c.text())).unwrap_or_default();
        t.check(&format!("cells are copied with tabs ({copied:?})"), copied.starts_with("Jan 2026\t950.00\t"));
        t.picture("look-table");
        t.look_at(&desk, "stars.csv");
        t.see("text with commas is a table too", &shows("grid"));
        t.picture("look-csv");
        let at = t.at("as-text").expect("the way back to text").center();
        t.click(at);
        t.see("and can be shown as text", &shows("lines"));
        t.selects_text("plain text", "lines-selected");
        t.keys("space");
    });
    t.part("documents", |t| {
        t.look_at(&desk, "Garden plan.docx");
        t.see("a Word document is shown", &shows("paper"));
        t.wait(200);
        t.picture("look-document");
        t.selects_text("a document", "document-selected");
        t.look_at(&desk, "Night sky.pptx");
        t.see("slides are shown", &shows("deck"));
        t.wait(300);
        t.picture("look-slides");
        t.selects_text("slides", "slides-selected");
        t.keys("space");
    });
    t.part("written pages", |t| {
        fs::write(desk.join("Star guide.md"), include_str!("../../samples/Star guide.md")).expect("writes");
        fs::write(desk.join("stars.svg"), include_str!("../../samples/stars.svg")).expect("writes");
        t.look_at(&desk, "Star guide.md");
        t.see("Markdown is shown as a page", &shows("page"));
        t.picture("look-markdown");
        t.selects_text("a written page", "markdown-selected");
        let page = |s: &Shell, cx: &App| s.quick.as_ref().and_then(|q| q.read(cx).paper());
        t.see("without its signs", &|s, cx| {
            let words = page(s, cx).map(|p| p.read(cx).words().to_string()).unwrap_or_default();
            words.contains("A small guide to the night sky") && !words.contains("**")
        });
        let paper = t.with(|s, _, cx| page(s, cx)).expect("a page");
        let follow = |t: &mut Tour, link: &'static str| {
            let paper = paper.clone();
            t.with(move |_, window, cx| {
                window.defer(cx, move |window, cx| paper.update(cx, |p, cx| p.follow(link, window, cx)));
            });
        };
        follow(t, "#how-to-find-them");
        t.see("a link leads to its heading", &|s, cx| page(s, cx).is_some_and(|p| p.read(cx).top() > 3));
        t.picture("look-markdown-below");
        let at = t.at("as-text").expect("the button").center();
        t.click(at);
        t.see("and it can be read as text", &shows("lines"));
        t.click(at);
        t.see("and as a page again", &shows("page"));
        follow(t, "stars.svg");
        t.see("a link to a file goes there", &|s, cx| chosen(s, cx) == ["stars.svg"]);
        t.see("a vector drawing is shown", &shows("svg"));
        t.keys("space");
    });
    #[cfg(target_os = "macos")]
    t.part("web pages", |t| {
        // Whoever is asked for anything is counted.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("listens");
        listener.set_nonblocking(true).expect("doesn't wait");
        let far = format!("http://{}", listener.local_addr().expect("an address"));
        let page = include_str!("../../samples/Tides.html").replace("http://example.org", &far);
        fs::write(desk.join("Tides.html"), page).expect("writes");
        fs::write(desk.join("stars.svg"), include_str!("../../samples/stars.svg")).expect("writes");
        fs::write(desk.join("tides.css"), include_str!("../../samples/tides.css")).expect("writes");
        t.look_at(&desk, "Tides.html");
        t.watch("a web page is drawn as a browser does", &shows("pages"));
        t.watch("all of what is in sight", &|s, cx| {
            s.quick.as_ref().and_then(|q| q.read(cx).pages()).is_some_and(|p| p.read(cx).drawn() > 1)
        });
        t.picture("look-web");
        t.wait(800);
        let mut heard = Vec::new();
        while let Ok((mut stream, _)) = listener.accept() {
            stream.set_read_timeout(Some(Duration::from_millis(200))).expect("a time");
            let mut start = [0; 80];
            let n = std::io::Read::read(&mut stream, &mut start).unwrap_or(0);
            heard.push(String::from_utf8_lossy(&start[..n]).lines().next().unwrap_or("just a call").to_string());
        }
        if !heard.is_empty() {
            println!("heard: {heard:?}");
        }
        t.check("and nobody on the network hears of it", heard.is_empty());
        let at = t.at("as-text").expect("the button").center();
        t.click(at);
        t.see("it can be read as text too", &shows("lines"));
        t.keys("space");
    });
    t.part("films", |t| {
        t.look_at(&desk, "Aurora.mp4");
        t.watch("a film is shown", &shows("film"));
        let time =
            |s: &Shell, cx: &App| s.quick.as_ref().and_then(|q| q.read(cx).film()).map_or(0., |f| f.read(cx).time());
        t.watch("and plays by itself", &|s, cx| time(s, cx) > 0.3);
        t.picture("look-film");
        let at = t.at("film").expect("the film").center();
        t.click(at);
        t.see("a click holds it", &|s, cx| {
            s.quick.as_ref().and_then(|q| q.read(cx).film()).is_some_and(|f| !f.read(cx).is_playing())
        });
        t.look_at(&desk, "Hum.m4a");
        t.see("a sound is there", &shows("film"));
        t.picture("look-sound");
        if yonder_media::ffmpeg::program().is_some() {
            t.look_at(&desk, "Dusk.webm");
            t.watch("a film that macOS doesn't know is shown with ffmpeg", &shows("film"));
            t.watch("and plays", &|s, cx| time(s, cx) > 0.3);
            t.picture("look-webm");
        } else {
            println!("        without ffmpeg");
        }
        t.keys("space");
    });
    t.part("a photo", |t| {
        t.look_at(&desk, "hills.jpg");
        t.see("a picture is shown", &shows("photo"));
        let at = t.at("larger").map(|b| b.center());
        t.check("it has buttons to make it larger", at.is_some());
        if let Some(at) = at {
            (0..5).for_each(|_| t.click(at));
        }
        t.picture("look-photo");
        t.keys("space");
    });
}

pub fn editing(t: &mut Tour, home: &Path) {
    let desk = desk(home);
    let code = "use std::fmt;\n\n/// A lamp\npub struct Lamp {\n\tname: String,\n\twatts: u32,\n}\n";
    fs::write(desk.join("lamp.rs"), code).expect("writes");
    let read = |name: &str| fs::read_to_string(desk.join(name)).expect("reads");
    fn whole(s: &Shell, cx: &App) -> String {
        super::tool::<Editor>(s).map(|e| e.read(cx).whole()).unwrap_or_default()
    }
    t.part("the text editor", |t| {
        t.select(&desk, "lamp.rs");
        t.keys("cmd-e");
        t.see("the editor is open", &|s, cx| whole(s, cx) == code);
        t.keys("cmd-down");
        t.write("impl Lamp {");
        t.keys("enter");
        t.write("fn on(&self) {}");
        t.see("a new line starts where the last one did, and one step further", &|s, cx| {
            whole(s, cx).ends_with("}\nimpl Lamp {\n\tfn on(&self) {}")
        });
        t.keys("enter");
        t.keys("shift-tab");
        t.write("}");
        t.keys("up up cmd-/");
        t.see("a line becomes a comment", &|s, cx| whole(s, cx).contains("// impl Lamp {"));
        t.keys("cmd-/");
        t.see("and is one no more", &|s, cx| whole(s, cx).ends_with("}\nimpl Lamp {\n\tfn on(&self) {}\n}"));
        t.picture("editor");
        t.keys("escape");
        t.see("nothing gets lost without asking", &|s, _| s.dialogs.len() == 1 && s.sheet.is_some());
        t.picture("editor-unsaved");
        t.keys("escape");
        t.see("it can go on", &|s, _| s.dialogs.is_empty() && s.sheet.is_some());
        t.check("nothing was written yet", read("lamp.rs") == code);
        t.keys("cmd-s");
        t.see("saving writes the file", &|_, _| fs::read_to_string(desk.join("lamp.rs")).unwrap().ends_with("{}\n}"));
        t.keys("cmd-z cmd-z cmd-z cmd-z cmd-z cmd-z cmd-z cmd-z cmd-z cmd-z");
        t.see("everything can be taken back", &|s, cx| whole(s, cx) == code);
        t.keys("cmd-shift-z cmd-shift-z cmd-shift-z cmd-shift-z cmd-shift-z cmd-shift-z cmd-shift-z cmd-shift-z");
        t.see("and done again", &|s, cx| whole(s, cx).ends_with("\tfn on(&self) {}\n}"));
        t.keys("escape");
        t.see("a saved one closes at once", &|s, _| s.sheet.is_none() && s.dialogs.is_empty());
    });
    t.part("a table to work on", |t| {
        let path = desk.join("Beds.csv");
        let text = "bed,plant,height\r\nnorth,rose,120\r\nsouth,\"ivy, the old one\",900\r\neast,fern,\r\n";
        fs::write(&path, text).expect("writes a table");
        t.select(&desk, "Beds.csv");
        t.keys("cmd-e");
        let table = |s: &Shell, cx: &App| super::tool::<Editor>(s).and_then(|e| e.read(cx).table().cloned());
        t.see("a table opens as one", &|s, cx| {
            s.sheet.is_some() && table(s, cx).is_some_and(|g| g.read(cx).is_there())
        });
        t.keys("down right right");
        t.see("the arrows go from cell to cell", &|s, cx| {
            table(s, cx).and_then(|g| g.read(cx).cursor()) == Some((1, 2))
        });
        t.write("130");
        t.keys("enter");
        t.see("typing replaces what was there", &|s, cx| whole(s, cx).contains("north,rose,130"));
        t.see("and goes on below", &|s, cx| table(s, cx).and_then(|g| g.read(cx).cursor()) == Some((2, 2)));
        t.keys("left enter end");
        t.write(", \"really\"");
        t.picture("edit-table-cell");
        t.keys("tab");
        t.see("what is special gets quotes", &|s, cx| {
            whole(s, cx).contains("south,\"ivy, the old one, \"\"really\"\"\",900")
        });
        t.keys("cmd-z");
        t.see("and back", &|s, cx| whole(s, cx).contains("south,\"ivy, the old one\",900"));
        t.keys("cmd-down");
        t.write("west");
        t.keys("tab");
        t.write("moss");
        t.keys("escape");
        t.see("a new row can be typed below the last", &|s, cx| whole(s, cx).ends_with("\n,west,\n"));
        t.see("and escape forgets", &|s, cx| !whole(s, cx).contains("moss"));
        t.keys("cmd-z");
        t.cx.update(|cx| cx.write_to_clipboard(gpui::ClipboardItem::new_string("oak\t2000\nelm\t1800".into())));
        t.keys("cmd-up home right cmd-v");
        t.see("what a spreadsheet copied can be pasted", &|s, cx| {
            whole(s, cx).starts_with("bed,oak,2000\nnorth,elm,1800\n")
        });
        t.keys("cmd-z");
        let grid = t.with(|s, _, cx| table(s, cx)).expect("a table");
        t.cx.update(|cx| {
            grid.update(cx, |_, cx| cx.emit(crate::cells::Change::Sort { column: 2, descending: true }));
        });
        t.see("rows can be sorted", &|s, cx| whole(s, cx).contains("height\nsouth,"));
        t.keys("cmd-z");
        t.keys("cmd-f");
        t.write("fern");
        t.see("finding leads to the cell", &|s, cx| table(s, cx).and_then(|g| g.read(cx).cursor()) == Some((3, 1)));
        t.keys("escape");
        let at = t.at("as-text").expect("the button").center();
        t.click(at);
        t.see("it can be looked at as text", &|s, cx| table(s, cx).is_none());
        let at = t.at("as-text").expect("the button").center();
        t.click(at);
        t.see("and as a table again", &|s, cx| table(s, cx).and_then(|g| g.read(cx).cursor()) == Some((3, 1)));
        t.picture("edit-table");
        t.keys("cmd-s");
        t.wait(400);
        let saved = fs::read_to_string(&path).expect("reads");
        t.check("only the changed cell is different in the file", saved == text.replace("120", "130"));
        t.keys("escape");
        t.see("nothing is left to save", &|s, _| s.sheet.is_none() && s.dialogs.is_empty());
        fs::remove_file(&path).expect("removes it");
    });
    t.part("text and what it looks like", |t| {
        fs::write(desk.join("Star guide.md"), include_str!("../../samples/Star guide.md")).expect("writes");
        fs::write(desk.join("stars.svg"), include_str!("../../samples/stars.svg")).expect("writes");
        fs::write(desk.join("Hello.html"), "<h1>Hello</h1><p>there").expect("writes");
        t.cx.update(|cx| crate::state::change_settings(|s| s.look.font_size = 11., cx));
        t.select(&desk, "Star guide.md");
        t.keys("cmd-e");
        let page = |s: &Shell, cx: &App| {
            let beside = super::tool::<Editor>(s)?.read(cx).beside()?.clone();
            Some(beside.read(cx).paper()?.read(cx).words().to_string())
        };
        t.see("the page stands beside the text", &|s, cx| page(s, cx).is_some_and(|p| p.contains("no telescope")));
        t.keys("cmd-down");
        t.write("Goodnight, **moon**.");
        t.see("it follows what is typed", &|s, cx| page(s, cx).is_some_and(|p| p.ends_with("Goodnight, moon.\n")));
        t.picture("edit-markdown");
        t.keys("cmd-shift-v");
        t.see("the page can have all of the room", &|s, cx| page(s, cx).is_some());
        t.picture("edit-markdown-page");
        t.keys("cmd-shift-v");
        t.see("or the text", &|s, cx| s.sheet.is_some() && page(s, cx).is_none());
        t.keys("cmd-z cmd-z cmd-z cmd-z escape");
        t.see("nothing changed, so it closes", &|s, _| s.sheet.is_none() && s.dialogs.is_empty());
        for name in ["Hello.html", "stars.svg"] {
            t.select(&desk, name);
            t.keys("cmd-e");
            t.watch(&format!("{name} is shown beside its text"), &|s, cx| {
                let beside = super::tool::<Editor>(s).and_then(|e| e.read(cx).beside().cloned());
                beside.is_some_and(|b| b.read(cx).is_there(cx))
            });
            t.picture(&format!("edit-{}", name.split('.').next().unwrap().to_lowercase()));
            t.keys("escape");
        }
        t.cx.update(|cx| crate::state::change_settings(|s| s.look.font_size = 13., cx));
    });
    t.part("find and replace", |t| {
        fs::write(desk.join("poem.txt"), "The sea is wide.\nThe sea is deep.\nNo sea without a shore\n")
            .expect("writes");
        t.select(&desk, "poem.txt");
        t.keys("cmd-e");
        t.see("the editor is open again", &|s, cx| whole(s, cx).starts_with("The sea"));
        t.keys("cmd-alt-f");
        t.write("sea");
        t.keys("tab");
        t.write("lake");
        t.picture("editor-replace");
        t.keys("enter");
        t.see("one is replaced", &|s, cx| whole(s, cx).starts_with("The lake is wide.\nThe sea"));
        let at = t.at("replace-all").expect("the button").center();
        t.click(at);
        t.see("then all of them", &|s, cx| !whole(s, cx).contains("sea"));
        t.keys("escape");
        t.see("escape ends the search only", &|s, _| s.sheet.is_some() && s.dialogs.is_empty());
        // Something else writes to it in the meantime.
        std::thread::sleep(Duration::from_millis(1100));
        fs::write(desk.join("poem.txt"), "Another poem\n").expect("writes");
        t.keys("cmd-s");
        t.see("a file that changed meanwhile isn't overwritten", &|s, _| s.dialogs.len() == 1);
        t.check("it still has the other text", read("poem.txt") == "Another poem\n");
        t.keys("enter");
        t.see("saving it anyway needs a yes", &|_, _| {
            fs::read_to_string(desk.join("poem.txt")).unwrap().starts_with("The lake is wide")
        });
        t.keys("escape");
    });
    t.part("a long text", |t| {
        let long: String = (0..200_000).map(|n| format!("{n}: the lamp turns once every ten seconds\n")).collect();
        fs::write(desk.join("long.txt"), &long).expect("writes");
        t.select(&desk, "long.txt");
        t.keys("cmd-e");
        t.see("a long text opens", &|s, cx| super::tool::<Editor>(s).is_some_and(|e| e.read(cx).lines() > 200_000));
        let start = Instant::now();
        for _ in 0..20 {
            t.keys("x");
        }
        t.draw();
        let each = start.elapsed().as_millis() / 20;
        t.check(&format!("typing is quick in it ({each} ms, 30 of them waiting)"), each < 60);
        t.keys("cmd-down");
        t.write("the end");
        t.picture("editor-long");
        t.see("the end is where it should be", &|s, cx| whole(s, cx).ends_with("ten seconds\nthe end"));
        t.keys("escape");
        t.see("it asks again", &|s, _| s.dialogs.len() == 1);
        let at = t.at("other").expect("the other button").center();
        t.click(at);
        t.see("and can be dropped", &|s, _| s.sheet.is_none() && s.dialogs.is_empty());
        t.check("then the file is as it was", read("long.txt") == long);
    });
}

/// A picture with few colours in large areas, whose size and light are easy to check
fn size_of(path: &Path) -> Option<(u32, u32)> {
    Some(yonder_media::photo::read(&fs::read(path).ok()?).ok()?.size())
}

pub fn making(t: &mut Tour, home: &Path) {
    let desk = desk(home);
    t.part("the photo editor", |t| {
        let was = fs::read(desk.join("hills.jpg")).expect("reads");
        let (w, h) = size_of(&desk.join("hills.jpg")).expect("a picture");
        let edits = |s: &Shell, cx: &App| super::tool::<Retouch>(s).map(|e| e.read(cx).edits());
        t.select(&desk, "hills.jpg");
        t.keys("cmd-e");
        t.see("the photo editor is open", &|s, cx| super::tool::<Retouch>(s).is_some_and(|e| e.read(cx).is_drawn()));
        t.picture("retouch");
        let at = t.at("shape-2").expect("the square").center();
        t.click(at);
        t.see("a square is cut out", &|s, cx| {
            edits(s, cx).is_some_and(|e| {
                let (a, b) = e.final_size((w, h));
                a.abs_diff(b) <= 1 && a.max(b) == w.min(h)
            })
        });
        let line = t.at("light").expect("the brightness");
        t.drag(line.center(), point(line.right() - line.size.width * 0.25, line.center().y), "retouch-light");
        t.see("it gets brighter", &|s, cx| edits(s, cx).is_some_and(|e| e.light > 0.3));
        let line = t.at("tilt").expect("the level");
        t.drag(line.center(), point(line.center().x + px(20.), line.center().y), "retouch-level");
        t.see("and level", &|s, cx| {
            edits(s, cx).is_some_and(|e| e.tilt > 0.5) && super::tool::<Retouch>(s).unwrap().read(cx).is_drawn()
        });
        t.picture("retouch-changed");
        t.keys("cmd-z");
        t.see("a pull is one step back", &|s, cx| edits(s, cx).is_some_and(|e| e.tilt == 0. && e.light > 0.3));
        t.keys("cmd-r");
        t.see("it turns", &|s, cx| edits(s, cx).is_some_and(|e| e.turns == 1));
        t.keys("escape");
        t.see("nothing gets lost without asking", &|s, _| s.dialogs.len() == 1 && s.sheet.is_some());
        t.keys("escape");
        let at = t.at("save-copy").expect("the button").center();
        t.click(at);
        t.see("the copy is written", &|_, _| desk.join("hills copy.jpg").exists());
        let side = w.min(h);
        t.check(
            "it is a square",
            size_of(&desk.join("hills copy.jpg")).is_some_and(|(a, b)| a.abs_diff(side) <= 1 && b.abs_diff(side) <= 1),
        );
        t.check("the original stays as it is", fs::read(desk.join("hills.jpg")).is_ok_and(|now| now == was));
        t.see("and is selected", &|s, cx| s.sheet.is_none() && chosen(s, cx) == ["hills copy.jpg"]);
    });
    t.part("converting pictures", |t| {
        t.select(&desk, "hills.jpg");
        t.keys("cmd-alt-k");
        t.see("the sheet is open", &|s, _| s.sheet.is_some());
        let at = t.at("format-WebP").expect("the kind").center();
        t.click(at);
        let at = t.at("longest-640").expect("the size").center();
        t.click(at);
        t.wait(900);
        t.picture("convert");
        t.keys("enter");
        t.see("a smaller one of another kind is there", &|_, _| {
            size_of(&desk.join("hills.webp")).is_some_and(|(w, h)| w.max(h) == 640)
        });
    });
    t.part("cutting a film", |t| {
        t.select(&desk, "Aurora.mp4");
        t.keys("cmd-e");
        t.see("the film is open with its pictures", &|s, cx| {
            super::tool::<Trim>(s).is_some_and(|e| e.read(cx).has_strip())
        });
        let whole = t.with(|s, _, cx| super::tool::<Trim>(s).unwrap().read(cx).part());
        let strip = t.at("strip").expect("the strip");
        let start = t.at("trim-start").expect("the handle").center();
        t.drag(start, point(strip.left() + strip.size.width * 0.25, start.y), "trim-start");
        let end = t.at("trim-end").expect("the handle").center();
        t.drag(end, point(strip.left() + strip.size.width * 0.75, end.y), "trim-end");
        let near = |a: f64, b: f64| (a - b).abs() < whole.end * 0.03;
        t.see("the handles follow", &|s, cx| {
            let part = super::tool::<Trim>(s).unwrap().read(cx).part();
            near(part.start, whole.end * 0.25) && near(part.end, whole.end * 0.75)
        });
        t.wait(500);
        t.picture("trim");
        let at = t.at("save-film").expect("the button").center();
        t.click(at);
        let made = desk.join("Aurora copy.mp4");
        t.see("the part is saved", &|s, cx| {
            made.exists() && yonder(cx).jobs.read(cx).running() == 0 && s.sheet.is_none()
        });
        let long = yonder_media::film::info(&made).map(|i| i.seconds).unwrap_or(0.);
        t.check(&format!("it is half as long ({long:.2} of {:.2} s)", whole.end), near(long, whole.end / 2.));
    });
    t.part("converting films", |t| {
        t.select(&desk, "Aurora copy.mp4");
        t.keys("cmd-alt-k");
        t.see("the sheet is open again", &|s, _| s.sheet.is_some());
        let at = t.at("kind-GIF").expect("the kind").center();
        t.click(at);
        t.picture("convert-film");
        t.keys("enter");
        t.see("it became a moving picture", &|_, cx| {
            desk.join("Aurora copy.gif").exists() && yonder(cx).jobs.read(cx).running() == 0
        });
        t.keys("cmd-z");
        t.see("which can be taken back", &|_, _| !desk.join("Aurora copy.gif").exists());
        t.check(
            "nothing incomplete is left",
            fs::read_dir(&desk).unwrap().flatten().all(|e| !e.file_name().to_string_lossy().starts_with(".yonder")),
        );
    });
}

/// For the documentation
pub fn for_docs(t: &mut Tour, home: &Path) {
    let desk = desk(home);
    fs::write(desk.join("Star guide.md"), include_str!("../../samples/Star guide.md")).expect("writes");
    fs::write(desk.join("stars.svg"), include_str!("../../samples/stars.svg")).expect("writes");
    t.select(&desk, "Star guide.md");
    t.keys("cmd-e");
    t.see("the page stands beside its text", &|s, cx| {
        let beside = super::tool::<Editor>(s).and_then(|e| e.read(cx).beside().cloned());
        beside.is_some_and(|b| b.read(cx).is_there(cx))
    });
    t.wait(300);
    t.picture("docs-beside");
    t.keys("escape");
    t.select(&desk, "stars.csv");
    t.keys("cmd-e");
    t.see("the table is open", &|s, cx| super::tool::<Editor>(s).is_some_and(|e| e.read(cx).table().is_some()));
    t.keys("down right right");
    t.wait(300);
    t.picture("docs-table");
    t.keys("escape");
    t.select(&desk, "hills.jpg");
    t.keys("cmd-e");
    t.see("the photo editor is open", &|s, cx| super::tool::<Retouch>(s).is_some_and(|e| e.read(cx).is_drawn()));
    let at = t.at("shape-2").expect("the square").center();
    t.click(at);
    let line = t.at("light").expect("the brightness");
    t.drag(line.center(), point(line.right() - line.size.width * 0.35, line.center().y), "retouch-light");
    t.wait(300);
    t.picture("docs-retouch");
    t.keys("escape");
    t.see("it asks about the changes", &|s, _| s.dialogs.len() == 1);
    let at = t.at("sheet-drop").map(|b| b.center());
    match at {
        Some(at) => t.click(at),
        None => t.with(|s, _, _| {
            s.dialogs.clear();
            s.sheet = None;
        }),
    }
}

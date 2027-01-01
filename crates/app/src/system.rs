//! What Yonder asks of the system: opening files, the clipboard, terminals, and copies of server files that are being worked on.

use crate::folder::plain;
use crate::jobs;
use crate::state::{Clip, Tone, Yonder, change_places, off, rewatch, small_change, toast, toast_with, yonder};
use gpui::*;
use std::collections::HashSet;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::SystemTime;
use yonder_core::cache::Shelf;
use yonder_core::ops::{Action as Work, SavedBack, Task as Order, save_back};
use yonder_core::ssh::Lane;
use yonder_core::{Entry, Location, Meta, Source, config};

/// Where copies of server files are kept while they are looked at or worked on.
pub fn server_files() -> Shelf {
    Shelf::new("server-files")
}

/// A server file that was opened here. When its copy is saved, the change goes back.
struct Edit {
    place: Location,
    copy: PathBuf,
    /// The original as it was when the copy was made
    seen: Meta,
    /// The copy as it was then
    was: (u64, Option<SystemTime>),
    busy: bool,
}

#[derive(Default)]
pub struct Edits(Vec<Edit>);

impl Edits {
    pub fn dirs(&self) -> Vec<PathBuf> {
        self.0.iter().filter_map(|e| e.copy.parent().map(Path::to_path_buf)).collect()
    }
}

fn stamp(path: &Path) -> (u64, Option<SystemTime>) {
    std::fs::metadata(path).map_or((0, None), |m| (m.len(), m.modified().ok()))
}

fn copy_of(place: &Location) -> PathBuf {
    let key = Shelf::key(&[&place.to_string()]);
    server_files().dir.join(key).join(place.path.file_name().unwrap_or(OsStr::new("file")))
}

/// Opens a file with its app, or in the editor. A file on a server is fetched first.
pub fn open(place: Location, entry: Entry, edit: bool, cx: &mut App) {
    if place.source == Source::LOCAL {
        return open_path(&place.path, edit, cx);
    }
    fetch(place, entry, move |copy, cx| open_path(copy, edit, cx), cx);
}

/// Opens a file in the editor at a line, if that is an editor that can be told so.
pub fn open_at(place: Location, entry: Entry, line: Option<u32>, cx: &mut App) {
    let go = move |path: &Path, cx: &mut App| {
        let editor = yonder(cx).settings.apps.editor.clone().unwrap_or_default().to_lowercase();
        let scheme = [
            ("cursor", "cursor"),
            ("windsurf", "windsurf"),
            ("codium", "vscodium"),
            ("code", "vscode"),
            ("zed", "zed"),
        ]
        .into_iter()
        .find(|(name, _)| editor.contains(name) && !editor.contains("xcode"));
        match (scheme, line) {
            (Some((_, scheme)), Some(line)) => cx.open_url(&format!("{scheme}://file{}:{line}", encoded(path))),
            _ => open_path(path, true, cx),
        }
    };
    if place.source == Source::LOCAL {
        return go(&place.path, cx);
    }
    fetch(place, entry, go, cx);
}

/// For an address, in which some letters have another meaning
fn encoded(path: &Path) -> String {
    let mut out = String::new();
    for byte in path.to_string_lossy().bytes() {
        match byte {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'/' | b'-' | b'_' | b'.' | b'~' => out.push(byte as char),
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    if out.starts_with('/') { out } else { format!("/{out}") }
}

/// Asks what a file is before going on with it, for places that didn't come from an open folder.
pub fn with_entry(place: Location, then: impl FnOnce(Location, Entry, &mut App) + 'static, cx: &mut App) {
    let hub = yonder(cx).hub.clone();
    let at = place.clone();
    let work = off(move || hub.fs(&at.source, Lane::Browse)?.stat(&at.path, true));
    cx.spawn(async move |cx| {
        let meta = work.await;
        cx.update(|cx| match meta {
            Err(e) => toast(Tone::Bad, plain(&e), None, cx),
            Ok(meta) => {
                let mut one = yonder_core::Listing::default();
                let name = place.path.file_name().unwrap_or_default();
                let entry = one.push(name, meta.kind, meta.size, meta.modified);
                (entry.mode, entry.uid, entry.gid) = (meta.mode, meta.uid, meta.gid);
                let entry = *entry;
                then(place, entry, cx)
            }
        });
    })
    .detach();
}

/// Gets a copy of a file from a server, or uses the one that is there, and then goes on with it.
pub fn fetch(place: Location, entry: Entry, then: impl FnOnce(&Path, &mut App) + 'static, cx: &mut App) {
    let copy = copy_of(&place);
    let edits = &yonder(cx).edits.0;
    if edits.iter().any(|e| e.place == place) && copy.exists() {
        // Being worked on: a fresh copy would throw that work away.
        return then(&copy, cx);
    }
    let seen = Meta {
        kind: yonder_core::Kind::File,
        size: entry.size,
        modified: entry.modified,
        mode: entry.mode,
        uid: entry.uid,
        gid: entry.gid,
    };
    let dir = copy.parent().expect("a folder of its own").to_path_buf();
    let fresh = std::fs::metadata(&copy).is_ok_and(|m| {
        let time =
            m.modified().ok().and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok()).map(|d| d.as_secs() as i64);
        m.len() == entry.size && time == Some(entry.modified)
    });
    let from = place.clone();
    let note = move |cx: &mut App| {
        let edit = Edit { place: place.clone(), was: stamp(&copy), copy: copy.clone(), seen, busy: false };
        let edits = &mut cx.global_mut::<Yonder>().edits.0;
        edits.retain(|e| e.place != place);
        edits.push(edit);
        rewatch(cx);
        then(&copy, cx);
    };
    if fresh {
        return note(cx);
    }
    // The folder was made for this one file.
    let cleared = std::fs::remove_dir_all(&dir)
        .or_else(|e| if e.kind() == std::io::ErrorKind::NotFound { Ok(()) } else { Err(e) });
    if let Err(e) = cleared.and_then(|_| private_dir(&dir)) {
        return toast(Tone::Bad, plain(&e), None, cx);
    }
    let order = Order::new(Work::Copy, vec![from], Some(Location::local(&dir)));
    let then: jobs::Then = Box::new(move |outcome, cx| {
        let [(_, Some(to))] = &outcome.done[..] else { return };
        #[cfg(target_os = "macos")]
        crate::mac::quarantine(&to.path);
        let _ = to;
        note(cx);
    });
    jobs::start_then(order, then, cx);
}

/// Only for this user: what is on a server may be secret.
pub fn private_dir(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    #[cfg(unix)]
    std::fs::set_permissions(dir, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
    Ok(())
}

/// A copy was saved, so its original gets the change.
pub fn copies_changed(dirs: &HashSet<PathBuf>, cx: &mut App) {
    let y = cx.global_mut::<Yonder>();
    let mut due = Vec::new();
    for edit in &mut y.edits.0 {
        let Some(dir) = edit.copy.parent() else { continue };
        let real = dir.canonicalize().unwrap_or_else(|_| dir.to_path_buf());
        if (dirs.contains(dir) || dirs.contains(&real))
            && !edit.busy
            && edit.copy.exists()
            && stamp(&edit.copy) != edit.was
        {
            edit.busy = true;
            due.push(edit.place.clone());
        }
    }
    for place in due {
        send_back(place, false, cx);
    }
}

/// Puts a changed copy back on its server. Unless `force`d, only if nobody changed the original in the meantime.
pub fn send_back(place: Location, force: bool, cx: &mut App) {
    let Some(edit) = yonder(cx).edits.0.iter().find(|e| e.place == place) else { return };
    let (copy, seen) = (edit.copy.clone(), (!force).then_some(edit.seen));
    let was = stamp(&copy);
    let at = place.clone();
    let what = format!("You don't have the rights to save “{}” on {}.", place.name(), place.source.label());
    let stamp_of = copy.clone();
    let quiet = off(move || {
        let copy = stamp_of;
        // Editors write in several steps. Wait until the file has been quiet for a moment.
        let mut last = stamp(&copy);
        for _ in 0..20 {
            std::thread::sleep(std::time::Duration::from_millis(150));
            let now = stamp(&copy);
            if now == last {
                break;
            }
            last = now;
        }
        last
    });
    cx.spawn(async move |cx| {
        let last = quiet.await;
        let path = at.path.clone();
        let save = move |fs: &dyn yonder_core::Fs| save_back(&copy, fs, &path, seen.as_ref()).map(|r| (r, last));
        let work = cx.update(|cx| small_change(&at, Lane::Transfer, what, save, cx));
        let (result, _) = work.await;
        cx.update(|cx| {
            let edits = &mut cx.global_mut::<Yonder>().edits.0;
            let Some(edit) = edits.iter_mut().find(|e| e.place == place) else { return };
            edit.busy = false;
            let name = place.name();
            match result {
                Ok((SavedBack::Saved(meta), stamp)) => {
                    edit.seen = meta;
                    edit.was = stamp;
                    let host = place.source.label();
                    toast(Tone::Good, format!("Saved {name} on {host}"), None, cx);
                    if let Some(parent) = place.parent() {
                        yonder(cx).jobs.clone().update(cx, |_, cx| cx.emit(jobs::JobEvent::Changed(vec![parent])));
                    }
                }
                Ok((SavedBack::Changed(_), _)) => {
                    edit.was = was;
                    let detail =
                        "Someone else changed the original meanwhile, so yours was not saved there. Your copy is safe.";
                    let action: Box<dyn Action> = Box::new(ReplaceOriginal(place.to_string().into()));
                    toast_with(
                        Tone::Bad,
                        format!("{name} was not saved"),
                        Some(detail.into()),
                        Some(("Replace it anyway".into(), action)),
                        cx,
                    );
                }
                Err(e) => {
                    edit.was = was;
                    let action: Box<dyn Action> = Box::new(ReplaceOriginal(place.to_string().into()));
                    let detail = match yonder_core::fs::is_stopped(&e) {
                        true => "Your copy is safe.".to_string(),
                        false => format!("{}. Your copy is safe.", plain(&e).trim_end_matches('.')),
                    };
                    toast_with(
                        Tone::Bad,
                        format!("{name} was not saved on the server"),
                        Some(detail.into()),
                        Some(("Try again".into(), action)),
                        cx,
                    );
                }
            }
        });
    })
    .detach();
}

/// Saves a copy over its original even though that has changed.
#[derive(Clone, PartialEq, Debug, Action)]
#[action(namespace = yonder, no_json)]
pub struct ReplaceOriginal(pub SharedString);

/// The switch that lets Yonder into all folders of this Mac
pub fn open_access_settings(cx: &mut App) {
    cx.open_url("x-apple.systempreferences:com.apple.preference.security?Privacy_AllFiles");
}

fn open_path(path: &Path, edit: bool, cx: &mut App) {
    let editor = yonder(cx).settings.apps.editor.clone().filter(|_| edit);
    match editor {
        Some(editor) => open_with(path, Path::new(&editor), cx),
        #[cfg(target_os = "macos")]
        None if edit => run(Command::new("open").arg("-t").arg(path), cx),
        None => cx.open_with_system(path),
    }
}

/// Runs something short, and says so if it can't.
fn run(command: &mut Command, cx: &mut App) {
    let name = command.get_program().to_string_lossy().into_owned();
    let child = command
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .spawn();
    match child {
        Err(e) => toast(Tone::Bad, format!("{name} can't be started: {}", plain(&e)), None, cx),
        Ok(child) => {
            let done = off(move || child.wait_with_output());
            cx.spawn(async move |cx| {
                if let Ok(out) = done.await
                    && !out.status.success()
                {
                    let text = String::from_utf8_lossy(&out.stderr).trim().to_string();
                    let text = if text.is_empty() { format!("{name} didn't work") } else { text };
                    cx.update(|cx| toast(Tone::Bad, text, None, cx));
                }
            })
            .detach();
        }
    }
}

pub fn open_with(path: &Path, app: &Path, cx: &mut App) {
    if cfg!(target_os = "macos") {
        // A path to a program, or an app by its name
        if app.is_absolute() && app.extension().is_none_or(|e| e != "app") {
            return run(Command::new(app).arg(path), cx);
        }
        return run(Command::new("open").arg("-a").arg(app).arg(path), cx);
    }
    run(Command::new(app).arg(path), cx)
}

pub fn apps_for(path: &Path) -> Vec<(String, PathBuf)> {
    #[cfg(target_os = "macos")]
    return crate::mac::apps_for(path);
    #[cfg(not(target_os = "macos"))]
    {
        let _ = path;
        Vec::new()
    }
}

pub fn eject(path: PathBuf, cx: &mut App) {
    if cfg!(target_os = "macos") {
        run(Command::new("diskutil").arg("eject").arg(path), cx);
    } else {
        run(Command::new("umount").arg(path), cx);
    }
}

/// Opens a terminal in a folder, here or on its server.
pub fn terminal(place: &Location, cx: &mut App) {
    let chosen = yonder(cx).settings.apps.terminal.clone();
    let hub = &yonder(cx).hub;
    let remote = match &place.source {
        Source::Local { .. } => None,
        Source::S3 { .. } => return toast(Tone::Plain, "A storage has no terminal", None, cx),
        Source::Docker { .. } => match hub.container_command(&place.source, &place.path) {
            Some(command) => Some(command),
            None => return toast(Tone::Bad, "Docker wasn't found on this computer", None, cx),
        },
        Source::Ssh { host, .. } => match hub.shell_command(host, &place.path) {
            Some(command) => Some(command),
            None => return toast(Tone::Bad, "This server's name can't be used in a terminal", None, cx),
        },
    };
    #[cfg(target_os = "macos")]
    {
        let app = chosen.unwrap_or_else(|| "Terminal".into());
        let Some(command) = remote else {
            return run(Command::new("open").arg("-a").arg(app).arg(&place.path), cx);
        };
        // A little script is the one thing that every terminal on a Mac knows how to open.
        let script = format!("#!/bin/sh\nrm -f -- \"$0\"\nclear\nexec {command}\n");
        let made = script_file(&script);
        match made {
            Ok(path) => run(Command::new("open").arg("-a").arg(app).arg(path), cx),
            Err(e) => toast(Tone::Bad, plain(&e), None, cx),
        }
    }
    #[cfg(target_os = "windows")]
    {
        let mut command = Command::new(chosen.unwrap_or_else(|| "wt".into()));
        match remote {
            Some(remote) => _ = command.args(["cmd", "/k", &remote]),
            None => _ = command.arg("-d").arg(&place.path),
        }
        run(&mut command, cx);
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let known = [
            "xdg-terminal-exec",
            "x-terminal-emulator",
            "ghostty",
            "kitty",
            "alacritty",
            "foot",
            "gnome-terminal",
            "konsole",
            "xterm",
        ];
        let found = chosen
            .or_else(|| std::env::var("TERMINAL").ok())
            .or_else(|| known.iter().find(|t| on_path(t)).map(|t| t.to_string()));
        let Some(app) = found else {
            return toast(Tone::Bad, "No terminal found. You can name one in the settings.", None, cx);
        };
        let mut command = Command::new(&app);
        if let Some(remote) = remote {
            let flag: &[&str] = match app.as_str() {
                "xdg-terminal-exec" | "kitty" | "foot" => &[],
                "gnome-terminal" => &["--"],
                _ => &["-e"],
            };
            command.args(flag).args(["sh", "-c", &remote]);
        } else {
            command.current_dir(&place.path);
        }
        run(&mut command, cx);
    }
}

#[cfg(target_os = "macos")]
fn script_file(text: &str) -> std::io::Result<PathBuf> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let path = yonder_core::ssh::runtime_dir()?.join(format!("shell-{}-{n}.command", std::process::id()));
    let _ = std::fs::remove_file(&path);
    std::fs::File::options().write(true).create_new(true).mode(0o700).open(&path)?.write_all(text.as_bytes())?;
    Ok(path)
}

#[cfg(all(unix, not(target_os = "macos")))]
fn on_path(program: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(program).is_file()))
}

// ---- Clipboard

/// Copies files, for Yonder and for other programs.
pub fn copy(items: Vec<Location>, cut: bool, cx: &mut App) {
    if items.is_empty() {
        return;
    }
    let paths: Vec<PathBuf> = items.iter().filter(|i| i.source == Source::LOCAL).map(|i| i.path.clone()).collect();
    let text = names(&items);
    #[cfg(all(target_os = "macos", not(feature = "tour")))]
    let done = paths.len() == items.len() && crate::mac::copy_files(&crate::mac::clipboard(), &paths);
    #[cfg(any(not(target_os = "macos"), feature = "tour"))]
    let done = {
        let _ = paths;
        false
    };
    if !done {
        cx.write_to_clipboard(ClipboardItem::new_string(text));
    }
    cx.global_mut::<Yonder>().clip = Some(Clip { items, cut, turn: turn() });
    cx.refresh_windows();
}

/// Says whether the clipboard has changed since, on systems that count that.
fn turn() -> Option<isize> {
    #[cfg(all(target_os = "macos", not(feature = "tour")))]
    return Some(crate::mac::clipboard_turn());
    #[cfg(any(not(target_os = "macos"), feature = "tour"))]
    None
}

/// Files as text: their paths, one on each line.
fn names(items: &[Location]) -> String {
    let one = |i: &Location| if i.source == Source::LOCAL { i.path.display().to_string() } else { i.to_string() };
    items.iter().map(one).collect::<Vec<_>>().join("\n")
}

pub fn copy_paths(items: &[Location], cx: &mut App) {
    let one = |i: &Location| i.path.display().to_string();
    let text = items.iter().map(one).collect::<Vec<_>>().join("\n");
    cx.write_to_clipboard(ClipboardItem::new_string(text));
    let what = if items.len() == 1 { "Copied the path".into() } else { format!("Copied {} paths", items.len()) };
    toast(Tone::Good, what, None, cx);
}

/// Puts the copied files here. What another program copied since then wins.
pub fn paste(into: Location, move_them: bool, cx: &mut App) {
    let board = cx.read_from_clipboard();
    let entries = board.map(|b| b.into_entries().collect::<Vec<_>>()).unwrap_or_default();
    let mut outside: Vec<PathBuf> = Vec::new();
    let mut picture = None;
    let mut text = None;
    for entry in entries {
        match entry {
            ClipboardEntry::ExternalPaths(paths) => outside.extend(paths.paths().iter().cloned()),
            ClipboardEntry::Image(image) => picture = Some(image),
            ClipboardEntry::String(string) => text = Some(string.text().clone()),
        }
    }
    let ours = yonder(cx)
        .clip
        .as_ref()
        .filter(|clip| clip.turn.map_or(text.as_deref() == Some(&names(&clip.items)), |t| Some(t) == turn()));
    let (items, cut) = match ours {
        Some(clip) => (clip.items.clone(), clip.cut),
        None => (outside.into_iter().map(Location::local).collect(), false),
    };
    if !items.is_empty() {
        let action = if cut || move_them { Work::Move } else { Work::Copy };
        if action == Work::Move {
            cx.global_mut::<Yonder>().clip = None;
        }
        return jobs::start_asking(Order::new(action, items, Some(into)), cx);
    }
    if let Some(picture) = picture {
        return save_picture(picture, into, cx);
    }
    toast(Tone::Plain, "There are no files to paste", None, cx);
}

/// A picture on the clipboard becomes a file.
fn save_picture(picture: Image, into: Location, cx: &mut App) {
    let ending = match picture.format() {
        ImageFormat::Png => "png",
        ImageFormat::Jpeg => "jpg",
        ImageFormat::Webp => "webp",
        ImageFormat::Gif => "gif",
        ImageFormat::Svg => "svg",
        ImageFormat::Bmp => "bmp",
        ImageFormat::Tiff => "tiff",
        _ => return toast(Tone::Bad, "This kind of picture can't be saved", None, cx),
    };
    let hub = yonder(cx).hub.clone();
    let place = into.clone();
    let work = off(move || -> std::io::Result<Location> {
        let fs = hub.fs(&place.source, Lane::Browse)?;
        let base = format!("Pasted picture.{ending}");
        for n in 0..1000 {
            let name =
                if n == 0 { base.clone().into() } else { yonder_core::ops::copy_name(OsStr::new(&base), n, false) };
            let to = place.join(&name);
            let mut file = match fs.writer(&to.path, 0o644) {
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                other => other?,
            };
            file.write(picture.bytes())?;
            file.finish()?;
            return Ok(to);
        }
        Err(std::io::ErrorKind::AlreadyExists.into())
    });
    cx.spawn(async move |cx| {
        let made = work.await;
        cx.update(|cx| match made {
            Err(e) => toast(Tone::Bad, plain(&e), None, cx),
            Ok(made) => yonder(cx).jobs.clone().update(cx, |jobs, cx| {
                jobs.undo.push(jobs::Undo::Remove { items: vec![made.clone()], what: "Pasted a picture".into() });
                cx.emit(jobs::JobEvent::Arrived(vec![made]));
                cx.emit(jobs::JobEvent::Changed(vec![into]));
            }),
        });
    })
    .detach();
}

pub fn add_favourite(place: Location, cx: &mut App) {
    if yonder(cx).places.favourites.contains(&place) {
        return toast(Tone::Plain, "Already among your favourites", None, cx);
    }
    let name = yonder(cx).name_of(&place);
    change_places(|p| p.favourites.push(place), cx);
    toast(Tone::Good, format!("Added {name} to your favourites"), None, cx);
}

pub fn reveal(place: &Location, cx: &mut App) {
    if place.source.is_remote() {
        let text = format!("The system's file manager doesn't know this {}", place.source.kind());
        return toast(Tone::Plain, text, None, cx);
    }
    cx.reveal_path(&place.path);
}

pub fn open_settings_file(name: &str, cx: &mut App) {
    let path = config::config_dir().join(name);
    if !path.exists() {
        crate::state::save_now(yonder_core::config::SETTINGS, cx);
    }
    open_path(&path, true, cx);
}

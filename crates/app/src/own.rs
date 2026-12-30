//! The person's own commands, run on the selected files where those files are.

use crate::commands::RunOwn;
use crate::folder::plain;
use crate::icons::Icon;
use crate::jobs::JobEvent;
use crate::menu::Item;
use crate::shell::Shell;
use crate::state::{Tone, off, refuses, toast, toast_with, yonder};
use gpui::*;
use yonder_core::own;

/// As entries for a menu
pub fn items(cx: &App) -> Vec<Item> {
    let commands = yonder(cx).settings.commands.iter().enumerate();
    commands
        .filter(|(_, c)| !c.name.is_empty() && !c.run.trim().is_empty())
        .map(|(at, c)| {
            Item::run(c.name.clone(), Icon::play, move |window, cx| window.dispatch_action(Box::new(RunOwn(at)), cx))
        })
        .collect()
}

pub fn run(at: usize, shell: &Entity<Shell>, window: &mut Window, cx: &mut App) {
    let Some(command) = yonder(cx).settings.commands.get(at).cloned() else { return };
    let folder = shell.read(cx).folder(cx);
    let (dir, chosen) = (folder.read(cx).place().clone(), folder.read(cx).chosen_places());
    if refuses(&dir.source, cx) {
        return;
    }
    let files: Vec<_> = chosen.into_iter().map(|p| p.path).collect();
    let (hub, line, name) = (yonder(cx).hub.clone(), command.run.clone(), command.name.clone());
    if command.show {
        let detail = match files.len() {
            0 => yonder(cx).short(&dir),
            1 => files[0].display().to_string(),
            n => format!("{} in {}", yonder_core::text::items(n), yonder(cx).short(&dir)),
        };
        let start = move || own::run(&hub, &dir, &files, &line, true);
        return crate::log_view::program(name, detail, start, window, cx);
    }
    let place = dir.clone();
    let work = off(move || own::run(&hub, &dir, &files, &line, false)?.finish());
    cx.spawn(async move |cx| {
        let result = work.await;
        cx.update(|cx| {
            match result {
                Ok((0, _)) => toast(Tone::Good, format!("{name}: done"), None, cx),
                Ok((code, complaints)) => {
                    let why = complaints.last().cloned().unwrap_or_else(|| format!("It ended with code {code}"));
                    toast_with(Tone::Bad, format!("{name} didn't work"), Some(why.into()), None, cx);
                }
                Err(e) => toast_with(Tone::Bad, format!("{name} didn't work"), Some(plain(&e).into()), None, cx),
            }
            // Servers don't tell what a command changed.
            yonder(cx).jobs.clone().update(cx, |_, cx| cx.emit(JobEvent::Changed(vec![place])));
        });
    })
    .detach();
}

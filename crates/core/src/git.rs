//! What Git finds changed, new or ignored in a folder, by asking the `git` that is installed there.
//!
//! A folder from somewhere else can have a `.git` with settings that run programs. So Yonder never lets `git` write,
//! fetch or call the helpers that such a folder names.

use crate::place::{Location, Source};
use crate::ssh::{Hub, quote};
use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::io;
use std::path::PathBuf;
use std::process::{Command, Stdio};

/// In the order of what matters most, for a folder that holds several.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Mark {
    Ignored,
    New,
    /// Changed, and added for the next commit
    Staged,
    Changed,
    Conflict,
}

impl Mark {
    pub fn label(self) -> &'static str {
        match self {
            Mark::Ignored => "ignored",
            Mark::New => "new",
            Mark::Staged => "staged",
            Mark::Changed => "changed",
            Mark::Conflict => "conflict",
        }
    }

    pub fn letter(self) -> &'static str {
        match self {
            Mark::Ignored => "",
            Mark::New => "N",
            Mark::Staged => "S",
            Mark::Changed => "M",
            Mark::Conflict => "!",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "ignored" => Mark::Ignored,
            "new" | "untracked" | "added" => Mark::New,
            "staged" => Mark::Staged,
            "changed" | "modified" => Mark::Changed,
            "conflict" => Mark::Conflict,
            _ => return None,
        })
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Status {
    /// The folder that holds the whole project
    pub top: PathBuf,
    /// The branch, or the start of the commit's number if none is checked out
    pub branch: String,
    /// Commits that only this computer has, and that only the other side has
    pub ahead: u32,
    pub behind: u32,
    marks: HashMap<OsString, Mark>,
    /// The folder itself is ignored or new, so everything in it is.
    all: Option<Mark>,
    /// Files in this folder that are gone
    pub deleted: usize,
}

impl Status {
    pub fn mark(&self, name: &OsStr) -> Option<Mark> {
        self.all.or_else(|| self.marks.get(name).copied())
    }

    /// How many of the names here are changed, new and so on, but not ignored
    pub fn busy(&self) -> usize {
        self.marks.values().filter(|m| **m != Mark::Ignored).count() + self.deleted
    }
}

/// Nothing is written, nothing is fetched, and no question is asked.
const QUIET: [(&str, &str); 5] = [
    ("GIT_OPTIONAL_LOCKS", "0"),
    ("GIT_NO_LAZY_FETCH", "1"),
    ("GIT_ALLOW_PROTOCOL", "none"),
    ("GIT_TERMINAL_PROMPT", "0"),
    ("LC_ALL", "C"),
];
const FILTERS: &str = "^filter\\..*\\.(clean|smudge|process|required)$";
const STATUS: [&str; 7] = [
    "status",
    "--porcelain=v2",
    "--branch",
    "-z",
    "--ignored=traditional",
    "--untracked-files=normal",
    "--ignore-submodules=dirty",
];

/// Settings that switch off every helper the folder names, as Git takes them from its environment
fn without(filters: &[String]) -> Vec<(String, String)> {
    let mut settings: Vec<(String, &str)> = vec![("core.fsmonitor".into(), "false")];
    for name in filters {
        settings.push((name.clone(), if name.ends_with(".required") { "false" } else { "" }));
    }
    let mut vars = vec![("GIT_CONFIG_COUNT".to_string(), settings.len().to_string())];
    for (i, (key, value)) in settings.into_iter().enumerate() {
        vars.push((format!("GIT_CONFIG_KEY_{i}"), key));
        vars.push((format!("GIT_CONFIG_VALUE_{i}"), value.into()));
    }
    vars
}

/// The names of filters that come from the folder, not from the person's own settings.
/// Every filter the folder touches is switched off as a whole.
fn from_the_folder(text: &str) -> Vec<String> {
    let mut names: Vec<String> = text
        .lines()
        .filter_map(|line| {
            let (scope, name) = line.split_once('\t').unwrap_or(("local", line));
            matches!(scope, "local" | "worktree").then_some(name)
        })
        .filter_map(|name| Some(name.rsplit_once('.')?.0))
        .flat_map(|name| ["clean", "smudge", "process", "required"].map(|part| format!("{name}.{part}")))
        .collect();
    names.sort();
    names.dedup();
    names
}

/// None if the folder isn't in a project, or there is no `git`.
pub fn status(hub: &Hub, place: &Location) -> io::Result<Option<Status>> {
    match &place.source {
        Source::Local { root: false } => status_here(place),
        source if hub.has_shell(source) => status_there(hub, place),
        _ => Ok(None),
    }
}

fn status_here(place: &Location) -> io::Result<Option<Status>> {
    let Some(git) = crate::programs::git() else { return Ok(None) };
    let run = |args: &[&str], vars: &[(String, String)]| -> io::Result<Option<Vec<u8>>> {
        let mut command = Command::new(&git);
        command.arg("-C").arg(&place.path).args(args).envs(QUIET).envs(vars.iter().cloned()).stdin(Stdio::null());
        for name in ["GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE", "GIT_CONFIG_PARAMETERS"] {
            command.env_remove(name);
        }
        #[cfg(windows)]
        std::os::windows::process::CommandExt::creation_flags(&mut command, 0x0800_0000);
        let out = command.output()?;
        Ok(out.status.success().then_some(out.stdout))
    };
    let none = without(&[]);
    let Some(top) = run(&["rev-parse", "--show-toplevel", "--show-prefix"], &none)? else { return Ok(None) };
    let filters = run(&["config", "--show-scope", "--name-only", "--get-regexp", FILTERS], &none)?.unwrap_or_default();
    let vars = without(&from_the_folder(&String::from_utf8_lossy(&filters)));
    let args: Vec<&str> = STATUS.iter().copied().chain(["--", "."]).collect();
    let Some(out) = run(&args, &vars)? else { return Ok(None) };
    Ok(Some(read(&top, &out)))
}

fn status_there(hub: &Hub, place: &Location) -> io::Result<Option<Status>> {
    let mut filters = Vec::new();
    for _ in 0..2 {
        let out = hub.script(&place.source, &script(place, &filters))?;
        let mut data = Vec::new();
        let mut out = out;
        io::Read::read_to_end(&mut out, &mut data)?;
        if out.finish()?.0 != 0 {
            return Ok(None);
        }
        if let Some(names) = data.strip_prefix(b"filters\n") {
            filters = from_the_folder(&String::from_utf8_lossy(names));
            continue;
        }
        let Some(rest) = data.strip_prefix(b"status\n") else { return Ok(None) };
        // The first two lines are the top folder and the way from there.
        let Some(end) = memchr::memchr_iter(b'\n', rest).nth(1) else { return Ok(None) };
        return Ok(Some(read(&rest[..=end], &rest[end + 1..])));
    }
    Ok(None)
}

fn script(place: &Location, filters: &[String]) -> String {
    let mut script =
        format!("cd {} && command -v git >/dev/null 2>&1 || exit 3; ", quote(&place.path.to_string_lossy()));
    let vars = QUIET.iter().map(|(k, v)| (k.to_string(), v.to_string())).chain(without(filters));
    for (name, value) in vars {
        script += &format!("export {name}={}; ", quote(&value));
    }
    script += "top=$(git rev-parse --show-toplevel --show-prefix 2>/dev/null) || exit 3; ";
    if filters.is_empty() {
        // Older ones don't tell where a setting comes from, but can be asked for those of the folder alone.
        script += &format!(
            "f=$(git config --show-scope --name-only --get-regexp '{FILTERS}' 2>/dev/null); \
             if [ $? -gt 1 ]; then f=$(git config --local --includes --name-only --get-regexp '{FILTERS}' 2>/dev/null); fi; \
             if printf '%s\\n' \"$f\" | grep -Eq '^(local|worktree|filter)'; then printf 'filters\\n%s\\n' \"$f\"; exit 0; fi; "
        );
    }
    script
        + &format!(
            "printf 'status\\n%s\\n' \"$top\"; [ $(printf '%s\\n' \"$top\" | wc -l) -gt 1 ] || echo; git {} -- .",
            STATUS.join(" ")
        )
}

/// `top` is the project's folder and the way from there to the one that is shown, on a line each.
fn read(top: &[u8], out: &[u8]) -> Status {
    let mut lines = top.split(|&b| b == b'\n');
    let mut status =
        Status { top: crate::sftp::os_string(lines.next().unwrap_or_default()).into(), ..Default::default() };
    let prefix = lines.next().unwrap_or_default();
    let mut commit = String::new();
    let mut records = out.split(|&b| b == 0);
    while let Some(record) = records.next() {
        let Some((&kind, rest)) = record.split_first() else { continue };
        let field = |n: usize| rest.get(1..)?.splitn(n + 1, |&b| b == b' ').nth(n);
        match kind {
            b'#' => {
                let text = String::from_utf8_lossy(rest);
                let mut words = text.split_whitespace();
                match (words.next(), words.next(), words.next()) {
                    (Some("branch.oid"), Some(oid), _) => commit = oid.chars().take(7).collect(),
                    (Some("branch.head"), Some(head), _) => status.branch = head.to_string(),
                    (Some("branch.ab"), Some(ahead), Some(behind)) => {
                        status.ahead = ahead.trim_start_matches('+').parse().unwrap_or(0);
                        status.behind = behind.trim_start_matches('-').parse().unwrap_or(0);
                    }
                    _ => {}
                }
            }
            b'?' => status.add(prefix, rest.get(1..), Mark::New),
            b'!' => status.add(prefix, rest.get(1..), Mark::Ignored),
            b'u' => status.add(prefix, field(9), Mark::Conflict),
            b'1' | b'2' => {
                let path = field(if kind == b'1' { 7 } else { 8 });
                if kind == b'2' {
                    records.next(); // The old name
                }
                match (rest.get(1), rest.get(2)) {
                    (_, Some(b'D')) | (Some(b'D'), _) => status.gone(prefix, path),
                    (Some(b'.'), _) | (_, Some(b'M' | b'T')) => status.add(prefix, path, Mark::Changed),
                    (Some(b'A'), _) => status.add(prefix, path, Mark::New),
                    _ => status.add(prefix, path, Mark::Staged),
                }
            }
            _ => {}
        }
    }
    if status.branch == "(detached)" || status.branch.is_empty() {
        status.branch = commit;
    }
    status
}

impl Status {
    fn gone(&mut self, prefix: &[u8], path: Option<&[u8]>) {
        let Some(below) = path.and_then(|p| p.strip_prefix(prefix)) else { return };
        // A folder that is still there has changed. A file isn't there to be marked.
        if below.contains(&b'/') {
            self.add(prefix, path, Mark::Changed);
        } else {
            self.deleted += 1;
        }
    }

    fn add(&mut self, prefix: &[u8], path: Option<&[u8]>, mark: Mark) {
        let Some(path) = path else { return };
        let Some(below) = path.strip_prefix(prefix).filter(|b| !b.is_empty()) else {
            // The folder that is shown, or one above it
            if prefix.starts_with(path) && matches!(mark, Mark::New | Mark::Ignored) {
                self.all = Some(mark);
            }
            return;
        };
        let end = memchr::memchr(b'/', below);
        let inside = end.is_some_and(|e| e + 1 < below.len());
        // One ignored file doesn't make its folder ignored, and a new one is a change to it.
        let mark = match mark {
            Mark::Ignored if inside => return,
            Mark::New if inside => Mark::Changed,
            mark => mark,
        };
        let name = crate::sftp::os_string(&below[..end.unwrap_or(below.len())]);
        let old = self.marks.entry(name).or_insert(mark);
        *old = (*old).max(mark);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs::Fs;
    use crate::ssh::Options;
    use std::path::Path;

    #[test]
    fn reads_a_status() {
        let out = b"# branch.oid 0123456789abcdef\0# branch.head main\0# branch.ab +2 -1\0\
1 .M N... 100644 100644 100644 aa bb app/src/main.rs\0\
1 M. N... 100644 100644 100644 aa bb app/ready.rs\0\
1 A. N... 000000 100644 100644 aa bb app/added name\0\
1 .D N... 100644 100644 000000 aa bb app/gone\0\
2 R. N... 100644 100644 100644 aa bb R100 app/new name\0app/old name\0\
u UU N... 1 2 3 4 a b c app/fight\0\
? app/fresh/\0? app/docs/new.md\0! app/target/\0! app/src/x.tmp\0";
        let s = read(b"/w/project\napp/\n", out);
        assert_eq!((s.top.as_path(), &*s.branch, s.ahead, s.behind), (Path::new("/w/project"), "main", 2, 1));
        let mark = |n: &str| s.mark(OsStr::new(n));
        assert_eq!(mark("src"), Some(Mark::Changed));
        assert_eq!(mark("ready.rs"), Some(Mark::Staged));
        assert_eq!(mark("added name"), Some(Mark::New));
        assert_eq!(mark("new name"), Some(Mark::Staged));
        assert_eq!(mark("old name"), None);
        assert_eq!(mark("fight"), Some(Mark::Conflict));
        assert_eq!((mark("fresh"), mark("docs")), (Some(Mark::New), Some(Mark::Changed)));
        assert_eq!((mark("target"), mark("gone"), s.deleted), (Some(Mark::Ignored), None, 1));
        // Inside an ignored folder, everything is.
        let s = read(b"/w\napp/target/debug/\n", b"# branch.oid 0123456789\0# branch.head (detached)\0! app/target/\0");
        assert_eq!((s.mark(OsStr::new("x")), &*s.branch), (Some(Mark::Ignored), "0123456"));
        assert_eq!(read(b"", b"").branch, "");
    }

    fn git(dir: &Path, args: &[&str]) {
        let out = Command::new(crate::programs::git().unwrap())
            .arg("-C")
            .arg(dir)
            .args(["-c", "user.name=Ada", "-c", "user.email=ada@example.com", "-c", "commit.gpgsign=false"])
            .args(args)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .output()
            .unwrap();
        assert!(out.status.success(), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
    }

    #[test]
    #[cfg(unix)]
    fn runs_nothing_that_a_folder_names() {
        if crate::programs::git().is_none() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let ran = root.join("ran");
        let repo = root.join("it's a repo");
        std::fs::create_dir_all(repo.join("sub/target")).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        std::fs::write(repo.join("a.txt"), "one").unwrap();
        std::fs::write(repo.join("sub/b.txt"), "one").unwrap();
        std::fs::write(repo.join(".gitignore"), "target\n").unwrap();
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-qm", "First"]);
        // Everything that a hostile folder could try
        let evil = root.join("evil");
        std::fs::write(&evil, format!("#!/bin/sh\necho \"$0 $@\" >> '{}'\ncat\n", ran.display())).unwrap();
        crate::local::Local.set_mode(&evil, 0o755).unwrap();
        let run = evil.to_string_lossy().into_owned();
        std::fs::write(repo.join(".git/info/attributes"), "*.txt filter=x=y\n").unwrap();
        for (key, value) in [
            ("core.fsmonitor", &*run),
            ("filter.x=y.clean", &run),
            ("filter.x=y.required", "true"),
            ("core.hooksPath", &format!("{}", root.join("hooks").display())),
        ] {
            git(&repo, &["config", key, value]);
        }
        std::fs::create_dir(root.join("hooks")).unwrap();
        std::fs::copy(&evil, root.join("hooks/post-index-change")).unwrap();
        std::fs::write(repo.join("a.txt"), "two").unwrap();
        std::fs::write(repo.join("sub/new"), "x").unwrap();
        std::fs::write(repo.join("sub/target/x"), "x").unwrap();
        let _ = std::fs::remove_file(&ran);

        let hub = Hub::new(Options::default(), std::sync::Arc::new(|_| None));
        let place = Location::local(&repo);
        for s in [status_here(&place), status_there(&hub, &place)] {
            let s = s.unwrap().unwrap();
            assert_eq!((&*s.branch, s.top.as_path()), ("main", &*repo));
            assert_eq!(s.mark(OsStr::new("a.txt")), Some(Mark::Changed));
            assert_eq!(s.mark(OsStr::new("sub")), Some(Mark::Changed));
            assert_eq!(s.mark(OsStr::new(".gitignore")), None);
        }
        for s in [status_here(&place.join(OsStr::new("sub"))), status_there(&hub, &place.join(OsStr::new("sub")))] {
            let s = s.unwrap().unwrap();
            assert_eq!(s.mark(OsStr::new("new")), Some(Mark::New));
            assert_eq!(s.mark(OsStr::new("target")), Some(Mark::Ignored));
        }
        assert!(!ran.exists(), "something ran: {}", std::fs::read_to_string(&ran).unwrap());
        // The test itself is worth something: without the care taken here, it does run.
        git(&repo, &["status"]);
        assert!(ran.exists());
        assert!(status(&hub, &Location::local(&root)).unwrap().is_none(), "not a project");
    }
}

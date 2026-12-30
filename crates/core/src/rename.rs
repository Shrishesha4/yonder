//! Giving many files new names at once.

use crate::entry::{Kind, extension};
use crate::fs::Fs;
use crate::ops::{Progress, part_name};
use crate::place::join;
use std::collections::{HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering::Relaxed;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Letters {
    #[default]
    Keep,
    Lower,
    Upper,
    Title,
}

/// What to do with the names. The ending stays, unless `find` is about the whole name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rules {
    pub find: String,
    pub replace: String,
    pub regex: bool,
    pub case: bool,
    /// Look at the ending too.
    pub ending: bool,
    /// `{name}`, `{n}`, `{ext}` and `{date}` stand for something. Anything else is taken as it is.
    pub pattern: String,
    pub first: u32,
    pub step: u32,
    pub digits: usize,
    pub letters: Letters,
}

impl Default for Rules {
    fn default() -> Self {
        Self {
            find: String::new(),
            replace: String::new(),
            regex: false,
            case: false,
            ending: false,
            pattern: "{name}".into(),
            first: 1,
            step: 1,
            digits: 1,
            letters: Letters::Keep,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Item {
    pub name: OsString,
    pub dir: bool,
    pub modified: i64,
}

fn split(name: &str, dir: bool) -> (&str, &str) {
    let ext = if dir { 0 } else { extension(name.as_bytes()).len() };
    match ext {
        0 => (name, ""),
        _ if name[..name.len() - ext - 1].ends_with(".tar") => name.split_at(name.len() - ext - 5),
        _ => name.split_at(name.len() - ext - 1),
    }
}

impl Rules {
    /// The new names, in the same order. Fails only if the search pattern makes no sense.
    pub fn names(&self, items: &[Item]) -> Result<Vec<String>, String> {
        let find = match self.find.as_str() {
            "" => None,
            text => {
                let text = if self.regex { text.to_string() } else { regex::escape(text) };
                let built = regex::RegexBuilder::new(&text).case_insensitive(!self.case).size_limit(4 << 20).build();
                Some(built.map_err(|e| {
                    e.to_string().lines().last().unwrap_or_default().trim_start_matches("error: ").to_string()
                })?)
            }
        };
        let zone = jiff::tz::TimeZone::system();
        let last = self.first as u64 + self.step as u64 * items.len().saturating_sub(1) as u64;
        let digits = self.digits.max(if self.digits > 1 { last.to_string().len() } else { 1 });
        Ok(items
            .iter()
            .enumerate()
            .map(|(i, item)| {
                let whole = item.name.to_string_lossy();
                let (stem, ending) = if self.ending { (&*whole, "") } else { split(&whole, item.dir) };
                let mut name = match &find {
                    None => stem.to_string(),
                    // `$1` stands for a group only in patterns.
                    Some(find) if self.regex => find.replace_all(stem, &*self.replace).into_owned(),
                    Some(find) => find.replace_all(stem, regex::NoExpand(&self.replace)).into_owned(),
                };
                name = match self.letters {
                    Letters::Keep => name,
                    Letters::Lower => name.to_lowercase(),
                    Letters::Upper => name.to_uppercase(),
                    Letters::Title => title(&name),
                };
                let number = self.first as u64 + self.step as u64 * i as u64;
                let date = || {
                    let time = jiff::Timestamp::from_second(item.modified).unwrap_or_default();
                    zone.to_datetime(time).strftime("%Y-%m-%d").to_string()
                };
                let plain = ending.trim_start_matches('.');
                let new = fill(&self.pattern, |key| match key {
                    "name" => Some(name.clone()),
                    "n" => Some(format!("{number:0digits$}")),
                    "ext" => Some(plain.to_string()),
                    "date" => Some(date()),
                    _ => None,
                });
                // Whoever writes the ending into the pattern decides about it.
                if self.pattern.contains("{ext}") { new } else { new + ending }
            })
            .collect())
    }
}

fn fill(pattern: &str, value: impl Fn(&str) -> Option<String>) -> String {
    let mut out = String::new();
    let mut rest = pattern;
    while let Some(at) = rest.find('{') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        match rest.find('}').and_then(|end| Some((end, value(&rest[1..end])?))) {
            Some((end, text)) => {
                out.push_str(&text);
                rest = &rest[end + 1..];
            }
            None => {
                out.push('{');
                rest = &rest[1..];
            }
        }
    }
    out + rest
}

fn title(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut start = true;
    for c in text.chars() {
        if start && c.is_alphabetic() {
            out.extend(c.to_uppercase());
        } else {
            out.extend(c.to_lowercase());
        }
        start = !c.is_alphanumeric() && c != '\'' && c != '’';
    }
    out
}

/// Why a new name can't be used, for each that can't. `others` are the names in the folder that stay as they are.
pub fn problems(items: &[Item], new: &[String], others: &HashSet<OsString>) -> Vec<Option<&'static str>> {
    let mut seen: HashMap<String, usize> = HashMap::new();
    for name in new {
        *seen.entry(name.to_lowercase()).or_default() += 1;
    }
    items
        .iter()
        .zip(new)
        .map(|(item, name)| match name.as_str() {
            _ if *item.name == **name => None,
            "" | "." | ".." => Some("no name left"),
            n if n.contains(['/', '\0'])
                || (cfg!(windows) && n.contains(['\\', ':', '*', '?', '"', '<', '>', '|'])) =>
            {
                Some("not allowed in a name")
            }
            n if n.trim() != n => Some("a space at its start or end"),
            n if n.len() > 255 => Some("too long"),
            n if seen[&n.to_lowercase()] > 1 => Some("twice the same"),
            n if others.contains(OsStr::new(n)) => Some("already there"),
            _ => None,
        })
        .collect()
}

/// Renames within one folder, all or nothing. Names may be swapped among each other.
pub fn apply(fs: &dyn Fs, dir: &Path, pairs: &[(OsString, OsString)], progress: &Progress) -> io::Result<()> {
    let pairs: Vec<&(OsString, OsString)> = pairs.iter().filter(|(old, new)| old != new).collect();
    let at = |name: &OsStr| join(fs.source(), dir, name);
    // A disk may take `A` and `a` for the same, so a name counts as taken in either form.
    let low = |name: &OsStr| name.to_string_lossy().to_lowercase();
    let old: HashSet<String> = pairs.iter().map(|(old, _)| low(old)).collect();
    progress.total_files.fetch_add(pairs.len() as u64, Relaxed);

    // Whatever wants a name that another one still has steps aside first.
    let mut done: Vec<(PathBuf, PathBuf)> = Vec::new();
    let result = (|| {
        let mut aside = Vec::new();
        for (from, to) in pairs.iter().filter(|(_, to)| old.contains(&low(to))) {
            progress.ticker.check()?;
            let (from, between) = (at(from), at(&part_name()));
            fs.rename(&from, &between, false)?;
            done.push((from, between.clone()));
            aside.push((between, at(to)));
        }
        let direct = pairs.iter().filter(|(_, to)| !old.contains(&low(to))).map(|(from, to)| (at(from), at(to)));
        for (from, to) in direct.chain(aside) {
            progress.ticker.check()?;
            *progress.current.lock() = to.file_name().unwrap_or_default().to_string_lossy().into_owned();
            fs.rename(&from, &to, false).map_err(|e| {
                let name = to.file_name().unwrap_or_default().to_string_lossy();
                let text = format!("{name}: {}", crate::fs::plain(&e, &to));
                crate::fs::reworded(e, text)
            })?;
            done.push((from, to));
            progress.files.fetch_add(1, Relaxed);
        }
        Ok(())
    })();
    let Err(e) = result else { return Ok(()) };
    // Back to how it was, the last one first
    let stuck = done.iter().rev().filter(|(from, to)| fs.rename(to, from, false).is_err()).count();
    if stuck == 0 {
        return Err(e);
    }
    let text = format!("{e}. {stuck} files couldn't get their old names back.");
    Err(io::Error::new(e.kind(), text))
}

/// Names in the folder that aren't about to change
pub fn others(fs: &dyn Fs, dir: &Path, items: &[Item]) -> io::Result<HashSet<OsString>> {
    let listing = fs.list(dir)?;
    let ours: HashSet<&OsStr> = items.iter().map(|i| &*i.name).collect();
    Ok((0..listing.len()).map(|i| listing.name(i)).filter(|n| !ours.contains(n)).map(OsStr::to_os_string).collect())
}

/// What the rules see of a file
pub fn item(name: &OsStr, kind: Kind, modified: i64) -> Item {
    Item { name: name.into(), dir: kind == Kind::Dir, modified }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::local::Local;

    fn items(names: &[&str]) -> Vec<Item> {
        names.iter().map(|n| Item { name: n.into(), dir: n.ends_with(".d"), modified: 1_700_049_600 }).collect()
    }

    fn names(rules: Rules, from: &[&str]) -> Vec<String> {
        rules.names(&items(from)).unwrap()
    }

    #[test]
    fn makes_names() {
        let rules = Rules { find: "img_".into(), replace: "$1 trip ".into(), ..Default::default() };
        assert_eq!(names(rules, &["IMG_1.JPG", "x.img_"]), ["$1 trip 1.JPG", "x.img_"]);
        let rules = Rules {
            find: r"(\d+)-(\d+)".into(),
            replace: "$2.$1".into(),
            regex: true,
            ending: true,
            ..Default::default()
        };
        assert_eq!(names(rules, &["10-20.txt"]), ["20.10.txt"]);
        let rules = Rules { pattern: "{date} photo {n}".into(), digits: 2, first: 9, ..Default::default() };
        assert_eq!(
            names(rules, &["a.tar.gz", "b", "c.d"]),
            ["2023-11-15 photo 09.tar.gz", "2023-11-15 photo 10", "2023-11-15 photo 11"]
        );
        let rules = Rules { pattern: "{n}-{name}.{ext}.bak {x}".into(), step: 10, digits: 2, ..Default::default() };
        assert_eq!(names(rules, &["a.b", "c"]), ["01-a.b.bak {x}", "11-c..bak {x}"]);
        let rules = Rules { letters: Letters::Title, ..Default::default() };
        assert_eq!(names(rules, &["the lamp's LIGHT.TXT"]), ["The Lamp's Light.TXT"]);
        assert!(Rules { find: "(".into(), regex: true, ..Default::default() }.names(&items(&["a"])).is_err());
        // Digits grow with the last number, so that they sort well.
        let many: Vec<String> = (0..120).map(|i| i.to_string()).collect();
        let many: Vec<&str> = many.iter().map(String::as_str).collect();
        let new = names(Rules { pattern: "{n}".into(), digits: 2, ..Default::default() }, &many);
        assert_eq!((&*new[0], &*new[119]), ("001", "120"));
    }

    #[test]
    fn sees_what_cannot_be() {
        let of = |new: &[&str]| {
            let new: Vec<String> = new.iter().map(|n| n.to_string()).collect();
            problems(&items(&["a", "b", "c"]), &new, &HashSet::from(["taken".into()]))
        };
        assert_eq!(of(&["b", "a", "c"]), [None, None, None]);
        assert_eq!(of(&["x", "X", "taken"]), [Some("twice the same"), Some("twice the same"), Some("already there")]);
        assert_eq!(of(&["", "a/b", "d "]).iter().flatten().count(), 3);
    }

    #[test]
    fn all_or_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        for name in ["a", "b", "c", "taken"] {
            std::fs::write(root.join(name), name).unwrap();
        }
        let pairs = |list: &[(&str, &str)]| list.iter().map(|(a, b)| (a.into(), b.into())).collect::<Vec<_>>();
        let read = |name: &str| std::fs::read_to_string(root.join(name)).unwrap();
        // A round, and one that only changes its letters
        let round = pairs(&[("a", "b"), ("b", "c"), ("c", "a")]);
        apply(&Local, &root, &round, &Progress::default()).unwrap();
        assert_eq!((read("a"), read("b"), read("c")), ("c".into(), "a".into(), "b".into()));
        apply(&Local, &root, &pairs(&[("a", "A")]), &Progress::default()).unwrap();
        let names: HashSet<_> = std::fs::read_dir(&root).unwrap().flatten().map(|e| e.file_name()).collect();
        assert!(names.contains(OsStr::new("A")) && names.len() == 4);
        // The last one can't be done, so none is.
        let e = apply(&Local, &root, &pairs(&[("b", "c"), ("c", "b"), ("A", "taken")]), &Progress::default());
        assert!(e.unwrap_err().to_string().starts_with("taken"));
        assert_eq!(
            (read("A"), read("b"), read("c"), read("taken")),
            ("c".into(), "a".into(), "b".into(), "taken".into())
        );
        assert_eq!(std::fs::read_dir(&root).unwrap().count(), 4);
        // And back, as undoing does
        let back = pairs(&[("A", "z"), ("b", "A")]);
        apply(&Local, &root, &back, &Progress::default()).unwrap();
        let back: Vec<_> = back.into_iter().map(|(a, b)| (b, a)).collect();
        apply(&Local, &root, &back, &Progress::default()).unwrap();
        assert_eq!((read("A"), read("b")), ("c".into(), "a".into()));
    }
}

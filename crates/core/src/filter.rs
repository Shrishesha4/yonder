//! The filter box's small language: `report ext:pdf,docx size:>1mb modified:<7d -draft`.

use crate::entry::{Class, Kind, Listing, extension};
use crate::git::Mark;
use crate::tags::{Colour, Tag};
use rayon::prelude::*;
use std::ffi::OsStr;
use std::ops::RangeInclusive;

/// What is known about files besides what a folder says
pub trait About: Sync {
    fn mark(&self, _name: &OsStr) -> Option<Mark> {
        None
    }
    fn tag(&self, _name: &OsStr) -> Option<&Tag> {
        None
    }
}

/// Nothing is known.
impl About for () {}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Filter {
    terms: Vec<(bool, Term)>,
}

#[derive(Clone, Debug, PartialEq)]
enum Term {
    /// Lower case. Matches anywhere in the name.
    Text(String),
    Glob(String),
    Ext(Vec<String>),
    Kind(Kind),
    Class(Class),
    Size(RangeInclusive<u64>),
    Modified(RangeInclusive<i64>),
    /// None is anything but ignored.
    Git(Option<Mark>),
    /// None is any colour.
    Tag(Option<Colour>),
    /// Empty is any note.
    Note(String),
}

impl Filter {
    /// Never fails: a term that makes no sense is looked for in the names, so nothing typed is silently dropped.
    pub fn parse(text: &str, now: i64) -> Self {
        let terms = split(text)
            .into_iter()
            .map(|word| match word.strip_prefix('-') {
                Some(rest) if !rest.is_empty() => (false, term(rest, now)),
                _ => (true, term(&word, now)),
            })
            .collect();
        Self { terms }
    }

    pub fn is_empty(&self) -> bool {
        self.terms.is_empty()
    }

    /// Whether it asks for things that [`About`] has to tell
    pub fn asks_about(&self) -> bool {
        self.terms.iter().any(|(_, t)| matches!(t, Term::Git(_) | Term::Tag(_) | Term::Note(_)))
    }

    pub fn matches(&self, listing: &Listing, index: usize, about: &dyn About) -> bool {
        self.terms.iter().all(|(wanted, term)| term.matches(listing, index, about) == *wanted)
    }
}

/// The entries that match, in the order they came in.
pub fn pick(filter: &Filter, listing: &Listing, from: &[u32], hidden: bool, about: &dyn About) -> Vec<u32> {
    let wanted = |&i: &u32| {
        (hidden || !listing.entries[i as usize].is_hidden())
            && (filter.is_empty() || filter.matches(listing, i as usize, about))
    };
    let picked = if from.len() > 4096 {
        from.par_iter().copied().filter(wanted).collect()
    } else {
        from.iter().copied().filter(wanted).collect::<Vec<_>>()
    };
    crate::tree::with_folders(listing, from, picked)
}

impl Term {
    fn matches(&self, listing: &Listing, index: usize, about: &dyn About) -> bool {
        let entry = &listing.entries[index];
        let name = listing.leaf_bytes(index);
        match self {
            Term::Text(text) => contains(name, text),
            Term::Glob(pattern) => match std::str::from_utf8(name) {
                Ok(name) => glob(pattern, &name.to_lowercase()),
                Err(_) => false,
            },
            Term::Ext(list) => {
                let ext = extension(name);
                !entry.is_dir() && list.iter().any(|e| ext.eq_ignore_ascii_case(e.as_bytes()))
            }
            Term::Kind(Kind::Dir) => entry.is_dir(),
            Term::Kind(Kind::File) => !entry.is_dir(),
            Term::Kind(kind) => entry.kind == *kind,
            Term::Class(class) => listing.class(index) == *class,
            Term::Size(range) => !entry.is_dir() && range.contains(&entry.size),
            Term::Modified(range) => range.contains(&entry.modified),
            Term::Git(wanted) => about.mark(listing.name(index)).is_some_and(|m| match wanted {
                Some(wanted) => m == *wanted,
                None => m != Mark::Ignored,
            }),
            Term::Tag(wanted) => about
                .tag(listing.name(index))
                .and_then(|t| t.colour)
                .is_some_and(|c| wanted.is_none_or(|wanted| c == wanted)),
            Term::Note(text) => about
                .tag(listing.name(index))
                .is_some_and(|t| !t.note.is_empty() && t.note.to_lowercase().contains(text)),
        }
    }
}

fn term(word: &str, now: i64) -> Term {
    let lower = word.to_lowercase();
    if let Some((key, value)) = lower.split_once(':')
        && !value.is_empty()
    {
        let found = match key {
            "ext" => Some(Term::Ext(value.split(',').map(|e| e.trim_start_matches('.').to_string()).collect())),
            "kind" | "is" | "type" => match value {
                "dir" | "folder" => Some(Term::Kind(Kind::Dir)),
                "file" => Some(Term::Kind(Kind::File)),
                "link" => Some(Term::Kind(Kind::Link)),
                _ => Class::parse(value).map(Term::Class),
            },
            "size" => size_range(value).map(Term::Size),
            "modified" | "date" => time_range(value, now).map(Term::Modified),
            "git" => match value {
                "any" | "all" => Some(Term::Git(None)),
                _ => Mark::parse(value).map(|m| Term::Git(Some(m))),
            },
            "tag" | "color" | "colour" => match value {
                "any" | "all" => Some(Term::Tag(None)),
                _ => Colour::parse(value).map(|c| Term::Tag(Some(c))),
            },
            "note" => Some(Term::Note(if value == "any" { String::new() } else { value.into() })),
            "name" => {
                Some(if value.contains(['*', '?']) { Term::Glob(value.into()) } else { Term::Text(value.into()) })
            }
            _ => None,
        };
        if let Some(term) = found {
            return term;
        }
    }
    if lower.contains(['*', '?']) { Term::Glob(lower) } else { Term::Text(lower) }
}

/// `>1mb`, `<500kb`, `1mb..2gb`, `0`
fn size_range(text: &str) -> Option<RangeInclusive<u64>> {
    if let Some((a, b)) = text.split_once("..") {
        return Some(bytes(a)?..=bytes(b)?);
    }
    if let Some(rest) = text.strip_prefix('>') {
        return Some(bytes(rest.trim_start_matches('='))?..=u64::MAX);
    }
    if let Some(rest) = text.strip_prefix('<') {
        return Some(0..=bytes(rest.trim_start_matches('='))?);
    }
    let exact = bytes(text)?;
    Some(exact..=exact)
}

pub fn bytes(text: &str) -> Option<u64> {
    let text = text.trim();
    let split = text.find(|c: char| !c.is_ascii_digit() && c != '.').unwrap_or(text.len());
    let number: f64 = text[..split].parse().ok()?;
    let unit = match &text[split..] {
        "" | "b" => 1.0,
        "k" | "kb" => 1e3,
        "m" | "mb" => 1e6,
        "g" | "gb" => 1e9,
        "t" | "tb" => 1e12,
        _ => return None,
    };
    Some((number * unit) as u64)
}

/// `<7d` is younger than a week, `>1y` older than a year. `2026-01-31` is that day, `>2026-01-31` any later one.
fn time_range(text: &str, now: i64) -> Option<RangeInclusive<i64>> {
    const DAY: i64 = 86400;
    match text {
        "today" => return Some(now - DAY..=i64::MAX),
        "week" => return Some(now - 7 * DAY..=i64::MAX),
        "month" => return Some(now - 30 * DAY..=i64::MAX),
        "year" => return Some(now - 365 * DAY..=i64::MAX),
        _ => {}
    }
    if let Some((a, b)) = text.split_once("..") {
        let day = |text: &str| time_range(text.parse::<jiff::civil::Date>().ok().map(|_| text)?, now);
        return Some(*day(a)?.start()..=*day(b)?.end());
    }
    let (sign, rest) = match text.as_bytes()[0] {
        b'<' => (-1, &text[1..]),
        b'>' => (1, &text[1..]),
        _ => (0, text),
    };
    if let Ok(date) = rest.parse::<jiff::civil::Date>() {
        let start = date.to_zoned_datetime(jiff::tz::TimeZone::system()).ok()?.timestamp().as_second();
        return Some(match sign {
            -1 => i64::MIN..=start - 1,
            1 => start + DAY..=i64::MAX,
            _ => start..=start + DAY - 1,
        });
    }
    let split = rest.find(|c: char| !c.is_ascii_digit())?;
    let number: i64 = rest[..split].parse().ok()?;
    let unit = match &rest[split..] {
        "min" => 60,
        "h" => 3600,
        "d" => DAY,
        "w" => 7 * DAY,
        "mo" => 30 * DAY,
        "y" => 365 * DAY,
        _ => return None,
    };
    let edge = now.checked_sub(number.checked_mul(unit)?)?;
    Some(if sign == 1 { i64::MIN..=edge } else { edge..=i64::MAX })
}

/// Splits on spaces, and keeps "quoted words" together.
fn split(text: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut quoted = false;
    for c in text.chars() {
        match c {
            '"' => quoted = !quoted,
            c if c.is_whitespace() && !quoted => {
                if !word.is_empty() {
                    words.push(std::mem::take(&mut word));
                }
            }
            c => word.push(c),
        }
    }
    if !word.is_empty() {
        words.push(word);
    }
    words
}

/// Whether `name` holds `text`, which is in lower case. Plain names take the quick way.
fn contains(name: &[u8], text: &str) -> bool {
    if name.is_ascii() {
        let text = text.as_bytes();
        return text.is_empty() || name.windows(text.len()).any(|w| w.eq_ignore_ascii_case(text));
    }
    String::from_utf8_lossy(name).to_lowercase().contains(text)
}

/// `*` is any text and `?` any one character. Takes time in proportion to both lengths, whatever the pattern.
pub(crate) fn glob(pattern: &str, name: &str) -> bool {
    let (p, n): (Vec<char>, Vec<char>) = (pattern.chars().collect(), name.chars().collect());
    let (mut i, mut j) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while j < n.len() {
        if i < p.len() && p[i] == '*' {
            star = Some((i, j));
            i += 1;
        } else if i < p.len() && (p[i] == '?' || p[i] == n[j]) {
            i += 1;
            j += 1;
        } else if let Some((si, sj)) = star {
            i = si + 1;
            j = sj + 1;
            star = Some((si, sj + 1));
        } else {
            return false;
        }
    }
    p[i..].iter().all(|&c| c == '*')
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;

    const NOW: i64 = 1_800_000_000;

    fn listing() -> Listing {
        let mut l = Listing::default();
        l.push(OsStr::new("Report final.pdf"), Kind::File, 2_000_000, NOW - 86400);
        l.push(OsStr::new("report draft.docx"), Kind::File, 40_000, NOW - 40 * 86400);
        l.push(OsStr::new("Reports"), Kind::Dir, 0, NOW);
        l.push(OsStr::new("Übersicht.PNG"), Kind::File, 900, NOW - 400 * 86400);
        l
    }

    struct Known;

    impl About for Known {
        fn mark(&self, name: &OsStr) -> Option<Mark> {
            Some(if name == "Reports" { Mark::Ignored } else { Mark::Changed })
        }

        fn tag(&self, name: &OsStr) -> Option<&Tag> {
            static TAG: Tag = Tag { colour: Some(Colour::Red), note: String::new() };
            (name == "Report final.pdf").then_some(&TAG)
        }
    }

    #[test]
    fn marks_and_tags() {
        assert_eq!(found("git:changed"), [0, 1, 3]);
        assert_eq!((found("git:any"), found("git:ignored")), (vec![0, 1, 3], vec![2]));
        assert_eq!((found("tag:red"), found("-tag:any"), found("tag:blue")), (vec![0], vec![1, 2, 3], vec![]));
        assert_eq!(found("note:any"), Vec::<usize>::new());
        assert!(Filter::parse("x tag:red", NOW).asks_about() && !Filter::parse("tag:what", NOW).asks_about());
    }

    fn found(text: &str) -> Vec<usize> {
        let l = listing();
        let f = Filter::parse(text, NOW);
        (0..l.len()).filter(|&i| f.matches(&l, i, &Known)).collect()
    }

    #[test]
    fn words_and_patterns() {
        assert_eq!(found(""), [0, 1, 2, 3]);
        assert_eq!(found("REPORT"), [0, 1, 2]);
        assert_eq!(found("report -draft"), [0, 2]);
        assert_eq!(found("\"t final\""), [0]);
        assert_eq!(found("über"), [3]);
        assert_eq!(found("*.p?f"), [0]);
        assert_eq!(found("name:r*t*"), [0, 1, 2]);
    }

    #[test]
    fn properties() {
        assert_eq!(found("ext:pdf,.docx"), [0, 1]);
        assert_eq!(found("kind:folder"), [2]);
        assert_eq!(found("-kind:folder"), [0, 1, 3]);
        assert_eq!(found("kind:image"), [3]);
        assert_eq!(found("size:>1mb"), [0]);
        assert_eq!(found("size:1kb..100kb"), [1]);
        assert_eq!(found("modified:<7d"), [0, 2]);
        assert_eq!(found("modified:>1y"), [3]);
    }

    #[test]
    fn nonsense_is_text() {
        assert_eq!(found("size:big"), Vec::<usize>::new());
        assert_eq!(found("modified:1990-01-01..2100-01-01"), found("modified:>1990-01-01"));
        assert_eq!(found("modified:2099-01-01..2100-01-01"), Vec::<usize>::new());
        assert_eq!(found("modified:7d..1d"), Vec::<usize>::new());
        assert_eq!(found("modified:<"), Vec::<usize>::new());
        assert_eq!(found("-"), Vec::<usize>::new());
        assert_eq!(found("modified:99999999999999999y"), Vec::<usize>::new());
    }

    #[test]
    fn hostile_patterns_stay_quick() {
        let start = std::time::Instant::now();
        assert!(!glob(&"*a".repeat(60), &"a".repeat(59)));
        assert!(!glob(&format!("{}b", "*a".repeat(40)), &"a".repeat(5000)));
        assert!(start.elapsed().as_millis() < 500);
    }
}

//! When a folder may be read again. Some never come to rest, such as what a browser keeps, and reading those each time
//! would cost more than all the others together. So each waits for longer, the more it costs and the longer it goes on.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// A folder rests for so long after it was read,
const SHORT: Duration = Duration::from_secs(20);
/// one whose names aren't of interest for longer,
const SHORT_QUIET: Duration = Duration::from_secs(5 * 60);
/// and none for longer than this.
const LONG: Duration = Duration::from_secs(60 * 60);
/// Reading a folder may take one part in so many of the time.
const SHARE: u32 = 1000;

struct Turn {
    /// Not before this
    next: Instant,
    rest: Duration,
    /// What changed in it since: whether all below it has to be read, and the number of the last change before that
    news: Option<(bool, u64)>,
}

#[derive(Default)]
pub struct Pace {
    folders: HashMap<PathBuf, Turn>,
}

impl Pace {
    /// Something changed in a folder. `upto` is the last change that was known before.
    pub fn changed(&mut self, dir: PathBuf, deep: bool, upto: u64, now: Instant) {
        let turn = self.folders.entry(dir);
        let turn = turn.or_insert_with(|| Turn { next: now, rest: Duration::ZERO, news: None });
        let (was_deep, since) = turn.news.unwrap_or((false, upto));
        turn.news = Some((was_deep || deep, since.min(upto)));
    }

    /// The folders that may be read now
    pub fn due(&mut self, now: Instant) -> Vec<(PathBuf, bool)> {
        // Whoever was calm for a while starts anew.
        self.folders.retain(|_, t| t.news.is_some() || now < t.next + t.rest);
        let due = self.folders.iter_mut().filter(|(_, t)| t.next <= now);
        let mut due: Vec<_> = due.filter_map(|(dir, t)| Some((dir.clone(), t.news.take()?.0))).collect();
        due.sort();
        due
    }

    /// A folder was just read, and that took so long.
    pub fn was_read(&mut self, dir: &Path, took: Duration, quiet: bool, now: Instant) {
        let short = if quiet { SHORT_QUIET } else { SHORT };
        let turn = self.folders.entry(dir.into()).or_insert(Turn { next: now, rest: Duration::ZERO, news: None });
        turn.rest = (turn.rest * 2).max(short).max(took.saturating_mul(SHARE)).min(LONG);
        turn.next = now + turn.rest;
    }

    /// When the next one may be read
    pub fn next(&self) -> Option<Instant> {
        self.folders.values().filter(|t| t.news.is_some()).map(|t| t.next).min()
    }

    /// The last change before the first one that still waits. Everything up to there is in the index.
    pub fn upto(&self, known: u64) -> u64 {
        self.folders.values().filter_map(|t| t.news).map(|n| n.1).min().map_or(known, |n| n.min(known))
    }

    #[cfg(target_os = "macos")]
    pub fn clear(&mut self) {
        self.folders.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn busy_folders_are_read_less_and_less() {
        let (mut pace, start) = (Pace::default(), Instant::now());
        // Something changes in it each second, for five hours.
        let (mut read, mut early) = (0, 0);
        for second in 0..5 * 3600 {
            let now = start + Duration::from_secs(second + 1);
            pace.changed("/cache".into(), false, second, now);
            for (dir, _) in pace.due(now) {
                pace.was_read(&dir, Duration::from_millis(5), false, now);
                read += 1;
                early += u32::from(second < 60);
            }
        }
        assert_eq!(early, 2);
        assert!((10..14).contains(&read), "{read}");
        // After a calm time it is quick again.
        let now = start + Duration::from_secs(8 * 3600);
        assert!(pace.due(now).len() == 1 && pace.due(now + LONG).is_empty() && pace.folders.is_empty());
        pace.changed("/cache".into(), true, 1, now);
        assert_eq!(pace.due(now + LONG), [(PathBuf::from("/cache"), true)]);
    }

    #[test]
    fn large_ones_wait_for_longer() {
        let (mut pace, now) = (Pace::default(), Instant::now());
        for (dir, took, quiet) in [("/small", 1, false), ("/large", 400, false), ("/quiet", 1, true)] {
            pace.was_read(Path::new(dir), Duration::from_millis(took), quiet, now);
            pace.changed(dir.into(), false, 7, now);
        }
        assert_eq!(pace.next(), Some(now + SHORT));
        assert!(pace.due(now + SHORT - Duration::from_secs(1)).is_empty());
        assert_eq!(pace.due(now + SHORT).len(), 1);
        assert_eq!(pace.due(now + Duration::from_secs(299)), []);
        assert_eq!(pace.due(now + Duration::from_secs(300)).len(), 1);
        assert_eq!(pace.due(now + Duration::from_secs(400)).len(), 1);
        assert_eq!(pace.next(), None);
    }

    /// What waits must be heard of again after a restart.
    #[test]
    fn knows_what_is_not_in_the_index_yet() {
        let (mut pace, now) = (Pace::default(), Instant::now());
        pace.was_read(Path::new("/a"), Duration::ZERO, false, now);
        pace.changed("/a".into(), false, 10, now);
        pace.changed("/a".into(), true, 20, now);
        pace.changed("/b".into(), false, 15, now);
        assert_eq!(pace.upto(30), 10);
        assert_eq!(pace.due(now), [(PathBuf::from("/b"), false)]);
        assert_eq!(pace.upto(30), 10);
        assert_eq!(pace.due(now + SHORT), [(PathBuf::from("/a"), true)]);
        assert_eq!(pace.upto(30), 30);
    }
}

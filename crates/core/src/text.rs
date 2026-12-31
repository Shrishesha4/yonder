//! Turning file names, sizes and dates into text for people.

use jiff::{Timestamp, tz::TimeZone};
use std::ffi::OsStr;

/// A name that is safe to show. Control and direction-changing characters could make a file look like another one.
pub fn show(name: &OsStr) -> String {
    let text = name.to_string_lossy();
    if text.chars().all(|c| !risky(c)) {
        return text.into_owned();
    }
    text.chars().map(|c| if risky(c) { '\u{fffd}' } else { c }).collect()
}

fn risky(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}')
}

/// Like the Mac and most tools for people: 1 kB is 1000 bytes.
pub fn size(bytes: u64) -> String {
    if bytes < 1000 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64;
    let mut unit = 0;
    const UNITS: [&str; 6] = ["B", "kB", "MB", "GB", "TB", "PB"];
    while value >= 999.5 && unit < UNITS.len() - 1 {
        value /= 1000.0;
        unit += 1;
    }
    if value < 9.95 { format!("{value:.1} {}", UNITS[unit]) } else { format!("{value:.0} {}", UNITS[unit]) }
}

pub fn count(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

pub fn items(n: usize) -> String {
    if n == 1 { "1 item".into() } else { format!("{} items", count(n)) }
}

pub fn files(n: usize) -> String {
    if n == 1 { "1 file".into() } else { format!("{} files", count(n)) }
}

pub fn folders(n: usize) -> String {
    if n == 1 { "1 folder".into() } else { format!("{} folders", count(n)) }
}

pub fn now() -> i64 {
    Timestamp::now().as_second()
}

/// Reads the time zone once. Formatting thousands of rows would otherwise ask for it each time.
#[derive(Clone)]
pub struct Clock {
    zone: TimeZone,
    now: i64,
}

impl Default for Clock {
    fn default() -> Self {
        Self { zone: TimeZone::system(), now: now() }
    }
}

impl Clock {
    #[cfg(test)]
    fn fixed(now: i64) -> Self {
        Self { zone: TimeZone::UTC, now }
    }

    pub fn date(&self, seconds: i64) -> String {
        match Timestamp::from_second(seconds) {
            Ok(t) => t.to_zoned_datetime(self.zone.clone()).strftime("%Y-%m-%d %H:%M").to_string(),
            Err(_) => "–".into(),
        }
    }

    /// "5 min ago" for recent times, then the day.
    pub fn relative(&self, seconds: i64) -> String {
        let ago = self.now - seconds;
        match ago {
            0..60 => "Just now".into(),
            60..3600 => format!("{} min ago", ago / 60),
            3600..86400 => format!("{} h ago", ago / 3600),
            86400..604800 => {
                let days = ago / 86400;
                if days == 1 { "1 day ago".into() } else { format!("{days} days ago") }
            }
            _ => match Timestamp::from_second(seconds) {
                Ok(t) => t.to_zoned_datetime(self.zone.clone()).strftime("%-d %b %Y").to_string(),
                Err(_) => "–".into(),
            },
        }
    }
}

/// `rwxr-xr-x`
pub fn mode(mode: u32) -> String {
    let mut out = String::with_capacity(9);
    for shift in [6, 3, 0] {
        let bits = mode >> shift;
        out.push(if bits & 4 != 0 { 'r' } else { '-' });
        out.push(if bits & 2 != 0 { 'w' } else { '-' });
        out.push(if bits & 1 != 0 { 'x' } else { '-' });
    }
    out
}

/// Whether a character only changes the one before it, such as an accent
pub fn is_mark(c: char) -> bool {
    matches!(c, '\u{300}'..='\u{36f}' | '\u{200d}' | '\u{fe00}'..='\u{fe0f}' | '\u{1f3fb}'..='\u{1f3ff}' | '\u{20d0}'..='\u{20ff}')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_cannot_pretend() {
        assert_eq!(show(OsStr::new("invoice\u{202e}fdp.exe")), "invoice\u{fffd}fdp.exe");
        assert_eq!(show(OsStr::new("a\nb")), "a\u{fffd}b");
        assert_eq!(show(OsStr::new("Überblick – 日本.txt")), "Überblick – 日本.txt");
    }

    #[test]
    fn sizes() {
        let cases = [
            (0, "0 B"),
            (999, "999 B"),
            (1000, "1.0 kB"),
            (9_960, "10 kB"),
            (999_600, "1.0 MB"),
            (274_000_000_000, "274 GB"),
        ];
        for (bytes, text) in cases {
            assert_eq!(size(bytes), text);
        }
        assert_eq!(count(1234567), "1,234,567");
        assert_eq!(items(1), "1 item");
    }

    #[test]
    fn times() {
        let clock = Clock::fixed(1_000_000_000);
        assert_eq!(clock.date(0), "1970-01-01 00:00");
        assert_eq!(clock.relative(999_999_990), "Just now");
        assert_eq!(clock.relative(999_996_000), "1 h ago");
        assert_eq!(clock.relative(999_900_000), "1 day ago");
        assert_eq!(clock.relative(0), "1 Jan 1970");
        assert_eq!(clock.relative(1_000_009_999), "9 Sep 2001"); // From the future
    }

    #[test]
    fn modes() {
        assert_eq!(mode(0o100755), "rwxr-xr-x");
        assert_eq!(mode(0o600), "rw-------");
    }
}

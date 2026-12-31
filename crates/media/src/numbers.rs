//! Shows a number the way its cell in a spreadsheet says, by codes such as `#,##0.00` or `dd/mm/yyyy`.

/// Days between 30 December 1899, where Excel starts to count, and 1 January 1970
const START: i64 = 25_569;

/// A number without a code: as short as it can be, without the errors of counting in twos
pub fn plain(value: f64) -> String {
    if !value.is_finite() {
        return value.to_string();
    }
    let size = value.abs();
    if value != 0. && !(1e-9..1e15).contains(&size) {
        return format!("{value:E}");
    }
    // Eleven digits, as Excel shows
    let digits = (10 - size.max(1.).log10().floor() as i32).max(0) as usize;
    let text = format!("{value:.digits$}");
    if !text.contains('.') {
        return text;
    }
    let text = text.trim_end_matches('0').trim_end_matches('.');
    if text == "-0" { "0".into() } else { text.into() }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct When {
    pub year: i64,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
    pub weekday: u32,
}

/// A day and time from days since the end of 1899, or since 1904 in old files from a Mac
pub fn when(days: f64, from_1904: bool) -> When {
    let days = days + if from_1904 { 1462. } else { 0. };
    let seconds = (days * 86_400.).round() as i64;
    let (day, second) = (seconds.div_euclid(86_400), seconds.rem_euclid(86_400) as u32);
    // The usual way to get a date out of days, with years that start in March
    let z = day - START + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    When {
        year: yoe + era * 400 + i64::from(month <= 2),
        month: month as u32,
        day: (doy - (153 * mp + 2) / 5 + 1) as u32,
        hour: second / 3600,
        minute: second / 60 % 60,
        second: second % 60,
        weekday: (day - START + 4).rem_euclid(7) as u32,
    }
}

const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];
const DAYS: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];

#[derive(Debug, PartialEq)]
enum Part {
    /// To be shown as it is
    Text(String),
    /// The same letter several times
    Run(char, usize),
}

fn parts(code: &str) -> Vec<Part> {
    let mut out: Vec<Part> = Vec::new();
    let text = |out: &mut Vec<Part>, c: &str| match out.last_mut() {
        Some(Part::Text(t)) => t.push_str(c),
        _ => out.push(Part::Text(c.into())),
    };
    let mut chars = code.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                let quoted: String = chars.by_ref().take_while(|c| *c != '"').collect();
                text(&mut out, &quoted);
            }
            '\\' => text(&mut out, &chars.next().map(String::from).unwrap_or_default()),
            // As wide as the next letter, and filled with the next letter
            '_' => {
                chars.next();
                text(&mut out, " ");
            }
            '*' => _ = chars.next(),
            '[' => {
                let inner: String = chars.by_ref().take_while(|c| *c != ']').collect();
                let lower = inner.to_lowercase();
                if let Some(money) = inner.strip_prefix('$') {
                    text(&mut out, money.split('-').next().unwrap_or(""));
                } else if !lower.is_empty() && lower.chars().all(|c| "hms".contains(c)) {
                    // Hours that go on after 24
                    let c = lower.chars().next().unwrap_or('h').to_ascii_uppercase();
                    out.push(Part::Run(c, lower.len()));
                }
            }
            c => {
                let mut count = 1;
                while chars.peek().is_some_and(|n| n.eq_ignore_ascii_case(&c)) {
                    chars.next();
                    count += 1;
                }
                out.push(Part::Run(c, count));
            }
        }
    }
    out
}

/// Whether a code is for days and times
pub fn is_date(code: &str) -> bool {
    let first = code.split(';').next().unwrap_or("");
    !first.eq_ignore_ascii_case("general")
        && parts(first).iter().any(|p| matches!(p, Part::Run(c, _) if "ymdhsYMDHS".contains(*c)))
}

fn date(value: f64, code: &str, from_1904: bool) -> String {
    let when = when(value, from_1904);
    let parts = parts(code);
    let is = |p: &Part, letters: &str| matches!(p, Part::Run(c, _) if letters.contains(*c));
    let noon = parts.iter().any(|p| is(p, "aA"));
    let mut out = String::new();
    let mut skip = 0;
    for (i, part) in parts.iter().enumerate() {
        if skip > 0 {
            skip -= 1;
            continue;
        }
        let two = |n: u32, count: usize| if count > 1 { format!("{n:02}") } else { n.to_string() };
        match part {
            Part::Text(t) => out.push_str(t),
            Part::Run(c, count) => match c {
                'y' | 'Y' if *count > 2 => out.push_str(&when.year.to_string()),
                'y' | 'Y' => out.push_str(&format!("{:02}", when.year.rem_euclid(100))),
                // Hours or seconds beside them make them minutes.
                'm' | 'M' if minutes(&parts, i) => out.push_str(&two(when.minute, *count)),
                'm' | 'M' => match count {
                    1 | 2 => out.push_str(&two(when.month, *count)),
                    3 => out.push_str(&MONTHS[when.month as usize - 1][..3]),
                    5 => out.push_str(&MONTHS[when.month as usize - 1][..1]),
                    _ => out.push_str(MONTHS[when.month as usize - 1]),
                },
                'd' | 'D' => match count {
                    1 | 2 => out.push_str(&two(when.day, *count)),
                    3 => out.push_str(&DAYS[when.weekday as usize][..3]),
                    _ => out.push_str(DAYS[when.weekday as usize]),
                },
                'H' if value.abs() >= 1. && code.contains('[') => {
                    out.push_str(&((value * 24. + 1e-9).floor() as i64).to_string());
                }
                'h' | 'H' if noon => out.push_str(&two((when.hour + 11) % 12 + 1, *count)),
                'h' | 'H' => out.push_str(&two(when.hour, *count)),
                's' | 'S' => out.push_str(&two(when.second, *count)),
                // AM/PM or A/P
                'a' | 'A' => {
                    out.push_str(if when.hour < 12 { "AM" } else { "PM" });
                    skip = if is_m(parts.get(i + 1)) { 4 } else { 2 };
                }
                // Parts of a second
                '0' => {}
                '.' if matches!(parts.get(i + 1), Some(Part::Run('0', _))) => {}
                '@' => {}
                c => out.extend(std::iter::repeat_n(*c, *count)),
            },
        }
    }
    out.trim().into()
}

fn is_m(part: Option<&Part>) -> bool {
    matches!(part, Some(Part::Run('m' | 'M', _)))
}

fn minutes(parts: &[Part], at: usize) -> bool {
    let letter = |p: &&Part| matches!(p, Part::Run(c, _) if "ymdhsYMDHS".contains(*c));
    let is = |p: Option<&Part>, letters: &str| matches!(p, Some(Part::Run(c, _)) if letters.contains(*c));
    is(parts[..at].iter().rev().find(letter), "hH") || is(parts[at + 1..].iter().find(letter), "sS")
}

/// The number as its code says
pub fn shown(value: f64, code: &str, from_1904: bool) -> String {
    // One part each for numbers above, below and at zero
    let mut sections = Vec::new();
    let (mut start, mut quoted) = (0, false);
    for (i, c) in code.char_indices() {
        match c {
            '"' => quoted = !quoted,
            ';' if !quoted => {
                sections.push(&code[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    sections.push(&code[start..]);
    let (section, value) = match sections.len() {
        1 => (sections[0], value),
        _ if value < 0. => (sections[1], -value),
        2 => (sections[0], value),
        _ if value == 0. => (sections[2], value),
        _ => (sections[0], value),
    };
    if section.trim().is_empty() && sections.len() == 1 || section.to_lowercase().contains("general") || section == "@"
    {
        return plain(value);
    }
    if is_date(section) {
        return date(value, section, from_1904);
    }
    number(value, section)
}

fn number(value: f64, code: &str) -> String {
    let parts = parts(code);
    let digit = |p: &Part| matches!(p, Part::Run('0' | '#' | '?', _));
    let Some(first) = parts.iter().position(digit) else {
        // Only words, such as "none" for zero
        return parts
            .iter()
            .map(|p| match p {
                Part::Text(t) => t.clone(),
                Part::Run(c, n) => c.to_string().repeat(*n),
            })
            .collect::<String>()
            .trim()
            .into();
    };
    let last = parts.iter().rposition(digit).unwrap_or(first);
    let mut before = true;
    let (mut whole, mut most, mut least, mut commas) = (0, 0, 0, false);
    let (mut power, mut fraction) = (false, false);
    for part in &parts[first..=last] {
        match part {
            Part::Run('.', _) => before = false,
            Part::Run(',', _) if before => commas = true,
            Part::Run('E' | 'e', _) => power = true,
            Part::Run('/', _) => fraction = true,
            Part::Run(c @ ('0' | '#' | '?'), n) if !power => {
                if before {
                    whole += if *c == '0' { *n } else { 0 };
                } else {
                    most += n;
                    least += if *c == '0' { *n } else { 0 };
                }
            }
            _ => {}
        }
    }
    if fraction {
        return plain(value);
    }
    let mut value = value;
    // A comma after the digits means thousands of them.
    if let Some(Part::Run(',', n)) = parts.get(last + 1) {
        value /= 1000_f64.powi(*n as i32);
    }
    let percent = parts.iter().filter(|p| matches!(p, Part::Run('%', _))).count();
    value *= 100_f64.powi(percent as i32);

    let mut digits = if power {
        let text = format!("{:.most$E}", value.abs());
        let (a, b) = text.split_once('E').unwrap_or((&text, "0"));
        let b: i32 = b.parse().unwrap_or(0);
        format!("{a}E{}{:02}", if b < 0 { '-' } else { '+' }, b.abs())
    } else {
        // Excel rounds halves away from zero, and what it sees are fifteen digits.
        let size = 10_f64.powi(most as i32);
        let near = value.abs() * size;
        let value = if near < 1e15 { (near * (1. + 1e-15)).round() / size } else { value.abs() };
        let mut text = format!("{value:.most$}");
        while text.contains('.') && text.ends_with('0') && text.len() - text.find('.').unwrap_or(0) - 1 > least {
            text.pop();
        }
        if text.ends_with('.') {
            text.pop();
        }
        text
    };
    if !power {
        let (int, rest) = digits.split_at(digits.find('.').unwrap_or(digits.len()));
        let mut int = if whole == 0 && int == "0" && !rest.is_empty() { String::new() } else { int.to_string() };
        while int.len() < whole {
            int.insert(0, '0');
        }
        if commas {
            let mut at = int.len();
            while at > 3 {
                at -= 3;
                int.insert(at, ',');
            }
        }
        digits = int + rest;
    }
    let mut out = String::new();
    if value < 0. && digits.chars().any(|c| ('1'..='9').contains(&c)) {
        out.push('-');
    }
    for (i, part) in parts.iter().enumerate() {
        match part {
            _ if i == first => out.push_str(&digits),
            _ if i > first && i <= last => {}
            Part::Text(t) => out.push_str(t),
            Part::Run(',', _) if i > last => {}
            Part::Run(c, n) => out.extend(std::iter::repeat_n(*c, *n)),
        }
    }
    out.trim().into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_look_as_their_cell_says() {
        for (value, code, expected) in [
            (0.1 + 0.2, "General", "0.3"),
            (1234567., "General", "1234567"),
            (1e21, "General", "1E21"),
            (-2.50, "General", "-2.5"),
            (1234.5, "0", "1235"),
            (1234.5, "#,##0.00", "1,234.50"),
            (-1234.5, "#,##0.00", "-1,234.50"),
            (1234567.891, "#,##0", "1,234,568"),
            (0.256, "0%", "26%"),
            (0.256, "0.0%", "25.6%"),
            (1.005, "0.00", "1.01"),
            (7., "000", "007"),
            (0.5, "#.##", ".5"),
            (12.3, "0.0##", "12.3"),
            (1234.5, "\"$\"#,##0.00", "$1,234.50"),
            (99., "[$€-407] #,##0.00", "€ 99.00"),
            (-5., "#,##0;(#,##0)", "(5)"),
            (0., "0;-0;\"none\"", "none"),
            (1_500_000., "0.0,,\"M\"", "1.5M"),
            (12345., "0.00E+00", "1.23E+04"),
            (-0.001, "0.0", "0.0"),
            (3., "0 \"pcs\"", "3 pcs"),
        ] {
            assert_eq!(shown(value, code, false), expected, "{value} as {code}");
        }
    }

    #[test]
    fn days_and_times() {
        // 14 March 2024, 15:09:26
        let value = 45365. + (15. * 3600. + 9. * 60. + 26.) / 86400.;
        for (code, expected) in [
            ("yyyy-mm-dd", "2024-03-14"),
            ("dd/mm/yy", "14/03/24"),
            ("d mmm yyyy", "14 Mar 2024"),
            ("dddd, mmmm d", "Thursday, March 14"),
            ("yyyy-mm-dd hh:mm:ss", "2024-03-14 15:09:26"),
            ("h:mm AM/PM", "3:09 PM"),
            ("mm:ss", "09:26"),
            ("m/d/yyyy", "3/14/2024"),
        ] {
            assert_eq!(shown(value, code, false), expected, "{code}");
        }
        assert_eq!(shown(1.5, "[h]:mm", false), "36:00");
        assert_eq!(shown(45365. - 1462., "yyyy-mm-dd", true), "2024-03-14");
        assert_eq!((when(60., false).month, when(61., false).day), (2, 1));
        assert!(is_date("[$-409]d-mmm") && !is_date("0.00") && !is_date("General") && !is_date("\"days\" 0"));
    }
}

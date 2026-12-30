//! Putting files in order. Names sort the way people count: `file2` before `file10`, and `a` next to `A`.

use crate::entry::{Listing, extension};
use rayon::slice::ParallelSliceMut;
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SortKey {
    #[default]
    Name,
    Modified,
    Size,
    Kind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Sort {
    pub key: SortKey,
    pub descending: bool,
    pub folders_first: bool,
}

impl Default for Sort {
    fn default() -> Self {
        Self { key: SortKey::Name, descending: false, folders_first: true }
    }
}

impl Sort {
    /// What a click on a column does: sort by it, or turn the order around. Dates and sizes start with the largest.
    pub fn by(self, key: SortKey) -> Self {
        let descending =
            if self.key == key { !self.descending } else { matches!(key, SortKey::Modified | SortKey::Size) };
        Self { key, descending, ..self }
    }
}

/// Sorts `order`, which holds positions in `listing`. `sizes` replaces the size of folders that were measured.
pub fn sort(listing: &Listing, order: &mut [u32], by: Sort, sizes: &(dyn Fn(u32) -> Option<u64> + Sync)) {
    let compare = |&a: &u32, &b: &u32| -> Ordering {
        let (ea, eb) = (&listing.entries[a as usize], &listing.entries[b as usize]);
        if by.folders_first {
            let groups = eb.is_dir().cmp(&ea.is_dir());
            if groups != Ordering::Equal {
                return groups;
            }
        }
        let (na, nb) = (listing.name_bytes(a as usize), listing.name_bytes(b as usize));
        let main = match by.key {
            SortKey::Name => Ordering::Equal,
            SortKey::Modified => ea.modified.cmp(&eb.modified),
            SortKey::Size => {
                let size = |i: u32, dir: bool, size: u64| if dir { sizes(i).unwrap_or(0) } else { size };
                size(a, ea.is_dir(), ea.size).cmp(&size(b, eb.is_dir(), eb.size))
            }
            SortKey::Kind => natural(extension(na), extension(nb)),
        };
        let main = if by.descending { main.reverse() } else { main };
        main.then_with(|| {
            let names = natural(na, nb);
            if by.descending && by.key == SortKey::Name { names.reverse() } else { names }
        })
    };
    if order.len() > 4096 { order.par_sort_unstable_by(compare) } else { order.sort_unstable_by(compare) }
}

/// Compares names without regard to case, and runs of digits by their value.
pub fn natural(a: &[u8], b: &[u8]) -> Ordering {
    let (mut i, mut j) = (0, 0);
    while i < a.len() && j < b.len() {
        let (x, y) = (a[i], b[j]);
        if x.is_ascii_digit() && y.is_ascii_digit() {
            let (na, nb) = (digits(&a[i..]), digits(&b[j..]));
            let (va, vb) = (trim_zeros(&a[i..i + na]), trim_zeros(&b[j..j + nb]));
            let order = va.len().cmp(&vb.len()).then_with(|| va.cmp(vb));
            if order != Ordering::Equal {
                return order;
            }
            i += na;
            j += nb;
            continue;
        }
        if !x.is_ascii() || !y.is_ascii() {
            return fold(&a[i..]).cmp(&fold(&b[j..])).then_with(|| a.cmp(b));
        }
        let order = x.to_ascii_lowercase().cmp(&y.to_ascii_lowercase());
        if order != Ordering::Equal {
            return order;
        }
        i += 1;
        j += 1;
    }
    (a.len() - i).cmp(&(b.len() - j)).then_with(|| a.cmp(b))
}

fn digits(text: &[u8]) -> usize {
    text.iter().take_while(|b| b.is_ascii_digit()).count()
}

fn trim_zeros(text: &[u8]) -> &[u8] {
    &text[text.iter().take_while(|&&b| b == b'0').count()..]
}

/// Lower case, with the accents people don't sort by taken off common Latin letters.
fn fold(text: &[u8]) -> String {
    let mut out = String::with_capacity(text.len());
    for c in String::from_utf8_lossy(text).chars() {
        for c in c.to_lowercase() {
            match c {
                'à'..='å' => out.push('a'),
                'ç' => out.push('c'),
                'è'..='ë' => out.push('e'),
                'ì'..='ï' => out.push('i'),
                'ñ' => out.push('n'),
                'ò'..='ö' | 'ø' => out.push('o'),
                'ù'..='ü' => out.push('u'),
                'ß' => out.push_str("ss"),
                // Accents that follow their letter, as macOS may store them
                '\u{300}'..='\u{36f}' => {}
                c => out.push(c),
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entry::Kind;
    use std::ffi::OsStr;

    fn names(input: &[&str]) -> Vec<String> {
        let mut v: Vec<&str> = input.to_vec();
        v.sort_by(|a, b| natural(a.as_bytes(), b.as_bytes()));
        v.into_iter().map(Into::into).collect()
    }

    #[test]
    fn people_order() {
        assert_eq!(names(&["file10", "File2", "file1", "file02b"]), ["file1", "File2", "file02b", "file10"]);
        assert_eq!(names(&["b", "A", "a", "B"]), ["A", "a", "B", "b"]);
        assert_eq!(names(&["z", "über", "ulm", "Öl", "ost"]), ["Öl", "ost", "über", "ulm", "z"]);
        assert_eq!(names(&["99999999999999999999999999", "100000000000000000000000000"])[0].len(), 26);
    }

    #[test]
    fn order_is_total() {
        // Sorting may panic on a comparison that contradicts itself, so try all triples of awkward names.
        let all = [
            "", "0", "00", "a", "A", "é", "e", "e\u{301}", "ez", "éa", "a1", "a01", "a1b", "日", "~", "_", "10a", "9é",
            "ß", "ss",
        ];
        for a in all {
            for b in all {
                let ab = natural(a.as_bytes(), b.as_bytes());
                assert_eq!(ab, natural(b.as_bytes(), a.as_bytes()).reverse(), "{a:?} {b:?}");
                assert_eq!(ab == Ordering::Equal, a == b, "{a:?} {b:?}");
                for c in all {
                    let (bc, ac) = (natural(b.as_bytes(), c.as_bytes()), natural(a.as_bytes(), c.as_bytes()));
                    if ab == Ordering::Less && bc == Ordering::Less {
                        assert_eq!(ac, Ordering::Less, "{a:?} {b:?} {c:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn columns() {
        let mut l = Listing::default();
        l.push(OsStr::new("b.txt"), Kind::File, 5, 30);
        l.push(OsStr::new("a.rs"), Kind::File, 9, 10);
        l.push(OsStr::new("dir"), Kind::Dir, 0, 20);
        let run = |by: Sort| {
            let mut order = vec![0, 1, 2];
            sort(&l, &mut order, by, &|_| None);
            order
        };
        let name = Sort::default();
        assert_eq!(run(name), [2, 1, 0]);
        assert_eq!(run(name.by(SortKey::Name)), [2, 0, 1]);
        assert_eq!(run(name.by(SortKey::Size)), [2, 1, 0]);
        assert_eq!(run(name.by(SortKey::Modified)), [2, 0, 1]);
        assert_eq!(run(Sort { folders_first: false, ..name.by(SortKey::Modified) }), [0, 2, 1]);
        let mut order = vec![0, 1, 2];
        let by = Sort { folders_first: false, ..name.by(SortKey::Size) };
        sort(&l, &mut order, by, &|_| Some(100));
        assert_eq!(order, [2, 1, 0]);
    }
}

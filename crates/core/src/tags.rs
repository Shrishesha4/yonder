//! Colours and notes that people give to files. They live in Yonder's own folder, so that they also work for files on
//! servers and never change the files themselves.

use crate::place::{Location, join};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::ffi::OsStr;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Colour {
    Red,
    Orange,
    Yellow,
    Green,
    Blue,
    Purple,
    Grey,
}

impl Colour {
    pub const ALL: [Colour; 7] =
        [Colour::Red, Colour::Orange, Colour::Yellow, Colour::Green, Colour::Blue, Colour::Purple, Colour::Grey];

    pub fn label(self) -> &'static str {
        match self {
            Colour::Red => "Red",
            Colour::Orange => "Orange",
            Colour::Yellow => "Yellow",
            Colour::Green => "Green",
            Colour::Blue => "Blue",
            Colour::Purple => "Purple",
            Colour::Grey => "Grey",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        let text = if text == "gray" { "grey" } else { text };
        Self::ALL.into_iter().find(|c| c.label().eq_ignore_ascii_case(text))
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Tag {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub colour: Option<Colour>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub note: String,
}

impl Tag {
    pub fn is_empty(&self) -> bool {
        self.colour.is_none() && self.note.is_empty()
    }
}

/// All of them, by folder and name, because a folder's are always needed together
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(from = "BTreeMap<String, Tag>", into = "BTreeMap<String, Tag>")]
pub struct Tags {
    folders: HashMap<Location, HashMap<String, Tag>>,
}

impl From<BTreeMap<String, Tag>> for Tags {
    fn from(all: BTreeMap<String, Tag>) -> Self {
        let home = crate::config::home();
        let mut tags = Self::default();
        for (place, tag) in all {
            if let Some(place) = Location::parse(&place, None, &home, |_| false) {
                tags.set(&place, tag);
            }
        }
        tags
    }
}

impl From<Tags> for BTreeMap<String, Tag> {
    fn from(tags: Tags) -> Self {
        tags.all().map(|(place, tag)| (place.to_string(), tag.clone())).collect()
    }
}

/// Where it is kept: an administrator sees the same files.
fn key(place: &Location) -> Option<(Location, String)> {
    let parent = place.parent()?;
    let name = place.path.file_name()?.to_string_lossy().into_owned();
    Some((Location::new(parent.source.with_root(false), parent.path), name))
}

impl Tags {
    pub fn all(&self) -> impl Iterator<Item = (Location, &Tag)> {
        self.folders.iter().flat_map(|(dir, names)| names.iter().map(move |(n, t)| (dir.join(OsStr::new(n)), t)))
    }

    pub fn len(&self) -> usize {
        self.folders.values().map(HashMap::len).sum()
    }

    pub fn is_empty(&self) -> bool {
        self.folders.is_empty()
    }

    pub fn get(&self, place: &Location) -> Option<&Tag> {
        let (dir, name) = key(place)?;
        self.folders.get(&dir)?.get(&name)
    }

    /// Those of a folder's files
    pub fn within(&self, dir: &Location) -> Option<&HashMap<String, Tag>> {
        self.folders.get(&Location::new(dir.source.with_root(false), &*dir.path))
    }

    /// An empty tag takes it away.
    pub fn set(&mut self, place: &Location, tag: Tag) {
        let Some((dir, name)) = key(place) else { return };
        if !tag.is_empty() {
            self.folders.entry(dir).or_default().insert(name, tag);
        } else if let Some(names) = self.folders.get_mut(&dir) {
            names.remove(&name);
            if names.is_empty() {
                self.folders.remove(&dir);
            }
        }
    }

    /// Follows files to where they were moved, with everything in them. Tells whether that changed anything.
    pub fn moved(&mut self, moves: &[(Location, Location)]) -> bool {
        if self.is_empty() {
            return false;
        }
        let mut found = Vec::new();
        for (from, to) in moves {
            if self.get(from).is_some() || self.folders.keys().any(|dir| dir.is_inside(from)) {
                let inside: Vec<_> =
                    self.all().filter(|(p, _)| p.is_inside(from)).map(|(p, t)| (p, t.clone())).collect();
                for (old, tag) in inside {
                    let mut new = Location::new(to.source.with_root(false), &*to.path);
                    for part in old.path.strip_prefix(&from.path).into_iter().flat_map(|p| p.iter()) {
                        new.path = join(&new.source, &new.path, part);
                    }
                    found.push((old, new, tag));
                }
            }
        }
        // First all away, then all back, so that a swap of names loses nothing.
        found.iter().for_each(|(old, ..)| self.set(old, Tag::default()));
        let any = !found.is_empty();
        found.into_iter().for_each(|(_, new, tag)| self.set(&new, tag));
        any
    }

    /// Forgets those of files that are gone for good.
    pub fn removed(&mut self, gone: &[Location]) -> bool {
        let inside: Vec<Location> = match self.is_empty() {
            true => return false,
            false => self.all().map(|(p, _)| p).filter(|p| gone.iter().any(|g| p.is_inside(g))).collect(),
        };
        inside.iter().for_each(|p| self.set(p, Tag::default()));
        !inside.is_empty()
    }

    /// Everything with this colour, for the sidebar
    pub fn with_colour(&self, colour: Colour) -> Vec<Location> {
        let mut found: Vec<Location> = self.all().filter(|(_, t)| t.colour == Some(colour)).map(|(p, _)| p).collect();
        found.sort();
        found
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Source;

    fn red(note: &str) -> Tag {
        Tag { colour: Some(Colour::Red), note: note.into() }
    }

    #[test]
    fn keeps_and_follows() {
        let mut tags = Tags::default();
        let at = |p: &str| Location::local(p);
        let far = Location::new(Source::ssh("harbor"), "/srv/a");
        tags.set(&at("/w/a"), red(""));
        tags.set(&at("/w/dir/b"), red("look \"here\""));
        tags.set(&far, Tag { colour: None, note: "ü".into() });
        assert_eq!(tags.get(&Location::new(Source::ssh("harbor").with_root(true), "/srv/a")).unwrap().note, "ü");
        let text = serde_json::to_string(&tags).unwrap();
        assert!(text.contains("\"ssh://harbor/srv/a\":{\"note\":\"ü\"}"), "{text}");
        assert_eq!(serde_json::from_str::<Tags>(&text).unwrap(), tags);

        // A folder takes along what is in it, even to a server.
        assert!(tags.moved(&[(at("/w/dir"), Location::new(Source::ssh("harbor"), "/new"))]));
        assert_eq!(tags.get(&Location::new(Source::ssh("harbor"), "/new/b")).unwrap().note, "look \"here\"");
        assert!(tags.get(&at("/w/dir/b")).is_none());
        assert!(!tags.moved(&[(at("/w/unknown"), at("/x"))]));
        // Swapping
        tags.set(&at("/w/c"), red("c"));
        tags.moved(&[(at("/w/a"), at("/w/c")), (at("/w/c"), at("/w/a"))]);
        assert_eq!((&*tags.get(&at("/w/a")).unwrap().note, &*tags.get(&at("/w/c")).unwrap().note), ("c", ""));
        assert_eq!(tags.with_colour(Colour::Red).len(), 3);
        assert_eq!(tags.within(&at("/w")).unwrap().len(), 2);
        assert!(tags.removed(&[at("/w")]) && tags.len() == 2);
        tags.set(&far, Tag::default());
        assert_eq!(tags.len(), 1);
    }
}

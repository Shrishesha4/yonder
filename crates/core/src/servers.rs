//! How the person has ordered their servers, containers and storages: in groups, hidden, or turned off.

use crate::place::{Location, Source};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Servers {
    /// In the order in which they are shown. What is in none of them comes after them.
    pub groups: Vec<Group>,
    /// Where those come first that are in no group and were moved by hand
    pub order: Vec<Location>,
    /// Not shown, but one can still go there.
    pub hidden: Vec<Location>,
    /// Yonder never connects to these, and doesn't ask whether they are there.
    pub off: Vec<Location>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Group {
    pub name: String,
    pub servers: Vec<Location>,
}

/// Everything there is, in its groups
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Arranged {
    pub groups: Vec<(String, Vec<Source>)>,
    pub rest: Vec<Source>,
    /// Left out of the others
    pub hidden: Vec<Source>,
}

fn as_place(source: &Source) -> Location {
    Location::new(source.with_root(false), "/")
}

fn has(list: &[Location], source: &Source) -> bool {
    list.iter().any(|p| p.source.same_machine(source))
}

fn set(list: &mut Vec<Location>, source: &Source, on: bool) {
    list.retain(|p| !p.source.same_machine(source));
    if on {
        list.push(as_place(source));
    }
}

impl Servers {
    pub fn is_hidden(&self, source: &Source) -> bool {
        has(&self.hidden, source)
    }

    pub fn is_off(&self, source: &Source) -> bool {
        has(&self.off, source)
    }

    pub fn hide(&mut self, source: &Source, on: bool) {
        set(&mut self.hidden, source, on);
    }

    pub fn turn_off(&mut self, source: &Source, on: bool) {
        set(&mut self.off, source, on);
    }

    pub fn group_of(&self, source: &Source) -> Option<&str> {
        self.groups.iter().find(|g| has(&g.servers, source)).map(|g| g.name.as_str())
    }

    /// Puts all that there is where it belongs. Names of servers that are gone are passed over, but stay in the
    /// settings: a container may come back.
    pub fn arrange(&self, all: &[Source]) -> Arranged {
        let (hidden, mut left): (Vec<Source>, Vec<Source>) = all.iter().cloned().partition(|s| self.is_hidden(s));
        let mut take = |places: &[Location]| -> Vec<Source> {
            let find = |p: &Location| {
                let at = left.iter().position(|s| s.same_machine(&p.source))?;
                Some(left.remove(at))
            };
            places.iter().filter_map(find).collect()
        };
        let groups = self.groups.iter().map(|g| (g.name.clone(), take(&g.servers))).collect();
        let mut rest = take(&self.order);
        rest.append(&mut left);
        Arranged { groups, rest, hidden }
    }

    /// Moves something into a group, or out of all of them, in front of another one or to the end. `all` is what there
    /// is.
    pub fn put(&mut self, what: &Source, group: Option<&str>, before: Option<&Source>, all: &[Source]) {
        if before.is_some_and(|b| b.same_machine(what)) {
            return;
        }
        let rest = self.arrange(all).rest;
        self.groups.iter_mut().for_each(|g| g.servers.retain(|p| !p.source.same_machine(what)));
        let list = match group {
            Some(name) => {
                let at = self.groups.iter().position(|g| g.name == name).unwrap_or_else(|| {
                    self.groups.push(Group { name: name.into(), servers: Vec::new() });
                    self.groups.len() - 1
                });
                &mut self.groups[at].servers
            }
            None => {
                // From now on the order is the one that was seen.
                let gone =
                    self.order.iter().filter(|p| !has(&rest.iter().map(as_place).collect::<Vec<_>>(), &p.source));
                self.order = rest.iter().map(as_place).chain(gone.cloned()).collect();
                self.order.retain(|p| !p.source.same_machine(what));
                &mut self.order
            }
        };
        let at = before.and_then(|b| list.iter().position(|p| p.source.same_machine(b))).unwrap_or(list.len());
        list.insert(at, as_place(what));
    }

    /// False if there is a group of that name already, or if it has none.
    pub fn rename(&mut self, old: &str, new: &str) -> bool {
        let new = new.trim();
        if new.is_empty() || (old != new && self.groups.iter().any(|g| g.name == new)) {
            return false;
        }
        if let Some(group) = self.groups.iter_mut().find(|g| g.name == old) {
            group.name = new.into();
        }
        true
    }

    /// Only the group. What was in it stands among the others again.
    pub fn remove_group(&mut self, name: &str) {
        self.groups.retain(|g| g.name != name);
    }

    /// Moves a group up or down.
    pub fn shift_group(&mut self, name: &str, by: isize) {
        if let Some(at) = self.groups.iter().position(|g| g.name == name) {
            let to = at.saturating_add_signed(by).min(self.groups.len() - 1);
            let group = self.groups.remove(at);
            self.groups.insert(to, group);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(list: &[Source]) -> String {
        list.iter().map(Source::label).collect::<Vec<_>>().join(" ")
    }

    fn all() -> Vec<Source> {
        ["harbor", "garden", "attic", "cellar"].map(Source::ssh).into_iter().chain([Source::docker("db")]).collect()
    }

    #[test]
    fn groups_and_order() {
        let (all, mut servers) = (all(), Servers::default());
        assert_eq!(names(&servers.arrange(&all).rest), "harbor garden attic cellar db");
        servers.put(&Source::ssh("attic"), Some("Home"), None, &all);
        servers.put(&Source::docker("db"), Some("Home"), Some(&Source::ssh("attic")), &all);
        servers.put(&Source::ssh("cellar"), None, Some(&Source::ssh("harbor")), &all);
        let now = servers.arrange(&all);
        assert_eq!((now.groups[0].0.as_str(), names(&now.groups[0].1).as_str()), ("Home", "db attic"));
        assert_eq!(names(&now.rest), "cellar harbor garden");
        assert_eq!((servers.group_of(&all[4]), servers.group_of(&all[0])), (Some("Home"), None));
        // Something new comes last, and what is gone keeps its place for when it is back.
        let other: Vec<Source> = [Source::ssh("new")].into_iter().chain(all[..3].to_vec()).collect();
        let now = servers.arrange(&other);
        assert_eq!((names(&now.groups[0].1).as_str(), names(&now.rest).as_str()), ("attic", "harbor garden new"));
        servers.put(&Source::ssh("garden"), None, Some(&Source::ssh("harbor")), &other);
        assert_eq!(names(&servers.arrange(&all).rest), "garden harbor cellar");
        // In front of itself is where it is.
        let before = servers.clone();
        servers.put(&Source::ssh("garden"), None, Some(&Source::ssh("garden")), &all);
        assert_eq!(servers, before);
        servers.remove_group("Home");
        assert_eq!(names(&servers.arrange(&all).rest), "garden harbor cellar attic db");
    }

    #[test]
    fn names_of_groups() {
        let (all, mut servers) = (all(), Servers::default());
        servers.put(&all[0], Some("One"), None, &all);
        servers.put(&all[1], Some("Two"), None, &all);
        assert!(!servers.rename("One", "Two") && !servers.rename("One", "  "));
        assert!(servers.rename("One", " First ") && servers.rename("Two", "Two"));
        servers.shift_group("Two", -1);
        servers.shift_group("Two", -1);
        let order: Vec<String> = servers.arrange(&all).groups.into_iter().map(|g| g.0).collect();
        assert_eq!(order, ["Two", "First"]);
    }

    #[test]
    fn hidden_and_off() {
        let (all, mut servers) = (all(), Servers::default());
        servers.put(&all[1], Some("One"), None, &all);
        servers.hide(&all[1], true);
        servers.hide(&all[1].with_root(true), true);
        servers.turn_off(&all[0], true);
        let now = servers.arrange(&all);
        assert_eq!((names(&now.hidden), now.groups[0].1.len(), servers.hidden.len()), ("garden".into(), 0, 1));
        assert!(servers.is_off(&all[0].with_root(true)) && !servers.is_off(&all[1]));
        servers.hide(&all[1], false);
        assert_eq!(names(&servers.arrange(&all).groups[0].1), "garden", "it is back in its group");
        let text = serde_json::to_string(&servers).unwrap();
        assert!(text.contains(r#""off":["ssh://harbor/"]"#), "{text}");
        assert_eq!(serde_json::from_str::<Servers>(&text).unwrap(), servers);
    }
}

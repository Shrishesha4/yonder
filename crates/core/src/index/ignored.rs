//! What `.gitignore` leaves out, for files that are found through the index. The same as when the folders are read.

use ignore::Match;
use ignore::gitignore::{Gitignore, GitignoreBuilder};
use std::path::Path;
use std::sync::Arc;

pub const FILES: [&str; 2] = [".gitignore", ".ignore"];

/// The rules of one folder, and those of the folders above
pub struct Chain {
    own: Gitignore,
    up: Option<Arc<Chain>>,
}

pub type Rules = Option<Arc<Chain>>;

fn put(own: Gitignore, up: &Rules) -> Rules {
    if own.is_empty() { up.clone() } else { Some(Arc::new(Chain { own, up: up.clone() })) }
}

/// The rules that hold in a folder, before looking into the folder itself
pub fn above(dir: &Path) -> Rules {
    let mut rules = put(Gitignore::global().0, &None);
    let mut dirs: Vec<&Path> = dir.ancestors().skip(1).collect();
    dirs.reverse();
    for dir in dirs {
        rules = within(dir, &rules);
    }
    rules
}

/// The rules in a folder, with those from its own files
pub fn within(dir: &Path, up: &Rules) -> Rules {
    let mut own = GitignoreBuilder::new(dir);
    for name in FILES {
        // One that isn't there is no problem, and neither is a line that makes no sense.
        let _ = own.add(dir.join(name));
    }
    own.build().map_or_else(|_| up.clone(), |own| put(own, up))
}

pub fn leaves_out(rules: &Rules, path: &Path, dir: bool) -> bool {
    let mut at = rules;
    while let Some(chain) = at {
        match chain.own.matched(path, dir) {
            Match::None => at = &chain.up,
            Match::Ignore(_) => return true,
            Match::Whitelist(_) => return false,
        }
    }
    false
}

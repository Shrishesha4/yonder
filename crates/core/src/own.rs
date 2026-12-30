//! The person's own commands: a line for the shell, run on the selected files, where those files are.

use crate::place::{Location, Source};
use crate::script::Script;
use crate::ssh::{Hub, quote};
use std::io;
use std::path::{Path, PathBuf};

/// The line as a script. The files come after it, so nothing in their names can become part of it.
fn script(dir: &Path, files: &[PathBuf], line: &str, before: &str) -> String {
    let files: Vec<String> = files.iter().map(|f| quote(&f.to_string_lossy())).collect();
    let dir = quote(&dir.to_string_lossy());
    format!("{before}cd {dir} || exit 1; /bin/sh -c {} sh {}", quote(line), files.join(" "))
}

/// Starts the command in `dir`, and ends it when what this gives is dropped. `together` puts what it complains about
/// into what it writes.
pub fn run(hub: &Hub, dir: &Location, files: &[PathBuf], line: &str, together: bool) -> io::Result<Script> {
    let unable = |why: &str| io::Error::new(io::ErrorKind::Unsupported, why);
    // It could do anything, so where nothing may change it can't run at all.
    hub.locks.check(&dir.source)?;
    if !hub.has_shell(&dir.source) {
        return Err(unable(match &dir.source {
            Source::S3 { .. } => "Commands can't run in a storage",
            s if s.is_root() => "Your commands don't run as the administrator. End administrator mode first.",
            _ => "Your commands need a Unix shell, which this system doesn't have",
        }));
    }
    let mut before = String::new();
    if together {
        before += "exec 2>&1; ";
    }
    if dir.source == Source::LOCAL {
        before += &format!("PATH={}; export PATH; ", quote(&crate::programs::path().to_string_lossy()));
    }
    // Names that aren't text can't be told apart from others in a script.
    if files.iter().any(|f| f.to_str().is_none()) {
        return Err(unable("One of these names has characters that can't be passed on"));
    }
    let text = script(&dir.path, files, line, &before);
    if text.len() > crate::script::LONGEST - 1000 {
        return Err(unable("These are too many files for one command"));
    }
    hub.script(&dir.source, &text)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn files_are_never_part_of_the_line() {
        let dir = tempfile::tempdir().unwrap();
        let at = Location::local(dir.path().canonicalize().unwrap());
        let hub = Hub::new(Default::default(), Arc::new(|_| None));
        let files: Vec<PathBuf> =
            ["a b", "$(touch bad)", "'; touch bad; '", "-n"].iter().map(|n| at.path.join(n)).collect();
        let line = r#"pwd; for f in "$@"; do basename -- "$f"; done; echo done >&2"#;
        let wanted = format!("{}\na b\n$(touch bad)\n'; touch bad; '\n-n\ndone\n", at.path.display());
        assert_eq!(run(&hub, &at, &files, line, true).unwrap().text().unwrap(), wanted);
        assert!(!at.path.join("bad").exists());
        assert_eq!(run(&hub, &at, &files, "exit 7", false).unwrap().finish().unwrap().0, 7);
    }

    #[test]
    fn never_where_nothing_may_change() {
        let hub = Hub::new(Default::default(), Arc::new(|_| None));
        hub.locks.set([Source::ssh("harbor")]);
        let at = Location::new(Source::ssh("harbor"), "/srv");
        assert!(run(&hub, &at, &[], "true", false).err().unwrap().to_string().contains("read-only"));
        assert!(run(&hub, &Location::new(Source::s3("shed"), "/a"), &[], "true", false).is_err());
    }
}

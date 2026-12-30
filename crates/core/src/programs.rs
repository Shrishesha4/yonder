//! Finding the programs Yonder works with. An app that is started from the Finder or a menu isn't told about all the
//! folders a terminal knows.

use std::path::{Path, PathBuf};

fn usual_folders() -> Vec<PathBuf> {
    let home = crate::config::home();
    let mut dirs: Vec<PathBuf> =
        std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect()).unwrap_or_default();
    if cfg!(unix) {
        dirs.extend(["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin", "/bin"].map(PathBuf::from));
        dirs.extend([".local/bin", ".cargo/bin", ".docker/bin", ".orbstack/bin", ".rd/bin"].map(|d| home.join(d)));
        dirs.push("/Applications/Docker.app/Contents/Resources/bin".into());
    }
    dirs
}

/// The folders to look for programs in, for a command that the person wrote
pub fn path() -> std::ffi::OsString {
    let mut seen = std::collections::HashSet::new();
    let dirs = usual_folders().into_iter().filter(|d| seen.insert(d.clone()));
    std::env::join_paths(dirs).unwrap_or_else(|_| std::env::var_os("PATH").unwrap_or_default())
}

pub fn find(name: &str) -> Option<PathBuf> {
    let name = if cfg!(windows) { format!("{name}.exe") } else { name.to_string() };
    // Only whole paths: a program from whatever folder happens to be open must never be run.
    usual_folders().into_iter().filter(|d| d.is_absolute()).map(|d| d.join(&name)).find(|p| is_program(p))
}

fn is_program(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    path.is_file()
}

/// Git, but not the stand-in on a new Mac, which only opens a window that offers to install it.
pub fn git() -> Option<PathBuf> {
    let found = find("git")?;
    if !cfg!(target_os = "macos") || found != Path::new("/usr/bin/git") {
        return Some(found);
    }
    ["/Library/Developer/CommandLineTools/usr/bin/git", "/Applications/Xcode.app/Contents/Developer/usr/bin/git"]
        .map(PathBuf::from)
        .into_iter()
        .find(|p| is_program(p))
}

/// Docker, or Podman, which understands the same.
pub fn docker() -> Option<PathBuf> {
    find("docker").or_else(|| find("podman"))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn finds_programs_by_whole_paths() {
        let sh = find("sh").unwrap();
        assert!(sh.is_absolute() && is_program(&sh));
        assert!(find("surely-no-such-program").is_none());
        assert!(!is_program(Path::new("/etc")) && !is_program(Path::new("/etc/passwd")));
    }
}

//! Asking GitHub whether there is a new version. Only done if the person switched it on, or asks now.

use serde::Deserialize;
use std::io;

const RELEASES: &str = "https://api.github.com/repos/Shrishesha4/yonder/releases?per_page=20";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Release {
    pub version: String,
    pub page: String,
}

#[derive(Deserialize)]
struct Answer {
    tag_name: String,
    html_url: String,
    #[serde(default)]
    draft: bool,
}

/// The newest version, if it is newer than `mine`.
pub fn look(mine: &str) -> io::Result<Option<Release>> {
    let data = crate::theme::fetch(RELEASES, 4 << 20)?;
    newer(&data, mine)
}

fn newer(data: &[u8], mine: &str) -> io::Result<Option<Release>> {
    let version = |text: &str| semver::Version::parse(text.trim_start_matches('v')).ok();
    let mine = version(mine).ok_or(io::ErrorKind::InvalidInput)?;
    let all: Vec<Answer> = serde_json::from_slice(data)?;
    let best = all
        .into_iter()
        .filter(|r| !r.draft && r.html_url.starts_with("https://github.com/Shrishesha4/yonder/"))
        .filter_map(|r| Some((version(&r.tag_name)?, r.html_url)))
        // Whoever has a finished version isn't sent to one that is still being tried out.
        .filter(|(v, _)| *v > mine && (v.pre.is_empty() || !mine.pre.is_empty()))
        .max_by(|a, b| a.0.cmp(&b.0));
    Ok(best.map(|(v, page)| Release { version: v.to_string(), page }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_newer_ones() {
        let page = "https://github.com/Shrishesha4/yonder/releases/tag/x";
        let one =
            |tag: &str, draft: bool| format!("{{\"tag_name\":\"{tag}\",\"html_url\":\"{page}\",\"draft\":{draft}}}");
        let list = |tags: &[&str]| format!("[{}]", tags.iter().map(|t| one(t, false)).collect::<Vec<_>>().join(","));
        let best = |tags: &[&str], mine: &str| newer(list(tags).as_bytes(), mine).unwrap().map(|r| r.version);
        assert_eq!(
            best(&["v0.2.0-alpha.1", "v0.10.0-alpha.1", "junk"], "0.2.0-alpha.1").as_deref(),
            Some("0.10.0-alpha.1")
        );
        assert_eq!(best(&["v0.2.0-alpha.1"], "0.2.0-alpha.1"), None);
        assert_eq!(best(&["v0.3.0-beta.1"], "0.2.0"), None);
        assert_eq!(newer(format!("[{}]", one("v9.0.0", true)).as_bytes(), "0.1.0").unwrap(), None);
        let elsewhere = "[{\"tag_name\":\"v9.0.0\",\"html_url\":\"https://example.com\"}]";
        assert_eq!(newer(elsewhere.as_bytes(), "0.1.0").unwrap(), None);
        assert!(newer(b"{\"message\":\"rate limit\"}", "0.1.0").is_err());
    }
}

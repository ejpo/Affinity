//! Update check: asks GitHub for this project's latest release.
//!
//! Only the version is read here. Downloading and running the installer is
//! the helper's `update` command, which runs elevated from Program Files and
//! fetches the installer itself (`sys::download::installer`), so no file a
//! standard program could change is ever trusted.

use affinity_helper::download::{REPO, Version, get, parse_version};

/// The newest release, as far as Affinity needs it.
#[derive(Clone, Debug)]
pub struct Release {
    pub tag: String,
    pub version: Version,
}

impl Release {
    /// The release's page, built from the tag rather than taken from the
    /// response.
    pub fn page(&self) -> String {
        format!("https://github.com/{REPO}/releases/tag/{}", self.tag)
    }
}

/// Ask GitHub for the latest release. Sends a plain request with a generic
/// user agent and nothing about the user or the PC.
pub fn latest() -> Result<Release, String> {
    let url = format!("https://api.github.com/repos/{REPO}/releases/latest");
    let body = get(&url, "application/vnd.github+json", 1 << 20)?;
    let json: serde_json::Value = serde_json::from_slice(&body).map_err(|e| format!("GitHub's answer didn't parse: {e}"))?;
    let tag = json["tag_name"].as_str().ok_or("GitHub's answer has no tag")?.to_string();
    let version = parse_version(&tag).ok_or_else(|| format!("the latest release's tag ({tag}) isn't a version"))?;
    Ok(Release { tag, version })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Talks to GitHub, so not run by default:
    /// `cargo test --release -p affinity_tool live_check -- --ignored`.
    #[test]
    #[ignore]
    fn live_check_passes_the_pins() {
        assert!(latest().unwrap().version >= (0, 2, 0));
    }
}

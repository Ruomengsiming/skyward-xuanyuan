//! SukiSU-Nova's releases: where the newest build's version is read of,
//! to say whether the recovery's pre-baked image is behind it. The image
//! is a device's own init boot patched with the build, so a newer release
//! means the image must be baked again, not downloaded as it is.

use anyhow::{bail, Context, Result};
use serde::Deserialize;

/// GitHub's API, where the latest release is read of.
pub const RELEASES: &str = "https://api.github.com/repos/SukiSU-Nova/SukiSU-Nova/releases/latest";

/// The version of GitHub's API the answer is read as.
const API_VERSION: &str = "2022-11-28";

/// What the latest SukiSU-Nova release says of the newest version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Newest {
    /// Its version, such as v3.0.1.
    pub version: String,
    /// Where it is released.
    pub url: String,
    /// It is newer than the build the recovery's image was baked with.
    pub newer: bool,
}

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    html_url: Option<String>,
}

/// The newest release `answer` tells of, as newer than the build of
/// version `running` the recovery's image was baked with.
pub fn newest(answer: &str, running: &str) -> Result<Newest> {
    let release: Release =
        serde_json::from_str(answer).context("read SukiSU-Nova's latest release")?;
    Ok(Newest {
        newer: newer_than(&release.tag_name, running),
        version: release.tag_name,
        url: release.html_url.unwrap_or_default(),
    })
}

/// Whether the version `candidate` is newer than `current`, compared as
/// dotted numbers: a missing part is 0, and a part that is not a number
/// is read as 0, so a build that breaks the numbering is never ahead of
/// the release it is read against.
fn newer_than(candidate: &str, current: &str) -> bool {
    let cand = nums(candidate);
    let cur = nums(current);
    for i in 0..cand.len().max(cur.len()) {
        let a = cand.get(i).copied().unwrap_or(0);
        let b = cur.get(i).copied().unwrap_or(0);
        if a != b {
            return a > b;
        }
    }
    false
}

/// The dotted numbers of a version, an optional leading `v` dropped.
fn nums(version: &str) -> Vec<u64> {
    version
        .trim()
        .trim_start_matches('v')
        .split('.')
        .map(|part| part.trim().parse().unwrap_or(0))
        .collect()
}

/// Ask SukiSU-Nova's latest release, as newer than the build of version
/// `running` the recovery's image was baked with. A build made with
/// `SKYWARD_GITHUB_TOKEN` set asks authorized, as the recovery's own
/// update check does, so it is not turned away for asking too much from
/// one address.
pub fn ask(agent: &ureq::Agent, running: &str) -> Result<Newest> {
    let mut request = agent
        .get(RELEASES)
        .header("Accept", "application/vnd.github+json")
        .header("X-GitHub-Api-Version", API_VERSION)
        .header("User-Agent", format!("Skyward/{running}"));
    if let Some(authorized) = crate::github::authorization(crate::github::TOKEN) {
        request = request.header("Authorization", authorized);
    }
    let mut response = request
        .call()
        .with_context(|| format!("ask {RELEASES}"))?;
    let status = response.status();
    let body = response
        .body_mut()
        .read_to_string()
        .with_context(|| format!("read the answer of {RELEASES}"))?;
    if !status.is_success() {
        bail!("SukiSU-Nova's latest release answered {status}");
    }
    newest(&body, running)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ANSWERED: &str =
        r#"{"tag_name":"v3.0.1","html_url":"https://github.com/SukiSU-Nova/SukiSU-Nova/releases/tag/v3.0.1"}"#;

    #[test]
    fn the_latest_release_is_newer_than_the_image_build() {
        let n = newest(ANSWERED, "v3.0.0").unwrap();
        assert_eq!(n.version, "v3.0.1");
        assert!(n.newer, "a newer release is ahead of the image's build");
        assert!(!newest(ANSWERED, "v3.0.1").unwrap().newer);
        assert!(!newest(ANSWERED, "v3.0.2").unwrap().newer);
        assert!(newest("{}", "v3.0.0").is_err());
    }
}

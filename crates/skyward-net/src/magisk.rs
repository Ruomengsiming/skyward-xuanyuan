//! Magisk's own update channel: the files repository it checks for a
//! newer build, as the Magisk app reads it.

use anyhow::{bail, Context, Result};
use serde::Deserialize;

/// Where Magisk publishes the newest build of each channel.
pub const STABLE: &str = "https://raw.githubusercontent.com/topjohnwu/magisk-files/master/stable.json";
pub const BETA: &str = "https://raw.githubusercontent.com/topjohnwu/magisk-files/master/beta.json";

/// The version of GitHub's API the answer is read as, for any redirect
/// the raw content address takes.
const API_VERSION: &str = "2022-11-28";

/// What one of Magisk's channel files says of the newest build.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Newest {
    /// Its version name, such as 28.1 or a canary commit.
    pub version: String,
    /// Its version code, which numbers builds across channels.
    pub version_code: i64,
    /// Where the Magisk app downloads the build from.
    pub url: String,
    /// What the release notes say, where the file carries them.
    pub note: Option<String>,
    /// It is newer than the build installed, by version code.
    pub newer: bool,
}

#[derive(Deserialize)]
struct Channel {
    magisk: MagiskBuild,
}

#[derive(Deserialize)]
struct MagiskBuild {
    version: String,
    /// Magisk writes the code as a string in its channel file.
    #[serde(rename = "versionCode")]
    version_code: String,
    link: String,
    note: Option<String>,
}

/// The newest build `answer`, one of the channel files, tells of, as newer
/// than the installed build of version code `running` where it is.
pub fn newest(answer: &str, running: i64) -> Result<Newest> {
    let channel: Channel = serde_json::from_str(answer).context("read Magisk's channel file")?;
    let version_code: i64 = channel
        .magisk
        .version_code
        .trim()
        .parse()
        .with_context(|| format!("Magisk's channel names version code {:?}", channel.magisk.version_code))?;
    Ok(Newest {
        newer: version_code > running,
        version: channel.magisk.version,
        version_code,
        url: channel.magisk.link,
        note: channel.magisk.note,
    })
}

/// Ask Magisk's channel for the newest stable build, as newer than the
/// installed build of version code `running`.
pub fn ask(agent: &ureq::Agent, running: i64) -> Result<Newest> {
    ask_channel(agent, STABLE, running)
}

/// Ask the channel file at `url` for the newest build, as newer than the
/// installed build of version code `running`.
pub fn ask_channel(agent: &ureq::Agent, url: &str, running: i64) -> Result<Newest> {
    let mut response = agent
        .get(url)
        .header("Accept", "application/json")
        .header("X-GitHub-Api-Version", API_VERSION)
        .header("User-Agent", format!("Skyward/{running}"))
        .call()
        .with_context(|| format!("ask {url}"))?;
    let status = response.status();
    let body = response.body_mut().read_to_string().with_context(|| format!("read the answer of {url}"))?;
    if !status.is_success() {
        bail!("Magisk's channel answered {status}");
    }
    newest(&body, running)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ANSWERED: &str = r#"{"magisk":{"version":"30.6","versionCode":"30600","link":"https://github.com/topjohnwu/Magisk/releases/download/v30.6/Magisk-v30.6.apk","note":"n"},"stub":{"versionCode":"0","link":""}}"#;

    #[test]
    fn the_channel_file_gives_the_newest_build() {
        let n = newest(ANSWERED, 31100).unwrap();
        assert_eq!(n.version, "30.6");
        assert_eq!(n.version_code, 30600);
        assert!(!n.newer, "an alpha with a higher code is ahead of this stable");
        assert!(newest(ANSWERED, 28000).unwrap().newer);
        assert!(newest("{}", 1).is_err());
    }
}

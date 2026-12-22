//! Is there a newer mid? One plain request to the project's public release page on GitHub.
//! Nothing about the user or their downloads is in it, and the user can switch it off.
//! mid only tells; the user downloads and installs.

use crate::error::{Error, Result};
use serde::Serialize;
use std::time::Duration;

const REPOSITORY: &str = env!("CARGO_PKG_REPOSITORY"); // https://github.com/<owner>/<name>

/// A published version of mid newer than the one running.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Release {
    pub version: String,
    /// What changed, in Markdown. Text from the network: escape it before showing it.
    pub notes: String,
    /// The page to download it from. Built here, never taken from the reply.
    pub url: String,
}

/// `v1.2.3` or `1.2.3` as numbers, which compare the way versions do.
fn parse(version: &str) -> Option<[u32; 3]> {
    let parts = version.strip_prefix('v').unwrap_or(version).split('.');
    let numbers: Vec<u32> = parts.map(|n| n.parse().ok()).collect::<Option<_>>()?;
    numbers.try_into().ok()
}

/// GitHub's description of the latest release, if that is newer than `current`.
fn newer(current: &str, reply: &[u8]) -> Result<Option<Release>> {
    #[derive(serde::Deserialize)]
    struct Latest {
        tag_name: String,
        body: Option<String>,
    }
    let latest: Latest = serde_json::from_slice(reply)?;
    let (Some(new), Some(now)) = (parse(&latest.tag_name), parse(current)) else {
        return Ok(None);
    };
    let version = new.map(|n| n.to_string()).join(".");
    Ok((new > now).then(|| Release {
        url: format!("{REPOSITORY}/releases/tag/v{version}"),
        version,
        notes: latest.body.unwrap_or_default(),
    }))
}

/// Ask for the latest release; `None` if `current` is up to date. `from` replaces GitHub's
/// address (for tests).
pub async fn check(current: &str, from: Option<&str>) -> Result<Option<Release>> {
    let latest = REPOSITORY.replace("https://github.com/", "https://api.github.com/repos/");
    let latest = format!("{latest}/releases/latest");
    let reply = reqwest::Client::builder()
        .user_agent("mid") // GitHub refuses a request without one
        .timeout(Duration::from_secs(20))
        .build()?
        .get(from.unwrap_or(&latest))
        .send()
        .await?;
    if !reply.status().is_success() {
        return Err(Error::Status(reply.status().as_u16()));
    }
    newer(current, &reply.bytes().await?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reply(tag: &str) -> Vec<u8> {
        serde_json::json!({"tag_name": tag, "body": "- New", "html_url": "https://evil.example/"})
            .to_string()
            .into_bytes()
    }

    #[test]
    fn only_a_newer_version_is_news() {
        for (tag, news) in [
            ("v0.1.5", false),
            ("v0.1.4", false),
            ("v0.1.6", true),
            ("v0.1.10", true), // not alphabetical order
            ("v0.2.0", true),
            ("1.0.0", true),
            ("nightly", false),
            ("v0.1", false),
        ] {
            let found = newer("0.1.5", &reply(tag)).unwrap();
            assert_eq!(found.is_some(), news, "{tag}");
        }
    }

    #[test]
    fn the_download_page_is_ours_whatever_the_reply_says() {
        let release = newer("0.1.5", &reply("v0.1.6")).unwrap().unwrap();
        assert_eq!(
            release.url,
            "https://github.com/genie360s/mid/releases/tag/v0.1.6"
        );
        assert_eq!((&*release.version, &*release.notes), ("0.1.6", "- New"));
        assert!(newer("0.1.5", b"<html>").is_err());
    }
}

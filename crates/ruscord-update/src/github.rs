//! The release page: which versions there are, and where their files are.
//!
//! Only version numbers are taken from GitHub's answer. All addresses are
//! made here, so that the answer cannot send us elsewhere.

use serde::Deserialize;

use crate::error::Error;
use crate::manifest::Channel;
use crate::version::Version;

/// Has the source too, whose tags (`batch-12`) are no versions.
pub const RELEASES: &str = "kneco6/ruscord";

#[derive(Debug, Clone, PartialEq)]
pub struct Repo(String);

impl Repo {
    /// `owner/name`.
    pub fn new(name: &str) -> Option<Repo> {
        let plain = |s: &str| !s.is_empty() && s != "." && s != ".." && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'));
        let (owner, repo) = name.split_once('/')?;
        (plain(owner) && plain(repo)).then(|| Repo(name.into()))
    }

    /// The last 100 releases of both channels, all that one answer can hold.
    pub(crate) fn list(&self) -> String {
        format!("https://api.github.com/repos/{}/releases?per_page=100", self.0)
    }

    pub(crate) fn file(&self, channel: Channel, version: Version, name: &str) -> String {
        format!("https://github.com/{}/releases/download/{}/{name}", self.0, tag(channel, version))
    }

    /// What's new.
    pub fn page(&self, channel: Channel, version: Version) -> String {
        format!("https://github.com/{}/releases/tag/{}", self.0, tag(channel, version))
    }
}

impl Default for Repo {
    fn default() -> Repo {
        Repo(RELEASES.into())
    }
}

/// `v1.2.3`, or `plugins-v1.2.3`.
pub fn tag(channel: Channel, version: Version) -> String {
    match channel {
        Channel::Ruscord => format!("v{version}"),
        Channel::Plugins => format!("plugins-v{version}"),
    }
}

/// All versions of `channel` in GitHub's list of releases.
pub fn versions(list: &[u8], channel: Channel) -> Result<Vec<Version>, Error> {
    #[derive(Deserialize)]
    struct Release {
        tag_name: String,
        #[serde(default)]
        draft: bool,
        #[serde(default)]
        prerelease: bool,
    }
    let releases: Vec<Release> = serde_json::from_slice(list).map_err(|e| Error::Connection(format!("list of releases: {e}")))?;
    let version = |r: &Release| {
        let v = r.tag_name.strip_prefix(match channel {
            Channel::Ruscord => "v",
            Channel::Plugins => "plugins-v",
        })?;
        v.parse().ok().filter(|_| !r.draft && !r.prerelease)
    };
    Ok(releases.iter().filter_map(version).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn newest(list: &[u8], channel: Channel) -> Result<Option<Version>, Error> {
        Ok(versions(list, channel)?.into_iter().max())
    }

    #[test]
    fn a_repo_is_an_owner_and_a_name() {
        assert_eq!(Repo::new(RELEASES), Some(Repo::default()));
        for bad in ["", "a", "a/", "/b", "a/b/c", "a/..", "../b", "a/.", "a b/c", "a/b?x", "a/b#x", "a/b%2f", r"a\b/c"] {
            assert_eq!(Repo::new(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn the_highest_version_of_the_channel_counts() {
        let list = br#"[
            {"tag_name": "plugins-v9.0.0", "body": "x"}, {"tag_name": "v1.2.0"}, {"tag_name": "v1.10.0", "assets": [{}]},
            {"tag_name": "v1.9.0"}, {"tag_name": "v3.0.0", "draft": true}, {"tag_name": "v2.0.0", "prerelease": true},
            {"tag_name": "v99"}, {"tag_name": "nightly"}, {"tag_name": "v7.0.0-rc1"}, {"tag_name": "xv8.0.0"}
        ]"#;
        assert_eq!(newest(list, Channel::Ruscord), Ok(Some(Version(1, 10, 0))));
        assert_eq!(newest(list, Channel::Plugins), Ok(Some(Version(9, 0, 0))));
        assert_eq!(newest(b"[]", Channel::Plugins), Ok(None));
        for bad in [&b"{}"[..], b"<html>", b"", b"[1]"] {
            assert!(matches!(newest(bad, Channel::Ruscord), Err(Error::Connection(_))));
        }
    }

    /// The source is in the same repo, and has tags of its own.
    #[test]
    fn tags_of_the_source_are_no_versions() {
        assert_eq!(RELEASES, "kneco6/ruscord");
        assert_eq!(Repo::default().list(), "https://api.github.com/repos/kneco6/ruscord/releases?per_page=100", "releases, not tags");
        for tag in ["batch-12", "batch-1.2.3", "batch-v1.2.3", "plugins-next", "plugins-next-v1.2.3", "plugins-1.2.3", "main", "1.2.3", "V1.2.3", "v1.2", "v1.2.3.4", "vbatch-12", "v 1.2.3"] {
            let list = serde_json::json!([{ "tag_name": tag }]).to_string();
            for c in [Channel::Ruscord, Channel::Plugins] {
                assert_eq!(newest(list.as_bytes(), c), Ok(None), "{tag:?}");
            }
        }
    }

    #[test]
    fn tags_and_addresses_agree() {
        for c in [Channel::Ruscord, Channel::Plugins] {
            let v = Version(1, 2, 3);
            let list = format!(r#"[{{"tag_name": "{}"}}]"#, tag(c, v));
            assert_eq!(newest(list.as_bytes(), c), Ok(Some(v)));
        }
        assert_eq!(Repo::default().file(Channel::Plugins, Version(1, 2, 3), "a.dll"), format!("https://github.com/{RELEASES}/releases/download/plugins-v1.2.3/a.dll"));
    }
}

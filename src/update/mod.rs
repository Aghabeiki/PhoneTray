//! What Phone Tray knows about newer releases: versions, GitHub's answer, the
//! remembered state, and the checks a download must pass. No UI and no
//! processes of its own: the coordinator runs the tools.

pub mod install;
pub mod run;
pub mod sha256;
pub mod verify;

use crate::storage::{read_bounded, write_private_atomic};
use serde::{Deserialize, Serialize};
use std::path::Path;

pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const API_URL: &str = "https://api.github.com/repos/Aghabeiki/PhoneTray/releases/latest";
/// Every page shown and file downloaded is under these, and nowhere else.
const PAGE_PREFIX: &str = "https://github.com/Aghabeiki/PhoneTray/releases/tag/";
const DOWNLOAD_PREFIX: &str = "https://github.com/Aghabeiki/PhoneTray/releases/download/";

pub const MAX_API_BYTES: usize = 256 * 1024;
pub const MAX_CHECKSUM_BYTES: usize = 4 * 1024;
pub const MAX_ARCHIVE_BYTES: usize = 64 * 1024 * 1024;
const MAX_STATE_BYTES: usize = 8 * 1024;
const STATE_FILE: &str = "update-state.json";

/// A released `major.minor.patch`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version(pub u64, pub u64, pub u64);

impl Version {
    /// Strictly three numbers, with an optional leading `v`: anything else,
    /// a pre-release too, is `None`.
    pub fn parse(text: &str) -> Option<Self> {
        let mut parts = text.strip_prefix('v').unwrap_or(text).split('.');
        let mut number = || {
            let part = parts.next()?;
            let digits = !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
            digits.then(|| part.parse::<u64>().ok()).flatten()
        };
        let version = Self(number()?, number()?, number()?);
        parts.next().is_none().then_some(version)
    }

    pub fn current() -> Self {
        Self::parse(CURRENT_VERSION).expect("the package version is major.minor.patch")
    }
}

impl std::fmt::Display for Version {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}.{}", self.0, self.1, self.2)
    }
}

/// The name of a release's folder, and of its archive without `.tar.gz`.
pub fn release_name(version: Version) -> String {
    format!("PhoneTray-{version}-x86_64-linux")
}

pub fn archive_name(version: Version) -> String {
    format!("{}.tar.gz", release_name(version))
}

/// The two files an install needs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Assets {
    pub archive_url: String,
    pub checksum_url: String,
}

/// A published release whose addresses passed the checks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    pub version: Version,
    pub page_url: String,
    /// `None` without a Linux x86_64 archive and its checksum.
    pub assets: Option<Assets>,
}

/// A URL segment with nothing that could change where the address leads.
fn is_segment(text: &str) -> bool {
    !text.is_empty()
        && text != "."
        && text != ".."
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._+-".contains(&b))
}

fn is_page_url(url: &str) -> bool {
    url.len() <= 512 && url.strip_prefix(PAGE_PREFIX).is_some_and(is_segment)
}

/// `.../releases/download/<tag>/<name>`, for exactly this file name.
fn is_download_url(url: &str, name: &str) -> bool {
    url.len() <= 512
        && url
            .strip_prefix(DOWNLOAD_PREFIX)
            .and_then(|rest| rest.split_once('/'))
            .is_some_and(|(tag, file)| is_segment(tag) && file == name)
}

#[derive(Deserialize)]
struct ApiRelease {
    tag_name: String,
    html_url: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    assets: Vec<ApiAsset>,
}

#[derive(Deserialize)]
struct ApiAsset {
    name: String,
    browser_download_url: String,
}

/// GitHub's "latest release" answer. `Ok(None)` for a draft or pre-release.
pub fn parse_release(json: &[u8]) -> Result<Option<Release>, String> {
    if json.len() > MAX_API_BYTES {
        return Err("GitHub's answer is too large".into());
    }
    let api: ApiRelease =
        serde_json::from_slice(json).map_err(|_| "GitHub's answer could not be read")?;
    if api.draft || api.prerelease {
        return Ok(None);
    }
    let version =
        Version::parse(&api.tag_name).ok_or("The latest release has no version number")?;
    if !is_page_url(&api.html_url) {
        return Err("The release page is not on Phone Tray's GitHub".into());
    }
    let url_of = |name: String| {
        api.assets
            .iter()
            .find(|asset| asset.name == name)
            .map(|asset| asset.browser_download_url.clone())
            .filter(|url| is_download_url(url, &name))
    };
    let archive = archive_name(version);
    let assets = url_of(format!("{archive}.sha256"))
        .zip(url_of(archive))
        .map(|(checksum_url, archive_url)| Assets {
            archive_url,
            checksum_url,
        });
    Ok(Some(Release {
        version,
        page_url: api.html_url,
        assets,
    }))
}

/// The release last found, so it is still shown after a restart.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredRelease {
    version: String,
    page_url: String,
    assets: Option<Assets>,
}

impl From<&Release> for StoredRelease {
    fn from(release: &Release) -> Self {
        Self {
            version: release.version.to_string(),
            page_url: release.page_url.clone(),
            assets: release.assets.clone(),
        }
    }
}

impl StoredRelease {
    /// The file is checked like GitHub's answer: it decides what is downloaded.
    fn release(&self) -> Option<Release> {
        let version = Version::parse(&self.version)?;
        let archive = archive_name(version);
        let assets_ok = self.assets.as_ref().is_none_or(|a| {
            is_download_url(&a.archive_url, &archive)
                && is_download_url(&a.checksum_url, &format!("{archive}.sha256"))
        });
        (is_page_url(&self.page_url) && assets_ok).then(|| Release {
            version,
            page_url: self.page_url.clone(),
            assets: self.assets.clone(),
        })
    }
}

/// `<cache_dir>/update-state.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    /// When GitHub last answered, in ms since 1970.
    pub last_checked_ms: u64,
    pub notified_version: Option<String>,
    pub dismissed_version: Option<String>,
    latest: Option<StoredRelease>,
}

impl State {
    /// A missing, broken or oversized file is an empty state.
    pub fn load(cache_dir: &Path) -> Self {
        read_bounded(&cache_dir.join(STATE_FILE), MAX_STATE_BYTES)
            .ok()
            .flatten()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    /// Best effort: a state that cannot be saved costs a repeated check.
    pub fn save(&self, cache_dir: &Path) {
        if let Ok(bytes) = serde_json::to_vec(self) {
            let _ = write_private_atomic(&cache_dir.join(STATE_FILE), &bytes);
        }
    }

    pub fn latest(&self) -> Option<Release> {
        self.latest.as_ref()?.release()
    }

    pub fn set_latest(&mut self, release: Option<&Release>) {
        self.latest = release.map(StoredRelease::from);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_scratch::Scratch;

    #[test]
    fn versions_are_three_numbers_with_an_optional_v() {
        assert_eq!(Version::parse("1.2.3"), Some(Version(1, 2, 3)));
        assert_eq!(Version::parse("v10.0.11"), Some(Version(10, 0, 11)));
        for bad in [
            "",
            "v",
            "1",
            "1.2",
            "1.2.3.4",
            "1.2.3-rc1",
            "1.2.3+1",
            "1..3",
            "a.b.c",
            " 1.2.3",
            "1.2.3 ",
            "+1.2.3",
            "vv1.2.3",
            "1.2.99999999999999999999",
        ] {
            assert_eq!(Version::parse(bad), None, "{bad:?}");
        }
        let current = Version(1, 2, 3);
        for newer in [Version(1, 2, 4), Version(1, 10, 0), Version(2, 0, 0)] {
            assert!(newer > current);
        }
        for not_newer in [Version(1, 2, 3), Version(1, 2, 2), Version(0, 99, 99)] {
            assert!(not_newer <= current);
        }
        assert_eq!(Version::current().to_string(), CURRENT_VERSION);
    }

    const PAGE: &str = "https://github.com/Aghabeiki/PhoneTray/releases/tag/v1.1.0";
    const ARCHIVE: &str = "PhoneTray-1.1.0-x86_64-linux.tar.gz";

    fn url(name: &str) -> String {
        format!("{DOWNLOAD_PREFIX}v1.1.0/{name}")
    }

    fn answer(page: &str, assets: &[(&str, String)], extra: &str) -> Vec<u8> {
        let assets: Vec<String> = assets
            .iter()
            .map(|(name, url)| {
                format!(
                    r#"{{"name":{},"browser_download_url":{}}}"#,
                    serde_json::to_string(name).unwrap(),
                    serde_json::to_string(url).unwrap()
                )
            })
            .collect();
        format!(
            r#"{{"tag_name":"v1.1.0","html_url":{},{extra}"assets":[{}]}}"#,
            serde_json::to_string(page).unwrap(),
            assets.join(",")
        )
        .into_bytes()
    }

    fn both() -> Vec<(&'static str, String)> {
        vec![
            (ARCHIVE, url(ARCHIVE)),
            (
                "PhoneTray-1.1.0-x86_64-linux.tar.gz.sha256",
                url(&format!("{ARCHIVE}.sha256")),
            ),
        ]
    }

    #[test]
    fn a_release_with_both_files_can_be_installed() {
        let release = parse_release(&answer(PAGE, &both(), "")).unwrap().unwrap();
        assert_eq!(release.version, Version(1, 1, 0));
        assert_eq!(release.page_url, PAGE);
        assert_eq!(release.assets.unwrap().archive_url, url(ARCHIVE));
    }

    #[test]
    fn drafts_and_pre_releases_are_ignored() {
        for extra in [r#""draft":true,"#, r#""prerelease":true,"#] {
            assert_eq!(parse_release(&answer(PAGE, &both(), extra)), Ok(None));
        }
    }

    #[test]
    fn a_release_without_its_files_only_has_a_page() {
        let mut one = both();
        one.pop();
        let wrong_arch = vec![("PhoneTray-1.1.0-aarch64-linux.tar.gz", url("x"))];
        for assets in [vec![], one, wrong_arch] {
            let release = parse_release(&answer(PAGE, &assets, "")).unwrap().unwrap();
            assert_eq!(release.assets, None);
        }
    }

    #[test]
    fn download_addresses_elsewhere_are_not_used() {
        for bad in [
            format!("http://github.com/Aghabeiki/PhoneTray/releases/download/v1.1.0/{ARCHIVE}"),
            format!("https://github.com/Evil/PhoneTray/releases/download/v1.1.0/{ARCHIVE}"),
            format!("https://github.com.evil.example/Aghabeiki/PhoneTray/releases/download/v1/{ARCHIVE}"),
            format!("{DOWNLOAD_PREFIX}../../../../Evil/x/releases/download/v1/{ARCHIVE}"),
            format!("{DOWNLOAD_PREFIX}../{ARCHIVE}"),
            format!("{DOWNLOAD_PREFIX}v1.1.0/{ARCHIVE}?x=1"),
            format!("{DOWNLOAD_PREFIX}v1.1.0 /{ARCHIVE}"),
            format!("{DOWNLOAD_PREFIX}v1.1.0\n/{ARCHIVE}"),
            url("other.tar.gz"),
        ] {
            let mut assets = both();
            assets[0].1 = bad.clone();
            let release = parse_release(&answer(PAGE, &assets, ""))
                .unwrap()
                .unwrap();
            assert_eq!(release.assets, None, "{bad:?}");
        }
    }

    #[test]
    fn a_page_elsewhere_or_a_huge_or_broken_answer_is_refused() {
        for bad in [
            "https://evil.example/releases/tag/v1.1.0",
            "http://github.com/Aghabeiki/PhoneTray/releases/tag/v1.1.0",
            "https://github.com/Aghabeiki/PhoneTray/releases/tag/v1.1.0 --x",
            "https://github.com/Aghabeiki/PhoneTray/releases/tag/..",
            "https://github.com/Aghabeiki/PhoneTray/releases/tag/",
        ] {
            assert!(parse_release(&answer(bad, &both(), "")).is_err(), "{bad}");
        }
        let mut huge = answer(PAGE, &both(), "");
        huge.resize(MAX_API_BYTES + 1, b' ');
        assert!(parse_release(&huge).is_err());
        assert!(parse_release(b"<html>").is_err());
    }

    #[test]
    fn state_survives_a_restart_and_a_broken_file_is_empty() {
        let dir = Scratch::new("update-state");
        assert_eq!(State::load(&dir), State::default());
        let release = parse_release(&answer(PAGE, &both(), "")).unwrap().unwrap();
        let mut state = State {
            last_checked_ms: 5,
            dismissed_version: Some("1.1.0".into()),
            ..State::default()
        };
        state.set_latest(Some(&release));
        state.save(&dir);
        assert_eq!(State::load(&dir), state);
        assert_eq!(State::load(&dir).latest(), Some(release));

        // A changed address in the file is not followed.
        let path = dir.join(STATE_FILE);
        let text = std::fs::read_to_string(&path).unwrap();
        std::fs::write(&path, text.replace("Aghabeiki", "Evil")).unwrap();
        assert_eq!(State::load(&dir).latest(), None);

        std::fs::write(&path, "{broken").unwrap();
        assert_eq!(State::load(&dir), State::default());
        std::fs::write(&path, vec![b' '; MAX_STATE_BYTES + 1]).unwrap();
        assert_eq!(State::load(&dir), State::default());
    }
}

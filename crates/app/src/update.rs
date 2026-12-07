//! Built-in SemVer updater querying GitHub Releases, verifying SHA-256 checksums,
//! and launching the Inno Setup installer cleanly.

use std::cmp::Ordering;
use std::fmt::Write as _;
use std::fs::File;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::AtomicBool;

use everysearch_platform::paths;
use everysearch_platform::windows::http::{https_download_file, https_get_text};
use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::build_info;

/// Parsed semantic version (`major.minor.patch[-pre...]`) with SemVer precedence ordering.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Version {
    core: (u64, u64, u64),
    pre: Vec<String>,
}

impl Version {
    /// Parses `"v0.1.0"`, `"0.2.0-rc.1"`, etc.
    pub(crate) fn parse(text: &str) -> Option<Self> {
        let trimmed = text.trim().trim_start_matches(['v', 'V']);
        let clean = trimmed.split('+').next()?;
        let (core_str, pre) = match clean.split_once('-') {
            Some((c, p)) => (
                c,
                p.split('.')
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .collect(),
            ),
            None => (clean, Vec::new()),
        };
        let mut parts = core_str.split('.').map(str::parse::<u64>);
        let (Some(Ok(a)), Some(Ok(b)), Some(Ok(c)), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return None;
        };
        Some(Self {
            core: (a, b, c),
            pre,
        })
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Version {
    fn cmp(&self, other: &Self) -> Ordering {
        self.core.cmp(&other.core).then_with(|| {
            match (self.pre.is_empty(), other.pre.is_empty()) {
                (true, true) => Ordering::Equal,
                (true, false) => Ordering::Greater,
                (false, true) => Ordering::Less,
                (false, false) => {
                    for (a, b) in self.pre.iter().zip(&other.pre) {
                        let ord = match (a.parse::<u64>(), b.parse::<u64>()) {
                            (Ok(x), Ok(y)) => x.cmp(&y),
                            (Ok(_), Err(_)) => Ordering::Less,
                            (Err(_), Ok(_)) => Ordering::Greater,
                            (Err(_), Err(_)) => a.cmp(b),
                        };
                        if ord != Ordering::Equal {
                            return ord;
                        }
                    }
                    self.pre.len().cmp(&other.pre.len())
                }
            }
        })
    }
}

/// Discovered GitHub Release containing an EverySearch x64 Setup binary.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ReleaseInfo {
    pub(crate) version: String,
    pub(crate) tag: String,
    pub(crate) html_url: String,
    pub(crate) setup_name: String,
    pub(crate) setup_url: String,
    pub(crate) setup_size: u64,
    pub(crate) sha256_url: Option<String>,
}

/// Live auto-update state displayed in Settings & status bar.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum UpdateStatus {
    #[default]
    Idle,
    Checking,
    UpToDate,
    Available(ReleaseInfo),
    Downloading {
        version: String,
        done: u64,
        total: Option<u64>,
    },
    Verifying(String),
    ReadyToInstall(String),
    Error(String),
}

#[derive(Deserialize)]
struct GhAsset {
    name: String,
    browser_download_url: String,
    size: u64,
}

#[derive(Deserialize)]
struct GhRelease {
    tag_name: String,
    html_url: String,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    assets: Vec<GhAsset>,
}

fn user_agent() -> String {
    format!("EverySearch/{}", build_info::VERSION)
}

/// Checks GitHub Releases `latest` for a newer stable release than `current_version`.
pub(crate) fn check_latest_release(
    repo: &str,
    current_version: &str,
) -> Result<Option<ReleaseInfo>, String> {
    if repo.trim().is_empty() {
        return Err("update repository is not configured".to_owned());
    }
    let url = format!("https://api.github.com/repos/{repo}/releases/latest");
    let body = https_get_text(&url, &user_agent(), Some("application/vnd.github+json"))
        .map_err(|e| format!("failed checking updates: {e}"))?;
    parse_latest_release_json(&body, current_version)
}

pub(crate) fn parse_latest_release_json(
    json: &str,
    current_version: &str,
) -> Result<Option<ReleaseInfo>, String> {
    let rel: GhRelease =
        serde_json::from_str(json).map_err(|e| format!("invalid GitHub release JSON: {e}"))?;
    if rel.draft || rel.prerelease {
        return Ok(None);
    }
    let Some(remote_ver) = Version::parse(&rel.tag_name) else {
        return Err(format!("unparseable release tag: {}", rel.tag_name));
    };
    let Some(local_ver) = Version::parse(current_version) else {
        return Err(format!("unparseable local version: {current_version}"));
    };
    if remote_ver <= local_ver {
        return Ok(None);
    }
    let Some(setup) = rel
        .assets
        .iter()
        .find(|a| a.name.ends_with("-x64-setup.exe"))
        .or_else(|| rel.assets.iter().find(|a| a.name.ends_with("-setup.exe")))
    else {
        return Ok(None);
    };
    let exact_sha = format!("{}.sha256", setup.name);
    let sha256_url = rel
        .assets
        .iter()
        .find(|a| a.name.eq_ignore_ascii_case(&exact_sha))
        .or_else(|| {
            rel.assets
                .iter()
                .find(|a| a.name.eq_ignore_ascii_case("SHA256SUMS.txt"))
        })
        .map(|a| a.browser_download_url.clone());

    let clean_ver = rel.tag_name.trim_start_matches(['v', 'V']).to_owned();
    Ok(Some(ReleaseInfo {
        version: clean_ver,
        tag: rel.tag_name,
        html_url: rel.html_url,
        setup_name: setup.name.clone(),
        setup_url: setup.browser_download_url.clone(),
        setup_size: setup.size,
        sha256_url,
    }))
}

/// Downloads the setup executable into `%LOCALAPPDATA%\EverySearch\updates` and verifies SHA-256.
pub(crate) fn download_and_verify(
    info: &ReleaseInfo,
    cancel: &AtomicBool,
    mut on_progress: impl FnMut(u64, Option<u64>),
) -> Result<PathBuf, String> {
    let updates_dir = paths::updates_dir()
        .ok_or_else(|| "cannot resolve updates directory".to_owned())?;
    let sha_url = info
        .sha256_url
        .as_deref()
        .ok_or_else(|| "release does not provide a SHA-256 checksum asset".to_owned())?;
    let sums_text = https_get_text(sha_url, &user_agent(), None)
        .map_err(|e| format!("failed downloading checksum: {e}"))?;
    let expected = parse_sha256_for(&sums_text, &info.setup_name)
        .ok_or_else(|| format!("checksum for {} not found", info.setup_name))?;

    let dest = updates_dir.join(&info.setup_name);
    let partial = updates_dir.join(format!("{}.part", info.setup_name));
    https_download_file(&info.setup_url, &user_agent(), &partial, cancel, &mut on_progress)
        .map_err(|e| format!("download failed: {e}"))?;

    let actual = sha256_file(&partial).map_err(|e| format!("checksum read failed: {e}"))?;
    if !actual.eq_ignore_ascii_case(&expected) {
        let _ = std::fs::remove_file(&partial);
        return Err(format!(
            "SHA-256 mismatch (expected {expected}, got {actual})"
        ));
    }
    if dest.exists() {
        let _ = std::fs::remove_file(&dest);
    }
    std::fs::rename(&partial, &dest).map_err(|e| format!("failed staging installer: {e}"))?;
    Ok(dest)
}

/// Launches the Inno Setup installer silently to upgrade in place and relaunch EverySearch.
pub(crate) fn launch_installer_and_quit(installer_path: &Path) -> Result<(), String> {
    Command::new(installer_path)
        .args([
            "/VERYSILENT",
            "/SUPPRESSMSGBOXES",
            "/NORESTART",
            "/NOREDIRECTIONGUARD",
            "/LAUNCH",
        ])
        .spawn()
        .map_err(|e| format!("failed launching installer: {e}"))?;
    Ok(())
}

pub(crate) fn parse_sha256_for(text: &str, filename: &str) -> Option<String> {
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let mut parts = trimmed.split_whitespace();
        let hash = parts.next()?;
        let valid_hex = hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit());
        if !valid_hex {
            continue;
        }
        match parts.next() {
            Some(name) => {
                let clean = name.trim_start_matches('*');
                if clean == filename || clean.ends_with(&format!("/{filename}")) {
                    return Some(hash.to_ascii_lowercase());
                }
            }
            None => return Some(hash.to_ascii_lowercase()),
        }
    }
    None
}

fn sha256_file(path: &Path) -> std::io::Result<String> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let digest = hasher.finalize();
    let mut out = String::with_capacity(64);
    for b in digest {
        let _ = write!(out, "{b:02x}");
    }
    Ok(out)
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "test assertions")]
mod tests {
    use super::*;

    #[test]
    fn semver_ordering_matches_channels() {
        let alpha = Version::parse("0.2.0-alpha.1").unwrap();
        let rc1 = Version::parse("v0.2.0-rc.1").unwrap();
        let rc2 = Version::parse("0.2.0-rc.2").unwrap();
        let stable = Version::parse("0.2.0").unwrap();
        let older = Version::parse("0.1.9").unwrap();
        assert!(older < alpha);
        assert!(alpha < rc1);
        assert!(rc1 < rc2);
        assert!(rc2 < stable);
    }

    #[test]
    fn parses_github_release_and_sha256_sums() {
        let json = r#"{
            "tag_name": "v0.2.0",
            "html_url": "https://github.com/KleinerSource/EverySearch/releases/tag/v0.2.0",
            "prerelease": false,
            "draft": false,
            "assets": [
                {
                    "name": "everysearch-0.2.0-x64-setup.exe",
                    "browser_download_url": "https://github.com/KleinerSource/EverySearch/releases/download/v0.2.0/everysearch-0.2.0-x64-setup.exe",
                    "size": 12345678
                },
                {
                    "name": "SHA256SUMS.txt",
                    "browser_download_url": "https://github.com/KleinerSource/EverySearch/releases/download/v0.2.0/SHA256SUMS.txt",
                    "size": 128
                }
            ]
        }"#;
        let parsed = parse_latest_release_json(json, "0.1.0").unwrap().unwrap();
        assert_eq!(parsed.version, "0.2.0");
        assert_eq!(parsed.setup_name, "everysearch-0.2.0-x64-setup.exe");
        assert!(parsed.sha256_url.is_some());
        assert!(parse_latest_release_json(json, "0.2.0").unwrap().is_none());

        let sums = "deadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeef  everysearch-0.2.0-x64-portable.zip\n\
                    0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef  everysearch-0.2.0-x64-setup.exe\n";
        assert_eq!(
            parse_sha256_for(sums, "everysearch-0.2.0-x64-setup.exe").as_deref(),
            Some("0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef")
        );
    }
}

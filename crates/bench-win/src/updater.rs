// SPDX-License-Identifier: GPL-3.0-or-later
//! Self-update of the packaged exe from GitHub Releases. Off unless a repository is configured.
//!
//! Release format: tag `v<semver>`; asset `GTAVI-Bench.exe`; asset `SHA256SUMS` with lines
//! `<sha256 hex>  <asset name>`. The new exe is downloaded, must match its SHA256SUMS line (a
//! missing or mismatched checksum refuses the update), is written beside the running exe as
//! `<exe>.new`, the running exe is renamed to `<exe>.old` (Windows allows renaming a running
//! program), the new one takes its name, and a restart flag is returned; `.old` is removed at the
//! next start. Only HTTPS requests to api.github.com and the release's asset URLs; no telemetry.

use std::cmp::Ordering;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

pub const API: &str = "https://api.github.com";
pub const EXE_ASSET: &str = "GTAVI-Bench.exe";
pub const SUMS: &str = "SHA256SUMS";

/// The HTTP layer: GET a URL, return the body. Tests inject a mock.
pub type Fetch<'a> = &'a dyn Fn(&str) -> crate::Result<Vec<u8>>;

/// A parsed semantic version; ordering follows semver (a release sorts after its prereleases).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Version {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pub pre: Vec<String>,
}

impl Version {
    pub fn parse(s: &str) -> crate::Result<Version> {
        let s = s.trim().trim_start_matches('v');
        let s = s.split('+').next().unwrap_or("");
        let (core, pre) = match s.split_once('-') {
            Some((c, p)) => (c, Some(p)),
            None => (s, None),
        };
        let nums: Vec<&str> = core.split('.').collect();
        let bad = || crate::Error(format!("not a semantic version: {s:?}"));
        if nums.len() != 3 {
            return Err(bad());
        }
        let n = |x: &str| x.parse::<u64>().map_err(|_| bad());
        let pre: Vec<String> = match pre {
            Some(p) if p.is_empty() || !p.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-') => return Err(bad()),
            Some(p) => p.split('.').map(|x| x.to_string()).collect(),
            None => vec![],
        };
        Ok(Version { major: n(nums[0])?, minor: n(nums[1])?, patch: n(nums[2])?, pre })
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, o: &Self) -> Option<Ordering> {
        Some(self.cmp(o))
    }
}

impl Ord for Version {
    fn cmp(&self, o: &Self) -> Ordering {
        (self.major, self.minor, self.patch)
            .cmp(&(o.major, o.minor, o.patch))
            .then_with(|| match (self.pre.is_empty(), o.pre.is_empty()) {
                (true, true) => Ordering::Equal,
                (true, false) => Ordering::Greater,
                (false, true) => Ordering::Less,
                (false, false) => {
                    for (a, b) in self.pre.iter().zip(&o.pre) {
                        let c = match (a.parse::<u64>(), b.parse::<u64>()) {
                            (Ok(x), Ok(y)) => x.cmp(&y),
                            (Ok(_), Err(_)) => Ordering::Less,
                            (Err(_), Ok(_)) => Ordering::Greater,
                            _ => a.cmp(b),
                        };
                        if c != Ordering::Equal {
                            return c;
                        }
                    }
                    self.pre.len().cmp(&o.pre.len())
                }
            })
    }
}

pub fn is_newer(candidate: &str, current: &str) -> crate::Result<bool> {
    Ok(Version::parse(candidate)? > Version::parse(current)?)
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct UpdateConfig {
    /// "owner/name"; empty disables updates.
    pub repo: String,
    /// "stable" (default) or "prerelease".
    pub channel: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Asset {
    pub name: String,
    pub browser_download_url: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Release {
    pub tag_name: String,
    #[serde(default)]
    pub body: Option<String>,
    #[serde(default)]
    pub draft: bool,
    #[serde(default)]
    pub prerelease: bool,
    #[serde(default)]
    pub assets: Vec<Asset>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "lowercase")]
pub enum Check {
    Disabled { message: String },
    Current { message: String },
    Available { message: String, version: String, release: Release },
    Error { message: String },
}

fn valid_repo(r: &str) -> bool {
    let mut parts = r.split('/');
    let ok = |p: Option<&str>| p.map(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_alphanumeric() || "_.-".contains(c))).unwrap_or(false);
    ok(parts.next()) && ok(parts.next()) && parts.next().is_none()
}

pub fn latest_release(cfg: &UpdateConfig, fetch: Fetch) -> crate::Result<Option<Release>> {
    if !valid_repo(&cfg.repo) {
        return Err(format!("[update] repo must be 'owner/name', got {:?}", cfg.repo).into());
    }
    let parse = |b: Vec<u8>| -> crate::Result<serde_json::Value> { serde_json::from_slice(&b).map_err(|e| crate::Error(e.to_string())) };
    match cfg.channel.as_str() {
        "" | "stable" => {
            let r: Release = serde_json::from_value(parse(fetch(&format!("{API}/repos/{}/releases/latest", cfg.repo))?)?).map_err(|e| crate::Error(e.to_string()))?;
            Ok((!r.draft && !r.prerelease).then_some(r))
        }
        "prerelease" => {
            let rs: Vec<Release> = serde_json::from_value(parse(fetch(&format!("{API}/repos/{}/releases?per_page=30", cfg.repo))?)?).map_err(|e| crate::Error(e.to_string()))?;
            Ok(rs.into_iter().filter(|r| !r.draft).filter_map(|r| Version::parse(&r.tag_name).ok().map(|v| (v, r))).max_by(|a, b| a.0.cmp(&b.0)).map(|x| x.1))
        }
        c => Err(format!("[update] channel must be stable or prerelease, got {c:?}").into()),
    }
}

/// Never installs.
pub fn check_for_update(cfg: &UpdateConfig, current: &str, fetch: Fetch) -> Check {
    if cfg.repo.is_empty() {
        return Check::Disabled { message: "Updates are off: set [update] repo = \"owner/name\" in config.toml to enable them.".into() };
    }
    let rel = match latest_release(cfg, fetch) {
        Ok(r) => r,
        Err(e) => return Check::Error { message: format!("Could not check for updates: {e}") },
    };
    let Some(rel) = rel else {
        return Check::Current { message: format!("No release found on the {} channel; you have {current}.", if cfg.channel.is_empty() { "stable" } else { &cfg.channel }) };
    };
    let version = rel.tag_name.trim_start_matches('v').to_string();
    match is_newer(&version, current) {
        Ok(false) => Check::Current { message: format!("gtavi-bench {current} is up to date (latest {version}).") },
        Err(e) => Check::Error { message: format!("Could not check for updates: {e}") },
        Ok(true) => {
            let notes: String = rel.body.clone().unwrap_or_default().trim().chars().take(2000).collect();
            Check::Available { message: format!("gtavi-bench {version} is available (you have {current}).\n\n{notes}"), version, release: rel }
        }
    }
}

/// Verify `data` against the SHA256SUMS line for `name`; returns the hex digest.
pub fn verify(data: &[u8], sums_text: &str, name: &str) -> crate::Result<String> {
    let want = sums_text.lines().filter_map(|l| {
        let p: Vec<&str> = l.split_whitespace().collect();
        (p.len() == 2 && p[1].trim_start_matches('*') == name).then(|| p[0].to_lowercase())
    }).last();
    let Some(want) = want.filter(|w| w.len() == 64 && w.chars().all(|c| c.is_ascii_hexdigit())) else {
        return Err(format!("{SUMS} has no checksum for {name}: refusing to update").into());
    };
    let got = crate::clues::sha256_hex(data);
    if got != want {
        return Err(format!("checksum mismatch for {name} (got {got}, expected {want}): refusing to update").into());
    }
    Ok(got)
}

fn sibling(exe: &Path, suffix: &str) -> PathBuf {
    exe.with_file_name(format!("{}{suffix}", exe.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()))
}

/// Put verified exe bytes in place of `exe` (which may be running). On failure the current exe is put back.
pub fn swap_exe(data: &[u8], exe: &Path) -> crate::Result<PathBuf> {
    let new = sibling(exe, ".new");
    let old = sibling(exe, ".old");
    std::fs::write(&new, data)?;
    if old.exists() {
        std::fs::remove_file(&old)?;
    }
    std::fs::rename(exe, &old)?;
    if let Err(e) = std::fs::rename(&new, exe) {
        let _ = std::fs::rename(&old, exe);
        let _ = std::fs::remove_file(&new);
        return Err(e.into());
    }
    Ok(old)
}

/// At start: remove the previous exe left by an update (it was running then).
pub fn cleanup_old_exe(exe: &Path) {
    let _ = std::fs::remove_file(sibling(exe, ".old"));
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Outcome {
    pub message: String,
    /// The exe was replaced: ask the user to restart.
    pub restart_required: bool,
    pub version: Option<String>,
}

/// Check, ask (`confirm` gets the message), download, verify, swap.
pub fn update_exe(cfg: &UpdateConfig, current: &str, exe: &Path, confirm: &dyn Fn(&str) -> bool, fetch: Fetch) -> crate::Result<Outcome> {
    let (rel, version) = match check_for_update(cfg, current, fetch) {
        Check::Available { message, version, release } => {
            if !confirm(&format!("{message}\n\nDownload and install it?")) {
                return Ok(Outcome { message: "Update cancelled; nothing changed.".into(), restart_required: false, version: None });
            }
            (release, version)
        }
        Check::Disabled { message } | Check::Current { message } | Check::Error { message } => {
            return Ok(Outcome { message, restart_required: false, version: None })
        }
    };
    let asset = |n: &str| rel.assets.iter().find(|a| a.name == n).cloned().ok_or_else(|| crate::Error(format!("the release has no {n} asset: refusing to update")));
    let (exe_a, sums_a) = (asset(EXE_ASSET)?, asset(SUMS)?);
    for u in [&exe_a.browser_download_url, &sums_a.browser_download_url] {
        if !u.starts_with("https://") {
            return Err(format!("refusing a non-https URL: {u}").into());
        }
    }
    let sums = String::from_utf8_lossy(&fetch(&sums_a.browser_download_url)?).into_owned();
    let data = fetch(&exe_a.browser_download_url)?;
    verify(&data, &sums, EXE_ASSET)?;
    swap_exe(&data, exe)?;
    Ok(Outcome {
        message: format!("Updated {current} -> {version}. Close and start GTAVI-Bench again to use the new version."),
        restart_required: true,
        version: Some(version),
    })
}

/// The real HTTPS fetcher (feature `net`).
#[cfg(feature = "net")]
pub fn http_fetch(url: &str) -> crate::Result<Vec<u8>> {
    if !url.starts_with("https://") {
        return Err(format!("refusing a non-https URL: {url}").into());
    }
    let r = ureq::get(url)
        .set("Accept", "application/vnd.github+json")
        .set("User-Agent", "gtavi-bench-updater")
        .timeout(std::time::Duration::from_secs(30))
        .call()
        .map_err(|e| crate::Error(e.to_string()))?;
    let mut buf = Vec::new();
    std::io::Read::read_to_end(&mut r.into_reader().take(512 << 20), &mut buf)?;
    Ok(buf)
}

#[cfg(feature = "net")]
use std::io::Read as _;

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    #[test]
    fn versions() {
        assert!(is_newer("0.2.0", "0.1.9").unwrap());
        assert!(is_newer("v0.3.0", "0.3.0-rc.1").unwrap());
        assert!(is_newer("0.3.0-rc.2", "0.3.0-rc.1").unwrap());
        assert!(is_newer("0.3.0-rc.10", "0.3.0-rc.9").unwrap());
        assert!(!is_newer("0.3.0", "0.3.0+build5").unwrap());
        assert!(Version::parse("1.2").is_err());
        assert!(Version::parse("1.2.x").is_err());
    }

    fn release_json(tag: &str, exe_sum: &str) -> (String, String) {
        let rel = serde_json::json!({"tag_name": tag, "body": "notes", "draft": false, "prerelease": false, "assets": [
            {"name": EXE_ASSET, "browser_download_url": "https://example.invalid/exe"},
            {"name": SUMS, "browser_download_url": "https://example.invalid/sums"}]});
        (rel.to_string(), format!("{exe_sum}  {EXE_ASSET}\n"))
    }

    #[test]
    fn disabled_and_bad_repo() {
        let never = |_: &str| -> crate::Result<Vec<u8>> { panic!("no network in tests") };
        assert!(matches!(check_for_update(&UpdateConfig::default(), "0.1.0", &never), Check::Disabled { .. }));
        let bad = UpdateConfig { repo: "not a repo".into(), channel: String::new() };
        assert!(matches!(check_for_update(&bad, "0.1.0", &never), Check::Error { .. }));
    }

    #[test]
    fn full_exe_update_with_mock() {
        let dir = std::env::temp_dir().join(format!("bench-win-upd-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("GTAVI-Bench.exe");
        std::fs::write(&exe, b"old exe").unwrap();
        let new_bytes = b"new exe".to_vec();
        let (rel, sums) = release_json("v0.2.0", &crate::clues::sha256_hex(&new_bytes));
        let urls = RefCell::new(Vec::new());
        let fetch = |u: &str| -> crate::Result<Vec<u8>> {
            urls.borrow_mut().push(u.to_string());
            Ok(match u {
                u if u.ends_with("/releases/latest") => rel.clone().into_bytes(),
                "https://example.invalid/sums" => sums.clone().into_bytes(),
                "https://example.invalid/exe" => new_bytes.clone(),
                _ => return Err("unexpected url".into()),
            })
        };
        let cfg = UpdateConfig { repo: "someone/gtavi-bench".into(), channel: "stable".into() };
        // declined: nothing changes
        let o = update_exe(&cfg, "0.1.0", &exe, &|_| false, &fetch).unwrap();
        assert!(!o.restart_required);
        assert_eq!(std::fs::read(&exe).unwrap(), b"old exe");
        let o = update_exe(&cfg, "0.1.0", &exe, &|_| true, &fetch).unwrap();
        assert!(o.restart_required);
        assert_eq!(std::fs::read(&exe).unwrap(), new_bytes);
        assert_eq!(std::fs::read(dir.join("GTAVI-Bench.exe.old")).unwrap(), b"old exe");
        cleanup_old_exe(&exe);
        assert!(!dir.join("GTAVI-Bench.exe.old").exists());
        assert_eq!(urls.borrow()[0], "https://api.github.com/repos/someone/gtavi-bench/releases/latest");
        // already current
        let o = update_exe(&cfg, "0.2.0", &exe, &|_| true, &fetch).unwrap();
        assert!(!o.restart_required);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn checksum_mismatch_refuses() {
        let dir = std::env::temp_dir().join(format!("bench-win-upd2-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("GTAVI-Bench.exe");
        std::fs::write(&exe, b"old exe").unwrap();
        let (rel, sums) = release_json("v0.2.0", &"0".repeat(64));
        let fetch = |u: &str| -> crate::Result<Vec<u8>> {
            Ok(if u.ends_with("latest") { rel.clone().into_bytes() } else if u.ends_with("sums") { sums.clone().into_bytes() } else { b"tampered".to_vec() })
        };
        let cfg = UpdateConfig { repo: "someone/gtavi-bench".into(), channel: String::new() };
        let e = update_exe(&cfg, "0.1.0", &exe, &|_| true, &fetch).unwrap_err();
        assert!(e.0.contains("checksum mismatch"));
        assert_eq!(std::fs::read(&exe).unwrap(), b"old exe");
        assert!(verify(b"x", "", EXE_ASSET).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn prerelease_channel_picks_highest() {
        let rels = serde_json::json!([
            {"tag_name": "v0.3.0-rc.1", "prerelease": true}, {"tag_name": "v0.2.0"}, {"tag_name": "v0.4.0", "draft": true}, {"tag_name": "junk"}
        ])
        .to_string();
        let fetch = |_: &str| -> crate::Result<Vec<u8>> { Ok(rels.clone().into_bytes()) };
        let cfg = UpdateConfig { repo: "a/b".into(), channel: "prerelease".into() };
        assert_eq!(latest_release(&cfg, &fetch).unwrap().unwrap().tag_name, "v0.3.0-rc.1");
    }
}

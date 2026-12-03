// SPDX-License-Identifier: GPL-3.0-or-later
//! Self-update of the packaged exe from GitHub Releases. Off unless a repository is configured.
//!
//! Release format: tag `v<semver>`; asset `GTAVI-Bench.exe`; asset `SHA256SUMS` with lines
//! `<sha256 hex>  <asset name>`. The new exe is downloaded, must match its SHA256SUMS line (a
//! missing or mismatched checksum refuses the update), is written beside the running exe as
//! `<exe>.new`, the running exe is renamed to `<exe>.old` (Windows allows renaming a running
//! program), the new one takes its name, and a restart flag is returned; `.old` is removed at the
//! next start. Only HTTPS requests to api.github.com and the release's asset URLs; no telemetry.
//!
//! [`install_update`] is the safe install: the verified exe is staged as `<exe>.new.exe` and
//! started once headless (`--version`, no window) before anything is swapped; it must answer with
//! the release's version, else it is deleted and nothing changes. Then the swap, with the old exe
//! put back if the second rename fails, and a marker `<exe>.update.json` that the new exe reads at
//! its next start ([`finish_update`]: deletes `.old` and the marker). [`rollback_exe`] puts `.old`
//! back while it still exists.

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
    /// The release API root; empty means [`API`]. Tests point it at a local mock server.
    #[serde(default)]
    pub api_base: String,
    /// Tests only: also accept `http://127.0.0.1` / `http://localhost` URLs (the mock server).
    #[serde(skip)]
    pub allow_loopback_http: bool,
}

impl UpdateConfig {
    fn api(&self) -> &str {
        if self.api_base.is_empty() { API } else { self.api_base.trim_end_matches('/') }
    }

    /// https always; plain http only to the loopback address when the config allows it (tests).
    pub fn url_allowed(&self, u: &str) -> bool {
        u.starts_with("https://") || (self.allow_loopback_http && is_loopback_http(u))
    }
}

pub fn is_loopback_http(u: &str) -> bool {
    u.starts_with("http://127.0.0.1:") || u.starts_with("http://127.0.0.1/") || u.starts_with("http://localhost:") || u.starts_with("http://localhost/")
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
            let r: Release = serde_json::from_value(parse(fetch(&format!("{}/repos/{}/releases/latest", cfg.api(), cfg.repo))?)?).map_err(|e| crate::Error(e.to_string()))?;
            Ok((!r.draft && !r.prerelease).then_some(r))
        }
        "prerelease" => {
            let rs: Vec<Release> = serde_json::from_value(parse(fetch(&format!("{}/repos/{}/releases?per_page=30", cfg.api(), cfg.repo))?)?).map_err(|e| crate::Error(e.to_string()))?;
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
        if !cfg.url_allowed(u) {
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

// ---------------------------------------------------------------- safe install

/// Written beside the exe after a swap; read by the new exe at its next start.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UpdateMarker {
    pub from: String,
    pub to: String,
    /// Unix seconds.
    pub at: u64,
}

pub fn staged_path(exe: &Path) -> PathBuf {
    sibling(exe, ".new.exe")
}
pub fn old_path(exe: &Path) -> PathBuf {
    sibling(exe, ".old")
}
pub fn marker_path(exe: &Path) -> PathBuf {
    sibling(exe, ".update.json")
}

/// Starts a staged exe once and returns what it says its version is. Tests inject one.
pub type Probe<'a> = &'a dyn Fn(&Path) -> crate::Result<String>;

/// The version in `--version` output ("GTAVI-Bench 0.3.0" -> "0.3.0").
pub fn version_from_output(text: &str) -> Option<String> {
    text.lines().rev().map(str::trim).find(|l| !l.is_empty())
        .and_then(|l| l.split_whitespace().last())
        .map(|v| v.trim_start_matches('v').to_string())
        .filter(|v| Version::parse(v).is_ok())
}

/// The real probe: `<exe> --version`, no window, stdin closed, 30 s at most (killed after).
pub fn probe_version(exe: &Path) -> crate::Result<String> {
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let mut child = Command::new(exe).arg("--version").stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW).spawn()
        .map_err(|e| crate::Error(format!("the downloaded exe could not be started: {e}")))?;
    let mut out = child.stdout.take();
    let reader = std::thread::spawn(move || {
        let mut s = String::new();
        if let Some(o) = out.as_mut() {
            let _ = std::io::Read::read_to_string(o, &mut s);
        }
        s
    });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    let status = loop {
        if let Some(st) = child.try_wait()? {
            break st;
        }
        if std::time::Instant::now() > deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err("the downloaded exe did not answer --version within 30 s".into());
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    };
    let text = reader.join().unwrap_or_default();
    if !status.success() {
        return Err(format!("the downloaded exe exited with {status} on --version").into());
    }
    version_from_output(&text).ok_or_else(|| crate::Error(format!("the downloaded exe printed no version ({:?})", text.trim())))
}

/// Download, verify, probe, swap, mark. On any failure before the swap nothing changes; a failed
/// swap puts the old exe back. `restart_required` is true only when the new exe is in place.
pub fn install_update(cfg: &UpdateConfig, current: &str, exe: &Path, confirm: &dyn Fn(&str) -> bool, fetch: Fetch, probe: Probe) -> crate::Result<Outcome> {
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
        if !cfg.url_allowed(u) {
            return Err(format!("refusing a non-https URL: {u}").into());
        }
    }
    let sums = String::from_utf8_lossy(&fetch(&sums_a.browser_download_url)?).into_owned();
    let data = fetch(&exe_a.browser_download_url)?;
    verify(&data, &sums, EXE_ASSET)?;
    let staged = staged_path(exe);
    std::fs::write(&staged, &data)?;
    // The bytes on disk must still be the verified ones (antivirus, short writes).
    let on_disk = std::fs::read(&staged)?;
    if let Err(e) = verify(&on_disk, &sums, EXE_ASSET) {
        let _ = std::fs::remove_file(&staged);
        return Err(e);
    }
    match probe(&staged) {
        Ok(v) if v == version => {}
        Ok(v) => {
            let _ = std::fs::remove_file(&staged);
            return Err(format!("the downloaded exe says it is {v}, not {version}: nothing changed").into());
        }
        Err(e) => {
            let _ = std::fs::remove_file(&staged);
            return Err(format!("{e}: nothing changed").into());
        }
    }
    let old = old_path(exe);
    if old.exists() {
        std::fs::remove_file(&old).map_err(|e| crate::Error(format!("{} could not be removed ({e}): nothing changed", old.display())))?;
    }
    if let Err(e) = std::fs::rename(exe, &old) {
        let _ = std::fs::remove_file(&staged);
        return Err(format!("the running exe could not be moved aside ({e}): nothing changed").into());
    }
    if let Err(e) = std::fs::rename(&staged, exe) {
        let back = std::fs::rename(&old, exe);
        let _ = std::fs::remove_file(&staged);
        return Err(match back {
            Ok(()) => format!("the new exe could not be put in place ({e}); the old one was put back").into(),
            Err(b) => format!("the new exe could not be put in place ({e}) and the old one could not be put back ({b}): it is at {}", old.display()).into(),
        });
    }
    let at = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let marker = UpdateMarker { from: current.to_string(), to: version.clone(), at };
    let _ = std::fs::write(marker_path(exe), serde_json::to_vec_pretty(&marker).unwrap_or_default());
    Ok(Outcome {
        message: format!("Updated {current} -> {version}. Restart GTAVI-Bench to use the new version."),
        restart_required: true,
        version: Some(version),
    })
}

/// At start: tidy up after an update. Returns the marker when this exe is the version it installed
/// (the old exe and the marker are then deleted). A leftover `.new.exe` is always removed; a
/// `.old` without a marker too (the Python tool's behaviour).
pub fn finish_update(exe: &Path, current: &str) -> Option<UpdateMarker> {
    let _ = std::fs::remove_file(staged_path(exe));
    let mp = marker_path(exe);
    let marker: Option<UpdateMarker> = std::fs::read(&mp).ok().and_then(|b| serde_json::from_slice(&b).ok());
    match marker {
        Some(m) if m.to == current => {
            let _ = std::fs::remove_file(old_path(exe));
            let _ = std::fs::remove_file(&mp);
            Some(m)
        }
        // A marker for another version (the user put an older exe back): keep `.old`, drop the marker.
        Some(_) => {
            let _ = std::fs::remove_file(&mp);
            None
        }
        None => {
            if mp.exists() {
                let _ = std::fs::remove_file(&mp);
            }
            cleanup_old_exe(exe);
            None
        }
    }
}

/// Put the previous exe back (while `<exe>.old` still exists, i.e. before the new one's first
/// start). The replaced exe is kept as `<exe>.rolled-back`.
pub fn rollback_exe(exe: &Path) -> crate::Result<String> {
    let old = old_path(exe);
    if !old.is_file() {
        return Err("no previous exe to roll back to (it is deleted at the first start of the new one)".into());
    }
    let aside = sibling(exe, ".rolled-back");
    let _ = std::fs::remove_file(&aside);
    std::fs::rename(exe, &aside)?;
    if let Err(e) = std::fs::rename(&old, exe) {
        let _ = std::fs::rename(&aside, exe);
        return Err(format!("the previous exe could not be put back: {e}").into());
    }
    let _ = std::fs::remove_file(marker_path(exe));
    Ok(format!("Rolled back: the previous exe is in place; the replaced one is {}.", aside.display()))
}

/// Start `exe` again, detached and without arguments (the window), for "Restart now".
pub fn restart(exe: &Path) -> crate::Result<()> {
    use std::os::windows::process::CommandExt;
    const DETACHED_PROCESS: u32 = 0x0000_0008;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    std::process::Command::new(exe)
        .current_dir(exe.parent().unwrap_or(Path::new(".")))
        .creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP)
        .spawn()
        .map(|_| ())
        .map_err(|e| crate::Error(format!("{} could not be started: {e}", exe.display())))
}

/// The real HTTPS fetcher (feature `net`).
#[cfg(feature = "net")]
pub fn http_fetch(url: &str) -> crate::Result<Vec<u8>> {
    http_fetch_with(url, false)
}

/// [`http_fetch`], optionally also allowing plain http to the loopback address (mock servers in tests).
#[cfg(feature = "net")]
pub fn http_fetch_with(url: &str, allow_loopback_http: bool) -> crate::Result<Vec<u8>> {
    if !(url.starts_with("https://") || (allow_loopback_http && is_loopback_http(url))) {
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
        let bad = UpdateConfig { repo: "not a repo".into(), ..Default::default() };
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
        let cfg = UpdateConfig { repo: "someone/gtavi-bench".into(), channel: "stable".into(), ..Default::default() };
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
        let cfg = UpdateConfig { repo: "someone/gtavi-bench".into(), ..Default::default() };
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
        let cfg = UpdateConfig { repo: "a/b".into(), channel: "prerelease".into(), ..Default::default() };
        assert_eq!(latest_release(&cfg, &fetch).unwrap().unwrap().tag_name, "v0.3.0-rc.1");
    }
    /// A one-thread HTTP/1.1 server on 127.0.0.1 serving fixed bodies by path; counts requests.
    #[cfg(feature = "net")]
    fn mock_server(routes: Vec<(String, Vec<u8>)>) -> (String, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
        use std::io::{BufRead, BufReader, Write};
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", l.local_addr().unwrap());
        let hits = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let h = hits.clone();
        std::thread::spawn(move || {
            for s in l.incoming() {
                let Ok(mut s) = s else { continue };
                let mut r = BufReader::new(s.try_clone().unwrap());
                let mut line = String::new();
                if r.read_line(&mut line).is_err() {
                    continue;
                }
                loop {
                    let mut hdr = String::new();
                    if r.read_line(&mut hdr).map(|n| n == 0).unwrap_or(true) || hdr == "\r\n" {
                        break;
                    }
                }
                h.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let path = line.split_whitespace().nth(1).unwrap_or("").to_string();
                let body = routes.iter().find(|(p, _)| *p == path).map(|x| x.1.clone());
                let (status, body) = match body { Some(b) => ("200 OK", b), None => ("404 Not Found", b"missing".to_vec()) };
                let _ = write!(s, "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                let _ = s.write_all(&body);
            }
        });
        (base, hits)
    }

    /// The release feed and the downloads on two mock servers: the feed names the download
    /// server's URLs. `sum_of` is what SHA256SUMS lists (differs from the served bytes to tamper).
    #[cfg(feature = "net")]
    fn served_release(new_bytes: &[u8], sum_of: &[u8]) -> (String, UpdateConfig) {
        let sums = format!("{}  {EXE_ASSET}
", crate::clues::sha256_hex(sum_of));
        let (dl, _) = mock_server(vec![(format!("/dl/{EXE_ASSET}"), new_bytes.to_vec()), (format!("/dl/{SUMS}"), sums.into_bytes())]);
        let rel = serde_json::json!({"tag_name": "v0.3.0", "body": "notes", "assets": [
            {"name": EXE_ASSET, "browser_download_url": format!("{dl}/dl/{EXE_ASSET}")},
            {"name": SUMS, "browser_download_url": format!("{dl}/dl/{SUMS}")}]}).to_string();
        let (api, _) = mock_server(vec![("/repos/someone/gtavi-bench/releases/latest".into(), rel.into_bytes())]);
        (api.clone(), UpdateConfig { repo: "someone/gtavi-bench".into(), channel: "stable".into(), api_base: api, allow_loopback_http: true })
    }

    #[cfg(feature = "net")]
    fn temp_exe(tag: &str) -> (PathBuf, PathBuf) {
        let dir = std::env::temp_dir().join(format!("bench-win-inst-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join(EXE_ASSET);
        std::fs::write(&exe, b"old exe").unwrap();
        (dir, exe)
    }

    #[cfg(feature = "net")]
    #[test]
    fn install_over_mock_http_server() {
        let (dir, exe) = temp_exe("ok");
        let new_bytes = b"new exe v0.3.0".to_vec();
        let (_api, cfg) = served_release(&new_bytes, &new_bytes);
        let fetch = |u: &str| http_fetch_with(u, true);
        let probed = std::cell::RefCell::new(None);
        let probe = |p: &Path| -> crate::Result<String> {
            *probed.borrow_mut() = Some(std::fs::read(p).unwrap());
            Ok("0.3.0".into())
        };
        let o = install_update(&cfg, "0.2.0", &exe, &|_| true, &fetch, &probe).unwrap();
        assert!(o.restart_required, "{o:?}");
        assert_eq!(probed.borrow().as_deref(), Some(&new_bytes[..]), "the staged bytes are probed before the swap");
        assert_eq!(std::fs::read(&exe).unwrap(), new_bytes);
        assert_eq!(std::fs::read(old_path(&exe)).unwrap(), b"old exe");
        assert!(!staged_path(&exe).exists());
        let m: UpdateMarker = serde_json::from_slice(&std::fs::read(marker_path(&exe)).unwrap()).unwrap();
        assert_eq!((m.from.as_str(), m.to.as_str()), ("0.2.0", "0.3.0"));
        // The new exe's first start tidies up.
        let fin = finish_update(&exe, "0.3.0").unwrap();
        assert_eq!(fin.to, "0.3.0");
        assert!(!old_path(&exe).exists() && !marker_path(&exe).exists());
        assert!(rollback_exe(&exe).is_err(), "nothing to roll back to after the first start");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(feature = "net")]
    #[test]
    fn install_refusals_leave_everything_unchanged() {
        // 1. SHA256SUMS does not match the served exe.
        let (dir, exe) = temp_exe("bad");
        let (_api, cfg) = served_release(b"tampered", b"the real one");
        let fetch = |u: &str| http_fetch_with(u, true);
        let ok_probe = |_: &Path| -> crate::Result<String> { Ok("0.3.0".into()) };
        let e = install_update(&cfg, "0.2.0", &exe, &|_| true, &fetch, &ok_probe).unwrap_err();
        assert!(e.0.contains("checksum mismatch"), "{e}");
        assert_eq!(std::fs::read(&exe).unwrap(), b"old exe");
        assert!(!staged_path(&exe).exists() && !old_path(&exe).exists() && !marker_path(&exe).exists());
        // 2. The verified exe does not start, or says another version: staged file deleted, old kept.
        let (_api, cfg) = served_release(b"new", b"new");
        for probe in [&(|_: &Path| -> crate::Result<String> { Err("crashed".into()) }) as Probe, &|_: &Path| Ok("0.2.9".into())] {
            let e = install_update(&cfg, "0.2.0", &exe, &|_| true, &fetch, probe).unwrap_err();
            assert!(e.0.contains("nothing changed"), "{e}");
            assert_eq!(std::fs::read(&exe).unwrap(), b"old exe");
            assert!(!staged_path(&exe).exists() && !old_path(&exe).exists());
        }
        // 3. Plain http is refused without the test switch.
        let strict = UpdateConfig { allow_loopback_http: false, ..cfg.clone() };
        let e = install_update(&strict, "0.2.0", &exe, &|_| true, &|u: &str| http_fetch(u), &ok_probe);
        assert!(matches!(e, Ok(Outcome { restart_required: false, .. })), "the check itself fails: {e:?}");
        assert_eq!(std::fs::read(&exe).unwrap(), b"old exe");
        // 4. Declined: nothing downloaded beyond the release query.
        let o = install_update(&cfg, "0.2.0", &exe, &|_| false, &fetch, &ok_probe).unwrap();
        assert!(!o.restart_required);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn swap_failure_puts_the_old_exe_back_and_rollback_works() {
        let dir = std::env::temp_dir().join(format!("bench-win-rb-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join(EXE_ASSET);
        std::fs::write(&exe, b"v1").unwrap();
        let (rel, sums) = release_json("v0.3.0", &crate::clues::sha256_hex(b"v2"));
        let fetch = |u: &str| -> crate::Result<Vec<u8>> {
            Ok(if u.ends_with("latest") { rel.clone().into_bytes() } else if u.ends_with("sums") { sums.clone().into_bytes() } else { b"v2".to_vec() })
        };
        let cfg = UpdateConfig { repo: "a/b".into(), ..Default::default() };
        // The final rename fails: the staged file disappears during the probe.
        let probe = |p: &Path| -> crate::Result<String> {
            std::fs::remove_file(p).unwrap();
            Ok("0.3.0".into())
        };
        let e = install_update(&cfg, "0.2.0", &exe, &|_| true, &fetch, &probe).unwrap_err();
        assert!(e.0.contains("old one was put back"), "{e}");
        assert_eq!(std::fs::read(&exe).unwrap(), b"v1");
        assert!(!old_path(&exe).exists());
        // A good install, then a rollback before the new exe's first start.
        let o = install_update(&cfg, "0.2.0", &exe, &|_| true, &fetch, &|_| Ok("0.3.0".into())).unwrap();
        assert!(o.restart_required);
        assert_eq!(std::fs::read(&exe).unwrap(), b"v2");
        rollback_exe(&exe).unwrap();
        assert_eq!(std::fs::read(&exe).unwrap(), b"v1");
        assert!(!marker_path(&exe).exists());
        // The old exe starting with a marker for another version keeps nothing stale around.
        std::fs::write(marker_path(&exe), br#"{"from":"0.2.0","to":"0.3.0","at":1}"#).unwrap();
        assert!(finish_update(&exe, "0.2.0").is_none());
        assert!(!marker_path(&exe).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn version_output_parsing() {
        assert_eq!(version_from_output("GTAVI-Bench 0.3.0\r\n").as_deref(), Some("0.3.0"));
        assert_eq!(version_from_output("GTAVI-Bench v0.3.0-rc.1").as_deref(), Some("0.3.0-rc.1"));
        assert_eq!(version_from_output("error: boom"), None);
        assert_eq!(version_from_output(""), None);
    }
}

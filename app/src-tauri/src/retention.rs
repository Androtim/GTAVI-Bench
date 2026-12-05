// SPDX-License-Identifier: GPL-3.0-or-later
//! Disk retention on the real folders (docs/DESIGN.md, "Disk use"); bench_core::retention decides.
//! [`sweep`] removes old runs' raw files and videos (reports and pictures stay) at the launcher's
//! start and after every run; [`cache_folders`] lists the cache root for the settings' "Old shader
//! caches" list. Links and junctions are never followed or removed.

use bench_core::retention::{self as rr, CacheFolder, Policy, RunFacts};
use chrono::NaiveDateTime;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// `{folder name: last run start (RFC 3339)}` in the cache root, written at every run start, so a
/// cache that is only read still counts as used (nothing is written inside the cache itself).
pub const USED_FILE: &str = "gtavi-bench-cache-use.json";
/// One line per run folder cleaned, in the output folder.
pub const LOG: &str = "retention-log.txt";

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Sweep {
    pub runs: u32,
    pub files: u32,
    pub bytes: u64,
    pub errors: Vec<String>,
}

fn is_link(p: &Path) -> bool {
    std::fs::symlink_metadata(p).map(|m| m.file_type().is_symlink()).unwrap_or(true)
}

/// Every file under `dir` (relative path, size), never through a link or junction.
fn files_under(dir: &Path) -> Vec<(PathBuf, u64)> {
    let mut out = vec![];
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            let Ok(ft) = e.file_type() else { continue };
            if ft.is_symlink() {
                continue;
            }
            let p = e.path();
            if ft.is_dir() {
                stack.push(p);
            } else if let Ok(m) = e.metadata() {
                out.push((p.strip_prefix(dir).map(Path::to_path_buf).unwrap_or(p), m.len()));
            }
        }
    }
    out
}

/// Remove the empty folders under `dir` (not `dir` itself), deepest first.
fn prune_empty(dir: &Path) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        if e.file_type().map(|t| t.is_dir() && !t.is_symlink()).unwrap_or(false) {
            prune_empty(&p);
            let _ = std::fs::remove_dir(&p); // only when empty
        }
    }
}

/// Is this folder one of the tool's run folders (a run record or the raw-data marker)?
fn is_run_folder(p: &Path) -> bool {
    p.join("run.json").is_file() || p.join("data").join("run.json").is_file() || p.join("data").join(".gtavi-bench-raw").is_file()
}

/// Clean the run folders directly under `out_root` by `pol`, as of `now`. `skip`: the run going
/// now (never touched). Appends what it removed to `<out_root>/retention-log.txt`.
pub fn sweep(out_root: &Path, pol: &Policy, now: NaiveDateTime, skip: Option<&Path>) -> Sweep {
    let mut s = Sweep::default();
    if !pol.enabled {
        return s;
    }
    let Ok(rd) = std::fs::read_dir(out_root) else { return s };
    let mut log = String::new();
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let Some(started) = rr::run_started(&name) else { continue };
        let dir = e.path();
        if is_link(&dir) || !dir.is_dir() || !is_run_folder(&dir) {
            continue;
        }
        let running = skip.map(|k| k == dir).unwrap_or(false);
        let pinned = std::fs::read_dir(&dir).map(|rd| rd.flatten().any(|f| rr::is_pin(&f.file_name().to_string_lossy()))).unwrap_or(false);
        let plan = rr::plan_run(&RunFacts { age_days: rr::age_days(started, now), pinned, running }, pol);
        if !plan.any() {
            continue;
        }
        let (mut n, mut bytes) = (0u32, 0u64);
        for (rel, len) in files_under(&dir) {
            if !plan.removes(rr::classify(&rel.to_string_lossy())) {
                continue;
            }
            match std::fs::remove_file(dir.join(&rel)) {
                Ok(()) => {
                    n += 1;
                    bytes += len;
                }
                Err(err) => s.errors.push(format!("{}: {err}", dir.join(&rel).display())),
            }
        }
        if n > 0 {
            prune_empty(&dir);
            s.runs += 1;
            s.files += n;
            s.bytes += bytes;
            log.push_str(&format!("{} {name}: removed {n} files, {:.1} MB ({})\n", now.format("%Y-%m-%d %H:%M:%S"), bytes as f64 / 1e6,
                match (plan.remove_raw, plan.remove_video) {
                    (true, true) => "raw files and video",
                    (true, false) => "raw files",
                    _ => "video",
                }));
        }
    }
    if !log.is_empty() {
        use std::io::Write;
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(out_root.join(LOG)) {
            let _ = f.write_all(log.as_bytes());
        }
    }
    s
}

fn days_since(t: SystemTime, now: SystemTime) -> f64 {
    now.duration_since(t).map(|d| d.as_secs_f64() / 86_400.0).unwrap_or(0.0)
}

/// The folders of the cache root with their size and idle time (newest write inside, the folder's
/// own time, or the run-start mark). `in_use`: names the launcher's current port uses.
pub fn cache_folders(croot: &Path, in_use: &[String], now: SystemTime) -> Vec<CacheFolder> {
    let Ok(rd) = std::fs::read_dir(croot) else { return vec![] };
    let used = read_used(croot);
    let mut v = vec![];
    for e in rd.flatten() {
        let Ok(ft) = e.file_type() else { continue };
        if !ft.is_dir() || ft.is_symlink() {
            continue;
        }
        let dir = e.path();
        let mut newest = e.metadata().and_then(|m| m.modified()).unwrap_or(SystemTime::UNIX_EPOCH);
        let mut bytes = 0u64;
        for (rel, len) in files_under(&dir) {
            bytes += len;
            if let Ok(t) = std::fs::metadata(dir.join(rel)).and_then(|m| m.modified()) {
                newest = newest.max(t);
            }
        }
        let name = e.file_name().to_string_lossy().into_owned();
        if let Some(t) = used.get(&name).and_then(|v| v.as_str()).and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok()) {
            newest = newest.max(SystemTime::from(t));
        }
        v.push(CacheFolder { in_use: in_use.contains(&name), name, bytes, idle_days: days_since(newest, now) });
    }
    v
}

/// Delete `<croot>/<name>` (a plain folder name). Returns the bytes it held.
pub fn remove_cache_folder(croot: &Path, name: &str) -> Result<u64, String> {
    if !rr::safe_child_name(name) {
        return Err(format!("{name:?} is not a cache folder name"));
    }
    let dir = croot.join(name);
    if is_link(&dir) || !dir.is_dir() {
        return Err(format!("{} is not a folder", dir.display()));
    }
    let bytes: u64 = files_under(&dir).iter().map(|(_, n)| n).sum();
    std::fs::remove_dir_all(&dir).map_err(|e| format!("{} could not be removed: {e}", dir.display()))?;
    Ok(bytes)
}

fn read_used(croot: &Path) -> serde_json::Map<String, serde_json::Value> {
    std::fs::read_to_string(croot.join(USED_FILE)).ok()
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default()
}

/// Record that the cache folder `cache_dir` (inside its cache root) is used now (best effort).
pub fn mark_used(cache_dir: &Path) {
    let (Some(croot), Some(name)) = (cache_dir.parent(), cache_dir.file_name()) else { return };
    if !croot.is_dir() {
        return;
    }
    let mut used = read_used(croot);
    used.insert(name.to_string_lossy().into_owned(), serde_json::Value::String(chrono::Local::now().to_rfc3339()));
    let _ = std::fs::write(croot.join(USED_FILE), serde_json::to_string_pretty(&used).unwrap_or_default());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(p: &Path, n: usize) {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, vec![b'x'; n]).unwrap();
    }

    fn now() -> NaiveDateTime {
        NaiveDateTime::parse_from_str("2026-12-20 12:00:00", "%Y-%m-%d %H:%M:%S").unwrap()
    }

    #[test]
    fn sweep_strips_old_runs_and_keeps_reports() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path();
        // old, finished run with kept raw data and a video
        let old = root.join("20261201-100000-darner-standard");
        for f in ["data/run.json", "data/report.json", "data/events.jsonl", "data/stills/s1.png", "GTAVI-Bench x.html", "GTAVI-Bench x.png",
                  "frame-time-log.csv"] {
            write(&old.join(f), 10);
        }
        write(&old.join("data/frames.csv"), 1000);
        write(&old.join("data/frame-time-log-full.csv"), 200);
        write(&old.join("data/layer-data/victory.log"), 500);
        write(&old.join("data/video.mp4"), 3000);
        // old pinned run: the video stays
        let pinned = root.join("20261201-110000-darner-standard");
        write(&pinned.join("data/run.json"), 10);
        write(&pinned.join("data/video.mp4"), 3000);
        write(&pinned.join("pinned"), 0);
        // recent run: untouched
        let recent = root.join("20261218-100000-darner-standard");
        write(&recent.join("data/run.json"), 10);
        write(&recent.join("data/frames.csv"), 1000);
        // not a run folder (no record): untouched
        let other = root.join("20261201-090000-notes");
        write(&other.join("frames.csv"), 1000);
        // the cache folder: never a run
        write(&root.join("cache/standard/pipelines.bin"), 1000);

        // by default nothing goes, however old the run
        assert_eq!(sweep(root, &Policy::default(), now(), None), Sweep::default());
        assert!(old.join("data/frames.csv").is_file() && old.join("data/video.mp4").is_file());
        assert!(!root.join(LOG).exists());
        // set in config.toml: 7 days each
        let week = Policy { raw_days: 7.0, video_days: 7.0, ..Policy::default() };
        let s = sweep(root, &week, now(), None);
        assert_eq!((s.runs, s.files, s.bytes), (1, 4, 1000 + 200 + 500 + 3000), "{s:?}");
        for keep in ["data/run.json", "data/report.json", "data/events.jsonl", "data/stills/s1.png", "GTAVI-Bench x.html", "GTAVI-Bench x.png",
                  "frame-time-log.csv"] {
            assert!(old.join(keep).is_file(), "{keep}");
        }
        assert!(!old.join("data/frames.csv").exists() && !old.join("data/video.mp4").exists());
        // the measured pass's frame-time log stays beside the HTML; the whole capture's is raw
        assert!(!old.join("data/frame-time-log-full.csv").exists());
        assert!(!old.join("data/layer-data").exists(), "the emptied folder goes too");
        assert!(pinned.join("data/video.mp4").is_file());
        assert!(recent.join("data/frames.csv").is_file());
        assert!(other.join("frames.csv").is_file());
        assert!(root.join("cache/standard/pipelines.bin").is_file());
        let log = std::fs::read_to_string(root.join(LOG)).unwrap();
        assert!(log.contains("20261201-100000-darner-standard: removed 4 files"), "{log}");

        // the run going now is skipped; turned off, nothing happens
        write(&recent.join("data/frames.csv"), 1000);
        let late = NaiveDateTime::parse_from_str("2027-01-30 12:00:00", "%Y-%m-%d %H:%M:%S").unwrap();
        assert_eq!(sweep(root, &week, late, Some(recent.as_path())).runs, 0);
        assert_eq!(sweep(root, &Policy { enabled: false, ..week.clone() }, late, None), Sweep::default());
        assert_eq!(sweep(root, &week, late, None).runs, 1);
        assert!(!recent.join("data/frames.csv").exists());
    }

    #[test]
    fn cache_list_and_remove() {
        let t = tempfile::tempdir().unwrap();
        let croot = t.path();
        write(&croot.join("standard-darner/a.bin"), 100);
        write(&croot.join("standard-darner/sub/b.bin"), 50);
        write(&croot.join("home-darner/x"), 1);
        write(&croot.join("registry.json"), 5);
        let later = SystemTime::now() + std::time::Duration::from_secs(20 * 86_400);
        let mut v = cache_folders(croot, &["home-darner".to_string()], later);
        v.sort_by(|a, b| a.name.cmp(&b.name));
        assert_eq!(v.len(), 2, "files at the root are not caches");
        assert_eq!((v[0].name.as_str(), v[0].in_use), ("home-darner", true));
        assert_eq!((v[1].name.as_str(), v[1].bytes), ("standard-darner", 150));
        assert!(v[1].idle_days > 19.0);
        let old = rr::old_caches(&v, &Policy::default());
        assert_eq!(old.len(), 1);
        // a run start counts as use, without writing inside the cache
        mark_used(&croot.join("standard-darner"));
        assert!(!croot.join("standard-darner").join(USED_FILE).exists());
        let used = read_used(croot);
        assert!(used.get("standard-darner").and_then(|v| v.as_str()).and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok()).is_some());
        assert_eq!(remove_cache_folder(croot, "standard-darner"), Ok(150));
        assert!(!croot.join("standard-darner").exists());
        assert!(remove_cache_folder(croot, "..").is_err());
        assert!(remove_cache_folder(croot, "registry.json").is_err());
    }
}

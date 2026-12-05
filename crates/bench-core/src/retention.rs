// SPDX-License-Identifier: GPL-3.0-or-later
//! Disk retention (docs/DESIGN.md, "Disk use"): what the tool removes from old runs and which
//! shader caches it offers to remove. Pure decisions only; the app lists the folders, asks these
//! functions and deletes. Thresholds come from `[retention]` in config.toml:
//!
//! - `raw_days` (off unless set): a run older than this loses its raw files (frame logs, samplers,
//!   the port's own data folder, dumps). Its reports and pictures stay: the HTML, the result image,
//!   the mosaic, the frame-time log (`frame-time-log.csv`, PresentMon format), `report.json`,
//!   `summary.md`, `run.json`, `events.jsonl` and every still.
//! - `video_days` (off unless set): a run older than this loses its video, unless the run is pinned
//!   (a file named `pinned` or `pinned.txt` in the run folder).
//! - `cache_days` (14): a shader cache folder not used for this long is listed in the launcher's
//!   settings with a Remove button. Caches are never removed without that click.
//!
//! 0 turns a rule off. `enabled = false` turns the automatic removals off (the cache list stays).
//! By default nothing is removed automatically: a run's files are the user's records, so raw
//! files and videos go only when the user sets `raw_days` or `video_days` (owner's coordinator,
//! 2026-12-05: the 7-day defaults would delete run records without asking).

use chrono::NaiveDateTime;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The retention thresholds (`[retention]`).
#[derive(Clone, Debug, PartialEq)]
pub struct Policy {
    /// automatic removal of raw files and videos
    pub enabled: bool,
    /// days after which a run's raw files go (0: never, the default)
    pub raw_days: f64,
    /// days after which a run's video goes unless pinned (0: never, the default)
    pub video_days: f64,
    /// days without use after which a shader cache is offered for removal (0: never)
    pub cache_days: f64,
}

impl Default for Policy {
    fn default() -> Self {
        // raw files and videos stay unless config.toml sets a number of days; only the cache
        // list (which never removes anything by itself) has a default
        Policy { enabled: true, raw_days: 0.0, video_days: 0.0, cache_days: 14.0 }
    }
}

/// The policy from the tool configuration (`cfg["retention"]`); missing or unusable keys keep
/// their defaults, negative numbers count as 0 (off).
pub fn policy(cfg: &Value) -> Policy {
    let d = Policy::default();
    let r = &cfg["retention"];
    let days = |k: &str, def: f64| r[k].as_f64().map(|v| if v.is_finite() { v.max(0.0) } else { def }).unwrap_or(def);
    Policy {
        enabled: r["enabled"].as_bool().unwrap_or(d.enabled),
        raw_days: days("raw_days", d.raw_days),
        video_days: days("video_days", d.video_days),
        cache_days: days("cache_days", d.cache_days),
    }
}

/// The start time in a run folder's name (`20261204-102359-<port>-<scenario>...`), or None when the
/// name does not start with one (then the folder is not treated as a run).
pub fn run_started(name: &str) -> Option<NaiveDateTime> {
    let stamp = name.get(..15)?;
    if name.len() > 15 && !name[15..].starts_with('-') {
        return None;
    }
    NaiveDateTime::parse_from_str(stamp, "%Y%m%d-%H%M%S").ok()
}

/// Whole and fractional days from `start` to `now` (negative when `start` is in the future).
pub fn age_days(start: NaiveDateTime, now: NaiveDateTime) -> f64 {
    (now - start).num_seconds() as f64 / 86_400.0
}

/// Is this file name the run's pin (keeps its video past `video_days`)?
pub fn is_pin(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    n == "pinned" || n == "pinned.txt"
}

/// What retention does with one file of a run folder.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum FileKind {
    /// a report, a picture or the run's record: never removed
    Keep,
    /// the run's video and its markers: removed after `video_days` unless pinned
    Video,
    /// a raw file: removed after `raw_days`
    Raw,
}

/// Classify a file of a run folder by its path relative to the run folder ('/' or '\').
pub fn classify(rel: &str) -> FileKind {
    let name = rel.rsplit(['/', '\\']).next().unwrap_or(rel).to_ascii_lowercase();
    if name == "video.mp4" || name == "video-markers.json" {
        return FileKind::Video;
    }
    const KEEP_NAMES: [&str; 7] = ["report.json", "summary.md", "run.json", "events.jsonl", "report-problems.txt", ".gtavi-bench-raw",
        crate::pmlog::FILE];
    const KEEP_EXT: [&str; 6] = [".html", ".png", ".jpg", ".jpeg", ".webp", ".bmp"];
    if KEEP_NAMES.contains(&name.as_str()) || KEEP_EXT.iter().any(|e| name.ends_with(e)) || is_pin(&name) {
        return FileKind::Keep;
    }
    FileKind::Raw
}

/// What is known about one run folder.
#[derive(Clone, Debug, PartialEq)]
pub struct RunFacts {
    /// days since the run started (from its folder name)
    pub age_days: f64,
    /// a pin file is in the run folder
    pub pinned: bool,
    /// the run is the one going now (never touched)
    pub running: bool,
}

/// Which kinds of files go from one run folder.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RunPlan {
    pub remove_raw: bool,
    pub remove_video: bool,
}

impl RunPlan {
    pub fn removes(&self, kind: FileKind) -> bool {
        match kind {
            FileKind::Keep => false,
            FileKind::Raw => self.remove_raw,
            FileKind::Video => self.remove_video,
        }
    }
    pub fn any(&self) -> bool {
        self.remove_raw || self.remove_video
    }
}

fn past(age: f64, days: f64) -> bool {
    days > 0.0 && age >= days
}

/// The retention decision for one run folder.
pub fn plan_run(f: &RunFacts, p: &Policy) -> RunPlan {
    if !p.enabled || f.running || !f.age_days.is_finite() {
        return RunPlan::default();
    }
    RunPlan { remove_raw: past(f.age_days, p.raw_days), remove_video: !f.pinned && past(f.age_days, p.video_days) }
}

/// One folder of the cache root, as the launcher's "Old shader caches" list shows it.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct CacheFolder {
    /// the folder's name inside the cache root
    pub name: String,
    pub bytes: u64,
    /// days since anything in it was last written
    pub idle_days: f64,
    /// the cache the launcher's current port and scenario use (never listed)
    #[serde(default)]
    pub in_use: bool,
}

/// The cache folders to offer for removal: idle for `cache_days` or more and not in use, biggest
/// first. Empty when the rule is off.
pub fn old_caches(folders: &[CacheFolder], p: &Policy) -> Vec<CacheFolder> {
    let mut v: Vec<CacheFolder> = folders.iter().filter(|c| !c.in_use && past(c.idle_days, p.cache_days)).cloned().collect();
    v.sort_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.name.cmp(&b.name)));
    v
}

/// Is `name` a plain folder name inside the cache root (no separator, no `..`, not empty)? The
/// launcher's Remove button only ever deletes such a name under the cache root.
pub fn safe_child_name(name: &str) -> bool {
    !name.is_empty() && name != "." && name != ".." && !name.contains(['/', '\\', ':']) && name.trim() == name
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn t(s: &str) -> NaiveDateTime {
        NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M").unwrap()
    }

    #[test]
    fn policy_defaults_and_config() {
        assert_eq!(policy(&json!({})), Policy::default());
        let p = policy(&json!({"retention": {"raw_days": 3, "video_days": 0, "cache_days": 30.5, "enabled": false}}));
        assert_eq!(p, Policy { enabled: false, raw_days: 3.0, video_days: 0.0, cache_days: 30.5 });
        // a negative number is off, a string keeps the default
        let p = policy(&json!({"retention": {"raw_days": -1, "video_days": "x", "cache_days": "y"}}));
        assert_eq!((p.raw_days, p.video_days, p.cache_days), (0.0, 0.0, 14.0));
        // set days turn the removals on
        let p = policy(&json!({"retention": {"raw_days": 7, "video_days": 7}}));
        assert_eq!((p.enabled, p.raw_days, p.video_days), (true, 7.0, 7.0));
    }

    #[test]
    fn run_names() {
        assert_eq!(run_started("20261204-102359-darner-standard-portwatch-warmup"), Some(t("2026-12-04 10:23") + chrono::Duration::seconds(59)));
        assert!(run_started("20261204-102359").is_some());
        assert_eq!(run_started("cache"), None);
        assert_eq!(run_started("home-victory"), None);
        assert_eq!(run_started("20261204-1023590-x"), None);
        assert_eq!(run_started("2026120X-102359-x"), None);
        assert!((age_days(t("2026-12-01 12:00"), t("2026-12-08 12:00")) - 7.0).abs() < 1e-9);
    }

    #[test]
    fn files_are_classified() {
        for keep in ["report.json", "data/report.json", "data\\summary.md", "run.json", "data/events.jsonl",
                     "GTAVI-Bench 2026-12-04 darner.html", "GTAVI-Bench x.png", "GTAVI-Bench x-mosaic.jpg",
                     "data/stills/shot01.png", "data/stills/shot01.JPG", "pinned", "PINNED.txt", "data/report-problems.txt",
                     "frame-time-log.csv", "Frame-Time-Log.csv"] {
            assert_eq!(classify(keep), FileKind::Keep, "{keep}");
        }
        for vid in ["data/video.mp4", "video.mp4", "data/video-markers.json"] {
            assert_eq!(classify(vid), FileKind::Video, "{vid}");
        }
        for raw in ["data/frames.csv", "procmem.csv", "data/layer-data/victory.log", "data/stdout.txt", "host.csv",
                    "data/layer-data/saves/SGTA50000", "crash.dmp", "data/gpuengine.csv", "data/presents.etl",
                    "data/frame-time-log-full.csv", "data/presents.csv", "data/presentmon.csv"] {
            assert_eq!(classify(raw), FileKind::Raw, "{raw}");
        }
    }

    #[test]
    fn run_plans() {
        // the default removes nothing, however old the run
        let d = Policy::default();
        assert_eq!((d.raw_days, d.video_days, d.cache_days), (0.0, 0.0, 14.0));
        assert!(!plan_run(&RunFacts { age_days: 10_000.0, pinned: false, running: false }, &d).any());
        // set in config.toml: 7 days each
        let p = Policy { raw_days: 7.0, video_days: 7.0, ..d.clone() };
        let f = |age: f64, pinned: bool, running: bool| plan_run(&RunFacts { age_days: age, pinned, running }, &p);
        assert_eq!(f(6.9, false, false), RunPlan::default());
        assert_eq!(f(7.0, false, false), RunPlan { remove_raw: true, remove_video: true });
        assert_eq!(f(30.0, true, false), RunPlan { remove_raw: true, remove_video: false });
        assert_eq!(f(30.0, false, true), RunPlan::default());
        assert_eq!(f(f64::NAN, false, false), RunPlan::default());
        // rules off one by one, then all
        let off = Policy { video_days: 0.0, ..p.clone() };
        assert_eq!(plan_run(&RunFacts { age_days: 99.0, pinned: false, running: false }, &off), RunPlan { remove_raw: true, remove_video: false });
        let off = Policy { enabled: false, ..p.clone() };
        assert!(!plan_run(&RunFacts { age_days: 99.0, pinned: false, running: false }, &off).any());
        // what a plan removes
        let plan = RunPlan { remove_raw: true, remove_video: false };
        assert!(plan.removes(FileKind::Raw) && !plan.removes(FileKind::Video) && !plan.removes(FileKind::Keep));
    }

    #[test]
    fn cache_list() {
        let c = |name: &str, bytes: u64, idle: f64, in_use: bool| CacheFolder { name: name.into(), bytes, idle_days: idle, in_use };
        let all = vec![c("standard", 5, 30.0, true), c("standard-darner", 10, 20.0, false), c("home-darner", 1, 3.0, false),
                       c("standard-longroad", 50, 14.0, false), c("standard-mandy", 50, 15.0, false)];
        let names: Vec<String> = old_caches(&all, &Policy::default()).into_iter().map(|c| c.name).collect();
        assert_eq!(names, ["standard-longroad", "standard-mandy", "standard-darner"]);
        assert!(old_caches(&all, &Policy { cache_days: 0.0, ..Policy::default() }).is_empty());
        // the list does not depend on `enabled` (it never removes anything by itself)
        assert_eq!(old_caches(&all, &Policy { enabled: false, ..Policy::default() }).len(), 3);
    }

    #[test]
    fn child_names() {
        assert!(safe_child_name("standard-darner"));
        for bad in ["", ".", "..", "a/b", "a\\b", "C:", " x", "..\\x"] {
            assert!(!safe_child_name(bad), "{bad}");
        }
    }
}

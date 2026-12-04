// SPDX-License-Identifier: GPL-3.0-or-later
//! Shorter waits in a shader warm-up pass (owner, 2026-12-04: "for still shots if we know no more
//! shaders are being built can we just move on to the next shot?"; "just reduce the settling
//! time"). A warm-up pass has no measured numbers to protect, so three waits shrink:
//!
//! - the world-entry settle (first world frame to ready) is capped ([`SkipCfg::world_settle_cap_s`],
//!   10 s); the existing gate still ends it earlier when the scene is already settled;
//! - each unmeasured hold of the path (settle, transition) is shortened to a share of its planned
//!   length with a floor ([`SkipCfg::settle_factor`], [`SkipCfg::settle_min_s`]: the 14 s swamp
//!   settle becomes 7 s, a 4 s one 2 s);
//! - a still shot (a hold, the camera not moving) ends as soon as the layer has made no pipeline
//!   for [`SkipCfg::still_quiet_s`] (2 s) and none is being made ([`still_quiet`]). A layer with no
//!   compile signal keeps the shot's full length; a moving shot always does.
//!
//! A measured pass never takes any of it ([`SkipCfg::for_pass`]): its timing is the path's fixed
//! length.

use serde_json::Value;

pub const DEFAULT_WORLD_SETTLE_CAP_S: f64 = 10.0;
pub const DEFAULT_SETTLE_FACTOR: f64 = 0.5;
pub const DEFAULT_SETTLE_MIN_S: f64 = 2.0;
pub const DEFAULT_STILL_QUIET_S: f64 = 2.0;
/// The compile signal is current when its newest observation is at most this old.
pub const SIGNAL_STALE_S: f64 = 15.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SkipCfg {
    /// A warm-up's world-entry settle ends after this long at most; 0 or less: no cap.
    pub world_settle_cap_s: f64,
    /// A warm-up's unmeasured hold keeps this share of its planned length (1 or more: all of it).
    pub settle_factor: f64,
    /// ... but at least this many seconds (never more than planned).
    pub settle_min_s: f64,
    /// A warm-up's still shot ends after this long without a pipeline made; 0 or less: never early.
    pub still_quiet_s: f64,
}

impl Default for SkipCfg {
    fn default() -> Self {
        SkipCfg { world_settle_cap_s: DEFAULT_WORLD_SETTLE_CAP_S, settle_factor: DEFAULT_SETTLE_FACTOR, settle_min_s: DEFAULT_SETTLE_MIN_S,
                  still_quiet_s: DEFAULT_STILL_QUIET_S }
    }
}

impl SkipCfg {
    /// From the config's `[warmup]` table (`world_settle_cap_s`, `settle_factor`, `settle_min_s`,
    /// `still_quiet_s`); a missing or invalid value is the default.
    pub fn from_config(cfg: &Value) -> SkipCfg {
        let d = SkipCfg::default();
        let get = |k: &str, def: f64| cfg["warmup"][k].as_f64().filter(|v| v.is_finite()).unwrap_or(def);
        SkipCfg { world_settle_cap_s: get("world_settle_cap_s", d.world_settle_cap_s), settle_factor: get("settle_factor", d.settle_factor).max(0.0),
                  settle_min_s: get("settle_min_s", d.settle_min_s).max(0.0), still_quiet_s: get("still_quiet_s", d.still_quiet_s) }
    }

    /// What applies in this pass: a measured pass gets nothing shortened.
    pub fn for_pass(self, warmup_pass: bool) -> Option<SkipCfg> {
        warmup_pass.then_some(self)
    }

    /// The world-entry settle's cap, if any.
    pub fn world_cap(&self) -> Option<f64> {
        (self.world_settle_cap_s > 0.0).then_some(self.world_settle_cap_s)
    }

    /// How long an unmeasured hold of `planned_s` is kept: `factor` of it, at least `min`, at most all of it.
    pub fn settle_kept_s(&self, planned_s: f64) -> f64 {
        let planned = planned_s.max(0.0);
        (planned * self.settle_factor).max(self.settle_min_s).min(planned)
    }
}

/// Whether a path segment is an unmeasured hold that [`SkipCfg::settle_kept_s`] shortens: the camera
/// jumps there and the view settles (role `settle`, or a `transition`); not a measured shot, a move
/// or a scouting step.
pub fn is_settle_hold(role: &str, measured: bool, moving: bool) -> bool {
    !measured && !moving && (role == "settle" || role == "transition")
}

/// Whether a segment is a still shot that may end early: a measure-role hold (the camera is not moving).
pub fn is_still_shot(role: &str, moving: bool) -> bool {
    role == "measure" && !moving
}

/// Whether a path segment (its JSON) moves the camera.
pub fn segment_moves(seg: &Value) -> bool {
    seg["kind"] == "move" || seg.get("keyframes").is_some_and(|k| !k.is_null())
}

/// The seconds of a path's planned length that shortened settles skip (the first estimate of a
/// warm-up's saving, before a shortened pass has been learned).
pub fn settle_saving_s(segments: &[Value], cfg: &SkipCfg) -> f64 {
    segments.iter().filter(|s| is_settle_hold(s["role"].as_str().unwrap_or(""), s["measured"].as_bool().unwrap_or(false), segment_moves(s)))
        .map(|s| {
            let d = s["duration_s"].as_f64().unwrap_or(0.0);
            (d - cfg.settle_kept_s(d)).max(0.0)
        }).sum()
}

/// What the layer's compile signal has shown, in host seconds: the newest observation and the newest
/// one that saw pipelines being made or newly made. None: the layer gives no signal (yet).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Activity {
    pub last_seen_s: Option<f64>,
    pub last_active_s: Option<f64>,
}

/// Whether a still shot that started at `seg_start_s` may end at `now_s`: the signal is current,
/// and from the shot's start to its newest observation no pipeline was being made or newly made for
/// at least `quiet_s`. Observations from before the shot count for nothing.
pub fn still_quiet(a: &Activity, seg_start_s: f64, now_s: f64, quiet_s: f64) -> bool {
    if quiet_s <= 0.0 {
        return false;
    }
    let Some(seen) = a.last_seen_s else { return false };
    if now_s - seen > SIGNAL_STALE_S || seen <= seg_start_s {
        return false;
    }
    let from = a.last_active_s.filter(|t| *t > seg_start_s).unwrap_or(seg_start_s);
    seen - from >= quiet_s
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn config_defaults_and_overrides() {
        assert_eq!(SkipCfg::from_config(&json!({})), SkipCfg::default());
        let c = SkipCfg::from_config(&json!({"warmup": {"world_settle_cap_s": 5.0, "settle_factor": 0.25, "settle_min_s": 1.0, "still_quiet_s": 2.0}}));
        assert_eq!((c.world_settle_cap_s, c.settle_factor, c.settle_min_s, c.still_quiet_s), (5.0, 0.25, 1.0, 2.0));
        assert_eq!(SkipCfg::from_config(&json!({"warmup": {"world_settle_cap_s": "x"}})).world_settle_cap_s, 10.0);
        assert_eq!(SkipCfg { world_settle_cap_s: 0.0, ..SkipCfg::default() }.world_cap(), None);
    }

    #[test]
    fn a_measured_pass_never_shortens() {
        assert!(SkipCfg::default().for_pass(false).is_none());
        assert!(SkipCfg::default().for_pass(true).is_some());
    }

    #[test]
    fn settles_are_halved_with_a_floor() {
        let c = SkipCfg::default();
        assert_eq!(c.settle_kept_s(14.0), 7.0, "the swamp settle");
        assert_eq!(c.settle_kept_s(4.0), 2.0);
        assert_eq!(c.settle_kept_s(2.0), 2.0, "the floor is never more than planned");
        assert_eq!(c.settle_kept_s(1.0), 1.0);
        assert_eq!(c.settle_kept_s(15.0), 7.5);
        assert_eq!(c.settle_kept_s(8.0), 4.0, "the outdoor transition");
        assert_eq!(SkipCfg { settle_factor: 1.0, ..c }.settle_kept_s(14.0), 14.0, "factor 1 keeps all");
    }

    #[test]
    fn which_segments_shorten_or_end_early() {
        assert!(is_settle_hold("settle", false, false));
        assert!(is_settle_hold("transition", false, false));
        assert!(!is_settle_hold("measure", true, false));
        assert!(!is_settle_hold("scout", false, false));
        assert!(!is_settle_hold("settle", false, true), "a moving segment keeps its length");
        assert!(is_still_shot("measure", false));
        assert!(!is_still_shot("measure", true), "a moving shot keeps its full length");
        assert!(!is_still_shot("settle", false));
    }

    #[test]
    fn the_standard_paths_settles_save_time() {
        let segs = vec![
            json!({"role": "settle", "kind": "hold", "measured": false, "duration_s": 2.0}),
            json!({"role": "measure", "kind": "move", "measured": true, "duration_s": 16.0, "keyframes": []}),
            json!({"role": "transition", "kind": "hold", "measured": false, "duration_s": 8.0}),
            json!({"role": "settle", "kind": "hold", "measured": false, "duration_s": 14.0}),
            json!({"role": "settle", "kind": "hold", "measured": false, "duration_s": 4.0}),
            json!({"role": "measure", "kind": "hold", "measured": true, "duration_s": 16.0}),
        ];
        // 2 -> 2 (0), 8 -> 4 (4), 14 -> 7 (7), 4 -> 2 (2)
        assert_eq!(settle_saving_s(&segs, &SkipCfg::default()), 13.0);
    }

    #[test]
    fn a_still_ends_after_a_quiet_window() {
        let q = 3.0;
        // no signal: never
        assert!(!still_quiet(&Activity::default(), 100.0, 200.0, q));
        // seen only before the shot: not yet
        assert!(!still_quiet(&Activity { last_seen_s: Some(99.0), last_active_s: None }, 100.0, 101.0, q));
        // quiet since the start, seen 2 s in: not long enough
        assert!(!still_quiet(&Activity { last_seen_s: Some(102.0), last_active_s: None }, 100.0, 102.0, q));
        // seen 3 s in with nothing made: ends
        assert!(still_quiet(&Activity { last_seen_s: Some(103.0), last_active_s: None }, 100.0, 103.0, q));
        // pipelines made at 102, seen again at 104: only 2 s quiet since
        assert!(!still_quiet(&Activity { last_seen_s: Some(104.0), last_active_s: Some(102.0) }, 100.0, 104.0, q));
        assert!(still_quiet(&Activity { last_seen_s: Some(105.0), last_active_s: Some(102.0) }, 100.0, 105.0, q));
        // activity from before the shot does not count against it
        assert!(still_quiet(&Activity { last_seen_s: Some(103.5), last_active_s: Some(98.0) }, 100.0, 103.5, q));
        // a stale signal (the log stopped): keep the shot
        assert!(!still_quiet(&Activity { last_seen_s: Some(110.0), last_active_s: None }, 100.0, 126.0, q));
        // quiet_s 0: never early
        assert!(!still_quiet(&Activity { last_seen_s: Some(110.0), last_active_s: None }, 100.0, 110.0, 0.0));
    }
}

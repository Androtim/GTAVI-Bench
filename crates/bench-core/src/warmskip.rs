// SPDX-License-Identifier: GPL-3.0-or-later
//! Shorter waits in a shader warm-up pass (owner, 2026-12-04: "for still shots if we know no more
//! shaders are being built can we just move on to the next shot?"; "just reduce the settling
//! time"; then "can u make improvements on the cache warming run speed if nothing is getting
//! compiled for a few s"). A warm-up pass has no measured numbers to protect; it only has to show
//! the port every view the measured route will show, long enough for it to make those pipelines.
//! These waits shrink:
//!
//! - **World entry.** The world counts as reached after [`SkipCfg::world_stable_s`] (3 s) of drawn
//!   world instead of the measured pass's 15 s, and the settle ends once nothing has been made for
//!   [`SkipCfg::world_quiet_s`] (1 s) after that ([`quiet_for`]); it is capped
//!   ([`SkipCfg::world_settle_cap_s`], 10 s).
//! - **Stream gates before a still shot** end once [`SkipCfg::gate_min_s`] (5 s) have passed since
//!   the jump and nothing has been made for [`SkipCfg::gate_quiet_s`] (2 s) ([`gate_may_end`]).
//!   The world streams in after a jump and its compiles come in bursts 3-20 s after it (Darner's
//!   per-frame log, 2026-12-04), so a shorter wait loses pipelines; the gate's own rule (draws
//!   steady, 20 s at most) still ends it when that comes first. A gate before a moving shot keeps
//!   its rule: the moving shots are where the measured pass still compiled after a warm-up.
//! - Each unmeasured **hold** of the path (settle, transition) is shortened to a share of its
//!   planned length with a floor ([`SkipCfg::settle_factor`], [`SkipCfg::settle_min_s`]: the 14 s
//!   swamp settle becomes 7 s, a 4 s one 2 s).
//! - A **still shot** (a hold, the camera not moving) ends as soon as the port has made no
//!   pipeline for [`SkipCfg::still_quiet_s`] (2 s) and none is being made ([`still_quiet`]).
//! - A **moving shot** plays its camera path [`SkipCfg::move_fast_rate`] (2x) faster while nothing
//!   has been made for [`SkipCfg::move_quiet_s`] (1 s), and at 1x again as soon as a pipeline is
//!   made or being made ([`move_rate`]). Every view of the path is still visited; none is skipped.
//!
//! A port with no compile signal keeps every gate, shot and move at its full length. A measured
//! pass never takes any of it ([`SkipCfg::for_pass`]): its timing is the path's fixed length.
//!
//! The compile signal is the stats line's "(N being made)" (every 5 s) or a per-frame log's pipe
//! columns. The ports' cache files are no faster signal: VIctory-family ports append their pipeline
//! book only for pipelines never seen before (every 2 s) and save the compiled library every 180 s
//! and at exit, so a compile of a known pipeline leaves no trace on disk while the game runs.

use serde_json::Value;

pub const DEFAULT_WORLD_SETTLE_CAP_S: f64 = 10.0;
pub const DEFAULT_SETTLE_FACTOR: f64 = 0.5;
pub const DEFAULT_SETTLE_MIN_S: f64 = 2.0;
pub const DEFAULT_STILL_QUIET_S: f64 = 2.0;
pub const DEFAULT_WORLD_STABLE_S: f64 = 3.0;
pub const DEFAULT_WORLD_QUIET_S: f64 = 1.0;
pub const DEFAULT_GATE_MIN_S: f64 = 5.0;
pub const DEFAULT_GATE_QUIET_S: f64 = 2.0;
pub const DEFAULT_MOVE_FAST_RATE: f64 = 2.0;
pub const DEFAULT_MOVE_QUIET_S: f64 = 1.0;
/// The fastest a moving shot is played, whatever the config says.
pub const MAX_MOVE_RATE: f64 = 8.0;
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
    /// A warm-up reaches the world after this long with the world drawn (the measured pass: the
    /// navigation's `world_stable_s`, 15 s); 0 or less: as the measured pass.
    pub world_stable_s: f64,
    /// A warm-up's world-entry settle ends once nothing has been made for this long; 0 or less: not early.
    pub world_quiet_s: f64,
    /// A warm-up's stream gate before a still shot may end this long after the jump at the earliest...
    pub gate_min_s: f64,
    /// ... once nothing has been made for this long; 0 or less: the gate keeps its own rule.
    pub gate_quiet_s: f64,
    /// A warm-up's moving shot plays this many times faster while quiet; 1 or less: never faster.
    pub move_fast_rate: f64,
    /// ... after nothing has been made for this long.
    pub move_quiet_s: f64,
}

impl Default for SkipCfg {
    fn default() -> Self {
        SkipCfg { world_settle_cap_s: DEFAULT_WORLD_SETTLE_CAP_S, settle_factor: DEFAULT_SETTLE_FACTOR, settle_min_s: DEFAULT_SETTLE_MIN_S,
                  still_quiet_s: DEFAULT_STILL_QUIET_S, world_stable_s: DEFAULT_WORLD_STABLE_S, world_quiet_s: DEFAULT_WORLD_QUIET_S,
                  gate_min_s: DEFAULT_GATE_MIN_S, gate_quiet_s: DEFAULT_GATE_QUIET_S, move_fast_rate: DEFAULT_MOVE_FAST_RATE, move_quiet_s: DEFAULT_MOVE_QUIET_S }
    }
}

impl SkipCfg {
    /// From the config's `[warmup]` table (`world_settle_cap_s`, `settle_factor`, `settle_min_s`,
    /// `still_quiet_s`, `world_stable_s`, `world_quiet_s`, `gate_min_s`, `gate_quiet_s`,
    /// `move_fast_rate`, `move_quiet_s`); a missing or invalid value is the default.
    pub fn from_config(cfg: &Value) -> SkipCfg {
        let d = SkipCfg::default();
        let get = |k: &str, def: f64| cfg["warmup"][k].as_f64().filter(|v| v.is_finite()).unwrap_or(def);
        SkipCfg { world_settle_cap_s: get("world_settle_cap_s", d.world_settle_cap_s), settle_factor: get("settle_factor", d.settle_factor).max(0.0),
                  settle_min_s: get("settle_min_s", d.settle_min_s).max(0.0), still_quiet_s: get("still_quiet_s", d.still_quiet_s),
                  world_stable_s: get("world_stable_s", d.world_stable_s), world_quiet_s: get("world_quiet_s", d.world_quiet_s),
                  gate_min_s: get("gate_min_s", d.gate_min_s).max(0.0), gate_quiet_s: get("gate_quiet_s", d.gate_quiet_s),
                  move_fast_rate: get("move_fast_rate", d.move_fast_rate).clamp(1.0, MAX_MOVE_RATE), move_quiet_s: get("move_quiet_s", d.move_quiet_s).max(0.0) }
    }

    /// The warm-up's world-entry stability (seconds of drawn world), if shorter than `measured_s`.
    pub fn world_stable(&self, measured_s: f64) -> Option<f64> {
        (self.world_stable_s > 0.0 && self.world_stable_s < measured_s).then_some(self.world_stable_s)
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

/// How long a segment of `planned_s` takes in a warm-up while nothing is being compiled (the skip
/// rules at full effect): a hold keeps [`SkipCfg::settle_kept_s`], a moving shot plays at
/// [`SkipCfg::move_fast_rate`], a still shot ends after [`SkipCfg::still_quiet_s`]; anything else
/// takes its planned length. The warm-up's time left at its quiet pace ([`crate::warmprog::RoutePlan`]).
pub fn quiet_len_s(cfg: &SkipCfg, role: &str, measured: bool, moving: bool, planned_s: f64) -> f64 {
    let d = if planned_s.is_finite() { planned_s.max(0.0) } else { 0.0 };
    if is_settle_hold(role, measured, moving) {
        cfg.settle_kept_s(d)
    } else if moving && role == "measure" && cfg.move_fast_rate > 1.0 {
        d / cfg.move_fast_rate
    } else if is_still_shot(role, moving) && cfg.still_quiet_s > 0.0 {
        d.min(cfg.still_quiet_s)
    } else {
        d
    }
}

/// The seconds of a path's planned length a warm-up skips when nothing is compiling ([`quiet_len_s`]).
pub fn quiet_saving_s(segments: &[Value], cfg: &SkipCfg) -> f64 {
    segments.iter().map(|s| {
        let d = s["duration_s"].as_f64().unwrap_or(0.0).max(0.0);
        (d - quiet_len_s(cfg, s["role"].as_str().unwrap_or(""), s["measured"].as_bool().unwrap_or(false), segment_moves(s), d)).max(0.0)
    }).sum()
}

/// What the port's compile signal has shown, in host seconds: the newest observation and the newest
/// one that saw pipelines being made or newly made. None: the port gives no signal (yet).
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

/// Whether the compile signal has been quiet for `quiet_s` since `from_s` at `now_s`: it is current,
/// it has an observation after `from_s`, and from `from_s` (or the newest activity after it) to
/// that newest observation no pipeline was being made or newly made for at least `quiet_s`.
pub fn quiet_for(a: &Activity, from_s: f64, now_s: f64, quiet_s: f64) -> bool {
    still_quiet(a, from_s, now_s, quiet_s)
}

/// Whether a warm-up's stream gate (before a still shot) that jumped at `t_move` may end at `now_s`:
/// at least `gate_min_s` since the jump and nothing made for `gate_quiet_s`.
pub fn gate_may_end(c: &SkipCfg, a: &Activity, t_move: f64, now_s: f64) -> bool {
    c.gate_quiet_s > 0.0 && now_s - t_move >= c.gate_min_s && quiet_for(a, t_move, now_s, c.gate_quiet_s)
}

/// The rate a warm-up's moving shot that started at `seg_start_s` plays at `now_s`: fast while the
/// signal has been quiet for `move_quiet_s` since the shot's start or the newest activity, else 1.
pub fn move_rate(c: &SkipCfg, a: &Activity, seg_start_s: f64, now_s: f64) -> f64 {
    if c.move_fast_rate > 1.0 && quiet_for(a, seg_start_s, now_s, c.move_quiet_s.max(0.001)) {
        c.move_fast_rate.min(MAX_MOVE_RATE)
    } else {
        1.0
    }
}

/// Whether a warm-up's world-entry settle may end at `now_s` (the world detected at `detected_s`):
/// nothing made for `world_quiet_s` since.
pub fn world_quiet(c: &SkipCfg, a: &Activity, detected_s: f64, now_s: f64) -> bool {
    c.world_quiet_s > 0.0 && quiet_for(a, detected_s, now_s, c.world_quiet_s)
}

/// A recorded warm-up, for [`replay`]: the compile observations (host time, pipelines being made
/// or newly made) and the parts the rules act on, on the recorded clock.
#[derive(Debug, Clone, Default, serde::Deserialize, serde::Serialize)]
pub struct Recorded {
    /// (host time, active) of every compile observation (stats line or per-frame row).
    pub obs: Vec<(f64, bool)>,
    /// The first world frame and when the measured-pass rule detected it.
    pub world_t: Option<f64>,
    pub world_detected_t: Option<f64>,
    /// The end of the world-entry settle (ready).
    pub ready_t: Option<f64>,
    /// Stream gates before still shots: (jump, recorded end).
    pub still_gates: Vec<(f64, f64)>,
    /// Moving shots: (start, planned length), played at 1x.
    pub moves: Vec<(f64, f64)>,
}

/// What [`replay`] predicts the rules save, in seconds, per part.
#[derive(Debug, Clone, Copy, Default, PartialEq, serde::Serialize)]
pub struct Saving {
    pub world_s: f64,
    pub gates_s: f64,
    pub gates_cut: u32,
    pub moves_s: f64,
}

impl Saving {
    pub fn total_s(&self) -> f64 {
        self.world_s + self.gates_s + self.moves_s
    }
}

/// The activity a [`Recorded`] warm-up's signal had shown at `t`.
pub fn activity_at(obs: &[(f64, bool)], t: f64) -> Activity {
    let mut a = Activity::default();
    for &(ot, act) in obs.iter().filter(|o| o.0 <= t) {
        a.last_seen_s = Some(a.last_seen_s.map_or(ot, |l: f64| l.max(ot)));
        if act {
            a.last_active_s = Some(a.last_active_s.map_or(ot, |l: f64| l.max(ot)));
        }
    }
    a
}

/// Replay `rec` under `c` on its own clock: each part is judged from the observations of its own
/// time (what the run would have seen then), independently of the others, against the earlier
/// shortcuts (the world settle capped at `world_settle_cap_s` after detection, gates and moves at
/// their recorded lengths). The world-entry part
/// assumes a stats-line port: the world is detected at the first observation `world_stable_s`
/// after the first world frame.
pub fn replay(rec: &Recorded, c: &SkipCfg) -> Saving {
    let mut s = Saving::default();
    let times: Vec<f64> = rec.obs.iter().map(|o| o.0).collect();
    // the first observation at or after t where `ok` holds
    let first = |from: f64, to: f64, ok: &dyn Fn(f64) -> bool| times.iter().copied().filter(|t| *t >= from && *t <= to).find(|t| ok(*t));
    if let (Some(w), Some(det), Some(ready)) = (rec.world_t, rec.world_detected_t, rec.ready_t) {
        let stable = c.world_stable(f64::INFINITY).unwrap_or(det - w);
        let new_det = first(w + stable, det, &|_| true).unwrap_or(det).min(det);
        let cap = c.world_cap().map(|x| new_det + x).unwrap_or(f64::INFINITY);
        let quiet_end = first(new_det, ready.max(new_det + 60.0), &|t| world_quiet(c, &activity_at(&rec.obs, t), new_det, t));
        let new_ready = quiet_end.unwrap_or(f64::INFINITY).min(cap).min(new_det + (ready - det).max(0.0));
        // against the earlier shortcuts: the recorded settle, capped as they cap it
        let before = ready.min(c.world_cap().map(|x| det + x).unwrap_or(f64::INFINITY));
        s.world_s = (before - new_ready).max(0.0);
    }
    for &(jump, end) in &rec.still_gates {
        if let Some(t) = first(jump, end, &|t| gate_may_end(c, &activity_at(&rec.obs, t), jump, t)) {
            if t < end {
                s.gates_s += end - t;
                s.gates_cut += 1;
            }
        }
    }
    for &(start, len) in &rec.moves {
        // the path's progress at the rate the signal allowed, in 0.25 s steps (the runner's)
        let (mut t, mut p) = (start, 0.0);
        while p < len {
            let r = move_rate(c, &activity_at(&rec.obs, t), start, t);
            let step = (0.25f64).min((len - p) / r);
            p += step * r;
            t += step;
        }
        s.moves_s += (len - (t - start)).max(0.0);
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quiet_pace_of_a_route() {
        let c = SkipCfg::default();
        // a hold keeps its share, a move plays faster, a still shot ends after its quiet time
        assert_eq!(quiet_len_s(&c, "settle", false, false, 10.0), c.settle_kept_s(10.0));
        assert!((quiet_len_s(&c, "measure", true, true, 40.0) - 40.0 / c.move_fast_rate).abs() < 1e-9);
        assert_eq!(quiet_len_s(&c, "measure", true, false, 60.0), 60.0_f64.min(c.still_quiet_s));
        let segs = vec![serde_json::json!({"role": "measure", "measured": true, "duration_s": 40.0, "kind": "move"}),
                        serde_json::json!({"role": "settle", "measured": false, "duration_s": 10.0})];
        let saved = quiet_saving_s(&segs, &c);
        assert!((saved - ((40.0 - 40.0 / c.move_fast_rate) + (10.0 - c.settle_kept_s(10.0)))).abs() < 1e-9, "{saved}");
    }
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

    fn act(seen: f64, active: Option<f64>) -> Activity {
        Activity { last_seen_s: Some(seen), last_active_s: active }
    }

    #[test]
    fn new_keys_default_and_override() {
        let d = SkipCfg::default();
        assert_eq!((d.world_stable_s, d.world_quiet_s, d.gate_min_s, d.gate_quiet_s, d.move_fast_rate, d.move_quiet_s), (3.0, 1.0, 5.0, 2.0, 2.0, 1.0));
        let c = SkipCfg::from_config(&json!({"warmup": {"world_stable_s": 2.0, "world_quiet_s": 0.5, "gate_min_s": 4.0, "gate_quiet_s": 3.0,
                                                          "move_fast_rate": 3.0, "move_quiet_s": 2.0}}));
        assert_eq!((c.world_stable_s, c.world_quiet_s, c.gate_min_s, c.gate_quiet_s, c.move_fast_rate, c.move_quiet_s), (2.0, 0.5, 4.0, 3.0, 3.0, 2.0));
        assert_eq!(SkipCfg::from_config(&json!({"warmup": {"move_fast_rate": 50.0}})).move_fast_rate, MAX_MOVE_RATE);
        assert_eq!(SkipCfg::from_config(&json!({"warmup": {"move_fast_rate": 0.2}})).move_fast_rate, 1.0);
        assert_eq!(d.world_stable(15.0), Some(3.0));
        assert_eq!(d.world_stable(2.0), None, "never longer than the measured pass's");
        assert_eq!(SkipCfg { world_stable_s: 0.0, ..d }.world_stable(15.0), None);
    }

    #[test]
    fn a_gate_ends_after_its_minimum_and_a_quiet_window() {
        let c = SkipCfg::default();
        // jumped at 100: quiet line at 103 is before the 5 s minimum
        assert!(!gate_may_end(&c, &act(103.0, None), 100.0, 103.0));
        // a quiet line at 105.5, nothing made since the jump: ends
        assert!(gate_may_end(&c, &act(105.5, None), 100.0, 105.5));
        // made at 104.5, seen quiet at 105.5: only 1 s quiet
        assert!(!gate_may_end(&c, &act(105.5, Some(104.5)), 100.0, 105.5));
        assert!(gate_may_end(&c, &act(106.5, Some(104.5)), 100.0, 106.5));
        // no observation since the jump: keeps waiting
        assert!(!gate_may_end(&c, &act(99.0, None), 100.0, 108.0));
        // no signal at all: the gate keeps its own rule
        assert!(!gate_may_end(&c, &Activity::default(), 100.0, 130.0));
        // gate_quiet_s 0: off
        assert!(!gate_may_end(&SkipCfg { gate_quiet_s: 0.0, ..c }, &act(110.0, None), 100.0, 110.0));
    }

    #[test]
    fn a_moving_shot_speeds_up_when_quiet_and_slows_on_compiles() {
        let c = SkipCfg::default();
        // started at 100, nothing seen since: 1x
        assert_eq!(move_rate(&c, &act(99.0, None), 100.0, 100.5), 1.0);
        // a quiet observation 1 s in: 2x
        assert_eq!(move_rate(&c, &act(101.0, None), 100.0, 101.0), 2.0);
        // compiles seen at 103: back to 1x
        assert_eq!(move_rate(&c, &act(103.0, Some(103.0)), 100.0, 103.2), 1.0);
        // quiet again for 1 s after them: 2x
        assert_eq!(move_rate(&c, &act(104.0, Some(103.0)), 100.0, 104.0), 2.0);
        // the signal stopped (stale): 1x
        assert_eq!(move_rate(&c, &act(104.0, None), 100.0, 104.0 + SIGNAL_STALE_S + 1.0), 1.0);
        // no signal: 1x; rate 1 configured: 1x
        assert_eq!(move_rate(&c, &Activity::default(), 100.0, 120.0), 1.0);
        assert_eq!(move_rate(&SkipCfg { move_fast_rate: 1.0, ..c }, &act(110.0, None), 100.0, 110.0), 1.0);
    }

    #[test]
    fn the_world_settle_ends_once_quiet() {
        let c = SkipCfg::default();
        assert!(!world_quiet(&c, &act(100.5, None), 100.0, 100.5));
        assert!(world_quiet(&c, &act(101.0, None), 100.0, 101.0));
        assert!(!world_quiet(&c, &act(101.0, Some(101.0)), 100.0, 101.0));
        assert!(!world_quiet(&SkipCfg { world_quiet_s: 0.0, ..c }, &act(110.0, None), 100.0, 110.0));
    }

    #[test]
    fn replay_of_a_small_recording() {
        // stats lines every 5 s from 0; compiles at 20 and 25 only
        let obs: Vec<(f64, bool)> = (0..20).map(|i| (i as f64 * 5.0, i == 4 || i == 5)).collect();
        let rec = Recorded {
            obs: obs.clone(), world_t: Some(0.0), world_detected_t: Some(15.0), ready_t: Some(20.0),
            // gate jumped at 30, the recorded gate ran to 50: a quiet line at 35 (5 s in, 10 s after the last compile at 25)
            still_gates: vec![(30.0, 50.0)],
            // a 20 s move from 60: quiet throughout, 2x from the first line 1 s in (65)
            moves: vec![(60.0, 20.0)],
        };
        let s = replay(&rec, &SkipCfg::default());
        assert_eq!((s.gates_cut, s.gates_s), (1, 15.0));
        // 60..65 at 1x (5 s of path), then 2x: 15 s of path in 7.5 s => 12.5 s played, 7.5 saved
        assert!((s.moves_s - 7.5).abs() < 1e-9, "{s:?}");
        // detected at the first line 3 s after the world (5), quiet 1 s later: line at 10; ready was at 20
        assert!((s.world_s - 10.0).abs() < 1e-9, "{s:?}");
        // nothing changes with every rule off
        let off = SkipCfg { world_stable_s: 0.0, world_quiet_s: 0.0, gate_quiet_s: 0.0, move_fast_rate: 1.0, ..SkipCfg::default() };
        assert_eq!(replay(&rec, &off).total_s(), 0.0);
    }
}

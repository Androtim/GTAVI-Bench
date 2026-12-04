// SPDX-License-Identifier: GPL-3.0-or-later
//! The streaming gate (docs/DESIGN.md, "Streaming focus"): after the camera and the title's
//! streaming focus jump to a far pose, the world streams in around it for some seconds. The gate
//! holds the timeline at that pose until the scene has settled, and the seconds it took are a
//! loading metric (`stream_settle_s`).
//!
//! "Settled" is read from what every layer can give: the draws per frame (per-frame log, else the
//! 5 s stats line) stop growing, no frame in the window is a streaming hitch, and no pipelines are
//! being made (when the layer says so). Pure: fed samples, asked for a verdict.

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SettleParams {
    /// The focus must move at least this far (metres, 3D) for a segment to be gated.
    pub min_move_m: f64,
    /// Never settled before this many seconds after the move.
    pub min_s: f64,
    /// The plateau is judged over this window (seconds, ending now).
    pub window_s: f64,
    /// Draws within the window may differ from the window's median by this fraction at most.
    pub draws_tol: f64,
    /// A frame this long (ms) inside the window means the scene is still streaming.
    pub hitch_ms: f64,
    /// Give up after this many seconds: the shot runs, flagged STREAM_NOT_SETTLED.
    pub timeout_s: f64,
}

impl Default for SettleParams {
    fn default() -> Self {
        // owner-play evidence, 2026-12-04: a 4 km jump showed map detail after 3-13 s and full
        // traffic after about 23 s, stable after 25 s
        SettleParams { min_move_m: 50.0, min_s: 3.0, window_s: 4.0, draws_tol: 0.05, hitch_ms: 100.0, timeout_s: 60.0 }
    }
}

impl SettleParams {
    /// From the config's `[stream]` table (missing keys keep their defaults).
    pub fn from_config(v: &Value) -> SettleParams {
        let d = SettleParams::default();
        let f = |k: &str, def: f64| v[k].as_f64().filter(|x| x.is_finite() && *x >= 0.0).unwrap_or(def);
        SettleParams {
            min_move_m: f("min_move_m", d.min_move_m),
            min_s: f("min_s", d.min_s),
            window_s: f("window_s", d.window_s).max(0.5),
            draws_tol: f("draws_tol", d.draws_tol),
            hitch_ms: f("hitch_ms", d.hitch_ms),
            timeout_s: f("timeout_s", d.timeout_s).max(1.0),
        }
    }
}

/// 3D distance between two world positions.
pub fn distance(a: [f32; 3], b: [f32; 3]) -> f64 {
    (0..3).map(|i| (a[i] as f64 - b[i] as f64).powi(2)).sum::<f64>().sqrt()
}

/// The verdict of a [`SettleDetector`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Verdict {
    /// Not yet: the reason (for the event log).
    Waiting(String),
    /// Settled at this host time.
    Settled(f64),
    /// Gave up at this host time.
    TimedOut(f64),
}

/// Fed frame samples (host time, draws, frame ms) and stats lines (host time, draws, pipelines
/// being made) after the move at `t_move`.
#[derive(Debug, Clone)]
pub struct SettleDetector {
    pub p: SettleParams,
    pub t_move: f64,
    frames: Vec<(f64, Option<f64>, Option<f64>)>,
    stats: Vec<(f64, Option<f64>, Option<i64>)>,
    pub max_draws: f64,
}

impl SettleDetector {
    pub fn new(p: SettleParams, t_move: f64) -> SettleDetector {
        SettleDetector { p, t_move, frames: vec![], stats: vec![], max_draws: 0.0 }
    }

    pub fn frame(&mut self, t: f64, draws: Option<f64>, frame_ms: Option<f64>) {
        if t >= self.t_move {
            if let Some(d) = draws {
                self.max_draws = self.max_draws.max(d);
            }
            self.frames.push((t, draws, frame_ms));
        }
    }

    pub fn stats_line(&mut self, t: f64, draws: Option<f64>, making: Option<i64>) {
        if t >= self.t_move {
            if let Some(d) = draws {
                self.max_draws = self.max_draws.max(d);
            }
            self.stats.push((t, draws, making));
        }
    }

    /// The verdict at host time `now`.
    pub fn verdict(&mut self, now: f64) -> Verdict {
        let p = self.p;
        let since = now - self.t_move;
        if since >= p.timeout_s {
            return Verdict::TimedOut(now);
        }
        if since < p.min_s.max(p.window_s) {
            return Verdict::Waiting(format!("{since:.1} s since the move"));
        }
        let lo = now - p.window_s;
        // keep only what the window and the next calls need
        self.frames.retain(|f| f.0 >= lo - 1.0);
        self.stats.retain(|s| s.0 >= lo - 10.0);
        let win: Vec<&(f64, Option<f64>, Option<f64>)> = self.frames.iter().filter(|f| f.0 >= lo).collect();
        if let Some(m) = win.iter().filter_map(|f| f.2).fold(None, |a: Option<f64>, x| Some(a.map_or(x, |a| a.max(x)))) {
            if m >= p.hitch_ms {
                return Verdict::Waiting(format!("a {m:.0} ms frame in the last {:.0} s", p.window_s));
            }
        }
        // pipelines being made: the latest stats line (its interval may be longer than the window)
        if let Some((_, _, Some(n))) = self.stats.iter().rev().find(|s| s.2.is_some()) {
            if *n > 0 {
                return Verdict::Waiting(format!("{n} pipelines being made"));
            }
        }
        let mut draws: Vec<f64> = win.iter().filter_map(|f| f.1).collect();
        if draws.len() < 4 {
            // no per-frame draws: the stats lines inside the window (each averages the interval
            // before it)
            draws = self.stats.iter().filter(|s| s.0 >= lo).filter_map(|s| s.1).collect();
            if draws.len() < 2 {
                // lines farther apart than the window: the last two since the move
                let all: Vec<f64> = self.stats.iter().filter_map(|s| s.1).collect();
                draws = all[all.len().saturating_sub(2)..].to_vec();
            }
            if draws.len() < 2 {
                // nothing tells the draws: the minimum time and the hitch check decide
                return if win.is_empty() && self.stats.is_empty() { Verdict::Waiting("no frame data yet".into()) } else { Verdict::Settled(now) };
            }
        }
        draws.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let med = draws[draws.len() / 2].max(1.0);
        if (med - draws[0]) / med > p.draws_tol || (draws[draws.len() - 1] - med) / med > p.draws_tol {
            return Verdict::Waiting(format!("draws still changing ({:.0}..{:.0} in {:.0} s)", draws[0], draws[draws.len() - 1], p.window_s));
        }
        Verdict::Settled(now)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feed(d: &mut SettleDetector, from: f64, to: f64, draws: impl Fn(f64) -> f64, ms: impl Fn(f64) -> f64) {
        let mut t = from;
        while t < to {
            d.frame(t, Some(draws(t)), Some(ms(t)));
            t += 1.0 / 60.0;
        }
    }

    #[test]
    fn settles_after_the_draws_plateau_and_the_hitches_end() {
        let p = SettleParams::default();
        let mut d = SettleDetector::new(p, 100.0);
        // draws grow for 12 s, a hitch at 109 s, then flat
        feed(&mut d, 100.0, 125.0, |t| if t < 112.0 { 2000.0 + (t - 100.0) * 300.0 } else { 5600.0 }, |t| if (109.0..109.1).contains(&t) { 250.0 } else { 16.0 });
        let mut settled = None;
        let mut t = 100.0;
        while t < 125.0 {
            // re-feeding is not needed: the detector keeps what it was given; ask at 4 Hz
            if let Verdict::Settled(at) = d.clone().verdict(t) {
                settled = Some(at);
                break;
            }
            t += 0.25;
        }
        let s = settled.expect("settles");
        // the hitch ends the wait no sooner than 113.1 s; the draws are within 5 % of their median
        // (5600) over the 4 s window from 115.07 s (the ramp passes 5320 at 111.07 s)
        assert!((115.0..=115.5).contains(&s), "settled at {s}");
    }

    #[test]
    fn times_out_while_draws_keep_changing() {
        let p = SettleParams { timeout_s: 10.0, ..Default::default() };
        let mut d = SettleDetector::new(p, 0.0);
        feed(&mut d, 0.0, 11.0, |t| 1000.0 + t * 500.0, |_| 16.0);
        assert!(matches!(d.clone().verdict(9.0), Verdict::Waiting(_)));
        assert_eq!(d.verdict(10.0), Verdict::TimedOut(10.0));
    }

    #[test]
    fn pipelines_being_made_hold_the_gate() {
        let mut d = SettleDetector::new(SettleParams::default(), 0.0);
        feed(&mut d, 0.0, 8.0, |_| 3000.0, |_| 16.0);
        d.stats_line(5.0, Some(3000.0), Some(4));
        assert!(matches!(d.clone().verdict(8.0), Verdict::Waiting(ref r) if r.contains("pipelines")));
        d.stats_line(7.5, Some(3000.0), Some(0));
        assert_eq!(d.verdict(8.0), Verdict::Settled(8.0));
    }

    #[test]
    fn stats_lines_alone_judge_the_plateau() {
        let mut d = SettleDetector::new(SettleParams { window_s: 6.0, ..Default::default() }, 0.0);
        d.stats_line(2.0, Some(1000.0), None);
        d.stats_line(7.0, Some(4000.0), None);
        assert!(matches!(d.clone().verdict(8.0), Verdict::Waiting(_)));
        d.stats_line(12.0, Some(4050.0), None);
        assert_eq!(d.verdict(13.0), Verdict::Settled(13.0));
    }

    #[test]
    fn sparse_stats_lines_still_judge_the_plateau() {
        // 5 s lines and a 4 s window: the last two lines decide
        let mut d = SettleDetector::new(SettleParams::default(), 0.0);
        d.stats_line(5.0, Some(1000.0), None);
        d.stats_line(10.0, Some(4000.0), None);
        assert!(matches!(d.clone().verdict(11.0), Verdict::Waiting(_)));
        d.stats_line(15.0, Some(4020.0), None);
        assert_eq!(d.verdict(16.0), Verdict::Settled(16.0));
    }

    #[test]
    fn distance_and_config() {
        assert_eq!(distance([0.0, 0.0, 0.0], [3.0, 4.0, 0.0]), 5.0);
        let p = SettleParams::from_config(&serde_json::json!({"timeout_s": 30, "min_move_m": -1}));
        assert_eq!(p.timeout_s, 30.0);
        assert_eq!(p.min_move_m, SettleParams::default().min_move_m);
    }
}

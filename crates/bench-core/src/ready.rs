// SPDX-License-Identifier: GPL-3.0-or-later
//! When is the game in the world and ready for the fixed timeline to start? (port of ready.py)

use crate::pyfmt::median;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Criteria {
    pub draws_min: f64,
    pub stable_s: f64,
    pub quiet_s: f64,
    pub ft_tolerance: f64,
    /// Judge draws by their median over this many seconds (0: every sample on its own, the Python
    /// port's rule). A per-frame log interleaves single low-draw frames in the world (landing11:
    /// 10-15 % of world frames under 1000 draws); a short rolling median keeps them from resetting
    /// the world run.
    #[serde(default)]
    pub draws_window_s: f64,
}

impl Default for Criteria {
    fn default() -> Self {
        Criteria { draws_min: 1000.0, stable_s: 15.0, quiet_s: 5.0, ft_tolerance: 0.15, draws_window_s: 0.0 }
    }
}

impl Criteria {
    pub fn describe(&self) -> Value {
        let mut v = json!({"draws_min": self.draws_min, "stable_s": self.stable_s, "quiet_s": self.quiet_s, "frame_time_tolerance": self.ft_tolerance});
        if self.draws_window_s > 0.0 {
            v["draws_window_s"] = json!(self.draws_window_s);
        }
        v
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct ReadyDetector {
    pub crit: Criteria,
    pub obs: Vec<(f64, f64, Option<f64>)>,
    pub compiles: Vec<(f64, i64)>,
    pub run_start: Option<f64>,
    pub world_t: Option<f64>,
    pub ready_t: Option<f64>,
    pub resets: u64,
    pub last_wait: Option<String>,
    pub has_frame_times: bool,
    #[serde(skip)]
    recent: RollingMedian,
}

/// Median of the samples of the last `window_s` seconds (the newest sample always counts).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RollingMedian {
    q: std::collections::VecDeque<(f64, f64)>,
}

impl RollingMedian {
    pub fn push(&mut self, t: f64, v: f64, window_s: f64) -> f64 {
        self.q.push_back((t, v));
        while self.q.front().is_some_and(|f| f.0 <= t - window_s) && self.q.len() > 1 {
            self.q.pop_front();
        }
        let v: Vec<f64> = self.q.iter().map(|x| x.1).collect();
        median(&v)
    }
}

impl ReadyDetector {
    pub fn new(crit: Criteria) -> Self {
        ReadyDetector { crit, ..Default::default() }
    }

    pub fn compiling(&mut self, t: f64, n: Option<i64>) {
        if let Some(n) = n {
            self.compiles.push((t, n));
        }
    }

    pub fn feed(&mut self, t: f64, draws: f64, frame_ms: Option<f64>) {
        if self.ready_t.is_some() {
            return;
        }
        self.obs.push((t, draws, frame_ms));
        if frame_ms.is_some() {
            self.has_frame_times = true;
        }
        let judged = if self.crit.draws_window_s > 0.0 { self.recent.push(t, draws, self.crit.draws_window_s) } else { draws };
        if judged < self.crit.draws_min {
            if self.world_t.is_some() {
                self.resets += 1;
            }
            self.run_start = None;
            self.world_t = None;
            self.last_wait = Some("draws below the world threshold".into());
            return;
        }
        let rs = *self.run_start.get_or_insert(t);
        if self.world_t.is_none() {
            if t - rs >= self.crit.stable_s {
                self.world_t = Some(rs);
            } else {
                self.last_wait = Some("not yet in the world for long enough".into());
                return;
            }
        }
        self.check_ready(t);
    }

    fn window(&self, a: f64, b: f64) -> Vec<f64> {
        self.obs.iter().filter(|o| a < o.0 && o.0 <= b).filter_map(|o| o.2).collect()
    }

    fn check_ready(&mut self, t: f64) {
        let q = self.crit.quiet_s;
        if t - self.run_start.unwrap() < q {
            self.last_wait = Some("quiet window not complete".into());
            return;
        }
        if !self.compiles.is_empty() {
            if let Some(l) = self.compiles.iter().filter(|c| c.0 <= t).last() {
                if l.1 > 0 {
                    self.last_wait = Some(format!("{} pipelines being made", l.1));
                    return;
                }
            }
        }
        if self.has_frame_times {
            let cur = self.window(t - q, t);
            let prev = self.window(t - 2.0 * q, t - q);
            if cur.is_empty() || prev.is_empty() {
                self.last_wait = Some("not enough frame times for the stability check".into());
                return;
            }
            let (mc, mp) = (median(&cur), median(&prev));
            if mp <= 0.0 || (mc - mp).abs() / mp > self.crit.ft_tolerance {
                self.last_wait = Some(format!("frame time not stable ({:.1} -> {:.1} ms)", mp, mc));
                return;
            }
        }
        self.ready_t = Some(t);
        self.last_wait = None;
    }

    pub fn checks(&self) -> Value {
        json!({"draws": if self.crit.draws_window_s > 0.0 { "applied (rolling median)" } else { "applied" },
               "no_compiles": if self.compiles.is_empty() { "not available" } else { "applied" },
               "frame_time_stable": if self.has_frame_times { "applied" } else { "not available" }})
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// landing11's world: about one frame in seven far below the threshold (95, 0, 0 ...).
    fn interleaved(window_s: f64) -> ReadyDetector {
        let mut d = ReadyDetector::new(Criteria { stable_s: 3.0, quiet_s: 1.0, draws_window_s: window_s, ..Default::default() });
        for i in 0..600 {
            let t = i as f64 / 60.0;
            let draws = if t < 1.0 { 2.0 } else if i % 7 == 0 { [95.0, 0.0][i % 2] } else { 3000.0 };
            d.feed(t, draws, Some(16.7));
        }
        d
    }

    #[test]
    fn single_low_frames_reset_the_per_sample_rule() {
        let d = interleaved(0.0);
        assert_eq!(d.world_t, None);
    }

    #[test]
    fn a_rolling_median_tolerates_interleaved_low_frames() {
        let d = interleaved(1.0);
        let w = d.world_t.expect("world");
        assert!((1.0..2.0).contains(&w), "{w}");
        assert!(d.ready_t.is_some());
        assert_eq!(d.resets, 0);
    }

    #[test]
    fn a_sparse_source_judges_each_sample() {
        // the 5 s stats line: one sample per window
        let mut d = ReadyDetector::new(Criteria { stable_s: 15.0, quiet_s: 5.0, draws_window_s: 1.0, ..Default::default() });
        for (i, dr) in [2.0, 15846.0, 14755.0, 2852.0, 3410.0, 5000.0, 5000.0].iter().enumerate() {
            d.feed(i as f64 * 5.0, *dr, Some(20.0));
        }
        assert_eq!(d.world_t, Some(5.0));
    }
}

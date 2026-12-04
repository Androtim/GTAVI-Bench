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
    /// No pipeline may have been made for this many seconds before ready (0: only the latest count
    /// must be 0, the Python port's rule). Defect 30: a cold layer drew thousands of draws a frame
    /// behind its loading screen while it made pipelines; one count of 0 between two bursts is not
    /// quiet.
    #[serde(default)]
    pub compile_quiet_s: f64,
    /// No frame time (a per-frame time, or a stats line's average) over `max_frame_ms` in the last
    /// `settle_s` seconds before ready (0: off). Run 13 (HITMAN-V7, cold cache): ready came after
    /// two ~200 ms stats lines that followed 13.7 / 6.9 / 8.5 s frames, and a 10.1 s frame came
    /// during the first shot.
    #[serde(default)]
    pub max_frame_ms: f64,
    #[serde(default)]
    pub settle_s: f64,
}

impl Default for Criteria {
    fn default() -> Self {
        Criteria { draws_min: 1000.0, stable_s: 15.0, quiet_s: 5.0, ft_tolerance: 0.15, draws_window_s: 0.0, compile_quiet_s: 0.0, max_frame_ms: 0.0, settle_s: 0.0 }
    }
}

impl Criteria {
    pub fn describe(&self) -> Value {
        let mut v = json!({"draws_min": self.draws_min, "stable_s": self.stable_s, "quiet_s": self.quiet_s, "frame_time_tolerance": self.ft_tolerance});
        if self.draws_window_s > 0.0 {
            v["draws_window_s"] = json!(self.draws_window_s);
        }
        if self.compile_quiet_s > 0.0 {
            v["compile_quiet_s"] = json!(self.compile_quiet_s);
        }
        if self.settles() {
            v["max_frame_ms"] = json!(self.max_frame_ms);
            v["settle_s"] = json!(self.settle_s);
        }
        v
    }

    /// The frame-time settling rule is on.
    pub fn settles(&self) -> bool {
        self.max_frame_ms > 0.0 && self.settle_s > 0.0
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
            let cq = self.crit.compile_quiet_s;
            if cq > 0.0 {
                if let Some(c) = self.compiles.iter().filter(|c| t - cq < c.0 && c.0 <= t && c.1 > 0).last() {
                    self.last_wait = Some(format!("pipelines were made {:.0} s ago ({} at once); waiting for {cq:.0} s without any", t - c.0, c.1));
                    return;
                }
                // the counts must reach back over the whole quiet window (the first in-world counts
                // are not a quiet history)
                if self.compiles.first().is_none_or(|c| c.0 > t - cq) {
                    self.last_wait = Some(format!("not yet {cq:.0} s of pipeline counts"));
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
            if self.crit.settles() {
                let (mx, ss) = (self.crit.max_frame_ms, self.crit.settle_s);
                if let Some(o) = self.obs.iter().filter(|o| t - ss < o.0 && o.0 <= t && o.2.is_some_and(|ms| ms > mx)).last() {
                    self.last_wait = Some(format!("a {:.0} ms frame {:.0} s ago; waiting for {ss:.0} s without a frame over {mx:.0} ms", o.2.unwrap_or(0.0), t - o.0));
                    return;
                }
                if self.obs.iter().find(|o| o.2.is_some()).is_none_or(|o| o.0 > t - ss) {
                    self.last_wait = Some(format!("not yet {ss:.0} s of frame times"));
                    return;
                }
            }
        }
        self.ready_t = Some(t);
        self.last_wait = None;
    }

    pub fn checks(&self) -> Value {
        let mut v = json!({"draws": if self.crit.draws_window_s > 0.0 { "applied (rolling median)" } else { "applied" },
               "no_compiles": if self.compiles.is_empty() { "not available" } else if self.crit.compile_quiet_s > 0.0 { "applied (quiet window)" } else { "applied" },
               "frame_time_stable": if self.has_frame_times { "applied" } else { "not available" }});
        if self.crit.settles() {
            v["frame_time_settled"] = json!(if self.has_frame_times { "applied" } else { "not available" });
        }
        v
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

    /// Run 12 (longroad, cold cache): its stats line, 04:07:50 to 04:11:03 UTC, (draws, ms, being made).
    /// Thousands of draws a frame at 3.4 fps behind the loading screen while ~1200 pipelines were
    /// made; the world was shown from about 04:09:40 and the counts reached 0 for good at 04:10:42.
    pub(crate) const RUN12: &[(f64, f64, f64, i64)] = &[
        (0.0, 1117.0, 4970.9, 1211), (6.1, 5896.0, 293.0, 1134), (12.0, 8652.0, 295.4, 909), (17.9, 13432.0, 294.2, 801),
        (23.8, 8389.0, 286.9, 896), (29.5, 8409.0, 282.5, 895), (35.1, 8354.0, 288.8, 854), (40.8, 6320.0, 288.1, 850),
        (46.5, 5763.0, 291.0, 822), (52.3, 5940.0, 286.4, 733), (57.8, 5327.0, 279.0, 702), (63.3, 4908.0, 273.5, 672),
        (69.0, 10626.0, 302.6, 725), (74.7, 10124.0, 279.9, 698), (80.4, 9944.0, 284.1, 658), (86.3, 11791.0, 304.5, 660),
        (92.4, 11708.0, 306.6, 639), (98.4, 12516.0, 298.6, 646), (104.2, 11913.0, 273.4, 483), (110.1, 12009.0, 281.6, 399),
        (115.9, 8301.0, 290.8, 374), (121.8, 8198.0, 295.1, 280), (127.8, 8883.0, 283.2, 275), (133.4, 8794.0, 281.8, 251),
        (139.6, 8916.0, 305.0, 54), (144.7, 9014.0, 394.6, 6), (150.0, 8936.0, 87.6, 0), (155.9, 9645.0, 206.9, 3),
        (161.0, 9742.0, 75.6, 0), (166.5, 7923.0, 96.5, 2), (172.2, 3192.0, 50.6, 0), (177.5, 3242.0, 55.6, 0),
        (182.7, 3480.0, 54.5, 0), (188.3, 3557.0, 71.7, 0), (193.4, 3601.0, 63.8, 0),
    ];

    fn replay_run12(crit: Criteria, with_counts: bool) -> ReadyDetector {
        let mut d = ReadyDetector::new(crit);
        for &(t, draws, ms, making) in RUN12 {
            if with_counts {
                d.compiling(t, Some(making));
            }
            d.feed(t, draws, Some(ms));
        }
        d
    }

    #[test]
    fn run12_without_counts_was_ready_on_the_loading_screen() {
        // the defect as it happened: no counts parsed, ready 18 s after the first high-draw line
        let d = replay_run12(Criteria::default(), false);
        assert_eq!(d.ready_t, Some(17.9));
    }

    #[test]
    fn run12_with_counts_and_a_quiet_window_waits_for_the_world() {
        let d = replay_run12(Criteria { compile_quiet_s: 10.0, ..Default::default() }, true);
        let r = d.ready_t.expect("ready once the counts stay at 0");
        // after the last burst (2 at 166.5 s), at the first stable line with 10 s of zeros
        assert!(r > 166.5 + 10.0 - 1e-9, "{r}");
        assert!(r <= 182.7, "{r}");
        // the latest-count-only rule, with the counts parsed, also waited past the loading screen
        // here (its frame times were not stable between the bursts)
        let old = replay_run12(Criteria::default(), true);
        assert!(old.ready_t.is_some_and(|t| t > 150.0), "{:?}", old.ready_t);
    }

    #[test]
    fn a_quiet_window_needs_counts_reaching_back_over_it() {
        let mut d = ReadyDetector::new(Criteria { stable_s: 1.0, quiet_s: 1.0, compile_quiet_s: 10.0, ..Default::default() });
        for i in 0..8 {
            let t = i as f64;
            d.compiling(t, Some(0));
            d.feed(t, 5000.0, Some(16.7));
        }
        assert_eq!(d.ready_t, None);
        assert!(d.last_wait.as_deref().unwrap_or("").contains("pipeline counts"), "{:?}", d.last_wait);
        for i in 8..12 {
            let t = i as f64;
            d.compiling(t, Some(0));
            d.feed(t, 5000.0, Some(16.7));
        }
        assert_eq!(d.ready_t, Some(10.0));
    }

    /// Run 13 (HITMAN-V7, cold cache, warm-up pass): its stats lines (t from the first, draws, ms,
    /// pipelines being made). No loading screen; 7-14 s frames while pipelines were made, two
    /// ~200 ms lines, then a 10.1 s frame during the first shot and more multi-second frames later.
    const RUN13: &[(f64, f64, f64, i64)] = &[
        (0.0, 1.0, 2985.4, 64), (6.0, 12.0, 31.8, 5), (11.1, 6.0, 33.3, 0), (16.2, 6.0, 33.3, 0), (21.3, 6.0, 33.3, 0),
        (26.4, 11.0, 33.3, 0), (31.5, 14.0, 33.3, 0), (36.6, 14.0, 33.3, 0), (41.7, 10.0, 33.4, 0), (47.0, 19.0, 36.7, 0),
        (52.1, 14.0, 36.6, 0), (57.2, 14.0, 33.3, 0), (65.3, 45.0, 501.7, 1230), (76.4, 2079.0, 11063.5, 1152),
        (84.9, 4323.0, 8578.5, 1007), (96.6, 11737.0, 11632.0, 674), (105.4, 17144.0, 8862.4, 583), (117.4, 15028.0, 11997.8, 499),
        (125.7, 15553.0, 8211.7, 474), (137.6, 15908.0, 11988.5, 392), (145.9, 16013.0, 8296.0, 336), (159.6, 15706.0, 13681.1, 264),
        (166.5, 16749.0, 6930.4, 190), (175.1, 16543.0, 8526.3, 66), (181.0, 15666.0, 202.4, 0), (186.8, 15050.0, 190.4, 0),
        (208.5, 15474.0, 10111.2, 17), (213.8, 7118.0, 189.8, 0), (219.4, 1564.0, 158.4, 0), (224.5, 6860.0, 321.1, 1),
        (230.3, 5943.0, 248.7, 0), (235.8, 3931.0, 134.2, 0), (242.1, 27022.0, 2041.0, 2), (247.7, 12286.0, 176.8, 0),
        (253.2, 14347.0, 331.0, 4), (258.5, 14715.0, 479.1, 0), (263.6, 13622.0, 113.3, 0), (270.4, 13056.0, 3672.7, 0),
        (275.9, 14339.0, 144.3, 0), (282.7, 8538.0, 1079.0, 0), (288.0, 13276.0, 896.1, 0), (293.7, 8809.0, 71.3, 0),
        (299.0, 9134.0, 724.8, 0), (304.2, 9040.0, 65.1, 0), (310.9, 9139.0, 765.8, 0), (316.8, 9212.0, 231.6, 0),
        (322.9, 9292.0, 664.9, 0), (329.8, 10236.0, 442.9, 0), (335.0, 11634.0, 227.5, 0), (341.2, 3154.0, 801.9, 0),
        (346.4, 3480.0, 79.9, 0), (352.8, 2265.0, 544.5, 0), (358.9, 3671.0, 89.9, 0), (364.1, 4419.0, 97.3, 0),
        (369.3, 21890.0, 3255.8, 0), (374.8, 11422.0, 74.0, 0), (380.4, 12485.0, 86.0, 0), (385.6, 12844.0, 78.1, 0),
        (391.0, 13002.0, 81.1, 0), (396.5, 7346.0, 58.8, 0), (401.6, 6617.0, 58.2, 0), (406.8, 7425.0, 104.0, 0), (412.0, 9011.0, 69.2, 0),
        (417.2, 8826.0, 66.3, 0),
    ];

    fn replay(rows: &[(f64, f64, f64, i64)], crit: Criteria, with_counts: bool) -> ReadyDetector {
        let mut d = ReadyDetector::new(crit);
        for &(t, draws, ms, making) in rows {
            if with_counts {
                d.compiling(t, Some(making));
            }
            d.feed(t, draws, Some(ms));
        }
        d
    }

    #[test]
    fn run13_ready_after_long_frames_without_the_settling_rule() {
        // as it happened (no counts parsed: the wording was missed): ready at the second ~200 ms line
        assert_eq!(replay(RUN13, Criteria::default(), false).ready_t, Some(186.8));
        // the counts and a 10 s quiet window alone do not hold it back (the last count was 11.7 s before)
        assert_eq!(replay(RUN13, Criteria { compile_quiet_s: 10.0, ..Default::default() }, true).ready_t, Some(186.8));
    }

    #[test]
    fn run13_with_the_settling_rule_waits_for_frame_times_to_settle() {
        let crit = Criteria { compile_quiet_s: 10.0, max_frame_ms: 1000.0, settle_s: 30.0, ..Default::default() };
        let d = replay(RUN13, crit, true);
        let r = d.ready_t.expect("ready once 30 s pass without a frame over 1 s and frame time is stable");
        assert!(r > 282.7 + 30.0, "{r}");
        assert!(RUN13.iter().filter(|o| r - 30.0 < o.0 && o.0 <= r).all(|o| o.2 <= 1000.0));
        assert_eq!(r, 364.1);
        assert_eq!(d.checks()["frame_time_settled"], json!("applied"));
        // a source without frame times cannot apply it
        assert_eq!(ReadyDetector::new(crit_settle()).checks()["frame_time_settled"], json!("not available"));
    }

    fn crit_settle() -> Criteria {
        Criteria { max_frame_ms: 1000.0, settle_s: 30.0, ..Default::default() }
    }

    #[test]
    fn the_settling_rule_needs_frame_times_reaching_back_over_its_window() {
        let mut d = ReadyDetector::new(Criteria { stable_s: 1.0, quiet_s: 1.0, ..crit_settle() });
        for i in 0..20 {
            d.feed(i as f64, 5000.0, Some(16.7));
        }
        assert_eq!(d.ready_t, None);
        assert!(d.last_wait.as_deref().unwrap_or("").contains("of frame times"), "{:?}", d.last_wait);
        for i in 20..40 {
            d.feed(i as f64, 5000.0, Some(16.7));
        }
        assert_eq!(d.ready_t, Some(30.0));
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

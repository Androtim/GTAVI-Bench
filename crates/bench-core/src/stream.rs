// SPDX-License-Identifier: GPL-3.0-or-later
//! The streaming gate (docs/DESIGN.md, "Streaming focus"): after the camera and the title's
//! streaming focus jump to a far pose, the world streams in around it for some seconds. The gate
//! holds the timeline at that pose until the scene has settled, and the seconds it took are a
//! loading metric (`stream_settle_s`).
//!
//! "Settled" is read from what every layer can give (rule 2, 2026-12-04, from run int1's data):
//!
//! - **Draws, averaged.** A layer's per-frame draw counts are not one world frame each: in int1
//!   the counts alternate between short frames with few draws (0..2000) and long ones with many
//!   (9000..16000), and the pairs sum to a steady figure. 10-15 % of world frames sit under 1000
//!   draws in every scene, so a band on the raw per-frame counts never holds in a live world. The
//!   rule averages the draws over `bin_s` (1 s) bins and asks the last `window_s` (3 s) of bin
//!   averages to sit within `draws_tol` (±15 %) of their median and to have stopped rising or
//!   falling (first to last bin within `trend_tol`, 7.5 %).
//! - **Hitches, with one spike allowed.** A frame of `hitch_ms` (100 ms) or of `hitch_ratio` (2x)
//!   times the window's median frame time, whichever is longer, is a hitch; `hitches_allowed` (1)
//!   isolated hitch per window is tolerated. A frame of `stall_ms` (300 ms) or more always waits.
//! - **The game must be drawing.** With a per-frame log, fewer than 4 frames in the window waits
//!   (in int1 a 15 s freeze had counted as settled under rule 1, which settled on no data).
//! - **No pipelines being made** (when the layer says so).
//! - Without per-frame draws, the 5 s stats lines judge: the lines in the window (else the last
//!   two since the move) within `draws_tol`; a stats line older than 12 s waits.
//!
//! After `timeout_s` (20 s, owner 2026-12-04) the shot runs anyway, flagged STREAM_NOT_SETTLED
//! (a warning). Pure: fed samples, asked for a verdict; the criterion that settled it is kept in
//! [`SettleDetector::settled_by`] for the event log.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// A stats line older than this (seconds) while judging from stats lines: the game has stopped
/// writing them, so it is not settled.
const STATS_STALE_S: f64 = 12.0;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SettleParams {
    /// The focus must move at least this far (metres, 3D) for a segment to be gated.
    pub min_move_m: f64,
    /// Never settled before this many seconds after the move.
    pub min_s: f64,
    /// The plateau is judged over this window (seconds, ending now).
    pub window_s: f64,
    /// The per-frame draws are averaged over bins this long (seconds) inside the window.
    pub bin_s: f64,
    /// Each bin's average may differ from the bins' median by this fraction at most.
    pub draws_tol: f64,
    /// The first and last bins may differ by this fraction of the median at most (still rising
    /// or falling otherwise).
    pub trend_tol: f64,
    /// A frame at least this long (ms) is a hitch ...
    pub hitch_ms: f64,
    /// ... or at least this many times the window's median frame time, whichever is longer.
    pub hitch_ratio: f64,
    /// Isolated hitches tolerated inside the window.
    pub hitches_allowed: u32,
    /// A frame at least this long (ms) inside the window always means the scene is still loading.
    pub stall_ms: f64,
    /// Give up after this many seconds: the shot runs, flagged STREAM_NOT_SETTLED (a warning).
    pub timeout_s: f64,
}

impl Default for SettleParams {
    fn default() -> Self {
        // rule 2 (2026-12-04): int1 replay (tests/stream_replay.rs) settles 10 of 11 outdoor gates
        // in 4.75-10.5 s; owner: "20s for the limit, and make the trigger happen more easily / 10%
        // variation is fine, maybe even 15". Owner-play evidence (a 4 km jump): map detail after
        // 3-13 s, full traffic after about 23 s.
        SettleParams { min_move_m: 50.0, min_s: 3.0, window_s: 3.0, bin_s: 1.0, draws_tol: 0.15, trend_tol: 0.075,
                       hitch_ms: 100.0, hitch_ratio: 2.0, hitches_allowed: 1, stall_ms: 300.0, timeout_s: 20.0 }
    }
}

impl SettleParams {
    /// From the config's `[stream]` table (missing keys keep their defaults).
    pub fn from_config(v: &Value) -> SettleParams {
        let d = SettleParams::default();
        let f = |k: &str, def: f64| v[k].as_f64().filter(|x| x.is_finite() && *x >= 0.0).unwrap_or(def);
        let window_s = f("window_s", d.window_s).max(0.5);
        SettleParams {
            min_move_m: f("min_move_m", d.min_move_m),
            min_s: f("min_s", d.min_s),
            window_s,
            bin_s: f("bin_s", d.bin_s).clamp(0.25, window_s),
            draws_tol: f("draws_tol", d.draws_tol),
            trend_tol: f("trend_tol", d.trend_tol),
            hitch_ms: f("hitch_ms", d.hitch_ms),
            hitch_ratio: f("hitch_ratio", d.hitch_ratio),
            hitches_allowed: v["hitches_allowed"].as_u64().map(|n| n.min(1000) as u32).unwrap_or(d.hitches_allowed),
            stall_ms: f("stall_ms", d.stall_ms),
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

fn median_sorted(v: &[f64]) -> f64 {
    v[v.len() / 2]
}

fn sort(v: &mut [f64]) {
    v.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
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
    /// The layer writes a per-frame log: a window without frames means the game is not drawing
    /// (set by the caller, or by the first frame fed after the move).
    pub frame_log: bool,
    /// What settled it (the criterion and its figures), once [`SettleDetector::verdict`] said so.
    pub settled_by: Option<String>,
}

impl SettleDetector {
    pub fn new(p: SettleParams, t_move: f64) -> SettleDetector {
        SettleDetector { p, t_move, frames: vec![], stats: vec![], max_draws: 0.0, frame_log: false, settled_by: None }
    }

    /// Tell the detector whether the layer has a per-frame log (frames are then expected).
    pub fn expect_frame_log(&mut self, yes: bool) {
        self.frame_log = yes;
    }

    pub fn frame(&mut self, t: f64, draws: Option<f64>, frame_ms: Option<f64>) {
        if t >= self.t_move {
            if let Some(d) = draws {
                self.max_draws = self.max_draws.max(d);
            }
            self.frame_log = true;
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
        self.stats.retain(|s| s.0 >= lo - 30.0);
        let win: Vec<(f64, Option<f64>, Option<f64>)> = self.frames.iter().copied().filter(|f| f.0 >= lo && f.0 < now).collect();
        if self.frame_log && win.len() < 4 {
            return Verdict::Waiting(format!("only {} frames in the last {:.0} s: the game is not drawing steadily", win.len(), p.window_s));
        }
        // frame times: a stall always waits; isolated hitches are tolerated
        let mut ms: Vec<f64> = win.iter().filter_map(|f| f.2).collect();
        let mut hitches = 0usize;
        if !ms.is_empty() {
            sort(&mut ms);
            let worst = ms[ms.len() - 1];
            if worst >= p.stall_ms {
                return Verdict::Waiting(format!("a {worst:.0} ms stall in the last {:.0} s", p.window_s));
            }
            let thr = p.hitch_ms.max(p.hitch_ratio * median_sorted(&ms));
            hitches = ms.iter().filter(|m| **m >= thr).count();
            if hitches > p.hitches_allowed as usize {
                return Verdict::Waiting(format!("{hitches} frames of {thr:.0} ms or more in the last {:.0} s", p.window_s));
            }
        }
        // pipelines being made: the latest stats line (its interval may be longer than the window)
        if let Some((_, _, Some(n))) = self.stats.iter().rev().find(|s| s.2.is_some()) {
            if *n > 0 {
                return Verdict::Waiting(format!("{n} pipelines being made"));
            }
        }
        let spikes = match hitches {
            0 => String::new(),
            1 => ", 1 isolated hitch".to_string(),
            n => format!(", {n} isolated hitches"),
        };
        let pct = |x: f64| x * 100.0;
        if win.iter().filter(|f| f.1.is_some()).count() >= 4 {
            // per-frame draws: averaged per bin (a layer's frames split the world's draws unevenly)
            let nb = ((p.window_s / p.bin_s).round() as usize).max(1);
            let bw = p.window_s / nb as f64;
            let mut means = Vec::with_capacity(nb);
            for b in 0..nb {
                let a = lo + b as f64 * bw;
                let e = if b + 1 == nb { now } else { lo + (b + 1) as f64 * bw };
                let d: Vec<f64> = win.iter().filter(|f| f.0 >= a && f.0 < e).filter_map(|f| f.1).collect();
                if d.len() < 2 {
                    return Verdict::Waiting(format!("too few frames to average the draws over {bw:.1} s"));
                }
                means.push(d.iter().sum::<f64>() / d.len() as f64);
            }
            let mut sorted = means.clone();
            sort(&mut sorted);
            let med = median_sorted(&sorted).max(1.0);
            let (low, high) = (sorted[0], sorted[nb - 1]);
            if (med - low) / med > p.draws_tol || (high - med) / med > p.draws_tol {
                return Verdict::Waiting(format!("draws still changing ({low:.0}..{high:.0} per frame, {bw:.1} s averages over the last {:.0} s)", p.window_s));
            }
            let (first, last) = (means[0], means[nb - 1]);
            if (last - first).abs() / med > p.trend_tol {
                let how = if last > first { "rising" } else { "falling" };
                return Verdict::Waiting(format!("draws still {how} ({first:.0} to {last:.0} per frame over the last {:.0} s)", p.window_s));
            }
            self.settled_by = Some(format!("draws steady: {bw:.1} s averages {low:.0}..{high:.0} per frame over {:.0} s (within {:.0} % of {med:.0}){spikes}",
                p.window_s, pct(p.draws_tol)));
            return Verdict::Settled(now);
        }
        // no per-frame draws: the stats lines inside the window (each averages the interval before
        // it), else the last two since the move
        let lines: Vec<(f64, f64)> = self.stats.iter().filter_map(|s| s.1.map(|d| (s.0, d))).collect();
        if lines.is_empty() {
            // nothing tells the draws: the minimum time and the frame times decide
            if win.is_empty() {
                return Verdict::Waiting("no frame data yet".into());
            }
            self.settled_by = Some(format!("frame times steady over {:.0} s (the layer gives no draw counts){spikes}", p.window_s));
            return Verdict::Settled(now);
        }
        let newest = lines[lines.len() - 1].0;
        if now - newest > STATS_STALE_S {
            return Verdict::Waiting(format!("no stats line for {:.0} s: the game is not drawing steadily", now - newest));
        }
        let mut draws: Vec<f64> = lines.iter().filter(|l| l.0 >= lo).map(|l| l.1).collect();
        if draws.len() < 2 {
            draws = lines[lines.len().saturating_sub(2)..].iter().map(|l| l.1).collect();
        }
        if draws.len() < 2 {
            return Verdict::Waiting("waiting for a second stats line since the move".into());
        }
        sort(&mut draws);
        let med = median_sorted(&draws).max(1.0);
        let (low, high) = (draws[0], draws[draws.len() - 1]);
        if (med - low) / med > p.draws_tol || (high - med) / med > p.draws_tol {
            return Verdict::Waiting(format!("draws still changing ({low:.0}..{high:.0} per frame in the stats lines)"));
        }
        self.settled_by = Some(format!("draws steady in the stats lines: {low:.0}..{high:.0} per frame (within {:.0} % of {med:.0}){spikes}", pct(p.draws_tol)));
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

    /// The first settle when asked at 4 Hz from `from` (the runner's poll), on clones of `d` (fed
    /// in full beforehand: the window never looks past `now`).
    fn first_settle(d: &SettleDetector, from: f64, to: f64) -> Option<(f64, String)> {
        let mut k = 1;
        loop {
            let t = from + k as f64 * 0.25;
            if t > to {
                return None;
            }
            let mut c = d.clone();
            match c.verdict(t) {
                Verdict::Settled(at) => return Some((at, c.settled_by.unwrap_or_default())),
                Verdict::TimedOut(_) => return None,
                Verdict::Waiting(_) => {}
            }
            k += 1;
        }
    }

    /// A small deterministic generator for the noisy series (no dependency).
    struct Lcg(u64);
    impl Lcg {
        fn next(&mut self) -> f64 {
            self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (self.0 >> 33) as f64 / (1u64 << 31) as f64
        }
    }

    #[test]
    fn settles_after_the_draws_plateau_and_the_hitches_end() {
        let p = SettleParams::default();
        let mut d = SettleDetector::new(p, 100.0);
        // draws grow for 12 s, six 250 ms frames at 109 s (more than the one isolated hitch), then flat
        feed(&mut d, 100.0, 125.0, |t| if t < 112.0 { 2000.0 + (t - 100.0) * 300.0 } else { 5600.0 }, |t| if (109.0..109.1).contains(&t) { 250.0 } else { 16.0 });
        let (s, by) = first_settle(&d, 100.0, 125.0).expect("settles");
        // the hitches leave the 3 s window after 112.1 s; the 1 s draw averages then still rise
        // (5150, 5450, 5600 at 113 s: 8.3 % first to last); 113.25 s: 5225, 5525, 5600 (6.8 %)
        assert_eq!(s, 113.25, "settled at {s}");
        assert!(by.starts_with("draws steady"), "{by}");
    }

    #[test]
    fn a_noisy_traffic_plateau_settles() {
        // int1's shape: per-frame draws alternate between long frames with many draws and short ones
        // with few, every 9th frame is a 39-draw line, frame times 30-65 ms; the world streams in
        // over 4 s, then sits at 6000 draws per frame on average
        let mut d = SettleDetector::new(SettleParams::default(), 0.0);
        let (mut rng, mut t, mut i) = (Lcg(7), 0.0, 0u64);
        while t < 20.0 {
            let level = if t < 4.0 { 1000.0 + 1250.0 * t } else { 6000.0 };
            let r = rng.next();
            let (draws, ms) = if i % 2 == 0 { (level * (1.6 + 0.3 * (r - 0.5)), 55.0 + 10.0 * r) } else { (level * (0.4 + 0.3 * (r - 0.5)), 30.0 + 8.0 * r) };
            d.frame(t, Some(if i % 9 == 4 { 39.0 } else { draws }), Some(ms));
            t += ms / 1000.0;
            i += 1;
        }
        let (s, by) = first_settle(&d, 0.0, 20.0).expect("settles");
        // 6.25 s with this generator: the ramp has left the 3 s window's trend by then
        assert!((4.5..=7.5).contains(&s), "settled at {s}: {by}");
    }

    #[test]
    fn a_still_rising_stream_waits_until_the_timeout() {
        let mut d = SettleDetector::new(SettleParams::default(), 0.0);
        // 6 % more draws every second: each 3 s window is within 15 % of its median, but rising
        feed(&mut d, 0.0, 21.0, |t| 3000.0 * (0.06 * t).exp(), |_| 16.0);
        for t in [5.0, 10.0, 15.0, 19.75] {
            match d.clone().verdict(t) {
                Verdict::Waiting(r) => assert!(r.contains("rising"), "{t}: {r}"),
                v => panic!("{t}: {v:?}"),
            }
        }
        assert_eq!(d.verdict(20.0), Verdict::TimedOut(20.0));
        assert_eq!(d.settled_by, None);
    }

    #[test]
    fn outlier_lines_are_averaged_out() {
        // a steady 6000 with a 39-draw line every 7th frame and an empty one every 11th
        let mut d = SettleDetector::new(SettleParams::default(), 0.0);
        let mut i = 0u32;
        while (i as f64) / 60.0 < 10.0 {
            let draws = if i % 7 == 3 { 39.0 } else if i % 11 == 5 { 0.0 } else { 6000.0 };
            d.frame(i as f64 / 60.0, Some(draws), Some(16.7));
            i += 1;
        }
        assert!(matches!(d.clone().verdict(2.75), Verdict::Waiting(_)));
        let mut c = d.clone();
        assert_eq!(c.verdict(3.0), Verdict::Settled(3.0));
        assert!(c.settled_by.unwrap().contains("within 15 %"));
    }

    /// 60 fps at 5000 draws, with frame times `spikes` at frame indices.
    fn steady_with(spikes: &[(u32, f64)]) -> SettleDetector {
        let mut d = SettleDetector::new(SettleParams::default(), 0.0);
        for i in 0..900u32 {
            let ms = spikes.iter().find(|s| s.0 == i).map(|s| s.1).unwrap_or(16.7);
            d.frame(i as f64 / 60.0, Some(5000.0), Some(ms));
        }
        d
    }

    #[test]
    fn an_isolated_spike_is_tolerated_two_are_not_and_a_stall_waits() {
        // one 180 ms frame at 4.0 s
        let (s, by) = first_settle(&steady_with(&[(240, 180.0)]), 0.0, 15.0).unwrap();
        assert_eq!(s, 3.0);
        let (s4, by4) = first_settle(&steady_with(&[(240, 180.0)]), 4.0, 15.0).unwrap();
        assert_eq!(s4, 4.25, "{by4}");
        assert!(by4.contains("1 isolated hitch"), "{by4}");
        assert!(!by.contains("hitch"), "{by}");
        // two in the same window (4.0 and 4.5 s): waits until the first has left it
        let two = steady_with(&[(240, 180.0), (270, 180.0)]);
        assert!(matches!(two.clone().verdict(5.0), Verdict::Waiting(ref r) if r.contains("2 frames of 100 ms")));
        assert!(matches!(two.clone().verdict(7.0), Verdict::Waiting(_)));
        assert_eq!(first_settle(&two, 4.75, 15.0).unwrap().0, 7.25);
        // a 400 ms stall at 4.0 s always waits while it is in the window
        let stall = steady_with(&[(240, 400.0)]);
        assert!(matches!(stall.clone().verdict(7.0), Verdict::Waiting(ref r) if r.contains("stall")));
        assert_eq!(first_settle(&stall, 4.0, 15.0).unwrap().0, 7.25);
    }

    #[test]
    fn the_hitch_threshold_follows_a_slow_scene() {
        // a heavy scene at 75 ms with 100-110 ms frames every 2 s: the hitch line is 150 ms there
        let mut d = SettleDetector::new(SettleParams::default(), 0.0);
        let mut t = 0.0;
        let mut i = 0;
        while t < 10.0 {
            let ms = if i % 27 == 0 { 108.0 } else { 75.0 };
            d.frame(t, Some(13000.0), Some(ms));
            t += ms / 1000.0;
            i += 1;
        }
        assert_eq!(d.verdict(3.0), Verdict::Settled(3.0));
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
    fn the_default_timeout_is_20_s() {
        assert_eq!(SettleParams::default().timeout_s, 20.0);
        let mut d = SettleDetector::new(SettleParams::default(), 50.0);
        // a sawtooth between 2000 and 8000 every 2 s never settles
        feed(&mut d, 50.0, 71.0, |t| if ((t - 50.0) as i64) % 4 < 2 { 2000.0 } else { 8000.0 }, |_| 16.0);
        assert!(matches!(d.clone().verdict(69.75), Verdict::Waiting(_)));
        assert_eq!(d.verdict(70.0), Verdict::TimedOut(70.0));
    }

    #[test]
    fn a_frozen_game_is_not_settled() {
        // rule 1 settled on no data: int1's city-night gate "settled" during a 15 s freeze
        let mut d = SettleDetector::new(SettleParams::default(), 0.0);
        feed(&mut d, 0.0, 5.0, |_| 5000.0, |_| 16.0);
        d.stats_line(6.0, Some(5000.0), Some(0));
        match d.clone().verdict(9.0) {
            Verdict::Waiting(r) => assert!(r.contains("not drawing"), "{r}"),
            v => panic!("{v:?}"),
        }
        // the caller says the layer has a per-frame log before any frame came
        let mut e = SettleDetector::new(SettleParams::default(), 0.0);
        e.expect_frame_log(true);
        e.stats_line(2.0, Some(5000.0), None);
        e.stats_line(4.0, Some(5000.0), None);
        assert!(matches!(e.verdict(5.0), Verdict::Waiting(ref r) if r.contains("0 frames")));
        // stats lines alone: one older than 12 s waits too
        let mut s = SettleDetector::new(SettleParams::default(), 0.0);
        s.stats_line(1.0, Some(5000.0), None);
        s.stats_line(5.0, Some(5000.0), None);
        assert_eq!(s.clone().verdict(6.0), Verdict::Settled(6.0));
        assert!(matches!(s.verdict(17.5), Verdict::Waiting(ref r) if r.contains("no stats line")));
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
        assert!(d.settled_by.unwrap().contains("stats lines"));
    }

    #[test]
    fn sparse_stats_lines_still_judge_the_plateau() {
        // 5 s lines and a 3 s window: the last two lines decide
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
        let p = SettleParams::from_config(&serde_json::json!({"timeout_s": 30, "min_move_m": -1, "draws_tol": 0.1, "hitches_allowed": 2, "bin_s": 9}));
        assert_eq!(p.timeout_s, 30.0);
        assert_eq!(p.min_move_m, SettleParams::default().min_move_m);
        assert_eq!((p.draws_tol, p.hitches_allowed, p.bin_s), (0.1, 2, p.window_s));
        let d = SettleParams::from_config(&serde_json::json!({}));
        assert_eq!(d, SettleParams::default());
        assert_eq!((d.timeout_s, d.draws_tol, d.window_s), (20.0, 0.15, 3.0));
    }
}

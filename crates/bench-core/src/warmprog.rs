// SPDX-License-Identifier: GPL-3.0-or-later
//! The shader warm-up pass's progress and time left (owner, 2026-12-04: "when the tool warms
//! shaders i want a progress % (or progress bar) and a time estimate on how much it's remaining").
//!
//! The warm-up starts at the first world frame and has two parts: the route (the path's timed part,
//! a known length) and the compile queue (the pipelines being made). Time left is the route still
//! to play plus the queue over the recent compile rate; progress is elapsed / (elapsed + time left).
//! The queue comes from the layer's stats line ("(N being made)") or, where a per-frame log has them,
//! the `pipe_queued`/`pipe_made` columns (queued minus made; the rate from made). With the stats
//! line alone the rate is how fast the queue went down over the last [`RATE_WINDOW_S`]; while it
//! grows the last known rate is kept. No number is made up: until a rate is known (and the queue is
//! not empty) the time left is None ("estimating"), and a layer without compile counts gets the
//! route's progress only, labelled as such.

use crate::status::WarmProgress;
use serde_json::{json, Value};
use std::collections::VecDeque;

/// The compile rate is measured over this much of the newest samples.
pub const RATE_WINDOW_S: f64 = 20.0;
/// At least this span of samples before a rate is trusted (the stats line comes every ~5 s).
pub const MIN_SPAN_S: f64 = 8.0;
/// A queue count older than this is not current: the time left is estimating again.
pub const STALE_S: f64 = 20.0;

#[derive(Debug, Clone, Copy, PartialEq)]
struct Sample {
    t: f64,
    queue: Option<f64>,
    made: Option<f64>,
}

/// Where the compile counts come from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CountSource {
    /// None seen (yet).
    #[default]
    None,
    /// The stats line's "(N being made)".
    BeingMade,
    /// A per-frame log's `pipe_queued`/`pipe_made`.
    FrameColumns,
}

impl CountSource {
    pub fn name(self) -> &'static str {
        match self {
            CountSource::None => "none",
            CountSource::BeingMade => "stats line: pipelines being made",
            CountSource::FrameColumns => "per-frame log: pipe_queued, pipe_made",
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct WarmEstimator {
    /// Host epoch of the first world frame (the warm-up's start).
    pub started_s: Option<f64>,
    /// The layer is known to log compile counts (the profile says so); otherwise the first count seen.
    pub counts_declared: bool,
    pub source: CountSource,
    samples: VecDeque<Sample>,
    latest: Option<Sample>,
    rate: Option<f64>,
    // totals over the warm-up
    lines: u64,
    lines_with_compiles: u64,
    max_queue: f64,
    first_made: Option<f64>,
    last_made: Option<f64>,
    rate_peak: f64,
}

impl WarmEstimator {
    pub fn new(counts_declared: bool) -> WarmEstimator {
        WarmEstimator { counts_declared, ..Default::default() }
    }

    /// The warm-up starts (first world frame, host epoch).
    pub fn start(&mut self, t: f64) {
        self.started_s.get_or_insert(t);
    }

    /// A stats line at host epoch `t` with `being_made` pipelines compiling (None: the line has no count).
    pub fn stats_line(&mut self, t: f64, being_made: Option<i64>) {
        if self.source == CountSource::FrameColumns {
            return; // the per-frame columns are the better source
        }
        if self.started_s.is_some_and(|s| t < s) {
            return;
        }
        self.lines += 1;
        let Some(n) = being_made else { return };
        self.source = CountSource::BeingMade;
        self.push(Sample { t, queue: Some(n.max(0) as f64), made: None });
    }

    /// A per-frame row at host epoch `t` with the running totals `queued` and `made`.
    pub fn frame_counts(&mut self, t: f64, queued: Option<f64>, made: Option<f64>) {
        if self.started_s.is_some_and(|s| t < s) || (queued.is_none() && made.is_none()) {
            return;
        }
        if self.source != CountSource::FrameColumns {
            // the stats line's samples are not mixed with the totals
            self.source = CountSource::FrameColumns;
            self.samples.clear();
            self.rate = None;
            self.lines = 0;
            self.lines_with_compiles = 0;
            self.latest = None;
            self.max_queue = 0.0;
        }
        // thin to one sample a second (per-frame rows come at the frame rate)
        if self.latest.is_some_and(|l| t - l.t < 1.0) {
            return;
        }
        self.lines += 1;
        let queue = match (queued, made) {
            (Some(q), Some(m)) => Some((q - m).max(0.0)),
            _ => None,
        };
        if let Some(m) = made {
            self.first_made.get_or_insert(m);
            self.last_made = Some(m);
        }
        self.push(Sample { t, queue, made });
    }

    fn push(&mut self, s: Sample) {
        if s.queue.is_some_and(|q| q > 0.0) {
            self.lines_with_compiles += 1;
        }
        self.max_queue = self.max_queue.max(s.queue.unwrap_or(0.0));
        self.samples.push_back(s);
        self.latest = Some(s);
        while self.samples.front().is_some_and(|f| s.t - f.t > RATE_WINDOW_S) {
            self.samples.pop_front();
        }
        let first = *self.samples.front().unwrap();
        let span = s.t - first.t;
        if span < MIN_SPAN_S {
            return;
        }
        let r = match (first.made, s.made, first.queue, s.queue) {
            (Some(a), Some(b), _, _) => (b - a) / span,
            (_, _, Some(a), Some(b)) => (a - b) / span,
            _ => return,
        };
        if r > 0.0 {
            // smoothed: half the previous rate, half the newest window's
            let v = self.rate.map(|p| 0.5 * p + 0.5 * r).unwrap_or(r);
            self.rate = Some(v);
            self.rate_peak = self.rate_peak.max(v);
        }
    }

    /// The layer has compile counts (declared, or seen).
    pub fn has_counts(&self) -> bool {
        self.counts_declared || self.source != CountSource::None
    }

    /// The newest queue count, when current at `now`.
    pub fn queue_at(&self, now: f64) -> Option<f64> {
        self.latest.filter(|l| now - l.t <= STALE_S).and_then(|l| l.queue)
    }

    /// The newest queue count and its host time, current or not.
    pub fn latest_queue(&self) -> Option<(f64, f64)> {
        self.latest.and_then(|l| l.queue.map(|q| (l.t, q)))
    }

    pub fn rate(&self) -> Option<f64> {
        self.rate
    }

    /// The progress at host time `now`, `route_done_s` of a route of `route_len_s` played;
    /// `draining`: the route is over and the pass waits for the queue.
    pub fn progress(&self, now: f64, route_done_s: f64, route_len_s: f64, draining: bool) -> WarmProgress {
        let route_len = route_len_s.max(0.0);
        let done = route_done_s.clamp(0.0, route_len);
        let route_left = route_len - done;
        let route_frac = if route_len > 0.0 { done / route_len } else if draining { 1.0 } else { 0.0 };
        let elapsed = self.started_s.map(|s| (now - s).max(0.0)).unwrap_or(0.0);
        if !self.has_counts() {
            return WarmProgress { fraction: route_frac, left_s: Some(route_left), route_only: true, draining, ..Default::default() };
        }
        let queue = self.queue_at(now);
        let left = match queue {
            Some(q) if q <= 0.0 => Some(route_left),
            Some(q) => self.rate.map(|r| route_left + q / r),
            None => None,
        };
        let fraction = match left {
            Some(l) if elapsed + l > 0.0 => (elapsed / (elapsed + l)).min(if l > 0.0 { 0.99 } else { 1.0 }),
            Some(_) => 1.0,
            None => route_frac.min(0.99),
        };
        WarmProgress { fraction, left_s: left, route_only: false, queue, rate_per_s: self.rate.map(|r| (r * 10.0).round() / 10.0), draining }
    }

    /// The warm-up's record for the report's loading section: its duration (first world frame to
    /// `end`), the route and the drain wait, and the compile totals.
    pub fn summary(&self, end: f64, route_s: f64, drain_s: Option<f64>, drained: Option<bool>) -> Value {
        let r3 = |v: f64| (v * 1000.0).round() / 1000.0;
        let Some(start) = self.started_s else {
            return json!({"status": "not_measured", "reason": "the warm-up pass never reached the world"});
        };
        let compiles = if !self.has_counts() {
            json!({"status": "not_measured", "reason": "the layer logs no compile counts"})
        } else {
            json!({"status": "measured", "source": self.source.name(), "samples": self.lines, "samples_with_compiles": self.lines_with_compiles,
                   "max_being_made": self.max_queue, "made_total": match (self.first_made, self.last_made) {
                       (Some(a), Some(b)) => json!(b - a),
                       _ => json!({"status": "not_measured", "reason": "the stats line gives the pipelines being made at that moment, not a running total"}),
                   },
                   "peak_rate_per_s": (self.rate_peak > 0.0).then(|| (self.rate_peak * 10.0).round() / 10.0),
                   "being_made_at_end": self.latest.and_then(|l| l.queue)})
        };
        json!({"status": "measured", "duration_s": r3(end - start), "route_s": r3(route_s),
               "drain_s": drain_s.map(r3), "drained": drained, "compiles": compiles,
               "note": "the warm-up pass, from its first world frame to the end of its route and of the wait for the shaders still being made"})
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_draining_queue_gives_a_rate_and_a_time_left() {
        let mut e = WarmEstimator::new(true);
        e.start(0.0);
        // 1000 being made, 10 made per second
        for i in 0..6 {
            e.stats_line(i as f64 * 5.0, Some(1000 - i * 50));
        }
        let p = e.progress(25.0, 25.0, 100.0, false);
        assert_eq!(p.rate_per_s, Some(10.0));
        // 75 s of route + 750 / 10
        assert!((p.left_s.unwrap() - 150.0).abs() < 1e-9, "{p:?}");
        assert!((p.fraction - 25.0 / 175.0).abs() < 1e-9);
    }

    #[test]
    fn estimating_until_a_rate_is_known_and_route_only_without_counts() {
        let mut e = WarmEstimator::new(true);
        e.start(0.0);
        let p = e.progress(1.0, 0.0, 100.0, false);
        assert_eq!(p.left_s, None, "no count yet");
        e.stats_line(5.0, Some(800));
        assert_eq!(e.progress(5.0, 0.0, 100.0, false).left_s, None, "one sample is no rate");
        e.stats_line(10.0, Some(900));
        assert_eq!(e.progress(10.0, 0.0, 100.0, false).left_s, None, "a growing queue is no rate");
        // an empty queue needs no rate: the route is what is left
        e.stats_line(15.0, Some(0));
        assert_eq!(e.progress(15.0, 10.0, 100.0, false).left_s, Some(90.0));
        // stale counts: estimating again
        assert_eq!(e.progress(60.0, 50.0, 100.0, false).left_s, None);
        let mut n = WarmEstimator::new(false);
        n.start(0.0);
        n.stats_line(5.0, None);
        let p = n.progress(30.0, 30.0, 120.0, false);
        assert!(p.route_only);
        assert_eq!(p.left_s, Some(90.0));
        assert_eq!(p.fraction, 0.25);
        assert_eq!(n.summary(130.0, 120.0, None, None)["compiles"]["status"], "not_measured");
    }

    #[test]
    fn frame_columns_give_the_rate_from_made() {
        let mut e = WarmEstimator::new(false);
        e.start(0.0);
        e.stats_line(1.0, Some(5));
        for i in 0..=20 {
            let t = i as f64;
            e.frame_counts(t, Some(500.0 + 10.0 * t), Some(100.0 + 20.0 * t));
        }
        assert_eq!(e.source, CountSource::FrameColumns);
        let p = e.progress(20.0, 20.0, 20.0, true);
        assert_eq!(p.queue, Some(200.0));
        assert_eq!(p.rate_per_s, Some(20.0));
        assert_eq!(p.left_s, Some(10.0));
        let s = e.summary(20.0, 20.0, Some(0.0), Some(false));
        assert_eq!(s["compiles"]["made_total"], 400.0);
    }
}

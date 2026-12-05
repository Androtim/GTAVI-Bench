// SPDX-License-Identifier: GPL-3.0-or-later
//! The shader warm-up pass's progress and time left (owner, 2026-12-04: "when the tool warms
//! shaders i want a progress % (or progress bar) and a time estimate on how much it's remaining";
//! then: "the "warming shaders: N%" estimation went from 9min to 15 to 30 to 1h to 17min to 25min
//! to 5min / this is bad and will likely get people to close the software, you need to work on a
//! good estimation bro"; and "even clamping the numbers might be a good idea honestly").
//!
//! Why it swung: the compile queue of a cold cache is not a steady backlog. It grows while the
//! world streams in, and it can empty in seconds (Darner's went from 1158 to 0 in about 15 s, 300 s
//! after the first world frame, on 2026-12-04), so the queue over the recent rate is noise. And
//! Darner's per-frame `pipe_made` is a per-frame count, which the first version read as a running
//! total: its "rate" was the difference of two single frames' counts. The raw value was shown as is.
//!
//! The estimate now:
//!
//! - starts from what the warm-up is expected to take ([`crate::warmstats`]: this port's earlier
//!   warm-ups of this game build and path, else other ports', else a shipped default), split into
//!   the settle (first world frame to ready) and the time after ready (the route, whose length is
//!   known, and what comes on top of it);
//! - before ready, blends the learned settle left with the backlog at a robust compile rate (the
//!   median of [`RATES_KEPT`] rates, each over up to [`RATE_WINDOW_S`] of samples), the learned part
//!   weighing more when it is this port's own ([`history_weight`]);
//! - after ready: the learned time after ready, never less than the route still to play, longer
//!   only when the backlog at the robust rate outlasts it; after the route: the backlog, at most the
//!   drain limit;
//! - clamps it to a sane window: at least the route still to play, at most [`CAP_FACTOR`] times
//!   the expected total less the time so far (and the drain limit while draining);
//! - and shows it through [`WarmClock`]: it counts down with the clock, rises at most
//!   [`WarmClock::RISE`] s per second (1 min per 30 s; less for a small value) and falls at most
//!   [`WarmClock::FALL`] s per second faster than the clock: no jumps, no swings.
//!
//! With the route's plan ([`RoutePlan`], [`WarmEstimator::set_route`]: the runner's usual case),
//! progress follows the route's position (owner, 2026-12-04: "why have it stuck at 33% when we're
//! going through shots rapidly because theres no shaders to build or barely any": it was pipelines
//! made over the learned total, 7 of about 2827, while the route was at shot 5 of 10) and the time
//! left is the route still to play at its quiet pace (the skip rules: [`crate::warmskip::quiet_len_s`]),
//! plus the backlog only while shaders are being made. The pipelines made against the learned
//! total push the bar forward only while compiles run ("it can rely on both"); a learned total
//! that is not reached because the cache is already warm never holds the bar or the time left.
//!
//! Without a plan, progress is the time so far over the time so far plus the time left shown, and
//! never goes backwards. The pipelines made are counted where the port logs them (a per-frame column, read
//! as a running total or, once a value goes down, as per-frame counts that are summed).

use crate::status::WarmProgress;
use crate::warmstats::{Basis, Expectation, WarmRecord};

/// A warm-up that is still running never shows more than this share done (100 % means finished).
pub const MAX_RUNNING_FRACTION: f64 = 0.99;
use serde_json::{json, Value};
use std::collections::VecDeque;

/// One compile rate is measured over up to this much of the newest samples.
pub const RATE_WINDOW_S: f64 = 90.0;
/// At least this span of samples before a rate is measured (the stats line comes every ~5 s).
pub const MIN_SPAN_S: f64 = 30.0;
/// A new rate at most this often.
pub const RATE_EVERY_S: f64 = 10.0;
/// The robust rate is the median of this many newest rates.
pub const RATES_KEPT: usize = 6;
/// A queue count older than this is not current.
pub const STALE_S: f64 = 30.0;
/// A settle that runs past its expected length is held at this much left, never less.
pub const SETTLE_FLOOR_S: f64 = 20.0;
/// The time left shown is at most this times the expected total, less the time so far.
pub const CAP_FACTOR: f64 = 1.5;

/// How much the learned settle weighs against the backlog at the compile rate.
pub fn history_weight(b: Basis) -> f64 {
    match b {
        Basis::ThisLayer => 0.75,
        Basis::OtherLayers => 0.5,
        Basis::Default => 0.3,
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Sample {
    t: f64,
    queue: Option<f64>,
    /// Pipelines made since the warm-up's start, where counted.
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

/// The shown time left: counts down at the clock's pace and follows the estimate slowly, inside
/// the window it is given (owner, 2026-12-04: "even clamping the numbers might be a good idea").
#[derive(Debug, Clone, Default, PartialEq)]
pub struct WarmClock {
    /// (shown seconds, host time shown)
    shown: Option<(f64, f64)>,
}

impl WarmClock {
    /// A higher estimate is followed at most this many seconds per second (1 min per 30 s)...
    pub const RISE: f64 = 2.0;
    /// ...and at most this share of the value shown per second (12 % per 10 s).
    pub const RISE_SHARE: f64 = 0.012;
    /// A lower estimate is caught up at most this many seconds per second faster than the clock.
    pub const FALL: f64 = 3.0;

    /// The value to show at host time `t` for the estimate `raw`, inside `[lo, hi]`.
    pub fn show(&mut self, raw: f64, t: f64, lo: f64, hi: f64) -> f64 {
        let lo = if lo.is_finite() { lo.max(0.0) } else { 0.0 };
        let hi = if hi.is_finite() { hi.max(lo) } else { f64::MAX };
        let raw = if raw.is_finite() { raw.clamp(lo, hi) } else { lo };
        let v = match self.shown {
            None => raw,
            Some((last, t_last)) => {
                let dt = (t - t_last).max(0.0);
                let ticking = last - dt;
                if raw < ticking {
                    // lower: at most FALL s per second faster than the clock
                    raw.max(ticking - Self::FALL * dt)
                } else if raw <= last {
                    // between the countdown and the value shown: as is
                    raw
                } else {
                    // higher: slowly
                    raw.min(last + Self::RISE.min(Self::RISE_SHARE * last.max(10.0)) * dt)
                }
            }
        };
        let v = v.clamp(lo, hi);
        self.shown = Some((v, t));
        v
    }

    pub fn shown(&self) -> Option<f64> {
        self.shown.map(|s| s.0)
    }
}

/// A shader was made or being made this recently (seconds): compiles are running.
pub const COMPILING_RECENT_S: f64 = 10.0;
/// A drop of the time left larger than this is shown at once (shots skipped, a still shot ended early).
pub const SNAP_DOWN_S: f64 = 15.0;

/// The warm-up's route as planned: the lead before the timeline (ready to the pin) and each
/// timeline segment's (start, end, length at the quiet pace), timeline seconds.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RoutePlan {
    pub lead_s: f64,
    pub segs: Vec<(f64, f64, f64)>,
    pub end_s: f64,
}

/// Where the route is: its share played by planned time, and the planned and quiet-pace time left.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct RouteAt {
    pub fraction: f64,
    pub planned_left_s: f64,
    pub quiet_left_s: f64,
}

impl RoutePlan {
    pub fn new(lead_s: f64, segs: Vec<(f64, f64, f64)>) -> RoutePlan {
        let end_s = segs.iter().map(|s| s.1).fold(0.0, f64::max);
        RoutePlan { lead_s: if lead_s.is_finite() { lead_s.max(0.0) } else { 0.0 }, segs, end_s }
    }

    /// The planned length (lead and timeline).
    pub fn planned_s(&self) -> f64 {
        self.lead_s + self.end_s
    }

    /// At timeline second `el` (None: before the timeline, the camera setup): the share of the
    /// route played (shot index plus the share of the current shot, by planned time), and the time
    /// left as planned and at the quiet pace.
    pub fn at(&self, el: Option<f64>) -> RouteAt {
        let total = self.planned_s().max(1e-9);
        let Some(el) = el.filter(|e| e.is_finite()) else {
            let quiet: f64 = self.segs.iter().map(|s| s.2).sum();
            return RouteAt { fraction: 0.0, planned_left_s: self.planned_s(), quiet_left_s: self.lead_s + quiet };
        };
        let el = el.clamp(0.0, self.end_s);
        let quiet = self.segs.iter().map(|&(a, b, q)| {
            if b <= el { 0.0 } else if a >= el { q } else { q * (b - el) / (b - a).max(1e-9) }
        }).sum();
        RouteAt { fraction: ((self.lead_s + el) / total).clamp(0.0, 1.0), planned_left_s: self.end_s - el, quiet_left_s: quiet }
    }
}

#[derive(Debug, Clone, Default)]
pub struct WarmEstimator {
    /// Where the route is (the runner sets it every tick); None: by time (no plan).
    route_at: Option<RouteAt>,
    /// Host epoch of the first world frame (the warm-up's start).
    pub started_s: Option<f64>,
    /// Host epoch of ready (the route's start).
    pub ready_s: Option<f64>,
    /// The port is known to log compile counts (the profile says so); otherwise the first count seen.
    pub counts_declared: bool,
    pub source: CountSource,
    /// What this warm-up is expected to take.
    pub expect: Expectation,
    /// The wait for the last compiles after the route is at most this long.
    pub drain_cap_s: Option<f64>,
    drain_from: Option<f64>,
    // the compile signal's newest observation and the newest one that saw pipelines made or being
    // made (host epochs): a still shot ends early on them (crate::warmskip)
    last_seen: Option<f64>,
    last_active: Option<f64>,
    samples: VecDeque<Sample>,
    latest: Option<Sample>,
    rates: VecDeque<f64>,
    last_rate_t: Option<f64>,
    clock: WarmClock,
    fraction: f64,
    // the per-frame `pipe_made` column: the first and last values, their sum, and whether it went down
    made_first: Option<f64>,
    made_last: Option<f64>,
    made_sum: f64,
    made_per_frame: bool,
    // totals over the warm-up
    lines: u64,
    lines_with_compiles: u64,
    max_queue: f64,
    rate_peak: f64,
}

impl WarmEstimator {
    pub fn new(counts_declared: bool) -> WarmEstimator {
        WarmEstimator { counts_declared, ..Default::default() }
    }

    /// With what the warm-up is expected to take (learned, or the shipped default).
    pub fn with_expectation(mut self, e: Expectation) -> WarmEstimator {
        self.expect = e;
        self
    }

    /// The warm-up starts (first world frame, host epoch).
    pub fn start(&mut self, t: f64) {
        self.started_s.get_or_insert(t);
    }

    /// Where the route is now ([`RoutePlan::at`]): progress and time left follow it.
    pub fn set_route(&mut self, at: RouteAt) {
        self.route_at = Some(at);
    }

    /// Shaders are being made or were made in the last [`COMPILING_RECENT_S`].
    pub fn compiling(&self, now: f64) -> bool {
        self.queue_at(now).is_some_and(|q| q > 0.0) || self.last_active.is_some_and(|a| now - a <= COMPILING_RECENT_S)
    }

    /// The route-driven progress (see the module doc): `at` the route's position.
    fn progress_route(&mut self, now: f64, at: RouteAt, draining: bool, base: WarmProgress) -> WarmProgress {
        let queue = base.queue;
        let finished = draining && (!self.has_counts() || queue.is_some_and(|q| q <= 0.0));
        let route_left = if draining { 0.0 } else { at.planned_left_s.max(0.0) };
        if finished {
            self.fraction = 1.0;
            let left = self.clock.show(0.0, now, 0.0, 0.0);
            return WarmProgress { fraction: 1.0, left_s: Some(left), guess: false, route_left_s: Some(0.0), ..base };
        }
        let compiling = self.compiling(now);
        let backlog = match (queue, self.rate()) {
            (Some(q), _) if q <= 0.0 => Some(0.0),
            (Some(q), Some(r)) => Some(q / r),
            _ => None,
        };
        let quiet = if draining { 0.0 } else { at.quiet_left_s.max(0.0).min(route_left) };
        let (raw, lo, hi) = if draining {
            let from = *self.drain_from.get_or_insert(now);
            let cap = self.drain_cap_s.map(|c| (c - (now - from)).max(0.0)).unwrap_or(f64::INFINITY);
            (backlog.unwrap_or(SETTLE_FLOOR_S), 0.0, cap)
        } else {
            // before ready: the settle's rest (learned, within its cap) comes first
            let settle = match self.ready_s {
                None => {
                    let elapsed = self.started_s.map(|s| (now - s).max(0.0)).unwrap_or(0.0);
                    (self.expect.settle_s - elapsed).max(SETTLE_FLOOR_S)
                }
                Some(_) => 0.0,
            };
            // the route at the quiet pace; while compiling, the backlog at the compile rate (the
            // compiling slows the route: at most its planned length, or the drain after it)
            let route = match backlog.filter(|_| compiling) {
                Some(b) => (quiet + b).min(route_left).max(b.min(route_left + self.drain_cap_s.unwrap_or(f64::MAX))),
                None => quiet,
            };
            (settle + route, settle + quiet, f64::INFINITY)
        };
        let shown = self.clock.show(raw, now, lo, hi);
        // shots skipped, a still shot ended early: a large drop is shown at once
        let left = if raw.clamp(lo, hi) < shown - SNAP_DOWN_S {
            self.clock.shown = Some((raw.clamp(lo, hi), now));
            raw.clamp(lo, hi)
        } else {
            shown
        };
        // the route's position; the pipelines made against the learned total only while compiling
        let route_f = if draining { 1.0 } else { at.fraction.clamp(0.0, 1.0) };
        let shader_f = match (base.made, base.made_expected.filter(|e| *e > 0.0)) {
            (Some(m), Some(e)) if compiling => Some(m / e),
            _ => None,
        };
        let f = route_f.max(shader_f.unwrap_or(0.0)).min(MAX_RUNNING_FRACTION);
        self.fraction = self.fraction.max(f).min(MAX_RUNNING_FRACTION);
        WarmProgress { fraction: self.fraction, left_s: Some(left), guess: false, route_left_s: Some(route_left), ..base }
    }

    /// Ready: the route starts (host epoch).
    pub fn ready(&mut self, t: f64) {
        self.ready_s.get_or_insert(t);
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
        self.note_seen(t, n > 0);
        self.source = CountSource::BeingMade;
        self.push(Sample { t, queue: Some(n.max(0) as f64), made: None });
    }

    fn note_seen(&mut self, t: f64, active: bool) {
        if self.last_seen.is_none_or(|l| t > l) {
            self.last_seen = Some(t);
        }
        if active && self.last_active.is_none_or(|l| t > l) {
            self.last_active = Some(t);
        }
    }

    /// What the compile signal has shown (for [`crate::warmskip::still_quiet`]).
    pub fn activity(&self) -> crate::warmskip::Activity {
        crate::warmskip::Activity { last_seen_s: self.last_seen, last_active_s: self.last_active }
    }

    /// Pipelines made since the start: the running total, or the sum of per-frame counts.
    fn made_so_far(&self) -> Option<f64> {
        match (self.made_first, self.made_last) {
            _ if self.made_per_frame => Some(self.made_sum),
            (Some(a), Some(b)) => Some(b - a),
            _ => None,
        }
    }

    /// A per-frame row at host epoch `t` with `queued` (the log's `pipe_queued`) and `made` (its
    /// `pipe_made`). Every row counts: per-frame counts are summed. A running total never goes
    /// down; a column that does is per-frame counts (Darner's), whose `pipe_queued` is then the
    /// pipelines waiting (a gauge); with running totals the queue is queued minus made.
    pub fn frame_counts(&mut self, t: f64, queued: Option<f64>, made: Option<f64>) {
        // counted from the first world frame (the rows before it are the title and the loading)
        if self.started_s.is_none_or(|s| t < s) || (queued.is_none() && made.is_none()) {
            return;
        }
        if self.source != CountSource::FrameColumns {
            // the stats line's samples are not mixed with the columns
            self.source = CountSource::FrameColumns;
            self.samples.clear();
            self.rates.clear();
            self.last_rate_t = None;
            self.lines = 0;
            self.lines_with_compiles = 0;
            self.latest = None;
            self.max_queue = 0.0;
        }
        let prev_made = self.made_last;
        if let Some(m) = made.filter(|m| m.is_finite()) {
            if !self.made_per_frame && self.made_last.is_some_and(|l| m < l) {
                // per-frame counts: the samples so far took them for a running total
                self.made_per_frame = true;
                self.samples.clear();
                self.rates.clear();
                self.last_rate_t = None;
            }
            self.made_first.get_or_insert(m);
            self.made_last = Some(m);
            self.made_sum += m.max(0.0);
        }
        let made_now = self.made_so_far();
        let queue_now = queued.map(|q| self.queue_of(q, made));
        let made_new = made.filter(|m| m.is_finite()).is_some_and(|m| m > 0.0 && (self.made_per_frame || prev_made.is_some_and(|p| m > p)));
        self.note_seen(t, made_new || queue_now.is_some_and(|q| q > 0.0));
        // thin to one sample a second (per-frame rows come at the frame rate)
        if self.latest.is_some_and(|l| t - l.t < 1.0) {
            // the newest values stay current between samples
            if let Some(l) = self.latest.as_mut() {
                l.made = made_now;
                if queue_now.is_some() {
                    l.queue = queue_now;
                }
            }
            return;
        }
        self.lines += 1;
        self.push(Sample { t, queue: queue_now, made: made_now });
    }

    fn queue_of(&self, queued: f64, made: Option<f64>) -> f64 {
        match made {
            Some(m) if self.counts_are_totals() => (queued - m).max(0.0),
            _ => queued.max(0.0),
        }
    }

    /// The columns look like running totals (more than one value, none going down) rather than
    /// per-frame counts.
    fn counts_are_totals(&self) -> bool {
        !self.made_per_frame && self.made_first.zip(self.made_last).is_some_and(|(a, b)| b > a)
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
        if span < MIN_SPAN_S || self.last_rate_t.is_some_and(|l| s.t - l < RATE_EVERY_S) {
            return;
        }
        let r = match (first.made, s.made, first.queue, s.queue) {
            (Some(a), Some(b), _, _) => (b - a) / span,
            (_, _, Some(a), Some(b)) => (a - b) / span,
            _ => return,
        };
        self.last_rate_t = Some(s.t);
        if r > 0.0 {
            self.rates.push_back(r);
            while self.rates.len() > RATES_KEPT {
                self.rates.pop_front();
            }
            if let Some(m) = self.rate() {
                self.rate_peak = self.rate_peak.max(m);
            }
        }
    }

    /// The port has compile counts (declared, or seen).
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

    /// The robust compile rate (pipelines per second): the median of the newest window rates.
    pub fn rate(&self) -> Option<f64> {
        if self.rates.is_empty() {
            return None;
        }
        let mut v: Vec<f64> = self.rates.iter().copied().collect();
        v.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let n = v.len();
        Some(if n % 2 == 1 { v[n / 2] } else { 0.5 * (v[n / 2 - 1] + v[n / 2]) })
    }

    /// The unsmoothed estimate of the time left at `now`, and the window it is shown in (lo, hi).
    fn estimate(&mut self, now: f64, route_left: f64, route_len: f64, draining: bool) -> (f64, f64, f64) {
        let elapsed = self.started_s.map(|s| (now - s).max(0.0)).unwrap_or(0.0);
        let backlog = match (self.queue_at(now), self.rate()) {
            (Some(q), _) if q <= 0.0 => Some(0.0),
            (Some(q), Some(r)) => Some(q / r),
            _ => None,
        };
        let wh = history_weight(self.expect.basis);
        let total = self.expect.total_s(route_len);
        let hi = (CAP_FACTOR * total - elapsed).max(route_left + SETTLE_FLOOR_S);
        if draining {
            // after the route: the backlog, at most what is left of the drain limit
            let from = *self.drain_from.get_or_insert(now);
            let cap = self.drain_cap_s.map(|c| (c - (now - from)).max(0.0)).unwrap_or(hi);
            return (backlog.unwrap_or(SETTLE_FLOOR_S), 0.0, cap.min(hi));
        }
        let after = self.expect.after_ready_s(route_len);
        let raw = match self.ready_s {
            None => {
                let learned = (self.expect.settle_s - elapsed).max(SETTLE_FLOOR_S);
                let settle = match backlog {
                    Some(b) => wh * learned + (1.0 - wh) * b.max(SETTLE_FLOOR_S),
                    None => learned,
                };
                settle + after
            }
            Some(ready) => {
                let base = (after - (now - ready)).max(route_left);
                // the backlog outlasting the route: the drain wait, at most its limit
                let tail = backlog.map(|b| b.min(route_left + self.drain_cap_s.unwrap_or(f64::MAX))).unwrap_or(0.0);
                base.max(wh * base + (1.0 - wh) * tail)
            }
        };
        (raw, route_left, hi)
    }

    /// The progress at host time `now`, `route_done_s` of a route of `route_len_s` played;
    /// `draining`: the route is over and the pass waits for the queue.
    pub fn progress(&mut self, now: f64, route_done_s: f64, route_len_s: f64, draining: bool) -> WarmProgress {
        let route_len = route_len_s.max(0.0);
        let done = route_done_s.clamp(0.0, route_len);
        let route_left = route_len - done;
        let queue = self.queue_at(now);
        let base = WarmProgress {
            route_only: !self.has_counts(),
            queue,
            rate_per_s: self.rate().map(|r| (r * 10.0).round() / 10.0),
            draining,
            basis: self.expect.basis,
            made: self.made_so_far().filter(|_| self.source == CountSource::FrameColumns),
            made_expected: self.expect.made,
            ..Default::default()
        };
        let Some(start) = self.started_s else {
            return base;
        };
        if let Some(at) = self.route_at {
            return self.progress_route(now, at, draining, base);
        }
        let elapsed = (now - start).max(0.0);
        let finished = draining && route_left <= 0.0 && (!self.has_counts() || queue.is_some_and(|q| q <= 0.0));
        let left = if finished {
            self.clock.show(0.0, now, 0.0, 0.0)
        } else {
            let (raw, lo, hi) = self.estimate(now, route_left, route_len, draining);
            self.clock.show(raw, now, lo, hi)
        };
        // The percent is one number for the overlay and the app. It reads 100 % only when the
        // warm-up has finished (route done and queue drained); while running it is at most 99 %.
        // With an expected pipeline total learned from earlier warm-ups it is pipelines made over
        // that total; a guess (no learned total, or the total reached while the route still
        // plays) is by time: elapsed over elapsed plus the time left shown, which is route time
        // remaining plus the drain estimate.
        let time_f = if finished { 1.0 } else { (elapsed / (elapsed + left).max(1e-9)).min(MAX_RUNNING_FRACTION) };
        let learned_total = base.made_expected.filter(|e| *e > 0.0);
        let by_made = match (base.made, learned_total) {
            (Some(m), Some(e)) if m < e => Some((m / e).min(MAX_RUNNING_FRACTION)),
            _ => None,
        };
        let guess = !finished && by_made.is_none() && (learned_total.is_some() || self.expect.basis != Basis::ThisLayer);
        let f = if finished { 1.0 } else { by_made.unwrap_or(time_f) };
        self.fraction = if finished { 1.0 } else { self.fraction.max(f).min(MAX_RUNNING_FRACTION) };
        WarmProgress { fraction: self.fraction, left_s: Some(left), guess, route_left_s: Some(route_left), ..base }
    }

    /// This warm-up's record for the learned stats ([`crate::warmstats`]), ending at `end`.
    pub fn record(&self, layer: &str, end: f64, route_s: f64, drain_s: Option<f64>, drained: Option<bool>) -> Option<WarmRecord> {
        let start = self.started_s?;
        let ready = self.ready_s.unwrap_or(start);
        Some(WarmRecord {
            at: end,
            layer: layer.into(),
            settle_s: (ready - start).max(0.0),
            after_ready_s: (end - ready).max(0.0),
            route_s,
            duration_s: (end - start).max(0.0),
            drain_s,
            drained,
            made: self.made_so_far().filter(|_| self.source == CountSource::FrameColumns),
            max_queue: self.has_counts().then_some(self.max_queue),
            // Since 1.0.17 no port translates the whole game before launch: this warm-up's
            // route translated the shaders it used.
            translated_in_game: Some(true),
            ..Default::default()
        })
    }

    /// The warm-up's record for the report's loading section: its duration (first world frame to
    /// `end`), the route and the drain wait, and the compile totals.
    pub fn summary(&self, end: f64, route_s: f64, drain_s: Option<f64>, drained: Option<bool>) -> Value {
        let r3 = |v: f64| (v * 1000.0).round() / 1000.0;
        let Some(start) = self.started_s else {
            return json!({"status": "not_measured", "reason": "the warm-up pass never reached the world"});
        };
        let compiles = if !self.has_counts() {
            json!({"status": "not_measured", "reason": "the port logs no compile counts"})
        } else {
            json!({"status": "measured", "source": self.source.name(), "samples": self.lines, "samples_with_compiles": self.lines_with_compiles,
                   "max_being_made": self.max_queue, "made_total": match self.made_so_far().filter(|_| self.source == CountSource::FrameColumns) {
                       Some(m) => json!(m),
                       None => json!({"status": "not_measured", "reason": "the stats line gives the pipelines being made at that moment, not a running total"}),
                   },
                   "made_counted_as": if self.made_per_frame { "per-frame counts, summed" } else { "a running total" },
                   "peak_rate_per_s": (self.rate_peak > 0.0).then(|| (self.rate_peak * 10.0).round() / 10.0),
                   "being_made_at_end": self.latest.and_then(|l| l.queue)})
        };
        json!({"status": "measured", "duration_s": r3(end - start), "route_s": r3(route_s),
               "settle_s": self.ready_s.map(|r| r3(r - start)),
               "drain_s": drain_s.map(r3), "drained": drained, "compiles": compiles,
               "expected": {"basis": self.expect.basis, "runs": self.expect.runs, "total_s": r3(self.expect.total_s(route_s))},
               "note": "the warm-up pass, from its first world frame to the end of its route and of the wait for the shaders still being made"})
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Ten 40 s shots that take 20 s each at the quiet pace.
    fn ten_shots() -> RoutePlan {
        RoutePlan::new(0.0, (0..10).map(|i| (i as f64 * 40.0, (i + 1) as f64 * 40.0, 20.0)).collect())
    }

    fn expecting(made: f64) -> WarmEstimator {
        let mut e = WarmEstimator::new(true).with_expectation(Expectation { made: Some(made), ..Default::default() });
        e.start(0.0);
        e.ready(10.0);
        e
    }

    /// The owner, 2026-12-04 (1.0.2, "Warm shaders and run"): shot 5 of 10, 7 shaders made of about
    /// 2827 in earlier warm-ups, nothing compiling: the bar follows the route (about 50 %, not 0 %)
    /// and the time left is the rest of the route at the quiet pace, dropping as the route advances.
    #[test]
    fn few_compiles_follow_the_route() {
        let plan = ten_shots();
        let mut e = expecting(2827.0);
        e.frame_counts(11.0, Some(0.0), Some(0.0));
        e.frame_counts(12.0, Some(7.0), Some(7.0));
        e.set_route(plan.at(Some(190.0)));
        let p = e.progress(100.0, 0.0, 400.0, false);
        assert_eq!(p.made, Some(7.0));
        assert!(!e.compiling(100.0));
        assert!((0.45..=0.55).contains(&p.fraction), "about 50 %: {p:?}");
        assert!(!p.guess);
        // the rest of shot 5 (10 of its 40 s, 5 s at the quiet pace) and five more shots at 20 s
        let left = p.left_s.unwrap();
        assert!((left - 105.0).abs() < 1.0, "{left}");
        let w = crate::status::warm_lines(&p);
        assert!(w[0].text.starts_with("Warming shaders: 4") || w[0].text.starts_with("Warming shaders: 5"), "{w:?}");
        // shots skipped: the route at 300 s of 400, a quarter left: the time left drops at once
        e.set_route(plan.at(Some(300.0)));
        let p2 = e.progress(105.0, 0.0, 400.0, false);
        assert!((0.74..=0.76).contains(&p2.fraction), "{p2:?}");
        assert!((p2.left_s.unwrap() - 50.0).abs() < 1.0, "{p2:?}");
        // the time left scales with the route still to play
        assert!((p2.left_s.unwrap() / left - 50.0 / 105.0).abs() < 0.02);
    }

    /// Heavy compiles: the shaders made against the learned total push the bar past the route, and
    /// the backlog at the compile rate adds time to the route's quiet pace.
    #[test]
    fn heavy_compiles_add_time_and_push_the_bar() {
        let plan = ten_shots();
        let mut e = expecting(2827.0);
        for i in 0..=89 {
            let t = 11.0 + i as f64;
            let made = 15.0 * i as f64;
            e.frame_counts(t, Some(made + 300.0), Some(made));
        }
        let now = 100.0;
        assert!(e.compiling(now));
        let rate = e.rate().unwrap();
        assert!((rate - 15.0).abs() < 0.5, "{rate}");
        let at = plan.at(Some(40.0));
        e.set_route(at);
        let p = e.progress(now, 0.0, 400.0, false);
        let shader_f = p.made.unwrap() / 2827.0;
        assert!(shader_f > at.fraction);
        assert!((p.fraction - shader_f).abs() < 1e-9, "the shader signal leads while compiling: {p:?}");
        // 180 s at the quiet pace plus the 300 queued at 15 per second
        let left = p.left_s.unwrap();
        assert!(left > at.quiet_left_s + 15.0 && left <= at.planned_left_s, "{left} vs quiet {}", at.quiet_left_s);
        // the compiles stop and the cache is warm: the learned total no longer counts, the route does
        let mut q = expecting(2827.0);
        q.frame_counts(11.0, Some(0.0), Some(0.0));
        q.set_route(plan.at(Some(40.0)));
        let p = q.progress(100.0, 0.0, 400.0, false);
        assert!((p.fraction - 0.1).abs() < 1e-9 && (p.left_s.unwrap() - 180.0).abs() < 1e-6, "{p:?}");
    }

    #[test]
    fn route_plan_positions() {
        let plan = RoutePlan::new(20.0, vec![(0.0, 40.0, 20.0), (40.0, 80.0, 40.0)]);
        assert_eq!(plan.planned_s(), 100.0);
        let a = plan.at(None);
        assert_eq!((a.fraction, a.planned_left_s, a.quiet_left_s), (0.0, 100.0, 80.0));
        let a = plan.at(Some(20.0));
        assert_eq!((a.fraction, a.planned_left_s, a.quiet_left_s), (0.4, 60.0, 50.0));
        let a = plan.at(Some(500.0));
        assert_eq!((a.fraction, a.planned_left_s, a.quiet_left_s), (1.0, 0.0, 0.0));
    }

    fn exp(settle: f64, extra: f64, basis: Basis) -> Expectation {
        Expectation { settle_s: settle, after_extra_s: extra, made: None, route_saved_s: 0.0, basis, runs: 1, load_s: None }
    }

    #[test]
    fn the_clock_counts_down_and_never_jumps() {
        let mut c = WarmClock::default();
        assert_eq!(c.show(600.0, 0.0, 0.0, 10_000.0), 600.0, "the first value is the estimate");
        assert_eq!(c.show(590.0, 10.0, 0.0, 10_000.0), 590.0, "with the clock");
        // a far higher estimate (3600 s): at most 1 min per 30 s
        let v = c.show(3600.0, 40.0, 0.0, 10_000.0);
        assert!((v - (590.0 + 60.0)).abs() < 1e-9, "{v}");
        // a far lower one (60 s): at most 4 s per second down (the clock and 3 s per second more)
        let v2 = c.show(60.0, 50.0, 0.0, 10_000.0);
        assert!((v2 - (v - 40.0)).abs() < 1e-9, "{v2}");
        // a small value rises by a share of itself, not 2 s per second
        let mut c = WarmClock::default();
        c.show(30.0, 0.0, 0.0, 10_000.0);
        let v = c.show(300.0, 10.0, 0.0, 10_000.0);
        assert!((v - (30.0 + 0.012 * 30.0 * 10.0)).abs() < 1e-9, "{v}");
        // the window clamps: never below what is surely left, never above the cap
        let mut c = WarmClock::default();
        assert_eq!(c.show(5.0, 0.0, 120.0, 900.0), 120.0);
        let v = c.show(5000.0, 1.0, 0.0, 900.0);
        assert!((v - (120.0 + 0.012 * 120.0)).abs() < 1e-9, "{v}");
        assert_eq!(c.show(5000.0, 2.0, 0.0, 100.0), 100.0, "the cap wins over the value shown");
    }

    #[test]
    fn the_first_estimate_is_the_expected_length_and_the_route_bounds_it() {
        let mut e = WarmEstimator::new(true).with_expectation(exp(200.0, 60.0, Basis::Default));
        assert_eq!(e.progress(0.0, 0.0, 300.0, false).left_s, None, "not started");
        e.start(0.0);
        let p = e.progress(0.0, 0.0, 300.0, false);
        assert_eq!(p.left_s, Some(560.0), "settle 200 + route 300 + 60 on top");
        assert_eq!(p.basis, Basis::Default);
        // the settle runs past its expected length: held, with the route still ahead
        for t in 1..=400 {
            e.progress(t as f64, 0.0, 300.0, false);
        }
        let p = e.progress(400.0, 0.0, 300.0, false);
        assert!((p.left_s.unwrap() - (SETTLE_FLOOR_S + 360.0)).abs() < 1e-6, "{p:?}");
        // ready: the learned time after ready, never less than the route left
        e.ready(400.0);
        for t in 401..=700 {
            e.progress(t as f64, t as f64 - 400.0, 300.0, false);
        }
        let p = e.progress(700.0, 300.0, 300.0, false);
        assert!((p.left_s.unwrap() - 60.0).abs() < 1e-6, "{p:?}");
        // the route over, the queue empty: done
        e.stats_line(701.0, Some(0));
        let p = e.progress(701.0, 300.0, 300.0, true);
        assert_eq!((p.left_s, p.fraction), (Some(0.0), 1.0));
    }

    #[test]
    fn a_robust_rate_from_a_draining_queue() {
        let mut e = WarmEstimator::new(true);
        e.start(0.0);
        // 1000 being made, 10 made per second, a stats line every 5 s
        for i in 0..=18 {
            e.stats_line(i as f64 * 5.0, Some(1000 - i * 50));
        }
        assert_eq!(e.progress(90.0, 0.0, 100.0, false).rate_per_s, Some(10.0));
        // a burst (the queue empties at once) moves one window rate, not the median
        let mut e = WarmEstimator::new(true);
        e.start(0.0);
        for i in 0..=30 {
            let q = if i < 30 { 1000 - i * 10 } else { 0 };
            e.stats_line(i as f64 * 5.0, Some(q));
        }
        let r = e.rate().unwrap();
        assert!((r - 2.0).abs() < 1e-9, "{r}");
    }

    #[test]
    fn per_frame_counts_are_summed_and_running_totals_differenced() {
        // Darner: pipe_queued is the pipelines waiting, pipe_made the pipelines made in that frame
        let mut e = WarmEstimator::new(false);
        e.start(0.0);
        e.stats_line(1.0, Some(5));
        for i in 0..=1200 {
            let t = i as f64 * 0.1;
            e.frame_counts(t, Some(1000.0 - 0.5 * i as f64), Some(if i % 2 == 0 { 1.0 } else { 0.0 }));
        }
        assert_eq!(e.source, CountSource::FrameColumns);
        let p = e.progress(120.0, 0.0, 300.0, false);
        assert_eq!(p.queue, Some(400.0));
        assert_eq!(p.made, Some(601.0));
        assert_eq!(p.rate_per_s, Some(5.0));
        assert_eq!(e.summary(120.0, 300.0, None, None)["compiles"]["made_total"], 601.0);
        // running totals: queued minus made, the rate from made
        let mut e = WarmEstimator::new(false);
        e.start(0.0);
        for i in 0..=60 {
            let t = i as f64;
            e.frame_counts(t, Some(2000.0 + 10.0 * t), Some(100.0 + 20.0 * t));
        }
        let p = e.progress(60.0, 0.0, 300.0, false);
        assert_eq!(p.queue, Some(2600.0 - 1300.0));
        assert_eq!(p.rate_per_s, Some(20.0));
        assert_eq!(p.made, Some(1200.0));
    }

    #[test]
    fn route_only_without_counts_and_the_record() {
        let mut n = WarmEstimator::new(false).with_expectation(exp(100.0, 20.0, Basis::ThisLayer));
        n.start(0.0);
        n.stats_line(5.0, None);
        n.ready(100.0);
        let p = n.progress(130.0, 30.0, 120.0, false);
        assert!(p.route_only);
        assert!((p.left_s.unwrap() - 110.0).abs() < 1e-6, "{p:?}");
        assert_eq!(n.summary(240.0, 120.0, None, None)["compiles"]["status"], "not_measured");
        let r = n.record("victory", 250.0, 120.0, Some(5.0), Some(true)).unwrap();
        assert_eq!((r.settle_s, r.after_ready_s, r.duration_s, r.made, r.max_queue), (100.0, 150.0, 250.0, None, None));
        assert!(WarmEstimator::new(true).record("x", 1.0, 1.0, None, None).is_none(), "no record before the world");
    }

    #[test]
    fn never_whole_until_finished_and_the_learned_total_drives_the_percent() {
        // the route over, the queue still being made: 99 % at most, never 100 %
        let mut e = WarmEstimator::new(true).with_expectation(exp(10.0, 10.0, Basis::ThisLayer));
        e.start(0.0);
        e.ready(10.0);
        e.stats_line(500.0, Some(5));
        let p = e.progress(500.0, 100.0, 100.0, true);
        assert!(p.fraction <= MAX_RUNNING_FRACTION && p.fraction < 1.0, "{p:?}");
        // a learned total of pipelines: made / total; a guess once it is reached
        let mut e = WarmEstimator::new(false).with_expectation(Expectation { settle_s: 100.0, after_extra_s: 20.0, made: Some(800.0), route_saved_s: 0.0, basis: Basis::ThisLayer, runs: 1, load_s: None });
        e.start(0.0);
        for i in 0..=200 {
            e.frame_counts(i as f64, Some(50.0), Some(2.0 * i as f64));
        }
        let p = e.progress(200.0, 0.0, 300.0, false);
        assert!(!p.guess, "{p:?}");
        assert!((p.fraction - 400.0 / 800.0).abs() < 1e-9, "{p:?}");
        for i in 201..=600 {
            e.frame_counts(i as f64, Some(50.0), Some(2.0 * i as f64));
        }
        let p = e.progress(600.0, 0.0, 300.0, false);
        assert!(p.guess, "the learned total is reached: by time now {p:?}");
        assert!(p.fraction <= MAX_RUNNING_FRACTION, "{p:?}");
        assert_eq!(p.route_left_s, Some(300.0));
        // a first warm-up (no learned total) is a guess from the start
        let mut e = WarmEstimator::new(true);
        e.start(0.0);
        assert!(e.progress(1.0, 0.0, 300.0, false).guess);
    }

    #[test]
    fn the_compile_activity_feeds_the_still_shot_exit() {
        use crate::warmskip::still_quiet;
        // stats lines: 3 being made at 100, none at 105 and 110
        let mut e = WarmEstimator::new(true);
        e.start(0.0);
        assert_eq!(e.activity().last_seen_s, None, "no signal yet: a still keeps its length");
        e.stats_line(100.0, Some(3));
        e.stats_line(105.0, Some(0));
        e.stats_line(110.0, Some(0));
        let a = e.activity();
        assert_eq!((a.last_seen_s, a.last_active_s), (Some(110.0), Some(100.0)));
        // a shot that started at 101: nothing made since, newest observation 110
        assert!(still_quiet(&a, 101.0, 110.0, 2.0));
        // one that started at 99 saw the 3 being made at 100: quiet only from then
        assert!(still_quiet(&a, 99.0, 110.0, 2.0), "10 s without any since 100");
        assert!(!still_quiet(&a, 99.0, 110.0, 12.0));
        // per-frame columns (Darner's pipe_made per frame): a frame that made pipelines is activity
        let mut f = WarmEstimator::new(true);
        f.start(0.0);
        f.frame_counts(1.0, Some(0.0), Some(0.0));
        f.frame_counts(2.0, Some(0.0), Some(4.0));
        f.frame_counts(3.0, Some(0.0), Some(0.0));
        f.frame_counts(4.5, Some(0.0), Some(0.0));
        let a = f.activity();
        assert_eq!((a.last_seen_s, a.last_active_s), (Some(4.5), Some(2.0)));
        assert!(still_quiet(&a, 1.5, 4.5, 2.0));
        assert!(!still_quiet(&a, 1.5, 4.5, 3.0), "2.5 s quiet since the frame at 2.0: not yet 3 s");
        // running totals: only an increase is activity
        let mut t = WarmEstimator::new(true);
        t.start(0.0);
        t.frame_counts(1.0, Some(0.0), Some(10.0));
        t.frame_counts(2.0, Some(0.0), Some(10.0));
        assert_eq!(t.activity().last_active_s, None);
        t.frame_counts(3.0, Some(0.0), Some(12.0));
        assert_eq!(t.activity().last_active_s, Some(3.0));
    }
}

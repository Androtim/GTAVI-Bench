// SPDX-License-Identifier: GPL-3.0-or-later
//! The title gate: after its boot screens the game waits on the title screen for one A (Enter).
//! A press sent before the title is up is lost (run 2: the press went 6 s before the title first
//! drew, under load). The gate reads the port's draw counts over a rolling `window_s`, by their
//! median and maximum. Recorded on landing11 (runs val2 and val3, replayed in `tests/replay.rs`):
//! the boot screens draw 0-2 a frame; the title cycles 11, 22, 0 (about 2/3 at 11: 1 s median 11,
//! max 22; the stats line's 5 s mean 11.0); the loading screen after the press draws 4 or 8 (median
//! 4, max 8); a later loading artwork draws 9-12 (max 18-24), indistinguishable from the title but
//! only reached after it was left. The title is up when the median is at least `draws_min`, or
//! the maximum at least `peak_min` with the median at least `peak_median_min`. Once that has held
//! for `settle_s` the tool presses, and presses again when the title has not been left `retry_s`
//! later (at most `max_presses`). The title is left when, for `change_s`, the same test fails or
//! the median moves off the title's level. Pure logic: the runner feeds samples (through
//! [`crate::nav::NavDetectors`]) and acts on [`TitleGate::next`].

use crate::pyfmt::median;
use std::collections::VecDeque;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct TitleCriteria {
    /// The title's draws have a rolling median of at least this many a frame (title 11; boot 0-2,
    /// loading 4) ...
    pub draws_min: f64,
    /// ... or a rolling maximum of at least this many (title 22; loading 8) ...
    #[serde(default = "d_peak_min")]
    pub peak_min: f64,
    /// ... with a median of at least this many.
    #[serde(default = "d_peak_median_min")]
    pub peak_median_min: f64,
    /// ... for this long without a break before the press.
    pub settle_s: f64,
    /// Draws are judged by their median and maximum over this many seconds.
    pub window_s: f64,
    /// The title is left when the draws move off its level by more than this fraction ...
    pub change_frac: f64,
    /// ... and at least this many draws ...
    pub change_min_draws: f64,
    /// ... for this long.
    pub change_s: f64,
    /// Press again when the title has not been left this long after a press.
    pub retry_s: f64,
    pub max_presses: u32,
    /// From the port's first frame: no title within this long ends the run (TITLE_NOT_REACHED).
    pub timeout_s: f64,
    /// A world-level draw count before the title settles: no title gate on this boot.
    pub world_draws_min: f64,
}

fn d_peak_min() -> f64 {
    20.0
}
fn d_peak_median_min() -> f64 {
    6.0
}

impl Default for TitleCriteria {
    fn default() -> Self {
        TitleCriteria { draws_min: 9.0, peak_min: d_peak_min(), peak_median_min: d_peak_median_min(), settle_s: 3.0, window_s: 1.0, change_frac: 0.25, change_min_draws: 3.0, change_s: 0.5,
                        retry_s: 10.0, max_presses: 3, timeout_s: 240.0, world_draws_min: 1000.0 }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Wait,
    Press,
    /// The title is up, every press was sent and it is still up: stop pressing.
    Exhausted,
    /// No title within the timeout.
    NotReached,
    /// The title was left (or the world came first): the gate is behind us.
    Passed,
}

impl TitleCriteria {
    /// Do draws with this rolling median and maximum look like the title screen?
    pub fn is_title(&self, median: f64, max: f64) -> bool {
        median >= self.draws_min || (max >= self.peak_min && median >= self.peak_median_min)
    }
}

/// Median and maximum of the samples of the last `window_s` seconds (the newest always counts).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RollingStats {
    q: VecDeque<(f64, f64)>,
    scratch: Vec<f64>,
}

impl RollingStats {
    pub fn push(&mut self, t: f64, v: f64, window_s: f64) -> (f64, f64) {
        self.q.push_back((t, v));
        while self.q.front().is_some_and(|f| f.0 <= t - window_s) && self.q.len() > 1 {
            self.q.pop_front();
        }
        self.scratch.clear();
        self.scratch.extend(self.q.iter().map(|x| x.1));
        let max = self.scratch.iter().cloned().fold(f64::MIN, f64::max);
        (median(&self.scratch), max)
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct TitleGate {
    pub crit: TitleCriteria,
    recent: RollingStats,
    run_start: Option<f64>,
    run_samples: Vec<f64>,
    /// When the settled title run began (the title's first frames).
    pub first_drawn_t: Option<f64>,
    /// When the title had held for `settle_s` (detection).
    pub detected_t: Option<f64>,
    pub title_draws: Option<f64>,
    off_since: Option<f64>,
    pub left_t: Option<f64>,
    pub left_draws: Option<f64>,
    pub world_first: bool,
    /// The newest sample's time: draw counts read from a log arrive late, so a retry waits until
    /// they reach `retry_s` past the press (1.0.16).
    pub newest_t: Option<f64>,
}

impl TitleGate {
    pub fn new(crit: TitleCriteria) -> Self {
        TitleGate { crit, ..Default::default() }
    }

    /// One draw-count sample at host epoch `t`.
    pub fn feed(&mut self, t: f64, draws: f64) {
        self.newest_t = Some(self.newest_t.map_or(t, |n| n.max(t)));
        if self.left_t.is_some() {
            return;
        }
        let (m, mx) = self.recent.push(t, draws, self.crit.window_s);
        match self.title_draws {
            None => {
                if m >= self.crit.world_draws_min {
                    self.left_t = Some(t);
                    self.left_draws = Some(m);
                    self.world_first = true;
                } else if self.crit.is_title(m, mx) {
                    let rs = *self.run_start.get_or_insert(t);
                    self.run_samples.push(m);
                    if t - rs >= self.crit.settle_s {
                        self.first_drawn_t = Some(rs);
                        self.detected_t = Some(t);
                        self.title_draws = Some(median(&self.run_samples));
                    }
                } else {
                    self.run_start = None;
                    self.run_samples.clear();
                }
            }
            Some(td) => {
                let tol = (td * self.crit.change_frac).max(self.crit.change_min_draws);
                if !self.crit.is_title(m, mx) || (m - td).abs() > tol {
                    let os = *self.off_since.get_or_insert(t);
                    if t - os >= self.crit.change_s {
                        self.left_t = Some(os);
                        self.left_draws = Some(m);
                    }
                } else {
                    self.off_since = None;
                }
            }
        }
    }

    /// What to do at `now`, given the port's first frame and the presses sent so far.
    pub fn next(&self, now: f64, first_frame: f64, presses: &[f64]) -> Action {
        if self.left_t.is_some() {
            return Action::Passed;
        }
        if self.detected_t.is_none() {
            return if now - first_frame > self.crit.timeout_s { Action::NotReached } else { Action::Wait };
        }
        match presses.last() {
            None => Action::Press,
            Some(&p) if now - p >= self.crit.retry_s => {
                // 1.0.16 (run of 2026-12-05 12:45: press 1 passed the title, press 2 went out 5 s
                // after it was left, its draws not read yet): again only when the draw counts read
                // reach `retry_s` past the press and still show the title; with no new count for
                // another `retry_s`, as before
                let seen = self.newest_t.is_some_and(|n| n - p >= self.crit.retry_s);
                if !seen && now - p < 2.0 * self.crit.retry_s {
                    return Action::Wait;
                }
                if (presses.len() as u32) < self.crit.max_presses { Action::Press } else { Action::Exhausted }
            }
            _ => Action::Wait,
        }
    }

    /// The presses sent before the title was left (all of them while it was not): a press that went
    /// out after it, its draw counts not read yet, was not needed and is no retry.
    pub fn presses_before_left(&self, presses: &[f64]) -> usize {
        presses.iter().filter(|&&p| self.left_t.is_none_or(|l| p <= l + 0.05)).count()
    }

    /// How the gate was passed: "tool press" (within `retry_s` + `change_s` of one of the tool's
    /// presses), "world first" (no title on this boot), "not after a tool press" (before the first
    /// press, or long after the last: someone else's press, or the game moved on by itself), or
    /// null (not passed while watched).
    pub fn passed_by(&self, presses: &[f64]) -> Option<&'static str> {
        let l = self.left_t?;
        if self.world_first {
            return Some("world first");
        }
        let near = presses.iter().any(|&p| p <= l + 0.05 && l - p <= self.crit.retry_s + self.crit.change_s);
        Some(if near { "tool press" } else { "not after a tool press" })
    }

    /// The run.json record; times are seconds from the port's first frame.
    pub fn record(&self, first_frame: Option<f64>, presses: &[f64]) -> Value {
        let rel = |t: Option<f64>| match (t, first_frame) {
            (Some(t), Some(f)) => json!(((t - f) * 1000.0).round() / 1000.0),
            _ => Value::Null,
        };
        json!({
            "criteria": serde_json::to_value(&self.crit).unwrap_or(Value::Null),
            "first_drawn_s": rel(self.first_drawn_t), "detected_s": rel(self.detected_t), "title_draws": self.title_draws,
            "presses": presses.len(), "press_times_s": presses.iter().map(|p| rel(Some(*p))).collect::<Vec<_>>(),
            "presses_before_left": self.presses_before_left(presses),
            "left_s": rel(self.left_t), "left_draws": self.left_draws,
            "passed_by": self.passed_by(presses),
        })
    }
}

/// The fallback when the title gate never fires (no title seen in the draw counts, or no draw
/// counts at all): one A every `every_s` from `after_s` after the port's first frame (or its
/// window), at most `max_presses`, until the title is seen (the gate takes over), the title is
/// left, or world-level draws appear. A port never sits on its title screen in silence (Arbor-mix
/// report, 2026-12-05: 15 minutes on the title without a press). `every_s` 0: off.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct TimedPressCriteria {
    pub after_s: f64,
    pub every_s: f64,
    pub max_presses: u32,
}

impl Default for TimedPressCriteria {
    fn default() -> Self {
        TimedPressCriteria { after_s: 90.0, every_s: 5.0, max_presses: 24 }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimedAction {
    Wait,
    Press,
    /// The gate sees the title, the title was left or the world is drawn: no more timed presses.
    Done,
    /// Every timed press was sent and nothing moved: stop pressing (the user is told to press A).
    Exhausted,
}

impl TimedPressCriteria {
    /// What to do at `now`: `start` is the port's first frame (or its window), `timed` the timed
    /// presses sent so far, `last_press` the newest press of any kind (gate or timed),
    /// `world_drawn` a world-level draw count is the newest seen.
    pub fn next(&self, now: f64, start: f64, timed: &[f64], last_press: Option<f64>, gate: &TitleGate, world_drawn: bool) -> TimedAction {
        if gate.detected_t.is_some() || gate.left_t.is_some() || world_drawn {
            return TimedAction::Done;
        }
        if self.every_s <= 0.0 || now - start < self.after_s {
            return TimedAction::Wait;
        }
        if timed.len() as u32 >= self.max_presses {
            return TimedAction::Exhausted;
        }
        match last_press {
            Some(p) if now - p < self.every_s => TimedAction::Wait,
            _ => TimedAction::Press,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn crit() -> TitleCriteria {
        TitleCriteria { settle_s: 0.5, window_s: 0.2, retry_s: 2.0, timeout_s: 5.0, ..Default::default() }
    }

    /// 60 samples a second of `f(t)` from `a` to `b`
    fn run(g: &mut TitleGate, a: f64, b: f64, f: impl Fn(f64) -> f64) {
        let mut t = a;
        while t < b {
            g.feed(t, f(t));
            t += 1.0 / 60.0;
        }
    }

    #[test]
    fn a_late_title_is_detected_after_it_settles() {
        let mut g = TitleGate::new(crit());
        run(&mut g, 0.0, 3.0, |_| 1.0);
        assert_eq!(g.next(3.0, 0.0, &[]), Action::Wait);
        run(&mut g, 3.0, 3.4, |_| 22.0);
        assert_eq!(g.detected_t, None, "not settled yet");
        run(&mut g, 3.4, 4.0, |t| if (t * 60.0) as u32 % 5 == 0 { 21.0 } else { 22.0 });
        let d = g.detected_t.expect("detected");
        assert!(d >= 3.5 && d < 3.9, "{d}");
        assert_eq!(g.title_draws, Some(22.0));
        assert_eq!(g.next(4.0, 0.0, &[]), Action::Press);
        assert_eq!(g.next(4.5, 0.0, &[4.0]), Action::Wait);
        // the press works: 0 draws (loading), then the world
        run(&mut g, 4.1, 5.0, |_| 0.0);
        assert_eq!(g.next(5.0, 0.0, &[4.0]), Action::Passed);
        assert_eq!(g.passed_by(&[4.0]), Some("tool press"));
        let r = g.record(Some(0.0), &[4.0]);
        assert_eq!(r["presses"], 1);
        assert_eq!(r["passed_by"], "tool press");
    }

    #[test]
    fn an_ignored_press_is_retried_up_to_the_limit() {
        let mut g = TitleGate::new(crit());
        run(&mut g, 0.0, 1.0, |_| 22.0);
        assert_eq!(g.next(1.0, 0.0, &[]), Action::Press);
        run(&mut g, 1.0, 3.1, |_| 22.0);
        assert_eq!(g.next(2.9, 0.0, &[1.0]), Action::Wait);
        assert_eq!(g.next(3.0, 0.0, &[1.0]), Action::Press);
        run(&mut g, 3.1, 5.1, |_| 22.0);
        assert_eq!(g.next(5.0, 0.0, &[1.0, 3.0]), Action::Press);
        run(&mut g, 5.1, 7.1, |_| 22.0);
        assert_eq!(g.next(7.0, 0.0, &[1.0, 3.0, 5.0]), Action::Exhausted);
        // the owner presses later: passed, not by the tool
        run(&mut g, 7.1, 20.0, |t| if t < 19.0 { 22.0 } else { 0.0 });
        assert_eq!(g.passed_by(&[1.0, 3.0, 5.0]), Some("not after a tool press"));
        assert_eq!(g.presses_before_left(&[1.0, 3.0, 5.0]), 3);
    }

    /// Run of 2026-12-05 12:45 (Arbor-mix-pw, its draws from the play log, read seconds late):
    /// press 1 passed the title, but its draw counts had not been read when `retry_s` was up.
    /// No second press goes out until the counts read reach `retry_s` past the press; a press
    /// that went out after the title was left is no retry.
    #[test]
    fn a_retry_waits_for_the_draw_counts_of_its_time() {
        let mut g = TitleGate::new(crit());
        run(&mut g, 0.0, 1.0, |_| 22.0);
        assert_eq!(g.next(1.0, 0.0, &[]), Action::Press);
        // the counts read stop at 1.5 s (the log is late); the title was left at 1.6 s
        run(&mut g, 1.0, 1.5, |_| 22.0);
        assert_eq!(g.next(3.1, 0.0, &[1.0]), Action::Wait, "the counts of 3 s are not read yet");
        run(&mut g, 1.5, 3.2, |t| if t < 1.6 { 22.0 } else { 0.0 });
        assert_eq!(g.next(3.2, 0.0, &[1.0]), Action::Passed);
        assert_eq!(g.passed_by(&[1.0]), Some("tool press"));
        // a press that went out after the title was left counts in `presses`, not as a retry
        assert_eq!(g.presses_before_left(&[1.0, 3.0]), 1);
        assert_eq!(g.record(Some(0.0), &[1.0, 3.0])["presses_before_left"], 1);
        // no count at all for another retry_s: pressed again as before (a frozen log)
        let mut g = TitleGate::new(crit());
        run(&mut g, 0.0, 1.0, |_| 22.0);
        assert_eq!(g.next(3.5, 0.0, &[1.0]), Action::Wait);
        assert_eq!(g.next(5.0, 0.0, &[1.0]), Action::Press);
    }

    #[test]
    fn no_title_times_out() {
        let mut g = TitleGate::new(crit());
        run(&mut g, 0.0, 6.0, |_| 1.0);
        assert_eq!(g.next(4.9, 0.0, &[]), Action::Wait);
        assert_eq!(g.next(5.1, 0.0, &[]), Action::NotReached);
    }

    #[test]
    fn a_brief_flicker_does_not_count_as_leaving() {
        let mut g = TitleGate::new(crit());
        run(&mut g, 0.0, 1.0, |_| 22.0);
        run(&mut g, 1.0, 3.0, |t| if (1.5..1.55).contains(&t) { 0.0 } else { 22.0 });
        assert_eq!(g.left_t, None);
    }

    #[test]
    fn no_title_falls_back_to_timed_presses() {
        // Arbor-mix's locked release: the port's draws stay at the boot level (or there are none)
        let tc = TimedPressCriteria { after_s: 10.0, every_s: 5.0, max_presses: 3 };
        let mut g = TitleGate::new(crit());
        run(&mut g, 0.0, 30.0, |_| 1.0);
        assert_eq!(tc.next(9.9, 0.0, &[], None, &g, false), TimedAction::Wait, "not before after_s");
        assert_eq!(tc.next(10.0, 0.0, &[], None, &g, false), TimedAction::Press);
        assert_eq!(tc.next(14.0, 0.0, &[10.0], Some(10.0), &g, false), TimedAction::Wait);
        assert_eq!(tc.next(15.0, 0.0, &[10.0], Some(10.0), &g, false), TimedAction::Press);
        // a gate press resets the interval too
        assert_eq!(tc.next(16.0, 0.0, &[10.0], Some(13.0), &g, false), TimedAction::Wait);
        assert_eq!(tc.next(25.0, 0.0, &[10.0, 15.0, 20.0], Some(20.0), &g, false), TimedAction::Exhausted);
        // world-level draws: done, never a press in the world
        assert_eq!(tc.next(30.0, 0.0, &[10.0], Some(10.0), &g, true), TimedAction::Done);
        // off
        let off = TimedPressCriteria { every_s: 0.0, ..tc.clone() };
        assert_eq!(off.next(100.0, 0.0, &[], None, &g, false), TimedAction::Wait);
    }

    #[test]
    fn timed_presses_stop_once_the_gate_sees_the_title() {
        let tc = TimedPressCriteria { after_s: 1.0, every_s: 1.0, max_presses: 10 };
        let mut g = TitleGate::new(crit());
        run(&mut g, 0.0, 2.0, |_| 1.0);
        assert_eq!(tc.next(2.0, 0.0, &[], None, &g, false), TimedAction::Press);
        run(&mut g, 2.0, 3.0, |_| 22.0);
        assert!(g.detected_t.is_some());
        assert_eq!(tc.next(3.0, 0.0, &[2.0], Some(2.0), &g, false), TimedAction::Done, "the gate's own presses take over");
        // a timed press that passed the title before the gate settled: loading, then the world
        let mut g = TitleGate::new(crit());
        run(&mut g, 0.0, 2.0, |_| 1.0);
        run(&mut g, 2.0, 4.0, |_| 3000.0);
        assert_eq!(tc.next(4.0, 0.0, &[1.5], Some(1.5), &g, false), TimedAction::Done);
        assert_eq!(g.passed_by(&[1.5]), Some("world first"));
    }

    #[test]
    fn world_draws_before_a_title_pass_the_gate() {
        let mut g = TitleGate::new(crit());
        run(&mut g, 0.0, 2.0, |t| if t < 1.0 { 1.0 } else { 3000.0 });
        assert_eq!(g.next(2.0, 0.0, &[]), Action::Passed);
        assert_eq!(g.passed_by(&[]), Some("world first"));
    }
}

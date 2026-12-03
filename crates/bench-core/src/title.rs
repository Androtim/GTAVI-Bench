// SPDX-License-Identifier: GPL-3.0-or-later
//! The title gate: after its boot screens the game waits on the title screen for one A (Enter).
//! A press sent before the title is up is lost (run 2: the press went 6 s before the title first
//! drew, under load). The gate reads the layer's draw counts: the boot screens draw 0-2 a frame,
//! the title a steady ~20; once the title has held for `settle_s` the tool presses, and presses
//! again when the draws have not left the title's level `retry_s` later (at most `max_presses`).
//! Pure logic: the runner feeds samples and acts on [`TitleGate::next`].

use crate::pyfmt::median;
use crate::ready::RollingMedian;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct TitleCriteria {
    /// The title draws at least this many a frame (boot screens: 0-2).
    pub draws_min: f64,
    /// ... for this long without a break before the press.
    pub settle_s: f64,
    /// Draws are judged by their median over this many seconds.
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
    /// From the layer's first frame: no title within this long ends the run (TITLE_NOT_REACHED).
    pub timeout_s: f64,
    /// A world-level draw count before the title settles: no title gate on this boot.
    pub world_draws_min: f64,
}

impl Default for TitleCriteria {
    fn default() -> Self {
        TitleCriteria { draws_min: 20.0, settle_s: 3.0, window_s: 1.0, change_frac: 0.25, change_min_draws: 3.0, change_s: 0.5,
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

#[derive(Clone, Debug, Default, PartialEq)]
pub struct TitleGate {
    pub crit: TitleCriteria,
    recent: RollingMedian,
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
}

impl TitleGate {
    pub fn new(crit: TitleCriteria) -> Self {
        TitleGate { crit, ..Default::default() }
    }

    /// One draw-count sample at host epoch `t`.
    pub fn feed(&mut self, t: f64, draws: f64) {
        if self.left_t.is_some() {
            return;
        }
        let m = self.recent.push(t, draws, self.crit.window_s);
        match self.title_draws {
            None => {
                if m >= self.crit.world_draws_min {
                    self.left_t = Some(t);
                    self.left_draws = Some(m);
                    self.world_first = true;
                } else if m >= self.crit.draws_min {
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
                if (m - td).abs() > tol {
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

    /// What to do at `now`, given the layer's first frame and the presses sent so far.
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
                if (presses.len() as u32) < self.crit.max_presses { Action::Press } else { Action::Exhausted }
            }
            _ => Action::Wait,
        }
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

    /// The run.json record; times are seconds from the layer's first frame.
    pub fn record(&self, first_frame: Option<f64>, presses: &[f64]) -> Value {
        let rel = |t: Option<f64>| match (t, first_frame) {
            (Some(t), Some(f)) => json!(((t - f) * 1000.0).round() / 1000.0),
            _ => Value::Null,
        };
        json!({
            "criteria": serde_json::to_value(&self.crit).unwrap_or(Value::Null),
            "first_drawn_s": rel(self.first_drawn_t), "detected_s": rel(self.detected_t), "title_draws": self.title_draws,
            "presses": presses.len(), "press_times_s": presses.iter().map(|p| rel(Some(*p))).collect::<Vec<_>>(),
            "left_s": rel(self.left_t), "left_draws": self.left_draws,
            "passed_by": self.passed_by(presses),
        })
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
        run(&mut g, 1.0, 3.0, |_| 22.0);
        assert_eq!(g.next(2.9, 0.0, &[1.0]), Action::Wait);
        assert_eq!(g.next(3.0, 0.0, &[1.0]), Action::Press);
        assert_eq!(g.next(5.0, 0.0, &[1.0, 3.0]), Action::Press);
        assert_eq!(g.next(7.0, 0.0, &[1.0, 3.0, 5.0]), Action::Exhausted);
        // the owner presses later: passed, not by the tool
        run(&mut g, 3.0, 20.0, |t| if t < 19.0 { 22.0 } else { 0.0 });
        assert_eq!(g.passed_by(&[1.0, 3.0, 5.0]), Some("not after a tool press"));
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
    fn world_draws_before_a_title_pass_the_gate() {
        let mut g = TitleGate::new(crit());
        run(&mut g, 0.0, 2.0, |t| if t < 1.0 { 1.0 } else { 3000.0 });
        assert_eq!(g.next(2.0, 0.0, &[]), Action::Passed);
        assert_eq!(g.passed_by(&[]), Some("world first"));
    }
}

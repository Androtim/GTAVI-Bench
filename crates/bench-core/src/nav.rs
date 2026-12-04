// SPDX-License-Identifier: GPL-3.0-or-later
//! The navigation detectors as the runner feeds them: the title gate, world entry and readiness
//! from the layer's per-frame log (layer clock) and from its 5 s stats line (UTC-stamped play
//! log). Pure logic shared by the runner and the replay tests (`tests/replay.rs`), which push
//! recorded runs through it with their real timing.

use crate::ready::{Criteria, ReadyDetector};
use crate::title::{TitleCriteria, TitleGate};
use serde_json::Value;

/// The detectors' criteria from a scenario's `[navigation]` table (defaults already merged in).
#[derive(Clone, Debug, PartialEq)]
pub struct NavCriteria {
    /// The stats line: each 5 s sample judged on its own.
    pub stats: Criteria,
    /// The per-frame log: draws judged by a rolling median (single low-draw frames in the world).
    pub frames: Criteria,
    pub title: TitleCriteria,
}

impl NavCriteria {
    pub fn from_navigation(nav: &Value) -> Self {
        let f = |k: &str| nav[k].as_f64().unwrap_or(0.0);
        let stats = Criteria { draws_min: f("world_draws_min"), stable_s: f("world_stable_s"), quiet_s: f("ready_quiet_s"),
                               ft_tolerance: f("ready_frame_time_tolerance"), draws_window_s: 0.0, compile_quiet_s: f("ready_compile_quiet_s"),
                               max_frame_ms: f("ready_max_frame_ms"), settle_s: f("ready_settle_s") };
        let frames = Criteria { draws_window_s: f("world_draws_window_s"), ..stats.clone() };
        let title = TitleCriteria {
            draws_min: f("title_draws_min"), peak_min: f("title_peak_min"), peak_median_min: f("title_peak_median_min"),
            settle_s: f("title_settle_s"), window_s: f("title_draws_window_s"),
            change_frac: f("title_change_frac"), change_min_draws: f("title_change_min_draws"), change_s: f("title_change_s"),
            retry_s: f("title_retry_s"), max_presses: f("title_max_presses").max(1.0) as u32, timeout_s: f("title_timeout_s"),
            world_draws_min: f("world_draws_min"),
        };
        NavCriteria { stats, frames, title }
    }
}

/// One draw-count source's state: (world epoch, ready epoch, source name, detector).
pub type Source<'a> = (Option<f64>, Option<f64>, &'static str, &'a ReadyDetector);

#[derive(Clone, Debug)]
pub struct NavDetectors {
    /// A per-frame log is watched (it may still lack a draws column).
    pub has_frames: bool,
    /// The per-frame log has a draws column.
    pub frames_has_draws: bool,
    /// Host epoch of the per-frame log's elapsed 0.
    pub frames_origin: Option<f64>,
    /// Fed with the per-frame log's elapsed seconds.
    pub frames_det: ReadyDetector,
    /// The stats line is watched.
    pub has_play: bool,
    /// Fed with the stats line's UTC epoch.
    pub play_det: ReadyDetector,
    /// Stats-line pipeline counts waiting for the per-frame log's origin.
    pending_compiles: Vec<(f64, Option<i64>)>,
    /// Fed from the per-frame log's draws, else the stats line's.
    pub title: TitleGate,
    /// The newest stats line (UTC epoch, draws, frame ms, pipelines being made), kept after ready
    /// (the detectors stop recording then).
    pub last_stats: Option<(f64, f64, f64, Option<i64>)>,
    /// The newest per-frame row with a draw count (host epoch, draws).
    pub last_frame: Option<(f64, f64)>,
}

impl NavDetectors {
    pub fn new(c: &NavCriteria, has_frames: bool, has_play: bool) -> Self {
        NavDetectors { has_frames, frames_has_draws: false, frames_origin: None, frames_det: ReadyDetector::new(c.frames.clone()), has_play,
                       play_det: ReadyDetector::new(c.stats.clone()), pending_compiles: vec![], title: TitleGate::new(c.title.clone()),
                       last_stats: None, last_frame: None }
    }

    /// The per-frame log's origin as currently known; hands it the stats line's pipeline counts.
    pub fn set_frames_origin(&mut self, origin: Option<f64>) {
        self.frames_origin = origin;
        if let Some(o) = origin {
            for (te, n) in self.pending_compiles.drain(..) {
                self.frames_det.compiling(te - o, n);
            }
        }
    }

    /// One per-frame log row: `elapsed_s` on the layer clock, `at` its host epoch.
    pub fn frame_row(&mut self, elapsed_s: f64, at: f64, draws: Option<f64>, frame_ms: Option<f64>) {
        if let (true, Some(d)) = (self.frames_has_draws, draws) {
            self.last_frame = Some((at, d));
            self.frames_det.feed(elapsed_s, d, frame_ms);
            self.title.feed(at, d);
        }
    }

    /// One stats line at UTC epoch `te`.
    pub fn stats_line(&mut self, te: f64, draws: f64, ms: f64, making: Option<i64>) {
        self.last_stats = Some((te, draws, ms, making));
        self.play_det.compiling(te, making);
        self.play_det.feed(te, draws, Some(ms));
        if !self.frames_has_draws {
            self.title.feed(te, draws);
        }
        if self.has_frames {
            self.pending_compiles.push((te, making));
        }
    }

    /// The newest draw count seen by any source (the stats line's, else the per-frame log's), for
    /// telling the loading phase from the world while waiting.
    pub fn latest_draws(&self) -> Option<f64> {
        self.last_stats.map(|s| s.1).or(self.last_frame.map(|f| f.1))
    }

    /// The newest pipelines-being-made count (stats line).
    pub fn latest_making(&self) -> Option<i64> {
        self.last_stats.and_then(|s| s.3)
    }

    /// Every source with draw counts.
    pub fn sources(&self) -> Vec<Source<'_>> {
        let mut v = vec![];
        if let (true, true, Some(o)) = (self.has_frames, self.frames_has_draws, self.frames_origin) {
            v.push((self.frames_det.world_t.map(|t| o + t), self.frames_det.ready_t.map(|t| o + t), "frame log", &self.frames_det));
        }
        if self.has_play {
            v.push((self.play_det.world_t, self.play_det.ready_t, "stats line", &self.play_det));
        }
        v
    }

    /// The source that fired first: the first ready, else the first in the world, else the per-frame
    /// log (or the stats line when there is no per-frame draw count). Both are watched: run 2's
    /// per-frame log never held 15 s unbroken (interleaved low-draw frames) while the 5 s stats line
    /// did.
    pub fn source(&self) -> Option<Source<'_>> {
        let c = self.sources();
        let first = |k: fn(&Source) -> Option<f64>| {
            c.iter().filter_map(|s| k(s).map(|t| (t, *s))).min_by(|a, b| a.0.partial_cmp(&b.0).unwrap()).map(|x| x.1)
        };
        first(|s| s.1).or_else(|| first(|s| s.0)).or_else(|| c.first().copied())
    }
}

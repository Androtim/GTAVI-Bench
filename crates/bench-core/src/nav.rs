// SPDX-License-Identifier: GPL-3.0-or-later
//! The navigation detectors as the runner feeds them: the title gate, world entry and readiness
//! from the port's per-frame log (layer clock) and from its 5 s stats line (UTC-stamped play
//! log). Pure logic shared by the runner and the replay tests (`tests/replay.rs`), which push
//! recorded runs through it with their real timing.

use crate::ready::{Criteria, ReadyDetector};
use crate::title::{TimedPressCriteria, TitleCriteria, TitleGate};
use serde_json::Value;

/// The detectors' criteria from a scenario's `[navigation]` table (defaults already merged in).
#[derive(Clone, Debug, PartialEq)]
pub struct NavCriteria {
    /// The stats line: each 5 s sample judged on its own.
    pub stats: Criteria,
    /// The per-frame log: draws judged by a rolling median (single low-draw frames in the world).
    pub frames: Criteria,
    pub title: TitleCriteria,
    /// Waiting for the world this long without a draw count from the port's per-frame log or
    /// stats line: the window title's draw counts take over where the title has them
    /// ([`NavDetectors::world_fallback`]; 0: never).
    pub fallback_s: f64,
    /// ... and with no draw count from the title either, the wait ends this long after it began,
    /// as for a port with no ready signal (`no_detection_wait_s`; 0: never).
    pub fixed_wait_s: f64,
    /// No title seen: timed presses (`title_fallback_after_s`, `title_fallback_every_s`,
    /// `title_fallback_max_presses`; defaults when a scenario does not set them).
    pub timed: TimedPressCriteria,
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
        let d = TimedPressCriteria::default();
        let or = |k: &str, v: f64| nav[k].as_f64().unwrap_or(v);
        let timed = TimedPressCriteria { after_s: or("title_fallback_after_s", d.after_s), every_s: or("title_fallback_every_s", d.every_s),
                                         max_presses: or("title_fallback_max_presses", d.max_presses as f64).max(0.0) as u32 };
        NavCriteria { stats, frames, title, fallback_s: f("world_signal_fallback_s"), fixed_wait_s: f("no_detection_wait_s"), timed }
    }
}

/// One draw-count source's state: (world epoch, ready epoch, source name, detector).
pub type Source<'a> = (Option<f64>, Option<f64>, &'static str, &'a ReadyDetector);

/// The name of the window-title source in [`NavDetectors::sources`] (and the ready event's).
pub const WINDOW_TITLE: &str = "window title";

/// What the world wait does when the port's logs give no draw count ([`NavDetectors::world_fallback`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorldFallback {
    /// Keep waiting: a log gave a draw count, or it is too early to tell.
    Wait,
    /// No draw count from the logs for `fallback_s`, but the game window's title has them: judge
    /// the world and readiness by those (with a warning).
    WindowTitle,
    /// No draw count from the logs for `fallback_s` and none in the title: say so (a warning),
    /// keep waiting until `fixed_wait_s`.
    Missing,
    /// Still nothing at `fixed_wait_s`: start as a port with no ready signal does (fixed wait).
    FixedWait,
}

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
    /// The game window title's draw counts are the world source (the logs gave none in time).
    pub title_active: bool,
    /// Fed with the window title's samples (host epoch) once [`Self::use_window_title`] is called.
    pub title_det: ReadyDetector,
    /// Window-title samples (host epoch, draws, frame ms) kept until the fallback is decided.
    title_samples: Vec<(f64, f64, f64)>,
}

impl NavDetectors {
    pub fn new(c: &NavCriteria, has_frames: bool, has_play: bool) -> Self {
        NavDetectors { has_frames, frames_has_draws: false, frames_origin: None, frames_det: ReadyDetector::new(c.frames.clone()), has_play,
                       play_det: ReadyDetector::new(c.stats.clone()), pending_compiles: vec![], title: TitleGate::new(c.title.clone()),
                       last_stats: None, last_frame: None, title_active: false, title_det: ReadyDetector::new(c.stats.clone()),
                       title_samples: vec![] }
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

    /// One per-frame log row: `elapsed_s` on the port clock, `at` its host epoch.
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

    /// One reading of the game window's title (host epoch `t`): its draws and frame ms
    /// ([`crate::framelogs::parse_title_stats`]). Kept, and judged only once the title is the
    /// world source.
    pub fn window_title(&mut self, t: f64, draws: f64, ms: f64) {
        if self.title_active {
            self.title_det.feed(t, draws, Some(ms));
        }
        if self.title_samples.len() < 100_000 {
            self.title_samples.push((t, draws, ms));
        }
    }

    /// The window title becomes the world source: its readings so far are judged at once.
    pub fn use_window_title(&mut self) {
        if self.title_active {
            return;
        }
        self.title_active = true;
        for (t, d, ms) in std::mem::take(&mut self.title_samples) {
            self.title_det.feed(t, d, Some(ms));
        }
    }

    /// A draw count came from the port's per-frame log or stats line.
    pub fn log_draws_seen(&self) -> bool {
        self.last_stats.is_some() || self.last_frame.is_some()
    }

    /// The world wait has run `waited_s`: go on as before, or fall back (see [`WorldFallback`]).
    /// Only when neither log gave a single draw count: a port whose log works is never affected.
    pub fn world_fallback(&self, c: &NavCriteria, waited_s: f64) -> WorldFallback {
        if self.log_draws_seen() || c.fallback_s <= 0.0 || waited_s < c.fallback_s {
            return WorldFallback::Wait;
        }
        if self.title_active || !self.title_samples.is_empty() {
            return WorldFallback::WindowTitle;
        }
        if c.fixed_wait_s > 0.0 && waited_s >= c.fixed_wait_s.max(c.fallback_s) {
            return WorldFallback::FixedWait;
        }
        WorldFallback::Missing
    }

    /// The newest draw count seen by any source (the stats line's, else the per-frame log's, else
    /// the window title's once it is the source), for telling the loading phase from the world
    /// while waiting.
    pub fn latest_draws(&self) -> Option<f64> {
        self.last_stats.map(|s| s.1).or(self.last_frame.map(|f| f.1))
            .or(if self.title_active { self.title_det.obs.last().map(|o| o.1) } else { None })
    }

    /// The newest draw count from any source, the window title's included before it is the world
    /// source: what stops the title's timed presses once the world is drawn.
    pub fn newest_draws_any(&self) -> Option<f64> {
        self.latest_draws().or(self.title_samples.last().map(|s| s.1))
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
        if self.title_active {
            v.push((self.title_det.world_t, self.title_det.ready_t, WINDOW_TITLE, &self.title_det));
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

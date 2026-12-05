// SPDX-License-Identifier: GPL-3.0-or-later
//! TOTAL TIME LEFT that keeps counting down through the waits (the owner, 2026-12-04: "total time
//! left doesnt try to estimate settling so it just pauses while things are setttling which si
//! annoying / 1. make it estimate & count down / 2. estimation can be dynamic if you want idk /
//! 3. when it is paused i want the reason mentioned after, like "TOTAL TIME LEFT: 3:08 - Awaiting
//! settlement..." or something like that").
//!
//! The total is every wait still ahead plus the timed part:
//!
//! - the waits before the shots (the measurement of the PC, the game starting, the
//!   title screen, the world, the scene settling, the camera setup) at their typical lengths
//!   (`[overlay] typical_*_s`), the current one at what is typically left of it;
//! - every streaming gate still ahead in the timeline ([`stream_gates`]: the same rule the path
//!   loop applies), at the gate's expected length: the median of the typical length and the
//!   lengths seen so far (in this run, and in earlier passes of this session), never past its
//!   timeout ([`WaitStats`]);
//! - the timeline itself (fixed lengths, exact).
//!
//! A wait that runs past its estimate does not freeze the total silently: what is left of it is
//! held at [`HOLD_FLOOR_S`] (never past its timeout), and the reason is shown after the time
//! ([`WaitKind::reason`]). [`Countdown`] smooths what is shown: it counts down at the clock's pace
//! and closes a gap to the estimate within a few seconds ([`Countdown::TAU_S`]), following a small
//! rise slowly ([`Countdown::RISE`]).

use serde::{Deserialize, Serialize};

use crate::status::{Stage, Typical};
use crate::warmstats::Basis;

/// A wait still running is never shown as over: at least this much of it is left until it ends
/// (or until its timeout is nearer).
pub const HOLD_FLOOR_S: f64 = 5.0;

/// What a variable-length wait waits on: the reason after TOTAL TIME LEFT, in plain words. Kept
/// short: the overlay's big line is at most 340 logical px wide (a longer one wraps).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum WaitKind {
    /// The measurement of the PC before the test (a fixed length).
    Pretest,
    /// The game process starting, until its window.
    Window,
    /// Loading to the title screen, and on it.
    Title,
    /// Loading into the world.
    World,
    /// The scene settling after world entry (the ready detector).
    Settle,
    /// Pinning the camera, the clock and the time of day before the shots.
    Camera,
    /// The streaming gate: the world loading around the camera after a far jump.
    Stream,
    /// A camera-state watch with `wait` still raised (the idle camera not on yet, say).
    CameraState,
    /// A warm-up pass waiting for the shaders still being made.
    Shaders,
    /// The port precompiling the title's shaders before its window (docs/DESIGN.md, "Shader pre-warm").
    Precompile,
}

impl WaitKind {
    pub const ALL: [WaitKind; 10] = [WaitKind::Pretest, WaitKind::Window, WaitKind::Title, WaitKind::World, WaitKind::Settle,
        WaitKind::Camera, WaitKind::Stream, WaitKind::CameraState, WaitKind::Shaders, WaitKind::Precompile];

    /// "Settling…": what is shown after the time.
    pub fn reason(self) -> &'static str {
        match self {
            WaitKind::Pretest => "Measuring PC\u{2026}",
            WaitKind::Window => "Starting game\u{2026}",
            WaitKind::Title => "Title screen\u{2026}",
            WaitKind::World => "Loading world\u{2026}",
            WaitKind::Settle => "Settling\u{2026}",
            WaitKind::Camera => "Camera setup\u{2026}",
            WaitKind::Stream => "Loading area\u{2026}",
            WaitKind::CameraState => "Camera not ready\u{2026}",
            WaitKind::Shaders => "Warming shaders\u{2026}",
            WaitKind::Precompile => "Precompiling\u{2026}",
        }
    }

    /// The wait a stage is, when the stage itself is one (the runner names the others: the PC
    /// measurement while preparing, a gate while measuring).
    pub fn for_stage(stage: Stage) -> Option<WaitKind> {
        match stage {
            Stage::Launching => Some(WaitKind::Window),
            Stage::TitleWait | Stage::Title => Some(WaitKind::Title),
            Stage::WaitingWorld => Some(WaitKind::World),
            Stage::Settling => Some(WaitKind::Settle),
            Stage::CameraSetup => Some(WaitKind::Camera),
            Stage::WarmupDrain => Some(WaitKind::Shaders),
            _ => None,
        }
    }
}

/// One kind of wait: its typical length (config), the lengths seen so far, and its timeout.
#[derive(Debug, Clone, PartialEq)]
pub struct WaitStats {
    pub typical_s: f64,
    /// The wait gives up after this long: no estimate is longer (infinite: no limit).
    pub limit_s: f64,
    pub seen: Vec<f64>,
}

impl WaitStats {
    pub fn new(typical_s: f64, limit_s: f64) -> WaitStats {
        let typical_s = if typical_s.is_finite() { typical_s.max(0.0) } else { 0.0 };
        let limit_s = if limit_s.is_nan() { f64::INFINITY } else { limit_s.max(0.0) };
        WaitStats { typical_s, limit_s, seen: vec![] }
    }

    /// A wait of this kind took `s` seconds.
    pub fn observe(&mut self, s: f64) {
        if s.is_finite() && s >= 0.0 {
            self.seen.push(s);
        }
    }

    /// The expected length: the median of the typical length and every length seen (the typical
    /// one counts once: the first observation moves the estimate halfway, later ones take over),
    /// at most the limit.
    pub fn estimate(&self) -> f64 {
        let mut v: Vec<f64> = std::iter::once(self.typical_s).chain(self.seen.iter().copied()).collect();
        v.sort_by(|a, b| a.total_cmp(b));
        let n = v.len();
        let m = if n % 2 == 1 { v[n / 2] } else { (v[n / 2 - 1] + v[n / 2]) / 2.0 };
        m.min(self.limit_s).max(0.0)
    }

    /// What is left of a wait running for `so_far` s: the rest of the estimate, held at
    /// [`HOLD_FLOOR_S`] once overrun, and never past the limit (the last seconds before a timeout
    /// count down).
    pub fn left(&self, so_far: f64) -> f64 {
        let so_far = if so_far.is_finite() { so_far.max(0.0) } else { 0.0 };
        (self.estimate() - so_far).max(HOLD_FLOOR_S).min((self.limit_s - so_far).max(0.0))
    }
}

/// Wait lengths seen in earlier passes of this session (the warm-up pass, the previous run): the
/// next pass starts from them instead of the config's typical values alone.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Learned {
    /// The newest streaming-gate lengths (at most [`Learned::KEEP`]).
    pub stream_s: Vec<f64>,
    /// The last camera setup (ready to the shots' start, less the path's pin offset).
    pub camera_s: Option<f64>,
}

impl Learned {
    pub const KEEP: usize = 12;

    pub const fn new() -> Learned {
        Learned { stream_s: Vec::new(), camera_s: None }
    }

    pub fn add_stream(&mut self, s: f64) {
        if s.is_finite() && s >= 0.0 {
            self.stream_s.push(s);
            let n = self.stream_s.len();
            if n > Self::KEEP {
                self.stream_s.drain(..n - Self::KEEP);
            }
        }
    }
}

/// The streaming gates a timeline will wait at: per segment, whether the focus jumps at least
/// `min_move_m` to the segment's first position. `worlds` are each segment's (first, last) world
/// positions (None: the segment writes no frame). The same rule as the path loop: the focus starts
/// at the first segment's position and follows each segment's last position.
pub fn stream_gates(worlds: &[(Option<[f32; 3]>, Option<[f32; 3]>)], min_move_m: f64) -> Vec<bool> {
    let mut focus = worlds.first().and_then(|w| w.0);
    worlds.iter().map(|(start, end)| {
        let gate = matches!((focus, start), (Some(f), Some(s)) if crate::stream::distance(f, *s) >= min_move_m);
        if let (Some(e), true) = (end, focus.is_some()) {
            focus = Some(*e);
        }
        gate
    }).collect()
}

/// Where the run is, for [`TotalClock::raw`].
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct At {
    pub stage: Stage,
    pub wait: Option<WaitKind>,
    /// Seconds so far of the current wait.
    pub so_far_s: f64,
    /// While timed (measuring, scouting): the timeline's seconds left (held while a gate holds it).
    pub timeline_left_s: Option<f64>,
}

/// The shown total: counts down at the clock's pace and corrects itself to the estimate within a
/// few seconds (owner, 2026-12-04: "it can count down faster than real time it just should
/// autocorrect to avoid doing it for long"; before, it caught up at most 3 s per second faster than
/// the clock, so a total inflated by the warm-up's prior drained at 4 s per second for minutes
/// during the measured pass). A large gap ([`Countdown::SNAP_S`]) is a jump to the estimate; a
/// smaller one closes by [`Countdown::TAU_S`] (most of it in 3 to 5 s); a
/// small rise (at most [`Countdown::JITTER_S`]) is followed slowly, so a noisy estimate never
/// makes it jitter up.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Countdown {
    /// (shown seconds, host time shown)
    shown: Option<(f64, f64)>,
}

impl Countdown {
    /// A gap to the estimate shrinks by e per this many seconds (96 % closed after 5 s).
    pub const TAU_S: f64 = 1.5;
    /// A rise up to this many seconds is followed at most [`Countdown::RISE`] s per second.
    pub const JITTER_S: f64 = 5.0;
    /// A gap larger than this (a replan, a step that ended far from its estimate) is a jump to the
    /// estimate at once.
    pub const SNAP_S: f64 = 30.0;
    /// A small higher estimate is followed at most this many seconds per second.
    pub const RISE: f64 = 0.5;

    /// The value to show at host time `t` for the estimate `raw`.
    pub fn show(&mut self, raw: f64, t: f64) -> f64 {
        let raw = if raw.is_finite() { raw.max(0.0) } else { 0.0 };
        let v = match self.shown {
            None => raw,
            Some((last, t_last)) => {
                let dt = (t - t_last).max(0.0);
                let ticking = (last - dt).max(0.0);
                let keep = (-dt / Self::TAU_S).exp();
                if (raw - ticking).abs() > Self::SNAP_S {
                    raw
                } else if raw < ticking {
                    // lower: the gap closes within a few seconds
                    raw + (ticking - raw) * keep
                } else if raw <= last {
                    raw
                } else if raw - last <= Self::JITTER_S {
                    raw.min(last + Self::RISE * dt)
                } else {
                    // a real rise (a replan, a wait that overran): corrected within a few seconds
                    raw - (raw - last) * keep
                }
            }
        };
        self.shown = Some((v, t));
        v
    }

    pub fn reset(&mut self) {
        self.shown = None;
    }
}

/// "Warm shaders and run": the warm-up part of the pass, before the measured route (learned per
/// layer, else from other layers, else the shipped default: bench_core::warmstats). With it, the
/// total from the very start holds the precompile, the loading, the warm-up's settle and route,
/// the way back to the route's start and the measured route (owner, 2026-12-04: "it said TOTAL
/// TIME LEFT 8:50 at the very start, which is way off. Now it's at 9:30 after 2:04 of running, and
/// it keeps increasing": the precompile and the warm-up were left out of it).
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct WarmPart {
    /// First world frame to ready (the warm-up's settle).
    pub settle_s: f64,
    /// Ready to the warm-up's end: its camera setup, gates, route as shortened, the last compiles.
    pub after_ready_s: f64,
    /// The game's window to its first world frame (title screen and loading), learned; None: the
    /// typical title and world waits.
    #[serde(default)]
    pub load_s: Option<f64>,
}

/// Everything TOTAL TIME LEFT is built from, kept by the runner for one pass.
#[derive(Debug, Clone, PartialEq)]
pub struct TotalClock {
    /// The waits before the world and the settle (`[overlay] typical_*_s`).
    pub typical: Typical,
    /// The measurement of the PC before the test (fixed length).
    pub pretest_s: f64,
    /// Ready to the shots' start (the camera pin, focus, clock, time of day, external tools).
    pub camera: WaitStats,
    pub stream: WaitStats,
    /// Per timeline segment: the streaming gate waits before it (empty: none known).
    pub gates: Vec<bool>,
    /// Gates of segments from this index on are still ahead.
    pub gates_from: usize,
    /// The port's shader preload before its window (`typical_preload_s`, no limit: it ends when
    /// the preload is done).
    pub preload: WaitStats,
    /// The preload's own time left, from its progress lines (None: not known yet, the typical
    /// length is used).
    pub preload_left_s: Option<f64>,
    /// A precompile (the layer's pre-launch commands) runs before the PC measurement: counted at
    /// its expected length (`preload`) until it starts.
    pub precompile_planned: bool,
    precompile_seen: bool,
    /// "Warm shaders and run": the warm-up before the measured route.
    pub warm: Option<WarmPart>,
    /// The title screen and world waits learned from earlier runs (this port's, else other ports':
    /// bench_core::loadstats); None: nothing recorded, the typical waits.
    pub load: Option<crate::loadstats::LoadExpectation>,
    /// Preparing: 0 before the PC measurement, 2 after it.
    prep_done: u8,
    countdown: Countdown,
}

impl TotalClock {
    /// `cfg`: the config's `[overlay]` table (`typical_title_s`, `typical_world_s`,
    /// `typical_settle_s`, `typical_camera_s`, `typical_stream_s`);
    /// `stream_limit_s`: the gate's timeout; `learned`: earlier passes of this session.
    pub fn new(cfg: &serde_json::Value, pretest_s: f64, stream_limit_s: f64, learned: &Learned) -> TotalClock {
        let g = |k: &str, def: f64| cfg.get(k).and_then(|x| x.as_f64()).filter(|x| x.is_finite() && *x >= 0.0).unwrap_or(def);
        // 10 s typical (the gate times out at 20 s, the owner, 2026-12-04); never past the gate's timeout
        let mut stream = WaitStats::new(g("typical_stream_s", 10.0), stream_limit_s);
        // the latest few only: the path or the port may differ from the earlier pass's
        for s in learned.stream_s.iter().rev().take(5) {
            stream.observe(*s);
        }
        let camera = WaitStats::new(learned.camera_s.unwrap_or_else(|| g("typical_camera_s", 10.0)), f64::INFINITY);
        TotalClock {
            typical: Typical::from_config(cfg),
            pretest_s: if pretest_s.is_finite() { pretest_s.max(0.0) } else { 0.0 },
            camera,
            stream,
            gates: vec![],
            gates_from: 0,
            preload: WaitStats::new(g("typical_preload_s", 300.0), f64::INFINITY),
            preload_left_s: None,
            precompile_planned: false,
            precompile_seen: false,
            warm: None,
            load: None,
            prep_done: 0,
            countdown: Countdown::default(),
        }
    }

    /// Streaming gates still ahead.
    pub fn gates_ahead(&self) -> usize {
        self.gates.iter().skip(self.gates_from).filter(|g| **g).count()
    }

    /// The precompile's expected length before it starts (this layer's cold translation, else
    /// other layers' scaled, else the shipped pace: shadertotals::Store::prior), in place of
    /// `typical_preload_s`.
    pub fn expect_precompile(&mut self, seconds: f64) {
        self.precompile_planned = true;
        if seconds.is_finite() && seconds >= 0.0 {
            self.preload = WaitStats::new(seconds, f64::INFINITY);
        }
    }

    /// "Warm shaders and run", after the warm-up: back to the route's start (one streaming gate),
    /// the measured route's gates and the route itself (`timed_s`).
    pub fn after_warmup_s(&self, timed_s: f64) -> f64 {
        let all_gates = self.gates.iter().filter(|g| **g).count() as f64;
        self.stream.estimate() + all_gates * self.stream.estimate() + if timed_s.is_finite() { timed_s.max(0.0) } else { 0.0 }
    }

    /// Where the title screen and world waits come from: this port's own earlier runs, other
    /// ports' runs on this machine, or the fixed typical waits.
    pub fn load_basis(&self) -> Basis {
        match (self.load, self.warm.and_then(|w| w.load_s).filter(|l| l.is_finite() && *l > 0.0)) {
            (Some(l), _) => l.basis,
            (None, Some(_)) => Basis::ThisLayer,
            (None, None) => Basis::Default,
        }
    }

    /// Title screen and world waits: the learned ones per phase (this port's runs, else other
    /// ports'), else the warm-up's learned load split in the typical proportion, else typical.
    fn title_world(&self) -> (f64, f64) {
        let t = self.typical;
        if let Some(l) = self.load {
            return (l.title_s.max(0.0), l.world_s.max(0.0));
        }
        match self.warm.and_then(|w| w.load_s).filter(|l| l.is_finite() && *l > 0.0) {
            Some(l) => {
                let sum = (t.title_s + t.world_s).max(1e-9);
                (l * t.title_s / sum, l * t.world_s / sum)
            }
            None => (t.title_s, t.world_s),
        }
    }

    /// The parts of the total, for the `eta-plan` event (what each step is expected to take).
    pub fn parts(&self, timed_s: f64) -> serde_json::Value {
        let (title_s, world_s) = self.title_world();
        let r = |x: f64| (x * 10.0).round() / 10.0;
        serde_json::json!({
            "pretest_s": r(self.pretest_s),
            "precompile_s": if self.precompile_planned { serde_json::json!(r(self.preload.estimate())) } else { serde_json::Value::Null },
            "precompile_left_s": self.preload_left_s.map(r),
            "title_s": r(title_s), "world_s": r(world_s), "load_learned": self.load_basis() != Basis::Default,
            "load_basis": self.load_basis(),
            "settle_s": r(self.warm.map(|w| w.settle_s).unwrap_or(self.typical.settle_s)),
            "camera_s": r(self.camera.estimate()),
            "warmup_after_ready_s": self.warm.map(|w| r(w.after_ready_s)),
            "return_to_start_s": self.warm.map(|_| r(self.stream.estimate())),
            "gates": self.gates.iter().filter(|g| **g).count(), "gates_ahead": self.gates_ahead(), "gate_s": r(self.stream.estimate()),
            "timed_s": r(timed_s),
        })
    }

    /// The estimated total (seconds) at `at`, and whether any of it is an estimate; None where no
    /// total is shown (closing, the report, a warm-up's drain without its own estimate).
    /// `timed_s`: the pin offset plus the timeline (scouting included).
    pub fn raw(&mut self, at: At, timed_s: f64) -> Option<(f64, bool)> {
        let t = self.typical;
        let so_far = if at.so_far_s.is_finite() { at.so_far_s.max(0.0) } else { 0.0 };
        let rest = |typ: f64, floor: f64| (typ - so_far).max(floor);
        let gates = self.gates_ahead() as f64 * self.stream.estimate();
        let timed = if timed_s.is_finite() { timed_s.max(0.0) } else { 0.0 };
        // "Warm shaders and run": the warm-up's settle and the rest of it, then back to the start
        // and the measured route (its camera setup is in the warm-up's learned length)
        let (settle_s, after_settle) = match self.warm {
            Some(w) => (w.settle_s.max(0.0), w.after_ready_s.max(0.0) + self.after_warmup_s(timed)),
            None => (t.settle_s, self.camera.estimate() + gates + timed),
        };
        let (title_s, world_s) = self.title_world();
        let after_world = settle_s + after_settle;
        let after_title = world_s + after_world;
        let after_launch = title_s + after_title;
        // the precompile still to come (it runs before the PC measurement)
        let pending = if self.precompile_planned && !self.precompile_seen { self.preload.estimate() } else { 0.0 };
        let v = match at.stage {
            Stage::Preparing => match at.wait {
                Some(WaitKind::Pretest) => {
                    self.prep_done = self.prep_done.max(1);
                    // a layer's own preload in its launch comes after the measurement
                    (self.pretest_s - so_far).max(0.0) + pending + after_launch
                }
                _ => match self.prep_done {
                    0 | 1 => pending + self.pretest_s + after_launch,
                    _ => pending + after_launch,
                },
            },
            Stage::Launching if at.wait == Some(WaitKind::Precompile) => {
                self.precompile_seen = true;
                // the preload, then the whole start to the title screen (pre-launch commands run
                // before the PC measurement: it still counts then)
                let left = self.preload_left_s.filter(|x| x.is_finite()).map(|x| x.max(HOLD_FLOOR_S)).unwrap_or_else(|| self.preload.left(so_far));
                let prep = match self.prep_done {
                    0 | 1 => self.pretest_s,
                    _ => 0.0,
                };
                left + prep + after_launch
            }
            Stage::Launching | Stage::TitleWait => {
                self.prep_done = 2;
                self.precompile_seen = true;
                rest(title_s, 10.0) + after_title
            }
            Stage::Title => after_title,
            Stage::WaitingWorld => rest(world_s, 15.0) + after_world,
            Stage::Settling => rest(settle_s, HOLD_FLOOR_S) + after_settle,
            Stage::CameraSetup => self.camera.left(so_far) + gates + timed,
            Stage::Measuring | Stage::Scouting => {
                let tl = at.timeline_left_s?.max(0.0);
                let current = match at.wait {
                    Some(WaitKind::Stream) => self.stream.left(so_far),
                    _ => 0.0,
                };
                return Some((tl + current + gates, at.wait.is_some() || self.gates_ahead() > 0));
            }
            _ => return None,
        };
        Some((v, true))
    }

    /// The run's plan is known (the precompile's prior, the warm-up, the gates): what is shown
    /// starts again from the realistic total and counts down from there. Without it, a total shown
    /// before the plan (no precompile, no warm-up) could only rise at [`Countdown::RISE`] (the
    /// 2026-12-04 16:45 run showed 8:28 at the start where its estimate was 13:42).
    pub fn replan(&mut self) {
        self.countdown.reset();
    }

    /// The precompile ended (or was skipped: the cache already held every shader).
    pub fn precompile_done(&mut self) {
        self.precompile_seen = true;
    }

    /// The PC measurement ended.
    pub fn pretest_done(&mut self) {
        self.prep_done = 2;
    }

    /// What to show at host time `now` for an estimate `raw` (see [`Countdown`]), and whether it
    /// is an estimate: `estimated`, or still catching up with the estimate.
    pub fn show(&mut self, raw: f64, estimated: bool, now: f64) -> (f64, bool) {
        let shown = self.countdown.show(raw, now);
        (shown, estimated || (shown - raw).abs() > 0.5)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clock() -> TotalClock {
        TotalClock::new(&serde_json::json!({"typical_stream_s": 30}), 30.0, 60.0, &Learned::default())
    }

    #[test]
    fn wait_stats_median_with_the_typical_value_and_a_floor() {
        let mut w = WaitStats::new(30.0, 60.0);
        assert_eq!(w.estimate(), 30.0);
        w.observe(60.0);
        assert_eq!(w.estimate(), 45.0, "the first observation moves it halfway");
        w.observe(60.0);
        assert_eq!(w.estimate(), 60.0, "then the observations take over");
        w.observe(f64::NAN);
        assert_eq!(w.seen.len(), 2);
        // what is left: the rest, then held at the floor, then the last seconds to the timeout
        assert_eq!(w.left(10.0), 50.0);
        let w = WaitStats::new(20.0, 60.0);
        assert_eq!(w.left(18.0), HOLD_FLOOR_S);
        assert_eq!(w.left(40.0), HOLD_FLOOR_S);
        assert_eq!(w.left(57.0), 3.0);
        assert_eq!(w.left(70.0), 0.0);
        // never past the limit
        let w = WaitStats::new(90.0, 60.0);
        assert_eq!(w.estimate(), 60.0);
    }

    #[test]
    fn gates_follow_the_focus() {
        let a = Some([0.0f32, 0.0, 0.0]);
        let near = Some([10.0f32, 0.0, 0.0]);
        let far = Some([1000.0f32, 0.0, 0.0]);
        // seg 0 at a; seg 1 jumps far; seg 2 moves from far back near the start (no jump: it starts far);
        // seg 3 writes no frame (no gate, the focus stays); seg 4 starts near: no jump
        let w = vec![(a, a), (far, far), (far, near), (None, None), (near, near)];
        assert_eq!(stream_gates(&w, 50.0), [false, true, false, false, false]);
        let w = vec![(a, a), (far, far), (a, a)];
        assert_eq!(stream_gates(&w, 50.0), [false, true, true]);
        assert!(stream_gates(&[], 50.0).is_empty());
    }

    #[test]
    fn countdown_autocorrects_within_seconds() {
        let mut c = Countdown::default();
        assert_eq!(c.show(100.0, 0.0), 100.0);
        assert_eq!(c.show(99.0, 1.0), 99.0, "counts with the clock");
        // the estimate holds (a wait overruns): the shown value holds too
        assert_eq!(c.show(99.0, 2.0), 99.0);
        // a small rise (noise): followed at half a second per second
        assert_eq!(c.show(102.0, 3.0), 99.5);
        // never negative
        let mut c = Countdown::default();
        assert_eq!(c.show(-3.0, 0.0), 0.0);
    }

    /// The owner, 2026-12-04: a total inflated by the warm-up's prior (23 min) drained at about 4 s
    /// per second for minutes in the measured pass. After a replan (down or up), what is shown is
    /// within a few seconds of the true time left within about 5 s, then runs at 1 s per second.
    #[test]
    fn a_replan_converges_in_seconds_then_counts_at_one_per_second() {
        for (shown0, truth0) in [(1380.0, 300.0), (300.0, 1380.0), (600.0, 580.0), (580.0, 600.0)] {
            let mut c = Countdown::default();
            c.show(shown0, 0.0);
            let dt = 0.25;
            let mut t = 0.0;
            let mut prev = shown0;
            let mut fast_s = 0.0;
            while t < 60.0 {
                t += dt;
                let truth: f64 = truth0 - t;
                let v = c.show(truth, t);
                if t >= 5.0 {
                    assert!((v - truth).abs() <= 3.0, "{shown0}->{truth0}: at {t} s shows {v}, truth {truth}");
                }
                if prev - v > 1.2 * dt + 1e-9 {
                    fast_s += dt;
                }
                if t >= 10.0 {
                    assert!(((prev - v) / dt - 1.0).abs() < 0.1, "{shown0}->{truth0}: runs at 1 s/s after converging ({prev} -> {v})");
                }
                prev = v;
            }
            assert!(fast_s <= 8.0, "{shown0}->{truth0}: counted down faster than ~1.2 s/s for {fast_s} s");
        }
    }

    /// The measured pass has a fixed length: its total counts at 1 s per second from the first tick.
    #[test]
    fn the_measured_pass_counts_at_one_second_per_second() {
        let mut k = clock();
        k.gates_from = 0;
        let mut prev: Option<f64> = None;
        for i in 0..240 {
            let t = i as f64 * 0.5;
            let (raw, est) = k.raw(At { stage: Stage::Measuring, timeline_left_s: Some(200.0 - t), ..Default::default() }, 0.0).unwrap();
            let (v, _) = k.show(raw, est, t);
            if let Some(p) = prev {
                assert!(((p - v) / 0.5_f64 - 1.0).abs() < 1e-6 || v == 0.0, "{p} -> {v}");
            }
            prev = Some(v);
        }
    }

    #[test]
    fn counts_down_during_a_stream_gate() {
        let mut k = clock();
        // 4 segments, gates before segments 1 and 3; in the gate of segment 1 (timeline held at 50 s left)
        k.gates = vec![false, true, false, true];
        k.gates_from = 2;
        let at = |so_far: f64| At { stage: Stage::Measuring, wait: Some(WaitKind::Stream), so_far_s: so_far, timeline_left_s: Some(50.0) };
        let (v0, est) = k.raw(at(0.0), 0.0).unwrap();
        assert!(est);
        // this gate's 30 s, the one ahead's 30 s, the timeline's 50 s
        assert_eq!(v0, 30.0 + 30.0 + 50.0);
        let (v10, _) = k.raw(at(10.0), 0.0).unwrap();
        assert_eq!(v0 - v10, 10.0, "counts down while the timeline is held");
        // past its estimate: held at the floor, never frozen without a floor, never below the timeout's rest
        assert_eq!(k.raw(at(40.0), 0.0).unwrap().0, HOLD_FLOOR_S + 30.0 + 50.0);
        assert_eq!(k.raw(at(58.0), 0.0).unwrap().0, 2.0 + 30.0 + 50.0);
        // no gate left and not waiting: the timeline alone, exact
        k.gates_from = 4;
        assert_eq!(k.raw(At { stage: Stage::Measuring, timeline_left_s: Some(20.0), ..Default::default() }, 0.0), Some((20.0, false)));
    }

    #[test]
    fn the_estimate_learns_from_the_gates_seen() {
        let mut k = clock();
        k.gates = vec![true; 6];
        k.gates_from = 2;
        let at = At { stage: Stage::Measuring, timeline_left_s: Some(100.0), ..Default::default() };
        assert_eq!(k.raw(at, 0.0).unwrap().0, 100.0 + 4.0 * 30.0);
        k.stream.observe(60.0);
        k.stream.observe(60.0);
        assert_eq!(k.raw(at, 0.0).unwrap().0, 100.0 + 4.0 * 60.0, "two 60 s gates: the next ones are expected at 60 s");
        // a later pass starts from what this one saw
        let mut l = Learned::default();
        for _ in 0..20 {
            l.add_stream(12.0);
        }
        assert_eq!(l.stream_s.len(), Learned::KEEP);
        l.camera_s = Some(8.0);
        let k2 = TotalClock::new(&serde_json::json!({"typical_stream_s": 40.0}), 0.0, 60.0, &l);
        assert_eq!(k2.stream.estimate(), 12.0);
        assert_eq!(k2.camera.estimate(), 8.0);
    }

    #[test]
    fn a_gate_is_never_budgeted_past_its_timeout() {
        let l = Learned::default();
        // the default: 10 s a gate
        assert_eq!(TotalClock::new(&serde_json::json!({}), 0.0, 20.0, &l).stream.estimate(), 10.0);
        // a typical value or earlier passes longer than the gate's timeout: capped at the timeout
        assert_eq!(TotalClock::new(&serde_json::json!({"typical_stream_s": 45}), 0.0, 20.0, &l).stream.estimate(), 20.0);
        let mut old = Learned::default();
        for _ in 0..5 {
            old.add_stream(60.0); // a pass with the 60 s timeout
        }
        let mut k = TotalClock::new(&serde_json::json!({}), 0.0, 20.0, &old);
        assert_eq!(k.stream.estimate(), 20.0);
        k.gates = vec![true; 3];
        let at = |so_far: f64| At { stage: Stage::Measuring, wait: Some(WaitKind::Stream), so_far_s: so_far, timeline_left_s: Some(0.0) };
        k.gates_from = 1;
        // this gate's 20 s and two more at 20 s: never more than the gates can take
        assert_eq!(k.raw(at(0.0), 0.0).unwrap().0, 60.0);
        assert_eq!(k.raw(at(19.0), 0.0).unwrap().0, 1.0 + 40.0);
    }

    #[test]
    fn every_wait_before_the_shots_is_in_the_total() {
        let mut k = TotalClock::new(&serde_json::json!({"typical_title_s": 30, "typical_world_s": 40, "typical_settle_s": 20,
            "typical_camera_s": 10, "typical_stream_s": 25}), 30.0, 60.0, &Learned::default());
        k.gates = vec![false, true, true];
        let timed = 300.0;
        let after_launch = 30.0 + 40.0 + 20.0 + 10.0 + 2.0 * 25.0 + timed;
        let at = |stage: Stage, wait: Option<WaitKind>, so_far: f64| At { stage, wait, so_far_s: so_far, timeline_left_s: None };
        assert_eq!(k.raw(at(Stage::Preparing, None, 0.0), timed), Some((30.0 + after_launch, true)));
        assert_eq!(k.raw(at(Stage::Preparing, Some(WaitKind::Pretest), 10.0), timed).unwrap().0, 20.0 + after_launch);
        k.pretest_done();
        // "reading the system specs" after the measurement: neither wait counted again
        assert_eq!(k.raw(at(Stage::Preparing, None, 0.0), timed).unwrap().0, after_launch);
        assert_eq!(k.raw(at(Stage::WaitingWorld, None, 10.0), timed).unwrap().0, 30.0 + 20.0 + 10.0 + 50.0 + timed);
        // the settle overruns: held at the floor
        assert_eq!(k.raw(at(Stage::Settling, None, 45.0), timed).unwrap().0, HOLD_FLOOR_S + 10.0 + 50.0 + timed);
        assert_eq!(k.raw(at(Stage::CameraSetup, Some(WaitKind::Camera), 2.0), timed).unwrap().0, 8.0 + 50.0 + timed);
        assert_eq!(k.raw(at(Stage::Closing, None, 0.0), timed), None);
    }

    #[test]
    fn a_clock_without_a_pc_measurement_counts_none_of_it() {
        let cfg = serde_json::json!({"typical_title_s": 30, "typical_world_s": 40, "typical_settle_s": 20, "typical_camera_s": 10, "typical_stream_s": 25});
        let at = At { stage: Stage::Preparing, wait: None, so_far_s: 0.0, timeline_left_s: None };
        let mut with = TotalClock::new(&cfg, 12.0, 60.0, &Learned::default());
        let mut without = TotalClock::new(&cfg, 0.0, 60.0, &Learned::default());
        let a = with.raw(at, 0.0).unwrap().0;
        let b = without.raw(at, 0.0).unwrap().0;
        assert_eq!(a - b, 12.0);
        // skipping the measurement: marking it done changes nothing for a clock that never counted it
        without.pretest_done();
        assert_eq!(without.raw(at, 0.0).unwrap().0, b);
    }

    #[test]
    fn reasons_are_short_plain_words() {
        for k in WaitKind::ALL {
            let r = k.reason();
            assert!(r.ends_with('\u{2026}') && r.chars().count() <= 18, "{r}");
            assert!(r.chars().next().is_some_and(|c| c.is_uppercase()), "{r}");
        }
        assert_eq!(WaitKind::for_stage(Stage::Settling), Some(WaitKind::Settle));
        assert_eq!(WaitKind::for_stage(Stage::Measuring), None);
        assert_eq!(WaitKind::Precompile.reason(), "Precompiling\u{2026}");
    }

    #[test]
    fn the_preload_counts_before_the_start() {
        let mut k = TotalClock::new(&serde_json::json!({"typical_preload_s": 200, "typical_title_s": 60}), 0.0, 60.0, &Learned::default());
        let at = |so_far: f64| At { stage: Stage::Launching, wait: Some(WaitKind::Precompile), so_far_s: so_far, timeline_left_s: None };
        // after the preload: the whole start to the title screen, then the rest
        let after = k.raw(At { stage: Stage::Launching, wait: Some(WaitKind::Window), so_far_s: 0.0, timeline_left_s: None }, 0.0).unwrap().0;
        // the typical length while the preload's progress is unknown
        assert_eq!(k.raw(at(0.0), 0.0).unwrap().0, 200.0 + after);
        assert_eq!(k.raw(at(150.0), 0.0).unwrap().0, 50.0 + after);
        assert_eq!(k.raw(at(250.0), 0.0).unwrap().0, HOLD_FLOOR_S + after);
        // the preload's own estimate wins once known
        k.preload_left_s = Some(90.0);
        assert_eq!(k.raw(at(250.0), 0.0).unwrap().0, 90.0 + after);
    }
    /// The owner's 2026-12-04 15:49 longroad "Warm shaders and run" (portwatch, standard path):
    /// 25,776 shaders translated in 145 s, then the PC measurement (12 s), the game, the warm-up
    /// and the measured route (256 s timed, two streaming gates).
    fn wtm_clock(warm: WarmPart) -> TotalClock {
        let mut k = TotalClock::new(&serde_json::json!({}), 12.0, 20.0, &Learned::default());
        k.gates = vec![false, true, false, true];
        k.warm = Some(warm);
        k
    }

    #[test]
    fn warm_then_measure_counts_every_step_from_the_start() {
        let timed = 256.0;
        let at0 = At { stage: Stage::Preparing, ..Default::default() };
        // a cold layer with no history: the shipped precompile pace (150 s for 25,776 shaders) and
        // the warm-up other layers took (the run's warmup-expected: settle 10 s, 172 s of route
        // after the shortened waits plus 154 s after it)
        let mut k = wtm_clock(WarmPart { settle_s: 10.0, after_ready_s: 172.0 + 154.0, load_s: None });
        k.expect_precompile(150.0);
        let (v, est) = k.raw(at0, timed).unwrap();
        assert!(est);
        // precompile 150, PC 12, title 26, world 42, settle 10, warm-up 326, back to the start 10,
        // two gates 20, the measured route 256
        assert_eq!(v, 150.0 + 12.0 + 26.0 + 42.0 + 10.0 + 326.0 + 10.0 + 20.0 + timed);
        // the old start (no precompile, no warm-up): 8:50 shown at 15:49
        let mut old = TotalClock::new(&serde_json::json!({}), 12.0, 20.0, &Learned::default());
        old.gates = k.gates.clone();
        assert!(v - old.raw(at0, timed).unwrap().0 > 400.0, "the precompile and the warm-up were missing");
        // with this layer's history (its own cold translation, its warm-up of 15:57: settle 27 s,
        // 242 s after ready; 75 s from the window to the world)
        let mut h = wtm_clock(WarmPart { settle_s: 27.0, after_ready_s: 242.0, load_s: Some(75.0) });
        h.expect_precompile(145.0);
        let (vh, _) = h.raw(at0, timed).unwrap();
        assert_eq!(vh, 145.0 + 12.0 + 75.0 + 27.0 + 242.0 + 10.0 + 20.0 + timed);
        // the parts are recorded for the eta-plan event
        let p = h.parts(timed);
        assert_eq!((p["precompile_s"].as_f64(), p["warmup_after_ready_s"].as_f64(), p["load_learned"].as_bool()), (Some(145.0), Some(242.0), Some(true)));
        // a skipped precompile (the cache already held every shader) is no longer counted
        h.precompile_done();
        assert_eq!(h.raw(at0, timed).unwrap().0, vh - 145.0);
    }

    /// The owner's 2026-12-05 MiniVI "short" run: 363 s shown at the start, 241 s taken. The first run
    /// of a port has no loading history: its estimate comes from the other ports' runs on this
    /// machine, and from the realistic fixed defaults only when nothing is recorded at all.
    #[test]
    fn a_ports_first_run_is_estimated_from_other_ports_then_from_the_defaults() {
        use crate::loadstats::{LoadRecord, LoadStats};
        let rec = |layer: &str, t: f64, w: f64| LoadRecord { at: 1.0, layer: layer.into(), title_s: t, world_s: w };
        let timed = 91.0;
        let at0 = At { stage: Stage::Preparing, ..Default::default() };
        let total = |stats: &LoadStats, layer: &str| {
            let mut k = TotalClock::new(&serde_json::json!({}), 12.0, 20.0, &Learned::default());
            k.load = stats.expect(layer);
            (k.raw(at0, timed).unwrap().0, k.load_basis(), k.parts(timed))
        };
        // nothing learned anywhere: the fixed defaults (title 26, world 42, settle 26, camera 10), far
        // under the old 60/90/30/60 (a 363 s start for this run)
        let (v, basis, p) = total(&LoadStats::default(), "minivi");
        assert_eq!((v, basis, p["load_learned"].as_bool()), (12.0 + 26.0 + 42.0 + 26.0 + 10.0 + timed, Basis::Default, Some(false)));
        assert!(v < 241.0 + 40.0 && v > 241.0 - 40.0, "{v}");
        // other ports' runs: the median per phase, and the basis is said
        let mut s = LoadStats::default();
        for r in [rec("longroad", 28.0, 46.0), rec("mandy", 23.0, 62.0), rec("arbor", 32.0, 52.0)] {
            s.add(r);
        }
        let (v, basis, p) = total(&s, "minivi");
        assert_eq!((v, basis), (12.0 + 28.0 + 52.0 + 26.0 + 10.0 + timed, Basis::OtherLayers));
        assert_eq!((p["load_learned"].as_bool(), p["load_basis"].as_str(), p["title_s"].as_f64(), p["world_s"].as_f64()), (Some(true), Some("other-layers"), Some(28.0), Some(52.0)));
        // this port's own history wins over the others'
        s.add(rec("minivi", 22.0, 39.0));
        let (v, basis, p) = total(&s, "minivi");
        assert_eq!((v, basis, p["load_basis"].as_str()), (12.0 + 22.0 + 39.0 + 26.0 + 10.0 + timed, Basis::ThisLayer, Some("this-layer")));
    }

    #[test]
    fn the_shown_total_starts_at_the_planned_total() {
        let warm = WarmPart { settle_s: 10.0, after_ready_s: 299.8, load_s: None };
        let mut k = TotalClock::new(&serde_json::json!({}), 12.0, 20.0, &Learned::new());
        let at0 = At { stage: Stage::Preparing, ..Default::default() };
        // shown before the plan: no precompile, no warm-up
        let early = k.raw(at0, 256.0).unwrap().0;
        k.show(early, true, 0.0);
        k.expect_precompile(78.0);
        k.warm = Some(warm);
        k.replan();
        let planned = k.raw(at0, 256.0).unwrap().0;
        assert!(planned > early + 300.0, "{early} {planned}");
        let (shown, _) = k.show(planned, true, 1.0);
        assert_eq!(shown, planned, "the shown total starts at the realistic total");
        // and counts down from it
        let (later, _) = k.show(planned, true, 11.0);
        assert!(later <= planned);
    }

    #[test]
    fn the_total_does_not_creep_up_while_the_precompile_runs_at_its_normal_pace() {
        use crate::prewarm::{Phase, PreloadWatch};
        // longroad's cold translation as printed (fast at first, then 3,776 shaders in 90 s)
        let curve = [(5.0, 1000u64), (7.0, 2000), (9.0, 3000), (11.0, 4000), (13.0, 5000), (14.0, 6000), (15.0, 7000), (16.0, 8000),
                     (17.0, 9000), (19.0, 10000), (21.0, 11000), (22.0, 12000), (25.0, 13000), (29.0, 14000), (30.0, 15000), (32.0, 16000),
                     (36.0, 17000), (38.0, 18000), (42.0, 19000), (45.0, 20000), (48.0, 21000), (55.0, 22000), (98.0, 23000), (139.0, 24000),
                     (140.0, 25000), (145.0, 25776)];
        let timed = 256.0;
        for (prior, own_curve) in [(150.0, false), (145.0, true)] {
            let mut w = PreloadWatch { steps: vec![Phase::Translate], origin_s: Some(0.0), ..Default::default() };
            w.expect = Some(crate::shadertotals::Expect { total: 25985, untranslated: 216, layer_untranslated: Some(209), prior_s: Some(prior),
                curve: if own_curve { curve.to_vec() } else { vec![] }, seconds: own_curve.then_some(145.0), ..Default::default() });
            let mut k = wtm_clock(WarmPart { settle_s: 10.0, after_ready_s: 326.0, load_s: None });
            k.expect_precompile(prior);
            let start = k.raw(At { stage: Stage::Preparing, ..Default::default() }, timed).unwrap();
            let mut last = k.show(start.0, start.1, 0.0).0;
            let first = last;
            let mut fed = 0;
            for t in 1..=145 {
                let t = t as f64;
                while fed < curve.len() && curve[fed].0 <= t {
                    w.feed(&format!("{} shaders in the cache, {} s", curve[fed].1, curve[fed].0), t);
                    fed += 1;
                }
                k.preload_left_s = w.progress(t).left_s;
                let (raw, est) = k.raw(At { stage: Stage::Launching, wait: Some(WaitKind::Precompile), so_far_s: t, timeline_left_s: None }, timed).unwrap();
                let (shown, _) = k.show(raw, est, t);
                assert!(shown <= last + 1e-9, "prior {prior}: the total went up at {t} s: {last} -> {shown} (raw {raw})");
                last = shown;
            }
            // it counted down with the clock all along (never frozen for long)
            assert!(first - last >= 130.0, "prior {prior}: {first} -> {last}");
            // the end of the precompile: what is left is the rest of the run, without a drop
            k.precompile_done();
            let after = k.raw(At { stage: Stage::Preparing, wait: Some(WaitKind::Pretest), so_far_s: 0.0, timeline_left_s: None }, timed).unwrap().0;
            assert!((last - after).abs() <= 10.0, "prior {prior}: shown {last}, after the precompile {after}");
        }
    }
}

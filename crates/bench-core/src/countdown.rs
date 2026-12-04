// SPDX-License-Identifier: GPL-3.0-or-later
//! TOTAL TIME LEFT that keeps counting down through the waits (the owner, 2026-12-04: "total time
//! left doesnt try to estimate settling so it just pauses while things are setttling which si
//! annoying / 1. make it estimate & count down / 2. estimation can be dynamic if you want idk /
//! 3. when it is paused i want the reason mentioned after, like "TOTAL TIME LEFT: 3:08 - Awaiting
//! settlement..." or something like that").
//!
//! The total is every wait still ahead plus the timed part:
//!
//! - the waits before the shots (the quiet PC, the measurement of the PC, the game starting, the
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
//! ([`WaitKind::reason`]). [`Countdown`] smooths what is shown: it counts down at the clock's pace,
//! catches up with a lower estimate at most [`Countdown::CATCH_UP`] s per second and follows a
//! higher one at most [`Countdown::RISE`] s per second: never a jump up or down.

use serde::{Deserialize, Serialize};

use crate::status::{Stage, Typical};

/// A wait still running is never shown as over: at least this much of it is left until it ends
/// (or until its timeout is nearer).
pub const HOLD_FLOOR_S: f64 = 5.0;

/// What a variable-length wait waits on: the reason after TOTAL TIME LEFT, in plain words. Kept
/// short: the overlay's big line is at most 340 logical px wide (a longer one wraps).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum WaitKind {
    /// The quiet gate: the PC's CPU and disk are still busy.
    Quiet,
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
    /// The layer precompiling the title's shaders before its window (docs/DESIGN.md, "Shader pre-warm").
    Precompile,
}

impl WaitKind {
    pub const ALL: [WaitKind; 11] = [WaitKind::Quiet, WaitKind::Pretest, WaitKind::Window, WaitKind::Title, WaitKind::World, WaitKind::Settle,
        WaitKind::Camera, WaitKind::Stream, WaitKind::CameraState, WaitKind::Shaders, WaitKind::Precompile];

    /// "Settling…": what is shown after the time.
    pub fn reason(self) -> &'static str {
        match self {
            WaitKind::Quiet => "PC busy\u{2026}",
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

    /// The wait a stage is, when the stage itself is one (the runner names the others: the quiet
    /// gate and the PC measurement while preparing, a gate while measuring).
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

/// The shown total: counts down at the clock's pace and follows the estimate without jumps.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Countdown {
    /// (shown seconds, host time shown)
    shown: Option<(f64, f64)>,
}

impl Countdown {
    /// A lower estimate is caught up this many seconds per second faster than the clock.
    pub const CATCH_UP: f64 = 3.0;
    /// A higher estimate is followed at most this many seconds per second.
    pub const RISE: f64 = 0.5;

    /// The value to show at host time `t` for the estimate `raw`.
    pub fn show(&mut self, raw: f64, t: f64) -> f64 {
        let raw = if raw.is_finite() { raw.max(0.0) } else { 0.0 };
        let v = match self.shown {
            None => raw,
            Some((last, t_last)) => {
                let dt = (t - t_last).max(0.0);
                let ticking = last - dt;
                if raw < ticking {
                    raw.max(ticking - Self::CATCH_UP * dt)
                } else if raw <= last {
                    raw
                } else {
                    raw.min(last + Self::RISE * dt)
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

/// Everything TOTAL TIME LEFT is built from, kept by the runner for one pass.
#[derive(Debug, Clone, PartialEq)]
pub struct TotalClock {
    /// The waits before the world and the settle (`[overlay] typical_*_s`).
    pub typical: Typical,
    pub quiet: WaitStats,
    /// The measurement of the PC before the test (fixed length).
    pub pretest_s: f64,
    /// Ready to the shots' start (the camera pin, focus, clock, time of day, external tools).
    pub camera: WaitStats,
    pub stream: WaitStats,
    /// Per timeline segment: the streaming gate waits before it (empty: none known).
    pub gates: Vec<bool>,
    /// Gates of segments from this index on are still ahead.
    pub gates_from: usize,
    /// The layer's shader preload before its window (`typical_preload_s`, no limit here: the runner
    /// gives up at `[prewarm] preload_max_s`).
    pub preload: WaitStats,
    /// The preload's own time left, from its progress lines (None: not known yet, the typical
    /// length is used).
    pub preload_left_s: Option<f64>,
    /// Preparing: 0 before the quiet gate, 1 after it, 2 after the PC measurement.
    prep_done: u8,
    countdown: Countdown,
}

impl TotalClock {
    /// `cfg`: the config's `[overlay]` table (`typical_title_s`, `typical_world_s`,
    /// `typical_settle_s`, `typical_quiet_s`, `typical_camera_s`, `typical_stream_s`);
    /// `stream_limit_s`: the gate's timeout; `learned`: earlier passes of this session.
    pub fn new(cfg: &serde_json::Value, pretest_s: f64, stream_limit_s: f64, learned: &Learned) -> TotalClock {
        let g = |k: &str, def: f64| cfg.get(k).and_then(|x| x.as_f64()).filter(|x| x.is_finite() && *x >= 0.0).unwrap_or(def);
        // 10 s typical (the gate times out at 20 s, the owner, 2026-12-04); never past the gate's timeout
        let mut stream = WaitStats::new(g("typical_stream_s", 10.0), stream_limit_s);
        // the latest few only: the path or the layer may differ from the earlier pass's
        for s in learned.stream_s.iter().rev().take(5) {
            stream.observe(*s);
        }
        let camera = WaitStats::new(learned.camera_s.unwrap_or_else(|| g("typical_camera_s", 60.0)), f64::INFINITY);
        TotalClock {
            typical: Typical::from_config(cfg),
            quiet: WaitStats::new(g("typical_quiet_s", 15.0), f64::INFINITY),
            pretest_s: if pretest_s.is_finite() { pretest_s.max(0.0) } else { 0.0 },
            camera,
            stream,
            gates: vec![],
            gates_from: 0,
            preload: WaitStats::new(g("typical_preload_s", 300.0), f64::INFINITY),
            preload_left_s: None,
            prep_done: 0,
            countdown: Countdown::default(),
        }
    }

    /// Streaming gates still ahead.
    pub fn gates_ahead(&self) -> usize {
        self.gates.iter().skip(self.gates_from).filter(|g| **g).count()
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
        let after_settle = self.camera.estimate() + gates + timed;
        let after_world = t.settle_s + after_settle;
        let after_title = t.world_s + after_world;
        let after_launch = t.title_s + after_title;
        let v = match at.stage {
            Stage::Preparing => match at.wait {
                Some(WaitKind::Quiet) => self.quiet.left(so_far) + self.pretest_s + after_launch,
                Some(WaitKind::Pretest) => {
                    self.prep_done = self.prep_done.max(1);
                    (self.pretest_s - so_far).max(0.0) + after_launch
                }
                _ => match self.prep_done {
                    0 => self.quiet.estimate() + self.pretest_s + after_launch,
                    1 => self.pretest_s + after_launch,
                    _ => after_launch,
                },
            },
            Stage::Launching if at.wait == Some(WaitKind::Precompile) => {
                // the preload, then the whole start to the title screen (pre-launch commands run
                // before the quiet gate and the PC measurement: those still count then)
                let left = self.preload_left_s.filter(|x| x.is_finite()).map(|x| x.max(HOLD_FLOOR_S)).unwrap_or_else(|| self.preload.left(so_far));
                let prep = match self.prep_done {
                    0 => self.quiet.estimate() + self.pretest_s,
                    1 => self.pretest_s,
                    _ => 0.0,
                };
                left + prep + after_launch
            }
            Stage::Launching | Stage::TitleWait => {
                self.prep_done = 2;
                rest(t.title_s, 10.0) + after_title
            }
            Stage::Title => after_title,
            Stage::WaitingWorld => rest(t.world_s, 15.0) + after_world,
            Stage::Settling => rest(t.settle_s, HOLD_FLOOR_S) + after_settle,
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

    /// The quiet gate ended: the PC measurement is next.
    pub fn quiet_done(&mut self) {
        self.prep_done = self.prep_done.max(1);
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
    fn countdown_never_jumps() {
        let mut c = Countdown::default();
        assert_eq!(c.show(100.0, 0.0), 100.0);
        assert_eq!(c.show(99.0, 1.0), 99.0, "counts with the clock");
        // the estimate holds (a wait overruns): the shown value holds too
        assert_eq!(c.show(99.0, 2.0), 99.0);
        // the estimate falls by 40 (a gate ended early): caught up at most 4 s per second
        assert_eq!(c.show(58.0, 3.0), 95.0);
        assert_eq!(c.show(57.0, 4.0), 91.0);
        // the estimate rises by 100: followed at half a second per second
        assert_eq!(c.show(190.0, 5.0), 91.5);
        assert_eq!(c.show(189.0, 7.0), 92.5);
        // never negative
        let mut c = Countdown::default();
        assert_eq!(c.show(-3.0, 0.0), 0.0);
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
        let mut k = TotalClock::new(&serde_json::json!({"typical_title_s": 30, "typical_world_s": 40, "typical_settle_s": 20, "typical_quiet_s": 15,
            "typical_camera_s": 10, "typical_stream_s": 25}), 30.0, 60.0, &Learned::default());
        k.gates = vec![false, true, true];
        let timed = 300.0;
        let after_launch = 30.0 + 40.0 + 20.0 + 10.0 + 2.0 * 25.0 + timed;
        let at = |stage: Stage, wait: Option<WaitKind>, so_far: f64| At { stage, wait, so_far_s: so_far, timeline_left_s: None };
        assert_eq!(k.raw(at(Stage::Preparing, None, 0.0), timed), Some((15.0 + 30.0 + after_launch, true)));
        assert_eq!(k.raw(at(Stage::Preparing, Some(WaitKind::Quiet), 4.0), timed).unwrap().0, 11.0 + 30.0 + after_launch);
        k.quiet_done();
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
}

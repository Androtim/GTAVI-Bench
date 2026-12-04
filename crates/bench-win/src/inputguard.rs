// SPDX-License-Identifier: GPL-3.0-or-later
//! The input guard: notices, without ever blocking or sending anything, when the person at the PC
//! may have steered the game during the measured part of a run.
//!
//! A background thread polls, every [`Options::interval`]:
//! - which process owns the foreground window (`GetForegroundWindow`, `GetWindowThreadProcessId`):
//!   the game window coming to the front is recorded as a `focus` event;
//! - the session's last-input tick (`GetLastInputInfo`): a change while the game window is in
//!   front means a key, mouse or touch input that the game could read (`keyboard-mouse` input);
//! - the XInput pads (`XInputGetState`, read only): every layer reads pads even when its window is
//!   in the background, so a pad that moves counts whatever has the focus (`pad` input). A pad
//!   resting off-centre (stick drift) is its baseline and does not count.
//!
//! It installs no hook, takes no focus, blocks no input and injects nothing. The game's own scripted
//! input (the layer's key file) never goes through Windows input, so it is never counted.
//!
//! Events are handed to the caller as JSON (`{"event": "input-guard", "kind": ...}`), with the
//! caller's clock in `t`: `start` (the state when the guard started), `focus` (the game window came
//! to the front or left it), `input` (`source`: `keyboard-mouse` or `pad`; at most one per source
//! every [`Options::repeat_s`] while input goes on) and `stop` (counts). The report reads them.

use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// One pad's state (XInput's `XINPUT_GAMEPAD`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PadState {
    pub buttons: u16,
    pub lt: u8,
    pub rt: u8,
    pub lx: i16,
    pub ly: i16,
    pub rx: i16,
    pub ry: i16,
}

/// A stick or trigger moved by more than this between two reads counts as input (XInput's
/// documented dead zones are 7849/8689 of 32767 and 30 of 255).
const STICK_DELTA: i32 = 6000;
const TRIGGER_DELTA: i32 = 30;

impl PadState {
    /// Whether `self` differs from `other` by a press, or by a stick or trigger movement larger
    /// than noise.
    pub fn moved_from(&self, other: &PadState) -> bool {
        let d = |a: i16, b: i16| (a as i32 - b as i32).abs() > STICK_DELTA;
        self.buttons != other.buttons
            || (self.lt as i32 - other.lt as i32).abs() > TRIGGER_DELTA
            || (self.rt as i32 - other.rt as i32).abs() > TRIGGER_DELTA
            || d(self.lx, other.lx) || d(self.ly, other.ly) || d(self.rx, other.rx) || d(self.ry, other.ry)
    }
}

/// What the guard reads. [`WinProbe`] reads Windows; tests use [`Script`].
pub trait Probe: Send {
    /// The process that owns the foreground window (None: no foreground window).
    fn foreground_pid(&mut self) -> Option<u32>;
    /// The session's last-input tick (`GetLastInputInfo`), None when it cannot be read.
    fn last_input_tick(&mut self) -> Option<u32>;
    /// The four XInput slots (None: no pad there).
    fn pads(&mut self) -> [Option<PadState>; 4];
}

/// The real probe. Empty XInput slots are asked again every 2 s only (asking an empty slot is slow).
pub struct WinProbe {
    next_check: [Instant; 4],
    connected: [bool; 4],
}

impl Default for WinProbe {
    fn default() -> Self {
        WinProbe { next_check: [Instant::now(); 4], connected: [false; 4] }
    }
}

impl Probe for WinProbe {
    fn foreground_pid(&mut self) -> Option<u32> {
        use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};
        unsafe {
            let h = GetForegroundWindow();
            if h.0.is_null() {
                return None;
            }
            let mut pid = 0u32;
            GetWindowThreadProcessId(h, Some(&mut pid));
            (pid != 0).then_some(pid)
        }
    }
    fn last_input_tick(&mut self) -> Option<u32> {
        use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
        let mut li = LASTINPUTINFO { cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32, dwTime: 0 };
        unsafe { GetLastInputInfo(&mut li).as_bool().then_some(li.dwTime) }
    }
    fn pads(&mut self) -> [Option<PadState>; 4] {
        use windows::Win32::UI::Input::XboxController::{XInputGetState, XINPUT_STATE};
        let mut out = [None; 4];
        let now = Instant::now();
        for (i, slot) in out.iter_mut().enumerate() {
            if !self.connected[i] && now < self.next_check[i] {
                continue;
            }
            let mut s = XINPUT_STATE::default();
            if unsafe { XInputGetState(i as u32, &mut s) } == 0 {
                self.connected[i] = true;
                let g = s.Gamepad;
                *slot = Some(PadState { buttons: g.wButtons.0, lt: g.bLeftTrigger, rt: g.bRightTrigger, lx: g.sThumbLX, ly: g.sThumbLY,
                                        rx: g.sThumbRX, ry: g.sThumbRY });
            } else {
                self.connected[i] = false;
                self.next_check[i] = now + Duration::from_secs(2);
            }
        }
        out
    }
}

/// One step of a [`Script`]: from `at_s` seconds after the guard started, the probe reports this.
#[derive(Debug, Clone, PartialEq)]
pub struct Step {
    pub at_s: f64,
    /// The game window is in front.
    pub foreground: bool,
    /// The last-input tick (a change is an input).
    pub tick: u32,
    /// Pad slot 0.
    pub pad: Option<PadState>,
}

/// A scripted probe for tests: simulated focus and input, never real input and never the real
/// desktop. The game's PID is not known in advance, so "in front" is reported as [`Script::GAME`],
/// which the guard treats as the game.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Script {
    pub steps: Vec<Step>,
}

impl Script {
    /// The PID a scripted foreground window reports (any game PID matches it).
    pub const GAME: u32 = u32::MAX;
    pub fn probe(&self) -> ScriptProbe {
        ScriptProbe { steps: self.steps.clone(), started: Instant::now() }
    }
}

pub struct ScriptProbe {
    steps: Vec<Step>,
    started: Instant,
}

impl ScriptProbe {
    fn now(&self) -> Option<&Step> {
        let el = self.started.elapsed().as_secs_f64();
        self.steps.iter().rev().find(|s| s.at_s <= el)
    }
}

impl Probe for ScriptProbe {
    fn foreground_pid(&mut self) -> Option<u32> {
        self.now().filter(|s| s.foreground).map(|_| Script::GAME)
    }
    fn last_input_tick(&mut self) -> Option<u32> {
        Some(self.now().map(|s| s.tick).unwrap_or(0))
    }
    fn pads(&mut self) -> [Option<PadState>; 4] {
        [self.now().and_then(|s| s.pad), None, None, None]
    }
}

#[derive(Debug, Clone)]
pub struct Options {
    pub interval: Duration,
    /// While input goes on, at most one `input` event per source this often (seconds).
    pub repeat_s: f64,
    /// Count pads. Off when the layer leaves physical pads out (it cannot read them then).
    pub pads: bool,
    /// Copied into the `start` event: what the layer was told to do about real input
    /// (e.g. `"VICTORY_SCRIPTED_INPUT_ONLY=1"`), None when it has no such switch.
    pub real_input_ignored: Option<String>,
}

impl Default for Options {
    fn default() -> Self {
        Options { interval: Duration::from_millis(100), repeat_s: 0.25, pads: true, real_input_ignored: None }
    }
}

/// The running guard. [`InputGuard::stop`] ends it and returns the `stop` event.
pub struct InputGuard {
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<Value>>,
}

/// The guard's state machine, separate from the thread so it can be stepped in tests.
struct State {
    pid: u32,
    opts: Options,
    fg: bool,
    tick: Option<u32>,
    pads: [Option<PadState>; 4],
    last_emit: [Option<f64>; 2],
    polls: u64,
    inputs: [u64; 2],
    focus_changes: u64,
}

impl State {
    fn is_game(&self, p: Option<u32>) -> bool {
        p.is_some_and(|p| p == self.pid || p == Script::GAME)
    }
    fn start(probe: &mut dyn Probe, pid: u32, opts: Options, t: f64) -> (State, Value) {
        let mut s = State { pid, opts, fg: false, tick: None, pads: [None; 4], last_emit: [None; 2], polls: 0, inputs: [0; 2], focus_changes: 0 };
        s.fg = s.is_game(probe.foreground_pid());
        s.tick = probe.last_input_tick();
        if s.opts.pads {
            s.pads = probe.pads();
        }
        let ev = json!({"event": "input-guard", "kind": "start", "t": t, "foreground": s.fg, "pads_watched": s.opts.pads,
                        "pads_connected": s.pads.iter().filter(|p| p.is_some()).count(), "keyboard_mouse_watched": s.tick.is_some(),
                        "real_input_ignored": s.opts.real_input_ignored, "interval_ms": s.opts.interval.as_millis() as u64});
        (s, ev)
    }
    fn input(&mut self, src: usize, t: f64, fg: bool, out: &mut Vec<Value>) {
        self.inputs[src] += 1;
        if self.last_emit[src].is_some_and(|l| t - l < self.opts.repeat_s) {
            return;
        }
        self.last_emit[src] = Some(t);
        let source = ["keyboard-mouse", "pad"][src];
        out.push(json!({"event": "input-guard", "kind": "input", "t": t, "source": source, "foreground": fg}));
    }
    fn poll(&mut self, probe: &mut dyn Probe, t: f64) -> Vec<Value> {
        let mut out = vec![];
        self.polls += 1;
        let fg = self.is_game(probe.foreground_pid());
        if fg != self.fg {
            self.focus_changes += 1;
            out.push(json!({"event": "input-guard", "kind": "focus", "t": t, "foreground": fg}));
        }
        let tick = probe.last_input_tick();
        if tick.is_some() && self.tick.is_some() && tick != self.tick && (fg || self.fg) {
            // input since the last poll, with the game window in front at either end of it
            self.input(0, t, fg, &mut out);
        }
        if tick.is_some() {
            self.tick = tick;
        }
        self.fg = fg;
        if self.opts.pads {
            let now = probe.pads();
            let moved = now.iter().zip(self.pads.iter()).any(|(n, b)| match (n, b) {
                (Some(n), Some(b)) => n.moved_from(b),
                // a pad plugged in counts only from its first state on
                _ => false,
            });
            if moved {
                self.input(1, t, fg, &mut out);
            }
            self.pads = now;
        }
        out
    }
    fn stop_event(&self, t: f64) -> Value {
        json!({"event": "input-guard", "kind": "stop", "t": t, "polls": self.polls, "focus_changes": self.focus_changes,
               "keyboard_mouse_inputs": self.inputs[0], "pad_inputs": self.inputs[1]})
    }
}

impl InputGuard {
    /// Start watching the game process `pid` (the process that owns the game window). `clock` gives
    /// the time written into each event (the run's host clock); `on_event` receives every event,
    /// on the guard's own thread, `start` included.
    pub fn start(pid: u32, mut probe: Box<dyn Probe>, opts: Options, clock: Arc<dyn Fn() -> f64 + Send + Sync>,
                 mut on_event: impl FnMut(&Value) + Send + 'static) -> InputGuard {
        let stop = Arc::new(AtomicBool::new(false));
        let st = stop.clone();
        let handle = std::thread::Builder::new().name("input-guard".into()).spawn(move || {
            let interval = opts.interval;
            let (mut s, ev) = State::start(probe.as_mut(), pid, opts, clock());
            on_event(&ev);
            while !st.load(Ordering::SeqCst) {
                std::thread::sleep(interval);
                for e in s.poll(probe.as_mut(), clock()) {
                    on_event(&e);
                }
            }
            let e = s.stop_event(clock());
            on_event(&e);
            e
        }).ok();
        InputGuard { stop, handle }
    }

    /// Stop the guard and return its `stop` event (counts), or None if its thread failed.
    pub fn stop(mut self) -> Option<Value> {
        self.stop.store(true, Ordering::SeqCst);
        self.handle.take().and_then(|h| h.join().ok())
    }
}

impl Drop for InputGuard {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixed {
        fg: Option<u32>,
        tick: Option<u32>,
        pad: Option<PadState>,
    }
    impl Probe for Fixed {
        fn foreground_pid(&mut self) -> Option<u32> {
            self.fg
        }
        fn last_input_tick(&mut self) -> Option<u32> {
            self.tick
        }
        fn pads(&mut self) -> [Option<PadState>; 4] {
            [self.pad, None, None, None]
        }
    }

    fn kinds(v: &[Value]) -> Vec<String> {
        v.iter().map(|e| format!("{}:{}", e["kind"].as_str().unwrap(), e["source"].as_str().or(e["foreground"].as_bool().map(|b| if b { "front" } else { "back" })).unwrap_or(""))).collect()
    }

    #[test]
    fn input_counts_only_with_the_game_window_in_front_and_pads_always() {
        let mut p = Fixed { fg: Some(42), tick: Some(100), pad: Some(PadState { lx: 9000, ..Default::default() }) };
        let (mut s, start) = State::start(&mut p, 7, Options::default(), 0.0);
        assert_eq!((start["foreground"].as_bool(), start["pads_connected"].as_u64()), (Some(false), Some(1)));
        // another window in front: typing there is not the game's business
        p.tick = Some(200);
        assert!(s.poll(&mut p, 0.1).is_empty());
        // a resting pad off-centre (drift) is its baseline: nothing
        assert!(s.poll(&mut p, 0.2).is_empty());
        // the game window comes to the front, then a key
        p.fg = Some(7);
        assert_eq!(kinds(&s.poll(&mut p, 0.3)), ["focus:front"]);
        p.tick = Some(300);
        assert_eq!(kinds(&s.poll(&mut p, 0.4)), ["input:keyboard-mouse"]);
        // held input: at most one event per repeat_s (0.25 s), every poll still counted
        p.tick = Some(310);
        assert!(s.poll(&mut p, 0.5).is_empty());
        p.tick = Some(320);
        assert_eq!(kinds(&s.poll(&mut p, 0.7)), ["input:keyboard-mouse"]);
        // the click that takes the focus away still counts (the game was in front before it)
        p.fg = Some(42);
        p.tick = Some(330);
        assert_eq!(kinds(&s.poll(&mut p, 1.0)), ["focus:back", "input:keyboard-mouse"]);
        // a pad press with the game in the background: the layer reads pads anyway
        p.pad = Some(PadState { lx: 9000, buttons: 0x1000, ..Default::default() });
        assert_eq!(kinds(&s.poll(&mut p, 1.1)), ["input:pad"]);
        let stop = s.stop_event(2.0);
        assert_eq!((stop["keyboard_mouse_inputs"].as_u64(), stop["pad_inputs"].as_u64(), stop["focus_changes"].as_u64()), (Some(4), Some(1), Some(2)));
    }

    #[test]
    fn pads_are_not_watched_when_the_layer_leaves_them_out() {
        let mut p = Fixed { fg: None, tick: None, pad: Some(PadState::default()) };
        let opts = Options { pads: false, real_input_ignored: Some("VICTORY_SCRIPTED_INPUT_ONLY=1".into()), ..Default::default() };
        let (mut s, start) = State::start(&mut p, 7, opts, 0.0);
        assert_eq!(start["real_input_ignored"], "VICTORY_SCRIPTED_INPUT_ONLY=1");
        assert_eq!(start["keyboard_mouse_watched"], false);
        p.pad = Some(PadState { buttons: 1, ..Default::default() });
        assert!(s.poll(&mut p, 0.1).is_empty());
    }

    #[test]
    fn small_stick_noise_is_not_input() {
        let a = PadState { lx: 1000, ly: -800, lt: 3, ..Default::default() };
        assert!(!PadState { lx: 2500, ly: -2000, lt: 20, ..a }.moved_from(&a));
        assert!(PadState { lx: 12000, ..a }.moved_from(&a));
        assert!(PadState { rt: 200, ..a }.moved_from(&a));
    }

    #[test]
    fn the_thread_delivers_start_scripted_events_and_stop() {
        let script = Script { steps: vec![
            Step { at_s: 0.0, foreground: false, tick: 1, pad: None },
            Step { at_s: 0.15, foreground: true, tick: 1, pad: None },
            Step { at_s: 0.3, foreground: true, tick: 2, pad: None },
        ] };
        let seen = Arc::new(std::sync::Mutex::new(vec![]));
        let s2 = seen.clone();
        let t0 = Instant::now();
        let g = InputGuard::start(1234, Box::new(script.probe()), Options { interval: Duration::from_millis(20), ..Default::default() },
                                  Arc::new(move || t0.elapsed().as_secs_f64()), move |e| s2.lock().unwrap().push(e.clone()));
        std::thread::sleep(Duration::from_millis(500));
        let stop = g.stop().unwrap();
        let v = seen.lock().unwrap().clone();
        assert_eq!(kinds(&v), ["start:back", "focus:front", "input:keyboard-mouse", "stop:"], "{v:?}");
        assert_eq!(stop["keyboard_mouse_inputs"], 1);
    }
}

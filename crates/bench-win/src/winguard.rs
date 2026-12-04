// SPDX-License-Identifier: GPL-3.0-or-later
//! Keeps the started game's window from staying minimized during a run (owner, 2026-12-04:
//! "i want pictures even if minimized, it's crucial"). Windows stops composing a minimized window,
//! so Windows Graphics Capture gets no new frame from it: the stills, the PortWatch evidence
//! picture, the hero and backdrop stills and the video all need the window drawn. A covered window
//! is still composed and captures fine, so the window only has to stay restored, not in front.
//!
//! Two parts, both on the guard's own thread:
//! - **Minimizing is blocked.** The window's `WS_MINIMIZEBOX` style is taken away when the guard
//!   starts (no minimize button, no Minimize in its system menu, and the taskbar does not minimize
//!   it) and given back when the run ends, on cancel, error and panic too ([`put_all_back`] is the
//!   fatal-error handler's path). Only the minimize box is given back: whatever else the port changed
//!   in the style meanwhile (its own borderless switch) is left as the port set it. A port that sets
//!   its style again gets the box taken away again at the next check.
//! - **A minimized window is put back.** Win+D, Win+M and "minimize all" still minimize it. Every
//!   [`POLL`] the guard checks; a minimized window is restored with `SW_SHOWNOACTIVATE` and sent to
//!   the bottom of the Z-order without activation, so it comes back behind every other window, never
//!   on top of the owner's work and never with focus. `window-minimized` and `window-restored` events
//!   carry the times, and the report flags the shots in between (`WINDOW_MINIMIZED_RESTORED`).
//!
//! Rules: only the game window Bench launched and identified (never a preload or helper window);
//! never `SetForegroundWindow`, never input, never a move or a resize. Calls that Windows can make
//! without waiting for the game's window thread are made that way (`ShowWindowAsync`,
//! `SWP_ASYNCWINDOWPOS`), and the style changes, which do wait for it, run on the guard's thread
//! with a bounded stop, so a busy game window never holds up the run.
//!
//! Exclusive fullscreen: restoring a minimized exclusive-fullscreen window without activating it
//! brings neither the exclusive mode nor the picture back, and may switch display modes, so a guard
//! told the window is exclusive ([`GuardOptions::auto_restore`] false) leaves it minimized and only
//! records it. No port supported today runs exclusive fullscreen (they are windowed or borderless),
//! and presets cannot ask for it (`bench_core::defs`).

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::{
    GetWindowLongPtrW, IsIconic, IsWindow, SetWindowLongPtrW, SetWindowPos, ShowWindowAsync, GWL_STYLE, HWND_BOTTOM, SWP_ASYNCWINDOWPOS,
    SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOOWNERZORDER, SWP_NOSIZE, SWP_NOZORDER, SW_SHOWNOACTIVATE, WS_MINIMIZEBOX,
};

/// How often the guard checks the window.
pub const POLL: Duration = Duration::from_millis(250);
/// How long a picture waits for a minimized window to be put back before it gives up.
pub const RESTORE_WAIT: Duration = Duration::from_secs(1);
/// How long [`WindowGuard::stop`] waits for the style to be given back.
pub const STOP_WAIT: Duration = Duration::from_secs(2);
/// A restore that has not shown after this long is asked again.
const RETRY_AFTER: Duration = Duration::from_secs(2);

const MINBOX: u32 = WS_MINIMIZEBOX.0;

/// `style` without the minimize box.
pub fn without_minimize_box(style: u32) -> u32 {
    style & !MINBOX
}

/// Does `style` have the minimize box?
pub fn has_minimize_box(style: u32) -> bool {
    style & MINBOX != 0
}

/// The style to give back at the end: the window's style now (the port may have changed it since,
/// e.g. to borderless) with the minimize box again when it had one before the guard took it away.
pub fn style_to_put_back(current: u32, had_box: bool) -> u32 {
    if had_box {
        current | MINBOX
    } else {
        current
    }
}

/// What the guard does at one check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    /// The window is shown: nothing to do.
    Nothing,
    /// Minimized: restore it behind the other windows, without activation.
    Restore,
    /// Minimized, and it must not be restored (exclusive fullscreen): record it only.
    LeaveMinimized,
    /// The window is gone: the guard ends.
    Gone,
}

/// One check's decision (pure, for the tests).
pub fn decide(exists: bool, minimized: bool, may_restore: bool) -> Decision {
    match (exists, minimized, may_restore) {
        (false, _, _) => Decision::Gone,
        (true, false, _) => Decision::Nothing,
        (true, true, true) => Decision::Restore,
        (true, true, false) => Decision::LeaveMinimized,
    }
}

/// What the guard does to a window: the real one ([`RealWindow`]) or a fake in the tests.
pub trait WindowOps: Send + Sync + 'static {
    fn exists(&self) -> bool;
    fn minimized(&self) -> bool;
    fn style(&self) -> Option<u32>;
    /// Set the style and have Windows redraw the frame (no move, size, Z-order or activation).
    fn set_style(&self, style: u32) -> bool;
    /// Restore without activation, then to the bottom of the Z-order without activation.
    fn restore_behind(&self) -> bool;
}

/// The game's window, by its HWND.
pub struct RealWindow(pub isize);

impl RealWindow {
    fn h(&self) -> HWND {
        HWND(self.0 as *mut _)
    }
}

impl WindowOps for RealWindow {
    fn exists(&self) -> bool {
        unsafe { IsWindow(Some(self.h())).as_bool() }
    }

    fn minimized(&self) -> bool {
        unsafe { IsIconic(self.h()).as_bool() }
    }

    fn style(&self) -> Option<u32> {
        if !self.exists() {
            return None;
        }
        Some(unsafe { GetWindowLongPtrW(self.h(), GWL_STYLE) } as u32)
    }

    fn set_style(&self, style: u32) -> bool {
        let h = self.h();
        unsafe {
            // waits for the window's thread (WM_STYLECHANGING): the guard's thread only
            let _ = SetWindowLongPtrW(h, GWL_STYLE, style as i32 as isize);
            let _ = SetWindowPos(h, None, 0, 0, 0, 0,
                                 SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_ASYNCWINDOWPOS);
        }
        self.style() == Some(style)
    }

    fn restore_behind(&self) -> bool {
        let h = self.h();
        unsafe {
            // posted to the window's thread, in this order: shown again without activation, then
            // behind every other window (as at launch, `winproc::send_to_back`), never in front
            let shown = ShowWindowAsync(h, SW_SHOWNOACTIVATE).as_bool();
            let placed = SetWindowPos(h, Some(HWND_BOTTOM), 0, 0, 0, 0,
                                      SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE | SWP_NOOWNERZORDER | SWP_ASYNCWINDOWPOS).is_ok();
            shown && placed
        }
    }
}

/// A guarded window whose minimize box was taken away: the fatal-error handler gives it back.
struct Entry {
    id: u64,
    ops: Arc<dyn WindowOps>,
    had_box: bool,
}

static GUARDED: Mutex<Vec<Entry>> = Mutex::new(Vec::new());
static NEXT_ID: AtomicU64 = AtomicU64::new(1);

fn registry() -> std::sync::MutexGuard<'static, Vec<Entry>> {
    GUARDED.lock().unwrap_or_else(|e| e.into_inner())
}

fn give_back(e: &Entry) -> bool {
    match e.ops.style() {
        Some(s) => e.ops.set_style(style_to_put_back(s, e.had_box)),
        None => false,
    }
}

/// Give the minimize box back to the guarded windows that `pick` selects; how many it was given
/// back to.
fn put_back_where(pick: impl Fn(u64) -> bool) -> usize {
    let taken: Vec<Entry> = {
        let mut g = registry();
        let (mine, rest): (Vec<Entry>, Vec<Entry>) = g.drain(..).partition(|e| pick(e.id));
        *g = rest;
        mine
    };
    taken.iter().filter(|e| give_back(e)).count()
}

/// The fatal-error path: give every guarded window its minimize box back, waiting at most
/// `limit` (a game window thread that does not answer is left; the game is being closed anyway).
/// None: not done within `limit`.
pub fn put_all_back(limit: Duration) -> Option<usize> {
    if registry().is_empty() {
        return Some(0);
    }
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    let spawned = std::thread::Builder::new().name("winguard-put-back".into()).spawn(move || {
        let _ = tx.send(put_back_where(|_| true));
    });
    if spawned.is_err() {
        return None;
    }
    rx.recv_timeout(limit).ok()
}

/// Wait up to `timeout` for `w` to be shown (not minimized): a guard puts a minimized game window
/// back within [`POLL`]. True: shown; false: still minimized (or gone) at the end.
pub fn wait_shown(w: &dyn WindowOps, timeout: Duration) -> bool {
    let t0 = Instant::now();
    loop {
        if !w.exists() {
            return false;
        }
        if !w.minimized() {
            return true;
        }
        if t0.elapsed() >= timeout {
            return false;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

/// [`wait_shown`] for a window by its HWND.
pub fn wait_not_minimized(hwnd: isize, timeout: Duration) -> bool {
    wait_shown(&RealWindow(hwnd), timeout)
}

#[derive(Debug, Clone)]
pub struct GuardOptions {
    /// Take the minimize box away for the run.
    pub block_minimize: bool,
    /// Put a minimized window back (false for exclusive fullscreen: recorded only).
    pub auto_restore: bool,
    /// Why the window is left minimized when `auto_restore` is false (for the event).
    pub no_restore_why: Option<String>,
    pub poll: Duration,
}

impl Default for GuardOptions {
    fn default() -> Self {
        GuardOptions { block_minimize: true, auto_restore: true, no_restore_why: None, poll: POLL }
    }
}

/// The guard on the game's window for the run. Stop it (or drop it) before the game is asked to
/// close: that gives the minimize box back.
pub struct WindowGuard {
    id: u64,
    stop: Arc<AtomicBool>,
    restores: Arc<AtomicU32>,
    thread: Option<std::thread::JoinHandle<()>>,
    done: Arc<(Mutex<bool>, std::sync::Condvar)>,
}

impl WindowGuard {
    /// Guard the game window `hwnd` (the real one: never a preload or helper window). `on_event`
    /// gets the guard's events (`window-guard`, `window-minimized`, `window-restored`,
    /// `window-guard-end`), each with its own `t` from `clock` (epoch seconds).
    pub fn start(hwnd: isize, opt: GuardOptions, clock: Arc<dyn Fn() -> f64 + Send + Sync>, on_event: impl Fn(Value) + Send + 'static) -> WindowGuard {
        WindowGuard::start_with(Arc::new(RealWindow(hwnd)), opt, clock, on_event)
    }

    /// [`WindowGuard::start`] on any [`WindowOps`] (the tests' fake window).
    pub fn start_with(ops: Arc<dyn WindowOps>, opt: GuardOptions, clock: Arc<dyn Fn() -> f64 + Send + Sync>,
                      on_event: impl Fn(Value) + Send + 'static) -> WindowGuard {
        let id = NEXT_ID.fetch_add(1, Ordering::SeqCst);
        let stop = Arc::new(AtomicBool::new(false));
        let restores = Arc::new(AtomicU32::new(0));
        let done = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
        let thread = {
            let (stop, restores, done) = (stop.clone(), restores.clone(), done.clone());
            std::thread::Builder::new().name("winguard".into()).spawn(move || {
                run(id, ops, opt, clock, &on_event, &stop, &restores);
                let (m, cv) = &*done;
                *m.lock().unwrap_or_else(|e| e.into_inner()) = true;
                cv.notify_all();
            }).ok()
        };
        WindowGuard { id, stop, restores, thread, done }
    }

    /// Restores made so far.
    pub fn restores(&self) -> u32 {
        self.restores.load(Ordering::SeqCst)
    }

    /// Stop the guard and give the minimize box back, waiting at most [`STOP_WAIT`]. True: done in
    /// time; false: the guard's thread is left behind (a game window thread that does not answer)
    /// and the fatal-error path may still give the style back.
    pub fn stop(mut self) -> bool {
        self.finish(STOP_WAIT)
    }

    fn finish(&mut self, limit: Duration) -> bool {
        self.stop.store(true, Ordering::SeqCst);
        let Some(t) = self.thread.take() else { return true };
        let (m, cv) = &*self.done;
        let g = m.lock().unwrap_or_else(|e| e.into_inner());
        let (g, _) = cv.wait_timeout_while(g, limit, |d| !*d).unwrap_or_else(|e| e.into_inner());
        if *g {
            drop(g);
            let _ = t.join();
            true
        } else {
            false
        }
    }

    /// This guard's registry key (tests).
    #[doc(hidden)]
    pub fn id(&self) -> u64 {
        self.id
    }
}

impl Drop for WindowGuard {
    fn drop(&mut self) {
        // a panic unwinding the run thread lands here: the style goes back all the same
        self.finish(STOP_WAIT);
    }
}

/// The guard's loop.
fn run(id: u64, ops: Arc<dyn WindowOps>, opt: GuardOptions, clock: Arc<dyn Fn() -> f64 + Send + Sync>, on_event: &dyn Fn(Value),
       stop: &AtomicBool, restores: &AtomicU32) {
    let (mut had_box, mut blocked) = (false, false);
    if opt.block_minimize {
        if let Some(s) = ops.style() {
            had_box = has_minimize_box(s);
            if had_box {
                // registered first: the fatal-error path gives it back even mid-change
                registry().push(Entry { id, ops: ops.clone(), had_box });
                blocked = ops.set_style(without_minimize_box(s));
                if !blocked {
                    // nothing was taken away (the call did not take): nothing to give back
                    put_back_where(|e| e == id);
                }
            }
        }
    }
    on_event(json!({"event": "window-guard", "t": clock(), "minimize_blocked": blocked, "had_minimize_box": had_box,
                    "auto_restore": opt.auto_restore, "no_restore_why": opt.no_restore_why, "poll_ms": opt.poll.as_millis() as u64,
                    "note": "minimizing the game window is blocked during the test; a minimized window is put back behind the other windows, without activation"}));
    // (minimized since, a restore asked at)
    let mut minimized: Option<(f64, Option<Instant>)> = None;
    let (mut reapplied, mut retries) = (0u32, 0u32);
    let mut gone = false;
    while !stop.load(Ordering::SeqCst) {
        match decide(ops.exists(), ops.minimized(), opt.auto_restore) {
            Decision::Gone => {
                gone = true;
                break;
            }
            Decision::Nothing => {
                if let Some((t0, asked)) = minimized.take() {
                    let t = clock();
                    on_event(json!({"event": "window-restored", "t": t, "minimized_t": t0, "minimized_s": ((t - t0) * 1000.0).round() / 1000.0,
                                    "by": if asked.is_some() { "bench" } else { "not bench (the user or the port)" },
                                    "how": "SW_SHOWNOACTIVATE, then the bottom of the Z-order (HWND_BOTTOM, SWP_NOACTIVATE): no focus change, no input, no move"}));
                }
            }
            Decision::Restore => {
                let first = minimized.is_none();
                let (t0, asked) = minimized.get_or_insert_with(|| (clock(), None));
                if first {
                    on_event(json!({"event": "window-minimized", "t": *t0, "will_restore": true}));
                }
                if asked.is_none_or(|a| a.elapsed() >= RETRY_AFTER) {
                    if asked.is_some() {
                        retries += 1;
                    }
                    if ops.restore_behind() {
                        restores.fetch_add(1, Ordering::SeqCst);
                    }
                    *asked = Some(Instant::now());
                }
            }
            Decision::LeaveMinimized => {
                if minimized.is_none() {
                    let t0 = clock();
                    minimized = Some((t0, None));
                    on_event(json!({"event": "window-minimized", "t": t0, "will_restore": false, "why": opt.no_restore_why}));
                }
            }
        }
        // the port set its style again (its own fullscreen switch): take the box away again
        if blocked {
            if let Some(s) = ops.style().filter(|s| has_minimize_box(*s)) {
                if ops.set_style(without_minimize_box(s)) {
                    reapplied += 1;
                }
            }
        }
        let next = Instant::now() + opt.poll;
        while !stop.load(Ordering::SeqCst) && Instant::now() < next {
            std::thread::sleep((next - Instant::now()).min(Duration::from_millis(50)));
        }
    }
    let put_back = if blocked { put_back_where(|e| e == id) == 1 } else { false };
    on_event(json!({"event": "window-guard-end", "t": clock(), "ended": if gone { "window gone" } else { "stopped" },
                    "minimize_box_given_back": put_back, "restores": restores.load(Ordering::SeqCst), "restore_retries": retries,
                    "style_reapplied": reapplied, "minimized_at_end": minimized.is_some()}));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A window in memory: its style, minimized state and what was done to it.
    #[derive(Default)]
    struct Fake {
        state: Mutex<FakeState>,
    }

    #[derive(Default, Clone)]
    struct FakeState {
        gone: bool,
        minimized: bool,
        style: u32,
        restores: u32,
        /// restore_behind does not take (a busy window thread)
        stuck: bool,
    }

    impl Fake {
        fn new(style: u32) -> Arc<Fake> {
            Arc::new(Fake { state: Mutex::new(FakeState { style, ..Default::default() }) })
        }
        fn s(&self) -> FakeState {
            self.state.lock().unwrap().clone()
        }
        fn set(&self, f: impl FnOnce(&mut FakeState)) {
            f(&mut self.state.lock().unwrap())
        }
    }

    impl WindowOps for Fake {
        fn exists(&self) -> bool {
            !self.s().gone
        }
        fn minimized(&self) -> bool {
            self.s().minimized
        }
        fn style(&self) -> Option<u32> {
            let s = self.s();
            (!s.gone).then_some(s.style)
        }
        fn set_style(&self, style: u32) -> bool {
            self.set(|s| s.style = style);
            true
        }
        fn restore_behind(&self) -> bool {
            self.set(|s| {
                s.restores += 1;
                if !s.stuck {
                    s.minimized = false;
                }
            });
            true
        }
    }

    const OVERLAPPED: u32 = 0x00CF_0000; // WS_OVERLAPPEDWINDOW: caption, sysmenu, thick frame, min and max boxes

    fn clock() -> Arc<dyn Fn() -> f64 + Send + Sync> {
        let t0 = Instant::now();
        Arc::new(move || 1000.0 + t0.elapsed().as_secs_f64())
    }

    fn events() -> (Arc<Mutex<Vec<Value>>>, impl Fn(Value) + Send + 'static) {
        let ev = Arc::new(Mutex::new(Vec::new()));
        let e2 = ev.clone();
        (ev, move |v| e2.lock().unwrap().push(v))
    }

    fn until(mut f: impl FnMut() -> bool) -> bool {
        let t0 = Instant::now();
        while t0.elapsed() < Duration::from_secs(5) {
            if f() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        false
    }

    fn named(ev: &Mutex<Vec<Value>>, name: &str) -> Vec<Value> {
        ev.lock().unwrap().iter().filter(|e| e["event"] == name).cloned().collect()
    }

    fn fast() -> GuardOptions {
        GuardOptions { poll: Duration::from_millis(20), ..Default::default() }
    }

    #[test]
    fn style_arithmetic() {
        assert!(has_minimize_box(OVERLAPPED));
        let s = without_minimize_box(OVERLAPPED);
        assert!(!has_minimize_box(s));
        assert_eq!(s, OVERLAPPED & !0x0002_0000);
        assert_eq!(style_to_put_back(s, true), OVERLAPPED);
        // a borderless popup (no box to begin with) gets none
        let popup = 0x8000_0000u32;
        assert_eq!(style_to_put_back(popup, false), popup);
        // the port changed the style meanwhile: its change stays, only the box comes back
        assert_eq!(style_to_put_back(popup, true), popup | 0x0002_0000);
    }

    #[test]
    fn the_restore_decision() {
        assert_eq!(decide(false, true, true), Decision::Gone);
        assert_eq!(decide(true, false, true), Decision::Nothing);
        assert_eq!(decide(true, false, false), Decision::Nothing);
        assert_eq!(decide(true, true, true), Decision::Restore);
        // exclusive fullscreen: recorded, never restored
        assert_eq!(decide(true, true, false), Decision::LeaveMinimized);
    }

    #[test]
    fn blocks_minimizing_and_gives_the_box_back() {
        let w = Fake::new(OVERLAPPED);
        let (ev, on) = events();
        let g = WindowGuard::start_with(w.clone(), fast(), clock(), on);
        assert!(until(|| !named(&ev, "window-guard").is_empty()));
        assert!(!has_minimize_box(w.s().style));
        assert_eq!(named(&ev, "window-guard")[0]["minimize_blocked"], true);
        // the port puts the box back by itself (its own style change): taken away again
        w.set(|s| s.style |= 0x0002_0000);
        assert!(until(|| !has_minimize_box(w.s().style)));
        // the port went borderless meanwhile: that stays, the box comes back at the end
        w.set(|s| s.style = without_minimize_box(s.style) | 0x8000_0000);
        assert!(g.stop());
        assert_eq!(w.s().style, OVERLAPPED | 0x8000_0000);
        let end = named(&ev, "window-guard-end");
        assert_eq!(end[0]["minimize_box_given_back"], true);
        assert!(end[0]["style_reapplied"].as_u64().unwrap() >= 1);
    }

    #[test]
    fn a_window_without_a_box_is_left_alone() {
        let w = Fake::new(0x8000_0000);
        let (ev, on) = events();
        let g = WindowGuard::start_with(w.clone(), fast(), clock(), on);
        assert!(until(|| !named(&ev, "window-guard").is_empty()));
        assert!(g.stop());
        assert_eq!(w.s().style, 0x8000_0000);
        assert_eq!(named(&ev, "window-guard")[0]["minimize_blocked"], false);
    }

    #[test]
    fn a_minimized_window_is_put_back_behind_without_activation() {
        let w = Fake::new(OVERLAPPED);
        let (ev, on) = events();
        let g = WindowGuard::start_with(w.clone(), fast(), clock(), on);
        assert!(until(|| !named(&ev, "window-guard").is_empty()));
        w.set(|s| s.minimized = true); // Win+D
        assert!(until(|| !named(&ev, "window-restored").is_empty()));
        assert!(!w.s().minimized);
        assert_eq!(w.s().restores, 1);
        assert_eq!(g.restores(), 1);
        let m = &named(&ev, "window-minimized")[0];
        let r = &named(&ev, "window-restored")[0];
        assert_eq!(m["will_restore"], true);
        assert_eq!(r["by"], "bench");
        assert_eq!(r["minimized_t"], m["t"]);
        assert!(r["t"].as_f64().unwrap() >= m["t"].as_f64().unwrap());
        assert!(g.stop());
    }

    #[test]
    fn a_restore_that_does_not_take_is_asked_again_not_every_tick() {
        let w = Fake::new(OVERLAPPED);
        w.set(|s| s.stuck = true);
        let (ev, on) = events();
        let g = WindowGuard::start_with(w.clone(), fast(), clock(), on);
        w.set(|s| s.minimized = true);
        std::thread::sleep(Duration::from_millis(500));
        // asked once (the retry comes after RETRY_AFTER), not at every 20 ms check
        assert_eq!(w.s().restores, 1);
        w.set(|s| s.minimized = false);
        assert!(until(|| !named(&ev, "window-restored").is_empty()));
        assert!(g.stop());
        assert_eq!(named(&ev, "window-minimized").len(), 1);
    }

    #[test]
    fn exclusive_fullscreen_is_left_minimized_and_recorded() {
        let w = Fake::new(OVERLAPPED);
        let (ev, on) = events();
        let opt = GuardOptions { auto_restore: false, no_restore_why: Some("exclusive fullscreen".into()), ..fast() };
        let g = WindowGuard::start_with(w.clone(), opt, clock(), on);
        w.set(|s| s.minimized = true);
        assert!(until(|| !named(&ev, "window-minimized").is_empty()));
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(w.s().restores, 0);
        assert!(w.s().minimized);
        assert_eq!(named(&ev, "window-minimized")[0]["will_restore"], false);
        assert!(g.stop());
        assert_eq!(named(&ev, "window-guard-end")[0]["minimized_at_end"], true);
    }

    #[test]
    fn a_picture_waits_for_the_restore() {
        let w = Fake::new(OVERLAPPED);
        w.set(|s| s.minimized = true);
        // nobody restores it: the wait gives up after its limit
        let t0 = Instant::now();
        assert!(!wait_shown(w.as_ref(), Duration::from_millis(200)));
        assert!(t0.elapsed() >= Duration::from_millis(200));
        // the guard puts it back within the wait: the picture is taken
        let (_ev, on) = events();
        let g = WindowGuard::start_with(w.clone(), fast(), clock(), on);
        assert!(wait_shown(w.as_ref(), RESTORE_WAIT));
        assert!(g.stop());
        // a shown window: no wait at all; a gone one: false at once
        let t0 = Instant::now();
        assert!(wait_shown(w.as_ref(), RESTORE_WAIT));
        w.set(|s| s.gone = true);
        assert!(!wait_shown(w.as_ref(), RESTORE_WAIT));
        assert!(t0.elapsed() < Duration::from_millis(500));
    }

    #[test]
    fn the_fatal_error_path_gives_the_box_back() {
        let w = Fake::new(OVERLAPPED);
        let (ev, on) = events();
        let g = WindowGuard::start_with(w.clone(), fast(), clock(), on);
        assert!(until(|| !named(&ev, "window-guard").is_empty()));
        assert!(!has_minimize_box(w.s().style));
        // the fatal-error handler's path (only this guard's entry: tests run side by side)
        let id = g.id();
        assert_eq!(put_back_where(|e| e == id), 1);
        assert!(has_minimize_box(w.s().style));
        // (put_all_back is this on every entry, on a thread of its own: not called here, the other
        // tests' guards run side by side)
        // the guard's own stop finds nothing left to give back
        assert!(g.stop());
        assert_eq!(named(&ev, "window-guard-end")[0]["minimize_box_given_back"], false);
        assert_eq!(w.s().style, OVERLAPPED);
    }

    #[test]
    fn a_dropped_guard_gives_the_box_back() {
        let w = Fake::new(OVERLAPPED);
        let (ev, on) = events();
        {
            let _g = WindowGuard::start_with(w.clone(), fast(), clock(), on);
            assert!(until(|| !named(&ev, "window-guard").is_empty()));
            assert!(!has_minimize_box(w.s().style));
        } // a panic unwinding the run thread drops it like this
        assert!(has_minimize_box(w.s().style));
    }

    #[test]
    fn the_guard_ends_when_the_window_goes() {
        let w = Fake::new(OVERLAPPED);
        let (ev, on) = events();
        let g = WindowGuard::start_with(w.clone(), fast(), clock(), on);
        w.set(|s| s.gone = true);
        assert!(until(|| !named(&ev, "window-guard-end").is_empty()));
        assert_eq!(named(&ev, "window-guard-end")[0]["ended"], "window gone");
        assert!(g.stop());
    }

    /// A real window (never shown: nothing reaches the desktop): the style really changes and
    /// comes back. The window lives on a thread of its own that pumps its messages, as the game's
    /// window thread does (a style change waits for the window's thread).
    #[test]
    fn a_real_hidden_window_loses_and_gets_back_its_minimize_box() {
        use windows::core::w;
        use windows::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DestroyWindow, DispatchMessageW, IsWindowVisible, PeekMessageW, TranslateMessage, MSG, PM_REMOVE, WINDOW_EX_STYLE,
            WS_OVERLAPPEDWINDOW,
        };
        let quit = Arc::new(AtomicBool::new(false));
        let (tx, rx) = std::sync::mpsc::channel();
        let owner = {
            let quit = quit.clone();
            std::thread::spawn(move || unsafe {
                let h = CreateWindowExW(WINDOW_EX_STYLE(0), w!("STATIC"), w!("winguard test"), WS_OVERLAPPEDWINDOW, -32000, -32000, 200, 100,
                                        None, None, None, None).expect("a hidden test window");
                tx.send(h.0 as isize).unwrap();
                let mut msg = MSG::default();
                while !quit.load(Ordering::SeqCst) {
                    while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
                let _ = DestroyWindow(h);
            })
        };
        let hwnd = rx.recv().unwrap();
        let real = Arc::new(RealWindow(hwnd));
        assert!(has_minimize_box(real.style().unwrap()));
        let (ev, on) = events();
        let g = WindowGuard::start_with(real.clone(), GuardOptions { auto_restore: false, ..fast() }, clock(), on);
        assert!(until(|| !named(&ev, "window-guard").is_empty()));
        assert_eq!(named(&ev, "window-guard")[0]["minimize_blocked"], true);
        assert!(!has_minimize_box(real.style().unwrap()));
        assert!(g.stop());
        assert!(has_minimize_box(real.style().unwrap()));
        assert!(unsafe { !IsWindowVisible(HWND(hwnd as *mut _)).as_bool() }, "never shown");
        assert!(wait_not_minimized(hwnd, Duration::from_millis(10)));
        quit.store(true, Ordering::SeqCst);
        owner.join().unwrap();
        assert!(!wait_not_minimized(hwnd, Duration::from_millis(10)), "a gone window is not waited for");
    }
}

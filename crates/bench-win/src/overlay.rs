// SPDX-License-Identifier: GPL-3.0-or-later
//! A status overlay over the game window: layered, click-through, top-most, no-activate tool window
//! (never takes focus, never receives input), per-monitor DPI aware, positioned over a target
//! window's client rectangle. Text: phase, shot n/N, countdown. It runs its own UI thread; it is
//! created hidden and only appears on `show(true)`.
//!
//! Every window operation runs on the overlay's own thread: the caller only posts messages, so a
//! stuck or dead overlay thread can never block the run (a cross-thread `SetWindowPos` waits for
//! the window's thread). The window procedure never lets a Rust panic cross into user32: a panic
//! hides the overlay and marks it failed ([`Overlay::failure`]); the run carries on without it.
//! The overlay thread lives on the caller's desktop (tests run it on an isolated one).

use std::collections::HashMap;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use serde::{Deserialize, Serialize};
use windows::core::w;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, ClientToScreen, CreateFontW, CreateSolidBrush, DeleteObject, DrawTextW, EndPaint, FillRect, InvalidateRect, SelectObject,
    SetBkMode, SetTextColor, ValidateRect, DT_NOPREFIX, DT_RIGHT, DT_TOP, DT_WORDBREAK, HGDIOBJ, PAINTSTRUCT, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{GetDpiForWindow, SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};
use windows::Win32::UI::WindowsAndMessaging::*;

/// Gap between the overlay and the game's client edges, px.
pub const MARGIN: i32 = 12;

/// The overlay box in client coordinates: (x, y, w, h), top-right with [`MARGIN`], clamped to the
/// client area (a client smaller than the box gets the whole client).
pub fn top_right(client_w: i32, client_h: i32, width: i32, height: i32) -> (i32, i32, i32, i32) {
    let w = if width > 0 { width.min(client_w) } else { client_w };
    let h = if height > 0 { height.min(client_h) } else { client_h };
    let x = (client_w - w - MARGIN).max(0);
    let y = MARGIN.min((client_h - h).max(0));
    (x, y, w, h)
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct OverlayText {
    pub phase: String,
    /// (n, of): "shot n/of".
    pub shot: Option<(u32, u32)>,
    pub countdown_s: Option<f64>,
}

impl OverlayText {
    /// The lines the overlay draws.
    pub fn render(&self) -> String {
        let mut s = self.phase.clone();
        if let Some((n, of)) = self.shot {
            s.push_str(&format!("\nshot {n}/{of}"));
        }
        if let Some(c) = self.countdown_s {
            s.push_str(&format!("\n{:.0} s", c.max(0.0).ceil()));
        }
        s
    }
}

pub const EX_STYLE: WINDOW_EX_STYLE =
    WINDOW_EX_STYLE(WS_EX_LAYERED.0 | WS_EX_TRANSPARENT.0 | WS_EX_TOPMOST.0 | WS_EX_NOACTIVATE.0 | WS_EX_TOOLWINDOW.0);
const KEY: COLORREF = COLORREF(0x00ff00ff); // magenta: transparent

const MSG_PLACE: u32 = WM_APP + 1; // wparam: x | y << 32, lparam: w | h << 32
const MSG_SHOW: u32 = WM_APP + 2; // wparam: 1 show, 0 hide
const MSG_REDRAW: u32 = WM_APP + 3;

#[derive(Default)]
struct Shared {
    text: OverlayText,
    /// Why the overlay stopped working (a panic in its window procedure, its thread ending).
    failure: Option<String>,
    paints: u64,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Overlay state by window handle (several overlays may live at once, e.g. in tests).
static STATE: Mutex<Option<HashMap<isize, Arc<Mutex<Shared>>>>> = Mutex::new(None);
static PANICS: AtomicU64 = AtomicU64::new(0);

fn shared_of(h: HWND) -> Option<Arc<Mutex<Shared>>> {
    lock(&STATE).as_ref().and_then(|m| m.get(&(h.0 as isize)).cloned())
}

/// The UTF-16 buffer DrawTextW gets: never empty (an empty slice's pointer is dangling, and
/// user32 reads it even for a zero count: the 9ccefa4 crash, a read of address 0x2).
fn draw_buffer(text: &str) -> Option<Vec<u16>> {
    let v: Vec<u16> = text.encode_utf16().collect();
    (!v.is_empty()).then_some(v)
}

unsafe fn paint(h: HWND) {
    let mut ps = PAINTSTRUCT::default();
    let dc = BeginPaint(h, &mut ps);
    if dc.is_invalid() {
        return;
    }
    let mut rc = RECT::default();
    let _ = GetClientRect(h, &mut rc);
    let bg = CreateSolidBrush(KEY);
    if !bg.is_invalid() {
        FillRect(dc, &rc, bg);
        let _ = DeleteObject(bg.into());
    }
    let shared = shared_of(h);
    let text = shared.as_ref().map(|s| lock(s).text.render()).unwrap_or_default();
    if let Some(mut wtext) = draw_buffer(&text) {
        let dpi = GetDpiForWindow(h).max(96) as i32;
        let font = CreateFontW(-(20 * dpi / 96), 0, 0, 0, 700, 0, 0, 0, Default::default(), Default::default(), Default::default(), Default::default(), 0, w!("Segoe UI"));
        let old: Option<HGDIOBJ> = (!font.is_invalid()).then(|| SelectObject(dc, font.into()));
        SetBkMode(dc, TRANSPARENT);
        SetTextColor(dc, COLORREF(0x00ffffff));
        let pad = 12 * dpi / 96;
        let mut r = RECT { left: rc.left + pad, top: rc.top + pad, right: rc.right - pad, bottom: rc.bottom - pad };
        DrawTextW(dc, &mut wtext, &mut r, DT_RIGHT | DT_TOP | DT_WORDBREAK | DT_NOPREFIX);
        if let Some(o) = old {
            SelectObject(dc, o);
            let _ = DeleteObject(font.into());
        }
    }
    let _ = EndPaint(h, &ps);
    if let Some(s) = shared {
        lock(&s).paints += 1;
    }
}

unsafe fn handle(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_NCHITTEST => LRESULT(-1),    // HTTRANSPARENT: clicks pass through
        WM_MOUSEACTIVATE => LRESULT(3), // MA_NOACTIVATE
        WM_PAINT => {
            paint(h);
            LRESULT(0)
        }
        MSG_PLACE => {
            let (x, y) = (wp.0 as u64 as u32 as i32, (wp.0 as u64 >> 32) as u32 as i32);
            let (cx, cy) = (lp.0 as u64 as u32 as i32, (lp.0 as u64 >> 32) as u32 as i32);
            let _ = SetWindowPos(h, Some(HWND_TOPMOST), x, y, cx, cy, SWP_NOACTIVATE | SWP_NOOWNERZORDER);
            LRESULT(0)
        }
        MSG_SHOW => {
            let _ = ShowWindow(h, if wp.0 != 0 { SW_SHOWNOACTIVATE } else { SW_HIDE });
            LRESULT(0)
        }
        MSG_REDRAW => {
            let _ = InvalidateRect(Some(h), None, true);
            LRESULT(0)
        }
        WM_CLOSE => {
            let _ = DestroyWindow(h);
            LRESULT(0)
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(h, msg, wp, lp),
    }
}

unsafe extern "system" fn wndproc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match catch_unwind(AssertUnwindSafe(|| handle(h, msg, wp, lp))) {
        Ok(r) => r,
        Err(p) => {
            PANICS.fetch_add(1, Ordering::SeqCst);
            let why = p.downcast_ref::<String>().cloned().or_else(|| p.downcast_ref::<&str>().map(|s| s.to_string())).unwrap_or_default();
            if let Some(s) = shared_of(h) {
                lock(&s).failure.get_or_insert(format!("overlay window procedure panicked (message {msg:#x}): {why}"));
            }
            // never repaint-loop or stay on screen after a failure
            let _ = ShowWindow(h, SW_HIDE);
            if msg == WM_PAINT {
                let _ = ValidateRect(Some(h), None);
            }
            LRESULT(0)
        }
    }
}

pub struct Overlay {
    hwnd: isize,
    shared: Arc<Mutex<Shared>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Overlay {
    /// Create the overlay window (hidden) on its own UI thread, on the calling thread's desktop.
    pub fn start() -> crate::Result<Overlay> {
        let shared = Arc::new(Mutex::new(Shared::default()));
        let (tx, rx) = std::sync::mpsc::channel::<crate::Result<isize>>();
        let desk = crate::desktop::current_thread_desktop();
        let sh = shared.clone();
        let thread = std::thread::Builder::new().name("overlay".into()).spawn(move || {
            let tx2 = tx.clone();
            let r = catch_unwind(AssertUnwindSafe(|| unsafe {
                if let Some(d) = desk {
                    crate::desktop::attach_thread(d);
                }
                SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
                let inst = match GetModuleHandleW(None) {
                    Ok(i) => i,
                    Err(e) => return drop(tx.send(Err(e.into()))),
                };
                let wc = WNDCLASSW { lpfnWndProc: Some(wndproc), hInstance: inst.into(), lpszClassName: w!("GtaviBenchOverlay"), ..Default::default() };
                RegisterClassW(&wc); // a second overlay finds the class registered: fine
                let h = match CreateWindowExW(EX_STYLE, w!("GtaviBenchOverlay"), w!("GTAVI-Bench"), WS_POPUP, -32000, -32000, 320, 120, None, None, Some(inst.into()), None) {
                    Ok(h) => h,
                    Err(e) => return drop(tx.send(Err(e.into()))),
                };
                lock(&STATE).get_or_insert_with(HashMap::new).insert(h.0 as isize, sh.clone());
                let _ = SetLayeredWindowAttributes(h, KEY, 230, LWA_COLORKEY | LWA_ALPHA);
                let _ = tx.send(Ok(h.0 as isize));
                let mut msg = MSG::default();
                while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
                lock(&STATE).get_or_insert_with(HashMap::new).remove(&(h.0 as isize));
            }));
            if r.is_err() {
                lock(&sh).failure.get_or_insert("the overlay thread panicked".into());
                let _ = tx2.send(Err(crate::Error("the overlay thread panicked".into())));
            }
        })?;
        let hwnd = rx.recv().map_err(|_| crate::Error("overlay thread ended".into()))??;
        Ok(Overlay { hwnd, shared, thread: Some(thread) })
    }

    pub fn hwnd(&self) -> HWND {
        HWND(self.hwnd as *mut _)
    }

    /// Why the overlay no longer works (None while healthy). The run turns it off on `Some`.
    pub fn failure(&self) -> Option<String> {
        if let Some(f) = lock(&self.shared).failure.clone() {
            return Some(f);
        }
        if self.thread.as_ref().map(|t| t.is_finished()).unwrap_or(true) {
            return Some("the overlay thread ended".into());
        }
        None
    }

    /// WM_PAINTs handled so far (tests).
    pub fn paints(&self) -> u64 {
        lock(&self.shared).paints
    }

    fn post(&self, msg: u32, wp: usize, lp: isize) -> bool {
        let ok = unsafe { PostMessageW(Some(self.hwnd()), msg, WPARAM(wp), LPARAM(lp)) }.is_ok();
        if !ok {
            lock(&self.shared).failure.get_or_insert("the overlay window no longer takes messages".into());
        }
        ok
    }

    pub fn set_text(&self, t: OverlayText) {
        lock(&self.shared).text = t;
        self.post(MSG_REDRAW, 0, 0);
    }

    pub fn text(&self) -> OverlayText {
        lock(&self.shared).text.clone()
    }

    /// Place at screen coordinates (physical pixels), top-most, without activation (posted: does
    /// not wait for the overlay thread).
    pub fn place(&self, x: i32, y: i32, w: i32, h: i32) {
        let wp = (x as u32 as u64) | ((y as u32 as u64) << 32);
        let lp = (w as u32 as u64) | ((h as u32 as u64) << 32);
        self.post(MSG_PLACE, wp as usize, lp as isize);
    }

    /// Place a `width` x `height` px box (0: the whole client width or height) in the top-right
    /// corner of the target window's client area, [`MARGIN`] px in from its edges (owner: "the
    /// bench text should be in the topright"). Called again to follow moves and resizes.
    pub fn follow(&self, target: HWND, width: i32, height: i32) -> bool {
        unsafe {
            let mut rc = RECT::default();
            if GetClientRect(target, &mut rc).is_err() {
                return false;
            }
            let mut pt = POINT { x: 0, y: 0 };
            if !ClientToScreen(target, &mut pt).as_bool() {
                return false;
            }
            let (x, y, w, h) = top_right(rc.right, rc.bottom, width, height);
            self.place(pt.x + x, pt.y + y, w, h);
            true
        }
    }

    /// Show (without activation) or hide (posted).
    pub fn show(&self, visible: bool) {
        self.post(MSG_SHOW, visible as usize, 0);
    }

    pub fn close(mut self) {
        self.shutdown();
    }

    fn shutdown(&mut self) {
        unsafe {
            let _ = PostMessageW(Some(self.hwnd()), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
        if let Some(t) = self.thread.take() {
            // bounded: a wedged overlay thread must not hold the run's close
            let t0 = std::time::Instant::now();
            while !t.is_finished() && t0.elapsed() < std::time::Duration::from_secs(3) {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            if t.is_finished() {
                let _ = t.join();
            }
        }
    }
}

impl Drop for Overlay {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Panics caught in overlay window procedures since the process started (tests, diagnostics).
pub fn caught_panics() -> u64 {
    PANICS.load(Ordering::SeqCst)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_render() {
        let t = OverlayText { phase: "Measuring".into(), shot: Some((2, 4)), countdown_s: Some(12.2) };
        assert_eq!(t.render(), "Measuring\nshot 2/4\n13 s");
    }

    #[test]
    fn empty_text_is_never_handed_to_drawtext() {
        assert!(draw_buffer("").is_none());
        assert_eq!(draw_buffer("ab").unwrap(), vec![b'a' as u16, b'b' as u16]);
    }

    fn wait_for(mut f: impl FnMut() -> bool) -> bool {
        let t0 = std::time::Instant::now();
        while t0.elapsed() < std::time::Duration::from_secs(5) {
            if f() {
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        false
    }

    #[test]
    fn the_box_sits_in_the_top_right_corner() {
        assert_eq!(top_right(1920, 1080, 360, 64), (1920 - 360 - MARGIN, MARGIN, 360, 64));
        assert_eq!(top_right(300, 50, 360, 64), (0, 0, 300, 50));
        assert_eq!(top_right(800, 600, 0, 0), (0, 0, 800, 600));
    }

    #[test]
    fn hidden_overlay_styles_and_placement() {
        let o = Overlay::start().unwrap();
        let h = o.hwnd();
        unsafe {
            let ex = GetWindowLongPtrW(h, GWL_EXSTYLE) as u32;
            for f in [WS_EX_LAYERED, WS_EX_TRANSPARENT, WS_EX_TOPMOST, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW] {
                assert!(ex & f.0 != 0, "missing ex style {:#x}", f.0);
            }
            assert!(!IsWindowVisible(h).as_bool(), "never shown in tests");
        }
        o.set_text(OverlayText { phase: "Loading".into(), ..Default::default() });
        assert_eq!(o.text().phase, "Loading");
        o.place(-30000, -30000, 200, 80); // off-screen
        let mut rc = RECT::default();
        assert!(wait_for(|| {
            unsafe { GetWindowRect(h, &mut rc).unwrap() };
            (rc.left, rc.right - rc.left) == (-30000, 200)
        }));
        assert!(o.failure().is_none());
        o.close();
    }

    #[test]
    fn a_closed_overlay_reports_failure_and_never_blocks() {
        let o = Overlay::start().unwrap();
        unsafe {
            let _ = PostMessageW(Some(o.hwnd()), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
        assert!(wait_for(|| o.failure().is_some()));
        // posting to a dead overlay returns at once
        let t0 = std::time::Instant::now();
        o.place(0, 0, 10, 10);
        o.show(false);
        o.set_text(OverlayText::default());
        assert!(t0.elapsed() < std::time::Duration::from_millis(500));
        o.close();
    }
}

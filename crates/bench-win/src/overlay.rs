// SPDX-License-Identifier: GPL-3.0-or-later
//! A status overlay over the game window: layered, click-through, top-most, no-activate tool window
//! (never takes focus, never receives input), per-monitor DPI aware, positioned over a target
//! window's client rectangle. Text: phase, shot n/N, countdown. It runs its own UI thread; it is
//! created hidden and only appears on `show(true)`.
//!
//! The window is sized from the text: on every text change (and every `follow`, and a DPI change)
//! the overlay thread measures the text with `DT_CALCRECT` using the very font and flags it paints
//! with, adds the padding, and re-anchors the box in the target's top-right corner. A line is
//! never clipped: the width is capped at [`MAX_WIDTH_PERCENT`] of the target's client width and
//! longer lines wrap. The font and padding scale with the window's DPI.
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
    BeginPaint, ClientToScreen, CreateFontW, CreateSolidBrush, DeleteObject, DrawTextW, EndPaint, FillRect, GetDC, InvalidateRect, ReleaseDC, SelectObject,
    SetBkMode, SetTextColor, ValidateRect, DT_CALCRECT, DT_NOPREFIX, DT_RIGHT, DT_TOP, DT_WORDBREAK, HDC, HGDIOBJ, PAINTSTRUCT, TRANSPARENT,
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

/// The widest the overlay may grow, as a percentage of the target's client width.
pub const MAX_WIDTH_PERCENT: i32 = 45;

/// Font height (px) at a DPI: 20 px at 96.
pub fn font_px(dpi: u32) -> i32 {
    (20 * dpi as i32 + 48) / 96
}

/// Padding (px) around the text at a DPI: 12 px at 96.
pub fn pad_px(dpi: u32) -> i32 {
    (12 * dpi as i32 + 48) / 96
}

const DRAW_FLAGS: windows::Win32::Graphics::Gdi::DRAW_TEXT_FORMAT = windows::Win32::Graphics::Gdi::DRAW_TEXT_FORMAT(DT_RIGHT.0 | DT_TOP.0 | DT_WORDBREAK.0 | DT_NOPREFIX.0);

/// The widest text box (px) the overlay allows in a client `client_w` wide: the
/// [`MAX_WIDTH_PERCENT`] cap minus the padding (never narrower than one glyph's height).
pub fn max_text_width(client_w: i32, dpi: u32) -> i32 {
    (client_w * MAX_WIDTH_PERCENT / 100 - 2 * pad_px(dpi)).max(font_px(dpi))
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

const MSG_LAYOUT: u32 = WM_APP + 4;

/// Where the box is anchored: the target's client origin on screen and the client size.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Anchor {
    x: i32,
    y: i32,
    w: i32,
    h: i32,
}

#[derive(Default)]
struct Shared {
    text: OverlayText,
    anchor: Option<Anchor>,
    /// Tests: pretend the window is at this DPI.
    dpi_override: Option<u32>,
    /// The last window rectangle the layout chose (screen px: x, y, w, h).
    laid_out: Option<(i32, i32, i32, i32)>,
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

fn dpi_of(h: HWND) -> u32 {
    if let Some(d) = shared_of(h).and_then(|s| lock(&s).dpi_override) {
        return d.max(24);
    }
    unsafe { GetDpiForWindow(h) }.max(96)
}

/// Select the overlay font (bold Segoe UI, [`font_px`] high) into `dc`; returns what to undo with
/// [`unselect_font`]. Painting and measuring both go through here, so they cannot disagree.
unsafe fn select_font(dc: HDC, dpi: u32) -> (windows::Win32::Graphics::Gdi::HFONT, Option<HGDIOBJ>) {
    let font = CreateFontW(-font_px(dpi), 0, 0, 0, 700, 0, 0, 0, Default::default(), Default::default(), Default::default(), Default::default(), 0, w!("Segoe UI"));
    let old = (!font.is_invalid()).then(|| SelectObject(dc, font.into()));
    (font, old)
}

unsafe fn unselect_font(dc: HDC, f: (windows::Win32::Graphics::Gdi::HFONT, Option<HGDIOBJ>)) {
    if let Some(o) = f.1 {
        SelectObject(dc, o);
        let _ = DeleteObject(f.0.into());
    }
}

/// The size (w, h) `text` takes when wrapped at `max_w`, measured with the paint font and flags.
/// `None` for empty text.
unsafe fn measure_in(dc: HDC, dpi: u32, text: &str, max_w: i32) -> Option<(i32, i32)> {
    let mut wtext = draw_buffer(text)?;
    let f = select_font(dc, dpi);
    let mut r = RECT { left: 0, top: 0, right: max_w.max(1), bottom: 0 };
    DrawTextW(dc, &mut wtext, &mut r, DRAW_FLAGS | DT_CALCRECT);
    unselect_font(dc, f);
    Some((r.right - r.left, r.bottom - r.top))
}

/// Measure text at a DPI against the screen DC of the calling thread's desktop (tests, tools).
pub fn measure(text: &str, dpi: u32, max_w: i32) -> Option<(i32, i32)> {
    unsafe {
        let dc = GetDC(None);
        if dc.is_invalid() {
            return None;
        }
        let r = measure_in(dc, dpi, text, max_w);
        ReleaseDC(None, dc);
        r
    }
}

/// Fill the window's client area and draw the text, right-aligned inside the padding.
unsafe fn draw(h: HWND, dc: HDC, shared: &Option<Arc<Mutex<Shared>>>) {
    let mut rc = RECT::default();
    let _ = GetClientRect(h, &mut rc);
    let bg = CreateSolidBrush(KEY);
    if !bg.is_invalid() {
        FillRect(dc, &rc, bg);
        let _ = DeleteObject(bg.into());
    }
    let text = shared.as_ref().map(|s| lock(s).text.render()).unwrap_or_default();
    if let Some(mut wtext) = draw_buffer(&text) {
        let dpi = dpi_of(h);
        let f = select_font(dc, dpi);
        SetBkMode(dc, TRANSPARENT);
        SetTextColor(dc, COLORREF(0x00ffffff));
        let pad = pad_px(dpi);
        let mut r = RECT { left: rc.left + pad, top: rc.top + pad, right: rc.right - pad, bottom: rc.bottom - pad };
        DrawTextW(dc, &mut wtext, &mut r, DRAW_FLAGS);
        unselect_font(dc, f);
    }
}

unsafe fn paint(h: HWND) {
    let mut ps = PAINTSTRUCT::default();
    let dc = BeginPaint(h, &mut ps);
    if dc.is_invalid() {
        return;
    }
    let shared = shared_of(h);
    draw(h, dc, &shared);
    let _ = EndPaint(h, &ps);
    if let Some(s) = shared {
        lock(&s).paints += 1;
    }
}

/// The window size for `text` at `dpi` in a client `client_w` wide: measured text plus padding.
unsafe fn size_for(h: HWND, text: &str, dpi: u32, client_w: i32) -> (i32, i32) {
    let pad = pad_px(dpi);
    let dc = GetDC(Some(h));
    let m = if dc.is_invalid() { None } else { measure_in(dc, dpi, text, max_text_width(client_w, dpi)) };
    if !dc.is_invalid() {
        ReleaseDC(Some(h), dc);
    }
    let (tw, th) = m.unwrap_or((0, 0));
    (tw + 2 * pad, th + 2 * pad)
}

/// Size the window to the current text and put it in the anchor's top-right corner. Runs on the
/// overlay thread. Done twice when the move changed the window's DPI (a monitor with another scale).
unsafe fn layout(h: HWND) {
    let Some(sh) = shared_of(h) else { return };
    let (text, anchor) = {
        let g = lock(&sh);
        (g.text.render(), g.anchor)
    };
    let Some(a) = anchor else { return };
    for _ in 0..2 {
        let dpi = dpi_of(h);
        let (w, hh) = size_for(h, &text, dpi, a.w);
        let (x, y, w, hh) = top_right(a.w, a.h, w, hh);
        let _ = SetWindowPos(h, Some(HWND_TOPMOST), a.x + x, a.y + y, w, hh, SWP_NOACTIVATE | SWP_NOOWNERZORDER);
        lock(&sh).laid_out = Some((a.x + x, a.y + y, w, hh));
        if dpi_of(h) == dpi {
            break;
        }
    }
    let _ = InvalidateRect(Some(h), None, true);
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
        MSG_REDRAW | MSG_LAYOUT => {
            layout(h);
            let _ = InvalidateRect(Some(h), None, true);
            LRESULT(0)
        }
        WM_DPICHANGED => {
            layout(h);
            LRESULT(0)
        }
        WM_PRINTCLIENT => {
            // PrintWindow-style capture (tests): draw into the caller's DC
            draw(h, HDC(wp.0 as *mut _), &shared_of(h));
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

    /// Set the text; the overlay thread re-measures, resizes and repaints (posted).
    pub fn set_text(&self, t: OverlayText) {
        lock(&self.shared).text = t;
        self.post(MSG_REDRAW, 0, 0);
    }

    /// Tests: lay out as if the window were at this DPI (None: the real one).
    pub fn set_dpi_override(&self, dpi: Option<u32>) {
        lock(&self.shared).dpi_override = dpi;
        self.post(MSG_LAYOUT, 0, 0);
    }

    /// The window DPI the overlay uses now.
    pub fn dpi(&self) -> u32 {
        dpi_of(self.hwnd())
    }

    /// The window rectangle the last layout chose (screen px: x, y, w, h).
    pub fn laid_out(&self) -> Option<(i32, i32, i32, i32)> {
        lock(&self.shared).laid_out
    }

    /// Tests: the overlay's pixels as the window draws them (WM_PRINTCLIENT into a memory bitmap,
    /// so nothing depends on what the screen shows): (w, h, 0x00BBGGRR pixels row by row). The
    /// background is the key colour `0x00ff00ff`. Blocks on the overlay thread.
    pub fn capture(&self) -> Option<(i32, i32, Vec<u32>)> {
        use windows::Win32::Graphics::Gdi::{CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, GetPixel};
        unsafe {
            let h = self.hwnd();
            let mut rc = RECT::default();
            GetClientRect(h, &mut rc).ok()?;
            let (w, hh) = (rc.right, rc.bottom);
            let screen = GetDC(None);
            let dc = CreateCompatibleDC(Some(screen));
            let bmp = CreateCompatibleBitmap(screen, w.max(1), hh.max(1));
            let old = SelectObject(dc, bmp.into());
            SendMessageW(h, WM_PRINTCLIENT, Some(WPARAM(dc.0 as usize)), Some(LPARAM(0)));
            let mut px = Vec::with_capacity((w * hh) as usize);
            for y in 0..hh {
                for x in 0..w {
                    px.push(GetPixel(dc, x, y).0);
                }
            }
            SelectObject(dc, old);
            let _ = DeleteObject(bmp.into());
            let _ = DeleteDC(dc);
            ReleaseDC(None, screen);
            Some((w, hh, px))
        }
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

    /// Anchor the overlay in the top-right corner of the target window's client area, [`MARGIN`]
    /// px in from its edges (owner: "the bench text should be in the topright"). Its size comes
    /// from the text (see the module docs). Called again to follow moves and resizes.
    pub fn follow(&self, target: HWND) -> bool {
        unsafe {
            let mut rc = RECT::default();
            if GetClientRect(target, &mut rc).is_err() {
                return false;
            }
            let mut pt = POINT { x: 0, y: 0 };
            if !ClientToScreen(target, &mut pt).as_bool() {
                return false;
            }
            lock(&self.shared).anchor = Some(Anchor { x: pt.x, y: pt.y, w: rc.right, h: rc.bottom });
            self.post(MSG_LAYOUT, 0, 0)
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

// SPDX-License-Identifier: GPL-3.0-or-later
//! A status overlay over the game window: layered, click-through, top-most, no-activate tool window
//! (never takes focus, never receives input), per-monitor DPI aware, positioned over a target
//! window's client rectangle. Text: phase, shot n/N, countdown. It runs its own UI thread; it is
//! created hidden and only appears on `show(true)`.

use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use windows::core::w;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, ClientToScreen, CreateFontW, CreateSolidBrush, DeleteObject, DrawTextW, EndPaint, FillRect, InvalidateRect, SelectObject,
    SetBkMode, SetTextColor, DT_LEFT, DT_NOPREFIX, DT_TOP, DT_WORDBREAK, PAINTSTRUCT, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{GetDpiForWindow, SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};
use windows::Win32::UI::WindowsAndMessaging::*;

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

struct Shared {
    text: OverlayText,
}

static STATE: Mutex<Option<Arc<Mutex<Shared>>>> = Mutex::new(None);

unsafe extern "system" fn wndproc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_NCHITTEST => LRESULT(-1), // HTTRANSPARENT: clicks pass through
        WM_MOUSEACTIVATE => LRESULT(3), // MA_NOACTIVATE
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(h, &mut ps);
            let mut rc = RECT::default();
            let _ = windows::Win32::UI::WindowsAndMessaging::GetClientRect(h, &mut rc);
            let bg = CreateSolidBrush(KEY);
            FillRect(dc, &rc, bg);
            let _ = DeleteObject(bg.into());
            let dpi = GetDpiForWindow(h).max(96) as i32;
            let font = CreateFontW(-(20 * dpi / 96), 0, 0, 0, 700, 0, 0, 0, Default::default(), Default::default(), Default::default(), Default::default(), 0, w!("Segoe UI"));
            let old = SelectObject(dc, font.into());
            SetBkMode(dc, TRANSPARENT);
            SetTextColor(dc, COLORREF(0x00ffffff));
            let text = STATE.lock().unwrap().as_ref().map(|s| s.lock().unwrap().text.render()).unwrap_or_default();
            let mut wtext: Vec<u16> = text.encode_utf16().collect();
            let pad = 12 * dpi / 96;
            let mut r = RECT { left: rc.left + pad, top: rc.top + pad, right: rc.right - pad, bottom: rc.bottom - pad };
            DrawTextW(dc, &mut wtext, &mut r, DT_LEFT | DT_TOP | DT_WORDBREAK | DT_NOPREFIX);
            SelectObject(dc, old);
            let _ = DeleteObject(font.into());
            let _ = EndPaint(h, &ps);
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

pub struct Overlay {
    hwnd: isize,
    shared: Arc<Mutex<Shared>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Overlay {
    /// Create the overlay window (hidden) on its own UI thread.
    pub fn start() -> crate::Result<Overlay> {
        let shared = Arc::new(Mutex::new(Shared { text: OverlayText::default() }));
        *STATE.lock().unwrap() = Some(shared.clone());
        let (tx, rx) = std::sync::mpsc::channel::<crate::Result<isize>>();
        let thread = std::thread::spawn(move || unsafe {
            SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let inst = match GetModuleHandleW(None) {
                Ok(i) => i,
                Err(e) => return drop(tx.send(Err(e.into()))),
            };
            let wc = WNDCLASSW { lpfnWndProc: Some(wndproc), hInstance: inst.into(), lpszClassName: w!("GtaviBenchOverlay"), ..Default::default() };
            RegisterClassW(&wc);
            let h = match CreateWindowExW(EX_STYLE, w!("GtaviBenchOverlay"), w!("GTAVI-Bench"), WS_POPUP, -32000, -32000, 320, 120, None, None, Some(inst.into()), None) {
                Ok(h) => h,
                Err(e) => return drop(tx.send(Err(e.into()))),
            };
            let _ = SetLayeredWindowAttributes(h, KEY, 230, LWA_COLORKEY | LWA_ALPHA);
            let _ = tx.send(Ok(h.0 as isize));
            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        });
        let hwnd = rx.recv().map_err(|_| crate::Error("overlay thread ended".into()))??;
        Ok(Overlay { hwnd, shared, thread: Some(thread) })
    }

    pub fn hwnd(&self) -> HWND {
        HWND(self.hwnd as *mut _)
    }

    pub fn set_text(&self, t: OverlayText) {
        self.shared.lock().unwrap().text = t;
        unsafe {
            let _ = InvalidateRect(Some(self.hwnd()), None, true);
        }
    }

    pub fn text(&self) -> OverlayText {
        self.shared.lock().unwrap().text.clone()
    }

    /// Place at screen coordinates (physical pixels), top-most, without activation.
    pub fn place(&self, x: i32, y: i32, w: i32, h: i32) {
        unsafe {
            let _ = SetWindowPos(self.hwnd(), Some(HWND_TOPMOST), x, y, w, h, SWP_NOACTIVATE | SWP_NOOWNERZORDER);
        }
    }

    /// Cover the target window's client rectangle (a strip of `height` px at its top-left; 0: all of it).
    pub fn follow(&self, target: HWND, width: i32, height: i32) -> bool {
        unsafe {
            let mut rc = RECT::default();
            if windows::Win32::UI::WindowsAndMessaging::GetClientRect(target, &mut rc).is_err() {
                return false;
            }
            let mut pt = POINT { x: 0, y: 0 };
            if !ClientToScreen(target, &mut pt).as_bool() {
                return false;
            }
            let w = if width > 0 { width.min(rc.right) } else { rc.right };
            let h = if height > 0 { height.min(rc.bottom) } else { rc.bottom };
            self.place(pt.x, pt.y, w, h);
            true
        }
    }

    /// Show (without activation) or hide.
    pub fn show(&self, visible: bool) {
        unsafe {
            let _ = ShowWindow(self.hwnd(), if visible { SW_SHOWNOACTIVATE } else { SW_HIDE });
        }
    }

    pub fn close(mut self) {
        self.shutdown();
    }

    fn shutdown(&mut self) {
        unsafe {
            let _ = PostMessageW(Some(self.hwnd()), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for Overlay {
    fn drop(&mut self) {
        self.shutdown();
    }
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
        unsafe { GetWindowRect(h, &mut rc).unwrap() };
        assert_eq!((rc.left, rc.right - rc.left), (-30000, 200));
        o.close();
    }
}

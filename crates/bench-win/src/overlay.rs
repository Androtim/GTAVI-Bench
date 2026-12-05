// SPDX-License-Identifier: GPL-3.0-or-later
//! A status overlay over the game window: layered, click-through, top-most, no-activate tool window
//! (never takes focus, never receives input), per-monitor DPI aware, positioned over a target
//! window's client rectangle. Its lines come from [`bench_core::status::overlay_lines`] (the same
//! lines the launcher shows). It runs its own UI thread; it is created hidden and only appears on
//! `show(true)`.
//!
//! **The panel.** Owner: "AND A FUCKING BACKDROP". The overlay is one panel drawn with per-pixel
//! alpha (`UpdateLayeredWindow`, premultiplied BGRA): a near-black rounded rectangle at
//! [`PANEL_ALPHA`] opacity, a slightly lighter header band, a thin amber accent border, and the
//! text fully opaque on top. The text is drawn with grayscale antialiasing (`ANTIALIASED_QUALITY`,
//! never ClearType, whose colour fringes do not survive alpha), onto the opaque panel colour, so
//! its edge pixels are real blends of text and panel. It reads on bright sky, white walls and night.
//!
//! **Sizing.** The panel is sized from its lines: on every text change (and every `follow`, and a
//! DPI change) the overlay thread measures each line with `DT_CALCRECT` in the very font and flags
//! it paints with, stacks them with DPI-scaled gaps, adds the padding, and anchors the panel in the
//! target's top-right corner, [`MARGIN`] px in. A line is never clipped: the width is capped at
//! [`MAX_WIDTH_PERCENT`] of the target's client width and longer lines wrap; when the wrapped panel
//! would be taller than the client, the cap widens and then the type shrinks until it fits. The
//! scale is the window's DPI, or the client height relative to 1080 px when that is larger (a 4K
//! game at 100 % scaling still gets readable type).
//!
//! **A stable width.** The panel's width does not follow each line's text (its left edge jumped
//! with every status change): the text width is at most [`MAX_TEXT_LOGICAL`] logical px (longer
//! lines wrap), and never shrinks during the overlay's life. [`Overlay::reserve`] sizes it once,
//! up front, to the widest lines the run will show; a wider line later (a warning) widens it once
//! more, up to the cap.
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

use bench_core::status::{Line, Style};
use windows::core::w;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    ClientToScreen, CreateCompatibleDC, CreateDIBSection, CreateFontW, DeleteDC, DeleteObject, DrawTextW, GdiFlush, GetDC,
    ReleaseDC, SelectObject, SetBkMode, SetTextColor, ValidateRect, AC_SRC_ALPHA, AC_SRC_OVER, ANTIALIASED_QUALITY, BITMAPINFO, BITMAPINFOHEADER, BI_RGB,
    BLENDFUNCTION, DIB_RGB_COLORS, DT_CALCRECT, DT_LEFT, DT_NOPREFIX, DT_TOP, DT_WORDBREAK, HDC, HFONT, HGDIOBJ, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{GetDpiForWindow, SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};
use windows::Win32::UI::WindowsAndMessaging::*;

/// Gap between the overlay and the game's client edges, px.
pub const MARGIN: i32 = 12;

/// The panel's opacity (0-255): about 86 %. Text pixels are fully opaque.
pub const PANEL_ALPHA: u8 = 220;

/// Panel colours (0x00RRGGBB): body, header band, accent border.
pub const PANEL_RGB: u32 = 0x0010_1318;
pub const HEADER_RGB: u32 = 0x0024_2a35;
pub const ACCENT_RGB: u32 = 0x00f5_b52e;

/// The overlay box in client coordinates: (x, y, w, h), top-right with [`MARGIN`], clamped to the
/// client area (a client smaller than the box gets the whole client).
pub fn top_right(client_w: i32, client_h: i32, width: i32, height: i32) -> (i32, i32, i32, i32) {
    let w = if width > 0 { width.min(client_w) } else { client_w };
    let h = if height > 0 { height.min(client_h) } else { client_h };
    let x = (client_w - w - MARGIN).max(0);
    let y = MARGIN.min((client_h - h).max(0));
    (x, y, w, h)
}

/// The widest the overlay may grow, as a percentage of the target's client width (before the
/// fit-to-height fallback widens it).
pub const MAX_WIDTH_PERCENT: i32 = 45;

/// The widest the panel's text may be, in logical px (96 DPI): longer lines wrap.
pub const MAX_TEXT_LOGICAL: i32 = 340;

fn scaled(px: i32, dpi: u32) -> i32 {
    (px * dpi as i32 + 48) / 96
}

/// The scale (as a DPI) for a window DPI and the target's client height: the DPI, or the client
/// height relative to 1080 px at 96 when larger.
pub fn effective_dpi(dpi: u32, client_h: i32) -> u32 {
    dpi.max((client_h.max(0) as u32 * 96) / 1080).max(24)
}

/// Font height (px) of a line style at a DPI (at 96: header 12, total time left 15, others 11).
pub fn font_px(style: Style, dpi: u32) -> i32 {
    scaled(match style {
        Style::Header => 12,
        Style::Big => 15,
        Style::Normal | Style::Warn => 11,
    }, dpi)
}

fn weight(style: Style) -> i32 {
    match style {
        Style::Header | Style::Big => 800,
        Style::Warn => 700,
        Style::Normal => 500,
    }
}

/// Text colour (0x00RRGGBB) of a line style.
pub fn text_rgb(style: Style) -> u32 {
    match style {
        Style::Header => 0x00ff_ffff,
        Style::Big => 0x00ff_d160,
        Style::Normal => 0x00e6_e9ee,
        Style::Warn => 0x00ff_8f6b,
    }
}

/// Padding (px) around the text at a DPI: 8 px at 96.
pub fn pad_px(dpi: u32) -> i32 {
    scaled(8, dpi)
}

/// Vertical gap between lines (px): 2 at 96; 9 below the header band.
pub fn gap_px(dpi: u32) -> i32 {
    scaled(2, dpi)
}

/// Accent border width (px): 1 at 96.
pub fn border_px(dpi: u32) -> i32 {
    scaled(1, dpi).max(1)
}

/// Corner radius (px): 5 at 96.
pub fn radius_px(dpi: u32) -> i32 {
    scaled(5, dpi)
}

const DRAW_FLAGS: windows::Win32::Graphics::Gdi::DRAW_TEXT_FORMAT = windows::Win32::Graphics::Gdi::DRAW_TEXT_FORMAT(DT_LEFT.0 | DT_TOP.0 | DT_WORDBREAK.0 | DT_NOPREFIX.0);

/// The widest text box (px) the overlay allows in a client `client_w` wide at `percent` of it,
/// minus the padding (never narrower than a line's height).
pub fn max_text_width(client_w: i32, dpi: u32) -> i32 {
    text_width_at(client_w, dpi, MAX_WIDTH_PERCENT)
}

fn text_width_at(client_w: i32, dpi: u32, percent: i32) -> i32 {
    (client_w * percent / 100 - 2 * pad_px(dpi)).min(scaled(MAX_TEXT_LOGICAL, dpi)).max(font_px(Style::Big, dpi))
}

/// Logical px (96 DPI) of `px` at `dpi`, rounded up.
fn logical(px: i32, dpi: u32) -> i32 {
    (px * 96 + dpi as i32 - 1) / dpi.max(1) as i32
}

pub const EX_STYLE: WINDOW_EX_STYLE =
    WINDOW_EX_STYLE(WS_EX_LAYERED.0 | WS_EX_TRANSPARENT.0 | WS_EX_TOPMOST.0 | WS_EX_NOACTIVATE.0 | WS_EX_TOOLWINDOW.0);

const MSG_PLACE: u32 = WM_APP + 1; // wparam: x | y << 32, lparam: w | h << 32
const MSG_SHOW: u32 = WM_APP + 2; // wparam: 1 show, 0 hide
const MSG_REDRAW: u32 = WM_APP + 3;
const MSG_LAYOUT: u32 = WM_APP + 4;
/// The once-a-second redraw of the counters (the run thread may send nothing for a while).
const TICK_TIMER: usize = 1;

/// Where the box is anchored: the target's client origin on screen and the client size.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Anchor {
    x: i32,
    y: i32,
    w: i32,
    h: i32,
}

/// A rendered panel: premultiplied BGRA pixels (`0xAARRGGBB`), row by row, top-down, and where
/// each line's text box is (x, y, w, h, panel px).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Rendered {
    pub w: i32,
    pub h: i32,
    pub px: Vec<u32>,
    pub boxes: Vec<(i32, i32, i32, i32)>,
    /// The scale used (after any shrink to fit).
    pub dpi: u32,
    /// The bottom of the header band (px).
    pub header_bottom: i32,
    /// The lines drawn.
    pub lines: Vec<Line>,
    /// The widest line's text width (px), before the panel's stable width is applied.
    pub text_w: i32,
}

impl Rendered {
    pub fn at(&self, x: i32, y: i32) -> u32 {
        self.px[(y * self.w + x) as usize]
    }

    /// Composite over an opaque background colour (0x00RRGGBB): what the screen shows (previews).
    pub fn over(&self, bg: impl Fn(i32, i32) -> u32) -> Vec<u32> {
        let mut out = Vec::with_capacity(self.px.len());
        for y in 0..self.h {
            for x in 0..self.w {
                let s = self.at(x, y);
                let a = s >> 24;
                let b = bg(x, y);
                let ch = |sh: u32| ((s >> sh) & 0xff) + (((b >> sh) & 0xff) * (255 - a) + 127) / 255;
                out.push((ch(16).min(255) << 16) | (ch(8).min(255) << 8) | ch(0).min(255));
            }
        }
        out
    }
}

#[derive(Default)]
struct Shared {
    lines: Vec<Line>,
    /// When `lines` were last set: the panel ticks on from them every second by itself
    /// (bench_core::status::tick_lines: TOTAL TIME LEFT, "so far"), until the next set.
    set_at: Option<std::time::Instant>,
    anchor: Option<Anchor>,
    /// Tests: pretend the window is at this DPI.
    dpi_override: Option<u32>,
    /// The panel's text width so far (logical px): it never shrinks.
    text_logical: i32,
    /// Lines to size the panel to at the next layout ([`Overlay::reserve`]).
    reserve: Vec<Line>,
    /// The last window rectangle the layout chose (screen px: x, y, w, h).
    laid_out: Option<(i32, i32, i32, i32)>,
    /// The last panel handed to UpdateLayeredWindow.
    last: Option<Rendered>,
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

/// Select a line style's font (Segoe UI, grayscale antialiased) into `dc`; returns what to undo
/// with [`unselect_font`]. Painting and measuring both go through here, so they cannot disagree.
unsafe fn select_font(dc: HDC, style: Style, dpi: u32) -> (HFONT, Option<HGDIOBJ>) {
    let font = CreateFontW(-font_px(style, dpi), 0, 0, 0, weight(style), 0, 0, 0, Default::default(), Default::default(), Default::default(), ANTIALIASED_QUALITY, 0, w!("Segoe UI"));
    let old = (!font.is_invalid()).then(|| SelectObject(dc, font.into()));
    (font, old)
}

unsafe fn unselect_font(dc: HDC, f: (HFONT, Option<HGDIOBJ>)) {
    if let Some(o) = f.1 {
        SelectObject(dc, o);
        let _ = DeleteObject(f.0.into());
    }
}

/// The size (w, h) a line takes when wrapped at `max_w`, measured with the paint font and flags.
/// `None` for empty text.
unsafe fn measure_in(dc: HDC, line: &Line, dpi: u32, max_w: i32) -> Option<(i32, i32)> {
    let mut wtext = draw_buffer(&line.text)?;
    let f = select_font(dc, line.style, dpi);
    let mut r = RECT { left: 0, top: 0, right: max_w.max(1), bottom: 0 };
    DrawTextW(dc, &mut wtext, &mut r, DRAW_FLAGS | DT_CALCRECT);
    unselect_font(dc, f);
    Some((r.right - r.left, r.bottom - r.top))
}

/// Measure a line at a DPI on a memory DC (tests, tools).
pub fn measure(line: &Line, dpi: u32, max_w: i32) -> Option<(i32, i32)> {
    unsafe {
        let dc = CreateCompatibleDC(None);
        if dc.is_invalid() {
            return None;
        }
        let r = measure_in(dc, line, dpi, max_w);
        let _ = DeleteDC(dc);
        r
    }
}

/// The text boxes of `lines` at `dpi`, wrapped at `max_w`: (x, y, w, h) inside the panel, the
/// panel size, and the header band's bottom. Empty lines take no room.
unsafe fn layout_boxes(dc: HDC, lines: &[Line], dpi: u32, max_w: i32, min_w: i32) -> (Vec<(usize, (i32, i32, i32, i32))>, i32, i32, i32, i32) {
    let pad = pad_px(dpi);
    let gap = gap_px(dpi);
    let mut y = pad;
    let mut boxes = vec![];
    let mut width = 0;
    let mut header_bottom = 0;
    for (i, l) in lines.iter().enumerate() {
        let Some((w, h)) = measure_in(dc, l, dpi, max_w) else { continue };
        if !boxes.is_empty() {
            y += gap;
        }
        boxes.push((i, (pad, y, w, h)));
        width = width.max(w);
        y += h;
        if l.style == Style::Header && boxes.len() == 1 {
            // the band ends half a padding below the header; the next line starts a padding below
            header_bottom = y + pad / 2;
            y += pad - gap;
        }
    }
    if boxes.is_empty() {
        return (boxes, 0, 0, 0, 0);
    }
    (boxes, width.max(min_w.min(max_w)) + 2 * pad, y + pad, header_bottom, width)
}

/// Signed distance (px) from a pixel centre to the edge of a w x h rounded rectangle of radius r
/// (negative inside).
fn rounded_dist(x: i32, y: i32, w: i32, h: i32, r: i32) -> f64 {
    let (px, py) = (x as f64 + 0.5, y as f64 + 0.5);
    let (hw, hh, r) = (w as f64 / 2.0, h as f64 / 2.0, (r as f64).min(w as f64 / 2.0).min(h as f64 / 2.0));
    let qx = (px - hw).abs() - (hw - r);
    let qy = (py - hh).abs() - (hh - r);
    let outside = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt();
    outside + qx.max(qy).min(0.0) - r
}

/// Render `lines` as the panel for a client `client_w` x `client_h` at window DPI `dpi`. Fits
/// the client: the width cap widens (45, 60, 75, 95 %) and then the type shrinks before any line
/// could be cut. `None` when there is nothing to draw (no non-empty line).
pub fn render(lines: &[Line], dpi: u32, client_w: i32, client_h: i32) -> Option<Rendered> {
    render_wide(lines, dpi, client_w, client_h, 0)
}

/// [`render`] with the text at least `text_logical` logical px wide (the panel's stable width;
/// still within the client's and [`MAX_TEXT_LOGICAL`]'s caps).
pub fn render_wide(lines: &[Line], dpi: u32, client_w: i32, client_h: i32, text_logical: i32) -> Option<Rendered> {
    unsafe {
        let dc = CreateCompatibleDC(None);
        if dc.is_invalid() {
            return None;
        }
        let r = render_in(dc, lines, effective_dpi(dpi, client_h), client_w, client_h, text_logical);
        let _ = DeleteDC(dc);
        r
    }
}

unsafe fn render_in(dc: HDC, lines: &[Line], dpi0: u32, client_w: i32, client_h: i32, text_logical: i32) -> Option<Rendered> {
    let avail_h = (client_h - 2 * MARGIN).max(1);
    let avail_w = (client_w - 2 * MARGIN).max(1);
    let mut dpi = dpi0;
    let (boxes, w, h, header_bottom, text_w) = 'fit: loop {
        let mut last = None;
        for pct in [MAX_WIDTH_PERCENT, 60, 75, 95] {
            let max_w = text_width_at(client_w, dpi, pct);
            let l = layout_boxes(dc, lines, dpi, max_w, scaled(text_logical, dpi));
            if l.1 == 0 {
                return None;
            }
            if l.2 <= avail_h && l.1 <= avail_w {
                break 'fit l;
            }
            last = Some(l);
        }
        if dpi <= dpi0 * 3 / 5 || dpi <= 30 {
            break 'fit last.unwrap();
        }
        dpi = (dpi * 9 / 10).max(24);
    };
    // a 32-bit top-down DIB
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER { biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32, biWidth: w, biHeight: -h, biPlanes: 1, biBitCount: 32, biCompression: BI_RGB.0, ..Default::default() },
        ..Default::default()
    };
    let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
    let bmp = CreateDIBSection(Some(dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0).ok()?;
    if bits.is_null() {
        let _ = DeleteObject(bmp.into());
        return None;
    }
    let old = SelectObject(dc, bmp.into());
    let n = (w * h) as usize;
    let buf = std::slice::from_raw_parts_mut(bits as *mut u32, n);
    // backgrounds: body, header band
    for (i, p) in buf.iter_mut().enumerate() {
        let y = i as i32 / w;
        *p = if y < header_bottom { HEADER_RGB } else { PANEL_RGB };
    }
    let before: Vec<u32> = buf.to_vec();
    // text
    SetBkMode(dc, TRANSPARENT);
    for (i, (x, y, bw, bh)) in &boxes {
        let l = &lines[*i];
        if let Some(mut wtext) = draw_buffer(&l.text) {
            let f = select_font(dc, l.style, dpi);
            let c = text_rgb(l.style);
            SetTextColor(dc, COLORREF(((c & 0xff) << 16) | (c & 0xff00) | ((c >> 16) & 0xff)));
            let mut r = RECT { left: *x, top: *y, right: x + bw, bottom: y + bh };
            DrawTextW(dc, &mut wtext, &mut r, DRAW_FLAGS);
            unselect_font(dc, f);
        }
    }
    let _ = GdiFlush();
    // alpha: rounded panel at PANEL_ALPHA, text opaque, accent border, outside transparent;
    // premultiplied
    let (rad, bw) = (radius_px(dpi), border_px(dpi) as f64);
    let mut px = Vec::with_capacity(n);
    for i in 0..n {
        let (x, y) = (i as i32 % w, i as i32 / w);
        let d = rounded_dist(x, y, w, h, rad);
        let cover = (0.5 - d).clamp(0.0, 1.0);
        if cover <= 0.0 {
            px.push(0);
            continue;
        }
        let text = (buf[i] & 0x00ff_ffff) != (before[i] & 0x00ff_ffff);
        let (rgb, a) = if d > -bw {
            (ACCENT_RGB, 255.0)
        } else if text {
            (buf[i] & 0x00ff_ffff, 255.0)
        } else {
            (before[i] & 0x00ff_ffff, PANEL_ALPHA as f64)
        };
        let a = (a * cover).round() as u32;
        let pm = |sh: u32| (((rgb >> sh) & 0xff) * a + 127) / 255;
        px.push((a << 24) | (pm(16) << 16) | (pm(8) << 8) | pm(0));
    }
    SelectObject(dc, old);
    let _ = DeleteObject(bmp.into());
    Some(Rendered { w, h, px, boxes: boxes.into_iter().map(|b| b.1).collect(), dpi, header_bottom, lines: lines.to_vec(), text_w })
}

/// Hand a rendered panel to the window at (x, y) screen px (UpdateLayeredWindow, per-pixel alpha).
unsafe fn present(h: HWND, r: &Rendered, x: i32, y: i32) -> bool {
    let dc = CreateCompatibleDC(None);
    if dc.is_invalid() {
        return false;
    }
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER { biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32, biWidth: r.w, biHeight: -r.h, biPlanes: 1, biBitCount: 32, biCompression: BI_RGB.0, ..Default::default() },
        ..Default::default()
    };
    let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
    let Ok(bmp) = CreateDIBSection(Some(dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) else {
        let _ = DeleteDC(dc);
        return false;
    };
    let mut ok = false;
    if !bits.is_null() {
        std::ptr::copy_nonoverlapping(r.px.as_ptr(), bits as *mut u32, r.px.len());
        let old = SelectObject(dc, bmp.into());
        let blend = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: 255, AlphaFormat: AC_SRC_ALPHA as u8 };
        let screen = GetDC(None);
        ok = UpdateLayeredWindow(h, Some(screen), Some(&POINT { x, y }), Some(&SIZE { cx: r.w, cy: r.h }), Some(dc), Some(&POINT { x: 0, y: 0 }), COLORREF(0), Some(&blend), ULW_ALPHA).is_ok();
        ReleaseDC(None, screen);
        SelectObject(dc, old);
    }
    let _ = DeleteObject(bmp.into());
    let _ = DeleteDC(dc);
    ok
}

/// Render the current lines, size the window to the panel and put it in the anchor's top-right
/// corner. Runs on the overlay thread. Done twice when the move changed the window's DPI (a
/// monitor with another scale).
unsafe fn layout(h: HWND) {
    let Some(sh) = shared_of(h) else { return };
    let (lines, anchor, reserve) = {
        let mut g = lock(&sh);
        let reserve = if g.anchor.is_some() { std::mem::take(&mut g.reserve) } else { vec![] };
        let dt = g.set_at.map(|t| t.elapsed().as_secs_f64()).unwrap_or(0.0);
        (bench_core::status::tick_lines(&g.lines, dt), g.anchor, reserve)
    };
    let Some(a) = anchor else { return };
    // the stable width: the reserved lines once, then every line drawn (never narrower)
    let grow = |r: &Rendered| {
        let mut g = lock(&sh);
        g.text_logical = g.text_logical.max(logical(r.text_w, r.dpi)).min(MAX_TEXT_LOGICAL);
    };
    if let Some(r) = (!reserve.is_empty()).then(|| render(&reserve, dpi_of(h), a.w, a.h)).flatten() {
        grow(&r);
    }
    for _ in 0..2 {
        let dpi = dpi_of(h);
        let Some(r) = render(&lines, dpi, a.w, a.h).map(|r| {
            grow(&r);
            let wide = lock(&sh).text_logical;
            render_wide(&lines, dpi, a.w, a.h, wide).unwrap_or(r)
        }) else {
            // nothing to draw: an empty, fully transparent 1x1 panel
            let empty = Rendered { w: 1, h: 1, px: vec![0], dpi, ..Default::default() };
            let (x, y, _, _) = top_right(a.w, a.h, 1, 1);
            if present(h, &empty, a.x + x, a.y + y) {
                let mut g = lock(&sh);
                g.paints += 1;
                g.laid_out = Some((a.x + x, a.y + y, 1, 1));
                g.last = Some(empty);
            }
            return;
        };
        let (x, y, w, hh) = top_right(a.w, a.h, r.w, r.h);
        let _ = SetWindowPos(h, Some(HWND_TOPMOST), a.x + x, a.y + y, w, hh, SWP_NOACTIVATE | SWP_NOOWNERZORDER);
        if present(h, &r, a.x + x, a.y + y) {
            let mut g = lock(&sh);
            g.paints += 1;
            g.laid_out = Some((a.x + x, a.y + y, w, hh));
            g.last = Some(r);
        }
        if dpi_of(h) == dpi {
            break;
        }
    }
}

unsafe fn handle(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_NCHITTEST => LRESULT(-1),    // HTTRANSPARENT: clicks pass through
        WM_MOUSEACTIVATE => LRESULT(3), // MA_NOACTIVATE
        WM_PAINT => {
            // an UpdateLayeredWindow window keeps its own bitmap: nothing to paint
            let _ = ValidateRect(Some(h), None);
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
        MSG_REDRAW | MSG_LAYOUT | WM_DPICHANGED => {
            layout(h);
            LRESULT(0)
        }
        WM_TIMER if wp.0 == TICK_TIMER => {
            // the lines as they read now: redrawn only when a counter moved
            if let Some(sh) = shared_of(h) {
                let moved = {
                    let g = lock(&sh);
                    let dt = g.set_at.map(|t| t.elapsed().as_secs_f64()).unwrap_or(0.0);
                    !g.lines.is_empty() && g.last.as_ref().is_some_and(|r| r.lines != bench_core::status::tick_lines(&g.lines, dt))
                };
                if moved {
                    layout(h);
                }
            }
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
                let _ = tx.send(Ok(h.0 as isize));
                let _ = SetTimer(Some(h), TICK_TIMER, 1000, None);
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

    /// Panels handed to the window so far (tests).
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

    /// Set the lines; the overlay thread re-renders, resizes and presents (posted). Unchanged
    /// lines cost nothing.
    pub fn set_lines(&self, lines: Vec<Line>) {
        {
            let mut g = lock(&self.shared);
            // the counters tick from the newest status on
            g.set_at = Some(std::time::Instant::now());
            if g.lines == lines && g.paints > 0 && g.last.as_ref().is_some_and(|r| r.lines == lines) {
                return;
            }
            g.lines = lines;
        }
        self.post(MSG_REDRAW, 0, 0);
    }

    /// Size the panel's (stable) width to the widest of `lines` (the run's longest status lines),
    /// at the next layout; at most [`MAX_TEXT_LOGICAL`].
    pub fn reserve(&self, lines: Vec<Line>) {
        lock(&self.shared).reserve = lines;
        self.post(MSG_LAYOUT, 0, 0);
    }

    /// The panel's stable text width so far (logical px).
    pub fn text_width_logical(&self) -> i32 {
        lock(&self.shared).text_logical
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

    /// The last panel handed to the window: its exact premultiplied pixels and line boxes.
    pub fn capture(&self) -> Option<Rendered> {
        lock(&self.shared).last.clone()
    }

    pub fn lines(&self) -> Vec<Line> {
        lock(&self.shared).lines.clone()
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
            let a = Some(Anchor { x: pt.x, y: pt.y, w: rc.right, h: rc.bottom });
            {
                let mut g = lock(&self.shared);
                if g.anchor == a && g.paints > 0 {
                    return true;
                }
                g.anchor = a;
            }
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

/// A minimal PNG (RGB, 8 bit, stored deflate blocks) of 0x00RRGGBB pixels: preview images.
pub fn png_rgb(w: u32, h: u32, px: &[u32]) -> Vec<u8> {
    fn crc32(data: &[u8]) -> u32 {
        let mut c = 0xffff_ffffu32;
        for &b in data {
            c ^= b as u32;
            for _ in 0..8 {
                c = if c & 1 != 0 { 0xedb8_8320 ^ (c >> 1) } else { c >> 1 };
            }
        }
        !c
    }
    fn chunk(out: &mut Vec<u8>, kind: &[u8], data: &[u8]) {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        let mut c = kind.to_vec();
        c.extend_from_slice(data);
        out.extend_from_slice(&c);
        out.extend_from_slice(&crc32(&c).to_be_bytes());
    }
    let mut raw = Vec::with_capacity((w * 3 + 1) as usize * h as usize);
    for y in 0..h {
        raw.push(0);
        for x in 0..w {
            let p = px[(y * w + x) as usize];
            raw.extend_from_slice(&[(p >> 16) as u8, (p >> 8) as u8, p as u8]);
        }
    }
    let mut z = vec![0x78, 0x01];
    let blocks: Vec<&[u8]> = raw.chunks(65535).collect();
    for (i, b) in blocks.iter().enumerate() {
        z.push((i + 1 == blocks.len()) as u8);
        z.extend_from_slice(&(b.len() as u16).to_le_bytes());
        z.extend_from_slice(&(!(b.len() as u16)).to_le_bytes());
        z.extend_from_slice(b);
    }
    let (mut a, mut bsum) = (1u32, 0u32);
    for &x in &raw {
        a = (a + x as u32) % 65521;
        bsum = (bsum + a) % 65521;
    }
    z.extend_from_slice(&((bsum << 16) | a).to_be_bytes());
    let mut out = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
    let mut ihdr = vec![];
    ihdr.extend_from_slice(&w.to_be_bytes());
    ihdr.extend_from_slice(&h.to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
    chunk(&mut out, b"IHDR", &ihdr);
    chunk(&mut out, b"IDAT", &z);
    chunk(&mut out, b"IEND", &[]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_text_is_never_handed_to_drawtext() {
        assert!(draw_buffer("").is_none());
        assert_eq!(draw_buffer("ab").unwrap(), vec![b'a' as u16, b'b' as u16]);
        assert!(render(&[Line::new(Style::Header, "")], 96, 1920, 1080).is_none());
        assert!(render(&[], 96, 1920, 1080).is_none());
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
    fn scale_follows_dpi_and_big_clients() {
        assert_eq!(effective_dpi(96, 1080), 96);
        assert_eq!(effective_dpi(96, 2160), 192);
        assert_eq!(effective_dpi(144, 1080), 144);
        assert!(font_px(Style::Big, 96) > font_px(Style::Normal, 96));
        assert!(font_px(Style::Header, 96) > font_px(Style::Normal, 96));
    }

    #[test]
    fn the_panel_width_is_stable_and_capped() {
        let short = vec![Line::new(Style::Header, "GTAVI-Bench  MEASURING"), Line::new(Style::Normal, "Now: 60 fps")];
        let long = vec![Line::new(Style::Header, "GTAVI-Bench  MEASURING"),
                        Line::new(Style::Normal, "Shot 12 of 16: Kitchen, slow dolly toward the fridge, from the hall doorway")];
        let (rs, rl) = (render(&short, 128, 2560, 1440).unwrap(), render(&long, 128, 2560, 1440).unwrap());
        assert!(rl.w > rs.w + 100, "the text alone would move the left edge: {} vs {}", rl.w, rs.w);
        // at the long lines' width, the short lines' panel is exactly as wide
        let wide = logical(rl.text_w, rl.dpi);
        assert_eq!(render_wide(&short, 128, 2560, 1440, wide).unwrap().w, render_wide(&long, 128, 2560, 1440, wide).unwrap().w);
        // never wider than the cap, whatever the text
        let huge = vec![Line::new(Style::Normal, "word ".repeat(200))];
        let rh = render_wide(&huge, 128, 2560, 1440, 5000).unwrap();
        assert!(rh.w <= scaled(MAX_TEXT_LOGICAL, rh.dpi) + 2 * pad_px(rh.dpi), "{}", rh.w);
        assert!(rh.text_w <= scaled(MAX_TEXT_LOGICAL, rh.dpi));
    }

    /// Defect 22: the final DONE panel is as wide as the run's panel (it was 831 px against 767 px
    /// because the DONE text was not part of the sizing lines).
    #[test]
    fn the_done_panel_keeps_the_runs_width() {
        use bench_core::status as st;
        let names: Vec<String> = (1..=16).map(|i| format!("Shot {i}")).collect();
        let sizing = st::sizing_lines(&names);
        let wide = logical(render(&sizing, 128, 2560, 1440).unwrap().text_w, 128).min(MAX_TEXT_LOGICAL);
        let measuring = st::overlay_lines(&st::Status { stage: st::Stage::Measuring, total_left_s: Some(100.0), ..Default::default() });
        let done = st::overlay_lines(&st::Status { stage: st::Stage::Done, result: Some("all 16 shots recorded. The game will close now.".into()), ..Default::default() });
        let (m, d) = (render_wide(&measuring, 128, 2560, 1440, wide).unwrap(), render_wide(&done, 128, 2560, 1440, wide).unwrap());
        assert_eq!(m.w, d.w, "the DONE panel changed the width");
        // the DONE text is part of the sizing lines, and the sizing is at least as wide as the DONE
        // panel would be on its own (after the integration, a measuring line can be as wide as the
        // DONE text, so "without DONE it is narrower" no longer holds; what matters is the width)
        assert!(sizing.iter().any(|l| l.text.starts_with("DONE:")), "no DONE line in the sizing");
        let done_alone = logical(render(&done, 128, 2560, 1440).unwrap().text_w, 128).min(MAX_TEXT_LOGICAL);
        assert!(wide >= done_alone, "{wide} vs {done_alone}");
    }

    /// The owner, 2026-12-04: the wait's reason after the time ("TOTAL TIME LEFT: 3:08 - Awaiting
    /// settlement..."). Every reason fits the panel without clipping (two rows at most where it is
    /// long); the settle's stays on the time's row.
    #[test]
    fn the_wait_reason_fits_beside_the_time() {
        use bench_core::countdown::WaitKind;
        use bench_core::status as st;
        let one = render_wide(&[Line::new(Style::Big, "TOTAL TIME LEFT: about 59:59")], 128, 2560, 1440, MAX_TEXT_LOGICAL).unwrap();
        let row = one.boxes[0].3;
        for k in WaitKind::ALL {
            let big: Vec<Line> = st::overlay_lines(&st::Status { stage: st::Stage::Measuring, total_left_s: Some(3599.0), total_estimated: true, wait: Some(k),
                ..Default::default() }).into_iter().filter(|l| l.style == Style::Big).collect();
            assert_eq!(big.len(), 1, "{k:?}");
            let r = render_wide(&big, 128, 2560, 1440, MAX_TEXT_LOGICAL).unwrap();
            let (_, _, w, h) = r.boxes[0];
            eprintln!("{k:?}: {:?} is {w} x {h} px at {} dpi (one row: {row} px)", big[0].text, r.dpi);
            assert!(w <= scaled(MAX_TEXT_LOGICAL, r.dpi), "{k:?}: {w} px");
            assert!(h <= 2 * row + 2, "{k:?} takes more than two rows: {h} px, a row is {row} px");
            if k == WaitKind::Settle {
                assert_eq!(h, row, "\"Settling\u{2026}\" stays on the time's row");
            }
        }
    }

    #[test]
    fn rounded_corners() {
        assert!(rounded_dist(0, 0, 100, 40, 8) > 0.0, "the very corner is outside");
        assert!(rounded_dist(50, 20, 100, 40, 8) < -10.0);
        assert!(rounded_dist(0, 20, 100, 40, 8) < 0.0, "the left edge's middle is inside");
    }

    #[test]
    fn png_header() {
        let p = png_rgb(2, 1, &[0x00ff0000, 0x0000ff00]);
        assert_eq!(&p[..8], &[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]);
        assert_eq!(&p[12..16], b"IHDR");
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
        o.set_lines(vec![Line::new(Style::Header, "GTAVI-Bench  LOADING")]);
        assert_eq!(o.lines()[0].text, "GTAVI-Bench  LOADING");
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
        o.set_lines(vec![]);
        assert!(t0.elapsed() < std::time::Duration::from_millis(500));
        o.close();
    }
}

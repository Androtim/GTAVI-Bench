// SPDX-License-Identifier: GPL-3.0-or-later
//! The overlay for real: a visible fake game window with the overlay panel shown over it, with
//! empty and non-empty lines (the 9ccefa4 crash was the first paint of an empty text). Everything
//! runs on a private desktop that is never switched to, so nothing appears on the user's screen:
//! the fake game is started on it (`lpDesktop`), and the test thread (and so the overlay's own
//! thread, which follows its creator's desktop) is moved onto it before any window exists.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use bench_win::desktop::{self, TestDesktop};
use bench_core::status::{self as st, Line, Style};
use bench_win::overlay::{self, Overlay, Rendered};
use bench_win::winproc::{close_gracefully, game_window, hwnd_of, launch, LaunchSpec};
use windows::Win32::Foundation::{HWND, POINT, RECT};
use windows::Win32::System::StationsAndDesktops::GetThreadDesktop;
use windows::Win32::Graphics::Gdi::ClientToScreen;
use windows::Win32::UI::WindowsAndMessaging::{GetClientRect, GetWindowRect, GetWindowThreadProcessId, IsWindowVisible};

fn wait_for(what: &str, secs: u64, mut f: impl FnMut() -> bool) {
    let t0 = Instant::now();
    while !f() {
        assert!(t0.elapsed() < Duration::from_secs(secs), "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Run `f` with a visible fake game on a private desktop (the calling thread and so the overlay's
/// thread are on it): `f(game window, game client origin on screen, game client size)`.
fn on_private_desktop(tag: &str, f: impl FnOnce(HWND, POINT, RECT) + Send + 'static) {
    let d = TestDesktop::create(tag).expect("private desktop");
    let dir = std::env::temp_dir().join(format!("bench-win-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let (handle, name, startup) = (d.handle, d.name.clone(), d.startup_name());
    let res = std::thread::spawn(move || {
        // this thread, before any window: onto the private desktop
        assert!(desktop::attach_thread(handle), "SetThreadDesktop");
        assert!(desktop::on_test_desktop(), "the test thread is on the private desktop");
        assert_eq!(desktop::current_name().as_deref(), Some(name.as_str()));
        let spec = LaunchSpec {
            exe: PathBuf::from(env!("CARGO_BIN_EXE_fake_game")),
            args: vec!["--visible".into(), "--exit-after".into(), "60".into(), "--ready-file".into(), dir.join("ready.txt").to_string_lossy().into_owned()],
            cwd: Some(dir.clone()),
            stdout_path: Some(dir.join("stdout.txt")),
            desktop: Some(startup),
            ..Default::default()
        };
        let p = launch(&spec).expect("fake game");
        let mut win = None;
        wait_for("the fake game's visible window", 20, || {
            win = game_window(p.pid, true);
            win.is_some()
        });
        let win = win.unwrap();
        assert!(win.visible && win.client[0] > 0, "{win:?}");
        let game = hwnd_of(&win);
        let mut gc = POINT { x: 0, y: 0 };
        let mut client = RECT::default();
        unsafe {
            let _ = ClientToScreen(game, &mut gc);
            GetClientRect(game, &mut client).unwrap();
        }
        f(game, gc, client);
        let c = close_gracefully(&p, Duration::from_secs(10));
        assert!(c.graceful, "{c:?}");
        let _ = std::fs::remove_dir_all(&dir);
    })
    .join();
    drop(d);
    if let Err(e) = res {
        std::panic::resume_unwind(e);
    }
}

fn rect_of(h: HWND) -> RECT {
    let mut rc = RECT::default();
    unsafe { GetWindowRect(h, &mut rc).unwrap() };
    rc
}

/// The typical states the owner sees: title screen, waiting for the world, measuring shot 3 of an
/// 18-shot path, scouting, a streaming gate (TOTAL TIME LEFT with its reason), done.
fn states() -> Vec<(&'static str, Vec<Line>)> {
    let shot = st::Segment { shot: Some((3, 18)), shot_name: "Kitchen, slow pan".into(), measured: true, role: "measure".into(), id: "kitchen-pan".into(),
        left_s: 8.4, len_s: 12.0, moving: true, ..Default::default() };
    vec![
        ("title", st::overlay_lines(&st::Status { stage: st::Stage::Title, title_presses: 1, title_max_presses: 3, total_left_s: Some(372.0), total_estimated: true,
            wait_so_far_s: Some(14.0), wait_limit_s: Some(120.0), ..Default::default() })),
        ("waiting-for-world", st::overlay_lines(&st::Status { stage: st::Stage::WaitingWorld, wait_so_far_s: Some(72.0), wait_limit_s: Some(600.0),
            total_left_s: Some(290.0), total_estimated: true, frame_ms: Some(31.0), ..Default::default() })),
        ("measuring-shot-3", st::overlay_lines(&st::Status { stage: st::Stage::Measuring, total_left_s: Some(203.0), segment: Some(shot), frame_ms: Some(43.0),
            camera: Some("moving (path)".into()), time_of_day: Some("12:00 held".into()), warnings: vec!["shaders not warm, results flagged".into()], ..Default::default() })),
        ("scouting", st::overlay_lines(&st::Status { stage: st::Stage::Scouting, total_left_s: Some(100.0),
            scout: Some(st::Scout { n: 12, of: 36, what: st::scout_what("scout-d15-az090-back"), left_s: 100.0 }), frame_ms: Some(25.0),
            camera: Some("pinned".into()), time_of_day: Some("12:00 held".into()), ..Default::default() })),
        // a streaming gate holds the timeline: the total counts on, with its reason after it
        ("stream-gate", st::overlay_lines(&st::Status { stage: st::Stage::Measuring, total_left_s: Some(260.0), total_estimated: true,
            wait: Some(bench_core::countdown::WaitKind::Stream), wait_so_far_s: Some(12.0), wait_limit_s: Some(60.0),
            segment: Some(st::Segment { shot: None, measured: false, role: "settle".into(), id: "house-yard-wide-settle".into(), left_s: 11.0, len_s: 11.0,
                next_shot: Some((4, 18)), next_name: "House yard, wide".into(), next_in_s: 11.0, ..Default::default() }), ..Default::default() })),
        ("done", st::overlay_lines(&st::Status { stage: st::Stage::Done, result: Some("all 18 shots recorded. The game will close now.".into()), ..Default::default() })),
    ]
}

fn unpremultiply(p: u32) -> (u32, u32, u32, u32) {
    let a = p >> 24;
    if a == 0 {
        return (0, 0, 0, 0);
    }
    let c = |sh: u32| (((p >> sh) & 0xff) * 255 / a).min(255);
    (a, c(16), c(8), c(0))
}

fn luma(r: u32, g: u32, b: u32) -> u32 {
    (r * 3 + g * 6 + b) / 10
}

/// The panel's pixels: rounded transparent corners, an opaque accent border, every line's box
/// inside the padding with ink in it, nothing outside, and dark, mostly opaque panel behind the text.
fn check_panel(r: &Rendered, lines: &[Line], ctx: &str) {
    let pad = overlay::pad_px(r.dpi);
    let bw = overlay::border_px(r.dpi);
    assert_eq!(r.px.len(), (r.w * r.h) as usize, "{ctx}");
    assert_eq!(r.at(0, 0) >> 24, 0, "{ctx}: the corner is rounded off (transparent)");
    assert_eq!(r.at(r.w / 2, 0) >> 24, 255, "{ctx}: the accent border is opaque");
    let (_, br, bg, bb) = unpremultiply(r.at(r.w / 2, 0));
    assert_eq!((br << 16) | (bg << 8) | bb, overlay::ACCENT_RGB, "{ctx}: accent colour on the top edge");
    let n = lines.iter().filter(|l| !l.text.is_empty()).count();
    assert_eq!(r.boxes.len(), n, "{ctx}: one box per line");
    let ink = |x: i32, y: i32| {
        let (a, rr, gg, bb) = unpremultiply(r.at(x, y));
        a == 255 && luma(rr, gg, bb) > 110
    };
    for (i, &(x, y, w, h)) in r.boxes.iter().enumerate() {
        assert!(x >= pad && y >= pad && x + w <= r.w - pad && y + h <= r.h - pad, "{ctx}: line {i} box {:?} inside the padding of {}x{}", (x, y, w, h), r.w, r.h);
        let rows_with_ink = (y..y + h).filter(|&yy| (x..x + w).any(|xx| ink(xx, yy))).count() as i32;
        assert!(rows_with_ink >= h / 3, "{ctx}: line {i} ({:?}) has ink in only {rows_with_ink} of {h} rows", lines.get(i).map(|l| &l.text));
        // the panel right behind the text: dark and opaque enough
        let mut behind = 0;
        for yy in y..y + h {
            for xx in x..x + w {
                if !ink(xx, yy) {
                    let (a, rr, gg, bb) = unpremultiply(r.at(xx, yy));
                    if a < 255 {
                        assert!(a >= 200, "{ctx}: panel behind line {i} at ({xx},{yy}) is only {a}/255 opaque");
                        assert!(luma(rr, gg, bb) <= 60, "{ctx}: panel behind line {i} at ({xx},{yy}) is not dark: {rr},{gg},{bb}");
                        behind += 1;
                    }
                }
            }
        }
        assert!(behind > 0, "{ctx}: line {i} has panel pixels behind it");
    }
    // no ink in the padding (inside the border)
    for y in (bw + 1..pad - 1).chain(r.h - pad + 1..r.h - bw - 1) {
        for x in pad..r.w - pad {
            assert!(!ink(x, y), "{ctx}: ink in the padding at ({x},{y})");
        }
    }
    // the header and the total time left are bigger than the details
    let hb = r.boxes[0].3;
    if let Some(d) = lines.iter().position(|l| l.style == Style::Normal) {
        if lines[..d].iter().all(|l| !l.text.is_empty()) {
            assert!(hb > r.boxes[d].3 || r.boxes[d].3 > hb * 3 / 2, "{ctx}: header taller than a one-line detail");
        }
    }
}

#[test]
fn visible_overlay_over_a_visible_fake_game_on_a_private_desktop() {
    on_private_desktop("overlay", |game, gc, client| {
        let o = Overlay::start().expect("overlay");
        let oh = o.hwnd();
        // the overlay's thread is on the private desktop too
        let tid = unsafe { GetWindowThreadProcessId(oh, None) };
        let odesk = unsafe { GetThreadDesktop(tid) }.expect("overlay desktop");
        assert_eq!(desktop::name_of(odesk.0 as isize), desktop::current_name(), "overlay is on the private desktop");

        // the crash case: shown and presented while its text is still empty
        o.set_lines(vec![]);
        assert!(o.follow(game));
        o.show(true);
        wait_for("the overlay to show", 10, || unsafe { IsWindowVisible(oh).as_bool() });
        wait_for("a first present (empty text)", 10, || o.paints() >= 1);
        let first = o.paints();
        let lines = states()[2].1.clone();
        o.set_lines(lines.clone());
        wait_for("a present with text", 10, || o.paints() > first && o.capture().map(|r| r.lines == lines).unwrap_or(false));
        let with_text = rect_of(oh);
        let r = o.capture().expect("capture");
        check_panel(&r, &lines, "live window");
        o.set_lines(vec![Line::new(Style::Header, "GTAVI-Bench  LOADING")]);
        let second = o.paints();
        wait_for("a present with one line", 10, || o.paints() > second);
        // in the top-right corner of the game's client area, MARGIN px in
        let m = overlay::MARGIN;
        let rc = rect_of(oh);
        assert_eq!(rc.right, gc.x + client.right - m, "the right edge is MARGIN px in from the client's right edge");
        assert_eq!(rc.top, gc.y + m);
        assert_eq!(with_text.right, rc.right, "the right edge stays put as the text changes");
        assert!(with_text.bottom - with_text.top > rc.bottom - rc.top, "seven lines are taller than one");
        assert!(o.failure().is_none(), "{:?}", o.failure());
        assert_eq!(overlay::caught_panics(), 0);
        o.show(false);
        wait_for("the overlay to hide", 10, || unsafe { !IsWindowVisible(oh).as_bool() });
        o.close();
    });
}

/// The owner's defects: "text is clearly cut off", and no backdrop. For the four typical states
/// and three DPIs over the fake game's small 640x360 client: the window is exactly the panel, fits
/// the client, sits top-right, and every line is inside it with dark opaque panel behind it.
#[test]
fn the_overlay_always_fits_its_text() {
    on_private_desktop("overlay-size", |game, gc, client| {
        let o = Overlay::start().expect("overlay");
        let oh = o.hwnd();
        assert!(o.follow(game));
        o.show(true);
        wait_for("the overlay to show", 10, || unsafe { IsWindowVisible(oh).as_bool() });
        let m = overlay::MARGIN;
        for dpi in [96u32, 144, 192] {
            o.set_dpi_override(Some(dpi));
            assert_eq!(o.dpi(), dpi);
            for (name, lines) in states() {
                let before = o.paints();
                o.set_lines(lines.clone());
                wait_for("a present of these lines", 10, || o.paints() > before && o.capture().map(|r| r.lines == lines).unwrap_or(false));
                wait_for("the window to take the panel's size", 10, || {
                    let rc = rect_of(oh);
                    let r = o.capture().unwrap();
                    r.lines == lines && (rc.right - rc.left, rc.bottom - rc.top) == (r.w, r.h) && o.laid_out() == Some((rc.left, rc.top, r.w, r.h))
                });
                let r = o.capture().unwrap();
                let rc = rect_of(oh);
                let ctx = format!("dpi {dpi}, {name}, panel {}x{} at scale {}", r.w, r.h, r.dpi);
                assert!(r.w <= client.right - 2 * m && r.h <= client.bottom - 2 * m, "{ctx}: fits the client");
                assert_eq!(rc.right, gc.x + client.right - m, "{ctx}: right edge");
                assert_eq!(rc.top, gc.y + m, "{ctx}: top edge");
                check_panel(&r, &lines, &ctx);
            }
        }
        assert!(o.failure().is_none(), "{:?}", o.failure());
        assert_eq!(overlay::caught_panics(), 0);
        o.close();
    });
}

/// At 1080p, 1440p and 4K client sizes (100 % scaling) every state fits and the type grows with
/// the client; rendered on a private desktop.
#[test]
fn the_panel_scales_with_big_clients() {
    let d = TestDesktop::create("overlay-scale").expect("private desktop");
    let handle = d.handle;
    let res = std::thread::spawn(move || {
        assert!(desktop::attach_thread(handle));
        let mut heights = vec![];
        for (cw, ch) in [(1920, 1080), (2560, 1440), (3840, 2160)] {
            for (name, lines) in states() {
                let r = overlay::render(&lines, 96, cw, ch).expect("render");
                check_panel(&r, &lines, &format!("{cw}x{ch} {name}"));
                assert!(r.w <= cw * overlay::MAX_WIDTH_PERCENT / 100, "{cw}x{ch} {name}: within the width cap ({})", r.w);
                if name == "measuring-shot-3" {
                    heights.push(r.boxes[1].3);
                }
            }
        }
        assert!(heights[0] < heights[1] && heights[1] < heights[2], "TOTAL TIME LEFT grows with the client: {heights:?}");
    })
    .join();
    drop(d);
    if let Err(e) = res {
        std::panic::resume_unwind(e);
    }
}

/// Preview images for the owner (set GTAVI_BENCH_OVERLAY_PNG_DIR): the four states at 1080p,
/// over a bright and a dark background, rendered on a private desktop.
#[test]
fn preview_pngs() {
    let Some(dir) = std::env::var_os("GTAVI_BENCH_OVERLAY_PNG_DIR").map(PathBuf::from) else { return };
    std::fs::create_dir_all(&dir).unwrap();
    let d = TestDesktop::create("overlay-png").expect("private desktop");
    let handle = d.handle;
    let res = std::thread::spawn(move || {
        assert!(desktop::attach_thread(handle));
        // GTAVI_BENCH_OVERLAY_PNG_DPI (default 96), _CLIENT (default 1920x1080), _TAG (file name suffix)
        let dpi: u32 = std::env::var("GTAVI_BENCH_OVERLAY_PNG_DPI").ok().and_then(|v| v.parse().ok()).unwrap_or(96);
        let (cw, ch): (i32, i32) = std::env::var("GTAVI_BENCH_OVERLAY_PNG_CLIENT").ok()
            .and_then(|v| v.split_once('x').and_then(|(a, b)| Some((a.parse().ok()?, b.parse().ok()?)))).unwrap_or((1920, 1080));
        let tag = std::env::var("GTAVI_BENCH_OVERLAY_PNG_TAG").unwrap_or_default();
        for (name, lines) in states() {
            let r = overlay::render(&lines, dpi, cw, ch).expect("render");
            let margin = 40;
            let (w, h) = (r.w + 2 * margin, r.h + 2 * margin);
            for (bg_name, bg) in [("bright", Box::new(|x: i32, y: i32| {
                // a pale sky with a white wall in the lower half
                if y > (r.h + 2 * margin) / 2 { 0x00f4_f4f2 } else { let t = (y * 40 / (r.h + 2 * margin)) as u32; ((0xc8 + t) << 16) | ((0xe0 + t / 2) << 8) | 0xf8u32.min(0xff) }
                    .wrapping_add(((x / 64) % 2) as u32 * 0x0004_0404)
            }) as Box<dyn Fn(i32, i32) -> u32>), ("dark", Box::new(|x: i32, y: i32| 0x0008_0a12u32.wrapping_add((((x + y) / 48) % 2) as u32 * 0x0006_0606)))] {
                let panel = r.over(|x, y| bg(x + margin, y + margin));
                let mut img = Vec::with_capacity((w * h) as usize);
                for y in 0..h {
                    for x in 0..w {
                        let (px, py) = (x - margin, y - margin);
                        img.push(if px >= 0 && py >= 0 && px < r.w && py < r.h { panel[(py * r.w + px) as usize] } else { bg(x, y) });
                    }
                }
                std::fs::write(dir.join(format!("overlay-{name}-{bg_name}{tag}.png")), overlay::png_rgb(w as u32, h as u32, &img)).unwrap();
            }
            std::fs::write(dir.join(format!("overlay-{name}{tag}.txt")), st::plain(&lines)).unwrap();
        }
    })
    .join();
    drop(d);
    if let Err(e) = res {
        std::panic::resume_unwind(e);
    }
}

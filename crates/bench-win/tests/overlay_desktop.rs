// SPDX-License-Identifier: GPL-3.0-or-later
//! The overlay for real: a visible fake game window with the overlay shown over it, painted with
//! empty and non-empty text (the 9ccefa4 crash was the first paint of an empty text). Everything
//! runs on a private desktop that is never switched to, so nothing appears on the user's screen:
//! the fake game is started on it (`lpDesktop`), and the test thread (and so the overlay's own
//! thread, which follows its creator's desktop) is moved onto it before any window exists.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use bench_win::desktop::{self, TestDesktop};
use bench_win::overlay::{self, Overlay, OverlayText};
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

#[test]
fn visible_overlay_over_a_visible_fake_game_on_a_private_desktop() {
    on_private_desktop("overlay", |game, gc, client| {
        let o = Overlay::start().expect("overlay");
        let oh = o.hwnd();
        // the overlay's thread is on the private desktop too
        let tid = unsafe { GetWindowThreadProcessId(oh, None) };
        let odesk = unsafe { GetThreadDesktop(tid) }.expect("overlay desktop");
        assert_eq!(desktop::name_of(odesk.0 as isize), desktop::current_name(), "overlay is on the private desktop");

        // the crash case: shown and painted while its text is still empty
        o.set_text(OverlayText::default());
        assert!(o.follow(game));
        o.show(true);
        wait_for("the overlay to show", 10, || unsafe { IsWindowVisible(oh).as_bool() });
        wait_for("a first paint (empty text)", 10, || o.paints() >= 1);
        let first = o.paints();
        o.set_text(OverlayText { phase: "GTAVI-Bench: Measuring".into(), shot: Some((1, 4)), countdown_s: Some(12.0) });
        wait_for("a paint with text", 10, || o.paints() > first);
        let with_text = rect_of(oh);
        o.set_text(OverlayText::default());
        let second = o.paints();
        wait_for("a paint back to empty", 10, || o.paints() > second);
        // in the top-right corner of the game's client area, MARGIN px in
        let m = overlay::MARGIN;
        let rc = rect_of(oh);
        assert_eq!(rc.right, gc.x + client.right - m, "the right edge is MARGIN px in from the client's right edge");
        assert_eq!(rc.top, gc.y + m);
        assert_eq!(with_text.right, rc.right, "the right edge stays put as the text changes");
        assert!(with_text.bottom - with_text.top > rc.bottom - rc.top, "three lines are taller than none");
        assert!(o.failure().is_none(), "{:?}", o.failure());
        assert_eq!(overlay::caught_panics(), 0);
        o.show(false);
        wait_for("the overlay to hide", 10, || unsafe { !IsWindowVisible(oh).as_bool() });
        o.close();
    });
}

/// The owner's defect: "text is clearly cut off", the second line missing from a fixed 64 px box.
/// For 1, 2 and 3 lines, a line far longer than the cap, and three DPIs: the window contains the
/// DT_CALCRECT rect of every line plus the padding, stays top-right, stays within the width cap,
/// and the last line's pixels are really inside the window.
#[test]
fn the_overlay_always_fits_its_text() {
    on_private_desktop("overlay-size", |game, gc, client| {
        let o = Overlay::start().expect("overlay");
        let oh = o.hwnd();
        assert!(o.follow(game));
        o.show(true);
        wait_for("the overlay to show", 10, || unsafe { IsWindowVisible(oh).as_bool() });
        // far wider than the cap at every DPI, yet short enough to fit the fake game's 640x360 client when wrapped
        let long = "GTAVI-Bench: waiting for the title screen to settle".to_string();
        let cases: Vec<OverlayText> = vec![
            OverlayText { phase: "GTAVI-Bench: Measuring".into(), ..Default::default() },
            OverlayText { phase: "GTAVI-Bench: Measuring".into(), shot: Some((1, 4)), countdown_s: None },
            OverlayText { phase: "GTAVI-Bench: Measuring".into(), shot: Some((1, 4)), countdown_s: Some(12.0) },
            OverlayText { phase: long, ..Default::default() },
        ];
        let m = overlay::MARGIN;
        for dpi in [96u32, 144, 192] {
            o.set_dpi_override(Some(dpi));
            assert_eq!(o.dpi(), dpi);
            let pad = overlay::pad_px(dpi);
            let max_w = overlay::max_text_width(client.right, dpi);
            let mut heights = vec![];
            for t in &cases {
                o.set_text(t.clone());
                let text = t.render();
                let lines: Vec<&str> = text.split('\n').collect();
                // every line measured on its own, with the overlay's font and flags
                let sizes: Vec<(i32, i32)> = lines.iter().map(|l| overlay::measure(l, dpi, max_w).expect("measure")).collect();
                let need_w = sizes.iter().map(|s| s.0).max().unwrap() + 2 * pad;
                let need_h: i32 = sizes.iter().map(|s| s.1).sum::<i32>() + 2 * pad;
                wait_for("the window to take the text's size", 10, || {
                    let rc = rect_of(oh);
                    rc.right - rc.left >= need_w && rc.bottom - rc.top >= need_h && o.laid_out() == Some((rc.left, rc.top, rc.right - rc.left, rc.bottom - rc.top))
                });
                let rc = rect_of(oh);
                let (w, h) = (rc.right - rc.left, rc.bottom - rc.top);
                let ctx = format!("dpi {dpi}, {} line(s), window {w}x{h}, need {need_w}x{need_h}", lines.len());
                assert!(w >= need_w && h >= need_h, "{ctx}");
                // not wastefully big either: the whole text measured as one block, plus the padding
                let (bw, bh) = overlay::measure(&text, dpi, max_w).unwrap();
                assert_eq!((w, h), (bw + 2 * pad, bh + 2 * pad), "{ctx}");
                assert!(bh >= sizes.iter().map(|s| s.1).sum::<i32>(), "{ctx}: block height covers every line");
                assert!(w <= (client.right * overlay::MAX_WIDTH_PERCENT / 100).max(need_w), "{ctx}: within the width cap");
                // top-right, MARGIN px in
                assert_eq!(rc.right, gc.x + client.right - m, "{ctx}: right edge");
                assert_eq!(rc.top, gc.y + m.min((client.bottom - h).max(0)), "{ctx}: top edge");
                // pixels: text reaches the last line's band, nothing below it, in the padding
                wait_for("a paint at this size", 10, || o.paints() > 0);
                let (pw, ph, px) = o.capture().expect("capture");
                assert_eq!((pw, ph), (w, h), "{ctx}: captured client size");
                let key = 0x00ff00ffu32;
                let row_has_text = |y: i32| (0..pw).any(|x| px[(y * pw + x) as usize] != key);
                let last_h = sizes.last().unwrap().1.min(bh);
                let band: Vec<i32> = (ph - pad - last_h..ph - pad).collect();
                assert!(band.iter().any(|&y| row_has_text(y)), "{ctx}: no text pixels in the last line's rows {band:?}");
                assert!((ph - pad - last_h / 2..ph - pad).any(|y| row_has_text(y)), "{ctx}: no ink in the lower half of the last line");
                for y in ph - pad..ph {
                    assert!(!row_has_text(y), "{ctx}: ink in the bottom padding at row {y}");
                }
                for y in 0..pad {
                    assert!(!row_has_text(y), "{ctx}: ink in the top padding at row {y}");
                }
                heights.push(h);
            }
            assert!(heights[0] < heights[1] && heights[1] < heights[2], "more lines, taller window: {heights:?}");
            assert!(heights[3] > heights[0], "a wrapped long line grows the window: {heights:?}");
        }
        // bigger scale, bigger box
        o.set_dpi_override(Some(96));
        o.set_text(cases[2].clone());
        wait_for("96 dpi layout", 10, || o.laid_out().map(|l| l.3) == Some(overlay::measure(&cases[2].render(), 96, overlay::max_text_width(client.right, 96)).unwrap().1 + 2 * overlay::pad_px(96)));
        let h96 = rect_of(oh).bottom - rect_of(oh).top;
        o.set_dpi_override(Some(192));
        wait_for("192 dpi layout", 10, || o.laid_out().map(|l| l.3).unwrap_or(0) > h96 * 3 / 2);
        assert!(o.failure().is_none(), "{:?}", o.failure());
        assert_eq!(overlay::caught_panics(), 0);
        o.close();
    });
}

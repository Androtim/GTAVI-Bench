// SPDX-License-Identifier: GPL-3.0-or-later
//! The overlay for real: a visible fake game window with the overlay shown over it, painted with
//! empty and non-empty text (the 9ccefa4 crash was the first paint of an empty text). Everything
//! runs on a private desktop that is never switched to, so nothing appears on the user's screen:
//! the fake game is started on it (`lpDesktop`), and the test thread (and so the overlay's own
//! thread, which follows its creator's desktop) is moved onto it before any window exists.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use bench_win::desktop::{self, TestDesktop};
use bench_win::overlay::{Overlay, OverlayText};
use bench_win::winproc::{close_gracefully, game_window, hwnd_of, launch, LaunchSpec};
use windows::Win32::Foundation::RECT;
use windows::Win32::System::StationsAndDesktops::GetThreadDesktop;
use windows::Win32::UI::WindowsAndMessaging::{GetWindowRect, GetWindowThreadProcessId, IsWindowVisible};

fn wait_for(what: &str, secs: u64, mut f: impl FnMut() -> bool) {
    let t0 = Instant::now();
    while !f() {
        assert!(t0.elapsed() < Duration::from_secs(secs), "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn visible_overlay_over_a_visible_fake_game_on_a_private_desktop() {
    let d = TestDesktop::create("overlay").expect("private desktop");
    let dir = std::env::temp_dir().join(format!("bench-win-overlay-desktop-{}", std::process::id()));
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

        let o = Overlay::start().expect("overlay");
        let oh = o.hwnd();
        // the overlay's thread is on the private desktop too
        let tid = unsafe { GetWindowThreadProcessId(oh, None) };
        let odesk = unsafe { GetThreadDesktop(tid) }.expect("overlay desktop");
        assert_eq!(desktop::name_of(odesk.0 as isize).as_deref(), Some(name.as_str()), "overlay is on the private desktop");

        // the crash case: shown and painted while its text is still empty
        o.set_text(OverlayText::default());
        assert!(o.follow(game, 360, 64));
        o.show(true);
        wait_for("the overlay to show", 10, || unsafe { IsWindowVisible(oh).as_bool() });
        wait_for("a first paint (empty text)", 10, || o.paints() >= 1);
        let first = o.paints();
        o.set_text(OverlayText { phase: "GTAVI-Bench: Measuring".into(), shot: Some((1, 4)), countdown_s: Some(12.0) });
        wait_for("a paint with text", 10, || o.paints() > first);
        o.set_text(OverlayText::default());
        let second = o.paints();
        wait_for("a paint back to empty", 10, || o.paints() > second);
        // in the top-right corner of the game's client area, MARGIN px in, strip-sized
        let mut rc = RECT::default();
        unsafe { GetWindowRect(oh, &mut rc).unwrap() };
        let mut gc = windows::Win32::Foundation::POINT { x: 0, y: 0 };
        let mut client = RECT::default();
        unsafe {
            let _ = windows::Win32::Graphics::Gdi::ClientToScreen(game, &mut gc);
            windows::Win32::UI::WindowsAndMessaging::GetClientRect(game, &mut client).unwrap();
        }
        let m = bench_win::overlay::MARGIN;
        assert!(client.right > 360 + m, "{client:?}");
        assert_eq!((rc.left, rc.top, rc.right - rc.left, rc.bottom - rc.top), (gc.x + client.right - 360 - m, gc.y + m, 360, 64));
        assert_eq!(rc.right, gc.x + client.right - m, "the right edge is MARGIN px in from the client's right edge");
        assert!(o.failure().is_none(), "{:?}", o.failure());
        assert_eq!(bench_win::overlay::caught_panics(), 0);
        o.show(false);
        wait_for("the overlay to hide", 10, || unsafe { !IsWindowVisible(oh).as_bool() });
        o.close();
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

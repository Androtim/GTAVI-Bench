// SPDX-License-Identifier: GPL-3.0-or-later
//! The PortWatch evidence picture for real: a visible, painting fake game on a private desktop that
//! is never switched to (nothing appears on the user's screen). The full-resolution grab of its
//! client area has the window's own size (no scaling), the picture is stamped and saved as a PNG
//! whose own header says that size. Windows Graphics Capture refuses a window on a desktop that is
//! not shown, so the test uses the window-DC source; the run uses Windows Graphics Capture.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use bench_win::desktop::{self, TestDesktop};
use bench_win::video::{grab_full_frame, png_size, stamp_bgra, write_png_bgra, Source};
use bench_win::winproc::{close_gracefully, game_window, launch, LaunchSpec};

#[test]
fn the_full_frame_has_the_windows_client_size_and_saves_as_a_png_of_that_size() {
    let d = TestDesktop::create("evidence").expect("private desktop");
    let dir = std::env::temp_dir().join(format!("bench-win-evidence-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let (handle, startup, dir2) = (d.handle, d.startup_name(), dir.clone());
    let res = std::thread::spawn(move || {
        assert!(desktop::attach_thread(handle), "SetThreadDesktop");
        let spec = LaunchSpec {
            exe: PathBuf::from(env!("CARGO_BIN_EXE_fake_game")),
            args: vec!["--visible".into(), "--paint".into(), "--size".into(), "1600x940".into(), "--exit-after".into(), "60".into()],
            cwd: Some(dir2.clone()),
            stdout_path: Some(dir2.join("stdout.txt")),
            desktop: Some(startup),
            ..Default::default()
        };
        let p = launch(&spec).expect("fake game");
        let t0 = Instant::now();
        let win = loop {
            if let Some(w) = game_window(p.pid, true) {
                break w;
            }
            assert!(t0.elapsed() < Duration::from_secs(20), "no visible window");
            std::thread::sleep(Duration::from_millis(20));
        };
        std::thread::sleep(Duration::from_millis(300));
        let f = grab_full_frame(win.hwnd, Source::WindowDc, Duration::from_secs(5)).expect("a full frame");
        let mut cr = windows::Win32::Foundation::RECT::default();
        unsafe { windows::Win32::UI::WindowsAndMessaging::GetClientRect(windows::Win32::Foundation::HWND(win.hwnd as *mut _), &mut cr).unwrap() };
        let mut px = f.bgra.clone();
        stamp_bgra(&mut px, f.width, f.height, "GTAVI-Bench \u{b7} 33.6 fps average \u{b7} DLSS Quality").expect("stamp");
        let png = dir2.join("portwatch-evidence.png");
        write_png_bgra(&png, &px, f.width, f.height).expect("png");
        let c = close_gracefully(&p, Duration::from_secs(10));
        assert!(c.graceful, "{c:?}");
        (f.width, f.height, f.bgra.len(), (cr.right as u32, cr.bottom as u32), png_size(&png), f.bgra != px)
    })
    .join();
    drop(d);
    let (w, h, bytes, client, size, stamped) = match res {
        Ok(v) => v,
        Err(e) => std::panic::resume_unwind(e),
    };
    assert_eq!((w, h), client, "the grab is the client area at its own size");
    assert_eq!(bytes, (w * h * 4) as usize);
    assert_eq!(size, Some((w, h)), "the PNG file says the picture's size");
    assert!(stamped, "the stamp changed the picture");
    let _ = std::fs::remove_dir_all(&dir);
}

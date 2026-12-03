// SPDX-License-Identifier: GPL-3.0-or-later
//! A stand-in for a layer process, for end-to-end tests of launch, close, tailing, mute and the
//! camera pin. It opens a hidden top-level window (never shown), writes a VIctory-format per-frame
//! CSV (`frame_ms,elapsed_ms,draws`) about 60 times a second, and exits with code 0 on WM_CLOSE.
//!
//! Arguments: `--frame-log <path>` (optional), `--exit-after <s>` (optional safety timeout, default
//! 120), `--camera` (allocate a fake camera site and frame in executable memory; see below),
//! `--ready-file <path>` (written once the window exists).
//!
//! The fake camera: an executable region holding the marker bytes (built at run time so they are
//! not in this file's image), then 8 "original" instruction bytes, then a 64-byte frame of floats.
//! The frame is rewritten every tick from the site bytes: while the site holds its original bytes
//! the "game" keeps moving the camera; once patched, the frame is left alone.

use std::io::Write;
use std::time::{Duration, Instant};

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::{VirtualAlloc, MEM_COMMIT, MEM_RESERVE, PAGE_EXECUTE_READWRITE};
use windows::Win32::UI::WindowsAndMessaging::*;

use bench_win::camera::{FAKE_MARKER_KEY as MARKER_KEY, FAKE_MARKER_XORED as MARKER_XORED};



unsafe extern "system" fn wndproc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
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

fn arg(name: &str) -> Option<String> {
    let a: Vec<String> = std::env::args().collect();
    a.iter().position(|x| x == name).and_then(|i| a.get(i + 1).cloned())
}

fn main() {
    let exit_after = arg("--exit-after").and_then(|s| s.parse::<f64>().ok()).unwrap_or(120.0);
    let mut log = arg("--frame-log").map(|p| {
        let mut f = std::fs::File::create(p).expect("frame log");
        f.write_all(b"frame_ms,elapsed_ms,draws\n").unwrap();
        f
    });
    let camera: Option<*mut u8> = std::env::args().any(|a| a == "--camera").then(|| unsafe {
        let p = VirtualAlloc(None, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_EXECUTE_READWRITE) as *mut u8;
        let marker: Vec<u8> = MARKER_XORED.iter().map(|b| b ^ MARKER_KEY).collect();
        std::ptr::copy_nonoverlapping(marker.as_ptr(), p, marker.len());
        let site = p.add(marker.len());
        std::ptr::copy_nonoverlapping([0x0fu8, 0x11, 0x41, 0x30, 0x0f, 0x11, 0x49, 0x40].as_ptr(), site, 8);
        p
    });
    unsafe {
        let inst = GetModuleHandleW(PCWSTR::null()).unwrap();
        let wc = WNDCLASSW { lpfnWndProc: Some(wndproc), hInstance: inst.into(), lpszClassName: w!("FakeGameWindow"), ..Default::default() };
        RegisterClassW(&wc);
        // WS_OVERLAPPEDWINDOW without WS_VISIBLE, and ShowWindow is never called: the window stays hidden.
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(0), w!("FakeGameWindow"), w!("fake game"), WS_OVERLAPPEDWINDOW,
            -32000, -32000, 640, 360, None, None, Some(inst.into()), None,
        )
        .expect("window");
        SetTimer(Some(hwnd), 1, 16, None);
        if let Some(p) = arg("--ready-file") {
            let _ = std::fs::write(p, format!("{}", std::process::id()));
        }
        let t0 = Instant::now();
        let mut last = Instant::now();
        let mut frame = 0u64;
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            if msg.message == WM_TIMER {
                let now = Instant::now();
                frame += 1;
                if let Some(f) = log.as_mut() {
                    let _ = writeln!(f, "{:.3},{:.3},{}", (now - last).as_secs_f64() * 1e3, (now - t0).as_secs_f64() * 1e3, 1000 + frame % 7);
                    let _ = f.flush();
                }
                last = now;
                if let Some(p) = camera {
                    let site = p.add(MARKER_XORED.len());
                    let frame_ptr = site.add(8) as *mut f32;
                    if *site == 0x0f {
                        // the "game" still writes its camera: position drifts every frame
                        for i in 0..16 {
                            *frame_ptr.add(i) = (frame as f32) * 0.01 + i as f32;
                        }
                    }
                }
                if t0.elapsed() > Duration::from_secs_f64(exit_after) {
                    std::process::exit(3);
                }
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

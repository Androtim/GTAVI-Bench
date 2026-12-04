// SPDX-License-Identifier: GPL-3.0-or-later
//! The clipboard copy, tested without touching the user's clipboard: the clipboard belongs to a
//! window station, so this test process (its own binary) moves to a private, new window station
//! first and checks it is not the user's ("WinSta0") before any clipboard call. The user's
//! clipboard sequence number is compared before and after.

use windows::core::PCWSTR;
use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::DataExchange::GetClipboardSequenceNumber;
use windows::Win32::System::StationsAndDesktops::{CreateWindowStationW, GetProcessWindowStation, GetUserObjectInformationW, SetProcessWindowStation, UOI_NAME};

fn name_of(h: HANDLE) -> String {
    let mut buf = vec![0u16; 256];
    let mut needed = 0u32;
    let _ = unsafe { GetUserObjectInformationW(h, UOI_NAME, Some(buf.as_mut_ptr() as *mut _), (buf.len() * 2) as u32, Some(&mut needed)) };
    let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..n])
}

#[test]
fn copy_png_puts_png_and_dib_on_a_private_clipboard() {
    let user_seq = unsafe { GetClipboardSequenceNumber() };
    let original = unsafe { GetProcessWindowStation() }.expect("process window station");
    let name: Vec<u16> = format!("gtavi-bench-cliptest-{}", std::process::id()).encode_utf16().chain([0]).collect();
    // WINSTA_ALL_ACCESS
    // Some sessions may not create a window station (access denied, seen on the dev box in a
    // non-interactive agent shell): then the test makes no clipboard call at all and says so; it
    // never falls back to the user's window station.
    let ws = match unsafe { CreateWindowStationW(PCWSTR(name.as_ptr()), 0, 0x37F, None) } {
        Ok(ws) => ws,
        Err(e) => {
            eprintln!("SKIPPED: no private window station in this session ({e}); no clipboard call made");
            return;
        }
    };
    unsafe { SetProcessWindowStation(ws) }.expect("move to the private window station");
    let now = unsafe { GetProcessWindowStation() }.unwrap();
    let now_name = name_of(HANDLE(now.0));
    assert!(now_name.starts_with("gtavi-bench-cliptest-"), "not isolated (window station {now_name:?}): no clipboard call made");

    // a tiny PNG through the real encoder: 3x2, distinct colours
    let mut c = bench_core::canvas::Canvas::new(3, 2, 1.0, bench_core::canvas::Rgba::hex(0x102030));
    c.rounded_rect(0.0, 0.0, 1.0, 1.0, 0.0, bench_core::canvas::Paint::Solid(bench_core::canvas::Rgba::hex(0xff0000)));
    let png = c.to_png().unwrap();
    bench_win::clipboard::copy_png(&png).expect("copy");
    let got_png = bench_win::clipboard::read(bench_win::clipboard::png_format()).unwrap().expect("PNG on the clipboard");
    assert_eq!(&got_png[..png.len()], &png[..]);
    let dib = bench_win::clipboard::read(bench_win::clipboard::CF_DIB).unwrap().expect("DIB on the clipboard");
    assert_eq!(&dib[4..8], &3i32.to_le_bytes());
    assert_eq!(&dib[8..12], &2i32.to_le_bytes());
    // bottom-up: the top-left red pixel is the first pixel of the second stored row
    assert_eq!(&dib[40 + 12..40 + 16], &[0, 0, 255, 255]);

    unsafe { SetProcessWindowStation(original) }.expect("back to the original window station");
    assert_eq!(unsafe { GetClipboardSequenceNumber() }, user_seq, "the user's clipboard changed");
}

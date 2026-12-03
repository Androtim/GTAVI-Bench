// SPDX-License-Identifier: GPL-3.0-or-later
//! A notification at the end of a test: a notification-area balloon (shown by Windows 10/11 as a
//! toast), from a message-only window on its own thread; the icon is removed after a few seconds.
//! No AUMID registration and no extra package.

use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Shell::{Shell_NotifyIconW, NIF_ICON, NIF_INFO, NIF_TIP, NIIF_INFO, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW};
use windows::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, LoadIconW, HWND_MESSAGE, IDI_INFORMATION, WINDOW_EX_STYLE, WINDOW_STYLE};

fn copy_into(dst: &mut [u16], s: &str) {
    let w: Vec<u16> = s.encode_utf16().take(dst.len() - 1).collect();
    dst[..w.len()].copy_from_slice(&w);
    dst[w.len()] = 0;
}

/// The notification data (title capped at 63 UTF-16 units, text at 255).
pub fn build(hwnd: HWND, title: &str, text: &str) -> NOTIFYICONDATAW {
    let mut nid = NOTIFYICONDATAW { cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32, hWnd: hwnd, uID: 0x6742, ..Default::default() };
    nid.uFlags = NIF_INFO | NIF_ICON | NIF_TIP;
    nid.dwInfoFlags = NIIF_INFO;
    nid.hIcon = unsafe { LoadIconW(None, IDI_INFORMATION) }.unwrap_or_default();
    copy_into(&mut nid.szTip, "GTAVI-Bench");
    copy_into(&mut nid.szInfoTitle, title);
    copy_into(&mut nid.szInfo, text);
    nid
}

/// Show the notification; returns at once (the icon is removed after `linger_s`).
pub fn notify(title: &str, text: &str, linger_s: u64) {
    let (title, text) = (title.to_string(), text.to_string());
    std::thread::spawn(move || unsafe {
        let Ok(h) = CreateWindowExW(WINDOW_EX_STYLE(0), windows::core::w!("STATIC"), windows::core::w!("gtavi-bench-toast"), WINDOW_STYLE(0), 0, 0, 0, 0, Some(HWND_MESSAGE), None, None, None) else { return };
        let nid = build(h, &title, &text);
        if Shell_NotifyIconW(NIM_ADD, &nid).as_bool() {
            std::thread::sleep(std::time::Duration::from_secs(linger_s));
            let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
        }
        let _ = DestroyWindow(h);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn payload_is_capped() {
        // built only, never shown
        let nid = build(HWND::default(), &"T".repeat(100), &"x".repeat(400));
        assert_eq!(crate::util::from_wide(&nid.szInfoTitle).len(), 63);
        assert_eq!(crate::util::from_wide(&nid.szInfo).len(), 255);
        assert_eq!(crate::util::from_wide(&nid.szTip), "GTAVI-Bench");
    }
}

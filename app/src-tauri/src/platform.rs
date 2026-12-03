// SPDX-License-Identifier: GPL-3.0-or-later
//! Small Windows helpers: user folders, the parent console, a native message box, WebView2.

use std::path::PathBuf;

pub const APP: &str = "GTAVI-Bench";
pub const WEBVIEW2_URL: &str = "https://developer.microsoft.com/microsoft-edge/webview2/";

/// `%LOCALAPPDATA%\GTAVI-Bench` (config, remembered choices, caches, logs); `$GTAVI_BENCH_HOME` replaces it.
pub fn user_dir() -> PathBuf {
    if let Some(p) = std::env::var_os("GTAVI_BENCH_HOME").filter(|p| !p.is_empty()) {
        return PathBuf::from(p);
    }
    if let Some(p) = std::env::var_os("LOCALAPPDATA").filter(|p| !p.is_empty()) {
        return PathBuf::from(p).join(APP);
    }
    std::env::temp_dir().join(APP)
}

/// The user's Documents folder (Known Folder API), else `%USERPROFILE%\Documents`.
pub fn documents_dir() -> PathBuf {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::System::Com::CoTaskMemFree;
        use windows_sys::Win32::UI::Shell::{FOLDERID_Documents, SHGetKnownFolderPath};
        let mut out: windows_sys::core::PWSTR = std::ptr::null_mut();
        if SHGetKnownFolderPath(&FOLDERID_Documents, 0, std::ptr::null_mut(), &mut out) == 0 && !out.is_null() {
            let mut n = 0;
            while *out.add(n) != 0 {
                n += 1;
            }
            let s = String::from_utf16_lossy(std::slice::from_raw_parts(out, n));
            CoTaskMemFree(out as *const _);
            return PathBuf::from(s);
        }
        if !out.is_null() {
            CoTaskMemFree(out as *const _);
        }
    }
    std::env::var_os("USERPROFILE").map(PathBuf::from).unwrap_or_else(std::env::temp_dir).join("Documents")
}

/// Attach to the console of the process that started us (a shell), so CLI output shows there.
/// Returns false when started without one (double-click): output then goes nowhere.
pub fn attach_parent_console() -> bool {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::System::Console::{AttachConsole, ATTACH_PARENT_PROCESS};
        AttachConsole(ATTACH_PARENT_PROCESS) != 0
    }
    #[cfg(not(windows))]
    true
}

/// Did the parent hand us a pipe or a file as stdout (a GUI-subsystem exe started by a script)?
pub fn stdout_redirected() -> bool {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::Storage::FileSystem::{GetFileType, FILE_TYPE_DISK, FILE_TYPE_PIPE};
        use windows_sys::Win32::System::Console::{GetStdHandle, STD_OUTPUT_HANDLE};
        let h = GetStdHandle(STD_OUTPUT_HANDLE);
        if h.is_null() || h as isize == -1 {
            return false;
        }
        let t = GetFileType(h);
        t == FILE_TYPE_PIPE || t == FILE_TYPE_DISK
    }
    #[cfg(not(windows))]
    false
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// A native error box (no WebView2 needed).
pub fn message_box(title: &str, text: &str) {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_OK};
        MessageBoxW(std::ptr::null_mut(), wide(text).as_ptr(), wide(title).as_ptr(), MB_OK | MB_ICONERROR);
    }
    #[cfg(not(windows))]
    eprintln!("{title}: {text}");
}

/// The end-of-test sound.
pub fn beep(ok: bool) {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::System::Diagnostics::Debug::MessageBeep;
        use windows_sys::Win32::UI::WindowsAndMessaging::{MB_ICONASTERISK, MB_ICONEXCLAMATION};
        MessageBeep(if ok { MB_ICONASTERISK } else { MB_ICONEXCLAMATION });
    }
    #[cfg(not(windows))]
    let _ = ok;
}

/// The installed WebView2 runtime's version, or None when it is missing.
pub fn webview2_version() -> Option<String> {
    tauri::webview_version().ok().filter(|v| !v.is_empty())
}

pub fn webview2_missing_text() -> String {
    format!(
        "GTAVI-Bench needs the Microsoft Edge WebView2 Runtime, which is not installed on this computer.\n\n\
         Get the Evergreen runtime from Microsoft:\n{WEBVIEW2_URL}\n\n\
         The command line works without it: run GTAVI-Bench.exe --help from a terminal."
    )
}

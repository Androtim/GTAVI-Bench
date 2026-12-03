// SPDX-License-Identifier: GPL-3.0-or-later
//! Small Windows helpers: user folders, the parent console, a native message box, WebView2.

use std::path::PathBuf;

pub const APP: &str = "GTAVI-Bench";
pub const WEBVIEW2_URL: &str = "https://developer.microsoft.com/microsoft-edge/webview2/";

/// `%LOCALAPPDATA%\GTAVI-Bench\app` (config, remembered choices, caches, logs); `$GTAVI_BENCH_HOME`
/// replaces it. The tool keeps to its own `app` subfolder: Windows folder names ignore case, so
/// `%LOCALAPPDATA%\GTAVI-Bench` is also the folder other tools of the project use as `GTAVI-bench`.
pub fn user_dir() -> PathBuf {
    if let Some(p) = std::env::var_os("GTAVI_BENCH_HOME").filter(|p| !p.is_empty()) {
        return PathBuf::from(p);
    }
    legacy_user_dir().join("app")
}

/// Where versions up to 0.2 kept the tool's files (`%LOCALAPPDATA%\GTAVI-Bench`).
pub fn legacy_user_dir() -> PathBuf {
    match std::env::var_os("LOCALAPPDATA").filter(|p| !p.is_empty()) {
        Some(p) => PathBuf::from(p).join(APP),
        None => std::env::temp_dir().join(APP),
    }
}

/// The tool's own files that move from the legacy folder into `app\` (relative paths).
pub const MIGRATED_FILES: &[&str] = &["app-config.json", "config.toml", "launcher.json", "last-command.txt", "cache/exe-scan.json"];

/// Moves the tool's own files from `old` into `new` once: a file already in `new` wins and the old
/// copy is left alone. Nothing else in `old` is touched. Returns the files moved.
pub fn migrate_user_files(old: &std::path::Path, new: &std::path::Path) -> Vec<String> {
    let mut moved = vec![];
    for rel in MIGRATED_FILES {
        let (from, to) = (old.join(rel), new.join(rel));
        if !from.is_file() || to.exists() {
            continue;
        }
        if let Some(parent) = to.parent() {
            if std::fs::create_dir_all(parent).is_err() {
                continue;
            }
        }
        let ok = std::fs::rename(&from, &to).is_ok()
            || (std::fs::copy(&from, &to).is_ok() && std::fs::remove_file(&from).map(|_| true).unwrap_or(true));
        if ok {
            moved.push(rel.to_string());
        }
    }
    moved
}

/// At start: the legacy folder's files into `app\` (not when `$GTAVI_BENCH_HOME` names the folder).
pub fn migrate_legacy_user_dir() -> Vec<String> {
    if std::env::var_os("GTAVI_BENCH_HOME").filter(|p| !p.is_empty()).is_some() {
        return vec![];
    }
    migrate_user_files(&legacy_user_dir(), &user_dir())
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_files_move_into_app_once() {
        let root = std::env::temp_dir().join(format!("gtavi-bench-migrate-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (old, new) = (root.clone(), root.join("app"));
        std::fs::create_dir_all(old.join("cache")).unwrap();
        std::fs::write(old.join("app-config.json"), "{\"a\":1}").unwrap();
        std::fs::write(old.join("launcher.json"), "{}").unwrap();
        std::fs::write(old.join("cache/exe-scan.json"), "[]").unwrap();
        std::fs::write(old.join("target-test.txt"), "another tool's file").unwrap();
        std::fs::create_dir_all(&new).unwrap();
        std::fs::write(new.join("config.toml"), "new").unwrap();
        std::fs::write(old.join("config.toml"), "old").unwrap();
        let mut moved = migrate_user_files(&old, &new);
        moved.sort();
        assert_eq!(moved, ["app-config.json", "cache/exe-scan.json", "launcher.json"]);
        assert_eq!(std::fs::read_to_string(new.join("app-config.json")).unwrap(), "{\"a\":1}");
        assert!(new.join("cache/exe-scan.json").is_file() && !old.join("cache/exe-scan.json").exists());
        // the newer copy wins; the old one and other tools' files stay
        assert_eq!(std::fs::read_to_string(new.join("config.toml")).unwrap(), "new");
        assert!(old.join("config.toml").is_file() && old.join("target-test.txt").is_file());
        assert!(migrate_user_files(&old, &new).is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }
}

// SPDX-License-Identifier: GPL-3.0-or-later
//! Small shared helpers (wide strings, handles, time).

use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, HANDLE};

/// Keep the process's multithreaded COM apartment (MTA) alive until the process ends, once per
/// process (defect 32). The `windows` crate caches WinRT activation factories (the capture
/// statics behind `GraphicsCaptureSession::IsSupported`, `Direct3D11CaptureFramePool`) in
/// process-wide statics. When the last thread of the MTA calls `CoUninitialize` (a launch's video
/// capture thread ending), Windows tears the apartment down and unloads the DLLs it loaded
/// (GraphicsCapture.dll), and the next launch's recorder called through the cached, now dangling
/// factory: an access violation in the measured launch of a `--warmup` run. Holding one MTA usage
/// for the whole process keeps the apartment, and so those DLLs, loaded; the cookie is never
/// released on purpose. Call before any COM or WinRT use on a thread that may leave the MTA.
pub fn hold_mta() {
    static HELD: std::sync::Once = std::sync::Once::new();
    HELD.call_once(|| {
        // a failure leaves the old behaviour; there is nothing better to do with it here
        let _ = unsafe { windows::Win32::System::Com::CoIncrementMTAUsage() };
    });
}

/// A NUL-terminated UTF-16 copy of `s`.
pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn wide_os(s: &std::ffi::OsStr) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    s.encode_wide().chain(std::iter::once(0)).collect()
}

pub fn pcwstr(w: &[u16]) -> PCWSTR {
    PCWSTR(w.as_ptr())
}

/// Text from a UTF-16 buffer up to its first NUL.
pub fn from_wide(buf: &[u16]) -> String {
    let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..n])
}

/// Closes the handle on drop.
pub struct OwnedHandle(pub HANDLE);

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_invalid() && !self.0 .0.is_null() {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

pub fn epoch_s() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

/// Runs a console tool without a window; returns (exit code, stdout).
pub fn run_hidden(exe: &str, args: &[&str], timeout: std::time::Duration) -> Option<(i32, String)> {
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};
    let mut child = Command::new(exe)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
        .spawn()
        .ok()?;
    let mut out = child.stdout.take()?;
    let reader = std::thread::spawn(move || {
        let mut s = Vec::new();
        let _ = std::io::Read::read_to_end(&mut out, &mut s);
        s
    });
    let t0 = std::time::Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(st)) => {
                let bytes = reader.join().unwrap_or_default();
                return Some((st.code().unwrap_or(-1), String::from_utf8_lossy(&bytes).into_owned()));
            }
            Ok(None) if t0.elapsed() < timeout => std::thread::sleep(std::time::Duration::from_millis(20)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
}

// SPDX-License-Identifier: GPL-3.0-or-later
//! Win32 desktops: which desktop a thread is on, moving a fresh thread to one, and a private,
//! never-switched-to desktop for tests. Windows on such a desktop are real (created, shown,
//! painted) but never appear on the user's screen: only `SwitchDesktop`, which nothing here
//! calls, would show it.

use windows::core::PCWSTR;
use windows::Win32::System::StationsAndDesktops::{
    CloseDesktop, CreateDesktopW, GetThreadDesktop, GetUserObjectInformationW, SetThreadDesktop, HDESK, UOI_NAME,
};
use windows::Win32::System::Threading::GetCurrentThreadId;

use crate::util::{pcwstr, wide};

/// The calling thread's desktop (a handle that must not be closed), as a sendable integer.
pub fn current_thread_desktop() -> Option<isize> {
    unsafe { GetThreadDesktop(GetCurrentThreadId()).ok().map(|h| h.0 as isize) }
}

/// Put the calling thread on `desk` (it must have no windows or hooks yet). Returns success.
pub fn attach_thread(desk: isize) -> bool {
    unsafe { SetThreadDesktop(HDESK(desk as *mut _)).is_ok() }
}

/// The name of a desktop handle ("Default" for the user's own desktop).
pub fn name_of(desk: isize) -> Option<String> {
    let mut buf = vec![0u16; 256];
    let mut needed = 0u32;
    let ok = unsafe {
        GetUserObjectInformationW(
            windows::Win32::Foundation::HANDLE(desk as *mut _),
            UOI_NAME,
            Some(buf.as_mut_ptr() as *mut _),
            (buf.len() * 2) as u32,
            Some(&mut needed),
        )
    }
    .is_ok();
    ok.then(|| {
        let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        String::from_utf16_lossy(&buf[..n])
    })
}

/// The calling thread's desktop name.
pub fn current_name() -> Option<String> {
    current_thread_desktop().and_then(name_of)
}

/// True when the calling thread is on a desktop whose name marks it as a private test desktop
/// (see [`TestDesktop`]): the only place a test window may be made visible.
pub fn on_test_desktop() -> bool {
    current_name().map(|n| n.starts_with(TEST_PREFIX)).unwrap_or(false)
}

pub const TEST_PREFIX: &str = "gtavi-bench-test-";

/// A private desktop in the current window station, never switched to.
pub struct TestDesktop {
    pub handle: isize,
    pub name: String,
}

// The handle is a kernel object handle, usable from any thread.
unsafe impl Send for TestDesktop {}
unsafe impl Sync for TestDesktop {}

impl TestDesktop {
    pub fn create(tag: &str) -> crate::Result<TestDesktop> {
        let name = format!("{TEST_PREFIX}{}-{tag}", std::process::id());
        let w = wide(&name);
        // GENERIC_ALL on the desktop object
        let h = unsafe { CreateDesktopW(pcwstr(&w), PCWSTR::null(), None, Default::default(), 0x1000_0000, None) }
            .map_err(|e| crate::Error(format!("CreateDesktop failed: {e}")))?;
        Ok(TestDesktop { handle: h.0 as isize, name })
    }

    /// `lpDesktop` for CreateProcess: a child started with it lives on this desktop.
    pub fn startup_name(&self) -> String {
        format!("WinSta0\\{}", self.name)
    }
}

impl Drop for TestDesktop {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseDesktop(HDESK(self.handle as *mut _));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_thread_moves_to_a_test_desktop() {
        let d = TestDesktop::create("unit").unwrap();
        assert!(!on_test_desktop(), "the test runner itself is not on a test desktop");
        let h = d.handle;
        let name = std::thread::spawn(move || {
            assert!(attach_thread(h));
            (current_name(), on_test_desktop())
        })
        .join()
        .unwrap();
        assert_eq!(name.0.as_deref(), Some(d.name.as_str()));
        assert!(name.1);
    }
}

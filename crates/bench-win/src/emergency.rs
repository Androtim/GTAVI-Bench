// SPDX-License-Identifier: GPL-3.0-or-later
//! Last-chance cleanup when the tool itself dies during a run: an unhandled exception (access
//! violation and the like), a console close/Ctrl-C/logoff/shutdown, or a panic on a thread that
//! is not the runner's. The runner arms one cleanup closure while it owns a game process (it puts
//! the game's memory back, unmutes, asks the game to close and writes what it has); the handlers
//! run it once, then let the process die as it would have. The kill-on-close Job stays the last
//! resort for anything that never reaches these handlers.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, Once};

use windows::core::BOOL;
use windows::Win32::System::Console::SetConsoleCtrlHandler;
use windows::Win32::System::Diagnostics::Debug::{SetUnhandledExceptionFilter, EXCEPTION_POINTERS};

type Cleanup = Box<dyn FnMut(&str) + Send>;

static ARMED: Mutex<Option<Cleanup>> = Mutex::new(None);
static RAN: AtomicBool = AtomicBool::new(false);
static INSTALL: Once = Once::new();

const EXCEPTION_CONTINUE_SEARCH: i32 = 0;

/// Install the handlers (idempotent). Keeps any earlier panic hook and calls it after cleanup.
pub fn install() {
    INSTALL.call_once(|| unsafe {
        SetUnhandledExceptionFilter(Some(on_exception));
        let _ = SetConsoleCtrlHandler(Some(on_console), true);
        let prev = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            prev(info);
            // a panic on the runner thread unwinds through its own restore path; elsewhere (the
            // main thread, a UI thread) the process may be about to end
            if std::thread::current().name() == Some("main") {
                run(&format!("panic on the main thread: {info}"));
            }
        }));
    });
}

/// Arm the cleanup for the current run (replaces any earlier one). Disarm when the run's own
/// close path has done the work.
pub fn arm(f: impl FnMut(&str) + Send + 'static) {
    RAN.store(false, Ordering::SeqCst);
    *ARMED.lock().unwrap_or_else(|e| e.into_inner()) = Some(Box::new(f));
}

pub fn disarm() {
    *ARMED.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

pub fn is_armed() -> bool {
    ARMED.lock().map(|g| g.is_some()).unwrap_or(false)
}

/// Run the armed cleanup once (no-op when none is armed or it already ran). Public for tests and
/// for callers that detect a fatal condition themselves.
pub fn run(reason: &str) -> bool {
    if RAN.swap(true, Ordering::SeqCst) {
        return false;
    }
    // try_lock: a thread that died while holding the lock must not deadlock the handler
    let taken = match ARMED.try_lock() {
        Ok(mut g) => g.take(),
        Err(std::sync::TryLockError::Poisoned(p)) => p.into_inner().take(),
        Err(std::sync::TryLockError::WouldBlock) => None,
    };
    match taken {
        Some(mut f) => {
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(reason)));
            true
        }
        None => {
            RAN.store(false, Ordering::SeqCst);
            false
        }
    }
}

unsafe extern "system" fn on_exception(info: *const EXCEPTION_POINTERS) -> i32 {
    let (code, addr) = info
        .as_ref()
        .and_then(|p| p.ExceptionRecord.as_ref())
        .map(|r| (r.ExceptionCode.0 as u32, r.ExceptionAddress as usize))
        .unwrap_or((0, 0));
    run(&format!("unhandled exception {code:#010x} at {addr:#x}"));
    EXCEPTION_CONTINUE_SEARCH // the crash dump and exit happen as before
}

unsafe extern "system" fn on_console(kind: u32) -> BOOL {
    let what = match kind {
        0 => "Ctrl-C",
        1 => "Ctrl-Break",
        2 => "console window closed",
        5 => "logoff",
        6 => "shutdown",
        _ => "console signal",
    };
    // runs on a thread of its own; returning FALSE lets the default handler end the process
    run(&format!("{what} during a run"));
    BOOL(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn runs_once_and_only_when_armed() {
        assert!(!run("nothing armed"));
        let hits = Arc::new(Mutex::new(Vec::<String>::new()));
        let h = hits.clone();
        arm(move |r| h.lock().unwrap().push(r.to_string()));
        assert!(is_armed());
        assert!(run("first"));
        assert!(!run("second"));
        assert_eq!(*hits.lock().unwrap(), vec!["first".to_string()]);
        let h = hits.clone();
        arm(move |r| h.lock().unwrap().push(r.to_string()));
        disarm();
        assert!(!run("disarmed"));
        // a panicking cleanup does not escape
        arm(|_| panic!("cleanup failed"));
        assert!(run("panics"));
    }
}

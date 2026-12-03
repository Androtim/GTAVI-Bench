// SPDX-License-Identifier: GPL-3.0-or-later
//! CLI mode for a GUI-subsystem executable: write to the console the user started us from.

/// Attach to the parent process's console (when there is one), so `println!` reaches it. Returns
/// true when attached. A GUI start (no parent console) leaves the process without a console.
pub fn attach_parent_console() -> bool {
    use windows::Win32::System::Console::{AttachConsole, ATTACH_PARENT_PROCESS};
    unsafe { AttachConsole(ATTACH_PARENT_PROCESS) }.is_ok()
}

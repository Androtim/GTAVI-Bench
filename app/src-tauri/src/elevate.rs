// SPDX-License-Identifier: GPL-3.0-or-later
//! "Run with elevated privileges": for a layer that logs no frames on an account that may not read
//! present events (not elevated, not in Performance Log Users), the launcher offers to start
//! GTAVI-Bench again elevated, so the tool can measure every frame itself (owner, 2026-12-04: no
//! group change; a button instead).
//!
//! Windows shows its own UAC prompt (ShellExecuteW "runas"); the person clicks it, never the tool.
//! The settings travel through `app-config.json` (saved before the relaunch); the layer, preset and
//! game also travel on the command line (`--layer`, `--preset`, `--game`), because the launcher
//! starts with an empty layer field and would not restore the saved one (the elevated window
//! fills them in from `app_info.elevatedStart`). The command line also carries where this
//! instance's files and environment are
//! (`%LOCALAPPDATA%`, `GTAVI_BENCH_HOME`, the working folder), so the elevated instance uses the
//! same config, caches, results folder and game environment even if Windows gives the elevated
//! process another profile (an administrator's credentials typed in for a standard user). This
//! instance closes only once the elevated one has started; a cancelled prompt leaves it as it was.

use std::ffi::OsString;

/// The first argument of an elevated relaunch (any other first argument is the command line).
pub const ARG: &str = "--elevated-gui";
/// The line beside the button.
pub const NOTE: &str = "needed to measure frame times for this layer";
/// What the launcher says when the UAC prompt is declined.
pub const CANCELLED: &str = "Not elevated: frame times will be 5 s averages";
/// The window title's suffix in an elevated instance.
pub const TITLE_SUFFIX: &str = " (elevated)";

/// The soft offer's marker: the layer logs its own frames, so administrator rights only add data.
pub const NOTE_MORE: &str = "more-data";

/// What the launcher offers: the tool may not capture present events here and the layer can run at
/// all (an unsupported one gains nothing). A layer without a per-frame log gets the strong offer
/// ([`NOTE`]: frame times would be 5 s averages); one with a log gets the soft one ([`NOTE_MORE`]:
/// displayed and dropped frames, latency, presentation mode). An elevated instance always may
/// capture, so it never shows either.
pub fn offer(present_capture: bool, layer_has_frame_log: bool, layer_runnable: bool) -> Option<&'static str> {
    if present_capture || !layer_runnable {
        None
    } else if layer_has_frame_log {
        Some(NOTE_MORE)
    } else {
        Some(NOTE)
    }
}

/// Where this instance's files and environment are, for the elevated instance.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Handoff {
    pub localappdata: Option<String>,
    pub bench_home: Option<String>,
    pub cwd: Option<String>,
    /// The launcher's choices, so the elevated window fills them in itself instead of relying on
    /// the saved config (the launcher starts with an empty layer field): `--layer`, `--preset`, `--game`.
    pub layer: Option<String>,
    pub preset: Option<String>,
    pub game: Option<String>,
}

impl Handoff {
    /// This process's values.
    pub fn current() -> Handoff {
        let var = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
        Handoff {
            localappdata: var("LOCALAPPDATA"),
            bench_home: var("GTAVI_BENCH_HOME"),
            cwd: std::env::current_dir().ok().map(|p| p.to_string_lossy().into_owned()),
            ..Default::default()
        }
    }

    /// The elevated instance's arguments.
    pub fn args(&self) -> Vec<String> {
        let mut a = vec![ARG.to_string()];
        for (k, v) in [("--localappdata", &self.localappdata), ("--bench-home", &self.bench_home), ("--cwd", &self.cwd), ("--layer", &self.layer), ("--preset", &self.preset), ("--game", &self.game)] {
            if let Some(v) = v {
                a.push(k.into());
                a.push(v.clone());
            }
        }
        a
    }

    /// The arguments as one Windows command line (ShellExecuteW's parameters).
    pub fn command_line(&self) -> String {
        self.args().iter().map(|a| quote(a)).collect::<Vec<_>>().join(" ")
    }

    /// `args` (without the program name) when they start an elevated relaunch; None otherwise.
    pub fn parse(args: &[OsString]) -> Option<Handoff> {
        let a: Vec<String> = args.iter().map(|s| s.to_string_lossy().into_owned()).collect();
        if a.first().map(String::as_str) != Some(ARG) {
            return None;
        }
        let mut h = Handoff::default();
        let mut i = 1;
        while i + 1 < a.len() {
            let v = Some(a[i + 1].clone()).filter(|v| !v.is_empty());
            match a[i].as_str() {
                "--localappdata" => h.localappdata = v,
                "--bench-home" => h.bench_home = v,
                "--cwd" => h.cwd = v,
                "--layer" => h.layer = v,
                "--preset" => h.preset = v,
                "--game" => h.game = v,
                _ => {}
            }
            i += 2;
        }
        Some(h)
    }

    /// At the elevated instance's start, before anything reads them: the unelevated instance's
    /// `%LOCALAPPDATA%`, `GTAVI_BENCH_HOME` and working folder. Returns what had to be changed
    /// (empty when Windows gave the elevated process the same profile, as for an administrator
    /// approving their own prompt).
    pub fn apply(&self) -> Vec<String> {
        let mut changed = vec![];
        for (k, v) in [("LOCALAPPDATA", &self.localappdata), ("GTAVI_BENCH_HOME", &self.bench_home)] {
            if let Some(v) = v {
                if std::env::var(k).ok().as_deref() != Some(v.as_str()) {
                    changed.push(format!("{k}: {} -> {v}", std::env::var(k).unwrap_or_default()));
                    std::env::set_var(k, v);
                }
            }
        }
        if let Some(c) = &self.cwd {
            let here = std::env::current_dir().ok().map(|p| p.to_string_lossy().into_owned());
            if here.as_deref() != Some(c.as_str()) && std::env::set_current_dir(c).is_ok() {
                changed.push(format!("working folder: {} -> {c}", here.unwrap_or_default()));
            }
        }
        changed
    }
}

static START: std::sync::OnceLock<Handoff> = std::sync::OnceLock::new();

/// Remember the values this elevated instance was started with (set once, at start).
pub fn set_start(h: Handoff) {
    let _ = START.set(h);
}

/// The launcher's choices an elevated instance was started with, for the page to fill in; None
/// in a normal start or when none travelled.
pub fn start_choices() -> Option<crate::dto::ElevatedStart> {
    let h = START.get()?;
    if h.layer.is_none() && h.preset.is_none() && h.game.is_none() {
        return None;
    }
    Some(crate::dto::ElevatedStart { layer: h.layer.clone().unwrap_or_default(), preset: h.preset.clone().unwrap_or_default(), game: h.game.clone().unwrap_or_default() })
}

/// One argument quoted for CommandLineToArgvW (and the Rust runtime's parser): quotes when it has
/// a space, a tab or a quote, or is empty; backslashes doubled before a quote and at the end.
pub fn quote(a: &str) -> String {
    if !a.is_empty() && !a.contains([' ', '\t', '"', '\n']) {
        return a.to_string();
    }
    let mut out = String::from("\"");
    let mut slashes = 0usize;
    for c in a.chars() {
        match c {
            '\\' => slashes += 1,
            '"' => {
                out.push_str(&"\\".repeat(slashes * 2 + 1));
                out.push('"');
                slashes = 0;
            }
            _ => {
                out.push_str(&"\\".repeat(slashes));
                out.push(c);
                slashes = 0;
            }
        }
    }
    out.push_str(&"\\".repeat(slashes * 2));
    out.push('"');
    out
}

/// How a relaunch ended.
#[derive(Debug, PartialEq)]
pub enum Outcome {
    /// the elevated instance is running: close this one
    Started,
    /// the person declined the UAC prompt: stay as we are
    Cancelled,
    Failed(String),
}

/// Start `exe` elevated with `params` (Windows shows its UAC prompt) and wait until it is running.
#[cfg(windows)]
pub fn relaunch(exe: &std::path::Path, params: &str) -> Outcome {
    use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, WAIT_TIMEOUT};
    use windows_sys::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject};
    use windows_sys::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW};
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    const ERROR_CANCELLED: u32 = 1223;
    let w = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let (verb, file, par) = (w("runas"), w(&exe.to_string_lossy()), w(params));
    let dir = exe.parent().map(|d| w(&d.to_string_lossy()));
    let mut info: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
    info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
    info.fMask = SEE_MASK_NOCLOSEPROCESS;
    info.lpVerb = verb.as_ptr();
    info.lpFile = file.as_ptr();
    info.lpParameters = par.as_ptr();
    info.lpDirectory = dir.as_ref().map(|d| d.as_ptr()).unwrap_or(std::ptr::null());
    info.nShow = SW_SHOWNORMAL;
    if unsafe { ShellExecuteExW(&mut info) } == 0 {
        let e = unsafe { GetLastError() };
        return if e == ERROR_CANCELLED { Outcome::Cancelled } else { Outcome::Failed(format!("the elevated start failed (error {e})")) };
    }
    if info.hProcess.is_null() {
        return Outcome::Failed("Windows gave no handle of the elevated instance".into());
    }
    // started: still running after a moment (an instance that fails at once is reported, and
    // this one stays open)
    let waited = unsafe { WaitForSingleObject(info.hProcess, 2000) };
    let out = if waited == WAIT_TIMEOUT {
        Outcome::Started
    } else {
        let mut code = 0u32;
        unsafe { GetExitCodeProcess(info.hProcess, &mut code) };
        Outcome::Failed(format!("the elevated instance closed at once (exit code {code})"))
    };
    unsafe { CloseHandle(info.hProcess) };
    out
}

#[cfg(not(windows))]
pub fn relaunch(_exe: &std::path::Path, _params: &str) -> Outcome {
    Outcome::Failed("elevation is a Windows feature".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_button_shows_only_without_capture_rights_for_a_layer_without_a_frame_log() {
        assert_eq!(offer(false, false, true), Some(NOTE), "no rights, no frame log, a runnable layer: the strong offer");
        assert_eq!(offer(true, false, true), None, "rights (elevated or Performance Log Users): not needed");
        assert_eq!(offer(false, true, true), Some(NOTE_MORE), "the layer logs its frames: the soft offer (more data)");
        assert_eq!(offer(true, true, true), None, "rights: nothing to add");
        assert_eq!(offer(false, false, false), None, "an unsupported layer gains nothing from it");
        assert_eq!(offer(false, true, false), None, "an unsupported layer gains nothing from it");
    }

    /// Split a command line the way CommandLineToArgvW does (arguments after the program).
    fn split(cl: &str) -> Vec<String> {
        let (mut out, mut cur, mut inq, mut any) = (vec![], String::new(), false, false);
        let c: Vec<char> = cl.chars().collect();
        let mut i = 0;
        while i < c.len() {
            match c[i] {
                '\\' => {
                    let mut n = 0;
                    while i < c.len() && c[i] == '\\' {
                        n += 1;
                        i += 1;
                    }
                    if i < c.len() && c[i] == '"' {
                        cur.push_str(&"\\".repeat(n / 2));
                        if n % 2 == 1 {
                            cur.push('"');
                            i += 1;
                        }
                    } else {
                        cur.push_str(&"\\".repeat(n));
                    }
                    any = true;
                    continue;
                }
                '"' => {
                    inq = !inq;
                    any = true;
                }
                ' ' | '\t' if !inq => {
                    if any {
                        out.push(std::mem::take(&mut cur));
                        any = false;
                    }
                }
                ch => {
                    cur.push(ch);
                    any = true;
                }
            }
            i += 1;
        }
        if any {
            out.push(cur);
        }
        out
    }

    #[test]
    fn the_handoff_survives_the_command_line() {
        let h = Handoff {
            localappdata: Some(r"C:\Users\Some One\AppData\Local".into()),
            bench_home: Some(r"D:\bench home\".into()),
            cwd: Some(r#"C:\odd "quoted" dir\x"#.into()),
            layer: Some(r"C:\Layers\long road\victory.exe".into()),
            preset: Some("series-x".into()),
            game: Some(r"F:\GTAVI-Game".into()),
        };
        let cl = h.command_line();
        let args: Vec<OsString> = split(&cl).into_iter().map(OsString::from).collect();
        assert_eq!(args[0], ARG);
        assert_eq!(Handoff::parse(&args), Some(h.clone()), "{cl}");
        // only what is set travels
        let bare = Handoff { localappdata: Some(r"C:\L".into()), ..Default::default() };
        assert_eq!(bare.args(), vec![ARG.to_string(), "--localappdata".into(), r"C:\L".into()]);
        assert_eq!(Handoff::parse(&bare.args().into_iter().map(OsString::from).collect::<Vec<_>>()), Some(bare));
    }

    #[test]
    fn other_command_lines_are_not_a_relaunch() {
        assert_eq!(Handoff::parse(&[]), None);
        assert_eq!(Handoff::parse(&[OsString::from("run"), OsString::from(ARG)]), None);
        assert_eq!(Handoff::parse(&[OsString::from(ARG)]), Some(Handoff::default()));
    }

    #[test]
    fn quoting_matches_the_windows_rules() {
        assert_eq!(quote("plain"), "plain");
        assert_eq!(quote(""), "\"\"");
        assert_eq!(quote("a b"), "\"a b\"");
        assert_eq!(quote(r"C:\a b\"), r#""C:\a b\\""#);
        assert_eq!(quote(r#"say "hi""#), r#""say \"hi\"""#);
        for s in ["a b", r"x\ y\\", r#"q"q"#, r"\\server\share dir\"] {
            assert_eq!(split(&quote(s)), vec![s.to_string()], "{s}");
        }
    }

    #[test]
    fn apply_sets_only_what_differs() {
        // the process's own values: nothing changes
        let same = Handoff::current();
        assert!(same.apply().is_empty(), "{:?}", same.apply());
    }
}

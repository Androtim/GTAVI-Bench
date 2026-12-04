// SPDX-License-Identifier: GPL-3.0-or-later
//! Says when the game (the layer or the title) crashed, instead of "the process exited": an exit
//! code that is an NTSTATUS error or exception (0x80000000 and up) or an "unhandled exception"
//! line in the layer's log (owner, 2026-12-04, run 20261204-141750-hitman-v7 ...: exception
//! 0x80000003 at victory-image-....dll+0x2219650).

use serde_json::{json, Value};

/// A crash found in a finished process.
#[derive(Debug, Clone, PartialEq)]
pub struct Crash {
    /// "0x80000003"
    pub exception: String,
    /// "victory-image-b99f876b74d4a77f.dll+0x2219650" (None: the log has no such line)
    pub at: Option<String>,
    pub exit_code: Option<u32>,
    /// the log line it was read from
    pub line: Option<String>,
}

/// The first "unhandled exception 0x... at module+0x..." line of a log, with its exception code and place.
pub fn find_in_log(text: &str) -> Option<(String, Option<String>, String)> {
    for l in text.lines() {
        let Some(i) = l.find("unhandled exception") else { continue };
        let rest = l[i + "unhandled exception".len()..].trim_start();
        let code: String = rest.chars().take_while(|c| c.is_ascii_alphanumeric()).collect();
        if !code.to_ascii_lowercase().starts_with("0x") || code.len() < 3 {
            continue;
        }
        let at = rest[code.len()..].trim_start().strip_prefix("at ").map(|s| s.split_whitespace().next().unwrap_or("").trim_end_matches(['.', ',']).to_string()).filter(|s| !s.is_empty());
        return Some((code, at, l.trim().to_string()));
    }
    None
}

/// An exit code that is an NTSTATUS error or exception (severity bits set).
pub fn is_crash_code(code: u32) -> bool {
    code >= 0x8000_0000
}

/// The crash, from the exit code and the log text (either may say so).
pub fn detect(exit_code: Option<u32>, log_text: &str) -> Option<Crash> {
    let from_log = find_in_log(log_text);
    let code_crash = exit_code.filter(|c| is_crash_code(*c));
    if from_log.is_none() && code_crash.is_none() {
        return None;
    }
    let (exception, at, line) = match from_log {
        Some((c, a, l)) => (c, a, Some(l)),
        None => (format!("0x{:08X}", code_crash.unwrap_or(0)), None, None),
    };
    Some(Crash { exception, at, exit_code, line })
}

impl Crash {
    /// The sentence shown instead of "the process exited": `after_window_s` is the time from the
    /// game window's appearance to the exit, when the window had opened.
    pub fn message(&self, after_window_s: Option<f64>, stage: &str) -> String {
        let place = self.at.as_ref().map(|a| format!(" at {a}")).unwrap_or_default();
        let when = after_window_s.map(|s| format!(", {} s after its window opened", s.round() as i64)).unwrap_or_default();
        format!("The game crashed while {stage} (exception {}{place}{when}). This is a crash in the layer or game, not in Bench.", self.exception)
    }

    pub fn record(&self, log_path: Option<&str>) -> Value {
        json!({"event": "crash", "exception": self.exception, "at": self.at, "exit_code": self.exit_code, "line": self.line, "log": log_path})
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LINE: &str = "VIctory: unhandled exception 0x80000003 at victory-image-b99f876b74d4a77f.dll+0x2219650";

    #[test]
    fn the_log_line_names_the_exception_and_place() {
        let c = detect(Some(2147483651), &format!("a\n{LINE}\nb")).unwrap();
        assert_eq!(c.exception, "0x80000003");
        assert_eq!(c.at.as_deref(), Some("victory-image-b99f876b74d4a77f.dll+0x2219650"));
        let m = c.message(Some(9.0), "loading");
        assert_eq!(m, "The game crashed while loading (exception 0x80000003 at victory-image-b99f876b74d4a77f.dll+0x2219650, 9 s after its window opened). This is a crash in the layer or game, not in Bench.");
    }

    #[test]
    fn an_ntstatus_exit_code_alone_is_a_crash() {
        let c = detect(Some(2147483651), "nothing here").unwrap();
        assert_eq!((c.exception.as_str(), c.at.is_none()), ("0x80000003", true));
        assert!(c.message(None, "loading").starts_with("The game crashed while loading (exception 0x80000003)."));
        assert!(detect(Some(0), "fine").is_none());
        assert!(detect(Some(1), "exit").is_none());
        assert!(detect(None, "fine").is_none());
        // a log line with a normal exit code is still a crash
        assert!(detect(Some(0), LINE).is_some());
    }
}

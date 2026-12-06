// SPDX-License-Identifier: GPL-3.0-or-later
//! Input without focus, mouse or desktop input: the port's scripted-key file. Ports that offer it
//! poll a text file; each appended line `<key> [<hold s> [<after s>]]` is held for `hold` seconds.
//! Pad button names map onto the port's keys as its stand-in pad does (A=Enter, B=Back, ...).
//!
//! Two formats ([`KeyFormat`], the profile's `[launch] keys_file_format`): the VIctory family's
//! queue (appended lines) and Leonida's held state (defect 33, Run 15: `LEONIDA_KEYS_FILE` holds
//! every key named in the file for as long as it is named there, re-read at most every 50 ms; an
//! appended `Enter 0.2` went down once and never came up). A held-state press writes the key alone,
//! waits the hold and empties the file.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const MAX_HOLD_S: f64 = 60.0;
const PAD: &[(&str, &str)] = &[
    ("a", "Enter"), ("b", "Back"), ("x", "X"), ("y", "Y"), ("menu", "Esc"), ("start", "Esc"), ("view", "Tab"), ("back", "Tab"),
    ("up", "Up"), ("down", "Down"), ("left", "Left"), ("right", "Right"), ("lb", "Q"), ("rb", "E"), ("ls", "F"), ("rs", "H"),
    ("lt", "Z"), ("rt", "C"),
];
const LAYER_KEYS: &[&str] = &["Enter", "Esc", "Tab", "Back", "Up", "Down", "Left", "Right"];

/// A pad button name (a, b, menu, ...) or a port key name -> the port's key name.
pub fn key_name(name: &str) -> crate::Result<String> {
    let n = name.trim();
    let l = n.to_lowercase();
    if let Some((_, k)) = PAD.iter().find(|(p, _)| *p == l) {
        return Ok(k.to_string());
    }
    if let Some(k) = LAYER_KEYS.iter().find(|k| k.to_lowercase() == l) {
        return Ok(k.to_string());
    }
    let mut cs = n.chars();
    if let (Some(c), None) = (cs.next(), cs.next()) {
        if c.is_ascii_alphanumeric() {
            return Ok(c.to_ascii_uppercase().to_string());
        }
    }
    Err(format!("not a key the port's scripted input knows: {name:?}").into())
}

fn fmt_g(v: f64) -> String {
    let s = format!("{v}");
    s.strip_suffix(".0").map(|x| x.to_string()).unwrap_or(s)
}

/// How the port reads its key file.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum KeyFormat {
    /// `<key> [<hold s> [<after s>]]` lines appended, each held for its hold (the VIctory family).
    #[default]
    Queue,
    /// The keys named in the file are held while named (Leonida): write, wait, empty.
    Held,
}

impl KeyFormat {
    /// From the profile's `[launch] keys_file_format` ("held"; anything else is the queue).
    pub fn from_profile(v: &str) -> KeyFormat {
        if v.trim().eq_ignore_ascii_case("held") { KeyFormat::Held } else { KeyFormat::Queue }
    }
}

/// The port's longest gap between two reads of a held-state file is 50 ms: a hold shorter than
/// a few reads could be missed.
pub const HELD_MIN_S: f64 = 0.2;

/// Writes key presses to the run's key file in the port's format.
pub struct KeyFile {
    pub path: PathBuf,
    pub format: KeyFormat,
}

impl KeyFile {
    /// Creates the file if needed (never truncates it).
    pub fn new(path: &Path) -> crate::Result<KeyFile> {
        Self::with_format(path, KeyFormat::Queue)
    }

    /// Creates the file if needed; a held-state file starts empty (no key held).
    pub fn with_format(path: &Path, format: KeyFormat) -> crate::Result<KeyFile> {
        let mut o = std::fs::OpenOptions::new();
        o.create(true);
        if format == KeyFormat::Held {
            o.write(true).truncate(true);
        } else {
            o.append(true);
        }
        o.open(path)?;
        Ok(KeyFile { path: path.to_path_buf(), format })
    }

    /// Held state: name the key for `hold_s` (at least [`HELD_MIN_S`]), then name none. Returns the
    /// record of what was written (`<key> held <s> s`).
    fn hold_named(&self, key: &str, hold_s: f64) -> crate::Result<String> {
        let s = hold_s.clamp(HELD_MIN_S, MAX_HOLD_S);
        std::fs::write(&self.path, format!("{key}\n"))?;
        std::thread::sleep(Duration::from_secs_f64(s));
        std::fs::write(&self.path, b"")?;
        Ok(format!("{key} held {} s", fmt_g(s)))
    }

    fn write_line(&self, line: &str) -> crate::Result<()> {
        let mut f = std::fs::OpenOptions::new().append(true).open(&self.path)?;
        f.write_all(format!("{line}\n").as_bytes())?;
        f.flush()?;
        Ok(())
    }

    /// The line for one press (no sleeping): `<key> <hold>`.
    pub fn press_line(name: &str, hold_s: f64) -> crate::Result<String> {
        Ok(format!("{} {}", key_name(name)?, fmt_g(hold_s)))
    }

    /// Press each key: one line each, then sleep hold + gap.
    pub fn press(&self, names: &[&str], hold_s: f64, gap_s: f64) -> crate::Result<Vec<String>> {
        let mut out = Vec::new();
        for n in names {
            if self.format == KeyFormat::Held {
                out.push(self.hold_named(&key_name(n)?, hold_s)?);
                std::thread::sleep(Duration::from_secs_f64(gap_s));
                continue;
            }
            let line = Self::press_line(n, hold_s)?;
            self.write_line(&line)?;
            out.push(line);
            std::thread::sleep(Duration::from_secs_f64(hold_s + gap_s));
        }
        Ok(out)
    }

    /// The title-screen press: one A (Enter); without waiting on a queue file, for the hold on a
    /// held-state file.
    pub fn press_a(&self) -> crate::Result<String> {
        if self.format == KeyFormat::Held {
            return self.hold_named("Enter", 0.2);
        }
        let line = Self::press_line("a", 0.2)?;
        self.write_line(&line)?;
        Ok(line)
    }

    /// Start holding one key for `seconds` (capped at [`MAX_HOLD_S`]) without waiting: a queue file
    /// gets `<key> <s>` (the port releases it after `s`), a held-state file names the key until
    /// [`KeyFile::hold_end`]. Returns the record of what was written.
    pub fn hold_begin(&self, name: &str, seconds: f64) -> crate::Result<String> {
        let s = seconds.clamp(0.0, MAX_HOLD_S);
        let key = key_name(name)?;
        if self.format == KeyFormat::Held {
            std::fs::write(&self.path, format!("{key}\n"))?;
            return Ok(format!("{key} held until released"));
        }
        let line = format!("{key} {}", fmt_g(s));
        self.write_line(&line)?;
        Ok(line)
    }

    /// End a [`KeyFile::hold_begin`] hold: a held-state file names no key again; a queue file's
    /// hold ends by itself.
    pub fn hold_end(&self) -> crate::Result<()> {
        if self.format == KeyFormat::Held {
            std::fs::write(&self.path, b"")?;
        }
        Ok(())
    }

    /// Hold one key for `seconds` (capped at [`MAX_HOLD_S`]) and wait for it.
    pub fn hold(&self, name: &str, seconds: f64) -> crate::Result<String> {
        let s = seconds.min(MAX_HOLD_S);
        if self.format == KeyFormat::Held {
            return self.hold_named(&key_name(name)?, s);
        }
        let line = format!("{} {}", key_name(name)?, fmt_g(s));
        self.write_line(&line)?;
        std::thread::sleep(Duration::from_secs_f64(s));
        Ok(line)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_lines() {
        assert_eq!(key_name("A").unwrap(), "Enter");
        assert_eq!(key_name("enter").unwrap(), "Enter");
        assert_eq!(key_name("q").unwrap(), "Q");
        assert!(key_name("F13").is_err());
        let p = std::env::temp_dir().join(format!("bench-win-keys-{}.txt", std::process::id()));
        let _ = std::fs::remove_file(&p);
        let k = KeyFile::new(&p).unwrap();
        assert_eq!(k.press_a().unwrap(), "Enter 0.2");
        k.press(&["rb"], 0.0, 0.0).unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "Enter 0.2\nE 0\n");
        // a hold that does not wait (the title-press probe's)
        let t0 = std::time::Instant::now();
        assert_eq!(k.hold_begin("a", 2.5).unwrap(), "Enter 2.5");
        assert!(t0.elapsed() < Duration::from_secs(1));
        k.hold_end().unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "Enter 0.2\nE 0\nEnter 2.5\n");
        let _ = std::fs::remove_file(&p);
        let h = KeyFile::with_format(&p, KeyFormat::Held).unwrap();
        h.hold_begin("a", 2.5).unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "Enter\n");
        h.hold_end().unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "");
        let _ = std::fs::remove_file(&p);
    }

    /// Defect 33 (Run 15, mandy): Leonida holds what the file names, so a press names the key for
    /// the hold and then empties the file; it never appends a queue line.
    #[test]
    fn held_state_presses_name_the_key_then_empty_the_file() {
        assert_eq!(KeyFormat::from_profile("held"), KeyFormat::Held);
        assert_eq!(KeyFormat::from_profile(""), KeyFormat::Queue);
        let p = std::env::temp_dir().join(format!("bench-win-keys-held-{}.txt", std::process::id()));
        std::fs::write(&p, "Enter 0.2\n").unwrap();
        let k = KeyFile::with_format(&p, KeyFormat::Held).unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "", "starts with no key held");
        // watch the file while the press runs
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let (p2, s2) = (p.clone(), seen.clone());
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let st2 = stop.clone();
        let w = std::thread::spawn(move || {
            while !st2.load(std::sync::atomic::Ordering::SeqCst) {
                if let Ok(t) = std::fs::read_to_string(&p2) {
                    let mut v = s2.lock().unwrap();
                    if v.last() != Some(&t) {
                        v.push(t);
                    }
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        });
        let t0 = std::time::Instant::now();
        assert_eq!(k.press_a().unwrap(), "Enter held 0.2 s");
        assert!(t0.elapsed() >= Duration::from_millis(200), "the press waits its hold");
        std::thread::sleep(Duration::from_millis(50));
        stop.store(true, std::sync::atomic::Ordering::SeqCst);
        w.join().unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "", "released after the hold");
        let v = seen.lock().unwrap().clone();
        assert!(v.contains(&"Enter\n".to_string()), "Enter was named during the hold: {v:?}");
        assert!(!v.iter().any(|t| t.contains("0.2")), "no queue line: {v:?}");
        // a short hold is lengthened to a few of the port's 50 ms reads
        assert_eq!(k.press(&["b"], 0.0, 0.0).unwrap(), vec!["Back held 0.2 s".to_string()]);
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "");
        let _ = std::fs::remove_file(&p);
    }
}

// SPDX-License-Identifier: GPL-3.0-or-later
//! Input without focus, mouse or desktop input: the layer's scripted-key file. Layers that offer it
//! poll a text file; each appended line `<key> [<hold s> [<after s>]]` is held for `hold` seconds.
//! Pad button names map onto the layer's keys as its stand-in pad does (A=Enter, B=Back, ...).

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

/// A pad button name (a, b, menu, ...) or a layer key name -> the layer's key name.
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
    Err(format!("not a key the layer's scripted input knows: {name:?}").into())
}

fn fmt_g(v: f64) -> String {
    let s = format!("{v}");
    s.strip_suffix(".0").map(|x| x.to_string()).unwrap_or(s)
}

/// Appends key lines to the run's key file.
pub struct KeyFile {
    pub path: PathBuf,
}

impl KeyFile {
    /// Creates the file if needed (never truncates it).
    pub fn new(path: &Path) -> crate::Result<KeyFile> {
        std::fs::OpenOptions::new().create(true).append(true).open(path)?;
        Ok(KeyFile { path: path.to_path_buf() })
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
            let line = Self::press_line(n, hold_s)?;
            self.write_line(&line)?;
            out.push(line);
            std::thread::sleep(Duration::from_secs_f64(hold_s + gap_s));
        }
        Ok(out)
    }

    /// The title-screen press: one A (Enter) without waiting.
    pub fn press_a(&self) -> crate::Result<String> {
        let line = Self::press_line("a", 0.2)?;
        self.write_line(&line)?;
        Ok(line)
    }

    /// Hold one key for `seconds` (capped at [`MAX_HOLD_S`]) and wait for it.
    pub fn hold(&self, name: &str, seconds: f64) -> crate::Result<String> {
        let s = seconds.min(MAX_HOLD_S);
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
        let _ = std::fs::remove_file(&p);
    }
}

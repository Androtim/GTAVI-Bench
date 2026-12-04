// SPDX-License-Identifier: GPL-3.0-or-later
//! What the launcher's slow checks are reading right now (the layer folder, an exe, the shader
//! cache), so the page can say "Still loading the preset… (reading victory.exe, 21 MB)" instead of
//! an endless spinner (owner, 2026-12-04: "never completes the preset thing").
//!
//! A check holds a [`Doing`] while it reads something; the newest one still held is what
//! [`current`] reports. Dropping it (end of the step, an early return, a panic) removes it.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::Instant;

static NEXT: AtomicU64 = AtomicU64::new(1);
static NOW: Mutex<BTreeMap<u64, (String, Instant)>> = Mutex::new(BTreeMap::new());

/// One step in progress; removed when dropped.
#[must_use = "the step is over as soon as this is dropped"]
pub struct Doing(u64);

/// Start a step: `what` is plain words ("reading target/release/victory.exe (21 MB)").
pub fn doing(what: impl Into<String>) -> Doing {
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    if let Ok(mut m) = NOW.lock() {
        m.insert(id, (what.into(), Instant::now()));
    }
    Doing(id)
}

impl Doing {
    /// The same step reading something else.
    pub fn now(&self, what: impl Into<String>) {
        if let Ok(mut m) = NOW.lock() {
            m.insert(self.0, (what.into(), Instant::now()));
        }
    }
}

impl Drop for Doing {
    fn drop(&mut self) {
        if let Ok(mut m) = NOW.lock() {
            m.remove(&self.0);
        }
    }
}

/// The newest step still in progress and how long it has been on it (seconds), if any.
pub fn current() -> Option<(String, f64)> {
    let m = NOW.lock().ok()?;
    m.values().max_by_key(|(_, t)| *t).map(|(w, t)| (w.clone(), t.elapsed().as_secs_f64()))
}

/// A size in plain words: "21 MB", "640 KB".
pub fn size(bytes: u64) -> String {
    if bytes >= 1 << 20 {
        format!("{} MB", (bytes + (1 << 19)) >> 20)
    } else {
        format!("{} KB", (bytes + 512) >> 10)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_newest_step_is_reported_and_a_dropped_one_is_gone() {
        // other tests may hold steps too: only check our own texts
        let a = doing("presethang-test: listing the layer folder");
        let b = doing("presethang-test: reading victory.exe (21 MB)");
        assert!(current().is_some());
        b.now("presethang-test: hashing victory.exe");
        let names = || NOW.lock().unwrap().values().map(|(w, _)| w.clone()).collect::<Vec<_>>();
        assert!(names().contains(&"presethang-test: hashing victory.exe".to_string()));
        drop(b);
        assert!(!names().iter().any(|w| w.contains("hashing victory.exe")), "a finished step is not reported");
        drop(a);
        assert!(!names().iter().any(|w| w.starts_with("presethang-test")));
    }

    #[test]
    fn sizes_read_as_plain_words() {
        assert_eq!(size(21_617_664), "21 MB");
        assert_eq!(size(640 * 1024), "640 KB");
    }
}

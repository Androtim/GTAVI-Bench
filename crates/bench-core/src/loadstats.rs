// SPDX-License-Identifier: GPL-3.0-or-later
//! Learned loading times (owner, 2026-12-05: a MiniVI short run showed 363 s at its start and took
//! 241 s: the whole excess came from the fixed loading defaults used for a port with no history).
//! Every run that reaches the world records how long the title screen and the world load took, with
//! the port's name, in `<tool home>\cache\load-stats.json`. The next run's estimate starts from this
//! port's own record (the median of its last [`LAYER_RUNS`]), or from every other port's records on
//! this machine (the median per phase), and only when nothing at all is recorded from the fixed
//! defaults of [`crate::status::Typical`].

use serde::{Deserialize, Serialize};
use std::path::Path;

use crate::warmstats::Basis;

pub const SCHEMA: &str = "gtavi-bench/load-stats/1";
/// Records kept (all ports together; newest last).
pub const KEEP: usize = 60;
/// Of one port, at most this many of its newest records make its median.
pub const LAYER_RUNS: usize = 5;

/// One run's loading.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct LoadRecord {
    /// Host epoch of the world's first frame.
    pub at: f64,
    /// The port's profile id.
    pub layer: String,
    /// Launch to the title screen shown.
    pub title_s: f64,
    /// Title screen shown to the first world frame.
    pub world_s: f64,
}

/// What the loading is expected to take.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LoadExpectation {
    pub title_s: f64,
    pub world_s: f64,
    /// `ThisLayer` or `OtherLayers` (never `Default`: nothing recorded gives no expectation).
    pub basis: Basis,
    pub runs: usize,
}

fn median(mut v: Vec<f64>) -> Option<f64> {
    v.retain(|x| x.is_finite());
    if v.is_empty() {
        return None;
    }
    v.sort_by(|a, b| a.total_cmp(b));
    let n = v.len();
    Some(if n % 2 == 1 { v[n / 2] } else { 0.5 * (v[n / 2 - 1] + v[n / 2]) })
}

/// The learned loading times (`load-stats.json`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct LoadStats {
    #[serde(default)]
    pub schema: String,
    /// Newest last.
    #[serde(default)]
    pub loads: Vec<LoadRecord>,
}

impl LoadStats {
    /// The file's records; empty when it is missing or unreadable (a run never fails for it).
    pub fn load(path: &Path) -> LoadStats {
        std::fs::read_to_string(path).ok().and_then(|t| serde_json::from_str::<LoadStats>(&t).ok()).unwrap_or_default()
    }

    /// Write the file (through a temporary file in the same folder, then a rename).
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(d) = path.parent() {
            std::fs::create_dir_all(d)?;
        }
        let mut me = self.clone();
        me.schema = SCHEMA.into();
        let text = serde_json::to_string_pretty(&me).map_err(std::io::Error::other)?;
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, text)?;
        std::fs::rename(&tmp, path)
    }

    /// Add a run (not a negative or non-finite one); the oldest beyond [`KEEP`] are dropped.
    pub fn add(&mut self, rec: LoadRecord) {
        if !(rec.title_s.is_finite() && rec.world_s.is_finite() && rec.title_s >= 0.0 && rec.world_s >= 0.0) {
            return;
        }
        self.loads.push(rec);
        if self.loads.len() > KEEP {
            let extra = self.loads.len() - KEEP;
            self.loads.drain(..extra);
        }
    }

    /// What the loading of `layer` is expected to take: its own newest runs, else every other
    /// port's (the median per phase), else None (the caller's fixed defaults).
    pub fn expect(&self, layer: &str) -> Option<LoadExpectation> {
        let mine: Vec<&LoadRecord> = self.loads.iter().filter(|r| r.layer == layer).collect();
        let (recs, basis): (Vec<&LoadRecord>, Basis) = if mine.is_empty() {
            (self.loads.iter().collect(), Basis::OtherLayers)
        } else {
            (mine[mine.len().saturating_sub(LAYER_RUNS)..].to_vec(), Basis::ThisLayer)
        };
        Some(LoadExpectation {
            title_s: median(recs.iter().map(|r| r.title_s).collect())?,
            world_s: median(recs.iter().map(|r| r.world_s).collect())?,
            basis,
            runs: recs.len(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(layer: &str, title: f64, world: f64) -> LoadRecord {
        LoadRecord { at: 1.0, layer: layer.into(), title_s: title, world_s: world }
    }

    #[test]
    fn nothing_recorded_gives_no_expectation_and_other_ports_stand_in() {
        let dir = std::env::temp_dir().join(format!("gtavi-bench-loadstats-{}", std::process::id()));
        let path = dir.join("cache").join("load-stats.json");
        let _ = std::fs::remove_dir_all(&dir);
        let mut s = LoadStats::load(&path);
        assert_eq!(s.expect("minivi"), None, "no history anywhere: the caller's defaults");
        s.add(rec("longroad", 28.0, 46.0));
        s.add(rec("mandy", 23.0, 62.0));
        s.add(rec("arbor", 32.0, 52.0));
        s.save(&path).unwrap();
        let back = LoadStats::load(&path);
        assert_eq!(back.schema, SCHEMA);
        assert_eq!(back.loads, s.loads);
        // a port's first run: the median of what the others recorded, per phase
        let e = back.expect("minivi").unwrap();
        assert_eq!((e.title_s, e.world_s, e.basis, e.runs), (28.0, 52.0, Basis::OtherLayers, 3));
        // its own history wins, and only its newest runs count
        let mut s = back;
        s.add(rec("minivi", 22.0, 39.0));
        let e = s.expect("minivi").unwrap();
        assert_eq!((e.title_s, e.world_s, e.basis, e.runs), (22.0, 39.0, Basis::ThisLayer, 1));
        for i in 0..8 {
            s.add(rec("minivi", 20.0 + i as f64, 30.0));
        }
        assert_eq!(s.expect("minivi").unwrap().title_s, 25.0, "the median of the newest five, 23 to 27");
        // bad values are dropped, at most KEEP kept, an unreadable file is an empty record
        let n = s.loads.len();
        s.add(rec("x", f64::NAN, 1.0));
        s.add(rec("x", -1.0, 1.0));
        assert_eq!(s.loads.len(), n);
        for _ in 0..100 {
            s.add(rec("x", 1.0, 1.0));
        }
        assert_eq!(s.loads.len(), KEEP);
        std::fs::write(&path, "not json").unwrap();
        assert_eq!(LoadStats::load(&path), LoadStats::default());
        let _ = std::fs::remove_dir_all(&dir);
    }
}

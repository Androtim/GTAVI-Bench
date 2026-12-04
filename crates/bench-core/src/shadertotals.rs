// SPDX-License-Identifier: GPL-3.0-or-later
//! How many shaders a game build has, remembered per game executable hash, so a precompile whose
//! layer prints only a running count ("12000 shaders in the cache, 31 s") can still show a real
//! percentage and a time left (owner, 2026-12-04). The total is a property of the game, not of
//! the layer: it is learned from each finished precompile (translated + untranslated) and kept in
//! Bench's app cache. The layer's earlier duration curve (count against seconds) gives the ETA.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// Totals known without a run: (SHA-256 of game_scarlett_master.exe, shaders in total). v1.0.2.1
/// (F:\GTAVI-Game): hitman-v7's own run, "25769 shaders in the cache, 216 do not translate".
pub const SEED: &[(&str, u64)] = &[("e95020b2fa4a721db3df59fdecf75621730ac559d8835252f6c3b658d5a08993", 25985)];

/// Of those, the shaders that never translate (no file is written for them): (game exe hash, count).
pub const SEED_UNTRANSLATED: &[(&str, u64)] = &[("e95020b2fa4a721db3df59fdecf75621730ac559d8835252f6c3b658d5a08993", 216)];

/// What one layer's finished precompile looked like.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Run {
    pub seconds: f64,
    /// (seconds on the layer's clock, shaders counted), as the layer printed them
    pub curve: Vec<(f64, u64)>,
    /// This layer's own count of shaders that do not translate (longroad 209 where hitman-v7 has
    /// 216: the files it writes are the game's total less these).
    #[serde(default)]
    pub untranslated: Option<u64>,
    /// The pipeline sub-step of its preload: seconds and pipelines made (for the weights and the
    /// time left of the next preload's sub-steps).
    #[serde(default)]
    pub pipelines_s: Option<f64>,
    #[serde(default)]
    pub pipelines: Option<u64>,
    #[serde(default)]
    pub library_s: Option<f64>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Entry {
    pub total: u64,
    /// of the total, those that never translate (no file in the cache); 0: not recorded
    #[serde(default)]
    pub untranslated: u64,
    /// per layer id: its latest finished run
    #[serde(default)]
    pub runs: BTreeMap<String, Run>,
}

/// What a running precompile is held against.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Expect {
    pub total: u64,
    /// of the total, the shaders that never translate (no file in the cache)
    #[serde(default)]
    pub untranslated: u64,
    /// the same layer's earlier curve (empty: none)
    pub curve: Vec<(f64, u64)>,
    pub seconds: Option<f64>,
    /// this layer's own untranslated count, where it finished a translation before
    #[serde(default)]
    pub layer_untranslated: Option<u64>,
    /// this layer's previous pipeline sub-step: seconds and pipelines made; its library seconds
    #[serde(default)]
    pub pipelines_s: Option<f64>,
    #[serde(default)]
    pub pipelines: Option<u64>,
    #[serde(default)]
    pub library_s: Option<f64>,
}

/// The file's content: game exe hash -> entry.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Store {
    #[serde(default)]
    pub builds: BTreeMap<String, Entry>,
}

impl Store {
    pub fn parse(text: &str) -> Store {
        serde_json::from_str(text).unwrap_or_default()
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_default()
    }

    /// The total of this game build (a recorded one wins over the seed) with the layer's own
    /// earlier curve where there is one. None: this build's total is not known.
    pub fn expect(&self, game_sha: &str, layer: &str) -> Option<Expect> {
        let sha = game_sha.trim().to_ascii_lowercase();
        let e = self.builds.get(&sha);
        let total = e.map(|e| e.total).filter(|t| *t > 0).or_else(|| SEED.iter().find(|s| s.0 == sha).map(|s| s.1))?;
        let any = e.and_then(|e| e.runs.get(layer));
        let run = any.filter(|r| r.curve.len() >= 2 && r.seconds > 0.0);
        let untranslated = e.map(|e| e.untranslated).filter(|u| *u > 0).or_else(|| SEED_UNTRANSLATED.iter().find(|s| s.0 == sha).map(|s| s.1)).unwrap_or(0).min(total);
        Some(Expect { total, untranslated, curve: run.map(|r| r.curve.clone()).unwrap_or_default(), seconds: run.map(|r| r.seconds),
                      layer_untranslated: any.and_then(|r| r.untranslated).map(|u| u.min(total)),
                      pipelines_s: any.and_then(|r| r.pipelines_s).filter(|s| *s > 0.0), pipelines: any.and_then(|r| r.pipelines),
                      library_s: any.and_then(|r| r.library_s) })
    }

    /// A finished precompile: its total (translated + untranslated), duration and curve.
    pub fn record(&mut self, game_sha: &str, layer: &str, total: u64, seconds: f64, curve: Vec<(f64, u64)>) {
        if total == 0 || game_sha.trim().is_empty() {
            return;
        }
        let e = self.builds.entry(game_sha.trim().to_ascii_lowercase()).or_default();
        e.total = total;
        // the sub-steps recorded before are kept ([`Store::record_steps`])
        let old = e.runs.remove(layer).unwrap_or_default();
        e.runs.insert(layer.to_string(), Run { seconds, curve, ..old });
    }

    /// What one finished preload of this layer showed beside the translation: its own untranslated
    /// count, the pipeline sub-step (seconds, pipelines made) and the library's seconds. Only the
    /// values given change.
    pub fn record_steps(&mut self, game_sha: &str, layer: &str, untranslated: Option<u64>, pipelines_s: Option<f64>, pipelines: Option<u64>,
                        library_s: Option<f64>) {
        if game_sha.trim().is_empty() || (untranslated.is_none() && pipelines_s.is_none() && library_s.is_none()) {
            return;
        }
        let r = self.builds.entry(game_sha.trim().to_ascii_lowercase()).or_default().runs.entry(layer.to_string()).or_default();
        if untranslated.is_some() {
            r.untranslated = untranslated;
        }
        if pipelines_s.is_some() {
            r.pipelines_s = pipelines_s;
            r.pipelines = pipelines;
        }
        if library_s.is_some() {
            r.library_s = library_s;
        }
    }
}

impl Expect {
    /// The shaders that write a file into the cache (the whole total less those that never
    /// translate: this layer's own count where known, else the build's).
    pub fn translatable(&self) -> u64 {
        self.total.saturating_sub(self.layer_untranslated.unwrap_or(self.untranslated))
    }
}

impl Store {
    /// Remembers how many of a build's shaders never translate (from a finished precompile).
    pub fn set_untranslated(&mut self, game_sha: &str, untranslated: u64) {
        if let Some(e) = self.builds.get_mut(&game_sha.trim().to_ascii_lowercase()) {
            e.untranslated = untranslated;
        }
    }
}

/// Seconds the earlier run took to reach `count` shaders (linear between its samples).
pub fn curve_time(curve: &[(f64, u64)], count: u64) -> Option<f64> {
    let first = curve.first()?;
    if count <= first.1 {
        return Some(if first.1 == 0 { first.0 } else { first.0 * count as f64 / first.1 as f64 });
    }
    for w in curve.windows(2) {
        let ((t0, c0), (t1, c1)) = (w[0], w[1]);
        if count <= c1 {
            return Some(if c1 == c0 { t1 } else { t0 + (t1 - t0) * (count - c0) as f64 / (c1 - c0) as f64 });
        }
    }
    curve.last().map(|l| l.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHA: &str = "e95020b2fa4a721db3df59fdecf75621730ac559d8835252f6c3b658d5a08993";

    #[test]
    fn the_seed_knows_the_current_build() {
        let s = Store::default();
        let e = s.expect(SHA, "hitman-v7").unwrap();
        assert_eq!((e.total, e.curve.len()), (25985, 0));
        assert_eq!(e.translatable(), 25769);
        assert!(s.expect("00", "hitman-v7").is_none());
    }

    #[test]
    fn a_finished_run_is_kept_per_build_and_layer() {
        let mut s = Store::default();
        s.record(&SHA.to_uppercase(), "hitman-v7", 26000, 174.3, vec![(77.0, 1000), (172.0, 25000)]);
        let again = Store::parse(&s.to_json());
        let e = again.expect(SHA, "hitman-v7").unwrap();
        assert_eq!(e.total, 26000);
        assert_eq!(e.seconds, Some(174.3));
        assert_eq!(e.curve.len(), 2);
        // another layer: the total of the game, but no curve
        let o = again.expect(SHA, "other").unwrap();
        assert_eq!((o.total, o.curve.len()), (26000, 0));
        assert!(Store::parse("not json").builds.is_empty());
    }

    #[test]
    fn a_layers_own_untranslated_count_and_sub_steps_are_kept() {
        let mut s = Store::default();
        // longroad's preload: 25,776 translated, 209 do not; 83,553 pipelines in 2240 s, library 40 s
        s.record_steps(SHA, "longroad", Some(209), Some(2240.0), Some(83553), Some(40.0));
        s.record(SHA, "longroad", 25985, 156.0, vec![(7.0, 1000), (156.0, 25776)]);
        let again = Store::parse(&s.to_json());
        let e = again.expect(SHA, "longroad").unwrap();
        assert_eq!((e.layer_untranslated, e.pipelines_s, e.pipelines, e.library_s), (Some(209), Some(2240.0), Some(83553), Some(40.0)));
        assert_eq!(e.translatable(), 25776, "the layer's own count, not the build's 216");
        assert_eq!(again.expect(SHA, "hitman-v7").unwrap().translatable(), 25769);
        // a later translation-only run keeps the pipeline step it did not run
        let mut s2 = again.clone();
        s2.record(SHA, "longroad", 25985, 150.0, vec![(7.0, 1000), (150.0, 25776)]);
        s2.record_steps(SHA, "longroad", Some(209), None, None, None);
        let e = s2.expect(SHA, "longroad").unwrap();
        assert_eq!((e.seconds, e.pipelines_s), (Some(150.0), Some(2240.0)));
        // an older file without these fields still reads
        let old = r#"{"builds": {"e95020b2fa4a721db3df59fdecf75621730ac559d8835252f6c3b658d5a08993": {"total": 25985, "runs": {"x": {"seconds": 1.0, "curve": [[1.0, 1], [2.0, 2]]}}}}}"#;
        assert_eq!(Store::parse(old).expect(SHA, "x").unwrap().pipelines_s, None);
    }

    #[test]
    fn the_curve_is_read_linearly() {
        let c = [(77.0, 1000), (79.0, 2000), (171.0, 24000), (172.0, 25000)];
        assert_eq!(curve_time(&c, 2000), Some(79.0));
        assert_eq!(curve_time(&c, 1500), Some(78.0));
        assert_eq!(curve_time(&c, 500), Some(38.5));
        assert_eq!(curve_time(&c, 30000), Some(172.0));
        assert_eq!(curve_time(&[], 5), None);
    }
}

// SPDX-License-Identifier: GPL-3.0-or-later
//! How many shaders a game build has, remembered per game executable hash, so a precompile whose
//! layer prints only a running count ("12000 shaders in the cache, 31 s") can still show a real
//! percentage and a time left (owner, 2026-12-04). The total is a property of the game, not of
//! the port: it is learned from each finished precompile (translated + untranslated) and kept in
//! Bench's app cache. The port's earlier duration curve (count against seconds) gives the ETA.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// Totals known without a run: (SHA-256 of game_scarlett_master.exe, shaders in total). v1.0.2.1
/// (F:\GTAVI-Game): hitman-v7's own run, "25769 shaders in the cache, 216 do not translate".
pub const SEED: &[(&str, u64)] = &[("e95020b2fa4a721db3df59fdecf75621730ac559d8835252f6c3b658d5a08993", 25985)];

/// Of those, the shaders that never translate (no file is written for them): (game exe hash, count).
pub const SEED_UNTRANSLATED: &[(&str, u64)] = &[("e95020b2fa4a721db3df59fdecf75621730ac559d8835252f6c3b658d5a08993", 216)];

/// What one port's finished precompile looked like.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Run {
    pub seconds: f64,
    /// (seconds on the port's clock, shaders counted), as the port printed them
    pub curve: Vec<(f64, u64)>,
    /// This port's own count of shaders that do not translate (longroad 209 where hitman-v7 has
    /// 216: the files it writes are the game's total less these).
    #[serde(default)]
    pub untranslated: Option<u64>,
    /// The pipeline sub-step of its preload: seconds and pipelines made (for the weights and the
    /// time left of the next preload's sub-steps).
    #[serde(default)]
    pub pipelines_s: Option<f64>,
    #[serde(default)]
    pub pipelines: Option<u64>,
    /// The processes it made them in (its plan line's "J processes"; None: not recorded, a preload
    /// before 1.0.12 with the port's own default).
    #[serde(default)]
    pub pipelines_jobs: Option<u32>,
    #[serde(default)]
    pub library_s: Option<f64>,
    /// The translation started from an empty (or nearly empty) cache: its length is a cold
    /// translation's. None: not recorded (older files; [`Run::is_cold`] reads the curve).
    #[serde(default)]
    pub cold: Option<bool>,
    /// Shaders that run translated itself (its count less the files already in the cache).
    #[serde(default)]
    pub translated: Option<u64>,
}

/// A translation faster than this (shaders per second, after its first count) read files already
/// in the cache: hitman-v7's 2026-12-04 record counted 24,769 shaders in 12 s (2,064/s) after 65 s
/// of reading the game, ReVIctory's 24,982 in 4 s, where a cold longroad translates about 180/s.
pub const CACHED_RATE: f64 = 1000.0;

/// A cold translation's seconds per shader when no cold run of this game build is known: longroad,
/// 2026-12-04, 25,776 shaders in 145 s and 156 s (Ryzen desktop, RTX 5070 Ti), rounded up.
pub const DEFAULT_S_PER_SHADER: f64 = 150.0 / 25776.0;

impl Run {
    /// A cold translation: recorded as such, else (older records) a curve whose pace after its
    /// first count is a translation's, not a read of cached files.
    pub fn is_cold(&self) -> bool {
        if let Some(c) = self.cold {
            return c;
        }
        match (self.curve.first(), self.curve.last()) {
            (Some(a), Some(b)) if b.1 > a.1 && self.curve.len() >= 2 => {
                let dt = (b.0 - a.0).max(0.5);
                ((b.1 - a.1) as f64 / dt) < CACHED_RATE
            }
            _ => false,
        }
    }

    /// Seconds per shader translated, for a cold run.
    pub fn s_per_shader(&self) -> Option<f64> {
        let n = self.translated.or_else(|| self.curve.last().map(|c| c.1)).filter(|n| *n > 0)?;
        (self.seconds > 0.0 && self.is_cold()).then(|| self.seconds / n as f64)
    }
}

/// What a translation of `to_translate` shaders is expected to take before it starts.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Prior {
    pub seconds: f64,
    /// "this-layer" (its own last cold translation), "other-layers" (the median pace of other
    /// layers' cold ones), "default" ([`DEFAULT_S_PER_SHADER`]), "nothing-to-translate"
    pub basis: String,
    pub to_translate: u64,
    /// Seconds per shader used.
    pub s_per_shader: f64,
    /// Layers whose runs were left out: not cold (they read a full cache).
    #[serde(default)]
    pub excluded: Vec<String>,
    /// Of `seconds`, the time this port spends reading the game before its first count, whatever
    /// the cache holds: its own last run over a full cache, the time to that run's first count
    /// (hitman-v7, 2026-12-04 16:45: 78 s of reading, then 25,769 shaders counted in 10 s, all of
    /// them already in the cache). 0: not known (no run of this port, or its last run was cold:
    /// a cold pace includes the reading).
    #[serde(default)]
    pub read_s: f64,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Entry {
    pub total: u64,
    /// of the total, those that never translate (no file in the cache); 0: not recorded
    #[serde(default)]
    pub untranslated: u64,
    /// per port id: its latest finished run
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
    /// the same port's earlier curve (empty: none)
    pub curve: Vec<(f64, u64)>,
    pub seconds: Option<f64>,
    /// this port's own untranslated count, where it finished a translation before
    #[serde(default)]
    pub layer_untranslated: Option<u64>,
    /// this port's previous pipeline sub-step: seconds and pipelines made; its library seconds
    #[serde(default)]
    pub pipelines_s: Option<f64>,
    #[serde(default)]
    pub pipelines: Option<u64>,
    /// The processes that sub-step ran in (None: not recorded; [`Expect::scale_pipelines_to`]).
    #[serde(default)]
    pub pipelines_jobs: Option<u32>,
    #[serde(default)]
    pub library_s: Option<f64>,
    /// What the whole translation is expected to take before it starts ([`Store::prior`]): the
    /// time left before the first count, and the floor of the rough pace estimate after it.
    #[serde(default)]
    pub prior_s: Option<f64>,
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

    /// The total of this game build (a recorded one wins over the seed) with the port's own
    /// earlier curve where there is one. None: this build's total is not known.
    pub fn expect(&self, game_sha: &str, layer: &str) -> Option<Expect> {
        let sha = game_sha.trim().to_ascii_lowercase();
        let e = self.builds.get(&sha);
        let total = e.map(|e| e.total).filter(|t| *t > 0).or_else(|| SEED.iter().find(|s| s.0 == sha).map(|s| s.1))?;
        let any = e.and_then(|e| e.runs.get(layer));
        // a run that read a full cache is no translation's curve (hitman-v7's 77 s record)
        let run = any.filter(|r| r.curve.len() >= 2 && r.seconds > 0.0 && r.is_cold());
        let untranslated = e.map(|e| e.untranslated).filter(|u| *u > 0).or_else(|| SEED_UNTRANSLATED.iter().find(|s| s.0 == sha).map(|s| s.1)).unwrap_or(0).min(total);
        Some(Expect { total, untranslated, curve: run.map(|r| r.curve.clone()).unwrap_or_default(), seconds: run.map(|r| r.seconds),
                      layer_untranslated: any.and_then(|r| r.untranslated).map(|u| u.min(total)),
                      pipelines_s: any.and_then(|r| r.pipelines_s).filter(|s| *s > 0.0), pipelines: any.and_then(|r| r.pipelines),
                      pipelines_jobs: any.and_then(|r| r.pipelines_jobs),
                      library_s: any.and_then(|r| r.library_s), prior_s: None })
    }

    /// What translating `to_translate` shaders of this game build is expected to take: this
    /// layer's own last cold translation's pace, else the median pace of other layers' cold ones,
    /// else [`DEFAULT_S_PER_SHADER`]. Runs that read a full cache are never used for the pace; this
    /// layer's own one gives the time it reads the game before translating ([`Prior::read_s`]), so
    /// a cache that lacks only a few shaders is not expected to take a fraction of a second (the
    /// 2026-12-04 16:45 run said "about 1 s left" for 78 s).
    pub fn prior(&self, game_sha: &str, layer: &str, to_translate: u64) -> Prior {
        let sha = game_sha.trim().to_ascii_lowercase();
        let runs = self.builds.get(&sha).map(|e| &e.runs);
        let excluded: Vec<String> = runs.into_iter().flatten().filter(|(_, r)| !r.is_cold()).map(|(k, _)| k.clone()).collect();
        let own = runs.and_then(|r| r.get(layer)).and_then(Run::s_per_shader);
        let (rate, basis) = match own {
            Some(r) => (r, "this-layer"),
            None => {
                let mut v: Vec<f64> = runs.into_iter().flatten().filter(|(k, _)| k.as_str() != layer).filter_map(|(_, r)| r.s_per_shader()).collect();
                v.sort_by(|a, b| a.total_cmp(b));
                match v.len() {
                    0 => (DEFAULT_S_PER_SHADER, "default"),
                    n if n % 2 == 1 => (v[n / 2], "other-layers"),
                    n => ((v[n / 2 - 1] + v[n / 2]) / 2.0, "other-layers"),
                }
            }
        };
        let basis = if to_translate == 0 { "nothing-to-translate" } else { basis };
        let read_s = runs.and_then(|r| r.get(layer)).filter(|r| !r.is_cold()).and_then(|r| r.curve.first()).map(|c| c.0)
            .filter(|s| s.is_finite() && *s > 0.0).unwrap_or(0.0);
        Prior { seconds: read_s + rate * to_translate as f64, basis: basis.into(), to_translate, s_per_shader: rate, excluded, read_s }
    }

    /// Whether a finished translation was cold, and how many shaders it translated itself.
    pub fn record_cold(&mut self, game_sha: &str, layer: &str, cold: bool, translated: Option<u64>) {
        if let Some(r) = self.builds.get_mut(&game_sha.trim().to_ascii_lowercase()).and_then(|e| e.runs.get_mut(layer)) {
            r.cold = Some(cold);
            r.translated = translated;
        }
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
        // the cold flag belongs to the run it was recorded with ([`Store::record_cold`])
        e.runs.insert(layer.to_string(), Run { seconds, curve, cold: None, translated: None, ..old });
    }

    /// What one finished preload of this port showed beside the translation: its own untranslated
    /// count, the pipeline sub-step (seconds, pipelines made) and the library's seconds. Only the
    /// values given change.
    pub fn record_steps(&mut self, game_sha: &str, layer: &str, untranslated: Option<u64>, pipelines_s: Option<f64>, pipelines: Option<u64>,
                        library_s: Option<f64>) {
        self.record_steps_jobs(game_sha, layer, untranslated, pipelines_s, pipelines, None, library_s);
    }

    /// [`Store::record_steps`] with the processes the pipelines were made in.
    #[allow(clippy::too_many_arguments)]
    pub fn record_steps_jobs(&mut self, game_sha: &str, layer: &str, untranslated: Option<u64>, pipelines_s: Option<f64>, pipelines: Option<u64>,
                             pipelines_jobs: Option<u32>, library_s: Option<f64>) {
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
            r.pipelines_jobs = pipelines_jobs;
        }
        if library_s.is_some() {
            r.library_s = library_s;
        }
    }
}

impl Expect {
    /// The pipeline sub-step's expected length for a preload capped to `now` jobs (1.0.12): the
    /// earlier one scaled by its jobs over these ([`crate::preloadcap::pipeline_scale`]).
    pub fn scale_pipelines_to(&mut self, now: u32, logical: u32) {
        if let Some(s) = self.pipelines_s {
            self.pipelines_s = Some(s * crate::preloadcap::pipeline_scale(self.pipelines_jobs, now, logical));
            self.pipelines_jobs = Some(now);
        }
    }

    /// The shaders that write a file into the cache (the whole total less those that never
    /// translate: this port's own count where known, else the build's).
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
        // another port: the total of the game, but no curve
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
        assert_eq!(e.translatable(), 25776, "the port's own count, not the build's 216");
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

    /// The 2026-12-04 records in shader-totals.json: hitman-v7 and ReVIctory read a full cache
    /// (their counts ran at 2,000+ shaders/s), longroad translated cold.
    fn hitman_cached() -> Vec<(f64, u64)> {
        vec![(65.0, 1000), (66.0, 5000), (70.0, 14000), (74.0, 22000), (77.0, 25769)]
    }
    fn longroad_cold() -> Vec<(f64, u64)> {
        vec![(5.0, 1000), (13.0, 5000), (29.0, 14000), (55.0, 22000), (98.0, 23000), (139.0, 24000), (145.0, 25776)]
    }

    #[test]
    fn a_curve_recorded_over_a_full_cache_is_not_a_cold_translation() {
        let mut s = Store::default();
        s.record(SHA, "hitman-v7", 25985, 77.0, hitman_cached());
        s.record(SHA, "revictory", 25985, 84.0, vec![(80.0, 1000), (82.0, 15000), (84.0, 25982)]);
        assert!(!s.builds[SHA].runs["hitman-v7"].is_cold() && !s.builds[SHA].runs["revictory"].is_cold());
        // its own degenerate curve is not used for the time left
        assert!(s.expect(SHA, "hitman-v7").unwrap().curve.is_empty());
        // no cold run anywhere: the shipped pace, ~150 s for the whole translation
        let p = s.prior(SHA, "longroad", 25776);
        assert_eq!(p.basis, "default");
        assert!((p.seconds - 150.0).abs() < 0.01, "{p:?}");
        assert_eq!(p.excluded, vec!["hitman-v7".to_string(), "revictory".to_string()]);
        // nothing left to translate
        assert_eq!(s.prior(SHA, "longroad", 0).seconds, 0.0);
    }

    #[test]
    fn a_cold_run_gives_the_prior_this_layer_first_then_other_layers_scaled() {
        let mut s = Store::default();
        s.record(SHA, "hitman-v7", 25985, 77.0, hitman_cached());
        s.record(SHA, "longroad", 25985, 145.0, longroad_cold());
        s.record_cold(SHA, "longroad", true, Some(25776));
        let again = Store::parse(&s.to_json());
        assert!(again.builds[SHA].runs["longroad"].is_cold());
        let own = again.prior(SHA, "longroad", 25776);
        assert_eq!(own.basis, "this-layer");
        assert!((own.seconds - 145.0).abs() < 0.01);
        // another layer: longroad's cold pace, scaled by what it has to translate
        let other = again.prior(SHA, "darner", 12888);
        assert_eq!(other.basis, "other-layers");
        assert!((other.seconds - 72.5).abs() < 0.01, "{other:?}");
        // a later run over a full cache is recorded as not cold: it is no prior any more
        let mut s2 = again.clone();
        s2.record(SHA, "longroad", 25985, 20.0, vec![(2.0, 1000), (20.0, 25776)]);
        s2.record_cold(SHA, "longroad", false, Some(0));
        assert_eq!(s2.prior(SHA, "longroad", 25776).basis, "default");
        // an older record without the flag: read from its curve (longroad's is a translation's)
        let old = r#"{"builds": {"e95020b2fa4a721db3df59fdecf75621730ac559d8835252f6c3b658d5a08993": {"total": 25985, "runs": {"longroad": {"seconds": 145.0, "curve": [[5.0, 1000], [145.0, 25776]]}}}}}"#;
        assert_eq!(Store::parse(old).prior(SHA, "longroad", 25776).basis, "this-layer");
    }

    #[test]
    fn a_port_that_reads_the_game_first_is_never_expected_to_take_a_second() {
        // the 2026-12-04 16:45 hitman-v7 run: its earlier run read a full cache (first count at
        // 65 s), this cache lacked 5 shaders: the prior was 0.028 s ("about 1 s left" for 78 s)
        let mut s = Store::default();
        s.record(SHA, "hitman-v7", 25985, 77.0, hitman_cached());
        s.record_cold(SHA, "hitman-v7", false, Some(0));
        s.record(SHA, "longroad", 25985, 145.0, longroad_cold());
        s.record_cold(SHA, "longroad", true, Some(25776));
        let p = s.prior(SHA, "hitman-v7", 5);
        assert_eq!((p.basis.as_str(), p.read_s), ("other-layers", 65.0));
        assert!(p.seconds > 65.0 && p.seconds < 66.0, "{p:?}");
        // nothing to translate: still the reading
        assert_eq!(s.prior(SHA, "hitman-v7", 0).seconds, 65.0);
        // a cache it cannot reuse: the reading and the whole translation at the cold pace
        let full = s.prior(SHA, "hitman-v7", 25769);
        assert!((full.seconds - (65.0 + 145.0 * 25769.0 / 25776.0)).abs() < 0.1, "{full:?}");
        // a cold run's pace already holds its reading
        assert_eq!(s.prior(SHA, "longroad", 25776).read_s, 0.0);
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

    #[test]
    fn the_pipeline_step_is_expected_to_take_longer_with_fewer_jobs() {
        let sha = "e95020b2fa4a721db3df59fdecf75621730ac559d8835252f6c3b658d5a08993";
        let mut st = Store::default();
        // a preload before 1.0.12: 23 processes on 24 threads (no jobs recorded), 1200 s of pipelines
        st.record_steps(sha, "victory-locked", None, Some(1200.0), Some(88825), None);
        let mut e = st.expect(sha, "victory-locked").unwrap();
        assert_eq!(e.pipelines_jobs, None);
        e.scale_pipelines_to(12, 24);
        assert!((e.pipelines_s.unwrap() - 1200.0 * 23.0 / 12.0).abs() < 1e-6);
        // recorded with its jobs: the same jobs keep the same length
        st.record_steps_jobs(sha, "victory-locked", None, Some(2300.0), Some(88825), Some(12), None);
        let mut e = st.expect(sha, "victory-locked").unwrap();
        e.scale_pipelines_to(12, 24);
        assert!((e.pipelines_s.unwrap() - 2300.0).abs() < 1e-6);
    }
}

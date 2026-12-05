// SPDX-License-Identifier: GPL-3.0-or-later
//! Learned shader warm-up lengths (owner, 2026-12-04: the "warming shaders" estimate swung from
//! 9 min to 15, 30, 1 h, 17, 25 and 5 min: "you need to work on a good estimation"). Every warm-up
//! pass records how long it took, per game build and path, with the port's name, in
//! `<tool home>\cache\warmup-stats.json`. The next warm-up's estimate starts from this port's own
//! record (the median of its last [`KEEP`]), or from other ports' records for the same game build
//! and path, or from the shipped default ([`DEFAULT_SETTLE_S`], [`DEFAULT_AFTER_EXTRA_S`]).
//!
//! A warm-up is split where its length varies for different reasons: the settle (first world frame
//! to ready: the compile backlog of the first view, by far the most variable part, 18 s to 368 s in
//! the 2026-12-04 runs) and after ready (the camera setup, streaming gates, the route and the wait
//! for the last compiles). The route's own length is known from the path, so what is learned after
//! ready is what came on top of it ([`Expectation::after_extra_s`]): a path that changes length
//! keeps a valid record.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;

pub const SCHEMA: &str = "gtavi-bench/warmup-stats/1";
/// Records kept per game build and path (all ports together; newest last).
pub const KEEP: usize = 24;
/// Of one port, at most this many of its newest records make its median.
pub const LAYER_RUNS: usize = 5;
/// The shipped settle (first world frame to ready) for a warm-up never seen: the median of the
/// 2026-12-04 measured warm-ups of game build 1.0.2.1 on the standard path (longroad 18 s,
/// HITMAN-V7 110 s, ReVIctory 282 s, Darner 368 s: median 196 s), rounded.
pub const DEFAULT_SETTLE_S: f64 = 200.0;
/// The shipped time on top of the route after ready (the camera setup: Darner's took 45 s on
/// 2026-12-04; streaming gates; the last compiles).
pub const DEFAULT_AFTER_EXTRA_S: f64 = 60.0;

/// One finished warm-up pass.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct WarmRecord {
    /// Host epoch of its end.
    pub at: f64,
    /// The port's profile id ("darner", "victory", ...).
    pub layer: String,
    /// First world frame to ready.
    pub settle_s: f64,
    /// Ready to the end (camera setup, gates, route, drain).
    pub after_ready_s: f64,
    /// The route's planned length (pin offset and timeline) in that pass.
    pub route_s: f64,
    /// First world frame to the end.
    pub duration_s: f64,
    /// The wait for the last compiles after the route.
    #[serde(default)]
    pub drain_s: Option<f64>,
    #[serde(default)]
    pub drained: Option<bool>,
    /// Pipelines made from the first world frame to the end, where the port counts them.
    #[serde(default)]
    pub made: Option<f64>,
    /// The most pipelines being made at once.
    #[serde(default)]
    pub max_queue: Option<f64>,
    /// The pass ran with shortened waits (`warmskip`: capped world settle, halved settles, still
    /// shots ended early): its lengths are the ones to expect from a pass that does so too.
    #[serde(default)]
    pub shortened: bool,
    /// Seconds of the route's planned length that pass skipped (settles halved, still shots ended
    /// early); `route_s` is the planned length less this.
    #[serde(default)]
    pub route_saved_s: f64,
    /// The game's window to its first world frame (title screen and loading), for TOTAL TIME
    /// LEFT before the world (None: older records).
    #[serde(default)]
    pub load_s: Option<f64>,
    /// The pass translated the shaders it used in the game (1.0.17: no whole-game translation
    /// before the launch). None: an older record, whose port may have translated every shader
    /// before the launch, so its settle had no translation in it.
    #[serde(default)]
    pub translated_in_game: Option<bool>,
}

/// What translating the route's shaders in the game adds to a warm-up's settle when the records
/// behind the estimate are older ones (1.0.17), made after a whole-game translation before the
/// launch: the route uses about 2,000 to 4,000 of the game's 25,770 shaders (Arbor-mix,
/// 2026-12-05: 3,969 "shader translated" lines in run 114737), and the whole game translated in
/// 73 to 174 s before the launch, so the route's share is about 4,000 / 25,770 of about 120 s.
/// A rounded guess; the first 1.0.17 warm-up of a port replaces it with its own record.
pub const IN_GAME_TRANSLATION_ALLOWANCE_S: f64 = 20.0;

/// Where an expectation comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Basis {
    /// No warm-up of this game build and path recorded: the shipped default.
    #[default]
    Default,
    /// Other ports' warm-ups of this game build and path.
    OtherLayers,
    /// This port's own earlier warm-ups.
    ThisLayer,
}

/// What a warm-up is expected to take.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Expectation {
    /// First world frame to ready.
    pub settle_s: f64,
    /// After ready, on top of the route.
    pub after_extra_s: f64,
    /// Pipelines made over the warm-up, where known.
    pub made: Option<f64>,
    /// Route seconds the shortened waits are expected to skip (0 when the records are not of
    /// shortened passes).
    pub route_saved_s: f64,
    pub basis: Basis,
    /// Records behind it.
    pub runs: usize,
    /// The game's window to its first world frame (None: no record has it).
    pub load_s: Option<f64>,
}

impl Default for Expectation {
    fn default() -> Self {
        Expectation { settle_s: DEFAULT_SETTLE_S, after_extra_s: DEFAULT_AFTER_EXTRA_S, made: None, route_saved_s: 0.0, basis: Basis::Default, runs: 0, load_s: None }
    }
}

impl Expectation {
    /// The route length to expect to play: the planned one less what shortened waits are expected to skip.
    pub fn route_len_s(&self, planned_s: f64) -> f64 {
        (planned_s - self.route_saved_s.max(0.0)).max(0.0)
    }

    /// Ready to the end, for a route of `route_s`.
    pub fn after_ready_s(&self, route_s: f64) -> f64 {
        route_s.max(0.0) + self.after_extra_s.max(0.0)
    }

    /// First world frame to the end, for a route of `route_s`.
    pub fn total_s(&self, route_s: f64) -> f64 {
        self.settle_s.max(0.0) + self.after_ready_s(route_s)
    }
}

fn median(mut v: Vec<f64>) -> Option<f64> {
    v.retain(|x| x.is_finite());
    if v.is_empty() {
        return None;
    }
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let n = v.len();
    Some(if n % 2 == 1 { v[n / 2] } else { 0.5 * (v[n / 2 - 1] + v[n / 2]) })
}

/// The learned warm-ups (`warmup-stats.json`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct WarmStats {
    #[serde(default)]
    pub schema: String,
    /// `"<game build>|<path id>"` to its records, newest last.
    #[serde(default)]
    pub warmups: BTreeMap<String, Vec<WarmRecord>>,
}

impl WarmStats {
    pub fn key(game_build: &str, path_id: &str) -> String {
        format!("{}|{}", if game_build.is_empty() { "unknown" } else { game_build }, if path_id.is_empty() { "unknown" } else { path_id })
    }

    /// The file's records; empty when it is missing or unreadable (a warm-up never fails for it).
    pub fn load(path: &Path) -> WarmStats {
        std::fs::read_to_string(path).ok().and_then(|t| serde_json::from_str::<WarmStats>(&t).ok()).unwrap_or_default()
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

    /// Add a finished warm-up (the oldest beyond [`KEEP`] are dropped).
    pub fn add(&mut self, game_build: &str, path_id: &str, rec: WarmRecord) {
        let v = self.warmups.entry(Self::key(game_build, path_id)).or_default();
        v.push(rec);
        if v.len() > KEEP {
            let extra = v.len() - KEEP;
            v.drain(..extra);
        }
    }

    /// What a warm-up of `layer` on this game build and path is expected to take: this port's
    /// newest records, else every port's, else the shipped default.
    pub fn expect(&self, game_build: &str, path_id: &str, layer: &str) -> Expectation {
        // This path's records; else, for a path changed in order or version (the same shots in
        // another order), those of other paths of the same game build: a guess, but a better one
        // than the shipped default (every length after ready is route-relative, so it carries over).
        let exact = self.warmups.get(&Self::key(game_build, path_id)).filter(|v| !v.is_empty());
        let same_build: Vec<WarmRecord>;
        let all: &Vec<WarmRecord> = match exact {
            Some(v) => v,
            None => {
                let prefix = format!("{}|", if game_build.is_empty() { "unknown" } else { game_build });
                let mut recs: Vec<&WarmRecord> = self.warmups.iter().filter(|(k, _)| k.starts_with(&prefix)).flat_map(|(_, v)| v.iter()).collect();
                recs.sort_by(|a, b| a.at.partial_cmp(&b.at).unwrap_or(std::cmp::Ordering::Equal));
                if recs.is_empty() {
                    return Expectation::default();
                }
                same_build = recs.into_iter().cloned().collect();
                &same_build
            }
        };
        // 1.0.17: passes that translated their shaders in the game first (this port's, then other
        // ports'); a port's older records still beat other ports' guesses, with the translation's
        // allowance on their settle
        let in_game = |r: &&WarmRecord| r.translated_in_game == Some(true);
        let mine: Vec<&WarmRecord> = all.iter().filter(|r| r.layer == layer).collect();
        let mine_ig: Vec<&WarmRecord> = mine.iter().copied().filter(in_game).collect();
        let all_ig: Vec<&WarmRecord> = all.iter().filter(in_game).collect();
        fn newest(v: Vec<&WarmRecord>) -> Vec<&WarmRecord> {
            v[v.len().saturating_sub(LAYER_RUNS)..].to_vec()
        }
        let (recs, basis, allowance): (Vec<&WarmRecord>, Basis, f64) = if !mine_ig.is_empty() {
            (newest(mine_ig), Basis::ThisLayer, 0.0)
        } else if !mine.is_empty() {
            (newest(mine), Basis::ThisLayer, IN_GAME_TRANSLATION_ALLOWANCE_S)
        } else if !all_ig.is_empty() {
            (all_ig, Basis::OtherLayers, 0.0)
        } else {
            (all.iter().collect(), Basis::OtherLayers, IN_GAME_TRANSLATION_ALLOWANCE_S)
        };
        // a pass with shortened waits is expected to take what the shortened ones did: once this
        // basis has any, the older full-length records no longer count
        let short: Vec<&WarmRecord> = recs.iter().copied().filter(|r| r.shortened).collect();
        let recs = if short.is_empty() { recs } else { short };
        let d = Expectation::default();
        Expectation {
            // seconds of this path's own route: another path's (the short run's 4 shots, or the full
            // run's 10) do not carry over; the caller works it out from this path's segments instead
            route_saved_s: if exact.is_some() { median(recs.iter().filter(|r| r.shortened).map(|r| r.route_saved_s).collect()).unwrap_or(0.0) } else { 0.0 },
            settle_s: median(recs.iter().map(|r| r.settle_s).collect()).map(|s| s + allowance).unwrap_or(d.settle_s),
            after_extra_s: median(recs.iter().map(|r| (r.after_ready_s - r.route_s).max(0.0)).collect()).unwrap_or(d.after_extra_s),
            made: median(recs.iter().filter_map(|r| r.made).collect()),
            load_s: median(recs.iter().filter_map(|r| r.load_s).collect()),
            basis,
            runs: recs.len(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(layer: &str, settle: f64, after: f64, route: f64) -> WarmRecord {
        WarmRecord { at: 1.0, layer: layer.into(), settle_s: settle, after_ready_s: after, route_s: route, duration_s: settle + after, made: Some(2000.0),
                     translated_in_game: Some(true), ..Default::default() }
    }

    /// 1.0.17: records of passes that translated in the game are preferred; a port with only older
    /// records (a whole-game translation before the launch) gets them with the translation's
    /// allowance on the settle, not other ports' newer ones.
    #[test]
    fn in_game_translation_records_are_preferred_and_older_ones_get_the_allowance() {
        let old = |layer: &str, settle: f64| WarmRecord { translated_in_game: None, ..rec(layer, settle, 350.0, 303.0) };
        let mut s = WarmStats::default();
        s.add("1.0.2.1", "standard", old("hitman-v7", 110.0));
        let e = s.expect("1.0.2.1", "standard", "hitman-v7");
        assert_eq!((e.basis, e.settle_s), (Basis::ThisLayer, 110.0 + IN_GAME_TRANSLATION_ALLOWANCE_S));
        // another port's in-game pass: hitman-v7 keeps its own older record (with the allowance)
        s.add("1.0.2.1", "standard", rec("arbor", 60.0, 350.0, 303.0));
        assert_eq!(s.expect("1.0.2.1", "standard", "hitman-v7").settle_s, 130.0);
        // a port with no record of its own: the in-game passes only, no allowance
        let e = s.expect("1.0.2.1", "standard", "darner");
        assert_eq!((e.basis, e.runs, e.settle_s), (Basis::OtherLayers, 1, 60.0));
        // its own in-game pass wins over its older ones
        s.add("1.0.2.1", "standard", rec("hitman-v7", 140.0, 350.0, 303.0));
        let e = s.expect("1.0.2.1", "standard", "hitman-v7");
        assert_eq!((e.basis, e.runs, e.settle_s), (Basis::ThisLayer, 1, 140.0));
        // only older records anywhere: their median with the allowance
        let mut s = WarmStats::default();
        s.add("1.0.2.1", "standard", old("longroad", 18.0));
        s.add("1.0.2.1", "standard", old("revictory", 282.0));
        assert_eq!(s.expect("1.0.2.1", "standard", "minivi").settle_s, 150.0 + IN_GAME_TRANSLATION_ALLOWANCE_S);
    }

    #[test]
    fn the_learned_stats_round_trip_and_prefer_this_layer() {
        let dir = std::env::temp_dir().join(format!("gtavi-bench-warmstats-{}", std::process::id()));
        let path = dir.join("cache").join("warmup-stats.json");
        let _ = std::fs::remove_dir_all(&dir);
        // nothing recorded: the shipped default, and a missing file is no error
        let s = WarmStats::load(&path);
        assert_eq!(s.expect("1.0.2.1", "standard", "darner"), Expectation::default());
        let mut s = s;
        s.add("1.0.2.1", "standard", rec("longroad", 18.0, 330.0, 303.0));
        s.add("1.0.2.1", "standard", rec("revictory", 282.0, 340.0, 303.0));
        s.save(&path).unwrap();
        let back = WarmStats::load(&path);
        assert_eq!(back.schema, SCHEMA);
        assert_eq!(back.warmups, s.warmups);
        // another port's first warm-up: the other ports' median
        let e = back.expect("1.0.2.1", "standard", "darner");
        assert_eq!(e.basis, Basis::OtherLayers);
        assert_eq!(e.runs, 2);
        assert_eq!(e.settle_s, 150.0);
        assert_eq!(e.after_extra_s, 32.0);
        assert_eq!(e.after_ready_s(300.0), 332.0, "what came on top of the route, on this path's route");
        // this port's own record wins
        let mut s = back;
        s.add("1.0.2.1", "standard", rec("darner", 368.0, 350.0, 303.0));
        let e = s.expect("1.0.2.1", "standard", "darner");
        assert_eq!((e.basis, e.runs, e.settle_s, e.after_extra_s, e.made), (Basis::ThisLayer, 1, 368.0, 47.0, Some(2000.0)));
        // another game build: nothing learned; another path of the same build: its records are the guess
        assert_eq!(s.expect("1.0.2.2", "standard", "darner").basis, Basis::Default);
        let other = s.expect("1.0.2.1", "other", "darner");
        assert_eq!((other.basis, other.runs, other.made), (Basis::ThisLayer, 1, Some(2000.0)));
        assert_eq!(s.expect("1.0.2.1", "other", "revictory").basis, Basis::ThisLayer);
        // at most KEEP records; a port's median is over its newest LAYER_RUNS
        for i in 0..40 {
            s.add("1.0.2.1", "standard", rec("darner", 100.0 + i as f64, 340.0, 303.0));
        }
        assert_eq!(s.warmups[&WarmStats::key("1.0.2.1", "standard")].len(), KEEP);
        assert_eq!(s.expect("1.0.2.1", "standard", "darner").settle_s, 137.0);
        // an unreadable file is an empty record
        std::fs::write(&path, "not json").unwrap();
        assert_eq!(WarmStats::load(&path), WarmStats::default());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn shortened_passes_are_learned_and_replace_full_length_records() {
        let mut s = WarmStats::default();
        // full-length passes first: settle 368 s, the whole route
        s.add("1.0.2.1", "standard", rec("darner", 368.0, 350.0, 303.0));
        s.add("1.0.2.1", "standard", rec("darner", 360.0, 350.0, 303.0));
        let e = s.expect("1.0.2.1", "standard", "darner");
        assert_eq!((e.settle_s, e.route_saved_s), (364.0, 0.0));
        // a shortened pass: settle capped at 10 s, 60 s of the route skipped (route_s is the played part)
        let mut r = rec("darner", 10.0, 290.0, 243.0);
        r.shortened = true;
        r.route_saved_s = 60.0;
        s.add("1.0.2.1", "standard", r);
        let e = s.expect("1.0.2.1", "standard", "darner");
        assert_eq!((e.settle_s, e.route_saved_s, e.runs), (10.0, 60.0, 1), "the shorter passes alone now count");
        assert_eq!(e.after_extra_s, 47.0);
        // the next pass's total: the planned route less what is expected to be skipped (the caller's
        // `route_len`, [`Expectation::route_len_s`])
        assert_eq!(e.route_len_s(303.0), 243.0);
        assert_eq!(e.total_s(e.route_len_s(303.0)), 10.0 + 243.0 + 47.0);
        // an older file without the new fields still reads
        let old = r#"{"warmups":{"1.0.2.1|standard":[{"at":1.0,"layer":"x","settle_s":5.0,"after_ready_s":9.0,"route_s":3.0,"duration_s":14.0}]}}"#;
        let w: WarmStats = serde_json::from_str(old).unwrap();
        assert!(!w.warmups["1.0.2.1|standard"][0].shortened);
    }
}

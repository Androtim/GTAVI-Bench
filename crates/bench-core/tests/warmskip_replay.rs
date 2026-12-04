// SPDX-License-Identifier: GPL-3.0-or-later
//! The warm-up's shortcuts (bench_core::warmskip) replayed on recorded warm-ups of 2026-12-04
//! (owner: "can u make improvements on the cache warming run speed if nothing is getting compiled
//! for a few s"). Each fixture holds a run's compile observations (the 5 s stats line's "being
//! made", or Darner's per-frame `pipe_queued`/`pipe_made` in 0.25 s buckets), its first world
//! frame, when the measured-pass rule detected it, ready, its stream gates before still shots and
//! its moving shots, from the run folders' events.jsonl, markers.jsonl and logs:
//!
//! - `revictory-20261204-143531-warmup-skip.json`: ReVIctory, the newest warm-up with the earlier
//!   shortcuts (stats lines);
//! - `darner-20261204-125711-warmup-skip.json`: Darner, no shortcuts (per-frame pipe columns);
//! - `kilo-nvidia-20261204-133137-warmup-skip.json`: kilo-nvidia landing13, no shortcuts (stats lines).

use bench_core::warmskip::{replay, Recorded, SkipCfg};

fn load(name: &str) -> Recorded {
    let p = format!("{}/tests/warmup/{name}", env!("CARGO_MANIFEST_DIR"));
    serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap()
}

#[test]
fn recorded_warmups_save_time() {
    let c = SkipCfg::default();
    let mut total = 0.0;
    for (name, min_s) in [("revictory-20261204-143531-warmup-skip.json", 60.0), ("darner-20261204-125711-warmup-skip.json", 20.0),
                          ("kilo-nvidia-20261204-133137-warmup-skip.json", 30.0)] {
        let rec = load(name);
        assert!(!rec.obs.is_empty() && !rec.moves.is_empty() && !rec.still_gates.is_empty(), "{name}");
        let s = replay(&rec, &c);
        println!("{name}: world {:.1} s, gates {:.1} s ({} of {} cut), moves {:.1} s, total {:.1} s",
                 s.world_s, s.gates_s, s.gates_cut, rec.still_gates.len(), s.moves_s, s.total_s());
        assert!(s.total_s() >= min_s, "{name}: {s:?}");
        // every part saves something on these runs, none more than its recorded length
        assert!(s.world_s > 0.0 && s.moves_s > 0.0, "{name}: {s:?}");
        let moves_len: f64 = rec.moves.iter().map(|m| m.1).sum();
        assert!(s.moves_s <= moves_len / 2.0 + 1e-9, "2x saves at most half of a move: {name}: {s:?}");
        let gates_len: f64 = rec.still_gates.iter().map(|g| g.1 - g.0).sum();
        assert!(s.gates_s <= gates_len - c.gate_min_s * s.gates_cut as f64 + 1e-9, "{name}: {s:?}");
        total += s.total_s();
    }
    println!("mean over the three: {:.1} s per warm-up", total / 3.0);
}

#[test]
fn the_shortcuts_off_save_nothing() {
    let off = SkipCfg { world_stable_s: 0.0, world_quiet_s: 0.0, gate_quiet_s: 0.0, move_fast_rate: 1.0, ..SkipCfg::default() };
    for name in ["revictory-20261204-143531-warmup-skip.json", "darner-20261204-125711-warmup-skip.json", "kilo-nvidia-20261204-133137-warmup-skip.json"] {
        let s = replay(&load(name), &off);
        assert!(s.gates_s + s.moves_s < 1e-6, "{name}: {s:?}");
    }
}

/// The gate rule is no looser than the replay evidence allows: on Darner's per-frame signal no gate
/// ends before the first 5 s, and a 1 s quiet window would cut more of them (the window the
/// replay found pushing pipelines past the visit).
#[test]
fn darner_gates_need_the_longer_window() {
    let rec = load("darner-20261204-125711-warmup-skip.json");
    let d = replay(&rec, &SkipCfg::default());
    let loose = replay(&rec, &SkipCfg { gate_min_s: 3.0, gate_quiet_s: 1.0, ..SkipCfg::default() });
    assert!(loose.gates_s > d.gates_s, "{d:?} {loose:?}");
}

// SPDX-License-Identifier: GPL-3.0-or-later
//! The repository's standard path: many unique shots, each a real shot of at least 10 s, a few
//! moving, indoor and outdoor, one indoor-to-outdoor cut, a busy road, 10 shots in 253 s (owner 2026-12-04: "we do 10 shots now"),
//! every steady-state measured window the same length (12 s or more), one streaming run (the night flight) measured on
//! its own, lighting forward through one day and night (midday, night, then midday again: the swamp last, owner 2026-12-04
//! "the swamp tests should come last", path 2.0.0), one hero shot, and every pose derivable from
//! the one captured pose (kitchen) that the local camera map holds.

use bench_core::campath::{self, CameraPlan, Frame};
use bench_core::defs;
use serde_json::Value;
use std::collections::BTreeMap;

fn standard() -> Value {
    let p = concat!(env!("CARGO_MANIFEST_DIR"), "/../../paths/standard.json");
    serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap()
}

/// A stand-in for the map's kitchen bytes (not the game's): axes along world X/Y/Z, sector words set.
fn kitchen() -> Frame {
    let mut f = [0u8; 64];
    let floats: [f32; 15] = [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, -15.0, -26.0, 7.6];
    for (i, x) in floats.iter().enumerate() {
        f[i * 4..i * 4 + 4].copy_from_slice(&x.to_le_bytes());
    }
    f[60..64].copy_from_slice(&[0x34, 0x12, 0x78, 0x56]);
    f
}

fn v(fr: &Frame, i: usize) -> [f64; 3] {
    let g = |k: usize| f32::from_le_bytes([fr[k * 4], fr[k * 4 + 1], fr[k * 4 + 2], fr[k * 4 + 3]]) as f64;
    [g(i), g(i + 1), g(i + 2)]
}

#[test]
fn the_standard_path_is_ten_unique_real_shots_in_253_s() {
    let d = standard();
    assert_eq!(d["schema"], "gtavi-bench/camera-path/1.3.0");
    assert_eq!(d["status"], "scouted");
    assert_eq!(defs::check_path_semantics(&d), Vec::<String>::new());
    // the evidence screenshot's shot (owner, 2026-12-05): the house yard and drive, the code default
    // (the path names none, so its file and hash are unchanged)
    assert!(d.get("evidence_screenshot_shot").is_none());
    assert_eq!(defs::evidence_shot(&d).as_deref(), Some("house-yard-wide"));
    assert_eq!(defs::validate_against(&d, "camera-path.schema.json"), Vec::<String>::new());

    let shots = defs::path_shots(&d);
    assert_eq!(shots.len(), 10, "owner 2026-12-04: 10 shots");
    let timeline = defs::plan(&d);
    let total = timeline.iter().map(|e| e.end).fold(0.0f64, f64::max);
    assert_eq!(Some(total), d["fixed_length_s"].as_f64());
    assert_eq!(total, 253.0, "the benchmark lasts 253 s (10 shots)");
    let first = timeline.iter().find(|e| e.measured).unwrap().start;
    assert!(first <= 2.0, "the first shot starts at once: {first}");

    let mut moving = 0;
    let mut cats = std::collections::BTreeSet::new();
    let mut measured = std::collections::BTreeSet::new();
    let mut long_settles = 0;
    let mut streaming_shots = 0;
    for s in &shots {
        let id = s["id"].as_str().unwrap();
        assert_eq!(s["status"], "scouted", "{id}");
        assert!(s["title"].as_str().map(|t| t.len() > 8).unwrap_or(false), "{id}: a human name");
        let streaming = s["category"] == "streaming";
        if streaming {
            assert_eq!(s["camera"], "moving", "{id}: a streaming run moves");
        } else {
            assert_eq!(s["category"].as_str().unwrap(), format!("{}-{}", s["area"].as_str().unwrap(), s["camera"].as_str().unwrap()));
        }
        cats.insert(s["category"].as_str().unwrap().to_string());
        let m = timeline.iter().find(|e| e.shot.as_deref() == Some(id) && e.measured).unwrap();
        assert!(m.end - m.start >= 8.0, "{id}: measured {} s", m.end - m.start);
        if streaming {
            streaming_shots += 1;
        } else {
            measured.insert(((m.end - m.start) * 1000.0).round() as i64);
        }
        moving += (s["camera"] == "moving") as usize;
        // settles: 2 s after a short move, longer (at most 20 s) where the clock changes or the camera jumps far
        for e in timeline.iter().filter(|e| e.shot.as_deref() == Some(id) && !e.measured) {
            let d = e.end - e.start;
            assert!((1.5..=20.0).contains(&d), "{id}: settle {d}");
            long_settles += (d > 2.0) as usize;
        }
    }
    assert_eq!(measured.len(), 1, "every steady-state shot measures the same length: {measured:?}");
    assert_eq!(streaming_shots, 3, "three streaming runs: the busy road, the night flight, the city road");
    assert!(long_settles <= 10, "{long_settles} long settles");
    assert!(measured.iter().all(|ms| *ms >= 12_000), "steady-state shots measure 12 s or more: {measured:?}");
    assert!((3..=6).contains(&moving), "{moving} moving shots");
    assert_eq!(cats.len(), 3, "{cats:?} (one indoor shot: indoor-moving; no outdoor-moving since the junction drift was removed)");
    let traffic = shots.iter().filter(|s| s["dynamic_content"] == "traffic").count();
    assert!(traffic >= 2, "{traffic} traffic shots");

    // lighting (owner 2026-12-04; path 3.0.0: the busy road and the swamp by day): day and night, at least 2 shots each,
    // the city at night; midday (the run clock, 4 shots untimed), the night block, then back to midday (12:00) for the swamp
    let rank = |s: &serde_json::Value| match s["time_of_day"].as_str() { None | Some("12:00") => 0, Some("23:00") => 2, Some(o) => panic!("{o}") };
    let order: Vec<i32> = shots.iter().map(rank).collect();
    assert_eq!(order, [0, 0, 0, 0, 2, 2, 2, 2, 0, 0], "day, day, busy road by day, night block, swamp by day");
    for l in [0, 2] {
        assert!(shots.iter().filter(|s| rank(s) == l).count() >= 2, "lighting {l}: 2 shots or more");
    }
    let ids: Vec<&str> = shots.iter().map(|s| s["id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["kitchen-dolly", "house-yard-wide", "busy-road-overhead", "busy-road-streaming", "flyover-m1-m10", "city-road-streaming",
        "city-centre-intersection", "city-night-aerial", "swamp-aerial", "swamp-village-wide"], "path 2.0.0 order: the far swamp shots last");
    assert!(shots[8..].iter().all(|s| rank(s) == 0), "the daytime swamp block is last");
    assert_eq!(d["version"], "3.0.0");
    assert!(shots.iter().filter(|s| s["area"] == "indoor").all(|s| s.get("time_of_day").is_none()), "indoor at midday");
    let heroes: Vec<&str> = shots.iter().filter(|s| s["hero"] == true).map(|s| s["id"].as_str().unwrap()).collect();
    assert_eq!(heroes, vec!["city-night-aerial"]);
    let by = |id: &str| shots.iter().find(|s| s["id"] == id).unwrap_or_else(|| panic!("{id}"));
    assert_eq!(by("swamp-village-wide")["fov_deg"], 67, "a shot with its own FOV");
    assert_eq!(by("flyover-m1-m10")["requires"], serde_json::json!(["focus"]));
    assert_eq!(by("flyover-m1-m10")["time_of_day"], "23:00");
    assert!(shots.iter().any(|s| s["id"].as_str().unwrap().contains("road") && s["dynamic_content"] == "traffic"), "a busy-road shot");

    // one indoor-to-outdoor cut, about 4 s, and indoor shots never follow outdoor ones
    let transitions: Vec<_> = timeline.iter().filter(|e| e.role == "transition").collect();
    assert_eq!(transitions.len(), 1);
    assert!((3.5..=15.0).contains(&(transitions[0].end - transitions[0].start)));
    let areas: Vec<&str> = shots.iter().map(|s| s["area"].as_str().unwrap()).collect();
    assert_eq!(areas.windows(2).filter(|w| w[0] != w[1]).count(), 1, "{areas:?}");
    assert_eq!(areas[0], "indoor");

    // every pose derives from the kitchen bytes; every move is playable (one sector)
    let mut map = BTreeMap::new();
    map.insert("kitchen".to_string(), kitchen().to_vec());
    let (poses, problems) = campath::resolve_poses(&d["poses"], &map, &[]);
    assert_eq!(problems, Vec::<String>::new());
    assert_eq!(poses.len(), d["poses"].as_object().unwrap().len());
    let interp = |id: &str| d["segments"].as_array().unwrap().iter().find(|s| s["id"] == id)
        .and_then(|s| s["interpolation"].as_str()).unwrap_or("linear").to_string();
    let plan = CameraPlan::build(&timeline, interp, &poses);
    for (e, s) in timeline.iter().zip(&plan.segs) {
        assert!(!matches!(s.plan, campath::SegPlan::Unavailable(_)), "{}", e.id);
    }

    // unique: no two shots start from (nearly) the same view, and no static shot repeats another's
    let start_frames: Vec<(String, Frame)> = shots.iter().map(|s| {
        let id = s["id"].as_str().unwrap();
        let m = timeline.iter().find(|e| e.shot.as_deref() == Some(id) && e.measured).unwrap();
        let i = timeline.iter().position(|e| e.id == m.id).unwrap();
        (id.to_string(), plan.at(m.start + (m.end - m.start) / 2.0).map(|x| x.1.unwrap()).unwrap_or_else(|| panic!("{i}"))) 
    }).collect();
    for (i, (a, fa)) in start_frames.iter().enumerate() {
        for (b, fb) in &start_frames[i + 1..] {
            let (pa, pb, ga, gb) = (v(fa, 12), v(fb, 12), v(fa, 4), v(fb, 4));
            let dp = ((pa[0] - pb[0]).powi(2) + (pa[1] - pb[1]).powi(2) + (pa[2] - pb[2]).powi(2)).sqrt();
            let cos = ga[0] * gb[0] + ga[1] * gb[1] + ga[2] * gb[2];
            assert!(dp > 1.0 || cos < 0.9, "{a} and {b} frame the same view (moved {dp:.2} m, cos {cos:.3})");
        }
    }
}

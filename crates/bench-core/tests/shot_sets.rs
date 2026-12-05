// SPDX-License-Identifier: GPL-3.0-or-later
//! The short run (owner, 2026-12-05: "build a fast mode with only those 4 shots"): the standard
//! path's `short` shot set (paths/standard.shot-sets.toml), checked like the path's own settings;
//! the path with it applied plays only its 4 shots' segments, and every estimate made from the path
//! (the timeline, each shot's length, the progress, the warm-up route) is the set's own. The full
//! path file is untouched. A short run and a full one never compare as equal.

use bench_core::defs::{self, Loaded, Source};
use bench_core::{shadercache, summarize, warmprog, warmskip};
use serde_json::{json, Value};

const SHORT: [&str; 4] = ["kitchen-dolly", "house-yard-wide", "busy-road-streaming", "swamp-village-wide"];

fn standard() -> Loaded {
    defs::load_path("standard", &Source::embedded()).unwrap()
}

fn short() -> Loaded {
    defs::path_for_set(standard(), Some(defs::SHORT_SET), &Source::embedded()).unwrap()
}

fn sets_doc() -> Value {
    let p = concat!(env!("CARGO_MANIFEST_DIR"), "/../../paths/standard.shot-sets.toml");
    defs::parse_toml(&std::fs::read_to_string(p).unwrap()).unwrap()
}

fn sum(path: &Value) -> f64 {
    path["segments"].as_array().unwrap().iter().map(|s| s["duration_s"].as_f64().unwrap()).sum()
}

#[test]
fn the_short_set_is_data_the_4_shots_in_the_paths_order() {
    let full = standard();
    let sets = defs::load_shot_sets(&full, &Source::embedded()).unwrap().expect("the standard path has shot sets");
    assert_eq!(sets.file, "paths/standard.shot-sets.toml");
    let ids: Vec<&str> = sets.data["sets"]["short"]["shots"].as_array().unwrap().iter().map(|v| v.as_str().unwrap()).collect();
    assert_eq!(ids, SHORT);
    // the full path itself is not changed by the set: no shot_set, its 10 shots, 253 s
    assert!(defs::shot_set_of(&full.data).is_none());
    assert_eq!(defs::path_shots(&full.data).len(), 10);
    assert_eq!(full.data["fixed_length_s"], 253.0);
    assert_eq!(defs::path_for_set(standard(), None, &Source::embedded()).unwrap().data, full.data, "no set: the path as it is");
    assert_eq!(defs::path_for_set(standard(), Some(defs::FULL_SET), &Source::embedded()).unwrap().data, full.data);
}

#[test]
fn the_short_path_plays_only_its_shots_segments() {
    let (full, s) = (standard(), short());
    // the same path file: id, version, sha256 (so a full run's comparability never changes)
    assert_eq!((&s.id, &s.version, &s.sha256, &s.file), (&full.id, &full.version, &full.sha256, &full.file));
    let segs: Vec<(String, f64)> = s.data["segments"].as_array().unwrap().iter()
        .map(|x| (x["id"].as_str().unwrap().to_string(), x["duration_s"].as_f64().unwrap())).collect();
    let want: Vec<(String, f64)> = [
        ("kitchen-dolly-settle", 2.0), ("kitchen-dolly", 16.0),
        // the indoor-to-outdoor cut goes with the house yard after it
        ("transition-outdoor", 8.0), ("house-yard-wide", 16.0),
        // the streaming run comes straight from the house yard: the full run's settle for that arrival
        ("busy-road-streaming-settle", 6.0), ("busy-road-streaming", 10.0),
        // the swamp village straight from the busy road (1.5 km): the swamp's arrival settle
        ("swamp-village-wide-settle", 14.0), ("swamp-village-wide", 16.0),
    ].iter().map(|(a, b)| (a.to_string(), *b)).collect();
    assert_eq!(segs, want);
    let shots: Vec<String> = defs::path_shots(&s.data).iter().map(|x| x["id"].as_str().unwrap().to_string()).collect();
    assert_eq!(shots, SHORT.map(String::from));
    assert_eq!(s.data["fixed_length_s"], 88.0);
    // valid as a path: the semantics hold (fixed length, every shot one measure segment)
    assert_eq!(defs::check_path_semantics(&s.data), Vec::<String>::new());
    // the record a run and its report carry
    let rec = defs::shot_set_of(&s.data).unwrap();
    assert_eq!(rec["id"], "short");
    assert_eq!(rec["of"], 10);
    assert_eq!(rec["shots"], json!(SHORT));
    assert_eq!(rec["fixed_length_s"], 88.0);
    assert_eq!(rec["full_fixed_length_s"], 253.0);
    assert_eq!(rec["file"], "paths/standard.shot-sets.toml");
    assert_eq!(defs::shot_set_words(rec).as_deref(), Some("Short run \u{00b7} 4 of 10 scenes"));
    assert_eq!(defs::shot_set_id(&s.data), "short");
    assert_eq!(defs::shot_set_id(&full.data), "full");
}

/// Owner, 2026-12-05: "make sure estimates arent fucked too": every estimate comes from the short
/// path's own segments, never the full path's totals.
#[test]
fn a_short_runs_estimates_are_the_sum_of_its_own_segments() {
    let (full, s) = (standard(), short());
    let tl = defs::plan(&s.data);
    // the timeline is contiguous from 0 to its end: no gap (stall) or jump where segments were skipped
    let mut t = 0.0;
    for e in &tl {
        assert_eq!(e.start, t, "{} starts where the one before ended", e.id);
        assert!(e.end > e.start, "{}", e.id);
        t = e.end;
    }
    let fixed_end = tl.last().unwrap().end;
    assert_eq!(fixed_end, sum(&s.data), "the timeline is the sum of the short path's own segments");
    assert_eq!(fixed_end, 88.0);
    assert_eq!(defs::plan(&full.data).last().unwrap().end, 253.0);
    // the timed part the runner counts (pin offset + timeline): TOTAL TIME LEFT's fixed part
    let pin = s.data["timing"]["world_entry_to_pin_s"].as_f64().unwrap();
    assert_eq!(pin + fixed_end, 91.0);
    assert_eq!(pin + 253.0, 256.0);
    // each shot's time left counts from its own measured segment (runner shot_lens)
    let lens: Vec<f64> = SHORT.iter().map(|id| tl.iter().filter(|e| e.measured && e.shot.as_deref() == Some(*id)).map(|e| e.end - e.start).sum()).collect();
    assert_eq!(lens, vec![16.0, 16.0, 10.0, 16.0]);
    // progress (the runner's el / fixed_end): 100 % exactly at the end of the 4th shot, rising
    // steadily through the 4 shots, never a jump over a skipped shot
    let last = tl.iter().rev().find(|e| e.measured).unwrap();
    assert_eq!(last.shot.as_deref(), Some("swamp-village-wide"));
    assert_eq!(last.end / fixed_end, 1.0);
    let mut prev = 0.0;
    for k in 0..=880 {
        let el = k as f64 * 0.1;
        let p = (el / fixed_end).clamp(0.0, 1.0);
        assert!(p >= prev && p - prev <= 0.1 / 88.0 + 1e-12, "progress at {el} s: {p} after {prev}");
        prev = p;
    }
    assert_eq!(prev, 1.0);
    // the measured shots' progress: shot index 0..3 with the shot's own share
    let measured: Vec<_> = tl.iter().filter(|e| e.measured).collect();
    assert_eq!(measured.len(), 4);
    // the warm-up's route plan (warmprog::RoutePlan, as the runner builds it): its own length, and
    // 100 % at the timeline's end
    let skip = warmskip::SkipCfg::from_config(&json!({}));
    let segs = s.data["segments"].as_array().unwrap();
    let quiet = |e: &defs::TimelineEntry| warmskip::quiet_len_s(&skip, &e.role, e.measured, e.kind == "move" || e.keyframes.is_some(), e.end - e.start);
    let rp = warmprog::RoutePlan::new(pin, tl.iter().map(|e| (e.start, e.end, quiet(e))).collect());
    assert_eq!(rp.planned_s(), 91.0);
    assert_eq!(rp.at(Some(fixed_end)).fraction, 1.0);
    assert_eq!(rp.at(Some(fixed_end)).planned_left_s, 0.0);
    // the warm-up at its quiet pace (warm cache): the short route less what the quiet pace skips of it
    let quiet_route = (pin + fixed_end - warmskip::quiet_saving_s(segs, &skip)).max(0.0);
    let quiet_sum: f64 = pin + tl.iter().map(quiet).sum::<f64>();
    assert!((quiet_route - quiet_sum).abs() < 1e-9, "{quiet_route} vs {quiet_sum}");
    let full_quiet = 256.0 - warmskip::quiet_saving_s(full.data["segments"].as_array().unwrap(), &skip);
    assert!(quiet_route < full_quiet / 2.0, "the short warm-up route {quiet_route} s against the full {full_quiet} s");
    // the settles a shortened warm-up skips, from the short segments (the learned full-route value never carries over)
    let saved = warmskip::settle_saving_s(segs, &skip);
    assert!(saved < warmskip::settle_saving_s(full.data["segments"].as_array().unwrap(), &skip));
    println!("estimates: timeline {fixed_end} s (full 253 s); timed {} s (full 256 s); quiet warm-up route {quiet_route:.1} s (full {full_quiet:.1} s); settle saving {saved:.1} s",
             pin + fixed_end);
}

#[test]
fn shot_sets_are_checked_like_the_paths_own_settings() {
    let path = standard().data;
    assert_eq!(defs::check_shot_sets(&sets_doc(), &path), Vec::<String>::new());
    let bad = |f: &dyn Fn(&mut Value)| {
        let mut d = sets_doc();
        f(&mut d);
        defs::check_shot_sets(&d, &path).join("; ")
    };
    assert!(bad(&|d| d["sets"]["short"]["shots"][1] = json!("house-yard-wid")).contains("unknown shot 'house-yard-wid'"));
    assert!(bad(&|d| d["sets"]["short"]["shots"][1] = json!("kitchen-dolly")).contains("shot kitchen-dolly twice"));
    assert!(bad(&|d| d["sets"]["short"]["shots"] = json!(["house-yard-wide", "kitchen-dolly"])).contains("in the path's order"));
    assert!(bad(&|d| d["sets"]["short"]["shots"] = json!([])).contains("has no shots"));
    assert!(bad(&|d| d["sets"]["short"]["settle_s"]["city-night-aerial"] = json!(4.0)).contains("not one of the set's shots"));
    assert!(bad(&|d| d["sets"]["short"]["settle_s"]["swamp-village-wide"] = json!(0.0)).contains("must be over 0"));
    assert!(bad(&|d| d["sets"]["short"]["settle_s"]["house-yard-wide"] = json!(3.0)).contains("has no settle segment"));
    assert!(bad(&|d| d["path"] = json!("other")).contains("made for path 'other'"));
    assert!(bad(&|d| d["path_version"] = json!("2.0.0")).contains("made for path version 2.0.0"));
    assert!(bad(&|d| d["schema"] = json!("x")).contains("schema must be"));
    assert!(bad(&|d| { let s = d["sets"]["short"].clone(); d["sets"]["full"] = s; }).contains("not 'full'"));
    assert!(bad(&|d| d["sets"]["short"]["title"] = json!("")).contains("needs a title"));
    // a minor version of the path keeps its sets
    let mut p = path.clone();
    p["version"] = json!("3.1.0");
    assert_eq!(defs::check_shot_sets(&sets_doc(), &p), Vec::<String>::new());
}

#[test]
fn a_definitions_folder_set_with_an_unknown_shot_is_refused_and_an_unknown_set_too() {
    let tmp = std::env::temp_dir().join(format!("gtavi-bench-shot-sets-{}", std::process::id()));
    let paths = tmp.join("paths");
    std::fs::create_dir_all(&paths).unwrap();
    let text = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../paths/standard.shot-sets.toml")).unwrap();
    std::fs::write(paths.join("standard.shot-sets.toml"), text.replace("\"swamp-village-wide\"]", "\"swamp-villa\"]")).unwrap();
    let src = Source::dir(&tmp);
    let e = defs::path_for_set(defs::load_path("standard", &src).unwrap(), Some("short"), &src).unwrap_err();
    let _ = std::fs::remove_dir_all(&tmp);
    assert!(e.0.contains("unknown shot 'swamp-villa'"), "{e}");
    let e = defs::path_for_set(standard(), Some("tiny"), &Source::embedded()).unwrap_err();
    assert!(e.0.contains("no shot set named 'tiny'"), "{e}");
    // a path without a sets file has no short run
    let mut p = standard();
    p.id = "nosets".into();
    let e = defs::path_for_set(p, Some("short"), &Source::embedded()).unwrap_err();
    assert!(e.0.contains("has no shot sets"), "{e}");
}

fn run_of(set: Option<&Value>) -> Value {
    let mut r = json!({"run": {"run_id": "r", "scenario": {"id": "standard", "version": "0.5.0", "sha256": "s"},
        "path": {"id": "standard", "version": "3.0.0", "sha256": "p"},
        "preset": {"id": "series-x-default", "version": "1.0.0", "sha256": "x", "kind": "base", "settings_hash": "h"}},
        "provenance": {"effective_settings": {}}, "frame_time_source": {"exact": true}, "validity": {"valid": true},
        "segments": [{"id": "kitchen-dolly", "measured": true, "frame_time": {"median_ms": 20.0}, "memory": {}}],
        "run_summary": {"frame_time": {"median_ms": 20.0}, "memory": {}}});
    if let Some(s) = set {
        r["run"]["shot_set"] = s.clone();
    }
    r
}

#[test]
fn a_short_run_never_compares_as_equal_with_a_full_one() {
    let set = defs::shot_set_of(&short().data).unwrap().clone();
    let (s1, s2, f1) = (run_of(Some(&set)), run_of(Some(&set)), run_of(None));
    // short vs full: a clear "not comparable" caveat, and the run totals are not set side by side
    let c = summarize::caveats(&s1, &f1);
    assert!(c[0].starts_with("different shot sets: A Short run \u{00b7} 4 of 10 scenes vs B full run (every shot) - not comparable"), "{c:?}");
    let md = summarize::compare(&s1, &f1);
    assert!(!md.contains("## run\n"), "no run-total table between a short and a full run:\n{md}");
    assert!(md.contains("## kitchen-dolly"), "the shots both measured are still shown");
    assert!(summarize::caveats(&f1, &s1)[0].contains("A full run (every shot) vs B Short run"));
    // short vs short and full vs full: compared as usual
    assert!(summarize::shot_set_caveat(&s1["run"], &s2["run"]).is_none());
    assert!(summarize::shot_set_caveat(&f1["run"], &run_of(None)["run"]).is_none());
    assert!(!summarize::caveats(&s1, &s2).iter().any(|c| c.contains("shot set")));
    assert!(summarize::compare(&s1, &s2).contains("## run\n"));
    // the same set name with other shots (an edited sets file): not like for like
    let mut other = set.clone();
    other["shots"] = json!(["kitchen-dolly"]);
    assert!(summarize::shot_set_caveat(&s1["run"], &run_of(Some(&other))["run"]).unwrap().contains("differs between the runs"));
}

#[test]
fn a_short_warm_up_warms_the_cache_for_short_runs_only() {
    let warm = json!({"state": "warm", "evidence": {"notes": []}});
    let short_stamp = json!({"layer_exe_sha256": "x", "warmup": {"complete": true, "percent": 100.0, "shot_set": "short"}});
    let full_stamp = json!({"layer_exe_sha256": "x", "warmup": {"complete": true, "percent": 100.0}});
    // warmed by a short run's warm-up: warm for a short run, partly warmed for a full one
    assert_eq!(shadercache::for_shot_set(warm.clone(), Some(&short_stamp), Some("short"))["state"], "warm");
    let v = shadercache::for_shot_set(warm.clone(), Some(&short_stamp), None);
    assert_eq!(v["state"], "partial");
    assert_eq!(shadercache::partial_message(&v["evidence"]["partial"]),
               "Shaders warmed for the short run only: the full run's other scenes are not warmed.");
    // a full warm-up is warm for both
    assert_eq!(shadercache::for_shot_set(warm.clone(), Some(&full_stamp), None)["state"], "warm");
    assert_eq!(shadercache::for_shot_set(warm.clone(), Some(&full_stamp), Some("short"))["state"], "warm");
    // other states are left alone
    let cold = json!({"state": "cold", "evidence": {"notes": []}});
    assert_eq!(shadercache::for_shot_set(cold.clone(), Some(&short_stamp), None), cold);
    // the block a warm-up leaves: marked short, unless the cache was already warm for every shot
    let b = json!({"complete": true, "percent": 100.0});
    assert_eq!(shadercache::mark_shot_set(b.clone(), Some("short"), false)["shot_set"], "short");
    assert!(shadercache::mark_shot_set(b.clone(), Some("short"), true).get("shot_set").is_none());
    assert!(shadercache::mark_shot_set(b.clone(), None, false).get("shot_set").is_none());
    assert!(shadercache::full_warm_stamp(Some(&full_stamp), true));
    assert!(shadercache::full_warm_stamp(Some(&json!({"layer_exe_sha256": "x"})), true), "a measured run's stamp (no warm-up block) is warm for every shot");
    assert!(!shadercache::full_warm_stamp(Some(&short_stamp), true));
    assert!(!shadercache::full_warm_stamp(Some(&full_stamp), false), "another build or settings");
    // a measured run keeps a short-only or partial block, drops a complete full one
    assert_eq!(shadercache::keep_prior_warmup(short_stamp.get("warmup")), Some(short_stamp["warmup"].clone()));
    assert_eq!(shadercache::keep_prior_warmup(Some(&json!({"complete": false, "percent": 40.0}))).unwrap()["percent"], 40.0);
    assert_eq!(shadercache::keep_prior_warmup(full_stamp.get("warmup")), None);
}

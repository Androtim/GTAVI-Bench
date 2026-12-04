// SPDX-License-Identifier: GPL-3.0-or-later
//! `run.loading`: each loading phase's time from the run's events (fixture `loading/events.jsonl`,
//! Darner's times from Run 11 on a clock starting at 1000 s) and the shots' measurements over it;
//! a phase or a figure that was not recorded is not_measured with the reason, never 0.

use bench_core::defs::Source;
use bench_core::layers::get_profile;
use bench_core::report::{load_marks, loading_block};
use bench_core::runfolder::{HostLine, ProcMem, RunData};
use serde_json::{json, Value};

const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
const MIB: f64 = 1024.0 * 1024.0;

fn fixture_run() -> RunData {
    let text = std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/loading/events.jsonl")).unwrap();
    let mut run = RunData { events: text.lines().map(|l| serde_json::from_str(l).unwrap()).collect(), ..Default::default() };
    // one process sample a second from the launch: commit grows 0.1 GiB/s, 3 hard faults a second,
    // 50 MiB/s read while the world loads (press -> first world frame), 1 MiB/s otherwise
    let (mut faults, mut read) = (0.0, 0.0);
    for i in 0..80 {
        let t = 1000.0 + i as f64;
        run.procmem.push(ProcMem { t, private_bytes: Some((2.0 + 0.1 * i as f64) * GIB), working_set: Some(1.5 * GIB), private_working_set: Some(1.0 * GIB),
                                   hard_faults: Some(faults), io_read_bytes: Some(read), ..Default::default() });
        faults += 3.0;
        read += if (1020.0..1055.0).contains(&t) { 50.0 * MIB } else { MIB };
        run.proc_cpu.push((t, 20.0));
        run.busiest_core.push((t, 90.0));
    }
    // frames from 1010 s (the layer logs from its first presented frame): 60 a second, one 300 ms
    // frame while the world loads and one of 1.5 s while the scene settles
    let mut frames = vec![];
    let mut t: f64 = 1010.0;
    while t < 1080.0 {
        let ms = if (t - 1030.0).abs() < 0.008 { 300.0 } else if (t - 1060.0).abs() < 0.008 { 1500.0 } else { 16.667 };
        frames.push((t, ms));
        t += 1.0 / 60.0;
    }
    run.frames = Some(frames);
    // stats lines with a pipeline count while the scene settles
    for (t, making) in [(1060.0, 12), (1065.0, 0), (1070.0, 0)] {
        run.host_lines.push(HostLine { t, fps: 60.0, ms: 16.7, draws: 3000.0, making: Some(making) });
    }
    run.meta = json!({"shader_cache": {"state": "stale"}, "warmup_before": false, "navigation": {"title": {"presses": 1}}});
    run
}

fn phase<'a>(ld: &'a Value, id: &str) -> &'a Value {
    ld["phases"].as_array().unwrap().iter().chain(ld["totals"].as_array().unwrap()).find(|p| p["id"] == id).unwrap_or_else(|| panic!("{id}: {ld}"))
}

#[test]
fn loading_phases_times_and_measurements() {
    let run = fixture_run();
    let profile = get_profile("victory", &Source::embedded()).unwrap();
    let tg = run.meta["navigation"]["title"].clone();
    let ld = loading_block(&run, &profile, &run.meta, 1076.702, Some(&tg));
    assert_eq!(ld["kind"], "loading");
    let s = |id: &str| phase(&ld, id)["s"].as_f64().unwrap_or_else(|| panic!("{id}: {ld}"));
    assert_eq!(s("launch_to_window"), 4.764);
    assert_eq!(s("window_to_title"), 14.673);
    assert_eq!(s("press_to_first_world_frame"), 35.35);
    assert_eq!(s("first_world_frame_to_ready"), 18.354);
    assert_eq!(s("launch_to_title"), 19.437);
    assert_eq!(s("launch_to_first_world_frame"), 54.93);
    assert_eq!(s("launch_to_ready"), 73.284);
    assert_eq!(s("launch_to_t0"), 76.702);
    assert_eq!((ld["shader_cache_at_launch"].as_str(), ld["title_presses"].as_u64()), (Some("stale"), Some(1)));

    // before the layer's first frame: no frame times, said why
    let st = &phase(&ld, "launch_to_window")["stats"];
    assert_eq!(st["frame_time"]["status"], "not_measured");
    assert!(st["frame_time"]["reason"].as_str().unwrap().contains("first presented frame"), "{st}");
    assert_eq!(st["memory"]["private_commit_gib"]["status"], "measured");
    // the world load: one 300 ms frame, 50 MiB/s read
    let st = &phase(&ld, "press_to_first_world_frame")["stats"];
    let ft = &st["frame_time"];
    assert_eq!((ft["ge_100ms"].as_u64(), ft["ge_250ms"].as_u64(), ft["ge_1000ms"].as_u64(), ft["longest_ms"].as_f64()), (Some(1), Some(1), Some(0), Some(300.0)), "{ft}");
    assert_eq!(st["disk_read"]["mib_per_s_median"].as_f64(), Some(50.0), "{st}");
    assert_eq!(st["disk_read"]["total_mib"].as_f64(), Some(1700.0), "{st}");
    assert_eq!(st["hard_faults"]["count"].as_i64(), Some(102), "{st}");
    assert_eq!(st["cpu"]["host_busiest_core_pct"]["peak"].as_f64(), Some(90.0), "{st}");
    // no nvidia-smi or GPU engine samples: not_measured with a reason, never 0
    assert_eq!(st["gpu"]["utilisation_pct"]["status"], "not_measured");
    assert!(st["gpu"]["utilisation_pct"]["reason"].is_string() && st["gpu"]["utilisation_pct"].get("median").is_none(), "{st}");
    assert_eq!(st["compiles"]["status"], "not_measured", "no stats line while the world loads: {st}");
    // the scene settling: the 1.5 s frame and the pipelines being made
    let st = &phase(&ld, "first_world_frame_to_ready")["stats"];
    assert_eq!((st["frame_time"]["ge_1000ms"].as_u64(), st["frame_time"]["longest_ms"].as_f64()), (Some(1), Some(1500.0)), "{st}");
    let c = &st["compiles"];
    assert_eq!((c["lines"].as_u64(), c["lines_with_compiles"].as_u64(), c["max_being_made"].as_i64()), (Some(3), Some(1), Some(12)), "{c}");
    assert_eq!(c["total_made"]["status"], "not_measured", "{c}");
    let mem = &st["memory"]["private_commit_gib"];
    assert_eq!((mem["median"].as_f64(), mem["peak"].as_f64()), (Some(8.4), Some(9.3)), "{mem}");
}

#[test]
fn a_missing_mark_is_not_measured_never_zero() {
    let mut run = fixture_run();
    run.events.retain(|e| e["event"] != "title_detected" && e["event"] != "ready");
    let profile = get_profile("victory", &Source::embedded()).unwrap();
    let ld = loading_block(&run, &profile, &run.meta, 1076.702, None);
    for id in ["window_to_title", "first_world_frame_to_ready", "launch_to_title", "launch_to_ready"] {
        let p = phase(&ld, id);
        assert_eq!((p["status"].as_str(), p["s"].is_null()), (Some("not_measured"), true), "{p}");
        assert!(p["reason"].as_str().unwrap().starts_with("no "), "{p}");
        assert!(p.get("stats").is_none(), "{p}");
    }
    assert_eq!(phase(&ld, "launch_to_window")["status"], "measured");
    assert_eq!(ld["title_presses"].as_u64(), Some(1), "counted from the key events without a title gate record");
    // the CSVs' phase column uses the phases with both ends
    let ids: Vec<String> = load_marks(&run).phase_windows().into_iter().map(|p| p.0).collect();
    assert_eq!(ids, ["launch_to_window", "press_to_first_world_frame"]);
}

#[test]
fn the_warm_up_record_reaches_the_loading_section_and_the_summary() {
    let run = fixture_run();
    let profile = get_profile("victory", &Source::embedded()).unwrap();
    // no warm-up pass: no record
    assert!(loading_block(&run, &profile, &run.meta, 1076.702, None).get("warmup").is_none());
    // a measured run after a warm-up pass: the pass's record from run.json
    let mut meta = run.meta.clone();
    meta["warmup_before"] = serde_json::json!(true);
    meta["warmup_summary"] = serde_json::json!({"status": "measured", "duration_s": 280.5, "route_s": 230.0, "drain_s": 12.25, "drained": true,
        "compiles": {"status": "measured", "source": "stats line: pipelines being made", "samples": 56, "samples_with_compiles": 30, "max_being_made": 1211.0,
                     "made_total": {"status": "not_measured", "reason": "x"}, "peak_rate_per_s": 25.3, "being_made_at_end": 0.0}});
    let ld = loading_block(&run, &profile, &meta, 1076.702, None);
    assert_eq!(ld["warmup"]["pass"], "the warm-up pass before this run");
    assert_eq!(ld["warmup"]["duration_s"], 280.5);
    let text = bench_core::summarize::loading_section(&ld).join("
");
    assert!(text.contains("Shader warm-up (the warm-up pass before this run): 280.5 s from the first world frame (route 230.0 s, then 12.2 s until the compiles finished); up to 1211 pipelines being made, up to 25.3 made per second (stats line: pipelines being made)."), "{text}");
    // a warm-up pass that stopped before its record: not measured, with the reason
    let mut meta = run.meta.clone();
    meta["warmup_pass"] = serde_json::json!(true);
    let ld = loading_block(&run, &profile, &meta, 1076.702, None);
    assert_eq!(ld["warmup"]["status"], "not_measured");
    assert!(ld["warmup"]["reason"].as_str().unwrap().starts_with("no warm-up record"));
}

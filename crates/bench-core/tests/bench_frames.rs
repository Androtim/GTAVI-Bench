// SPDX-License-Identifier: GPL-3.0-or-later
//! Frame times measured by the tool from the game's present events, for a port that logs none
//! per frame: a synthetic ETW event stream goes through the present tracker into `presents.csv`,
//! the run folder reader turns the presents into per-frame times, and the report's statistics,
//! source and summary say who measured them (Rust only: the Python prototype has no counterpart).
//! Since 2026-12-04 the present events are the source for a port with its own per-frame log too,
//! when they cover the measured segments; the port's log is then the cross-check.

use bench_core::presents::{self, EventIn, Tracker};
use bench_core::*;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

const PID: u32 = 4242;
const FREQ: i64 = 10_000_000;
const FPS: f64 = 60.0;
/// every tenth present is discarded by the compositor: it still counts as a frame of the game
const DROP_EVERY: u64 = 10;

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn synthetic_run() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden/synthetic-run")
}

fn build(run: &runfolder::RunData) -> Value {
    let fixture = Source::dir(repo().join("tests/fixtures/definitions"));
    let sc = defs::load_scenario("indoor", &fixture).unwrap();
    let path = defs::load_path(sc.data["path"].as_str().unwrap(), &fixture).unwrap();
    let preset = defs::load_preset(sc.data["preset"].as_str().unwrap(), &fixture).unwrap();
    let opt = BuildOptions { generated_at: Some(1767225600.0), generator_version: Some("0.1.0".into()), ..Default::default() };
    report::build(run, &sc, &path, &preset, &fixture, &opt).unwrap()
}

fn codes(r: &Value) -> Vec<String> {
    r["validity"]["flags"].as_array().unwrap().iter().map(|f| f["code"].as_str().unwrap().to_string()).collect()
}

/// A copy of the synthetic run without its per-frame log (as a port that logs none leaves it),
/// with `presents.csv` written from a synthetic ETW event stream over the same seconds and
/// run.json's `external_tools` replaced by `tools`.
fn run_without_frame_log(name: &str, tools: Value, with_presents: bool) -> PathBuf {
    let src = synthetic_run();
    let dir = std::env::temp_dir().join(format!("gtavi-bench-benchframes-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    for e in std::fs::read_dir(&src).unwrap() {
        let e = e.unwrap();
        if e.file_name() != "frames.csv" {
            std::fs::copy(e.path(), dir.join(e.file_name())).unwrap();
        }
    }
    let span = {
        let orig = runfolder::load(&src, false).unwrap();
        let f = orig.frames.unwrap();
        (f.first().unwrap().0, f.last().unwrap().0)
    };
    if with_presents {
        std::fs::write(dir.join("presents.csv"), presents_csv_from_events(span, FPS)).unwrap();
    }
    let mut meta: Value = serde_json::from_str(&std::fs::read_to_string(dir.join("run.json")).unwrap()).unwrap();
    meta["external_tools"] = tools;
    std::fs::write(dir.join("run.json"), serde_json::to_string_pretty(&meta).unwrap()).unwrap();
    dir
}

/// The events of the game presenting at FPS through a composed flip swap chain over `span`
/// (epoch seconds), plus another process presenting at 30 fps, fed in time order to the tracker
/// of the game's PID, as the ETW session does; returns its `presents.csv`.
fn presents_csv_from_events(span: (f64, f64), fps: f64) -> String {
    let n = ((span.1 - span.0) * fps).floor() as u64 + 1;
    let mut events = presents::synthetic_composed_flip(PID, 1, 0, FREQ, fps, 0, n, DROP_EVERY);
    events.extend(presents::synthetic_composed_flip(PID + 1, 9, 0, FREQ, 30.0, 0, n / 2, 0));
    events.sort_by_key(|e| e.5);
    let mut t = Tracker::new(PID, FREQ);
    for e in &events {
        t.feed(&EventIn { provider: e.0, id: e.1, version: e.2, pid: e.3, tid: e.4, qpc: e.5, ptr64: true, data: &e.6 });
    }
    let (records, _) = t.finish_all();
    assert_eq!(records.len() as u64, n, "only the game's presents are tracked");
    presents::presents_csv(&records, FREQ, &|q| span.0 + q as f64 / FREQ as f64)
}

#[test]
fn present_events_become_the_frame_times_of_a_layer_without_a_frame_log() {
    let dir = run_without_frame_log("etw", json!({
        "presentmon": {"status": "not_found", "reason": "PresentMon is not on PATH and no presentmon_path is set"},
        "present_etw": {"status": "measured", "source": "etw-native", "events_lost": 0, "rights": {"ok": true, "how": "member of Performance Log Users"}},
    }), true);
    let run = runfolder::load(&dir, false).unwrap();
    assert_eq!(run.frames_by.as_deref(), Some(runfolder::FRAMES_BY_ETW));
    let f = run.frames.as_ref().unwrap();
    // every present after the first is a frame, the discarded ones included
    let rows = run.present_rows.as_ref().unwrap();
    assert_eq!(f.len(), rows.len() - 1);
    assert!(rows.iter().any(|r| r.state == "discarded"), "the stream has discarded presents");
    assert!(f.iter().all(|(_, ms)| (ms - 1000.0 / FPS).abs() < 0.01), "{:?}", &f[..5]);

    let r = build(&run);
    assert_eq!(report::validate(&r), Vec::<String>::new());
    let src = &r["frame_time_source"];
    assert_eq!((src["kind"].as_str(), src["by"].as_str(), src["exact"].as_bool()), (Some("present_events"), Some("bench"), Some(true)), "{src}");
    assert_eq!(src["label"], report::FRAMES_LABEL_BENCH);
    assert!(!codes(&r).contains(&"APPROXIMATE_FRAME_TIMES".to_string()), "{:?}", codes(&r));
    // the same stats path as a port's own per-frame log: per-frame fps and percentiles
    let measured: Vec<&Value> = r["segments"].as_array().unwrap().iter().filter(|s| s["measured"] == true).collect();
    assert!(!measured.is_empty());
    for s in &measured {
        let st = &s["frame_time"];
        assert_eq!(st["method"], "exact_per_frame", "{st}");
        assert!(st["frames"].as_u64().unwrap() > 100, "{st}");
        assert!((st["mean_fps"].as_f64().unwrap() - FPS).abs() < 0.1, "{st}");
        assert!((st["p99_ms"].as_f64().unwrap() - 1000.0 / FPS).abs() < 0.01, "{st}");
        assert_eq!(st["hitches"]["ge_50ms"]["count"], 0, "{st}");
    }
    let col = |n: &str| r["collectors"].as_array().unwrap().iter().find(|c| c["name"] == n).unwrap()["status"].clone();
    assert_eq!((col("present_etw"), col("layer_frame_log")), (json!("measured"), json!("not_measured")));
    // rendered frames are not counted twice from the same presents
    let fg = &r["run_summary"]["framegen"];
    assert!(fg["rendered_frames"].is_null() && fg["reason"].as_str().unwrap().contains("the frame times are its presents"), "{fg}");
    let s = summarize::summarize(&r);
    assert!(s.contains("- Frame times: Windows present events, measured by Bench (present_events, exact)"), "{s}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_capture_that_did_not_measure_leaves_the_layer_source_and_says_why() {
    let dir = run_without_frame_log("failed", json!({
        "presentmon": {"status": "not_found", "reason": "PresentMon is not on PATH"},
        "present_etw": {"status": "failed", "reason": "the session lost events (3 events, 0 buffers): counts would be incomplete"},
    }), true);
    let run = runfolder::load(&dir, false).unwrap();
    assert!(run.frames.is_none() && run.frames_by.is_none(), "presents of a capture that failed are not frame times");
    let r = build(&run);
    assert_eq!(report::validate(&r), Vec::<String>::new());
    assert_eq!((r["frame_time_source"]["by"].as_str(), r["frame_time_source"]["exact"].as_bool()), (Some("layer"), Some(false)));
    let f = r["validity"]["flags"].as_array().unwrap().iter().find(|f| f["code"] == "APPROXIMATE_FRAME_TIMES").unwrap().clone();
    assert!(f["detail"].as_str().unwrap().contains("Bench's own present capture gave no frame times (failed: the session lost events"), "{f}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn presentmon_displayed_frames_when_the_own_capture_did_not_run() {
    // the synthetic run's present-trace.csv stands in for PresentMon's displayed frames
    let dir = run_without_frame_log("presentmon", json!({
        "presentmon": {"status": "measured", "found": "PATH", "rows": 100},
        "present_etw": {"status": "not_needed", "reason": "PresentMon is measuring the presents"},
    }), false);
    let run = runfolder::load(&dir, false).unwrap();
    assert_eq!(run.frames_by.as_deref(), Some(runfolder::FRAMES_BY_PRESENTMON));
    assert_eq!(run.frames, run.presents);
    let r = build(&run);
    assert_eq!(report::validate(&r), Vec::<String>::new());
    assert_eq!(r["frame_time_source"]["label"], report::FRAMES_LABEL_PRESENTMON);
    let _ = std::fs::remove_dir_all(&dir);
}

/// The synthetic run with its own per-frame log (16 ms frames) and `presents.csv` from the ETW
/// stream at `fps` over `share` of the log's span, `external_tools` set to `tools`.
fn run_with_frame_log(name: &str, tools: Value, fps: f64, share: f64, elevated: Option<bool>) -> PathBuf {
    let dir = run_without_frame_log(name, tools, false);
    std::fs::copy(synthetic_run().join("frames.csv"), dir.join("frames.csv")).unwrap();
    let f = runfolder::load(&synthetic_run(), false).unwrap().frames.unwrap();
    let (a, b) = (f.first().unwrap().0, f.last().unwrap().0);
    if fps > 0.0 {
        std::fs::write(dir.join("presents.csv"), presents_csv_from_events((a, a + (b - a) * share), fps)).unwrap();
    }
    if let Some(e) = elevated {
        let mut meta: Value = serde_json::from_str(&std::fs::read_to_string(dir.join("run.json")).unwrap()).unwrap();
        meta["bench_elevated"] = json!(e);
        std::fs::write(dir.join("run.json"), serde_json::to_string_pretty(&meta).unwrap()).unwrap();
    }
    dir
}

fn etw_measured() -> Value {
    json!({"presentmon": {"status": "not_found"},
           "present_etw": {"status": "measured", "source": "etw-native", "events_lost": 0, "rights": {"ok": true, "how": "administrator (elevated)"}}})
}

#[test]
fn present_events_replace_a_layers_own_frame_log_when_elevated() {
    let dir = run_with_frame_log("own", etw_measured(), FPS, 1.0, Some(true));
    let run = runfolder::load(&dir, false).unwrap();
    // the reader keeps both: the port's log in frames, the presents beside it
    assert!(run.frames_by.is_none() && run.present_frames.is_some());
    let r = build(&run);
    assert_eq!(report::validate(&r), Vec::<String>::new());
    let src = &r["frame_time_source"];
    assert_eq!((src["kind"].as_str(), src["by"].as_str(), src["label"].as_str()), (Some("present_events"), Some("bench"), Some(report::FRAMES_LABEL_BENCH)), "{src}");
    assert!(src.get("fallback_reason").is_none(), "{src}");
    // the segments' frame times are the presents' (60 fps), not the port's 16 ms frames
    for s in r["segments"].as_array().unwrap().iter().filter(|s| s["measured"] == true) {
        assert!((s["frame_time"]["median_ms"].as_f64().unwrap() - 1000.0 / FPS).abs() < 0.01, "{}", s["frame_time"]);
    }
    // the port's log is the cross-check: 16.0 against 16.7 ms agrees (within max(1 ms, 5 %))
    let xc = &src["cross_check"];
    assert_eq!(xc["agree"], true, "{xc}");
    let segs = xc["segments"].as_array().unwrap();
    assert!(!segs.is_empty());
    for s in segs {
        assert!((s["median_diff_ms"].as_f64().unwrap() - (1000.0 / FPS - 16.0)).abs() < 0.01, "{s}");
        assert!(s["log_frames"].as_u64().unwrap() > 100 && s["present_frames"].as_u64().unwrap() > 100, "{s}");
    }
    assert!(!codes(&r).contains(&"FRAME_SOURCES_DISAGREE".to_string()), "{:?}", codes(&r));
    // the port's log still counts as measured, and still gives the rendered frames
    let col = |n: &str| r["collectors"].as_array().unwrap().iter().find(|c| c["name"] == n).unwrap()["status"].clone();
    assert_eq!((col("present_etw"), col("layer_frame_log")), (json!("measured"), json!("measured")));
    assert!(r["run_summary"]["framegen"]["rendered_frames"].as_u64().unwrap() > 0, "{}", r["run_summary"]["framegen"]);
    // the words: the image says administrator, the HTML and summary too, with the cross-check
    assert_eq!(report::frame_time_card_line(&r).as_deref(), Some("Frame times: Windows present events (run as administrator)"));
    assert_eq!(report::frame_time_line(&r).as_deref(), Some("Frame times: Windows present events (run as administrator)"));
    let s = summarize::summarize(&r);
    assert!(s.contains("- Cross-check: the port's log agrees (largest difference: median 0.7 ms, p95 0.7 ms)"), "{s}");
    let html = htmlreport::render(&r, &htmlreport::Assets::default());
    assert!(html.contains("Windows present events (run as administrator)") && html.contains("Cross-check"), "html lacks the lines");
    // the graph's frame series follows the report's source
    let mut again = runfolder::load(&dir, false).unwrap();
    assert!(runfolder::use_present_frames(&mut again));
    assert_eq!(again.frames_by.as_deref(), Some(runfolder::FRAMES_BY_ETW));
    assert_eq!(again.layer_frames, run.frames);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_capture_by_performance_log_users_is_used_without_the_administrator_words() {
    let dir = run_with_frame_log("plu", etw_measured(), FPS, 1.0, Some(false));
    let r = build(&runfolder::load(&dir, false).unwrap());
    assert_eq!(r["frame_time_source"]["by"], "bench");
    assert_eq!(report::frame_time_card_line(&r).as_deref(), Some("Frame times: Windows present events"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn sparse_present_events_leave_the_port_log_and_say_why() {
    // presents over the first fifth of the run only: the later segments have none
    let dir = run_with_frame_log("sparse", etw_measured(), FPS, 0.2, Some(true));
    let r = build(&runfolder::load(&dir, false).unwrap());
    assert_eq!(report::validate(&r), Vec::<String>::new());
    let src = &r["frame_time_source"];
    assert_eq!((src["kind"].as_str(), src["by"].as_str()), (Some("per_frame_csv"), Some("layer")), "{src}");
    assert!(src["fallback_reason"].as_str().unwrap().starts_with("the present events were too sparse in "), "{src}");
    assert!(src.get("cross_check").is_none());
    // the image: the source only; the HTML line gives the reason
    assert_eq!(report::frame_time_card_line(&r).as_deref(), Some("Frame times: from the port's log"));
    assert!(report::frame_time_line(&r).unwrap().starts_with("Frame times: from the port's log (present events not used: the present events were too sparse in "));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn more_presents_than_frames_leave_the_port_log() {
    // 120 presents a second against the port's 62.5 frames: frame generation, not the same frames
    let dir = run_with_frame_log("fg", etw_measured(), 120.0, 1.0, Some(true));
    let r = build(&runfolder::load(&dir, false).unwrap());
    assert_eq!(r["frame_time_source"]["by"], "layer");
    assert!(r["frame_time_source"]["fallback_reason"].as_str().unwrap().contains("frame generation"), "{}", r["frame_time_source"]);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn sources_that_disagree_are_flagged() {
    // 40 presents a second (25 ms) against the port's 16 ms frames: enough presents, not the same times
    let dir = run_with_frame_log("disagree", etw_measured(), 40.0, 1.0, Some(true));
    let r = build(&runfolder::load(&dir, false).unwrap());
    assert_eq!(report::validate(&r), Vec::<String>::new());
    assert_eq!(r["frame_time_source"]["by"], "bench");
    assert_eq!(r["frame_time_source"]["cross_check"]["agree"], false);
    let f = r["validity"]["flags"].as_array().unwrap().iter().find(|f| f["code"] == "FRAME_SOURCES_DISAGREE").unwrap().clone();
    assert_eq!(f["severity"], "warn");
    assert!(f["detail"].as_str().unwrap().contains("median 25.0 vs 16.0 ms"), "{f}");
    assert!(summarize::summarize(&r).contains("- Cross-check: the port's log disagrees"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn not_elevated_the_port_log_stays_and_only_the_html_says_so() {
    let dir = run_with_frame_log("notadmin", json!({"presentmon": {"status": "not_found"}, "present_etw": {"status": "no_rights", "reason": "access denied"}}), 0.0, 1.0, Some(false));
    let r = build(&runfolder::load(&dir, false).unwrap());
    assert_eq!(report::validate(&r), Vec::<String>::new());
    let src = &r["frame_time_source"];
    assert_eq!(src["by"], "layer");
    assert_eq!(src["fallback_reason"], "Bench was not run as administrator, so Windows gave it no present events");
    assert_eq!(report::frame_time_card_line(&r).as_deref(), Some("Frame times: from the port's log"));
    assert_eq!(report::frame_time_line(&r), Some(format!("Frame times: from the port's log ({})", report::NOT_ADMIN_NOTE)));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn without_the_rights_the_report_says_bench_cannot_measure() {
    let dir = run_without_frame_log("norights", json!({
        "presentmon": {"status": "not_found", "reason": "PresentMon is not on PATH"},
        "present_etw": {"status": "no_rights", "reason": "access denied"},
    }), false);
    let run = runfolder::load(&dir, false).unwrap();
    let r = build(&run);
    let f = r["validity"]["flags"].as_array().unwrap().iter().find(|f| f["code"] == "APPROXIMATE_FRAME_TIMES").unwrap().clone();
    assert!(f["detail"].as_str().unwrap().ends_with(presents::NO_CAPTURE_RIGHTS), "{f}");
    let _ = std::fs::remove_dir_all(&dir);
}

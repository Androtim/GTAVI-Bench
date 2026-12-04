// SPDX-License-Identifier: GPL-3.0-or-later
//! The result image, HTML report and summary say where the frame times came from and whether
//! Bench ran elevated (owner, 2026-12-04: "does the resulting image mention that it ran elevated").

use bench_core::*;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn build_with(meta_patch: impl FnOnce(&mut Value), drop_frames: bool) -> Value {
    let mut run = runfolder::load(&Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden/synthetic-run"), false).unwrap();
    meta_patch(&mut run.meta);
    if drop_frames {
        run.frames = None;
        run.summary_from_stats = true;
    }
    let fixture = Source::dir(repo().join("tests/fixtures/definitions"));
    let sc = defs::load_scenario("indoor", &fixture).unwrap();
    let path = defs::load_path(sc.data["path"].as_str().unwrap(), &fixture).unwrap();
    let preset = defs::load_preset(sc.data["preset"].as_str().unwrap(), &fixture).unwrap();
    let opt = BuildOptions { generated_at: Some(1767225600.0), generator_version: Some("0.1.0".into()), ..Default::default() };
    report::build(&run, &sc, &path, &preset, &fixture, &opt).unwrap()
}

#[test]
fn the_line_for_each_of_the_three_cases() {
    // the port's own per-frame log (the synthetic run's), Bench elevated or not: not Bench's measurement
    let layer = build_with(|m| m["bench_elevated"] = json!(true), false);
    assert_eq!(report::frame_time_line(&layer).as_deref(), Some("Frame times: from the port's log"));
    // not elevated: the port's log still gives the frame times, but there is no display data
    let mut plain = layer.clone();
    plain["frame_time_source"]["bench_elevated"] = json!(false);
    assert_eq!(report::frame_time_line(&plain), Some(format!("Frame times: from the port's log ({})", report::NOT_ADMIN_NOTE)));
    // the result image says nothing about elevation when Bench was not elevated (owner, 2026-12-04)
    assert_eq!(report::frame_time_card_line(&plain).as_deref(), Some("Frame times: from the port's log"));
    assert_eq!(report::frame_time_card_line(&layer).as_deref(), Some("Frame times: from the port's log"));
    // measured by Bench from present events, elevated
    let mut bench = layer.clone();
    bench["frame_time_source"] = json!({"kind": "present_events", "exact": true, "by": "bench", "bench_elevated": true, "present_capture": "measured"});
    assert_eq!(report::frame_time_line(&bench).as_deref(), Some("Frame times: Windows present events (run as administrator)"));
    assert_eq!(report::frame_time_card_line(&bench).as_deref(), Some("Frame times: Windows present events (run as administrator)"));
    // 5 s averages only: no frame log, no rights
    let avg = build_with(|m| {
        m["bench_elevated"] = json!(false);
        m["external_tools"] = json!({"presentmon": {"status": "not_found"}, "present_etw": {"status": "no_rights", "reason": "access denied"}});
    }, true);
    assert_eq!(avg["frame_time_source"]["kind"], "stats_line_average");
    assert_eq!(report::frame_time_line(&avg), Some(format!("Frame times: 5 s averages only ({})", report::NOT_ADMIN_NOTE)));
    assert_eq!(report::frame_time_card_line(&avg).as_deref(), Some("Frame times: 5 s averages only"));
    assert_eq!(avg["frame_time_source"]["fallback_reason"], "Bench was not run as administrator, so Windows gave it no present events");
    // a report from before the field: no line
    assert_eq!(report::frame_time_line(&json!({})), None);
}

#[test]
fn the_report_records_elevation_and_the_capture_state() {
    let r = build_with(|m| {
        m["bench_elevated"] = json!(false);
        m["external_tools"] = json!({"presentmon": {"status": "not_found"}, "present_etw": {"status": "no_rights"}});
    }, true);
    assert_eq!(report::validate(&r), Vec::<String>::new());
    assert_eq!(r["run"]["bench_elevated"], false);
    assert_eq!(r["frame_time_source"]["bench_elevated"], false);
    assert_eq!(r["frame_time_source"]["present_capture"], "no_rights");
    // the states run.json records
    for (st, want) in [("measured", "measured"), ("no_rights", "no_rights"), ("failed", "failed"), ("disabled", "off"), ("not_needed", "off")] {
        assert_eq!(report::present_capture_state(&json!({"present_etw": {"status": st}})), want, "{st}");
    }
    assert_eq!(report::present_capture_state(&json!({})), "off");
    // an older run.json has no bench_elevated: null, and no suffix
    let old = build_with(|_| {}, true);
    assert!(old["frame_time_source"].get("bench_elevated").is_none() && old["run"].get("bench_elevated").is_none());
    assert_eq!(report::validate(&old), Vec::<String>::new());
    assert_eq!(report::frame_time_line(&old).as_deref(), Some("Frame times: 5 s averages only"));
    assert_eq!(report::frame_time_card_line(&old).as_deref(), Some("Frame times: 5 s averages only"));
    assert!(old["frame_time_source"].get("fallback_reason").is_none(), "nothing recorded about the capture: no reason");
}

#[test]
fn summary_html_and_card_carry_the_line() {
    let r = build_with(|m| m["bench_elevated"] = json!(true), false);
    let s = summarize::summarize(&r);
    assert!(s.contains("- Frame times: from the port's log; Bench elevated: yes; own present capture: off"), "{s}");
    let html = htmlreport::render(&r, &htmlreport::Assets::default());
    assert!(html.contains("Frame times: <b>from the port&#39;s log</b>") || html.contains("Frame times: <b>from the port's log</b>"), "html lacks the line");
    let png = card::render(&r, None, &[], "GTAVI-Bench test").unwrap();
    assert!(png.starts_with(&[0x89, b'P', b'N', b'G']));
}

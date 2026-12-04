// SPDX-License-Identifier: GPL-3.0-or-later
//! The input guard's events (bench-win `inputguard`) in the report: input during a measured shot
//! is flagged on that shot (USER_INPUT_DURING_SHOT, warn: the shot stays counted), the game window in front flags it
//! (WINDOW_FOCUSED_DURING_SHOT), and the report's `input_guard` block lists both. Runs without
//! the guard's events get neither the flags nor the block (Rust only: no Python counterpart).

use bench_core::*;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn synthetic_run() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden/synthetic-run")
}

struct Case {
    fixture: Source,
    sc: Loaded,
    path: Loaded,
    preset: Loaded,
}

fn case() -> Case {
    let fixture = Source::dir(repo().join("tests/fixtures/definitions"));
    let sc = defs::load_scenario("indoor", &fixture).unwrap();
    let path = defs::load_path(sc.data["path"].as_str().unwrap(), &fixture).unwrap();
    let preset = defs::load_preset(sc.data["preset"].as_str().unwrap(), &fixture).unwrap();
    Case { fixture, sc, path, preset }
}

fn build(c: &Case, run: &runfolder::RunData) -> Value {
    let opt = BuildOptions { generated_at: Some(1767225600.0), generator_version: Some("0.1.0".into()), ..Default::default() };
    report::build(run, &c.sc, &c.path, &c.preset, &c.fixture, &opt).unwrap()
}

fn flag(r: &Value, code: &str) -> Option<Value> {
    r["validity"]["flags"].as_array().unwrap().iter().find(|f| f["code"] == code).cloned()
}

fn guard(kind: &str, t: f64, extra: Value) -> Value {
    let mut e = json!({"event": "input-guard", "kind": kind, "t": t});
    for (k, v) in extra.as_object().unwrap() {
        e[k] = v.clone();
    }
    e
}

#[test]
fn input_in_a_shot_invalidates_it_and_focus_flags_it() {
    let c = case();
    let mut run = runfolder::load(&synthetic_run(), true).unwrap();
    let base = build(&c, &run);
    assert!(base.get("input_guard").is_none(), "no guard events, no block");
    let t0 = run.markers.iter().find(|m| m["event"] == "t0").and_then(|m| m["t"].as_f64()).unwrap();
    let measured: Vec<TimelineEntry> = defs::plan(&c.path.data).into_iter().filter(|e| e.measured).collect();
    assert!(measured.len() >= 2, "{measured:?}");
    let (s1, s2) = (&measured[0], &measured[1]);
    let mid = |e: &TimelineEntry| t0 + (e.start + e.end) / 2.0;
    // the guard starts at t0 with the game window behind; the window comes to the front in the first
    // shot (no input), then a controller moves in the second with the window behind again
    run.events.push(guard("start", t0, json!({"foreground": false, "pads_watched": true, "keyboard_mouse_watched": true, "real_input_ignored": null})));
    run.events.push(guard("focus", mid(s1), json!({"foreground": true})));
    run.events.push(guard("focus", mid(s1) + 1.0, json!({"foreground": false})));
    run.events.push(guard("input", mid(s2), json!({"source": "pad", "foreground": false})));
    run.events.push(guard("stop", t0 + measured.last().unwrap().end + 1.0, json!({"polls": 100})));
    let r = build(&c, &run);
    assert_eq!(report::validate(&r), Vec::<String>::new());
    let u = flag(&r, "USER_INPUT_DURING_SHOT").expect("USER_INPUT_DURING_SHOT");
    assert_eq!((u["severity"].as_str(), u["segments"].clone()), (Some("warn"), json!([s2.id])), "{u}");
    assert!(u["detail"].as_str().unwrap().contains("pad"), "{u}");
    let w = flag(&r, "WINDOW_FOCUSED_DURING_SHOT").expect("WINDOW_FOCUSED_DURING_SHOT");
    assert_eq!((w["severity"].as_str(), w["segments"].clone()), (Some("warn"), json!([s1.id])), "{w}");
    let shot = |id: &str| r["shots"].as_array().unwrap().iter().find(|s| s["id"] == id).cloned().unwrap();
    let (a, b) = (shot(s1.shot.as_deref().unwrap()), shot(s2.shot.as_deref().unwrap()));
    let was_valid = |id: &str| base["shots"].as_array().unwrap().iter().find(|s| s["id"] == id).unwrap()["valid"] == json!(true);
    assert_eq!(a["valid"], json!(was_valid(s1.shot.as_deref().unwrap())), "a window in front alone does not invalidate: {a}");
    assert_eq!(b["valid"], json!(was_valid(s2.shot.as_deref().unwrap())), "input is a warning, the shot stays counted: {b}");
    assert!(b["flags"].as_array().unwrap().contains(&json!("USER_INPUT_DURING_SHOT")));
    let g = &r["input_guard"];
    assert_eq!(g["shots_with_input"], json!([s2.shot]), "{g}");
    assert_eq!(g["shots_with_window_in_front"], json!([s1.shot]), "{g}");
    assert_eq!((g["real_input_ignored"].clone(), g["stopped"].clone()), (Value::Null, json!(true)));
}

#[test]
fn a_window_left_in_front_covers_every_later_shot_and_names_the_ignore_switch() {
    let c = case();
    let mut run = runfolder::load(&synthetic_run(), true).unwrap();
    let t0 = run.markers.iter().find(|m| m["event"] == "t0").and_then(|m| m["t"].as_f64()).unwrap();
    let measured: Vec<TimelineEntry> = defs::plan(&c.path.data).into_iter().filter(|e| e.measured).collect();
    // in front from the start, no stop event (the run ended abruptly); one key in the last shot
    run.events.push(guard("start", t0, json!({"foreground": true, "pads_watched": false, "keyboard_mouse_watched": true,
                                              "real_input_ignored": "VICTORY_SCRIPTED_INPUT_ONLY=1"})));
    let last = measured.last().unwrap();
    run.events.push(guard("input", t0 + last.start + 0.5, json!({"source": "keyboard-mouse", "foreground": true})));
    let r = build(&c, &run);
    assert_eq!(report::validate(&r), Vec::<String>::new());
    let w = flag(&r, "WINDOW_FOCUSED_DURING_SHOT").unwrap();
    assert_eq!(w["segments"].as_array().unwrap().len(), measured.len(), "{w}");
    let u = flag(&r, "USER_INPUT_DURING_SHOT").unwrap();
    assert_eq!(u["segments"], json!([last.id]));
    assert!(u["detail"].as_str().unwrap().contains("VICTORY_SCRIPTED_INPUT_ONLY=1"), "{u}");
    assert_eq!(r["input_guard"]["stopped"], false);
    assert_eq!(r["input_guard"]["pads_watched"], false);
}

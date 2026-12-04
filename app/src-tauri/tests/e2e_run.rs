// SPDX-License-Identifier: GPL-3.0-or-later
//! End to end through the real Service: `start_run` against bench-win's test-only `fake_game` (a
//! stand-in for "layer + game": hidden window, play log with stats lines, per-frame CSV, key file,
//! camera block, pipeline cache on close). Never the real game, never a real compat layer, never a
//! visible window, no desktop input. The standard path is scaled to 10 % of its length.

mod common;
use common::*;
use gtavi_bench_app::dto::*;
use gtavi_bench_app::real::{RealService, TestOptions};
use gtavi_bench_app::service::Service;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

#[test]
fn start_run_end_to_end_against_the_fake_game() {
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path();
    let layer = fake_victory(d);
    let game = d.join("game");
    write(&game.join("game_scarlett_master.exe"), b"MZ fake game: never run");
    write(&d.join("saves/fake-save/save.bin"), b"save");
    let defs = definitions(d, 0.1);
    let path: Value = serde_json::from_str(&std::fs::read_to_string(defs.join("paths/fake-standard.json")).unwrap()).unwrap();
    let poses: Vec<String> = path["poses"].as_object().unwrap().keys().cloned().collect();
    let cmap = camera_map(d, &poses);
    let home = d.join("home");
    let fwd = |p: &Path| p.to_string_lossy().replace('\\', "/");
    write(&home.join("config.toml"), format!(
        "[run]\nallow_launch = true\nclose_apps = []\n\n[cache]\nroot = \"{}\"\n\n[saves]\nroot = \"{}\"\n\n[camera]\nmap = \"{}\"\n\n[scout]\nenabled = true\ndirections = 2\ndistances_m = [15]\nlooks = [\"back\"]\nhold_s = 1\nmove_s = 2\n\n[collectors]\nnvidia_smi_path = \"{tool}\"\npresentmon_path = \"{tool}\"\n",
        fwd(&d.join("cache")), fwd(&d.join("saves")), fwd(&cmap), tool = fwd(&fake_game_exe())));
    let svc = RealService::with(home, TestOptions {
        legacy_layout: true,
        spawn_prefix: Some(vec![fake_game_exe().to_string_lossy().into_owned()]),
        allow_hidden_window: true,
        definitions: Some(defs),
        scenario: Some("fake-standard".into()),
        skip_system: true,
        pretest_seconds: Some(1.0),
        ..Default::default()
    });

    let det = svc.detect_layer(&layer).unwrap();
    assert_eq!(det.profile_id, "victory", "{det:?}");
    assert_ne!(det.support.level, SupportLevel::Unsupported, "{det:?}");
    let cache = svc.check_shader_cache(&layer, &game, "series-x-default", &Overrides::new()).unwrap();
    assert_eq!(cache.state, CacheState::Cold, "{cache:?}");

    let mut req = RunRequest { layer_path: layer.to_string_lossy().into_owned(), game_path: game.to_string_lossy().into_owned(),
        preset_id: "series-x-default".into(), overrides: Overrides::new(), output_dir: d.join("out").to_string_lossy().into_owned(),
        overlay: true, video: true, warmup: WarmupMode::Ask, advanced: AdvancedSettings::default() };
    let (tx, rx) = mpsc::channel();
    let sink = Arc::new(Collect { progress: Mutex::new(vec![]), done: Mutex::new(Some(tx)) });
    // a cold cache with no decision is refused
    let e = svc.start_run(req.clone(), sink.clone()).unwrap_err();
    assert_eq!(e.code, "cache-not-warm");
    req.warmup = WarmupMode::Warm;
    let req2 = req.clone();
    let h = svc.start_run(req.clone(), sink.clone()).unwrap();
    let r = rx.recv_timeout(Duration::from_secs(240)).expect("run finished");
    assert_eq!(r.run_id, h.run_id);
    assert_eq!(r.status, RunStatus::Completed, "{r:?}");
    let report_path = PathBuf::from(r.report_path.clone().unwrap());
    let rep: Value = serde_json::from_str(&std::fs::read_to_string(&report_path).unwrap()).unwrap();
    assert_eq!(rep["schema"], "gtavi-bench/report/1.6.0");
    assert_eq!(bench_core::report::validate(&rep), Vec::<String>::new());
    let runs: Vec<String> = std::fs::read_dir(d.join("out")).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    assert_eq!(runs.iter().filter(|n| n.ends_with("-warmup")).count(), 1, "{runs:?}");
    assert_eq!(rep["shader_cache"]["before_run"]["state"], "warm", "{}", rep["shader_cache"]);
    // the shot counter counts the path's shots (the scouting survey is not a shot)
    let path_shots = path["shots"].as_array().unwrap();
    assert_eq!(rep["run_summary"]["shots_total"].as_u64(), Some(path_shots.len() as u64));
    assert_eq!(rep["shots"].as_array().unwrap().len(), path_shots.len());
    assert!(rep["run_summary"]["shots_valid"].as_u64().unwrap() >= path_shots.len() as u64 / 2, "{}", rep["run_summary"]);
    // every shot played at its planned time, the whole timeline within its fixed length
    let flags_now = rep["validity"]["flags"].to_string();
    assert!(!flags_now.contains("SEGMENT_TIMING_DEVIATION") && !flags_now.contains("SEGMENT_INCOMPLETE"), "{flags_now}");
    assert!(!flags_now.contains("CAPABILITY_MISSING"), "the tool's own path player plays the moves (defect 18): {flags_now}");
    assert_eq!(rep["run_summary"]["timeline_s"], path["fixed_length_s"]);
    let mk = std::fs::read_to_string(report_path.parent().unwrap().join("markers.jsonl")).unwrap();
    for sh in path_shots {
        let id = sh["id"].as_str().unwrap();
        let end = mk.lines().find(|l| l.contains(&format!("\"event\":\"segment-end\",\"id\":\"{id}\""))).unwrap_or_else(|| panic!("{id} not played: {mk}"));
        assert!(end.contains("\"complete\":true"), "{end}");
    }
    // per-category summaries (indoor/outdoor x static/moving); the traffic shots carry their note
    let cats = &rep["run_summary"]["categories"];
    let mut counted = 0;
    for c in ["indoor-static", "indoor-moving", "outdoor-static", "outdoor-moving"] {
        let n = cats[c]["shots_total"].as_u64().unwrap();
        assert!(n >= 1, "{c}: {cats}");
        assert!(cats[c]["frame_time"]["frames"].as_u64().unwrap() > 30 * n, "{c}: {cats}");
        counted += n;
    }
    assert_eq!(counted, path_shots.len() as u64);
    for sh in path_shots.iter().filter(|s| s.get("dynamic_content").is_some()) {
        let row = rep["shots"].as_array().unwrap().iter().find(|r| r["id"] == sh["id"]).unwrap();
        assert_eq!(row["dynamic_content"], "traffic", "{}", row["id"]);
    }
    assert_eq!(rep["run"]["readiness"]["method"], "automatic", "{}", rep["run"]["readiness"]);
    assert_eq!(rep["run"]["exit"]["graceful"], true, "{}", rep["run"]["exit"]);
    for s in rep["shots"].as_array().unwrap() {
        assert!(s["frame_time"]["frames"].as_u64().unwrap() > 30, "{}", s["id"]);
        assert!(s.get("framegen").is_some());
    }
    assert!(rep["run_summary"].get("framegen").is_some());
    let events = std::fs::read_to_string(report_path.parent().unwrap().join("events.jsonl")).unwrap();
    // the overlay is asked for, the fake game's window is hidden: never started, never failed
    let run_json: Value = serde_json::from_str(&std::fs::read_to_string(report_path.parent().unwrap().join("run.json")).unwrap()).unwrap();
    assert_eq!(run_json["overlay_status"]["status"], "not started: the game window is hidden", "{}", run_json["overlay_status"]);
    assert!(run_json.get("partial").is_none(), "the final run.json replaces the provisional one");
    // the video: asked for, but Windows Graphics Capture needs a shown window; VIDEO_MISSING says why
    assert_eq!(run_json["video"]["status"], "not started", "{}", run_json["video"]);
    let vm = rep["validity"]["flags"].as_array().unwrap().iter().find(|f| f["code"] == "VIDEO_MISSING").cloned().expect("VIDEO_MISSING");
    assert!(vm["detail"].as_str().unwrap().contains("hidden"), "{vm}");
    assert!(!rep["validity"]["flags"].to_string().contains("COLLECTOR_DROPPED"), "{}", rep["validity"]["flags"]);
    assert!(!events.contains("tool-fatal") && !bench_win::emergency::is_armed(), "the fatal-error handler is disarmed after the run");
    assert!(events.contains("\"collectors\":{"), "per-collector sampler stats: {events}");
    let keys = events.lines().filter(|l| l.contains("\"event\":\"key\"")).count();
    assert_eq!(keys, 1, "exactly one A press per launch");
    assert_eq!(rep["run"]["title_gate"]["passed_by"], "tool press", "{}", rep["run"]["title_gate"]);
    assert!(report_path.parent().unwrap().join("summary.md").is_file());
    let hold = std::fs::read_to_string(report_path.parent().unwrap().join("camera-hold.csv")).unwrap();
    // the clock pin: paused for the whole path (flag 1, one h:m:s), restored at the end
    assert!(events.contains("\"event\":\"clock-pin\",\"pinned\":true") || events.contains("\"pinned\":true"), "{events}");
    let clocks: Vec<(String, String)> = hold.lines().skip(1).map(|l| { let c: Vec<&str> = l.split(',').collect(); (c[9].to_string(), c[10].to_string()) }).collect();
    assert!(clocks.len() > 10 && clocks.iter().all(|c| c.0 == "1" && c.1 == clocks[0].1), "{:?}", &clocks[..clocks.len().min(5)]);
    assert!(events.contains("\"event\":\"clock-restored\""), "{events}");
    assert!(!rep["validity"]["flags"].to_string().contains("CLOCK_NOT_PINNED"), "{}", rep["validity"]["flags"]);
    // the path's fixed time of day (12:00) set straight and held to the end of every shot
    let tod = &rep["run"]["time_of_day"];
    assert_eq!((tod["requested"].as_str(), tod["set"].as_bool(), tod["observed_at_pin"].as_str()), (Some("12:00"), Some(true), Some("12:0:0")), "{tod}");
    for s in rep["shots"].as_array().unwrap() {
        assert_eq!(s["time_of_day"]["observed_at_end"], "12:0:0", "{}", s["id"]);
    }
    assert!(!rep["validity"]["flags"].to_string().contains("TIME_OF_DAY_NOT_SET"), "{}", rep["validity"]["flags"]);
    assert!(clocks.iter().all(|c| c.1 == "12:0:0"), "{:?}", &clocks[..3]);
    // the path player: both moves played (keyframes from the map), the readback follows the plan
    let moves: Vec<&str> = path_shots.iter().filter(|s| s["camera"] == "moving").map(|s| s["id"].as_str().unwrap()).collect();
    assert!((3..=4).contains(&moves.len()), "{moves:?}");
    for m in &moves {
        assert!(events.contains(&format!("\"event\":\"camera-path\",\"segment\":\"{m}\",\"played\":true")), "{m}: {events}");
    }
    assert!(!rep["validity"]["flags"].to_string().contains("CAMERA_PATH_UNAVAILABLE"), "{}", rep["validity"]["flags"]);
    let head: Vec<&str> = hold.lines().next().unwrap().split(',').collect();
    assert_eq!(head.join(","), bench_win::camera::PATH_HOLD_HEADER);
    let col = |l: &str, c: &str| l.split(',').nth(head.iter().position(|h| *h == c).unwrap()).unwrap_or("").to_string();
    let moving: Vec<&str> = hold.lines().skip(1).filter(|l| col(l, "segment") == moves[0]).collect();
    assert!(moving.len() >= 5, "{hold}");
    let xs: Vec<f64> = moving.iter().map(|l| col(l, "x").parse().unwrap()).collect();
    assert!(xs.first() != xs.last(), "the camera moved: {xs:?}");
    assert!(moving.iter().all(|l| col(l, "identical") == "1" && col(l, "plan_dev").parse::<f64>().unwrap() < 0.05), "{hold}");
    // the opt-in scouting survey after the fixed timeline: 2 holds + 4 moves, scout.json
    let scout: Value = serde_json::from_str(&std::fs::read_to_string(report_path.parent().unwrap().join("scout.json")).unwrap()).unwrap();
    let cands = scout["candidates"].as_array().unwrap();
    assert_eq!(cands.len(), 6, "{scout}");
    assert_eq!(cands[0]["id"], "scout-d15-az000-back");
    assert!(cands[0]["derive"]["look_at_offset_m"].is_array() && cands[0]["frame"]["position"].is_array(), "{scout}");
    let markers = std::fs::read_to_string(report_path.parent().unwrap().join("markers.jsonl")).unwrap();
    assert_eq!(markers.lines().filter(|l| l.contains("\"event\":\"segment-start\"") && l.contains("\"role\":\"scout\"")).count(), 6, "{markers}");
    assert!(hold.lines().any(|l| col(l, "segment") == "scout-move-outdoor-orbit-b"), "the player ran through the survey");
    // the user's own PresentMon and nvidia-smi (stand-ins here): displayed frames and GPU telemetry
    let flags = rep["validity"]["flags"].to_string();
    assert!(!flags.contains("FG_DISPLAYED_NOT_MEASURED") && !flags.contains("GPU_TELEMETRY_NOT_MEASURED"), "{flags}");
    let fg = &rep["run_summary"]["framegen"];
    let (rendered, displayed) = (fg["rendered_frames"].as_u64().unwrap(), fg["displayed_frames"].as_u64().unwrap());
    assert!(displayed > rendered + rendered / 2, "{fg}");
    assert_eq!(rep["run_summary"]["gpu"]["source"], "nvidia-smi", "{}", rep["run_summary"]["gpu"]);
    assert_eq!(rep["run_summary"]["gpu"]["memory_used_mib"]["median"].as_f64(), Some(6000.0), "{}", rep["run_summary"]["gpu"]);
    let pm = rep["collectors"].as_array().unwrap().iter().find(|c| c["name"] == "presentmon").unwrap().clone();
    assert_eq!(pm["status"], "measured", "{pm}");
    let progress = sink.progress.lock().unwrap();
    assert!(progress.iter().any(|p| p.phase == RunPhase::Measuring && p.progress.is_some()));
    assert!(progress.iter().any(|p| p.private_commit_gib.is_some()));
    drop(progress);

    // --no-overlay (the CLI's flag is RunRequest.overlay = false): the cache is warm now, one run
    req.overlay = false;
    req.video = false;
    let (tx2, rx2) = mpsc::channel();
    let sink2 = Arc::new(Collect { progress: Mutex::new(vec![]), done: Mutex::new(Some(tx2)) });
    svc.start_run(req, sink2).unwrap();
    let r2 = rx2.recv_timeout(Duration::from_secs(240)).expect("second run finished");
    assert_eq!(r2.status, RunStatus::Completed, "{r2:?}");
    let dir2 = PathBuf::from(r2.run_folder.clone().unwrap());
    let rj2: Value = serde_json::from_str(&std::fs::read_to_string(dir2.join("run.json")).unwrap()).unwrap();
    assert_eq!(rj2["overlay"]["enabled"], false, "{}", rj2["overlay"]);
    assert_eq!(rj2["overlay_status"]["status"], "off", "{}", rj2["overlay_status"]);
    let ev2 = std::fs::read_to_string(dir2.join("events.jsonl")).unwrap();
    assert!(!ev2.contains("\"event\":\"overlay\""), "no overlay events with --no-overlay");
    assert_eq!(rj2["video"]["status"], "off", "{}", rj2["video"]);
    let rep2: Value = serde_json::from_str(&std::fs::read_to_string(dir2.join("report.json")).unwrap()).unwrap();
    assert!(rep2["validity"]["flags"].to_string().contains("turned off"), "{}", rep2["validity"]["flags"]);
    println!("report: {}\nshots valid {}/{}; flags {:?}", report_path.display(), rep["run_summary"]["shots_valid"], rep["run_summary"]["shots_total"], r.flags);

    // presets: the base preset run is recorded as base, with its settings hash
    let base = &rep["run"]["preset"];
    assert_eq!((base["kind"].as_str(), base["name"].as_str()), (Some("base"), Some("series-x-default")), "{base}");
    assert!(base.get("based_on").is_none(), "{base}");
    // a base preset is locked: per-setting changes are refused, before anything starts
    let mut locked = req2.clone();
    locked.overrides.insert("framegen".into(), "2x".into());
    let e = svc.start_run(locked, sink.clone()).unwrap_err();
    assert_eq!(e.code, "preset-locked", "{e:?}");
    assert!(e.message.contains("custom preset"), "{}", e.message);
    // a custom preset made from it, changed, then run
    let made = svc.create_custom_preset("fg-borderless", "series-x-default").unwrap();
    assert_eq!((made.kind.as_str(), made.locked), ("custom", false));
    assert_eq!(svc.create_custom_preset("SERIES-X-DEFAULT", "series-x-default").unwrap_err().code, "bad-preset-name");
    let mut ch = Overrides::new();
    ch.insert("window_mode".into(), "borderless".into());
    let edited = svc.edit_custom_preset("fg-borderless", &ch).unwrap();
    assert_eq!(edited.version, "2");
    assert_eq!(svc.edit_custom_preset("series-x-default", &ch).unwrap_err().code, "preset-locked");
    let (tx, rx) = mpsc::channel();
    let sink = Arc::new(Collect { progress: Mutex::new(vec![]), done: Mutex::new(Some(tx)) });
    let mut creq = req2.clone();
    creq.preset_id = "fg-borderless".into();
    creq.warmup = WarmupMode::Proceed;
    svc.start_run(creq, sink).unwrap();
    let r2 = rx.recv_timeout(Duration::from_secs(240)).expect("custom run finished");
    let rep2: Value = serde_json::from_str(&std::fs::read_to_string(r2.report_path.clone().unwrap()).unwrap()).unwrap();
    assert_eq!(bench_core::report::validate(&rep2), Vec::<String>::new());
    let p = &rep2["run"]["preset"];
    assert_eq!((p["kind"].as_str(), p["name"].as_str(), p["version"].as_str()), (Some("custom"), Some("fg-borderless"), Some("2")), "{p}");
    assert_eq!(p["based_on"]["name"], "series-x-default");
    assert_eq!(p["based_on"]["settings_hash"], base["settings_hash"], "made from the base preset as it was");
    assert_ne!(p["settings_hash"], base["settings_hash"], "the custom preset changed a setting");
    let c = bench_core::summarize::compare(&rep, &rep2);
    assert!(c.contains("different preset settings: A base series-x-default") && c.contains("B custom fg-borderless 2"), "{c}");
    println!("custom preset report: {}", r2.report_path.unwrap());

    // a definitions-folder preset may not shadow a base preset
    let shadow = d.join("defs").join("presets");
    std::fs::create_dir_all(&shadow).unwrap();
    std::fs::write(shadow.join("Series-X-Default.toml"), std::fs::read(format!("{REPO}/presets/series-x-default.toml")).unwrap()).unwrap();
    // the base preset stays the built-in one; the shadowing file is rejected and never used
    let eff = svc.effective_settings("series-x-default", &Overrides::new(), None).unwrap();
    assert_eq!(eff.settings_hash, base["settings_hash"].as_str().unwrap());
    assert!(!svc.list_presets().unwrap().iter().any(|p| p.id == "Series-X-Default"));
    let (ok, text) = svc.check_definitions().unwrap();
    assert!(!ok && text.contains("Series-X-Default") && text.contains("base presets are locked"), "{text}");
    let e = svc.effective_settings("Series-X-Default", &Overrides::new(), None).unwrap_err();
    assert_eq!(e.code, "unknown-preset", "{e:?}");
}

// SPDX-License-Identifier: GPL-3.0-or-later
//! The title gate end to end against bench-win's test-only `fake_game` (hidden window, never the
//! real game or a real layer, no desktop input): a late title gets one press after it is detected,
//! an ignored press is retried, and no title ends the run cleanly (TITLE_NOT_REACHED, the game
//! closed on request). The late-title run's world also interleaves low-draw frames (run 2: 10-15 %
//! of world frames under 1000 draws), which must not keep the world from being detected.

mod common;
use common::*;
use gtavi_bench_app::dto::*;
use gtavi_bench_app::real::{RealService, TestOptions};
use gtavi_bench_app::service::Service;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

struct Case {
    run: RunResult,
    dir: PathBuf,
    events: Vec<Value>,
    run_json: Value,
}

fn run_case(d: &Path, mode: &str) -> Case {
    let layer = fake_victory(d);
    let game = d.join("game");
    write(&game.join("game_scarlett_master.exe"), b"MZ fake game: never run");
    write(&game.join("fake-game.txt"), mode);
    write(&d.join("saves/fake-save/save.bin"), b"save");
    let defs = definitions(d, 0.03);
    let path: Value = serde_json::from_str(&std::fs::read_to_string(defs.join("paths/fake-standard.json")).unwrap()).unwrap();
    let poses: Vec<String> = path["poses"].as_object().unwrap().keys().cloned().collect();
    let cmap = camera_map(d, &poses);
    let home = d.join("home");
    let fwd = |p: &Path| p.to_string_lossy().replace('\\', "/");
    write(&home.join("config.toml"), format!(
        "[cache]\nroot = \"{}\"\n\n[saves]\nroot = \"{}\"\n\n[camera]\nmap = \"{}\"\n\n[collectors]\nnvidia_smi_path = \"\"\npresentmon_path = \"\"\n",
        fwd(&d.join("cache")), fwd(&d.join("saves")), fwd(&cmap)));
    let svc = RealService::with(home, TestOptions {
        legacy_layout: true,
        spawn_prefix: Some(vec![fake_game_exe().to_string_lossy().into_owned()]),
        allow_hidden_window: true,
        definitions: Some(defs),
        scenario: Some("fake-standard".into()),
        skip_system: true,
        pretest_seconds: Some(1.0),
        cold_run_without_warmup: true,
        ..Default::default()
    });
    let req = RunRequest { layer_path: layer.to_string_lossy().into_owned(), game_path: game.to_string_lossy().into_owned(),
        preset_id: "series-x-default".into(), overrides: Overrides::new(), output_dir: d.join("out").to_string_lossy().into_owned(),
        overlay: false, video: true, warmup: WarmupMode::Proceed, advanced: AdvancedSettings::default() };
    let (tx, rx) = mpsc::channel();
    let sink = Arc::new(Collect { progress: Mutex::new(vec![]), done: Mutex::new(Some(tx)) });
    svc.start_run(req, sink).unwrap();
    let run = rx.recv_timeout(Duration::from_secs(180)).expect("run finished");
    let dir = PathBuf::from(run.run_folder.clone().expect("run folder"));
    let events = std::fs::read_to_string(dir.join("events.jsonl")).unwrap().lines().filter_map(|l| serde_json::from_str(l).ok()).collect();
    let run_json = serde_json::from_str(&std::fs::read_to_string(dir.join("run.json")).unwrap()).unwrap();
    Case { run, dir, events, run_json }
}

fn events<'a>(c: &'a Case, name: &str) -> Vec<&'a Value> {
    c.events.iter().filter(|e| e["event"] == name).collect()
}

#[test]
fn the_title_gate_against_the_fake_game() {
    // 1. the title draws 2.5 s after the first frame (boot screen: 1 draw); the world interleaves
    //    a 95-draw frame every 7th frame
    let tmp = tempfile::tempdir().unwrap();
    let c = run_case(tmp.path(), "title_after_s = 2.5\nworld_low_every = 7\n");
    assert_eq!(c.run.status, RunStatus::Completed, "{:?}", c.run);
    let keys = events(&c, "key");
    assert_eq!(keys.len(), 1, "one press: {keys:?}");
    let det = events(&c, "title_detected");
    assert_eq!(det.len(), 1, "{:?}", c.events);
    let det_s = det[0]["after_first_frame_s"].as_f64().unwrap();
    assert!(det_s >= 2.5, "the title was detected after it drew: {det_s}");
    let press_s = keys[0]["after_first_frame_s"].as_f64().unwrap();
    assert!(press_s >= det_s && keys[0]["after_title_detected_s"].as_f64().unwrap() >= 0.0, "{}", keys[0]);
    let tg = &c.run_json["navigation"]["title"];
    assert_eq!((tg["presses"].as_u64(), tg["passed_by"].as_str()), (Some(1), Some("tool press")), "{tg}");
    let rep: Value = serde_json::from_str(&std::fs::read_to_string(c.dir.join("report.json")).unwrap()).unwrap();
    assert_eq!(bench_core::report::validate(&rep), Vec::<String>::new());
    assert_eq!(rep["run"]["title_gate"]["presses"], 1, "{}", rep["run"]["title_gate"]);
    let flags = rep["validity"]["flags"].to_string();
    assert!(!flags.contains("TITLE_PRESS_RETRIED") && !flags.contains("TITLE_GATE_MANUAL"), "{flags}");
    // the world was found despite the low frames, and the report says which source fired ready
    let rd = &rep["run"]["readiness"];
    assert_eq!(rd["method"], "automatic", "{rd}");
    assert!(["frame log", "stats line"].contains(&rd["source"].as_str().unwrap_or("")), "{rd}");

    // 2. the title ignores the first press: a second press 2 s later reaches the world
    let tmp = tempfile::tempdir().unwrap();
    let c = run_case(tmp.path(), "ignore_presses = 1\n");
    assert_eq!(c.run.status, RunStatus::Completed, "{:?}", c.run);
    let keys = events(&c, "key");
    assert_eq!(keys.len(), 2, "{keys:?}");
    let gap = keys[1]["after_first_frame_s"].as_f64().unwrap() - keys[0]["after_first_frame_s"].as_f64().unwrap();
    assert!(gap >= 2.0, "the retry waits title_retry_s: {gap}");
    assert_eq!(c.run_json["navigation"]["title"]["presses"], 2);
    assert!(c.run.flags.contains(&"TITLE_PRESS_RETRIED".to_string()), "{:?}", c.run.flags);
    assert!(!c.run.flags.contains(&"TITLE_GATE_MANUAL".to_string()), "{:?}", c.run.flags);

    // 3. no title at all: TITLE_NOT_REACHED after title_timeout_s, no press, the game closed on request
    let tmp = tempfile::tempdir().unwrap();
    let c = run_case(tmp.path(), "title_after_s = 1000\n");
    assert_eq!(c.run.status, RunStatus::Failed, "{:?}", c.run);
    assert!(c.run.flags.contains(&"TITLE_NOT_REACHED".to_string()), "{:?}", c.run.flags);
    assert!(c.run_json["failure"].as_str().unwrap_or("").starts_with("TITLE_NOT_REACHED"), "{}", c.run_json["failure"]);
    assert!(events(&c, "key").is_empty());
    let kill = events(&c, "kill");
    assert_eq!(kill.len(), 1);
    assert_eq!(kill[0]["graceful"], true, "{}", kill[0]);
}

/// Defect 30 (Run 12, longroad): behind its loading screen the layer drew thousands a frame while it
/// made pipelines in bursts, with a 0 count between bursts, in longroad's stats-line wording. Ready
/// must wait for the counts to stay at 0 (ready_compile_quiet_s), so it comes after the loading
/// screen; each measured shot starts with a check (`shot-check`) that passes in the world.
#[test]
fn a_loading_screen_drawing_like_the_world_is_not_ready() {
    let tmp = tempfile::tempdir().unwrap();
    let loading_s = 6.0;
    let c = run_case(tmp.path(), &format!("loading_s = {loading_s}\nstats_wording = host-pipeline\n"));
    assert_eq!(c.run.status, RunStatus::Completed, "{:?}", c.run);
    let key_t = events(&c, "key")[0]["t"].as_f64().expect("the press time");
    let ready = events(&c, "ready");
    assert_eq!(ready.len(), 1, "{ready:?}");
    let ready_t = ready[0]["t"].as_f64().unwrap();
    // the world starts 0.5 s + loading_s after the press
    assert!(ready_t - key_t >= 0.5 + loading_s, "ready {:.1} s after the press: still on the loading screen: {}", ready_t - key_t, ready[0]);
    assert_eq!(ready[0]["checks"]["no_compiles"], "applied (quiet window)", "{}", ready[0]);
    // 3.5 s holds at least three of the fake's 1 s stats lines, so always a burst while loading
    assert_eq!(ready[0]["criteria"]["compile_quiet_s"], 3.5, "{}", ready[0]);
    let checks = events(&c, "shot-check");
    let standard: Value = serde_json::from_str(&std::fs::read_to_string(format!("{REPO}/paths/standard.json")).unwrap()).unwrap();
    let measured = standard["segments"].as_array().unwrap().iter().filter(|s| s["measured"] == true).count();
    assert_eq!(checks.len(), measured, "one check per measured shot");
    assert!(checks.iter().all(|e| e["ok"] == true && e["stats"]["draws"] == 3000.0), "{checks:?}");
    let rep: Value = serde_json::from_str(&std::fs::read_to_string(c.dir.join("report.json")).unwrap()).unwrap();
    assert_eq!(bench_core::report::validate(&rep), Vec::<String>::new());
    assert!(!rep["validity"]["flags"].to_string().contains("SHOT_NOT_READY"), "{}", rep["validity"]["flags"]);
}

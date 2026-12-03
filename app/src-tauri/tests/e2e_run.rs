// SPDX-License-Identifier: GPL-3.0-or-later
//! End to end through the real Service: `start_run` against bench-win's test-only `fake_game` (a
//! stand-in for "layer + game": hidden window, play log with stats lines, per-frame CSV, key file,
//! camera block, pipeline cache on close). Never the real game, never a real compat layer, never a
//! visible window, no desktop input. The standard path is scaled to 5 % of its length.

use gtavi_bench_app::dto::*;
use gtavi_bench_app::real::{RealService, TestOptions};
use gtavi_bench_app::service::{RunSink, Service};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

const REPO: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");
const VICTORY_STRINGS: &[&str] = &["VICTORY_KEYS_FILE", "VICTORY_MENU_FILE", "VICTORY_HOME", "VICTORY_DATA_DIR", "VICTORY_CACHE_DIR",
    "victory-settings.txt", "Log: ", "VICTORY_BENCH_CSV", "VICTORY_LIVE_FILE", "draws/frame"];
const PREFERRED: u64 = 0x1_4000_0000;

fn fake_game_exe() -> PathBuf {
    // the test binary lives under target/<profile>/...; fake_game.exe is in target/<profile>/
    let exe = std::env::current_exe().unwrap();
    let p = exe.ancestors().map(|a| a.join("fake_game.exe")).find(|p| p.is_file());
    p.unwrap_or_else(|| panic!("build bench-win's fake_game first (cargo build -p bench-win --bin fake_game; not found above {})", exe.display()))
}

fn write(p: &Path, data: impl AsRef<[u8]>) {
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, data).unwrap();
}

/// A fake reference-layer tree with a built executable (placeholder bytes, never executed).
fn fake_victory(d: &Path) -> PathBuf {
    let l = d.join("layer");
    write(&l.join("crates/victory-gpu/Cargo.toml"), "[package]\nname = \"victory-gpu\"\n");
    write(&l.join("crates/victory-hle/Cargo.toml"), "[package]\nname = \"victory-hle\"\n");
    write(&l.join("README.md"), "Set VICTORY_HOME to ...\n");
    write(&l.join("apps/victory/src/play.rs"), "");
    write(&l.join("crates/victory-gpu/src/host/frame_log.rs"), "");
    write(&l.join("Cargo.toml"), "[workspace.package]\nversion = \"0.9.1\"\n");
    write(&l.join(".git/HEAD"), "ref: refs/heads/master\n");
    write(&l.join(".git/refs/heads/master"), format!("{}\n", "ab".repeat(20)));
    let mut exe = b"MZ".to_vec();
    exe.extend(VICTORY_STRINGS.join("\0").as_bytes());
    let p = l.join("target/release/victory.exe");
    write(&p, exe);
    p
}

/// Test definitions: the standard path scaled in time, every pose scouted; the standard scenario
/// with navigation, timeouts and gates set for the fake.
fn definitions(d: &Path, scale: f64) -> PathBuf {
    let root = d.join("defs");
    let mut p: Value = serde_json::from_str(&std::fs::read_to_string(format!("{REPO}/paths/standard.json")).unwrap()).unwrap();
    p["id"] = json!("fake-standard");
    let mut total = 0.0;
    for s in p["segments"].as_array_mut().unwrap() {
        let dur = (s["duration_s"].as_f64().unwrap() * scale * 1e4).round() / 1e4;
        s["duration_s"] = json!(dur);
        total += dur;
        for k in s.get_mut("keyframes").and_then(|k| k.as_array_mut()).into_iter().flatten() {
            k["t_s"] = json!((k["t_s"].as_f64().unwrap() * scale * 1e4).round() / 1e4);
        }
    }
    p["fixed_length_s"] = json!((total * 1e4f64).round() / 1e4);
    p["timing"]["world_entry_to_pin_s"] = json!(0.3);
    let kitchen = p["poses"]["kitchen"].clone();
    for (_, pose) in p["poses"].as_object_mut().unwrap() {
        if pose["position_m"].is_null() {
            let mut k = kitchen.clone();
            k["source"] = json!("test pose");
            *pose = k;
        }
    }
    for s in p["shots"].as_array_mut().unwrap() {
        s["status"] = json!("scouted");
    }
    p["status"] = json!("scouted");
    write(&root.join("paths/fake-standard.json"), serde_json::to_string_pretty(&p).unwrap());
    let sc = std::fs::read_to_string(format!("{REPO}/scenarios/standard.toml")).unwrap()
        .replace("id = \"standard\"", "id = \"fake-standard\"").replace("path = \"standard\"", "path = \"fake-standard\"")
        .replace("save = \"benchmark-save-v1.0\"", "save = \"fake-save\"");
    assert!(sc.contains("save = \"fake-save\""), "the scenario's save line changed");
    let head = sc.split("[navigation]").next().unwrap();
    let sc = format!("{head}[navigation]
boot_press = [\"a\"]
boot_press_after_s = 0.3
world_draws_min = 1000
world_stable_s = 1.0
ready_quiet_s = 0.5
no_detection_wait_s = 1.0

[timeouts]
window_s = 30
world_entry_s = 30
ready_s = 30
close_graceful_s = 15

[gates]
min_available_physical_gib = 0.0
min_commit_headroom_gib = 0.0
disk_quiet_s = 0.0
no_other_layer_process = false
");
    write(&root.join("scenarios/fake-standard.toml"), sc);
    root
}

fn pose_hex(x: f32) -> String {
    let rows = [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [x, 2.0, 3.0, 0.0f32]];
    rows.iter().flatten().flat_map(|v| v.to_le_bytes()).map(|b| format!("{b:02x}")).collect()
}

fn camera_map(d: &Path, poses: &[String]) -> PathBuf {
    let va = |off: u64| format!("{:#x}", PREFERRED + off);
    let m = json!({"schema": "gtavi-bench/camera-map/1", "game_build": "test", "preferred_base": format!("{PREFERRED:#x}"),
        "frame": {"va": va(0x40), "size": 64},
        "sites": [{"name": "main", "va": va(0x10), "original": "e881d84504", "patch": "0f1f440000"},
                  {"name": "alt", "va": va(0x20), "original": "e8dd0f3305", "patch": "0f1f440000"}],
        "clock": {"paused_flag_va": va(0x90), "hms_va": va(0xA0)},
        "poses": poses.iter().enumerate().map(|(i, p)| (p.clone(), json!(pose_hex(100.0 + i as f32)))).collect::<serde_json::Map<_, _>>()});
    let f = d.join("camera-map.json");
    write(&f, serde_json::to_string_pretty(&m).unwrap());
    f
}

struct Collect {
    progress: Mutex<Vec<RunProgress>>,
    done: Mutex<Option<mpsc::Sender<RunResult>>>,
}

impl RunSink for Collect {
    fn progress(&self, p: &RunProgress) {
        self.progress.lock().unwrap().push(p.clone());
    }
    fn finished(&self, r: &RunResult) {
        if let Some(tx) = self.done.lock().unwrap().take() {
            let _ = tx.send(r.clone());
        }
    }
}

#[test]
fn start_run_end_to_end_against_the_fake_game() {
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path();
    let layer = fake_victory(d);
    let game = d.join("game");
    write(&game.join("game_scarlett_master.exe"), b"MZ fake game: never run");
    write(&d.join("saves/fake-save/save.bin"), b"save");
    let defs = definitions(d, 0.05);
    let path: Value = serde_json::from_str(&std::fs::read_to_string(defs.join("paths/fake-standard.json")).unwrap()).unwrap();
    let poses: Vec<String> = path["poses"].as_object().unwrap().keys().cloned().collect();
    let cmap = camera_map(d, &poses);
    let home = d.join("home");
    let fwd = |p: &Path| p.to_string_lossy().replace('\\', "/");
    write(&home.join("config.toml"), format!(
        "[run]\nallow_launch = true\nclose_apps = []\n\n[cache]\nroot = \"{}\"\n\n[saves]\nroot = \"{}\"\n\n[camera]\nmap = \"{}\"\n\n[collectors]\nnvidia_smi_path = \"{tool}\"\npresentmon_path = \"{tool}\"\n",
        fwd(&d.join("cache")), fwd(&d.join("saves")), fwd(&cmap), tool = fwd(&fake_game_exe())));
    let svc = RealService::with(home, TestOptions {
        spawn_prefix: Some(vec![fake_game_exe().to_string_lossy().into_owned()]),
        allow_hidden_window: true,
        definitions: Some(defs),
        scenario: Some("fake-standard".into()),
        skip_system: true,
        pretest_seconds: Some(1.0),
    });

    let det = svc.detect_layer(&layer).unwrap();
    assert_eq!(det.profile_id, "victory", "{det:?}");
    assert_ne!(det.support.level, SupportLevel::Unsupported, "{det:?}");
    let cache = svc.check_shader_cache(&layer, &game, "series-x-default", &Overrides::new()).unwrap();
    assert_eq!(cache.state, CacheState::Cold, "{cache:?}");

    let mut req = RunRequest { layer_path: layer.to_string_lossy().into_owned(), game_path: game.to_string_lossy().into_owned(),
        preset_id: "series-x-default".into(), overrides: Overrides::new(), output_dir: d.join("out").to_string_lossy().into_owned(),
        overlay: true, warmup: WarmupMode::Ask, advanced: AdvancedSettings::default() };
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
    assert_eq!(rep["schema"], "gtavi-bench/report/1.5.0");
    assert_eq!(bench_core::report::validate(&rep), Vec::<String>::new());
    let runs: Vec<String> = std::fs::read_dir(d.join("out")).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    assert_eq!(runs.iter().filter(|n| n.ends_with("-warmup")).count(), 1, "{runs:?}");
    assert_eq!(rep["shader_cache"]["before_run"]["state"], "warm", "{}", rep["shader_cache"]);
    assert_eq!(rep["run_summary"]["shots_total"], 4);
    assert!(rep["run_summary"]["shots_valid"].as_u64().unwrap() >= 2, "{}", rep["run_summary"]);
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
    assert!(!events.contains("tool-fatal") && !bench_win::emergency::is_armed(), "the fatal-error handler is disarmed after the run");
    assert!(events.contains("\"collectors\":{"), "per-collector sampler stats: {events}");
    let keys = events.lines().filter(|l| l.contains("\"event\":\"key\"")).count();
    assert_eq!(keys, 1, "exactly one A press per launch");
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
    println!("report: {}\nshots valid {}/{}; flags {:?}", report_path.display(), rep["run_summary"]["shots_valid"], rep["run_summary"]["shots_total"], r.flags);
    drop(progress);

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

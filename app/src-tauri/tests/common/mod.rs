// SPDX-License-Identifier: GPL-3.0-or-later
//! Shared by the end-to-end tests: a fake reference-layer tree, test definitions (the standard path
//! scaled in time), a camera map for the fake game's block, and a progress sink.
#![allow(dead_code)]

use gtavi_bench_app::dto::*;
use gtavi_bench_app::service::RunSink;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Mutex};

pub const REPO: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");
pub const VICTORY_STRINGS: &[&str] = &["VICTORY_KEYS_FILE", "VICTORY_MENU_FILE", "VICTORY_HOME", "VICTORY_DATA_DIR", "VICTORY_CACHE_DIR",
    "victory-settings.txt", "Log: ", "VICTORY_BENCH_CSV", "VICTORY_LIVE_FILE", "draws/frame"];
pub const PREFERRED: u64 = 0x1_4000_0000;

/// Running on CI (`GITHUB_ACTIONS` or `CI` set, not "false" or "0"): a shared runner with two slow
/// cores and no GPU, where timing bounds get more slack.
pub fn on_ci() -> bool {
    ["GITHUB_ACTIONS", "CI"].iter().any(|v| {
        std::env::var(v).is_ok_and(|x| {
            let x = x.trim();
            !x.is_empty() && !x.eq_ignore_ascii_case("false") && x != "0"
        })
    })
}

pub fn fake_game_exe() -> PathBuf {
    // the test binary lives under target/<profile>/...; fake_game.exe is in target/<profile>/
    let exe = std::env::current_exe().unwrap();
    let p = exe.ancestors().map(|a| a.join("fake_game.exe")).find(|p| p.is_file());
    p.unwrap_or_else(|| panic!("build bench-win's fake_game first (cargo build -p bench-win --bin fake_game; not found above {})", exe.display()))
}

pub fn write(p: &Path, data: impl AsRef<[u8]>) {
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, data).unwrap();
}

/// A fake reference-layer tree with a built executable (placeholder bytes, never executed).
pub fn fake_victory(d: &Path) -> PathBuf {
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
pub fn definitions(d: &Path, scale: f64) -> PathBuf {
    definitions_with(d, scale, "")
}

/// `nav_extra`: more `[navigation]` lines (TOML).
pub fn definitions_with(d: &Path, scale: f64, nav_extra: &str) -> PathBuf {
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
        // the fake game streams no world, so a shot's `requires: ["focus"]` (FOCUS_UNAVAILABLE without the
        // streaming focus) is dropped; the report tests cover the flag
        if let Some(o) = s.as_object_mut() {
            o.remove("requires");
        }
    }
    p["status"] = json!("scouted");
    write(&root.join("paths/fake-standard.json"), serde_json::to_string_pretty(&p).unwrap());
    // the shot sets of the path (the short run), their settle overrides scaled like the path
    let sets = std::fs::read_to_string(format!("{REPO}/paths/standard.shot-sets.toml")).unwrap();
    assert!(sets.contains("\npath = \"standard\""), "the shot sets' path line changed");
    let sets = sets.replace("\npath = \"standard\"", "\npath = \"fake-standard\"");
    let settle = regex::Regex::new(r"(?m)^([a-z0-9-]+) = ([0-9]+\.[0-9]+)(\r?)$").unwrap();
    let sets = settle.replace_all(&sets, |c: &regex::Captures| {
        format!("{} = {:?}{}", &c[1], (c[2].parse::<f64>().unwrap() * scale * 1e4).round() / 1e4, &c[3])
    });
    write(&root.join("paths/fake-standard.shot-sets.toml"), sets.as_bytes());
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
ready_compile_quiet_s = 3.5
ready_max_frame_ms = 1000
ready_settle_s = 1.0
no_detection_wait_s = 1.0
title_settle_s = 0.5
title_draws_window_s = 0.2
title_retry_s = 2.0
title_timeout_s = 8.0
{nav_extra}

[timeouts]
window_s = 30
world_entry_s = 30
ready_s = 30
close_graceful_s = 15

[gates]
no_other_layer_process = false
");
    write(&root.join("scenarios/fake-standard.toml"), sc);
    root
}

pub fn pose_hex(x: f32) -> String {
    let rows = [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [x, 2.0, 3.0, 0.0f32]];
    rows.iter().flatten().flat_map(|v| v.to_le_bytes()).map(|b| format!("{b:02x}")).collect()
}

pub fn camera_map(d: &Path, poses: &[String]) -> PathBuf {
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

pub struct Collect {
    pub progress: Mutex<Vec<RunProgress>>,
    pub done: Mutex<Option<mpsc::Sender<RunResult>>>,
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


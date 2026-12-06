// SPDX-License-Identifier: GPL-3.0-or-later
//! The title-press probe end to end against bench-win's test-only `fake_game` (hidden window, never
//! the real game or a real port, no desktop input): with the developer switch on, the probe holds
//! Enter through the key file on the title screen, finds the fake title's pad byte (0x10 while held)
//! in its memory, sees the title taken on the way down, writes title-press-probe.json, and the run
//! goes on; `probe-draft` turns the record into a draft map entry. Its own test binary: the switch
//! is an environment variable of the process.

mod common;
use common::*;
use gtavi_bench_app::dto::*;
use gtavi_bench_app::real::{RealService, TestOptions};
use gtavi_bench_app::service::Service;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

fn svc(d: &Path, defs: PathBuf, cmap: &Path) -> RealService {
    let home = d.join("home");
    let fwd = |p: &Path| p.to_string_lossy().replace('\\', "/");
    write(&home.join("config.toml"), format!(
        "[cache]\nroot = \"{}\"\n\n[saves]\nroot = \"{}\"\n\n[camera]\nmap = \"{}\"\n\n[collectors]\nnvidia_smi_path = \"\"\npresentmon_path = \"\"\n",
        fwd(&d.join("cache")), fwd(&d.join("saves")), fwd(cmap)));
    RealService::with(home, TestOptions {
        legacy_layout: true,
        spawn_prefix: Some(vec![fake_game_exe().to_string_lossy().into_owned()]),
        allow_hidden_window: true,
        definitions: Some(defs),
        scenario: Some("fake-standard".into()),
        skip_system: true,
        pretest_seconds: Some(1.0),
        cold_run_without_warmup: true,
        ..Default::default()
    })
}

#[test]
fn the_probe_finds_the_fake_titles_pad_and_the_run_goes_on() {
    std::env::set_var(bench_win::pressprobe::PROBE_ENV, "1");
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path();
    let layer = fake_victory(d);
    let game = d.join("game");
    write(&game.join("game_scarlett_master.exe"), b"MZ fake game: never run");
    write(&game.join("fake-game.txt"), "title_after_s = 1.0\n");
    write(&d.join("saves/fake-save/save.bin"), b"save");
    let defs = definitions_with(d, 0.03, "");
    let path: Value = serde_json::from_str(&std::fs::read_to_string(defs.join("paths/fake-standard.json")).unwrap()).unwrap();
    let poses: Vec<String> = path["poses"].as_object().unwrap().keys().cloned().collect();
    let cmap = camera_map(d, &poses);
    let svc = svc(d, defs, &cmap);
    // the plan says the probe is on
    let out_dir = d.join("out").to_string_lossy().into_owned();
    let pv = svc.launch_preview_in(&layer, &game, "series-x-default", Some(out_dir.as_str())).unwrap();
    assert!(pv.lines.iter().any(|l| l.starts_with("title-press probe: ON")), "{:?}", pv.lines);
    let req = RunRequest { short_run: false, layer_path: layer.to_string_lossy().into_owned(), game_path: game.to_string_lossy().into_owned(),
        preset_id: "series-x-default".into(), overrides: Overrides::new(), output_dir: d.join("out").to_string_lossy().into_owned(),
        overlay: false, video: false, evidence_screenshot: false, warmup: WarmupMode::Proceed, advanced: AdvancedSettings::default(), port_env: Overrides::new() };
    let (tx, rx) = mpsc::channel();
    let sink = Arc::new(Collect { progress: Mutex::new(vec![]), done: Mutex::new(Some(tx)) });
    svc.start_run(req, sink.clone()).unwrap();
    let run = rx.recv_timeout(Duration::from_secs(480)).expect("run finished");
    assert_eq!(run.status, RunStatus::Completed, "{run:?}");
    let dir = PathBuf::from(run.run_folder.clone().expect("run folder"));
    let events: Vec<Value> = std::fs::read_to_string(dir.join("events.jsonl")).unwrap().lines().filter_map(|l| serde_json::from_str(l).ok()).collect();
    let ev = |n: &str| events.iter().filter(|e| e["event"] == n).cloned().collect::<Vec<_>>();
    assert!(ev("title-press-probe-failed").is_empty(), "{:?}", ev("title-press-probe-failed"));
    let probe = ev("title-press-probe");
    assert_eq!(probe.len(), 1, "{events:?}");
    // the probe's hold was the press that passed the title
    let keys = ev("key");
    assert_eq!(keys.len(), 1, "{keys:?}");
    assert!(keys[0]["why"].as_str().unwrap().contains("probe"), "{}", keys[0]);
    let rec: Value = serde_json::from_str(&std::fs::read_to_string(dir.join(bench_win::pressprobe::PROBE_FILE)).unwrap()).unwrap();
    let pad = rec["candidates"].as_array().unwrap().iter().find(|c| c["rva"] == "0xd0").unwrap_or_else(|| panic!("the pad byte: {rec:#}"));
    assert_eq!((pad["rest"].as_str(), pad["held"].as_str()), (Some("00"), Some("10")), "{pad}");
    assert_eq!(pad["returned_after_release"], true, "{pad}");
    assert_eq!(rec["title"]["edge"], "down", "{}", rec["title"]);
    assert_eq!(rec["run"]["port"], "victory");
    assert_eq!(rec["probe"]["reads_only"], true);
    // a warning in the report, with its reason; never a verdict
    assert!(run.flags.contains(&"TITLE_PRESS_PROBE".to_string()), "{:?}", run.flags);
    assert!(!run.flags.contains(&"TITLE_PRESS_PROBE_FAILED".to_string()), "{:?}", run.flag_details);
    let rep: Value = serde_json::from_str(&std::fs::read_to_string(dir.join("report.json")).unwrap()).unwrap();
    assert_eq!(bench_core::report::validate(&rep), Vec::<String>::new());
    let f = rep["validity"]["flags"].as_array().unwrap().iter().find(|f| f["code"] == "TITLE_PRESS_PROBE").unwrap().clone();
    assert_eq!(f["severity"], "warn", "{f}");
    // the draft entry, mechanically: `probe-draft <run folder> --candidate <its rank>`
    let rank = pad["rank"].as_u64().unwrap().to_string();
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let code = gtavi_bench_app::cli::run(&svc, ["probe-draft", &dir.to_string_lossy(), "--candidate", &rank], &mut out, &mut err);
    let text = String::from_utf8_lossy(&out).into_owned();
    assert_eq!(code, 0, "{text} {}", String::from_utf8_lossy(&err));
    let json_at = text.find('{').unwrap();
    let draft: Value = serde_json::from_str(&text[json_at..]).unwrap();
    let e = &draft["title_press"];
    assert_eq!(e["field"]["va"], format!("{:#x}", PREFERRED + 0xd0), "{e}");
    assert_eq!((e["value"].as_str(), e["mask"].as_str(), e["size"].as_u64()), (Some("10"), Some("10"), Some(1)));
    assert!(e["measured"].as_str().unwrap().starts_with("measured on victory ("), "{e}");
    std::env::remove_var(bench_win::pressprobe::PROBE_ENV);
}

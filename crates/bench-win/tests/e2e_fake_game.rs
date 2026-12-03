// SPDX-License-Identifier: GPL-3.0-or-later
//! End-to-end tests against the fake game (a hidden-window test binary of this crate). No game or
//! layer is ever started; nothing is shown on the desktop.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use bench_win::camera::{CameraMap, CameraPin, SiteState, FAKE_MARKER_KEY, FAKE_MARKER_XORED, MAP_SCHEMA};
use bench_win::framewatch::{FrameColumns, FrameTail};
use bench_win::winproc::{close_gracefully, launch, windows_of, LaunchSpec};

fn tmp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("bench-win-e2e-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn start(dir: &PathBuf, extra: &[&str]) -> bench_win::winproc::Launched {
    let mut args: Vec<String> = vec![
        "--frame-log".into(),
        dir.join("frames.csv").to_string_lossy().into_owned(),
        "--ready-file".into(),
        dir.join("ready.txt").to_string_lossy().into_owned(),
        "--exit-after".into(),
        "60".into(),
    ];
    args.extend(extra.iter().map(|s| s.to_string()));
    let spec = LaunchSpec {
        exe: PathBuf::from(env!("CARGO_BIN_EXE_fake_game")),
        args,
        cwd: Some(dir.clone()),
        env: [("GTAVI_BENCH_FAKE".to_string(), "1".to_string())].into(),
        stdout_path: Some(dir.join("stdout.txt")),
        ..Default::default()
    };
    let p = launch(&spec).unwrap();
    let t0 = Instant::now();
    while !dir.join("ready.txt").exists() {
        assert!(t0.elapsed() < Duration::from_secs(20), "fake game did not start");
        std::thread::sleep(Duration::from_millis(20));
    }
    p
}

#[test]
fn launch_tail_close() {
    let dir = tmp("close");
    let p = start(&dir, &[]);
    assert!(p.running());
    let wins = windows_of(p.pid);
    let w = wins.iter().find(|w| w.class == "FakeGameWindow").expect("fake window");
    assert!(!w.visible, "the fake game's window must stay hidden");
    // tail the frame log
    let mut ft = FrameTail::new(&dir.join("frames.csv"), FrameColumns::default());
    let t0 = Instant::now();
    let mut rows = Vec::new();
    while rows.len() < 10 && t0.elapsed() < Duration::from_secs(10) {
        rows.extend(ft.poll());
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(rows.len() >= 10, "got {} rows", rows.len());
    assert!(rows.iter().all(|r| r.draws.unwrap() >= 1000.0));
    assert!(ft.alignment().frames_epoch_origin_s.is_some());
    // mute: the fake game plays no audio, so nothing changes, and no error
    let m = bench_win::audio::set_process_mute(p.pid, true);
    assert_eq!(m.sessions, 0);
    // per-process counters on the started PID
    let s = bench_win::collectors::ProcessProbe::open(p.pid).unwrap().sample().unwrap();
    assert!(s.private_bytes > 0);
    // graceful close through WM_CLOSE
    let r = close_gracefully(&p, Duration::from_secs(10));
    assert!(r.graceful, "{r:?}");
    assert_eq!(r.exit_code, Some(0));
    assert!(r.stopped);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn forced_stop_only_our_process() {
    let dir = tmp("kill");
    let p = start(&dir, &[]);
    let pid = p.pid;
    p.kill();
    assert!(p.wait(Duration::from_secs(10)));
    assert!(!bench_win::winproc::alive(pid));
    assert!(bench_win::winproc::alive(std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn camera_pin_by_signature_on_fake_game() {
    let dir = tmp("camera");
    let p = start(&dir, &["--camera"]);
    let marker: Vec<u8> = FAKE_MARKER_XORED.iter().map(|b| b ^ FAKE_MARKER_KEY).collect();
    let sig = marker.iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(" ");
    let map: CameraMap = serde_json::from_value(serde_json::json!({
        "schema": MAP_SCHEMA,
        "frame": {"site_relative": 8, "size": 64},
        "sites": [{"name": "camera-write", "signature": sig, "signature_offset": marker.len(),
                   "original": "0f1141300f114940", "patch": "9090909090909090"}],
        "poses": {}
    }))
    .unwrap();
    let mut pin = CameraPin::resolve(&map, p.pid, None).unwrap();
    assert_eq!(pin.site_states()[0].1, SiteState::Original);
    let pose: Vec<u8> = (0..16).flat_map(|_| 1.5f32.to_le_bytes()).collect();
    let st = pin.pin(Some(&pose)).unwrap();
    assert_eq!(st[0].1, SiteState::Patched);
    std::thread::sleep(Duration::from_millis(200));
    let (raw, dev) = pin.read_back().unwrap();
    assert_eq!(raw, pose, "the pinned frame must hold");
    assert_eq!(dev, 0.0);
    let st = pin.restore().unwrap();
    assert_eq!(st[0].1, SiteState::Original);
    std::thread::sleep(Duration::from_millis(200));
    let (raw, _) = pin.read_back().unwrap();
    assert_ne!(raw, pose, "after restore the fake game moves its camera again");

    // a wrong original refuses the pin and writes nothing
    let mut wrong = map.clone();
    wrong.sites[0].original = "0f1141300f114941".into();
    wrong.sites[0].patch = "9090909090909091".into();
    let mut pin2 = CameraPin::resolve(&wrong, p.pid, None).unwrap();
    assert!(pin2.pin(None).is_err());
    assert_eq!(pin.site_states()[0].1, SiteState::Original);

    let r = close_gracefully(&p, Duration::from_secs(10));
    assert!(r.graceful);
    let _ = std::fs::remove_dir_all(&dir);
}

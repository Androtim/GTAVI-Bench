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

/// The layer-independent locator on a live process: an address map (as the real game's) is placed on
/// the mapping that holds the map's own bytes, with no log line.
#[test]
fn camera_pin_by_address_map_located_in_the_process() {
    let dir = tmp("camera-locate");
    let p = start(&dir, &["--camera"]);
    let marker: Vec<u8> = FAKE_MARKER_XORED.iter().map(|b| b ^ FAKE_MARKER_KEY).collect();
    let sig = marker.iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(" ");
    // where the site is (by signature), then which module holds it: the test's own knowledge only
    let mem = bench_win::camera::ProcessMemory::open(p.pid).unwrap();
    let site = mem.find(&bench_win::camera::Signature::parse(&sig).unwrap(), None, 2)[0] + marker.len() as u64;
    // the fake game keeps its camera code in a private executable region (no image): that region
    // stands in for the title image's mapping
    let region = mem.regions(true).into_iter().find(|r| site >= r.base && site < r.base + r.size).expect("the site is in a region");
    let module = bench_win::camera::Module { name: "fake-image".into(), base: region.base, size: region.size };
    let pref = 0x1_4000_0000u64;
    let map: CameraMap = serde_json::from_value(serde_json::json!({
        "schema": MAP_SCHEMA, "preferred_base": format!("{pref:#x}"),
        "frame": {"site_relative": 8, "size": 64},
        "sites": [{"name": "camera-write", "va": format!("{:#x}", pref + (site - module.base)),
                   "original": "0f1141300f114940", "patch": "9090909090909090"}],
        "poses": {}
    }))
    .unwrap();
    let probes = bench_win::camera::site_probes(&map).unwrap();
    let read = |a: u64, n: usize| mem.read(a, n).ok();
    let cands = vec![(0x1000u64, "elsewhere".to_string()), (module.base, format!("module {}", module.name))];
    let loc = bench_win::camera::pick_image_base(&cands, &probes, &read).unwrap();
    assert_eq!(loc.base, module.base, "{loc:?}");
    let mut pin = CameraPin::resolve(&map, p.pid, Some(loc.base)).unwrap();
    assert_eq!(pin.site_states()[0].1, SiteState::Original);
    let pose: Vec<u8> = (0..16).flat_map(|_| 2.5f32.to_le_bytes()).collect();
    assert_eq!(pin.pin(Some(&pose)).unwrap()[0].1, SiteState::Patched);
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(pin.read_back().unwrap().0, pose);
    assert_eq!(pin.restore().unwrap()[0].1, SiteState::Original);
    // bytes no image holds: refused, nothing written
    let mut wrong = map.clone();
    wrong.sites[0].original = "0f1141300f114941".into();
    assert!(bench_win::camera::pick_image_base(&cands, &bench_win::camera::site_probes(&wrong).unwrap(), &read).is_err());
    assert!(bench_win::camera::locate_title_image(&wrong, p.pid).is_err());
    let r = close_gracefully(&p, Duration::from_secs(10));
    assert!(r.graceful);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A frame looking along heading `yaw` (degrees from +Y, counter-clockwise) at `pos`, with the
/// position's w bytes (the title's sector words) set to a marker the player must never change.
fn test_frame(yaw: f64, pos: [f32; 3]) -> [u8; 64] {
    let (s, c) = yaw.to_radians().sin_cos();
    let rows = [c as f32, s as f32, 0.0, 0.0, -s as f32, c as f32, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, pos[0], pos[1], pos[2]];
    let mut f = [0u8; 64];
    for (i, v) in rows.iter().enumerate() {
        f[i * 4..i * 4 + 4].copy_from_slice(&v.to_le_bytes());
    }
    f[60..64].copy_from_slice(&[0xb7, 0xff, 0x54, 0xff]);
    f
}

#[test]
fn path_player_on_fake_game_smooth_untorn_and_restored() {
    use bench_core::campath::{CameraPlan, Interp, Move, PlanSeg, SegPlan};
    use std::sync::atomic::{AtomicBool, Ordering};
    let dir = tmp("path");
    let log = dir.join("renderer.csv");
    let p = start(&dir, &["--camera", "--camera-log", log.to_str().unwrap()]);
    let marker: Vec<u8> = FAKE_MARKER_XORED.iter().map(|b| b ^ FAKE_MARKER_KEY).collect();
    let sig = marker.iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(" ");
    let map: CameraMap = serde_json::from_value(serde_json::json!({
        "schema": MAP_SCHEMA, "frame": {"site_relative": 8, "size": 64},
        "sites": [{"name": "camera-write", "signature": sig, "signature_offset": marker.len(),
                   "original": "0f1141300f114940", "patch": "9090909090909090"}]
    })).unwrap();
    // a move whose yaw and x are tied: yaw -30 -> +30 while x goes 0 -> 6 (both linear in time), so
    // any read can be checked for consistency: x == (yaw + 30) / 10
    let (a, b) = (test_frame(-30.0, [0.0, 0.0, 2.0]), test_frame(30.0, [6.0, 0.0, 2.0]));
    let mv = Move::new(&[(0.0, a), (3.0, b)], Interp::Linear).unwrap();
    let plan = CameraPlan { segs: vec![
        PlanSeg { id: "settle".into(), start: 0.0, end: 0.5, pose: "a".into(), plan: SegPlan::Hold(Some(a)) },
        PlanSeg { id: "pan".into(), start: 0.5, end: 3.5, pose: "a".into(), plan: SegPlan::Move(mv) },
        PlanSeg { id: "end".into(), start: 3.5, end: 4.0, pose: "b".into(), plan: SegPlan::Hold(Some(b)) },
    ] };
    let mut pin = CameraPin::resolve(&map, p.pid, None).unwrap();
    pin.pin(Some(&a)).unwrap();
    let player = CameraPin::resolve(&map, p.pid, None).unwrap();
    // The player's nominal rate (500 writes a second, gaps under 30 ms) is a property of the
    // machine as much as of the code, so on a shared or loaded PC it is only checked when asked
    // for (GTAVI_BENCH_STRICT_TIMING=1, on a quiet machine). By default the player must still keep
    // a rate within 10x of nominal, and every other property is checked against the write gap the
    // run actually measured, so it holds whatever the load.
    let strict = std::env::var_os("GTAVI_BENCH_STRICT_TIMING").is_some_and(|v| v == "1");
    let clock = || std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs_f64();
    let stop = AtomicBool::new(false);
    let t0 = clock() + 0.2;
    let mut csv: Vec<u8> = vec![];
    let summary = std::thread::scope(|s| {
        s.spawn(|| {
            std::thread::sleep(Duration::from_secs_f64(5.0)); // the plan ends 3.7 s in; slack for a slow start
            stop.store(true, Ordering::SeqCst);
        });
        bench_win::camera::play_path(&player, &plan, t0, &clock, &stop, &mut csv, Default::default())
    });
    // the emergency path: the fatal-error handler's plan puts the sites back
    let undo = pin.undo_plan();
    assert!(undo.apply().unwrap() >= 1);
    assert_eq!(pin.site_states()[0].1, SiteState::Original);
    std::thread::sleep(Duration::from_millis(200));
    assert_ne!(pin.read_back().unwrap().0, b.to_vec(), "after restore the fake game moves its camera again");
    drop(pin);
    let r = close_gracefully(&p, Duration::from_secs(10));
    assert!(r.graceful);

    // the player's summary and camera-hold rows
    assert_eq!(summary["write_errors"], 0, "{summary}");
    let max_gap = summary["max_move_write_gap_ms"].as_f64().unwrap() / 1e3; // s, as measured by the player
    let speed = 6.0 / 3.0; // metres a second along x (the fastest-changing written float)
    eprintln!("strict {strict}, move writes {}, max write gap {:.1} ms", summary["move_writes"], max_gap * 1e3);
    assert!(summary["move_writes"].as_u64().unwrap() > 150, "50 writes a second at the least for 3 s: {summary}");
    assert!(max_gap < 0.25, "{summary}");
    if strict {
        assert!(summary["move_writes"].as_u64().unwrap() > 600, "about 500 writes a second for 3 s: {summary}");
        assert!(max_gap < 0.030, "{summary}");
        assert!(summary["max_plan_dev"].as_f64().unwrap() < 0.05, "{summary}");
    }
    // the frame never lags the plan by more than the motion of the longest write gap (plus a
    // sample's own read time), whatever the load
    assert!(summary["max_plan_dev"].as_f64().unwrap() <= speed * (max_gap + 0.02), "{summary}");
    let csv = String::from_utf8(csv).unwrap();
    let head: Vec<&str> = csv.lines().next().unwrap().split(',').collect();
    assert_eq!(head.join(","), bench_win::camera::PATH_HOLD_HEADER);
    let col = |l: &str, c: &str| l.split(',').nth(head.iter().position(|h| *h == c).unwrap()).unwrap().to_string();
    let rows: Vec<&str> = csv.lines().skip(1).collect();
    let pan: Vec<&&str> = rows.iter().filter(|l| col(l, "segment") == "pan").collect();
    assert!(pan.len() >= if strict { 25 } else { 10 }, "10 Hz samples in the move: {}", pan.len());
    let lag_bound = speed * (max_gap + 0.02);
    assert!(pan.iter().all(|l| col(l, "identical") == "1" && col(l, "plan_dev").parse::<f64>().unwrap() <= lag_bound), "{csv}");
    let xs: Vec<f64> = pan.iter().map(|l| col(l, "x").parse().unwrap()).collect();
    assert!(xs.windows(2).all(|w| w[1] >= w[0]) && xs[0] < 1.0 && *xs.last().unwrap() > 5.0, "{xs:?}");
    // each sample sits on the timeline: x = speed * (time into the move), within the write lag
    for l in &pan {
        let t: f64 = col(l, "t").parse().unwrap();
        let x: f64 = col(l, "x").parse().unwrap();
        assert!((x - speed * (t - t0 - 0.5)).abs() <= lag_bound + speed * 0.02, "x {x} off the timeline at {t}: {l}");
    }
    assert!(rows.iter().filter(|l| col(l, "segment") == "settle" || col(l, "segment") == "end").all(|l| col(l, "identical") == "1" && col(l, "plan_dev") == "0.000000"));

    // the renderer's reads: sector words never touched, axes always unit, no read off the path by
    // more than one write step (a read racing a write mixes two frames 2 ms apart), and smooth
    let text = std::fs::read_to_string(&log).unwrap();
    let reads: Vec<Vec<f64>> = text.lines().filter_map(|l| {
        let c: Vec<&str> = l.split(',').collect();
        (c.len() == 18).then(|| { assert_eq!(c[17], "ff54ffb7", "sector words changed: {l}"); c[..17].iter().map(|x| x.parse().unwrap()).collect() })
    }).collect();
    assert!(reads.len() > if strict { 1000 } else { 100 }, "renderer reads: {}", reads.len());
    // metres of motion per write: the longest gap the player actually had (2 ms at 500 Hz when the
    // machine keeps up) (a read racing a write mixes the two frames around it)
    let step = speed * max_gap.max(0.002);
    let (mut worst, mut torn) = (0f64, 0usize);
    let mut moving_x: Vec<(f64, f64)> = vec![]; // (read time in s, x)
    for r in &reads {
        let (rx, ry, fx, fy, x) = (r[2], r[3], r[6], r[7], r[14]);
        assert!(((rx * rx + ry * ry).sqrt() - 1.0).abs() < 1e-3 && ((fx * fx + fy * fy).sqrt() - 1.0).abs() < 1e-3, "{r:?}");
        let yaw = (-fx).atan2(fy).to_degrees();
        let err = (x - (yaw + 30.0) / 10.0).abs();
        if err > 1e-4 {
            torn += 1;
        }
        worst = worst.max(err);
        if x > 0.0 && x < 6.0 {
            moving_x.push((r[0] / 1e6, x));
        }
    }
    eprintln!("renderer reads {}, off-path {torn}, worst {worst:.5} m (one write step {step} m)", reads.len());
    assert!(worst <= 2.0 * step + 1e-4, "a read off the path by {worst} m");
    assert!(moving_x.windows(2).all(|w| w[1].1 >= w[0].1 - 1e-6), "the renderer saw the camera go back");
    // between two reads the camera may move by the time between them, plus a write step at each end
    let worst_excess = moving_x.windows(2).map(|w| (w[1].1 - w[0].1) - speed * (w[1].0 - w[0].0) - 2.0 * step).fold(f64::MIN, f64::max);
    assert!(worst_excess <= 1e-3, "a jump of {worst_excess} m beyond the elapsed time between reads");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 1.0.12: a port starts below normal (its preload can't starve the PC) and goes back to normal
/// for the measured pass.
#[test]
fn below_normal_start_then_normal() {
    use bench_win::winproc::{launch_at, Priority};
    let dir = tmp("priority");
    let spec = LaunchSpec {
        exe: PathBuf::from(env!("CARGO_BIN_EXE_fake_game")),
        args: vec!["--ready-file".into(), dir.join("ready.txt").to_string_lossy().into_owned(), "--exit-after".into(), "20".into()],
        cwd: Some(dir.clone()),
        env: [("GTAVI_BENCH_FAKE".to_string(), "1".to_string())].into(),
        ..Default::default()
    };
    let p = launch_at(&spec, Priority::BelowNormal).unwrap();
    assert_eq!(p.priority(), Some(Priority::BelowNormal));
    assert_eq!(p.cpu_rate(), None, "no processor limit unless asked");
    assert!(p.set_priority(Priority::Normal));
    assert_eq!(p.priority(), Some(Priority::Normal));
    p.kill();
    let _ = std::fs::remove_dir_all(&dir);
}

/// 1.0.13: the port's Job gets the processor hard cap before its first instruction (its children
/// with it) and loses it when the game window opens: nothing of it is left for the measured pass.
#[test]
fn processor_limit_set_at_launch_then_lifted() {
    use bench_win::winproc::{launch_capped, Priority};
    let dir = tmp("cpurate");
    let spec = LaunchSpec {
        exe: PathBuf::from(env!("CARGO_BIN_EXE_fake_game")),
        args: vec!["--ready-file".into(), dir.join("ready.txt").to_string_lossy().into_owned(), "--exit-after".into(), "20".into()],
        cwd: Some(dir.clone()),
        env: [("GTAVI_BENCH_FAKE".to_string(), "1".to_string())].into(),
        ..Default::default()
    };
    let (p, err) = launch_capped(&spec, Priority::BelowNormal, Some(5000)).unwrap();
    // a Windows that refuses (nested Job): a warning for the run, never a refusal; the process runs
    match err {
        None => assert_eq!(p.cpu_rate(), Some(5000)),
        Some(e) => eprintln!("the processor limit was refused here: {e}"),
    }
    assert!(p.running());
    assert_eq!(p.priority(), Some(Priority::BelowNormal));
    // the window opened: lifted, then the measured pass at normal priority
    p.set_cpu_rate(None).unwrap();
    assert_eq!(p.cpu_rate(), None);
    assert!(p.set_priority(Priority::Normal));
    assert_eq!(p.priority(), Some(Priority::Normal));
    assert!(p.running());
    p.kill();
    let _ = std::fs::remove_dir_all(&dir);
}

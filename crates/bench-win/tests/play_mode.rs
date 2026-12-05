// SPDX-License-Identifier: GPL-3.0-or-later
//! The fake game's play mode (the Rust port of tests/fakegame.py), started the way the harness
//! starts the VIctory layer. No game or layer is ever started; nothing is shown on the desktop.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use bench_win::keyfile::KeyFile;
use bench_win::winproc::{close_gracefully, launch, windows_of, LaunchSpec};

/// The draws of a stats line, by the same pattern as bench-core `framelogs::parse_stats_line`
/// (bench-win does not depend on bench-core).
fn stats_draws(line: &str) -> Option<f64> {
    let re = regex::Regex::new(r"(?:^|[\s:])([\d.]+) fps, ([\d.]+) ms/frame.*?([\d.]+) draws/frame").unwrap();
    let made = regex::Regex::new(r"dropped ([\d.]+) draws or dispatches \((\d+) being made\)").unwrap();
    let m = re.captures(line)?;
    assert!(made.is_match(line), "{line}");
    m[3].parse().ok()
}

#[test]
fn play_mode_menu_world_close_cache() {
    let dir = std::env::temp_dir().join(format!("bench-win-play-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let (home, cache) = (dir.join("home"), dir.join("cache"));
    std::fs::create_dir_all(&home).unwrap();
    let keys = dir.join("keys.txt");
    std::fs::write(&keys, "").unwrap();
    let csv = dir.join("frames.csv");
    let spec = LaunchSpec {
        exe: PathBuf::from(env!("CARGO_BIN_EXE_fake_game")),
        args: vec![
            "play".into(), "x.exe".into(),
            "--set".into(), format!("VICTORY_KEYS_FILE={}", keys.display()),
            "--set".into(), format!("VICTORY_BENCH_CSV={}", csv.display()),
        ],
        cwd: Some(dir.clone()),
        env: [
            ("VICTORY_CACHE_DIR".to_string(), cache.to_string_lossy().into_owned()),
            ("VICTORY_HOME".to_string(), home.to_string_lossy().into_owned()),
            ("FAKEGAME_MAX_S".to_string(), "60".to_string()),
        ]
        .into(),
        stdout_path: Some(dir.join("stdout.txt")),
        ..Default::default()
    };
    let p = launch(&spec).unwrap();
    let t0 = Instant::now();
    let log = loop {
        let out = std::fs::read_to_string(dir.join("stdout.txt")).unwrap_or_default();
        if let Some(l) = out.lines().next().and_then(|l| l.strip_prefix("Log: ")) {
            break PathBuf::from(l.trim());
        }
        assert!(t0.elapsed() < Duration::from_secs(20), "no Log: line");
        std::thread::sleep(Duration::from_millis(20));
    };
    assert!(log.starts_with(home.join("logs")));
    let stats = |min: f64| -> Option<f64> {
        let t = std::fs::read_to_string(&log).unwrap_or_default();
        t.lines().filter_map(stats_draws).find(|d| *d >= min)
    };
    // menu first
    let t0 = Instant::now();
    while stats(0.0).is_none() {
        assert!(t0.elapsed() < Duration::from_secs(5), "no stats line");
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(stats(0.0), Some(11.0), "the title's level (frames cycle 11/22/0)");
    assert!(windows_of(p.pid).iter().all(|w| !w.visible), "the fake's window must stay hidden");
    // A press, then the world within ~5 s
    KeyFile::new(&keys).unwrap().press_a().unwrap();
    let t0 = Instant::now();
    let world = loop {
        if let Some(d) = stats(1000.0) {
            break d;
        }
        assert!(t0.elapsed() < Duration::from_secs(5), "no world stats line");
        std::thread::sleep(Duration::from_millis(50));
    };
    let world_s = t0.elapsed().as_secs_f64();
    assert_eq!(world, 3000.0);
    let r = close_gracefully(&p, Duration::from_secs(10));
    assert!(r.graceful, "{r:?}");
    assert_eq!(r.exit_code, Some(0));
    let known = cache.join("pipelines").join("known-pipelines.bin");
    let host = cache.join("pipelines").join("host-pipelines.bin");
    assert_eq!(std::fs::metadata(&known).unwrap().len(), 4096);
    assert_eq!(std::fs::metadata(&host).unwrap().len(), (1 << 20) + 4096);
    let text = std::fs::read_to_string(&log).unwrap();
    // the switch line lists every `--set` the port took, the key file and the per-frame log too
    // (as the real `play` does: Arbor-mix renamed-exe detection reads it)
    let switches = text.lines().find(|l| l.starts_with("# console=series-x build=release switches: ")).unwrap_or_else(|| panic!("{text}"));
    for sw in ["VICTORY_FRAME_INTERVAL_US=16667", "VICTORY_KEYS_FILE=", "VICTORY_BENCH_CSV="] {
        assert!(switches.contains(sw), "{sw}: {switches}");
    }
    assert!(text.contains("presenting to a window width=2560 height=1440"));
    assert!(text.contains("image mapped base=0x"));
    let rows = std::fs::read_to_string(&csv).unwrap();
    assert!(rows.starts_with("frame,elapsed_ms,frame_ms,draws\n"));
    let n = rows.lines().count() - 1;
    let last_ms: f64 = rows.lines().last().unwrap().split(',').nth(1).unwrap().parse().unwrap();
    eprintln!("world stats after {world_s:.2} s; {n} CSV rows over {:.1} s ({:.1}/s); close {:?} s", last_ms / 1000.0, n as f64 / (last_ms / 1000.0), r.graceful_s);
    let _ = std::fs::remove_dir_all(&dir);
}

/// The clock pin on the fake game's clock (flag at +0x90, h/m/s at +0xA0 of its camera block):
/// paused while pinned, put back by `restore` and, on any other exit path, by `Drop`.
#[test]
fn clock_pin_pauses_and_every_exit_restores() {
    use bench_win::camera::{CameraMap, CameraPin};
    const PREFERRED: u64 = 0x1_4000_0000;
    let dir = std::env::temp_dir().join(format!("bench-win-clock-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let home = dir.join("home");
    std::fs::create_dir_all(&home).unwrap();
    let spec = LaunchSpec {
        exe: PathBuf::from(env!("CARGO_BIN_EXE_fake_game")),
        args: vec!["run".into(), "x.exe".into()],
        cwd: Some(dir.clone()),
        env: [("VICTORY_HOME".to_string(), home.to_string_lossy().into_owned()), ("FAKEGAME_MAX_S".to_string(), "60".to_string())].into(),
        stdout_path: Some(dir.join("stdout.txt")),
        ..Default::default()
    };
    let p = launch(&spec).unwrap();
    let t0 = Instant::now();
    let base = loop {
        let out = std::fs::read_to_string(dir.join("stdout.txt")).unwrap_or_default();
        let log = out.lines().next().and_then(|l| l.strip_prefix("Log: ")).map(|l| PathBuf::from(l.trim()));
        let text = log.and_then(|l| std::fs::read_to_string(l).ok()).unwrap_or_default();
        if let Some(c) = regex::Regex::new(r"image mapped base=0x([0-9a-f]+)").unwrap().captures(&text) {
            break u64::from_str_radix(&c[1], 16).unwrap();
        }
        assert!(t0.elapsed() < Duration::from_secs(20), "no base line");
        std::thread::sleep(Duration::from_millis(20));
    };
    let va = |off: u64| format!("{:#x}", PREFERRED + off);
    let map: CameraMap = serde_json::from_value(serde_json::json!({"schema": "gtavi-bench/camera-map/1", "game_build": "test",
        "preferred_base": va(0), "frame": {"va": va(0x40), "size": 64},
        "sites": [{"name": "main", "va": va(0x10), "original": "e881d84504", "patch": "0f1f440000"}],
        "clock": {"paused_flag_va": va(0x90), "hms_va": va(0xA0)}})).unwrap();
    assert_eq!(bench_win::camera::clock_unavailable_reason(Some(&map), true, true), None);
    let wait_tick = |pin: &CameraPin| {
        let first = pin.clock().1;
        let t = Instant::now();
        while pin.clock().1 == first {
            assert!(t.elapsed() < Duration::from_secs(4), "the clock does not move");
            std::thread::sleep(Duration::from_millis(50));
        }
    };
    let mut pin = CameraPin::resolve(&map, p.pid, Some(base)).unwrap();
    assert_eq!(pin.clock().0, Some(0));
    wait_tick(&pin);
    pin.pin(None).unwrap();
    assert_eq!(pin.pause_clock().unwrap(), 0);
    let held = pin.clock();
    assert_eq!(held.0, Some(1));
    std::thread::sleep(Duration::from_millis(2300));
    assert_eq!(pin.clock(), held, "paused clock moved");
    pin.restore().unwrap();
    assert_eq!(pin.clock().0, Some(0));
    wait_tick(&pin);
    // Dropped while paused (an error path or a panic): the flag goes back.
    let mut pin2 = CameraPin::resolve(&map, p.pid, Some(base)).unwrap();
    pin2.pin(None).unwrap();
    pin2.pause_clock().unwrap();
    drop(pin2);
    let check = CameraPin::resolve(&map, p.pid, Some(base)).unwrap();
    assert_eq!(check.clock().0, Some(0));
    assert!(check.site_states().iter().all(|s| s.1 == bench_win::camera::SiteState::Original));
    drop(check);
    let r = close_gracefully(&p, Duration::from_secs(10));
    assert!(r.graceful, "{r:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Time of day set straight (h/m/s plus an extra field), held while paused, a readback mismatch
/// on a global the "title" rewrites every frame, weather set and read, and everything restored,
/// by `restore` and by `Drop`.
#[test]
fn time_of_day_set_hold_mismatch_restore() {
    use bench_win::camera::{parse_time_of_day, CameraMap, CameraPin};
    const PREFERRED: u64 = 0x1_4000_0000;
    let dir = std::env::temp_dir().join(format!("bench-win-tod-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let home = dir.join("home");
    std::fs::create_dir_all(&home).unwrap();
    let spec = LaunchSpec {
        exe: PathBuf::from(env!("CARGO_BIN_EXE_fake_game")),
        args: vec!["run".into(), "x.exe".into()],
        cwd: Some(dir.clone()),
        env: [("VICTORY_HOME".to_string(), home.to_string_lossy().into_owned()), ("FAKEGAME_MAX_S".to_string(), "60".to_string())].into(),
        stdout_path: Some(dir.join("stdout.txt")),
        ..Default::default()
    };
    let p = launch(&spec).unwrap();
    let t0 = Instant::now();
    let base = loop {
        let out = std::fs::read_to_string(dir.join("stdout.txt")).unwrap_or_default();
        let log = out.lines().next().and_then(|l| l.strip_prefix("Log: ")).map(|l| PathBuf::from(l.trim()));
        let text = log.and_then(|l| std::fs::read_to_string(l).ok()).unwrap_or_default();
        if let Some(c) = regex::Regex::new(r"image mapped base=0x([0-9a-f]+)").unwrap().captures(&text) {
            break u64::from_str_radix(&c[1], 16).unwrap();
        }
        assert!(t0.elapsed() < Duration::from_secs(20), "no base line");
        std::thread::sleep(Duration::from_millis(20));
    };
    let va = |off: u64| format!("{:#x}", PREFERRED + off);
    let map = |owned: bool| -> CameraMap {
        let mut fields = vec![serde_json::json!({"name": "hours_f", "va": va(0xB0), "encoding": "f32_hours"}),
                              serde_json::json!({"name": "ms", "va": va(0xAC), "encoding": "bytes", "value": "00000000"})];
        // a pulse the title clears itself: optional (not read back) unless `owned` makes it required
        fields.push(serde_json::json!({"name": "title_owned", "va": va(0xE0), "encoding": "bytes", "value": "01000000", "optional": !owned}));
        serde_json::from_value(serde_json::json!({"schema": "gtavi-bench/camera-map/1", "game_build": "test",
            "preferred_base": va(0), "frame": {"va": va(0x40), "size": 64},
            "sites": [{"name": "main", "va": va(0x10), "original": "e881d84504", "patch": "0f1f440000"}],
            "clock": {"paused_flag_va": va(0x90), "hms_va": va(0xA0), "set_fields": fields},
            "weather": {"fields": {"cur": va(0xC0), "next": va(0xC4)},
                        "values": {"CLEAR": {"cur": "01000000", "next": "01000000"}, "RAIN": {"cur": "02000000", "next": "02000000"}}}})).unwrap()
    };
    let m = map(false);
    m.validate().unwrap();
    assert_eq!(parse_time_of_day("12:30").unwrap(), (12, 30, 0));
    assert!(parse_time_of_day("24:00").is_err() && parse_time_of_day("noon").is_err());
    let raw = |pin: &CameraPin, off: u64, n: usize| pin.mem.read(base + off, n).unwrap();
    let mut pin = CameraPin::resolve(&m, p.pid, Some(base)).unwrap();
    // the save's own clock runs; remember everything we will touch
    let before = (raw(&pin, 0xA0, 12), raw(&pin, 0xB0, 4), raw(&pin, 0xC0, 8));
    pin.pin(None).unwrap();
    pin.pause_clock().unwrap();
    assert_eq!(pin.set_time_of_day(12, 30, 0).unwrap(), "12:30:0");
    assert_eq!(raw(&pin, 0xB0, 4), 12.5f32.to_le_bytes().to_vec());
    assert_eq!(pin.weather(), None, "zeroed fields match no mapped weather");
    assert_eq!(pin.set_weather("RAIN").unwrap(), "RAIN");
    assert!(pin.set_weather("SNOW").is_err());
    std::thread::sleep(Duration::from_millis(2200));
    assert_eq!(pin.clock(), (Some(1), Some("12:30:0".into())), "held while paused");
    pin.restore().unwrap();
    assert_eq!((raw(&pin, 0xA0, 12).len(), raw(&pin, 0xB0, 4), raw(&pin, 0xC0, 8)), (12, before.1.clone(), before.2.clone()));
    assert_eq!(pin.clock().0, Some(0));
    assert_ne!(pin.clock().1, Some("12:30:0".into()), "the original h/m/s is back (and running)");
    // a field the title rewrites every frame: readback mismatch, and still restored by Drop
    let m2 = map(true);
    let mut pin2 = CameraPin::resolve(&m2, p.pid, Some(base)).unwrap();
    pin2.pin(None).unwrap();
    pin2.pause_clock().unwrap();
    let e = pin2.set_time_of_day(6, 0, 0).unwrap_err();
    assert!(e.0.contains("readback mismatch"), "{e}");
    drop(pin2);
    let check = CameraPin::resolve(&m, p.pid, Some(base)).unwrap();
    assert_eq!(check.clock().0, Some(0));
    assert_eq!(raw(&check, 0xB0, 4), before.1);
    assert!(check.site_states().iter().all(|s| s.1 == bench_win::camera::SiteState::Original));
    drop(check);
    let r = close_gracefully(&p, Duration::from_secs(10));
    assert!(r.graceful, "{r:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Start the fake in play mode with `boot` as its fake-game.txt; returns once its window exists.
fn start_with_boot(tag: &str, boot: &str) -> (bench_win::winproc::Launched, PathBuf) {
    let dir = std::env::temp_dir().join(format!("bench-win-close-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("home")).unwrap();
    std::fs::write(dir.join("fake-game.txt"), boot).unwrap();
    let spec = LaunchSpec {
        exe: PathBuf::from(env!("CARGO_BIN_EXE_fake_game")),
        args: vec!["run".into(), "x.exe".into()],
        cwd: Some(dir.clone()),
        env: [
            ("VICTORY_HOME".to_string(), dir.join("home").to_string_lossy().into_owned()),
            ("FAKEGAME_MAX_S".to_string(), "60".to_string()),
        ]
        .into(),
        stdout_path: Some(dir.join("stdout.txt")),
        ..Default::default()
    };
    let p = launch(&spec).unwrap();
    let t0 = Instant::now();
    while windows_of(p.pid).is_empty() {
        assert!(t0.elapsed() < Duration::from_secs(20), "no window");
        std::thread::sleep(Duration::from_millis(50));
    }
    std::thread::sleep(Duration::from_millis(300));
    (p, dir)
}

/// Defect 29: longroad, ReVIctory and mandy end their title only on WM_SYSCOMMAND SC_CLOSE (WM_CLOSE
/// is ignored); the close request follows the profile and falls back to the other after a third
/// of the timeout.
#[test]
fn close_requests_follow_the_profile_and_fall_back() {
    use bench_win::winproc::{close_gracefully_with, CloseMethod};
    let timeout = Duration::from_secs(6);
    // an SC_CLOSE-only title asked with SC_CLOSE: graceful at once, no fallback
    let (p, dir) = start_with_boot("sc", "close = sc\n");
    let r = close_gracefully_with(&p, timeout, CloseMethod::ScClose);
    assert!(r.graceful && r.fallback.is_none() && r.method.as_deref() == Some("sc-close"), "{r:?}");
    assert!(r.graceful_s.unwrap() < 2.0, "{r:?}");
    assert_eq!(r.exit_code, Some(0));
    let _ = std::fs::remove_dir_all(&dir);
    // the same title asked with WM_CLOSE (the old behaviour: Run 12 ended ungracefully): ignored,
    // then SC_CLOSE after a third of the timeout closes it gracefully
    let (p, dir) = start_with_boot("sc-wm", "close = sc\n");
    let r = close_gracefully(&p, timeout);
    assert!(r.graceful, "{r:?}");
    let fb = r.fallback.clone().expect("a fallback");
    assert!(fb.starts_with("sc-close after"), "{r:?}");
    assert!(r.graceful_s.unwrap() >= 1.9, "{r:?}");
    let _ = std::fs::remove_dir_all(&dir);
    // a WM_CLOSE-only title asked with SC_CLOSE first: WM_CLOSE as the fallback
    let (p, dir) = start_with_boot("wm", "close = wm\n");
    let r = close_gracefully_with(&p, timeout, CloseMethod::ScClose);
    assert!(r.graceful && r.fallback.as_deref().is_some_and(|f| f.starts_with("wm-close after")), "{r:?}");
    let _ = std::fs::remove_dir_all(&dir);
    // the default fake (both): SC_CLOSE ends it at once
    let (p, dir) = start_with_boot("both", "");
    let r = close_gracefully_with(&p, timeout, CloseMethod::ScClose);
    assert!(r.graceful && r.fallback.is_none(), "{r:?}");
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(CloseMethod::from_capability("sc-close"), CloseMethod::ScClose);
    assert_eq!(CloseMethod::from_capability("wm-close"), CloseMethod::WmClose);
    assert_eq!(CloseMethod::from_capability(""), CloseMethod::WmClose);
}

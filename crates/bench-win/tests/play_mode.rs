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
    assert_eq!(stats(0.0), Some(20.0));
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
    assert!(text.contains("# console=series-x build=release switches: VICTORY_FRAME_INTERVAL_US=16667"), "{text}");
    assert!(text.contains("presenting to a window width=2560 height=1440"));
    assert!(text.contains("image mapped base=0x"));
    let rows = std::fs::read_to_string(&csv).unwrap();
    assert!(rows.starts_with("frame,elapsed_ms,frame_ms,draws\n"));
    let n = rows.lines().count() - 1;
    let last_ms: f64 = rows.lines().last().unwrap().split(',').nth(1).unwrap().parse().unwrap();
    eprintln!("world stats after {world_s:.2} s; {n} CSV rows over {:.1} s ({:.1}/s); close {:?} s", last_ms / 1000.0, n as f64 / (last_ms / 1000.0), r.graceful_s);
    let _ = std::fs::remove_dir_all(&dir);
}

// SPDX-License-Identifier: GPL-3.0-or-later
//! Shot stills against a painting fake game on a private desktop that is never switched to
//! (nothing appears on the user's screen), and what they cost the game: the fake game logs every
//! frame's time; the test compares the frames while stills are being grabbed with the frames
//! before. Windows Graphics Capture refuses a window on a desktop that is not shown, so the test
//! uses the window-DC source; the run uses Windows Graphics Capture. The figures are written to
//! `stills-cost.json` in the test's folder and printed.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use bench_win::desktop::{self, TestDesktop};
use bench_win::stills::Stills;
use bench_win::video::Source;
use bench_win::winproc::{close_gracefully, game_window, launch, LaunchSpec};

fn frames(log: &std::path::Path) -> Vec<(f64, f64)> {
    std::fs::read_to_string(log).unwrap_or_default().lines().skip(1)
        .filter_map(|l| {
            let mut it = l.split(',');
            Some((it.next()?.parse().ok()?, it.next()?.parse().ok()?))
        })
        .collect()
}

fn pct(v: &mut [f64], p: f64) -> f64 {
    if v.is_empty() {
        return f64::NAN;
    }
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    v[((v.len() - 1) as f64 * p).round() as usize]
}

#[test]
fn stills_cost_the_fake_game_little_and_are_saved() {
    let d = TestDesktop::create("stills").expect("private desktop");
    let dir = std::env::temp_dir().join(format!("bench-win-stills-desktop-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let (handle, startup, dir2) = (d.handle, d.startup_name(), dir.clone());
    let res = std::thread::spawn(move || {
        assert!(desktop::attach_thread(handle), "SetThreadDesktop");
        let log = dir2.join("frames.csv");
        let spec = LaunchSpec {
            exe: PathBuf::from(env!("CARGO_BIN_EXE_fake_game")),
            args: vec!["--visible".into(), "--paint".into(), "--size".into(), "1600x900".into(), "--exit-after".into(), "60".into(),
                       "--frame-log".into(), log.to_string_lossy().into_owned()],
            cwd: Some(dir2.clone()),
            stdout_path: Some(dir2.join("stdout.txt")),
            desktop: Some(startup),
            ..Default::default()
        };
        let p = launch(&spec).expect("fake game");
        let t0 = Instant::now();
        let win = loop {
            if let Some(w) = game_window(p.pid, true) {
                break w;
            }
            assert!(t0.elapsed() < Duration::from_secs(20), "no visible window");
            std::thread::sleep(Duration::from_millis(20));
        };
        // the baseline: 4 s of frames without stills
        std::thread::sleep(Duration::from_secs(5));
        let base_end = frames(&log).last().map(|f| f.1).unwrap_or(0.0);
        let st = Stills::start(win.hwnd, 0, Source::WindowDc, &dir2);
        // two stills a segment, as the run takes them (middle and near the end), 4 segments
        for k in 0..4 {
            let seg = format!("shot-{k}");
            st.grab(&seg, &seg, &seg, 0, f64::MAX);
            std::thread::sleep(Duration::from_millis(700));
            st.grab(&seg, &seg, &seg, 1, f64::MAX);
            std::thread::sleep(Duration::from_millis(300));
            let v = st.verdict(&seg, Duration::from_secs(10));
            assert_eq!(v.samples, 2, "{seg}: {v:?}");
            assert!(!v.idle_camera(), "{seg}: {v:?}");
        }
        let grab_end = frames(&log).last().map(|f| f.1).unwrap_or(0.0);
        let (stills, contact) = st.finish(Duration::from_secs(20));
        let c = close_gracefully(&p, Duration::from_secs(10));
        assert!(c.graceful, "{c:?}");
        let all = frames(&log);
        let mut base: Vec<f64> = all.iter().filter(|f| f.1 > 1000.0 && f.1 <= base_end).map(|f| f.0).collect();
        let mut during: Vec<f64> = all.iter().filter(|f| f.1 > base_end && f.1 <= grab_end).map(|f| f.0).collect();
        (stills, contact, (pct(&mut base.clone(), 0.5), pct(&mut base, 0.99)), (pct(&mut during.clone(), 0.5), pct(&mut during, 0.99)), win.client)
    })
    .join();
    drop(d);
    let (stills, contact, base, during, client) = match res {
        Ok(v) => v,
        Err(e) => std::panic::resume_unwind(e),
    };
    let mut grab: Vec<f64> = stills.iter().map(|s| s.grab_ms).collect();
    let mut job: Vec<f64> = stills.iter().map(|s| s.job_ms).collect();
    let report = serde_json::json!({
        "stills": stills.len(), "frame_ms_median_before": base.0, "frame_ms_p99_before": base.1,
        "frame_ms_median_during": during.0, "frame_ms_p99_during": during.1,
        "grab_ms_median": pct(&mut grab.clone(), 0.5), "grab_ms_max": pct(&mut grab, 1.0),
        "job_ms_median": pct(&mut job.clone(), 0.5), "job_ms_max": pct(&mut job, 1.0),
        "note": "window-DC source on a private desktop; the run uses Windows Graphics Capture",
    });
    let _ = std::fs::write(dir.join("stills-cost.json"), serde_json::to_string_pretty(&report).unwrap());
    eprintln!("stills cost: {report}");
    assert_eq!(stills.len(), 8);
    // `--size` sets the fake's outer window; the window-DC source grabs its client area (1600x900 less the frame)
    assert!(client[0] > 1000 && client[1] > 500, "client {client:?}");
    assert!(stills.iter().all(|s| s.error.is_none() && s.width as i64 == client[0] as i64 && s.height as i64 == client[1] as i64),
            "client {client:?}: {stills:?}");
    for k in 0..4 {
        assert!(dir.join(format!("stills/shot-{k}-0.jpg")).is_file());
        assert!(dir.join(format!("stills/shot-{k}-1.jpg")).is_file());
    }
    assert_eq!(contact.as_deref(), Some("stills/contact.jpg"));
    // the game's frames while stills are taken: the median within 2 ms of before, no frame over 100 ms
    assert!(during.0 - base.0 < 2.0, "{report}");
    assert!(during.1 < 100.0, "{report}");
    let _ = std::fs::remove_dir_all(&dir);
}

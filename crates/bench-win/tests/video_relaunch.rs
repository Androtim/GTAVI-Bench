// SPDX-License-Identifier: GPL-3.0-or-later
//! Defect 32: one tool process, several launches, each with its own video recorder. Run 13
//! (HITMAN-V7 with `--warmup`) died with an access violation in the measured launch, inside
//! `GraphicsCaptureSession::IsSupported`: the warm-up launch's capture thread was the only thread
//! in the multithreaded COM apartment, its `CoUninitialize` tore the apartment down and Windows
//! unloaded GraphicsCapture.dll, while the `windows` crate kept the capture statics' activation
//! factory cached in a process-wide static. The next recorder called through the stale pointer.
//!
//! This test is its own binary on purpose: no other test thread may hold the apartment open, as
//! in the tool, where the capture thread was its only member. Three launches of the fake game on
//! a private desktop that is never switched to (nothing appears on the user's screen), each with
//! a Windows Graphics Capture recorder (the run's source; it goes through `IsSupported` and the
//! capture statics before Windows refuses a window on a desktop that is not shown) and then a
//! window-DC recorder that records a real MP4 through the same GPU, encoder and stills path.
//! On CI only, a machine without a Media Foundation video processor skips it (`support`).

mod support;

use std::path::PathBuf;
use std::time::{Duration, Instant};

use bench_win::desktop::{self, TestDesktop};
use bench_win::video::{probe_mp4, Recorder, Source, VideoOptions};
use bench_win::winproc::{close_gracefully, game_window, launch, LaunchSpec};

fn wait_for(what: &str, secs: u64, mut f: impl FnMut() -> bool) {
    let t0 = Instant::now();
    while !f() {
        assert!(t0.elapsed() < Duration::from_secs(secs), "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn three_launches_each_with_its_own_recorder_in_one_process() {
    let d = TestDesktop::create("relaunch").expect("private desktop");
    let root = std::env::temp_dir().join(format!("bench-win-relaunch-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let (handle, startup) = (d.handle, d.startup_name());
    let root2 = root.clone();
    let res = std::thread::spawn(move || {
        assert!(desktop::attach_thread(handle), "SetThreadDesktop");
        let mut wgc_outcomes = vec![];
        for launch_no in 1..=3 {
            let dir = root2.join(format!("launch-{launch_no}"));
            std::fs::create_dir_all(&dir).unwrap();
            let spec = LaunchSpec {
                exe: PathBuf::from(env!("CARGO_BIN_EXE_fake_game")),
                args: vec!["--visible".into(), "--paint".into(), "--size".into(), "640x360".into(), "--exit-after".into(), "60".into()],
                cwd: Some(dir.clone()),
                stdout_path: Some(dir.join("stdout.txt")),
                desktop: Some(startup.clone()),
                ..Default::default()
            };
            let p = launch(&spec).expect("fake game");
            let mut win = None;
            wait_for("the fake game's visible window", 20, || {
                win = game_window(p.pid, true);
                win.is_some()
            });
            let win = win.unwrap();
            std::thread::sleep(Duration::from_millis(300));
            // the run's own source: Windows Graphics Capture (before defect 32's fix, the second
            // launch died here with 0xc0000005 in GraphicsCaptureSession::IsSupported)
            let wgc = Recorder::start(win.hwnd, &dir, "wgc.mp4", VideoOptions { fps: 10, ..Default::default() });
            let outcome = match wgc {
                Ok(r) => {
                    std::thread::sleep(Duration::from_secs(1));
                    format!("recorded: {}", r.stop().status)
                }
                Err(e) => format!("refused: {e}"),
            };
            eprintln!("launch {launch_no}: Windows Graphics Capture {outcome}");
            wgc_outcomes.push(outcome);
            // the whole recorder (GPU, Media Foundation, encoder, stills) once more per launch
            let rec = match Recorder::start(win.hwnd, &dir, "video.mp4", VideoOptions { fps: 10, source: Source::WindowDc, ..Default::default() }) {
                Ok(r) => r,
                Err(e) if support::skip_without_mf_on_ci(&e.to_string()) => {
                    let _ = close_gracefully(&p, Duration::from_secs(10));
                    return;
                }
                Err(e) => panic!("launch {launch_no}: the window-DC recorder starts: {e}"),
            };
            let t = rec.start_epoch().expect("start time");
            rec.still_at("shot", "Shot", t + 0.5);
            std::thread::sleep(Duration::from_secs(2));
            let r = rec.stop();
            assert_eq!(r.status, "recorded", "launch {launch_no}: {r:?}");
            assert!(r.frames_written > 0, "launch {launch_no}: {r:?}");
            let probe = probe_mp4(&dir.join("video.mp4")).unwrap_or_else(|e| panic!("launch {launch_no}: the MP4 decodes: {e}"));
            assert_eq!(probe.frames, r.frames_written, "launch {launch_no}: {r:?}");
            assert_eq!(r.stills.len(), 1, "launch {launch_no}: {r:?}");
            let c = close_gracefully(&p, Duration::from_secs(10));
            assert!(c.graceful, "launch {launch_no}: {c:?}");
            // the recorder threads of this launch are gone before the next launch, as in a run
            std::thread::sleep(Duration::from_millis(500));
        }
        // every launch meets the same capture: the first launch's state does not leak into the next
        assert!(wgc_outcomes.iter().all(|o| o == &wgc_outcomes[0]), "{wgc_outcomes:?}");
    })
    .join();
    drop(d);
    let _ = std::fs::remove_dir_all(&root);
    if let Err(e) = res {
        std::panic::resume_unwind(e);
    }
}

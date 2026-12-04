// SPDX-License-Identifier: GPL-3.0-or-later
//! The recorder's bounded stop (defect 23: after the game closed, the run sat in the recorder's
//! stop for 44 minutes and its MP4 was never finished). A visible, painting fake game on a private
//! desktop that is never switched to (nothing appears on the user's screen), recorded by its HWND
//! through the test-only window-DC source (Windows Graphics Capture refuses a desktop that is not
//! shown; everything after the capture is the run's code). Faults are injected with
//! `VideoOptions::fault`: a step that never returns.
//!
//! - the window dies before the stop: the MP4 is finished at once and plays;
//! - the encoder's `Finalize` never returns: the stop returns within its bound, the video is
//!   `failed`, the stills are still written;
//! - the capture thread never answers: the encoder finishes the MP4 without it, which plays;
//! - closing the capture never returns: the MP4 is complete, the stop returns at once.
//!
//! On CI only, a machine without a Media Foundation video processor skips it (`support`).

mod support;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use bench_win::desktop::{self, TestDesktop};
use bench_win::video::{probe_mp4, Fault, Recorder, Source, VideoOptions, VideoResult, CAPTURE_GRACE};
use bench_win::winproc::{close_gracefully, game_window, launch, LaunchSpec, Launched};

fn wait_for(what: &str, secs: u64, mut f: impl FnMut() -> bool) {
    let t0 = Instant::now();
    while !f() {
        assert!(t0.elapsed() < Duration::from_secs(secs), "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// A painting fake game window on the calling thread's (private) desktop.
fn fake_game(dir: &Path, startup: &str) -> (Launched, isize) {
    let spec = LaunchSpec {
        exe: PathBuf::from(env!("CARGO_BIN_EXE_fake_game")),
        args: vec!["--visible".into(), "--paint".into(), "--size".into(), "640x360".into(), "--exit-after".into(), "60".into()],
        cwd: Some(dir.to_path_buf()),
        stdout_path: Some(dir.join("stdout.txt")),
        desktop: Some(startup.into()),
        ..Default::default()
    };
    let p = launch(&spec).expect("fake game");
    let mut win = None;
    wait_for("the fake game's visible window", 20, || {
        win = game_window(p.pid, true);
        win.is_some()
    });
    std::thread::sleep(Duration::from_millis(300));
    (p, win.unwrap().hwnd)
}

struct Case {
    name: &'static str,
    fault: Option<Fault>,
    stop_timeout: Duration,
    /// Close the fake game (its window destroyed) this long before the stop.
    window_dies: bool,
}

struct Done {
    dir: PathBuf,
    res: VideoResult,
    stop_wall: Duration,
}

/// `None`: skipped, the recorder cannot start on this CI machine (no Media Foundation video processor).
fn record(root: &Path, startup: &str, c: &Case) -> Option<Done> {
    let dir = root.join(c.name);
    std::fs::create_dir_all(&dir).unwrap();
    let (p, hwnd) = fake_game(&dir, startup);
    let opt = VideoOptions { fps: 10, source: Source::WindowDc, stop_timeout: c.stop_timeout, fault: c.fault, ..Default::default() };
    let rec = match Recorder::start(hwnd, &dir, "video.mp4", opt) {
        Ok(r) => r,
        Err(e) if support::skip_without_mf_on_ci(&e.to_string()) => {
            let _ = close_gracefully(&p, Duration::from_secs(10));
            return None;
        }
        Err(e) => panic!("recorder starts: {e}"),
    };
    let t = rec.start_epoch().expect("start time");
    rec.still_at("shot-a", "Shot A", t + 0.2);
    std::thread::sleep(Duration::from_secs(2));
    if c.window_dies {
        // the game closes first (WM_CLOSE: the fake destroys its window and exits), as at the end
        // of every run; the recorder sees the window gone and the MP4 is finished before stop()
        let cl = close_gracefully(&p, Duration::from_secs(10));
        assert!(cl.graceful, "{cl:?}");
        std::thread::sleep(Duration::from_millis(1500));
    }
    let t0 = Instant::now();
    let res = rec.stop();
    let stop_wall = t0.elapsed();
    if !c.window_dies {
        let cl = close_gracefully(&p, Duration::from_secs(10));
        assert!(cl.stopped, "{cl:?}");
    }
    eprintln!("{}: {} in {:.2} s", c.name, serde_json::to_string(&res).unwrap(), stop_wall.as_secs_f64());
    Some(Done { dir, res, stop_wall })
}

/// The MP4 plays (it has its index) and holds every frame the recorder wrote.
fn plays(d: &Done) {
    let probe = probe_mp4(&d.dir.join("video.mp4")).unwrap_or_else(|e| panic!("the MP4 of {} decodes: {e}", d.dir.display()));
    assert!(d.res.mp4_finished, "{:?}", d.res);
    assert!(probe.frames > 0 && probe.frames == d.res.frames_written, "{probe:?} vs {:?}", d.res);
}

fn stills_written(d: &Done) {
    assert_eq!(d.res.stills.len(), 1, "{:?}", d.res);
    assert!(d.dir.join(&d.res.stills[0].file).is_file());
    assert!(d.dir.join("stills").join("contact.jpg").is_file());
}

#[test]
fn the_recorder_stop_is_bounded_and_the_mp4_survives_a_stuck_capture() {
    let desk = TestDesktop::create("videostop").expect("private desktop");
    let root = std::env::temp_dir().join(format!("bench-win-videostop-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let (handle, startup) = (desk.handle, desk.startup_name());
    let root2 = root.clone();
    let cases = vec![
        Case { name: "window-dies-first", fault: None, stop_timeout: Duration::from_secs(20), window_dies: true },
        Case { name: "finalize-hangs", fault: Some(Fault::FinalizeHangs), stop_timeout: Duration::from_secs(3), window_dies: false },
        Case { name: "capture-hangs", fault: Some(Fault::CaptureHangs), stop_timeout: Duration::from_secs(15), window_dies: false },
        Case { name: "teardown-hangs", fault: Some(Fault::TeardownHangs), stop_timeout: Duration::from_secs(20), window_dies: false },
    ];
    let res = std::thread::spawn(move || {
        assert!(desktop::attach_thread(handle), "SetThreadDesktop");
        assert!(desktop::on_test_desktop(), "the test thread is on the private desktop");
        // the first case that cannot start (CI without Media Foundation) skips the rest
        cases.iter().map(|c| record(&root2, &startup, c)).collect::<Option<Vec<_>>>()
    })
    .join();
    // the stuck threads injected above stay blocked; the desktop is released when the process ends
    std::mem::forget(desk);
    let done = match res {
        Ok(Some(v)) => v,
        Ok(None) => {
            let _ = std::fs::remove_dir_all(&root);
            return;
        }
        Err(e) => std::panic::resume_unwind(e),
    };
    let [first, finalize, capture, teardown] = &done[..] else { panic!("four cases") };

    // the window went first: recorded, finished before the stop was even asked
    assert_eq!(first.res.status, "recorded", "{:?}", first.res);
    assert!(first.res.window_closed, "{:?}", first.res);
    assert!(first.res.stuck.is_none(), "{:?}", first.res);
    assert!(first.stop_wall < Duration::from_secs(2), "{:?}", first.stop_wall);
    plays(first);
    stills_written(first);

    // Finalize never returns: failed within the 3 s bound (plus the stills), the stills written
    assert_eq!(finalize.res.status, "failed", "{:?}", finalize.res);
    assert!(!finalize.res.mp4_finished);
    assert!(finalize.res.error.as_deref().unwrap_or("").contains("unfinished"), "{:?}", finalize.res);
    assert!(finalize.res.stuck.as_deref().unwrap_or("").contains("encoder"), "{:?}", finalize.res);
    assert!(finalize.stop_wall < Duration::from_secs(6), "{:?}", finalize.stop_wall);
    assert!(finalize.res.stop_s < 4.0, "{:?}", finalize.res);
    stills_written(finalize);

    // the capture thread stops answering: the encoder finishes the MP4 without it
    assert_eq!(capture.res.status, "recorded", "{:?}", capture.res);
    assert!(capture.res.stuck.as_deref().unwrap_or("").contains("window capture"), "{:?}", capture.res);
    assert!(capture.stop_wall >= CAPTURE_GRACE && capture.stop_wall < CAPTURE_GRACE + Duration::from_secs(4), "{:?}", capture.stop_wall);
    plays(capture);
    assert!(capture.res.frames_written >= 3, "{:?}", capture.res);

    // closing the capture never returns: the MP4 is already complete, the stop does not wait long
    assert_eq!(teardown.res.status, "recorded", "{:?}", teardown.res);
    assert!(teardown.res.stuck.as_deref().unwrap_or("").contains("closing the capture"), "{:?}", teardown.res);
    assert!(teardown.stop_wall < Duration::from_secs(6), "{:?}", teardown.stop_wall);
    plays(teardown);
    stills_written(teardown);
    let _ = std::fs::remove_dir_all(&root);
}

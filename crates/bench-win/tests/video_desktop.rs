// SPDX-License-Identifier: GPL-3.0-or-later
//! The video recorder for real: a visible, painting fake game on a private desktop that is never
//! switched to (nothing appears on the user's screen), recorded by its HWND for a few seconds.
//! Checks the MP4 decodes with Media Foundation's source reader, its frame count against the
//! recording time, the stills, the contact sheet and the recorder's cost accounting.
//!
//! Windows Graphics Capture refuses a window on a desktop that is not shown (the compositor does
//! not draw it), so the pictures come from the recorder's test-only window-DC source; everything
//! after the capture (GPU scale and NV12 conversion, encoder, queue, stills) is the run's code.
//! The two sizes are recorded one after the other in one test so their cost figures do not mix.
//! On CI only, a machine without a Media Foundation video processor skips it (`support`).

mod support;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use bench_win::desktop::{self, TestDesktop};
use bench_win::video::{probe_mp4, Recorder, Source, VideoOptions, VideoResult};
use bench_win::winproc::{close_gracefully, game_window, launch, LaunchSpec};

fn wait_for(what: &str, secs: u64, mut f: impl FnMut() -> bool) {
    let t0 = Instant::now();
    while !f() {
        assert!(t0.elapsed() < Duration::from_secs(secs), "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// This test process's CPU seconds (the fake game is another process).
fn proc_cpu_s() -> f64 {
    use windows::Win32::Foundation::FILETIME;
    use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
    let (mut c, mut e, mut k, mut u) = (FILETIME::default(), FILETIME::default(), FILETIME::default(), FILETIME::default());
    unsafe { GetProcessTimes(GetCurrentProcess(), &mut c, &mut e, &mut k, &mut u).unwrap() };
    let t = |f: FILETIME| ((f.dwHighDateTime as u64) << 32 | f.dwLowDateTime as u64) as f64 / 1e7;
    t(k) + t(u)
}

/// Record a `size` fake game window for `secs` on the calling thread's (private) desktop. `None`:
/// skipped, the recorder cannot start on this CI machine (no Media Foundation video processor).
fn record(dir: &Path, startup: &str, size: &str, secs: f64, fps: u32) -> Option<(VideoResult, f64)> {
    let spec = LaunchSpec {
        exe: PathBuf::from(env!("CARGO_BIN_EXE_fake_game")),
        args: vec!["--visible".into(), "--paint".into(), "--size".into(), size.into(), "--exit-after".into(), "60".into()],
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
    let win = win.unwrap();
    std::thread::sleep(Duration::from_millis(300));
    let cpu0 = proc_cpu_s();
    let rec = match Recorder::start(win.hwnd, dir, "video.mp4", VideoOptions { fps, source: Source::WindowDc, ..Default::default() }) {
        Ok(r) => r,
        Err(e) if support::skip_without_mf_on_ci(&e.to_string()) => {
            let _ = close_gracefully(&p, Duration::from_secs(10));
            return None;
        }
        Err(e) => panic!("recorder starts: {e}"),
    };
    let t = rec.start_epoch().expect("start time");
    rec.still_at("shot-a", "Shot A (indoor static)", t + 1.0);
    rec.still_at("shot-b", "Shot B (outdoor moving, traffic)", t + secs * 0.6);
    rec.still_at("never", "after the end", t + 999.0);
    std::thread::sleep(Duration::from_secs_f64(secs));
    // defect 30: the newest picture for the runner's picture check (the painted bar: not uniform)
    let (lt, lw, lh, lb) = rec.latest_frame().expect("a captured picture");
    assert!(lt >= t && lb.len() >= (lw * lh) as usize, "{lt} {lw}x{lh} {}", lb.len());
    let th = bench_core::picture::Thumb::from_nv12(&lb, lw as usize, lh as usize).expect("thumbnail");
    assert!(th.spread() >= bench_core::picture::PictureCriteria::default().uniform_spread, "spread {}", th.spread());
    let r = rec.stop();
    let cpu = proc_cpu_s() - cpu0;
    let c = close_gracefully(&p, Duration::from_secs(10));
    assert!(c.graceful, "{c:?}");
    Some((r, cpu))
}

/// `GTAVI_BENCH_STRICT_TIMING=1` (a quiet machine) also checks the nominal timing.
fn strict_timing() -> bool {
    std::env::var_os("GTAVI_BENCH_STRICT_TIMING").is_some_and(|v| v == "1")
}

fn check(dir: &Path, r: &VideoResult, secs: f64, fps: u32, max_w: u32) {
    eprintln!("{}", serde_json::to_string_pretty(r).unwrap());
    assert_eq!(r.status, "recorded", "{r:?}");
    assert!(r.width > 0 && r.width <= max_w && r.width % 2 == 0 && r.height % 2 == 0, "{r:?}");
    assert!(r.frames_captured > 0, "pictures arrived: {r:?}");
    let mp4 = dir.join("video.mp4");
    assert!(mp4.is_file());
    let probe = probe_mp4(&mp4).expect("the MP4 decodes");
    eprintln!("{probe:?}");
    let expected = secs * fps as f64;
    if strict_timing() {
        assert!((probe.frames as f64 - expected).abs() <= expected * 0.1, "frames {} vs {expected}", probe.frames);
    } else {
        // under load the recorder drops ticks it was too late for, so the file holds exactly the
        // frames it reports writing; the ticks it counted must still match the recording time
        assert_eq!(probe.frames, r.frames_written, "the MP4 holds every frame written: {r:?}");
        assert!((r.ticks as f64 - expected).abs() <= expected * 0.1, "ticks {} vs {expected}", r.ticks);
    }
    assert_eq!((probe.width, probe.height), (r.width, r.height));
    // a shot's still from the video (the stills' last resort): the frame at a time inside it
    let (w, h, bgr) = bench_win::video::frame_from_mp4(&mp4, secs * 0.5, Some((r.width, r.height))).expect("a frame from the MP4");
    assert_eq!((w, h, bgr.len()), (r.width, r.height, (r.width * r.height * 3) as usize));
    assert!(bgr.iter().any(|v| *v > 16), "the frame is not black");
    let (sf, _, _) = bench_win::stills::still_from_video(dir, &mp4, "shot-v", secs * 0.5, Some((r.width, r.height))).expect("a still from the MP4");
    assert!(dir.join(sf).is_file());
    assert_eq!(r.stills.len(), 2, "two stills in the recording, the third after its end: {r:?}");
    for s in &r.stills {
        let p = dir.join(&s.file);
        assert!(p.is_file() && std::fs::metadata(&p).unwrap().len() > 1000, "{p:?}");
    }
    let contact = dir.join("stills").join("contact.jpg");
    assert!(contact.is_file() && std::fs::metadata(&contact).unwrap().len() > 1000);
    assert!(r.encoder_cpu_s + r.worker_cpu_s > 0.0, "the encoder's CPU is accounted: {r:?}");
    check_cost(r, secs, fps);
}

/// The recorder's cost stays bounded. `cost_high` compares CPU seconds with wall seconds, and a
/// loaded machine (other tests, a build) stretches both: CPU time grows with cache and SMT
/// contention, and the encoder queue can overflow while the recorder is not scheduled. So by
/// default the bound follows what the run itself observed: CPU a frame (capture, encoder and
/// worker threads over the frames the recorder had to produce) must stay under the threshold's
/// per-frame budget (`cost_high_core_share` of one core at the nominal frame rate) with a 3x
/// margin for contention, and every tick must be accounted for (written or dropped). The
/// threshold itself (`cost_high`, an absolute share of wall time and a 5 % drop limit) is asserted
/// with `GTAVI_BENCH_STRICT_TIMING=1`, on a quiet machine.
fn check_cost(r: &VideoResult, secs: f64, fps: u32) {
    if strict_timing() {
        assert!(!r.cost_high, "recorder cost above the threshold: {r:?}");
        return;
    }
    let cpu = r.capture_cpu_s + r.encoder_cpu_s + r.worker_cpu_s;
    let per_frame = cpu / r.ticks.max(1) as f64;
    let budget = bench_win::video::COST_HIGH_CORE_SHARE / fps as f64;
    assert!(per_frame <= budget * 3.0, "recorder CPU a frame {per_frame:.4} s over budget {:.4} s x3: {r:?}", budget);
    assert_eq!(r.frames_written + r.frames_dropped, r.ticks, "every tick is written or dropped: {r:?}");
    assert!(r.frames_dropped <= r.ticks / 2, "at most half the ticks dropped even under load: {r:?}");
    // the wall time the recorder actually ran over is the recording time, not stretched
    assert!(r.duration_s >= secs * 0.8, "recorded duration {} vs {secs}: {r:?}", r.duration_s);
}

#[test]
fn records_a_fake_game_window_on_a_private_desktop() {
    let d = TestDesktop::create("video").expect("private desktop");
    let root = std::env::temp_dir().join(format!("bench-win-video-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let (handle, startup) = (d.handle, d.startup_name());
    let root2 = root.clone();
    let res = std::thread::spawn(move || {
        assert!(desktop::attach_thread(handle), "SetThreadDesktop");
        assert!(desktop::on_test_desktop(), "the test thread is on the private desktop");
        let mut out = vec![];
        // the default window, then one wider than the cap (scaled to 1280 wide)
        for (tag, size, secs) in [("small", "640x360", 6.0), ("large", "1600x940", 8.0)] {
            let dir = root2.join(tag);
            std::fs::create_dir_all(&dir).unwrap();
            let Some((r, cpu)) = record(&dir, &startup, size, secs, 10) else { return None };
            out.push((dir, r, cpu, secs));
        }
        Some(out)
    })
    .join();
    drop(d);
    let runs = match res {
        Ok(Some(v)) => v,
        Ok(None) => {
            let _ = std::fs::remove_dir_all(&root);
            return;
        }
        Err(e) => std::panic::resume_unwind(e),
    };
    for (dir, r, cpu, secs) in &runs {
        eprintln!("process CPU over the recording (recorder, stills, contact sheet): {cpu:.3} s for {secs} s");
        check(dir, r, *secs, 10, 1280);
    }
    assert_eq!(runs[1].1.width, 1280, "the wide window is scaled to the cap");
    let _ = std::fs::remove_dir_all(&root);
}

/// The CI skip counts only Media Foundation unavailability, never another recorder failure.
#[test]
fn only_media_foundation_unavailability_is_skippable() {
    use support::mf_unavailable;
    assert!(mf_unavailable("video capture could not start: video processor (624, 321) -> (624, 320): No such interface supported (0x80004002)"));
    assert!(mf_unavailable("video encoder could not start: Class not registered (0x80040154)"));
    assert!(!mf_unavailable("video capture could not start: the game window is minimized and was not put back within 5 s"));
    assert!(!mf_unavailable("video capture could not start: video processor (640, 360) -> (640, 360): Access is denied. (0x80070005)"));
    assert!(!mf_unavailable("video capture could not start: start capture: No such interface supported (0x80004002)"));
}

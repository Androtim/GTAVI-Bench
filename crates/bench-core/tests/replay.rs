// SPDX-License-Identifier: GPL-3.0-or-later
//! Replay of recorded game runs through the navigation detectors exactly as the runner feeds them
//! (bench-core's `nav::NavDetectors`, criteria from `scenarios/standard.toml` `[navigation]`, a
//! 100 ms poll loop, the title gate's presses, then world and readiness from the first-firing
//! source). The fixtures in `tests/replay/` are trimmed from GTAVI-Bench validation runs on the
//! landing11 layer (2026-12-03): `<run>.frames.csv.gz` holds the per-frame log's `elapsed_ms` and
//! `draws` (frame times are the elapsed differences), `<run>.stats.csv` the 5 s stats lines (time
//! from the frame log's origin, draws/frame, ms/frame, pipelines being made). Measurements only.
//!
//! Ground truth (seconds from the frame log's origin), from the run's stills, the recorder's
//! per-frame pixel statistics (5 fps) and the frame log:
//! - val2: boot 0-10.17 (black screens, 0-2 draws); title 10.17-367.75 ("PLAYER (A)", recorder
//!   change at 10.3); the owner's Enter at 367.75 (recorder change at 367.9); loading 367.75-383
//!   (4/8 draws), loading artwork 383-395 (9-12 draws, max 24), no frames 395-405; world from
//!   405.51 (16k draws, recorder change at 405.7; 10-15 % of world frames under 1000 draws).
//!   The tool's own press went to the boot screen (not replayed: this harness presses only on
//!   the title); the game ignored nothing else.
//! - val3: boot 0-5.80; title 5.80 (recorder change at 5.78) to the end of the data (241 s);
//!   no press reached the game.
//!
//! The replayed game does not react to the replay's presses: the recording's own events decide
//! what happens next (val2: the owner's press; val3: nothing).

use bench_core::nav::{NavCriteria, NavDetectors};
use bench_core::title::{Action, TitleCriteria};
use serde_json::Value;
use std::io::Read;
use std::path::{Path, PathBuf};

fn dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/replay")
}

fn navigation() -> Value {
    let t: toml::Value = toml::from_str(&std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scenarios/standard.toml")).unwrap()).unwrap();
    serde_json::to_value(&t["navigation"]).unwrap()
}

struct Recorded {
    /// (elapsed s, draws, frame ms)
    frames: Vec<(f64, f64, f64)>,
    /// (t s from the frame origin, draws, ms, making)
    stats: Vec<(f64, f64, f64, Option<i64>)>,
}

fn load(run: &str) -> Recorded {
    let mut text = String::new();
    flate2::read::GzDecoder::new(std::fs::File::open(dir().join(format!("{run}.frames.csv.gz"))).unwrap()).read_to_string(&mut text).unwrap();
    let mut frames = vec![];
    let mut prev = 0.0;
    for l in text.lines().skip(1) {
        let (e, d) = l.split_once(',').unwrap();
        let e: f64 = e.parse().unwrap();
        frames.push((e / 1000.0, d.parse().unwrap(), e - prev));
        prev = e;
    }
    let stats = std::fs::read_to_string(dir().join(format!("{run}.stats.csv"))).unwrap().lines().skip(1).map(|l| {
        let c: Vec<&str> = l.split(',').collect();
        (c[0].parse().unwrap(), c[1].parse().unwrap(), c[2].parse().unwrap(), c[3].parse().ok())
    }).collect();
    Recorded { frames, stats }
}

#[derive(Debug, Default)]
struct Outcome {
    first_frame: f64,
    title_first_drawn: Option<f64>,
    title_detected: Option<f64>,
    presses: Vec<f64>,
    exhausted_at: Option<f64>,
    not_reached_at: Option<f64>,
    /// When the gate's loop saw Action::Passed.
    passed_at: Option<f64>,
    /// The gate's own record (it keeps being fed after the loop, as in the runner).
    title_left: Option<f64>,
    passed_by: Option<&'static str>,
    /// The first time any source reported the world, and its world time and name.
    world_seen_at: Option<f64>,
    world: Option<(f64, &'static str)>,
    ready: Option<(f64, &'static str)>,
    /// Per source: (name, world, ready) at the end of the data.
    per_source: Vec<(&'static str, Option<f64>, Option<f64>)>,
}

/// Push the recording through the detectors on a 100 ms poll clock (times from the frame origin, 0).
fn replay(r: &Recorded, crit: &NavCriteria, with_frames: bool) -> Outcome {
    let mut nav = NavDetectors::new(crit, with_frames, true);
    let (mut fi, mut si) = (0, 0);
    let end = r.frames.last().unwrap().0.max(r.stats.last().map(|s| s.0).unwrap_or(0.0)) + 0.2;
    let first_frame = if with_frames { r.frames[0].0 } else { r.stats[0].0 };
    let mut o = Outcome { first_frame, ..Default::default() };
    // 0: the title loop, 1: waiting for the world, 2: waiting for ready, 3: done (feeding on)
    let mut stage = 0;
    let mut now = first_frame;
    while now <= end {
        if with_frames {
            nav.frames_has_draws = true;
            nav.set_frames_origin(Some(0.0));
            while fi < r.frames.len() && r.frames[fi].0 <= now {
                let (e, d, ms) = r.frames[fi];
                nav.frame_row(e, e, Some(d), Some(ms));
                fi += 1;
            }
        }
        while si < r.stats.len() && r.stats[si].0 <= now {
            let (t, d, ms, mk) = r.stats[si];
            nav.stats_line(t, d, ms, mk);
            si += 1;
        }
        if stage == 0 {
            if nav.source().and_then(|s| s.0).is_some() {
                stage = 1;
            } else {
                match nav.title.next(now, first_frame, &o.presses) {
                    Action::Wait => {}
                    Action::Press => o.presses.push(now),
                    Action::Exhausted => {
                        o.exhausted_at = Some(now);
                        stage = 1;
                    }
                    Action::Passed => {
                        o.passed_at = Some(now);
                        stage = 1;
                    }
                    Action::NotReached => {
                        o.not_reached_at = Some(now);
                        stage = 3;
                    }
                }
            }
        }
        if stage == 1 {
            if let Some((Some(wt), _, name, _)) = nav.source() {
                o.world_seen_at = Some(now);
                o.world = Some((wt, name));
                stage = 2;
            }
        }
        if stage == 2 {
            if let Some((_, Some(rt), name, _)) = nav.source() {
                o.ready = Some((rt, name));
                stage = 3;
            }
        }
        now += 0.1;
    }
    o.title_first_drawn = nav.title.first_drawn_t;
    o.title_detected = nav.title.detected_t;
    o.title_left = nav.title.left_t;
    o.passed_by = nav.title.passed_by(&o.presses);
    o.per_source = nav.sources().iter().map(|s| (s.2, s.0, s.1)).collect();
    o
}

fn show(run: &str, o: &Outcome) {
    let f = |x: Option<f64>| x.map(|v| format!("{v:.2}")).unwrap_or_else(|| "-".into());
    eprintln!("[{run}] first frame {:.2}; title drawn {} detected {}; presses {:?}; exhausted {}; not reached {}; gate passed {} \
               (left {} by {:?}); world {:?} (seen {}); ready {:?}; sources {:?}",
              o.first_frame, f(o.title_first_drawn), f(o.title_detected), o.presses.iter().map(|p| format!("{p:.1}")).collect::<Vec<_>>(),
              f(o.exhausted_at), f(o.not_reached_at), f(o.passed_at), f(o.title_left), o.passed_by, o.world, f(o.world_seen_at), o.ready, o.per_source);
}

const VAL2_TITLE: f64 = 10.17;
const VAL2_PRESS: f64 = 367.75;
const VAL2_WORLD: f64 = 405.51;
const VAL3_TITLE: f64 = 5.80;

#[test]
fn val3_the_title_is_detected_and_pressed() {
    let r = load("val3");
    let o = replay(&r, &NavCriteria::from_navigation(&navigation()), true);
    show("val3 frame log", &o);
    let d = o.title_detected.expect("title detected");
    assert!(d >= VAL3_TITLE && d <= VAL3_TITLE + 5.0, "detected {d}");
    assert!(o.title_first_drawn.unwrap() >= VAL3_TITLE - 0.5, "{o:?}");
    // the press follows detection at once; the game did not react (no press reached it), so the
    // gate retries and gives up, without ever reading the title as passed
    assert!((o.presses[0] - d).abs() < 0.15, "{:?}", o.presses);
    assert_eq!(o.presses.len(), 3, "{:?}", o.presses);
    assert!(o.exhausted_at.is_some() && o.not_reached_at.is_none());
    assert_eq!(o.title_left, None, "no false 'title passed' on the title");
    assert_eq!(o.world, None, "no world on the title");
}

#[test]
fn val3_with_the_old_threshold_reproduces_title_not_reached() {
    // val3's gate (1 s median >= 20): the replay must reproduce the real failure
    let mut c = NavCriteria::from_navigation(&navigation());
    c.title = TitleCriteria { draws_min: 20.0, peak_min: f64::INFINITY, ..c.title };
    let o = replay(&load("val3"), &c, true);
    assert_eq!(o.title_detected, None);
    let nr = o.not_reached_at.expect("TITLE_NOT_REACHED");
    assert!((nr - o.first_frame - 240.0).abs() < 0.2, "{nr}");
}

#[test]
fn val2_boot_title_owner_press_loading_world_ready() {
    let r = load("val2");
    let o = replay(&r, &NavCriteria::from_navigation(&navigation()), true);
    show("val2 frame log", &o);
    let d = o.title_detected.expect("title detected");
    assert!(o.title_first_drawn.unwrap() >= VAL2_TITLE - 0.1, "no title during boot: {o:?}");
    assert!(d >= VAL2_TITLE && d <= VAL2_TITLE + 5.0, "detected {d}");
    // the replay's presses reach nothing; the owner's press at 367.75 leaves the title
    assert!(o.presses.iter().all(|&p| p >= d && p < VAL2_PRESS), "{:?}", o.presses);
    let l = o.title_left.expect("left the title");
    assert!(l >= VAL2_PRESS && l <= VAL2_PRESS + 1.5, "left {l}");
    assert_eq!(o.passed_by, Some("not after a tool press"));
    // world: first-firing source, shortly after 405.51, and nothing before (title, loading, artwork)
    let (w, src) = o.world.expect("world");
    assert!(w >= VAL2_WORLD - 0.05 && w <= VAL2_WORLD + 10.0, "world {w} from {src}");
    assert!(o.world_seen_at.unwrap() <= VAL2_WORLD + 30.0, "{o:?}");
    for (name, sw, _) in &o.per_source {
        assert!(sw.map(|t| t >= VAL2_WORLD - 0.05).unwrap_or(true), "{name} world {sw:?}");
    }
    let (rt, rsrc) = o.ready.expect("ready");
    assert!(rt > w && rt <= VAL2_WORLD + 60.0, "ready {rt} from {rsrc}");
}

#[test]
fn stats_line_only_separates_the_phases_too() {
    // a layer without per-frame draws: the title gate reads the 5 s stats line (mean draws/frame:
    // boot 1, title 11.0, loading 4, artwork 9-12), coarser but on the same thresholds
    let c = NavCriteria::from_navigation(&navigation());
    let o3 = replay(&load("val3"), &c, false);
    show("val3 stats line", &o3);
    let d = o3.title_detected.expect("title from the stats line");
    assert!(d >= VAL3_TITLE && d <= VAL3_TITLE + 12.0, "{d}");
    assert_eq!(o3.title_left, None);
    let o2 = replay(&load("val2"), &c, false);
    show("val2 stats line", &o2);
    let d = o2.title_detected.expect("title from the stats line");
    assert!(d >= VAL2_TITLE && d <= VAL2_TITLE + 12.0, "{d}");
    let l = o2.title_left.expect("left");
    assert!(l >= VAL2_PRESS && l <= VAL2_PRESS + 6.0, "{l}");
    let (w, _) = o2.world.expect("world");
    assert!(w >= VAL2_WORLD && w <= VAL2_WORLD + 10.0, "{w}");
}

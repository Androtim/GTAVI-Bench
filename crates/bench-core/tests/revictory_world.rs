// SPDX-License-Identifier: GPL-3.0-or-later
//! World entry and readiness for ReVIctory 7933009, whose 5 s stats line gained ' | focused=<bool>'
//! before its draw count: the owner's run of 2026-12-04 (20261204-235415-revictory-standard-portwatch)
//! sat at "waiting for the world" because no line was read. The fixture
//! `tests/fixtures/revictory/7933009-play-log.txt` holds that run's stats lines up to 4 min (local
//! 'HH:MM:SS.mmm' stamps from the launch at 00:00:02), its VICTORY_BENCH world-ready line, its first
//! FidelityFX dispatch line and three 1 s frame-pacing lines. Measurements only.
//!
//! Ground truth (seconds of the local day): loading screens at 30 fps and 3-18 draws to 46.9; the
//! port's own BENCH_WORLD_READY at 43.8 (a pose, before the world drew); 697 draws at 57.0, the
//! world from 62.4 (8993 draws, 4621 dropped, 1091 pipelines being made) on; no pipeline being made
//! from 134.7 (00:02:14.710) on, 5-7 fps.
//!
//! Also: the fallback when a watched log gives no draw count (`NavDetectors::world_fallback`).

use bench_core::framelogs::{is_stats_line, log_time, parse_stats_line, parse_title_stats, LocalClock};
use bench_core::nav::{NavCriteria, NavDetectors, WorldFallback, WINDOW_TITLE};
use serde_json::Value;
use std::path::Path;

fn navigation() -> Value {
    let t: toml::Value = toml::from_str(&std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scenarios/standard.toml")).unwrap()).unwrap();
    let mut nav = serde_json::to_value(&t["navigation"]).unwrap();
    // the runner's default (not in standard.toml)
    nav["world_signal_fallback_s"] = serde_json::json!(90.0);
    nav
}

fn fixture() -> String {
    std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/revictory/7933009-play-log.txt")).unwrap()
}

/// (seconds of the local day, draws, ms, making) of each stats line the runner reads, as
/// `Watch::poll_at` reads them (the clock: UTC offset 0, launched at 00:00:00).
fn stats_lines(text: &str) -> Vec<(f64, f64, f64, Option<i64>)> {
    let lc = LocalClock { utc_offset_s: 0.0, near_s: 0.0 };
    text.lines().filter(|l| is_stats_line(l)).filter_map(|l| {
        let h = parse_stats_line(l)?;
        Some(((log_time(l, Some(&lc)).unwrap() * 1000.0).round() / 1000.0, h.draws, h.ms, h.making))
    }).collect()
}

#[test]
fn every_5s_line_of_7933009_is_read() {
    let text = fixture();
    let candidates = text.lines().filter(|l| l.contains(" fps | ")).count();
    assert_eq!(candidates, 42);
    let lines = stats_lines(&text);
    assert_eq!(lines.len(), candidates, "every ' fps | ' line parsed");
    assert_eq!(lines[0], (10.813, 3.0, 33.4, Some(387)));
    let big = lines.iter().find(|l| l.1 >= 1000.0).unwrap();
    assert_eq!(*big, (62.394, 8993.0, 5440.4, Some(1091)));
    // the frame-pacing and BENCH lines are not stats lines
    assert!(text.lines().filter(|l| l.contains("frame pacing") || l.contains("BENCH_")).all(|l| !is_stats_line(l)));
}

#[test]
fn the_7933009_run_reaches_the_world_and_ready_from_its_stats_line() {
    let crit = NavCriteria::from_navigation(&navigation());
    let lines = stats_lines(&fixture());
    // the runner: frame log none, stats line watched; a 100 ms poll from the window (00:00:05)
    let mut nav = NavDetectors::new(&crit, false, true);
    let (mut i, mut now) = (0, 5.0);
    let (mut world, mut ready) = (None, None);
    while now < 240.0 && ready.is_none() {
        while i < lines.len() && lines[i].0 <= now {
            let (t, d, ms, mk) = lines[i];
            nav.stats_line(t, d, ms, mk);
            i += 1;
        }
        assert_eq!(nav.world_fallback(&crit, now - 5.0), WorldFallback::Wait, "a log with draw counts never falls back");
        if let Some((w, r, name, _)) = nav.source() {
            assert_eq!(name, "stats line");
            if world.is_none() {
                world = w.map(|w| (w, now));
            }
            ready = r;
        }
        now += 0.1;
    }
    let (wt, seen) = world.expect("world entry detected");
    assert!((wt - 62.394).abs() < 1e-6, "world from the first line with 1000+ draws: {wt}");
    assert!(seen > wt + 15.0 && seen < wt + 25.0, "detected after the 15 s hold: {seen}");
    let rt = ready.expect("ready detected");
    // the first lines without pipelines being made are at 134.7 and 140.2 (10 s compile quiet)
    assert!((140.0..=160.0).contains(&rt), "ready once nothing is made and the frame time holds: {rt}");
}

#[test]
fn a_silent_log_falls_back_to_the_window_title() {
    let crit = NavCriteria::from_navigation(&navigation());
    assert_eq!((crit.fallback_s, crit.fixed_wait_s), (90.0, 240.0));
    // the same run, its log unread: the title's counts every second (as 7933009 writes them)
    let lines = stats_lines(&fixture());
    let mut nav = NavDetectors::new(&crit, false, true);
    let start = 5.0;
    let mut t = start;
    let mut decided = None;
    while t < 240.0 {
        // the title shows the newest 1 s count; the 5 s lines stand in for it here
        if let Some(l) = lines.iter().rev().find(|l| l.0 <= t) {
            let title = format!("Americas | Victory {:.0} fps {:.1} ms/frame {:.0} draws/frame", 1000.0 / l.2, l.2, l.1);
            let s = parse_title_stats(&title).unwrap();
            nav.window_title(t, s.draws, s.ms);
        }
        match nav.world_fallback(&crit, t - start) {
            WorldFallback::Wait => assert!(t - start < 90.0 || decided.is_some()),
            WorldFallback::WindowTitle => {
                if decided.is_none() {
                    decided = Some(t);
                    nav.use_window_title();
                }
            }
            other => panic!("{other:?} with a title that has draw counts"),
        }
        if nav.source().is_some_and(|s| s.1.is_some()) {
            break;
        }
        t += 1.0;
    }
    assert_eq!(decided, Some(95.0), "the title takes over 90 s into the wait");
    let (w, r, name, _) = nav.source().unwrap();
    assert_eq!(name, WINDOW_TITLE);
    // the readings kept from before the fallback count: the world began at 62.4 (its 1000+ draws)
    let w = w.unwrap();
    assert!((62.0..=64.0).contains(&w), "world from the title's readings: {w}");
    // the title has no pipelines-being-made count: its ready is the draw, frame-time and settle
    // rules only (30 s after the last frame over 1 s, the 5440 ms average shown 63-67), earlier
    // than the stats line's 140.2 (hence the READY_FROM_WINDOW_TITLE warning)
    let r = r.expect("ready from the title");
    assert!(r >= 67.0 + 30.0 && r < 140.0, "ready from the title: {r}");
    assert!(nav.latest_draws().is_some_and(|d| d > 1000.0));
}

#[test]
fn no_draw_count_anywhere_ends_in_the_fixed_wait() {
    let crit = NavCriteria::from_navigation(&navigation());
    let nav = NavDetectors::new(&crit, false, true);
    assert_eq!(nav.world_fallback(&crit, 30.0), WorldFallback::Wait);
    assert_eq!(nav.world_fallback(&crit, 90.0), WorldFallback::Missing);
    assert_eq!(nav.world_fallback(&crit, 239.9), WorldFallback::Missing);
    assert_eq!(nav.world_fallback(&crit, 240.0), WorldFallback::FixedWait);
    // one stats line, however late: the log works, the wait goes on as ever
    let mut nav = NavDetectors::new(&crit, false, true);
    nav.stats_line(100.0, 3.0, 33.3, Some(5));
    assert_eq!(nav.world_fallback(&crit, 500.0), WorldFallback::Wait);
    // a scenario that turns it off
    let mut off = navigation();
    off["world_signal_fallback_s"] = serde_json::json!(0.0);
    let c = NavCriteria::from_navigation(&off);
    assert_eq!(NavDetectors::new(&c, false, true).world_fallback(&c, 1e6), WorldFallback::Wait);
}

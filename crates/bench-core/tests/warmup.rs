// SPDX-License-Identifier: GPL-3.0-or-later
//! The warm-up progress on a recorded stats series: the stats lines of Run 12's warm-up pass
//! (longroad `87feabe`, 2026-12-04, run folder
//! `analysis/automation/runs/20261204-050601-gtavibench-longroad/tool-run/…-warmup/play-log.log`):
//! 1211 pipelines being made at the first world frame (04:07:50.225), drained to 0 by 04:10:20;
//! the route ran from t0 (04:08:14.004) to 04:12:00.006.

use bench_core::{framelogs, warmprog::WarmEstimator};

const WORLD: f64 = 1796357270.225131;
const T0: f64 = 1796357294.0043175;
const END: f64 = 1796357520.0064125;

#[test]
fn recorded_stats_give_an_honest_progress_and_time_left() {
    let text = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/warmup/longroad-run12-warmup-stats.log")).unwrap();
    let mut e = WarmEstimator::new(true);
    e.start(WORLD);
    let route_len = END - T0;
    let mut seen = vec![];
    for line in text.lines() {
        let (Some(t), Some(h)) = (framelogs::log_time(line, None), framelogs::parse_stats_line(line)) else { continue };
        e.stats_line(t, h.making);
        if t < WORLD {
            continue;
        }
        let p = e.progress(t, t - T0, route_len, false);
        seen.push((t, h.making, p));
    }
    // lines before the first world frame are not counted
    assert!(seen.len() >= 60, "{}", seen.len());
    // the first count (1211 being made) gives no rate: estimating, never a made-up number
    let (t, mk, p) = &seen[0];
    assert_eq!(*mk, Some(1211), "{t}");
    assert_eq!(p.left_s, None);
    assert_eq!(p.queue, Some(1211.0));
    // once the queue has gone down for 8 s or more: a rate and a time left, never less than the route left
    let known: Vec<_> = seen.iter().filter(|s| s.2.left_s.is_some()).collect();
    assert!(known.first().unwrap().0 - WORLD < 20.0, "a rate within 20 s of the first world frame");
    for (t, _, p) in &known {
        let route_left = (END - t).clamp(0.0, route_len);
        assert!(p.left_s.unwrap() >= route_left - 1e-9, "{t}: {p:?}");
        assert!((0.0..=1.0).contains(&p.fraction), "{p:?}");
    }
    // mid-drain (04:09:34, 483 being made): the rate is the queue's recent fall, a few per second
    let mid = seen.iter().find(|s| s.1 == Some(483)).unwrap();
    let r = mid.2.rate_per_s.unwrap();
    assert!((2.0..40.0).contains(&r), "{r}");
    // drained (0 being made) before the route's end: the time left is the route's
    let drained = seen.iter().find(|s| s.0 > T0 + 130.0 && s.1 == Some(0)).unwrap();
    assert!((drained.2.left_s.unwrap() - (END - drained.0)).abs() < 1e-6);
    // the route's end with an empty queue: done
    let p = e.progress(END, END - T0, route_len, true);
    assert_eq!(p.left_s, Some(0.0));
    assert_eq!(p.fraction, 1.0);
    // the report's record
    let s = e.summary(END, route_len, Some(0.0), Some(true));
    assert_eq!(s["status"], "measured");
    assert!((s["duration_s"].as_f64().unwrap() - (END - WORLD)).abs() < 1e-3);
    assert_eq!(s["compiles"]["max_being_made"], 1211.0);
    assert_eq!(s["compiles"]["source"], "stats line: pipelines being made");
    assert_eq!(s["compiles"]["made_total"]["status"], "not_measured");
    assert!(s["compiles"]["samples_with_compiles"].as_u64().unwrap() >= 20);
    for (t, mk, p) in seen.iter().take(30) {
        println!("{:.1} {:?} left {:?} frac {:.3} rate {:?}", t - WORLD, mk, p.left_s.map(|l| l.round()), p.fraction, p.rate_per_s);
    }
}

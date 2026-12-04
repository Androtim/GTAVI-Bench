// SPDX-License-Identifier: GPL-3.0-or-later
//! The warm-up's time left on recorded series (owner, 2026-12-04: the estimate went "from 9min to
//! 15 to 30 to 1h to 17min to 25min to 5min"; "you need to work on a good estimation"; "even
//! clamping the numbers might be a good idea honestly").
//!
//! - Run 12's warm-up pass stats lines (longroad `87feabe`, 2026-12-04, run folder
//!   `analysis/automation/runs/20261204-050601-gtavibench-longroad/tool-run/…-warmup/play-log.log`):
//!   1211 pipelines being made at the first world frame (04:07:50.225), drained to 0 by 04:10:20;
//!   ready at 04:08:08.078; the route ran from t0 (04:08:14.004) to 04:12:00.006.
//! - The owner's own Darner warm-up (`8a7ff4c`, 2026-12-04, run folder
//!   `20261204-102359-darner-standard-portwatch-warmup`): its frames.csv's `pipe_queued` (the
//!   pipelines waiting) and `pipe_made` (made in that frame), per second (`darner-20261204-warmup.csv`).
//!   About 1900 waiting at the first world frame, still 1158 at 300 s, then 0 by 320 s; ready at
//!   368.1 s, the camera setup took 45 s. The frames stop at 466 s (the run went no further), so
//!   the replay continues with rows of no compiles (the queue had been empty since 320 s) and the
//!   300 s timeline after the camera setup: the warm-up ends at 713.1 s. On this run the first
//!   version showed 12, 15, 22, 13, 20, 43, 30, 36, 16, 23 and 5 min (a Python replay of it).

use bench_core::warmprog::{WarmEstimator, WarmClock};
use bench_core::warmstats::{Basis, Expectation, WarmStats};
use bench_core::framelogs;

const WORLD: f64 = 1796357270.225131;
const READY: f64 = 1796357288.078371;
const T0: f64 = 1796357294.0043175;
const END: f64 = 1796357520.0064125;

#[test]
fn recorded_stats_give_a_steady_time_left() {
    let text = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/warmup/longroad-run12-warmup-stats.log")).unwrap();
    let mut e = WarmEstimator::new(true).with_expectation(Expectation::default());
    e.drain_cap_s = Some(300.0);
    e.start(WORLD);
    let route_len = END - T0;
    let mut seen = vec![];
    for line in text.lines() {
        let (Some(t), Some(h)) = (framelogs::log_time(line, None), framelogs::parse_stats_line(line)) else { continue };
        e.stats_line(t, h.making);
        if t < WORLD || t > END {
            continue;
        }
        if t >= READY {
            e.ready(READY);
        }
        let p = e.progress(t, t - T0, route_len, false);
        seen.push((t, h.making, p));
    }
    assert!(seen.len() >= 40, "{}", seen.len());
    // a first warm-up: the shipped default from the first world frame, labelled as such
    let (_, mk, p) = &seen[0];
    assert_eq!(*mk, Some(1211));
    assert_eq!(p.queue, Some(1211.0));
    assert_eq!(p.basis, Basis::Default);
    assert!((p.left_s.unwrap() - Expectation::default().total_s(route_len)).abs() < 1.0, "{p:?}");
    let mut last_fraction = 0.0;
    for w in seen.windows(2) {
        let ((ta, _, a), (tb, _, b)) = (&w[0], &w[1]);
        let (la, lb) = (a.left_s.unwrap(), b.left_s.unwrap());
        // never less than the route still to play
        assert!(lb >= (END - tb).clamp(0.0, route_len) - 1e-6, "{tb}: {b:?}");
        // steady: after the first minute, within 15 % of the clock's countdown per line (~5 s)
        if ta - WORLD >= 60.0 {
            assert!((lb - (la - (tb - ta))).abs() <= 0.15 * la, "{}: {la} then {lb}", tb - WORLD);
        }
        // never more than 1 min per 30 s up
        assert!(lb - la <= WarmClock::RISE * (tb - ta) + 1e-6, "{}: {la} then {lb}", tb - WORLD);
        assert!(b.fraction >= last_fraction && (0.0..=1.0).contains(&b.fraction), "{b:?}");
        last_fraction = b.fraction;
    }
    // mid-drain (04:09:34, 483 being made): a robust rate, a few per second
    let mid = seen.iter().find(|s| s.1 == Some(483)).unwrap();
    let r = mid.2.rate_per_s.unwrap();
    assert!((1.0..40.0).contains(&r), "{r}");
    // the route's end with an empty queue: done
    let p = e.progress(END, route_len, route_len, true);
    assert_eq!(p.left_s, Some(0.0));
    assert_eq!(p.fraction, 1.0);
    // the report's record
    let s = e.summary(END, route_len, Some(0.0), Some(true));
    assert_eq!(s["status"], "measured");
    assert!((s["duration_s"].as_f64().unwrap() - (END - WORLD)).abs() < 1e-3);
    assert!((s["settle_s"].as_f64().unwrap() - (READY - WORLD)).abs() < 1e-3);
    assert_eq!(s["compiles"]["max_being_made"], 1211.0);
    assert_eq!(s["compiles"]["source"], "stats line: pipelines being made");
    assert_eq!(s["compiles"]["made_total"]["status"], "not_measured");
    assert!(s["compiles"]["samples_with_compiles"].as_u64().unwrap() >= 20);
    assert_eq!(s["expected"]["basis"], "default");
}

const D_READY: f64 = 368.1;
const D_CAMERA: f64 = 45.0;
const D_TIMELINE: f64 = 300.0;
/// The route the runner gives the estimator: the pin offset (3 s) and the timeline.
const D_ROUTE: f64 = 303.0;
const D_END: f64 = D_READY + D_CAMERA + D_TIMELINE;

fn darner_rows() -> Vec<(f64, f64, f64)> {
    let text = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/warmup/darner-20261204-warmup.csv")).unwrap();
    text.lines()
        .filter(|l| !l.starts_with('#') && !l.starts_with("t_s"))
        .filter_map(|l| {
            let v: Vec<f64> = l.split(',').filter_map(|x| x.trim().parse().ok()).collect();
            (v.len() == 3).then(|| (v[0], v[1], v[2]))
        })
        .collect()
}

/// The Darner warm-up replayed the way the runner feeds it (4 updates a second): the rows, ready,
/// the route from ready, the drain after the route. (t, time left shown, progress), and the
/// estimator at the end.
fn replay_darner(expect: Expectation) -> (Vec<(f64, f64, f64)>, WarmEstimator) {
    let rows = darner_rows();
    let last = rows.last().unwrap().0;
    let mut e = WarmEstimator::new(false).with_expectation(expect);
    e.drain_cap_s = Some(300.0);
    e.start(0.0);
    let (mut i, mut synth, mut out) = (0, last + 1.0, vec![]);
    for step in 0.. {
        let t = step as f64 * 0.25;
        while i < rows.len() && rows[i].0 <= t {
            e.frame_counts(rows[i].0, Some(rows[i].1), Some(rows[i].2));
            i += 1;
        }
        // the frames after the recorded ones: no compiles (the queue was empty from 320 s)
        while synth <= t {
            e.frame_counts(synth, Some(0.0), Some(0.0));
            synth += 1.0;
        }
        if t >= D_READY {
            e.ready(D_READY);
        }
        let draining = t >= D_END;
        let done = if t < D_READY { 0.0 } else { (t - D_READY).min(D_ROUTE) };
        let p = e.progress(t, done, D_ROUTE, draining);
        out.push((t, p.left_s.unwrap(), p.fraction));
        if draining && p.left_s == Some(0.0) {
            break;
        }
        assert!(t < D_END + 60.0, "the drain never ended");
    }
    (out, e)
}

/// Every 10 s: the change from the clock's countdown (worst share of the value shown after the
/// first minute), the largest rise, and the worst error against the actual time left after `from`.
fn steadiness(out: &[(f64, f64, f64)], from: f64) -> (f64, f64, f64) {
    let steps: Vec<_> = out.iter().filter(|s| (s.0 % 10.0).abs() < 1e-9).collect();
    let (mut dev, mut rise, mut err) = (0.0_f64, 0.0_f64, 0.0_f64);
    for w in steps.windows(2) {
        let (a, b) = (w[0], w[1]);
        if a.0 >= 60.0 {
            dev = dev.max((b.1 - (a.1 - 10.0)).abs() / a.1.max(1.0));
        }
        rise = rise.max(b.1 - a.1);
    }
    for s in steps.iter().filter(|s| s.0 >= from) {
        err = err.max((s.1 - (D_END - s.0).max(0.0)).abs());
    }
    (dev, rise, err)
}

#[test]
fn the_owners_darner_warm_up_gets_a_steady_estimate_and_teaches_the_next() {
    // the first warm-up of this layer: the shipped default (200 s settle + the route + 60 s)
    let (out, e) = replay_darner(Expectation::default());
    assert_eq!(out[0].1, Expectation::default().total_s(D_ROUTE), "the first value is the expected length");
    let (dev, rise, err_after_ready) = steadiness(&out, D_READY);
    assert!(dev <= 0.15, "after the first minute, at most 15 % off the clock's countdown per 10 s: {dev}");
    assert!(rise <= 20.0 + 1e-6, "at most 1 min up per 30 s: {rise}");
    assert!(err_after_ready <= 45.0, "from ready, near the actual time left: {err_after_ready}");
    assert!(out.windows(2).all(|w| w[1].2 >= w[0].2), "progress never goes backwards");
    let end = out.last().unwrap();
    assert!((end.0 - D_END).abs() <= 0.5 && end.1 == 0.0 && end.2 == 1.0, "{end:?}");
    // per-frame counts summed: about 2179 pipelines made from the first world frame
    let made = e.summary(end.0, D_ROUTE, Some(0.0), Some(true))["compiles"]["made_total"].as_f64().unwrap();
    assert!((2000.0..2400.0).contains(&made), "{made}");
    // the warm-up is recorded, and the next one of this layer starts from it
    let rec = e.record("darner", end.0, D_ROUTE, Some(0.0), Some(true)).unwrap();
    assert!((rec.settle_s - D_READY).abs() < 1e-9 && (rec.duration_s - end.0).abs() < 1e-9, "{rec:?}");
    let mut stats = WarmStats::default();
    stats.add("1.0.2.1", "standard", rec);
    let expect = stats.expect("1.0.2.1", "standard", "darner");
    assert_eq!(expect.basis, Basis::ThisLayer);
    assert!((expect.total_s(D_ROUTE) - end.0).abs() < 1e-6);
    let (out2, _) = replay_darner(expect);
    assert!((out2[0].1 - D_END).abs() <= 1.0, "{:?}", out2[0]);
    let (dev2, rise2, err2) = steadiness(&out2, 0.0);
    assert!(dev2 <= 0.15 && rise2 <= 20.0 + 1e-6, "{dev2} {rise2}");
    assert!(err2 <= 0.15 * D_END, "learned: within 15 % of the warm-up's length all along: {err2}");
    // printed for the record: what is shown every minute (cargo test -- --nocapture)
    for (t, l, f) in out.iter().filter(|s| (s.0 % 60.0).abs() < 1e-9) {
        println!("first warm-up  t={t:4.0} s  shown {:5.1} min  actual {:5.1} min  {:3.0} %", l / 60.0, (D_END - t).max(0.0) / 60.0, f * 100.0);
    }
}

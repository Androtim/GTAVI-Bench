// SPDX-License-Identifier: GPL-3.0-or-later
//! Replay of run int1's streaming gates through `stream::SettleDetector` as the runner polls it
//! (every 250 ms, frames seen up to the poll). int1 (2026-12-04, landing13 VIctory, the standard
//! path): all 11 outdoor gates of rule 1 (every per-frame draw count within 5 % of the 4 s
//! window's median, no 100 ms frame, 60 s timeout) waited the full 60 s but the last, which
//! "settled" at 7.9 s on no data during a 15 s freeze.
//!
//! `tests/replay/int1.gates.csv.gz`: per gate (`segment`), the per-frame log rows from the gate's
//! start to +22 s: `t_ms` from the gate's start (frame log time aligned to host time from the
//! title_detected event; about 0.1 s), `frame_ms`, `draws`. Measurements only.
//!
//! Rule 2 on these data (1 s draw averages within 15 % over 3 s, trend 7.5 %, one isolated
//! hitch, 20 s timeout): 10 gates settle in 4.75-10.5 s (67 s for the 10, 6.7 s on average; 87 s
//! for all 11 with the timeout, against 11 x 60 s); city-night-aerial (a 15 s freeze, then 100-280
//! ms frames every second) times out at 20 s.
//! city-centre-intersection settles at 6.25 s on a low plateau (about 2000 draws) before its
//! streaming starts at 8 s; its 10 s settle segment still covers it (measured from 16 s).

use bench_core::stream::{SettleDetector, SettleParams, Verdict};
use std::io::Read;
use std::path::Path;

/// (segment, rows (t s, frame ms, draws)) in file order.
fn load() -> Vec<(String, Vec<(f64, f64, f64)>)> {
    let mut text = String::new();
    let f = std::fs::File::open(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/replay/int1.gates.csv.gz")).unwrap();
    flate2::read::GzDecoder::new(f).read_to_string(&mut text).unwrap();
    let mut gates: Vec<(String, Vec<(f64, f64, f64)>)> = vec![];
    for l in text.lines().skip(1) {
        let c: Vec<&str> = l.split(',').collect();
        let row = (c[1].parse::<f64>().unwrap() / 1000.0, c[2].parse().unwrap(), c[3].parse().unwrap());
        match gates.last_mut() {
            Some(g) if g.0 == c[0] => g.1.push(row),
            _ => gates.push((c[0].to_string(), vec![row])),
        }
    }
    gates
}

/// The runner's loop: poll every 250 ms, feed the frames seen by then, ask for the verdict.
fn replay(rows: &[(f64, f64, f64)], p: SettleParams) -> (Verdict, Option<String>) {
    let mut d = SettleDetector::new(p, 0.0);
    d.expect_frame_log(true);
    let mut next = 0;
    let mut k = 1;
    loop {
        let now = k as f64 * 0.25;
        while next < rows.len() && rows[next].0 <= now {
            d.frame(rows[next].0, Some(rows[next].2), Some(rows[next].1));
            next += 1;
        }
        match d.verdict(now) {
            Verdict::Waiting(_) => k += 1,
            v => return (v, d.settled_by.clone()),
        }
    }
}

#[test]
fn int1_gates_settle_well_before_the_timeout() {
    let gates = load();
    assert_eq!(gates.len(), 11);
    let mut settled: Vec<(String, f64)> = vec![];
    let mut timed_out: Vec<String> = vec![];
    for (seg, rows) in &gates {
        match replay(rows, SettleParams::default()) {
            (Verdict::Settled(t), by) => {
                assert!(by.as_deref().is_some_and(|b| b.starts_with("draws steady")), "{seg}: {by:?}");
                settled.push((seg.clone(), t));
            }
            (Verdict::TimedOut(t), _) => {
                assert_eq!(t, 20.0);
                timed_out.push(seg.clone());
            }
            (v, _) => panic!("{seg}: {v:?}"),
        }
    }
    eprintln!("settled {settled:?}, timed out {timed_out:?}");
    // the freeze is not settled
    assert_eq!(timed_out, vec!["city-night-aerial-settle".to_string()]);
    // the others between 4.75 s and 10.5 s (a 0.25 s margin either side for float rounding)
    for (seg, t) in &settled {
        assert!((4.5..=10.75).contains(t), "{seg} settled at {t}");
    }
    let total: f64 = settled.iter().map(|s| s.1).sum();
    assert!((60.0..=75.0).contains(&total), "{total}");
    // most gates within 8 s
    assert!(settled.iter().filter(|s| s.1 <= 8.0).count() >= 7, "{settled:?}");
}

#[test]
fn int1_at_10_percent_settles_about_as_fast() {
    // the owner's other figure ("10% variation is fine, maybe even 15"): same outcome on int1
    let p = SettleParams { draws_tol: 0.10, ..Default::default() };
    let n = load().iter().filter(|(_, rows)| matches!(replay(rows, p).0, Verdict::Settled(t) if t <= 10.75)).count();
    assert_eq!(n, 10);
}

#[test]
fn int1_with_rule_1_figures_on_averages_still_settles() {
    // the old parameters on the old reading of them would need every frame within 5 %; with
    // averaged bins and 5 %, 4 s, no hitch allowed and 60 s the gates still settle much sooner:
    // the per-frame band, not the tolerance, was what kept rule 1 waiting
    let p = SettleParams { draws_tol: 0.05, window_s: 4.0, hitches_allowed: 0, timeout_s: 60.0, ..Default::default() };
    let n = load().iter().filter(|(_, rows)| matches!(replay(rows, p).0, Verdict::Settled(t) if t <= 20.0)).count();
    assert!(n >= 8, "{n}");
}

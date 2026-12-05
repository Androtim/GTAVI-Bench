// SPDX-License-Identifier: GPL-3.0-or-later
//! Frame-time statistics with fixed, documented definitions (`gtavi-bench/stats/1`), ported from
//! `gtavi_bench/stats.py`. Exact per-frame statistics, approximate statistics reconstructed from
//! per-second summary lines, sampled-series median/peak, and framegen (rendered vs
//! displayed) counts.

use crate::pyfmt::{median, round};
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};

pub const STATS_DEFINITIONS: &str = "gtavi-bench/stats/1";
pub const HITCH_THRESHOLDS_MS: [u32; 4] = [50, 100, 250, 1000];
pub const STUTTER_WINDOW: usize = 30;
pub const STUTTER_RATIO: f64 = 2.0;
pub const STUTTER_MIN_EXCESS_MS: f64 = 8.0;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Hitch {
    pub count: Option<u64>,
    pub bound: String,
    pub time_s: Option<f64>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Stutter {
    pub definition: String,
    pub count: Option<u64>,
    pub per_minute: Option<f64>,
    pub excess_time_share_pct: Option<f64>,
}

/// The `frame_time` block of a report (segment, shot or run).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct FrameStats {
    pub definitions: String,
    pub method: String,
    pub frames: u64,
    pub duration_s: Option<f64>,
    pub mean_ms: Option<f64>,
    pub median_ms: Option<f64>,
    pub min_ms: Option<f64>,
    pub max_ms: Option<f64>,
    pub p1_ms: Option<f64>,
    pub p5_ms: Option<f64>,
    pub p95_ms: Option<f64>,
    pub p99_ms: Option<f64>,
    pub p99_9_ms: Option<f64>,
    pub mean_fps: Option<f64>,
    pub low_1pct_fps: Option<f64>,
    pub low_0_1pct_fps: Option<f64>,
    pub jitter_ms: Option<f64>,
    pub hitches: IndexMap<String, Hitch>,
    pub stutter: Stutter,
    pub approximate_fields: Vec<String>,
    pub unavailable_fields: Vec<String>,
}

/// Hyndman and Fan type 7 (numpy default). `sorted` ascending, non-empty; q in [0, 1].
pub fn percentile(sorted: &[f64], q: f64) -> f64 {
    assert!(!sorted.is_empty(), "percentile of an empty series");
    let h = (sorted.len() - 1) as f64 * q;
    let lo = h.floor() as usize;
    let hi = (lo + 1).min(sorted.len() - 1);
    sorted[lo] + (h - lo as f64) * (sorted[hi] - sorted[lo])
}

/// Average frame rate over the slowest `share` of frames.
pub fn low_fps(sorted: &[f64], share: f64) -> f64 {
    let k = ((sorted.len() as f64 * share - 1e-9).ceil() as usize).max(1);
    let worst = &sorted[sorted.len() - k..];
    1000.0 * k as f64 / worst.iter().sum::<f64>()
}

/// (index, excess ms) of stutter frames (definition stutter/1).
pub fn stutter_events(f: &[f64]) -> Vec<(usize, f64)> {
    let mut out = vec![];
    for i in 1..f.len() {
        let m = median(&f[i.saturating_sub(STUTTER_WINDOW)..i]);
        if f[i] >= STUTTER_RATIO * m && f[i] - m >= STUTTER_MIN_EXCESS_MS {
            out.push((i, f[i] - m));
        }
    }
    out
}

fn r3(x: f64) -> Option<f64> {
    Some(round(x, 3))
}

fn psum(v: &[f64]) -> f64 {
    crate::pyfmt::pysum(v.iter().copied())
}

pub fn frame_stats(frame_ms: &[f64]) -> FrameStats {
    let f = frame_ms;
    if f.is_empty() {
        return empty_stats("exact_per_frame");
    }
    let mut s = f.to_vec();
    s.sort_by(|a, b| a.total_cmp(b));
    let total = psum(f);
    let n = f.len();
    let st = stutter_events(f);
    let mut hitches = IndexMap::new();
    for t in HITCH_THRESHOLDS_MS {
        let over: Vec<f64> = f.iter().copied().filter(|x| *x >= t as f64).collect();
        hitches.insert(format!("ge_{t}ms"), Hitch { count: Some(over.len() as u64), bound: "exact".into(), time_s: r3(psum(&over) / 1000.0) });
    }
    let jitter = if n > 1 {
        let d: Vec<f64> = f.windows(2).map(|w| (w[1] - w[0]).abs()).collect();
        r3(psum(&d) / (n - 1) as f64)
    } else {
        None
    };
    let exc: Vec<f64> = st.iter().map(|x| x.1).collect();
    FrameStats {
        definitions: STATS_DEFINITIONS.into(),
        method: "exact_per_frame".into(),
        frames: n as u64,
        duration_s: r3(total / 1000.0),
        mean_ms: r3(total / n as f64),
        median_ms: r3(percentile(&s, 0.5)),
        min_ms: r3(s[0]),
        max_ms: r3(s[n - 1]),
        p1_ms: r3(percentile(&s, 0.01)),
        p5_ms: r3(percentile(&s, 0.05)),
        p95_ms: r3(percentile(&s, 0.95)),
        p99_ms: r3(percentile(&s, 0.99)),
        p99_9_ms: r3(percentile(&s, 0.999)),
        mean_fps: r3(1000.0 * n as f64 / total),
        low_1pct_fps: r3(low_fps(&s, 0.01)),
        low_0_1pct_fps: r3(low_fps(&s, 0.001)),
        jitter_ms: jitter,
        hitches,
        stutter: Stutter {
            definition: "stutter/1".into(),
            count: Some(st.len() as u64),
            per_minute: r3(st.len() as f64 / (total / 60000.0)),
            excess_time_share_pct: r3(100.0 * psum(&exc) / total),
        },
        approximate_fields: vec![],
        unavailable_fields: vec![],
    }
}

const STAT_FIELDS: [&str; 14] = ["duration_s", "mean_ms", "median_ms", "min_ms", "max_ms", "p1_ms", "p5_ms", "p95_ms", "p99_ms",
    "p99_9_ms", "mean_fps", "low_1pct_fps", "low_0_1pct_fps", "jitter_ms"];

pub fn empty_stats(method: &str) -> FrameStats {
    let mut hitches = IndexMap::new();
    for t in HITCH_THRESHOLDS_MS {
        hitches.insert(format!("ge_{t}ms"), Hitch { count: None, bound: "unavailable".into(), time_s: None });
    }
    let mut unavailable: Vec<String> = STAT_FIELDS.iter().map(|s| s.to_string()).collect();
    unavailable.push("hitches".into());
    unavailable.push("stutter".into());
    FrameStats {
        definitions: STATS_DEFINITIONS.into(), method: method.into(), frames: 0,
        duration_s: None, mean_ms: None, median_ms: None, min_ms: None, max_ms: None, p1_ms: None, p5_ms: None,
        p95_ms: None, p99_ms: None, p99_9_ms: None, mean_fps: None, low_1pct_fps: None, low_0_1pct_fps: None, jitter_ms: None,
        hitches,
        stutter: Stutter { definition: "stutter/1".into(), count: None, per_minute: None, excess_time_share_pct: None },
        approximate_fields: vec![], unavailable_fields: unavailable,
    }
}

/// One per-second summary line of the port's log, plus the span it covers.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct SummaryLine {
    pub t_end: f64,
    pub span_s: f64,
    pub frames: u64,
    pub median_ms: f64,
    pub p95_ms: f64,
    pub p99_ms: f64,
    pub longest_ms: f64,
    pub over_50: u64,
    pub over_100: u64,
    /// 1.0.19: this is the part of a line that straddles a boundary whose slow-frame marks (its
    /// `over_50` / `over_100` and its one certain frame at or over 250 / 1000 ms) are counted in
    /// another part (the part with the largest overlap): a slow average counts once in a run, not
    /// once per shot it overlaps. Its `over_*` are 0; the lower bounds take only its half of frames.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub marks_elsewhere: bool,
}

fn reconstruct(l: &SummaryLine) -> Vec<f64> {
    let pts = [(0.0, l.median_ms), (0.5, l.median_ms), (0.95, l.p95_ms), (0.99, l.p99_ms), (1.0, l.longest_ms)];
    let mut out = vec![];
    for j in 0..l.frames {
        let q = (j as f64 + 0.5) / l.frames as f64;
        for w in pts.windows(2) {
            let ((q0, v0), (q1, v1)) = (w[0], w[1]);
            if q <= q1 {
                out.push(v0 + (v1 - v0) * if q1 > q0 { (q - q0) / (q1 - q0) } else { 0.0 });
                break;
            }
        }
    }
    if let Some(last) = out.last_mut() {
        *last = l.longest_ms;
    }
    out
}

/// Approximate statistics over per-second summary lines.
pub fn summary_stats(lines: &[SummaryLine]) -> FrameStats {
    let lines: Vec<&SummaryLine> = lines.iter().filter(|l| l.frames > 0).collect();
    if lines.is_empty() {
        return empty_stats("approx_per_second_summary");
    }
    let frames: u64 = lines.iter().map(|l| l.frames).sum();
    let duration = psum(&lines.iter().map(|l| l.span_s).collect::<Vec<_>>());
    let mut pseudo: Vec<f64> = lines.iter().flat_map(|l| reconstruct(l)).collect();
    pseudo.sort_by(|a, b| a.total_cmp(b));
    let lower_bound = |t: f64| -> u64 {
        let mut n = 0u64;
        for l in &lines {
            if l.marks_elsewhere {
                // the certain frame is counted with the part that holds the marks
                if l.median_ms >= t {
                    n += l.frames / 2;
                }
            } else if l.longest_ms >= t {
                n += 1;
                if l.median_ms >= t && l.frames > 1 {
                    n += (l.frames + 1) / 2 - 1;
                }
            }
        }
        n
    };
    let mut hitches = IndexMap::new();
    hitches.insert("ge_50ms".into(), Hitch { count: Some(lines.iter().map(|l| l.over_50).sum()), bound: "exact_strictly_greater".into(), time_s: None });
    hitches.insert("ge_100ms".into(), Hitch { count: Some(lines.iter().map(|l| l.over_100).sum()), bound: "exact_strictly_greater".into(), time_s: None });
    hitches.insert("ge_250ms".into(), Hitch { count: Some(lower_bound(250.0)), bound: "lower_bound".into(), time_s: None });
    hitches.insert("ge_1000ms".into(), Hitch { count: Some(lower_bound(1000.0)), bound: "lower_bound".into(), time_s: None });
    let sv = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    FrameStats {
        definitions: STATS_DEFINITIONS.into(),
        method: "approx_per_second_summary".into(),
        frames,
        duration_s: r3(duration),
        mean_ms: r3(1000.0 * duration / frames as f64),
        median_ms: r3(percentile(&pseudo, 0.5)),
        min_ms: None,
        max_ms: r3(lines.iter().map(|l| l.longest_ms).fold(f64::MIN, f64::max)),
        p1_ms: None,
        p5_ms: None,
        p95_ms: r3(percentile(&pseudo, 0.95)),
        p99_ms: r3(percentile(&pseudo, 0.99)),
        p99_9_ms: r3(percentile(&pseudo, 0.999)),
        mean_fps: r3(frames as f64 / duration),
        low_1pct_fps: r3(low_fps(&pseudo, 0.01)),
        low_0_1pct_fps: r3(low_fps(&pseudo, 0.001)),
        jitter_ms: None,
        hitches,
        stutter: Stutter { definition: "stutter/1".into(), count: None, per_minute: None, excess_time_share_pct: None },
        approximate_fields: sv(&["mean_ms", "median_ms", "p95_ms", "p99_ms", "p99_9_ms", "mean_fps", "low_1pct_fps", "low_0_1pct_fps"]),
        unavailable_fields: sv(&["min_ms", "p1_ms", "p5_ms", "jitter_ms", "stutter", "hitches.ge_50ms.time_s", "hitches.ge_100ms.time_s",
            "hitches.ge_250ms.time_s", "hitches.ge_1000ms.time_s"]),
    }
}

/// Defect 31: a port that logs no per-second `frame times:` lines (HITMAN-V7, ReVIctory, Leonida)
/// still logs its stats line every few seconds (`<fps> fps, <ms> ms/frame`), the line readiness
/// reads. Each stats line `(t, fps, ms)` becomes a summary line over the span since the previous
/// one, with every frame at the interval's mean: percentiles collapse to the mean, the longest
/// frame is at least the mean, and one frame over 50 / 100 ms is certain only when the mean is
/// over it. `mark_averaged` labels statistics built from these lines.
pub fn summary_from_averages(pts: &[(f64, f64, f64)]) -> Vec<SummaryLine> {
    pts.windows(2)
        .filter_map(|w| {
            let ((t0, ..), (t, fps, ms)) = (w[0], w[1]);
            let span = t - t0;
            if !(span > 0.0) || !(ms > 0.0) {
                return None;
            }
            let n = if fps > 0.0 { (fps * span).round() } else { (span * 1000.0 / ms).round() };
            Some(SummaryLine { t_end: t, span_s: span, frames: (n as u64).max(1), median_ms: ms, p95_ms: ms, p99_ms: ms, longest_ms: ms,
                               over_50: u64::from(ms > 50.0), over_100: u64::from(ms > 100.0), marks_elsewhere: false })
        })
        .collect()
}

pub const AVERAGED_METHOD: &str = "approx_stats_line_average";

/// Statistics from `summary_from_averages` lines: every value is an estimate from interval means.
pub fn mark_averaged(st: &mut FrameStats) {
    st.method = AVERAGED_METHOD.into();
    for h in st.hitches.values_mut() {
        if h.count.is_some() {
            h.bound = "estimate".into();
        }
    }
    if st.frames > 0 && !st.approximate_fields.iter().any(|f| f == "max_ms") {
        st.approximate_fields.push("max_ms".into());
    }
}

/// median / peak / samples of a sampled series (memory, CPU).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct SeriesStat {
    pub status: String,
    pub median: Option<f64>,
    pub peak: Option<f64>,
    pub samples: u64,
}

pub fn series_stat(v: &[f64], nd: usize) -> SeriesStat {
    if v.is_empty() {
        return SeriesStat { status: "not_measured".into(), median: None, peak: None, samples: 0 };
    }
    SeriesStat {
        status: "measured".into(),
        median: Some(round(median(v), nd)),
        peak: Some(round(v.iter().copied().fold(f64::MIN, f64::max), nd)),
        samples: v.len() as u64,
    }
}

/// Framegen: rendered frames (the title's own) vs displayed frames (presented, including
/// generated ones). Not in the Python implementation (it has no framegen counters yet);
/// added for the port per DESIGN.md's FG reporting. `None` series are "not measured".
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct FramegenStats {
    pub rendered: FrameStats,
    pub displayed: FrameStats,
    pub rendered_frames: u64,
    pub displayed_frames: u64,
    pub generated_frames: Option<u64>,
    /// displayed / rendered (2.0 for "2x" framegen working as intended)
    pub ratio: Option<f64>,
}

pub fn framegen_stats(rendered_ms: &[f64], displayed_ms: &[f64]) -> FramegenStats {
    let r = frame_stats(rendered_ms);
    let d = frame_stats(displayed_ms);
    let (rn, dn) = (rendered_ms.len() as u64, displayed_ms.len() as u64);
    FramegenStats {
        rendered: r,
        displayed: d,
        rendered_frames: rn,
        displayed_frames: dn,
        generated_frames: if rn > 0 { Some(dn.saturating_sub(rn)) } else { None },
        ratio: if rn > 0 { Some(round(dn as f64 / rn as f64, 3)) } else { None },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 1.0.19: a NaN that reaches the statistics (the readers keep only finite times above 0 now)
    /// no longer panics the sort.
    #[test]
    fn a_nan_frame_time_does_not_panic_the_sort() {
        let st = frame_stats(&[16.7, f64::NAN, 17.0, 33.0]);
        assert_eq!(st.frames, 4);
        let line = SummaryLine { t_end: 1.0, span_s: 1.0, frames: 3, median_ms: f64::NAN, p95_ms: 20.0, p99_ms: 20.0, longest_ms: 20.0,
                                 over_50: 0, over_100: 0, marks_elsewhere: false };
        let _ = summary_stats(&[line]);
        let _ = crate::pyfmt::median(&[3.0, f64::NAN, 1.0]);
    }
}

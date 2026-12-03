// SPDX-License-Identifier: GPL-3.0-or-later
//! Readers for the per-frame logs layers write (text in, `(epoch seconds, frame ms)` out) and the
//! 5 s stats line parser (fps, ms/frame, draws/frame, pipelines "being made").

use serde::{Deserialize, Serialize};
use std::sync::OnceLock;

fn re(cell: &'static OnceLock<regex::Regex>, pat: &str) -> &'static regex::Regex {
    cell.get_or_init(|| regex::Regex::new(pat).unwrap())
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct StatsLine {
    pub fps: f64,
    pub ms: f64,
    pub draws: f64,
    /// pipelines being made at that moment, where the layer prints it
    pub making: Option<i64>,
}

/// The 5 s average line of every VIctory-derived layer.
pub fn parse_stats_line(line: &str) -> Option<StatsLine> {
    static A: OnceLock<regex::Regex> = OnceLock::new();
    static B: OnceLock<regex::Regex> = OnceLock::new();
    let m = re(&A, r"(?:^|[\s:])([\d.]+) fps, ([\d.]+) ms/frame.*?([\d.]+) draws/frame").captures(line)?;
    let p = |i: usize| m[i].parse::<f64>().ok();
    let mut out = StatsLine { fps: p(1)?, ms: p(2)?, draws: p(3)?, making: None };
    if let Some(b) = re(&B, r"dropped ([\d.]+) draws or dispatches \((\d+) being made\)").captures(line) {
        out.making = b[2].parse().ok();
    }
    Some(out)
}

fn pyfloat(s: &str) -> Option<f64> {
    s.trim().parse().ok()
}

/// `csv-header`: frame time from `columns.frame_ms`; time from `columns.epoch_us` (exact) or
/// `columns.elapsed_ms` + `origin_s`.
pub fn read_csv_header(text: &str, frame_ms_col: &str, epoch_us_col: Option<&str>, elapsed_col: &str, origin_s: Option<f64>)
    -> Result<Vec<(f64, f64)>, String> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut rdr = csv::ReaderBuilder::new().flexible(true).from_reader(text.as_bytes());
    let headers = rdr.headers().map_err(|e| e.to_string())?.clone();
    let idx = |name: &str| headers.iter().position(|h| h == name);
    let (ms_i, ep_i, el_i) = (idx(frame_ms_col), epoch_us_col.and_then(idx), idx(elapsed_col));
    let mut out = vec![];
    for r in rdr.records() {
        let r = r.map_err(|e| e.to_string())?;
        let get = |i: Option<usize>| i.and_then(|i| r.get(i)).filter(|s| !s.is_empty());
        let Some(ms) = get(ms_i) else { continue };
        let ms = pyfloat(ms).ok_or("bad frame_ms")?;
        let t = if let Some(e) = get(ep_i) {
            e.trim().parse::<i64>().map_err(|e| e.to_string())? as f64 / 1e6
        } else if let (Some(o), Some(el)) = (origin_s, get(el_i)) {
            o + pyfloat(el).ok_or("bad elapsed_ms")? / 1000.0
        } else {
            return Err(format!("no {} column and no frames_epoch_origin_s to place {elapsed_col}", epoch_us_col.unwrap_or("epoch")));
        };
        out.push((t, ms));
    }
    Ok(out)
}

/// `frame-epoch-us`: lines `<frame> <microseconds since 1970>`.
pub fn read_frame_epoch_us(text: &str) -> Vec<(f64, f64)> {
    let mut out = vec![];
    let mut prev: Option<i64> = None;
    for line in text.lines() {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() != 2 || !parts.iter().all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit())) {
            continue;
        }
        let us: i64 = parts[1].parse().unwrap_or(0);
        if let Some(p) = prev {
            if us > p {
                out.push((us as f64 / 1e6, (us - p) as f64 / 1000.0));
            }
        }
        prev = Some(us);
    }
    out
}

/// `present-trace`: integer columns per present (microseconds since the first); `column` is differenced.
pub fn read_present_trace(text: &str, origin_s: f64, column: usize) -> Vec<(f64, f64)> {
    let mut out = vec![];
    let mut prev: Option<i64> = None;
    for line in text.lines() {
        let parts: Vec<&str> = line.split(',').map(|p| p.trim()).collect();
        if parts.len() <= column || !parts.iter().all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit())) {
            continue;
        }
        let us: i64 = parts[column].parse().unwrap_or(0);
        if let Some(p) = prev {
            if us > p {
                out.push((origin_s + us as f64 / 1e6, (us - p) as f64 / 1000.0));
            }
        }
        prev = Some(us);
    }
    out
}

/// Dispatch on the profile's `[frame_log]` kind; `spec` is that table (columns, column).
pub fn read(kind: &str, text: &str, spec: &serde_json::Value, origin_s: Option<f64>) -> Result<Vec<(f64, f64)>, String> {
    let cols = spec.get("columns");
    let col = |k: &str| cols.and_then(|c| c.get(k)).and_then(|v| v.as_str());
    match kind {
        "csv-header" => read_csv_header(text, col("frame_ms").unwrap_or("frame_ms"), col("epoch_us"), col("elapsed_ms").unwrap_or("elapsed_ms"), origin_s),
        "frame-epoch-us" => Ok(read_frame_epoch_us(text)),
        "present-trace" => {
            let o = origin_s.ok_or("present-trace needs frames_epoch_origin_s")?;
            Ok(read_present_trace(text, o, spec.get("column").and_then(|v| v.as_u64()).unwrap_or(4) as usize))
        }
        k => Err(format!("no per-frame reader for frame log kind '{k}'")),
    }
}

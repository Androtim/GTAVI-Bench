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

// ---------------------------------------------------------------- PresentMon CSV

/// Display times read from a PresentMon CSV (the user's own PresentMon, 1.x or 2.x).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PresentMonTimes {
    /// "qpc" (integer CPUStartTime values, from `--qpc_time`), "ms" (2.x default: ms
    /// since the capture started) or "s" (1.x `TimeInSeconds`).
    pub unit: String,
    /// The display time of every displayed present of the busiest swap chain, in `unit`, ascending.
    pub displayed: Vec<f64>,
    /// Rows of that swap chain, and rows of every swap chain.
    pub rows: u64,
    pub rows_all: u64,
    /// `FrameType` counts of the displayed presents (2.x: Application, a frame-generation name...).
    pub frame_types: std::collections::BTreeMap<String, u64>,
}

/// Parse a PresentMon CSV. A present counts as displayed when `MsUntilDisplayed` (2.x) is a
/// number, or `Dropped` (1.x) is 0, or neither column exists. Its display time is the present
/// start plus `MsUntilDisplayed` when known (else the present start).
pub fn read_presentmon(text: &str) -> Result<PresentMonTimes, String> {
    let mut lines = text.lines().filter(|l| !l.trim().is_empty());
    let header: Vec<String> = lines.next().ok_or("the PresentMon CSV is empty")?.split(',').map(|s| s.trim().to_string()).collect();
    let col = |n: &str| header.iter().position(|h| h.eq_ignore_ascii_case(n));
    let (tcol, unit) = match (col("CPUStartTime"), col("TimeInSeconds")) {
        (Some(c), _) => (c, "ms"),
        (None, Some(c)) => (c, "s"),
        _ => return Err("the PresentMon CSV has no CPUStartTime or TimeInSeconds column".into()),
    };
    let until = col("MsUntilDisplayed");
    let dropped = col("Dropped");
    let swap = col("SwapChainAddress");
    let ftype = col("FrameType");
    let mut rows_all = 0u64;
    let mut per_chain: std::collections::BTreeMap<String, Vec<(f64, bool, Option<f64>, String)>> = Default::default();
    let mut integer_times = true;
    for l in lines {
        let f: Vec<&str> = l.split(',').map(str::trim).collect();
        let Some(t) = f.get(tcol).and_then(|v| v.parse::<f64>().ok()) else { continue };
        integer_times &= f[tcol].chars().all(|c| c.is_ascii_digit());
        rows_all += 1;
        let u = until.and_then(|c| f.get(c)).and_then(|v| v.parse::<f64>().ok());
        let shown = match (until, dropped) {
            (Some(_), _) => u.is_some(),
            (None, Some(c)) => f.get(c).map(|v| *v == "0").unwrap_or(false),
            (None, None) => true,
        };
        let chain = swap.and_then(|c| f.get(c)).unwrap_or(&"").to_string();
        let kind = ftype.and_then(|c| f.get(c)).unwrap_or(&"").to_string();
        per_chain.entry(chain).or_default().push((t, shown, u, kind));
    }
    let unit = if unit == "ms" && integer_times && rows_all > 0 && per_chain.values().flatten().any(|r| r.0 > 1e9) { "qpc" } else { unit };
    let Some((_, rows)) = per_chain.into_iter().max_by_key(|(_, v)| v.len()) else {
        return Ok(PresentMonTimes { unit: unit.into(), displayed: vec![], rows: 0, rows_all, frame_types: Default::default() });
    };
    let n = rows.len() as u64;
    let mut frame_types = std::collections::BTreeMap::new();
    let mut displayed: Vec<f64> = rows.iter().filter(|r| r.1).map(|r| {
        if !r.3.is_empty() {
            *frame_types.entry(r.3.clone()).or_insert(0) += 1;
        }
        // QPC rows keep the present start (adding MsUntilDisplayed needs the counter frequency;
        // the intervals between presents are what the report uses).
        match (unit, r.2) {
            ("ms", Some(u)) => r.0 + u,
            ("s", Some(u)) => r.0 + u / 1000.0,
            _ => r.0,
        }
    }).collect();
    displayed.sort_by(|a, b| a.partial_cmp(b).unwrap());
    Ok(PresentMonTimes { unit: unit.into(), displayed, rows: n, rows_all, frame_types })
}

/// Turn display times into the run folder's `present-trace.csv` (`index,us_since_first`, integer
/// columns as [`read_present_trace`] reads them, column 1) and the epoch of the first one.
/// `to_epoch` maps a time in the trace's unit to epoch seconds.
pub fn presentmon_trace_csv(t: &PresentMonTimes, to_epoch: &dyn Fn(f64) -> f64) -> Option<(String, f64)> {
    let first = *t.displayed.first()?;
    let origin = to_epoch(first);
    let mut out = String::from("index,us_since_first\n");
    for (i, v) in t.displayed.iter().enumerate() {
        let us = ((to_epoch(*v) - origin) * 1e6).round().max(0.0) as i64;
        out.push_str(&format!("{i},{us}\n"));
    }
    Some((out, origin))
}

#[cfg(test)]
mod presentmon_tests {
    use super::*;

    #[test]
    fn presentmon_2x_qpc_and_ms_and_1x() {
        // 2.x with --qpc_time: two swap chains, the busiest is kept; one present not displayed (NA)
        let q = "Application,ProcessID,SwapChainAddress,PresentRuntime,FrameType,CPUStartTime,MsBetweenPresents,MsUntilDisplayed\n\
                 x.exe,1,0xA,DXGI,Application,10000000000,0,5.0\n\
                 x.exe,1,0xA,DXGI,NVIDIA DLSS FG,10000083333,8.3,5.0\n\
                 x.exe,1,0xA,DXGI,Application,10000166666,8.3,NA\n\
                 x.exe,1,0xB,DXGI,Application,10000000001,0,1.0\n";
        let t = read_presentmon(q).unwrap();
        assert_eq!(t.unit, "qpc");
        assert_eq!((t.rows, t.rows_all, t.displayed.len()), (3, 4, 2));
        assert_eq!(t.frame_types.get("NVIDIA DLSS FG"), Some(&1));
        // 10 MHz counter: 8.3333 ms apart
        let (csv, origin) = presentmon_trace_csv(&t, &|v| 1000.0 + (v - 10000000000.0) / 1e7).unwrap();
        assert_eq!(origin, 1000.0);
        assert_eq!(csv, "index,us_since_first\n0,0\n1,8333\n");
        let back = read_present_trace(&csv, origin, 1);
        assert_eq!(back.len(), 1);
        assert!((back[0].1 - 8.333).abs() < 1e-9);
        // 2.x default (ms since start)
        let m = "SwapChainAddress,CPUStartTime,MsUntilDisplayed\n0xA,100.5,2.0\n0xA,117.2,2.0\n0xA,133.9,NA\n";
        let t = read_presentmon(m).unwrap();
        assert_eq!(t.unit, "ms");
        assert_eq!(t.displayed, vec![102.5, 119.2]);
        // 1.x: TimeInSeconds and Dropped
        let o = "Application,ProcessID,SwapChainAddress,Runtime,SyncInterval,PresentFlags,Dropped,TimeInSeconds,MsBetweenPresents\n\
                 x.exe,1,0xA,DXGI,0,0,0,1.000,0\nx.exe,1,0xA,DXGI,0,0,1,1.016,16\nx.exe,1,0xA,DXGI,0,0,0,1.033,16\n";
        let t = read_presentmon(o).unwrap();
        assert_eq!((t.unit.as_str(), t.displayed.len()), ("s", 2));
        assert!(read_presentmon("").is_err());
        assert!(read_presentmon("a,b\n1,2\n").is_err());
    }
}

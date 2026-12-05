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
    /// pipelines being made at that moment, where the port prints it
    pub making: Option<i64>,
}

/// The 5 s average line of every VIctory-derived layer: '<fps> fps, <ms> ms/frame (...), <n>
/// draws/frame' (VIctory, Darner, longroad, HITMAN-V7, Leonida), or ReVIctory's
/// '<fps> fps | <ms>ms (prep .., gpu .., readback ..) | draws=<n>[ | pipe=<k> making...]', with
/// any ' | name=value' fields between the times and the draws (7933009 put ' | focused=<bool>'
/// there, and the line went unread: its run waited for the world until the timeout).
/// Terminal colour codes are ignored.
pub fn parse_stats_line(line: &str) -> Option<StatsLine> {
    static A: OnceLock<regex::Regex> = OnceLock::new();
    static B: OnceLock<regex::Regex> = OnceLock::new();
    static R: OnceLock<regex::Regex> = OnceLock::new();
    static RP: OnceLock<regex::Regex> = OnceLock::new();
    let line = strip_ansi(line);
    if let Some(m) = re(&A, r"(?:^|[\s:])([\d.]+) fps, ([\d.]+) ms/frame.*?([\d.]+) draws/frame").captures(&line) {
        let p = |i: usize| m[i].parse::<f64>().ok();
        let mut out = StatsLine { fps: p(1)?, ms: p(2)?, draws: p(3)?, making: None };
        // '(<n> being made)' after the dropped count, in every wording: VIctory and Darner 'dropped <d>
        // draws or dispatches (<n> being made)', longroad, HITMAN-V7 and Leonida 'dropped <d> without
        // a host pipeline (<n> being made)' (defect 30: longroad's count was missed), MiniVI '(<n> being
        // made, <k> repeat-waits skipped)' (714cf5f host.rs), larp 'dropped per frame: <d> without a host
        // pipeline (<n> being made)' (larp 85b5b41 larp-gpu host.rs:12205-12210)
        if let Some(b) = re(&B, r"dropped (?:per frame: )?[\d.]+ [^()]*\((\d+) being made[,)]").captures(&line) {
            out.making = b[1].parse().ok();
        }
        return Some(out);
    }
    let m = re(&R, r"(?:^|[\s:])([\d.]+) fps \| ([\d.]+)ms \([^)]*\)(?: \| [A-Za-z_]+=[^|]*?)* \| draws=([\d.]+)").captures(&line)?;
    let p = |i: usize| m[i].parse::<f64>().ok();
    let making = re(&RP, r"\| pipe=(\d+) making").captures(&line).and_then(|c| c[1].parse().ok()).or(Some(0));
    Some(StatsLine { fps: p(1)?, ms: p(2)?, draws: p(3)?, making })
}

/// The draw counts a VIctory-family port appends to its game window's title every second:
/// '... | VIctory <fps> fps <ms> ms/frame <n> draws/frame' (ReVIctory 7933009 host/present.rs; the
/// whole-number fps and draws as written). The fallback world signal when the port's log gives no
/// draw count ([`crate::nav::NavDetectors::window_title`]).
pub fn parse_title_stats(title: &str) -> Option<StatsLine> {
    static T: OnceLock<regex::Regex> = OnceLock::new();
    let m = re(&T, r"(?:^|\s)([\d.]+) fps,? ([\d.]+) ms/frame,? ([\d.]+) draws/frame").captures(title)?;
    let p = |i: usize| m[i].parse::<f64>().ok();
    Some(StatsLine { fps: p(1)?, ms: p(2)?, draws: p(3)?, making: None })
}

/// A candidate stats line (cheap test before [`parse_stats_line`]).
pub fn is_stats_line(line: &str) -> bool {
    line.contains("draws/frame") || line.contains("| draws=")
}

/// The line without terminal colour codes (ESC '[' ... letter): layers that log to a redirected
/// stderr through tracing's default formatter keep them.
pub fn strip_ansi(line: &str) -> std::borrow::Cow<'_, str> {
    if !line.contains('\u{1b}') {
        return std::borrow::Cow::Borrowed(line);
    }
    let mut out = String::with_capacity(line.len());
    let mut it = line.chars().peekable();
    while let Some(c) = it.next() {
        if c == '\u{1b}' && it.peek() == Some(&'[') {
            it.next();
            for d in it.by_ref() {
                if d.is_ascii_alphabetic() {
                    break;
                }
            }
            continue;
        }
        out.push(c);
    }
    std::borrow::Cow::Owned(out)
}

/// How a port's local-time log stamps ('HH:MM:SS.mmm', no date: ReVIctory) map to epoch seconds:
/// the local clock's offset from UTC and a moment near the log's start (the launch).
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct LocalClock {
    /// local time minus UTC, seconds
    pub utc_offset_s: f64,
    /// epoch seconds of a moment shortly before the log's first line (the launch)
    pub near_s: f64,
}

/// Epoch seconds of a play-log line: an RFC 3339 UTC stamp at its start (tracing's default format,
/// any number of fraction digits), else, with `local`, a local 'HH:MM:SS.fff' stamp placed on the
/// day that puts it within the 24 h starting 1 h before `local.near_s`. Colour codes are ignored.
pub fn log_time(line: &str, local: Option<&LocalClock>) -> Option<f64> {
    static U: OnceLock<regex::Regex> = OnceLock::new();
    static L: OnceLock<regex::Regex> = OnceLock::new();
    let line = strip_ansi(line);
    let line = line.trim_start();
    if let Some(c) = re(&U, r"^(\d{4})-(\d\d)-(\d\d)T(\d\d):(\d\d):(\d\d)(\.\d+)?Z").captures(line) {
        let n = |i: usize| c[i].parse::<i64>().ok();
        let (y, m, d) = (n(1)?, n(2)?, n(3)?);
        let days = days_from_civil(y, m, d);
        let frac: f64 = c.get(7).map(|f| format!("0{}", f.as_str()).parse().unwrap_or(0.0)).unwrap_or(0.0);
        return Some((days * 86_400 + n(4)? * 3600 + n(5)? * 60 + n(6)?) as f64 + frac);
    }
    let lc = local?;
    let c = re(&L, r"^(\d\d):(\d\d):(\d\d)(\.\d+)?\s").captures(line)?;
    let n = |i: usize| c[i].parse::<f64>().ok();
    let tod = n(1)? * 3600.0 + n(2)? * 60.0 + n(3)? + c.get(4).map(|f| format!("0{}", f.as_str()).parse().unwrap_or(0.0)).unwrap_or(0.0);
    // the local day of (near - 1 h), then the first occurrence of that time of day from there
    let from = lc.near_s - 3600.0;
    let local_from = from + lc.utc_offset_s;
    let day_start = (local_from / 86_400.0).floor() * 86_400.0;
    let mut t_local = day_start + tod;
    if t_local < local_from {
        t_local += 86_400.0;
    }
    Some(t_local - lc.utc_offset_s)
}

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y2 = if m <= 2 { y - 1 } else { y };
    let era = y2.div_euclid(400);
    let yoe = y2 - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// A finite number ("NaN", "inf" and the like are not: one would poison every sort and mean).
fn pyfloat(s: &str) -> Option<f64> {
    s.trim().parse::<f64>().ok().filter(|v| v.is_finite())
}

/// Milliseconds per unit of a CSV's elapsed-time column, told by its header name: a name ending in
/// `_s` (jaxe-amd's `elapsed_s`) is seconds, any other (`elapsed_ms`) milliseconds.
pub fn elapsed_ms_per_unit(col: &str) -> f64 {
    if col.ends_with("_s") { 1000.0 } else { 1.0 }
}

/// `csv-header`: frame time from `columns.frame_ms`; time from `columns.epoch_us` (exact) or
/// `columns.elapsed_ms` + `origin_s` (that column in seconds when its name ends in `_s`).
/// Unreadable rows are skipped (see [`read_csv_header_counted`]).
pub fn read_csv_header(text: &str, frame_ms_col: &str, epoch_us_col: Option<&str>, elapsed_col: &str, origin_s: Option<f64>)
    -> Result<Vec<(f64, f64)>, String> {
    read_csv_header_counted(text, frame_ms_col, epoch_us_col, elapsed_col, origin_s).map(|(rows, _)| rows)
}

/// [`read_csv_header`] and the number of rows it skipped (1.0.19): a row whose frame time is not a
/// finite number above 0 ("NaN", "inf", 0, text) or whose time cannot be read is left out and
/// counted; one bad row no longer aborts reading the whole run. Only a log with no way to place its
/// rows on the clock (no epoch column and no origin) is an error.
pub fn read_csv_header_counted(text: &str, frame_ms_col: &str, epoch_us_col: Option<&str>, elapsed_col: &str, origin_s: Option<f64>)
    -> Result<(Vec<(f64, f64)>, u64), String> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut rdr = csv::ReaderBuilder::new().flexible(true).from_reader(text.as_bytes());
    let headers = rdr.headers().map_err(|e| e.to_string())?.clone();
    let idx = |name: &str| headers.iter().position(|h| h == name);
    let (ms_i, ep_i, el_i) = (idx(frame_ms_col), epoch_us_col.and_then(idx), idx(elapsed_col));
    let per_unit = elapsed_ms_per_unit(elapsed_col);
    let mut out = vec![];
    let mut skipped = 0u64;
    for r in rdr.records() {
        let Ok(r) = r else {
            skipped += 1;
            continue;
        };
        let get = |i: Option<usize>| i.and_then(|i| r.get(i)).filter(|s| !s.is_empty());
        let Some(ms) = get(ms_i) else { continue };
        let Some(ms) = pyfloat(ms).filter(|v| *v > 0.0) else {
            skipped += 1;
            continue;
        };
        let t = if let Some(e) = get(ep_i) {
            match e.trim().parse::<i64>() {
                Ok(us) => us as f64 / 1e6,
                Err(_) => {
                    skipped += 1;
                    continue;
                }
            }
        } else if let (Some(o), Some(el)) = (origin_s, get(el_i)) {
            match pyfloat(el) {
                Some(v) => o + v * per_unit / 1000.0,
                None => {
                    skipped += 1;
                    continue;
                }
            }
        } else {
            return Err(format!("no {} column and no frames_epoch_origin_s to place {elapsed_col}", epoch_us_col.unwrap_or("epoch")));
        };
        out.push((t, ms));
    }
    Ok((out, skipped))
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
    read_counted(kind, text, spec, origin_s).map(|(rows, _)| rows)
}

/// [`read`] and the number of unreadable rows it skipped (only `csv-header` counts them; the other
/// kinds' readers skip any line that is not integer columns, such as a header).
pub fn read_counted(kind: &str, text: &str, spec: &serde_json::Value, origin_s: Option<f64>) -> Result<(Vec<(f64, f64)>, u64), String> {
    let cols = spec.get("columns");
    let col = |k: &str| cols.and_then(|c| c.get(k)).and_then(|v| v.as_str());
    match kind {
        "csv-header" => read_csv_header_counted(text, col("frame_ms").unwrap_or("frame_ms"), col("epoch_us"), col("elapsed_ms").unwrap_or("elapsed_ms"), origin_s),
        "frame-epoch-us" => Ok((read_frame_epoch_us(text), 0)),
        "present-trace" => {
            let o = origin_s.ok_or("present-trace needs frames_epoch_origin_s")?;
            Ok((read_present_trace(text, o, spec.get("column").and_then(|v| v.as_u64()).unwrap_or(4) as usize), 0))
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
    /// `FrameType` counts of the displayed presents (2.x: Application, a framegen name...).
    pub frame_types: std::collections::BTreeMap<String, u64>,
}

/// Parse a PresentMon CSV. A present counts as displayed when `Dropped` (1.x) is 0, else (2.x,
/// no `Dropped`) when `MsUntilDisplayed` is a number, or when neither column exists. Its display time is the present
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
        // 1.x writes MsUntilDisplayed 0 for a dropped present: its Dropped column decides
        let shown = match (until, dropped) {
            (_, Some(c)) => f.get(c).map(|v| *v == "0").unwrap_or(false),
            (Some(_), None) => u.is_some(),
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
    displayed.sort_by(|a, b| a.total_cmp(b));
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

#[cfg(test)]
mod layer_log_tests {
    use super::*;

    #[test]
    fn stats_lines_of_every_layer() {
        // VIctory / Darner / longroad / HITMAN-V7 / Leonida
        let v = parse_stats_line("2026-12-04T03:20:00.123456Z  INFO victory_gpu::host: 61.2 fps, 16.3 ms/frame (cpu 4.1 ms), dropped 0 draws or dispatches (3 being made), 5210 draws/frame").unwrap();
        assert_eq!((v.fps, v.ms, v.draws, v.making), (61.2, 16.3, 5210.0, Some(3)));
        // the same through tracing's default colours (stderr redirected to a file)
        let c = "\u{1b}[2m2026-12-04T03:20:00.123456Z\u{1b}[0m \u{1b}[32m INFO\u{1b}[0m \u{1b}[2mleonida_gpu::host\u{1b}[0m\u{1b}[2m:\u{1b}[0m 59.9 fps, 16.7 ms/frame, 4800 draws/frame";
        assert!(is_stats_line(c));
        assert_eq!(parse_stats_line(c).unwrap().draws, 4800.0);
        // ReVIctory
        let r = "03:20:00.123 INFO  [stats] 58.4 fps | 17.1ms (prep 3.2ms, gpu 15.0ms, readback 0.1ms) | draws=5123 | pipe=7 making, 3 dropped";
        assert!(is_stats_line(r));
        let r = parse_stats_line(r).unwrap();
        assert_eq!((r.fps, r.ms, r.draws, r.making), (58.4, 17.1, 5123.0, Some(7)));
        let r2 = parse_stats_line("03:20:05.123 INFO  [stats] 60.0 fps | 16.7ms (prep 3.2ms, gpu 15.0ms, readback 0.1ms) | draws=12").unwrap();
        assert_eq!((r2.draws, r2.making), (12.0, Some(0)));
        assert!(parse_stats_line("image mapped base=0x1").is_none());
        // ReVIctory 7933009 (owner run 2026-12-04 23:54): more times in the brackets, then ' | focused=false'
        let r3 = "00:01:02.394 INFO  [gpu] 0.2 fps | 5440.4ms (prep 212.4ms, gpu 0.0ms, present 1.3ms, idle 0.0ms, thin 0.0ms, readback 52.8ms) | focused=false | draws=8993 | pipe=1091 making, 4621 dropped, 6578 indirect_dropped";
        assert!(is_stats_line(r3));
        let r3 = parse_stats_line(r3).unwrap();
        assert_eq!((r3.fps, r3.ms, r3.draws, r3.making), (0.2, 5440.4, 8993.0, Some(1091)));
        let r4 = parse_stats_line("00:06:27.498 INFO  [gpu] 6.0 fps | 165.6ms (prep 147.6ms, gpu 0.0ms, present 0.9ms, idle 0.0ms, thin 0.0ms, readback 69.1ms) | focused=true | draws=7486 | pipe=0 making, 318 dropped, 2 indirect_dropped").unwrap();
        assert_eq!((r4.draws, r4.making), (7486.0, Some(0)));
        // its 1 s pacing line is not a 5 s average (no draws)
        let pacing = "00:00:07.811 INFO  [stats] frame pacing: n=31 p50=33.4ms p95=34.0ms p99=73.7ms max=73.7ms 1%low=13.6fps >25ms=30 >50ms=1";
        assert!(!is_stats_line(pacing) && parse_stats_line(pacing).is_none());
    }

    #[test]
    fn window_title_draw_counts() {
        let t = parse_title_stats("Americas | Victory 7 fps 149.2 ms/frame 7092 draws/frame").unwrap();
        assert_eq!((t.fps, t.ms, t.draws, t.making), (7.0, 149.2, 7092.0, None));
        let t = parse_title_stats("Grand Theft Auto VI | VIctory 60 fps 16.7 ms/frame 12 draws/frame").unwrap();
        assert_eq!(t.draws, 12.0);
        assert!(parse_title_stats("Grand Theft Auto VI").is_none());
        assert!(parse_title_stats("").is_none());
    }

    /// Defect 30: longroad's (and HITMAN-V7's, Leonida's) wording of the pipelines being made.
    #[test]
    fn pipelines_being_made_in_every_wording() {
        let lr = "2026-12-04T04:08:08.078371Z  INFO longroad_gpu::host: 3.4 fps, 294.2 ms/frame (98.2 preparing: copies 45.8 ms 71.9 MB, textures 9.1 ms 193.3 MB; 0.0 on the GPU; 12.6 copying back 0.5 MB), 13432 draws/frame, dropped 1404 without a host pipeline (801 being made) and 1329 indirect (788 of all these left out on purpose: ray-tracing passes without the structure builder); heap buffers 1.0 passes 29.6 ms;";
        let v = parse_stats_line(lr).unwrap();
        assert_eq!((v.fps, v.ms, v.draws, v.making), (3.4, 294.2, 13432.0, Some(801)));
        let le = "2026-12-04T04:08:08Z  INFO leonida_gpu::host: 60.0 fps, 16.7 ms/frame (1.0 preparing: copies 0.1 ms 0.1 MB, textures 0.0 ms 0.0 MB; 0.0 on the GPU; 0.0 copying back 0.0 MB), 5000 draws/frame, dropped 0 without a host pipeline (0 being made) and 0 indirect, of both per frame: none;";
        assert_eq!(parse_stats_line(le).unwrap().making, Some(0));
        let d = "2026-12-04T04:08:08Z  INFO darner_gpu::host: 60.0 fps, 16.7 ms/frame (1.0 preparing), 5000 draws/frame, dropped 12 draws or dispatches (4 being made) and 0 indirect";
        assert_eq!(parse_stats_line(d).unwrap().making, Some(4));
        // MiniVI 714cf5f host.rs: the count is followed by the repeat-waits it skipped
        let m = "2026-12-05T07:00:00.1Z  INFO victory_gpu::host: 58.0 fps, 17.2 ms/frame (3.0 preparing: copies 1.0 ms 2.0 MB, textures 0.5 ms 1.0 MB; 0.0 on the GPU; 0.1 copying back 0.0 MB), 5100 draws/frame, dropped 3 without a host pipeline (7 being made, 2 repeat-waits skipped) and 0 indirect (0 of all these left out on purpose: ray-tracing passes without the structure builder); heap buffers 1.0 passes 2.0 ms;";
        assert_eq!(parse_stats_line(m).map(|s| (s.fps, s.draws, s.making)), Some((58.0, 5100.0, Some(7))));
        // larp 85b5b41 larp-gpu host.rs:12205-12210 (its format string; not yet seen in a run)
        let l = "2026-12-05T19:00:00.123456Z  INFO larp_gpu::host: 57.9 fps, 17.3 ms/frame (4.1 ms preparing: copies 0.6 ms 1.2 MB; 2.0 ms on the GPU; 0.1 ms copying back 0.0 MB), 5210 draws/frame; dropped per frame: 3 without a host pipeline (12 being made), 0 indirect executions";
        assert_eq!(parse_stats_line(l).map(|s| (s.fps, s.ms, s.draws, s.making)), Some((57.9, 17.3, 5210.0, Some(12))));
        // no count printed: unknown, not zero
        assert_eq!(parse_stats_line("2026-12-04T04:08:08Z  INFO x: 60.0 fps, 16.7 ms/frame, 5000 draws/frame").unwrap().making, None);
    }

    #[test]
    fn log_times_utc_and_local() {
        let t = log_time("2026-12-04T03:20:00.5Z INFO x", None).unwrap();
        assert_eq!(t, 1_796_354_400.5);
        assert_eq!(log_time("\u{1b}[2m2026-12-04T03:20:00.500000Z\u{1b}[0m x", None), Some(t));
        assert_eq!(log_time("03:20:00.500 INFO  [gpu] x", None), None);
        // local stamps (UTC+1): 04:20:00.500 local = 03:20:00.5 UTC, launched 10 s before
        let lc = LocalClock { utc_offset_s: 3600.0, near_s: t - 10.0 };
        assert_eq!(log_time("04:20:00.500 INFO  [gpu] x", Some(&lc)), Some(t));
        assert_eq!(log_time("\u{1b}[2m04:20:00.500\u{1b}[0m \u{1b}[32mINFO \u{1b}[0m x", Some(&lc)), Some(t));
        // across local midnight: launched 23:59:50 local, line at 00:00:10 local the next day
        let near = log_time("2026-12-04T22:59:50Z x", None).unwrap();
        let lc = LocalClock { utc_offset_s: 3600.0, near_s: near };
        assert_eq!(log_time("00:00:10.000 INFO x", Some(&lc)), Some(near + 20.0));
        // a stamp shortly before the launch (within the hour) stays on the same day
        assert_eq!(log_time("23:59:40.000 INFO x", Some(&lc)), Some(near - 10.0));
    }
}

#[cfg(test)]
mod elapsed_unit_tests {
    use super::*;

    #[test]
    fn an_elapsed_column_in_seconds_is_read_as_seconds() {
        assert_eq!((elapsed_ms_per_unit("elapsed_s"), elapsed_ms_per_unit("elapsed_ms"), elapsed_ms_per_unit("t")), (1000.0, 1.0, 1.0));
        // jaxe-amd's JAXE_FRAME_TIMES_FILE: elapsed_s (seconds), dt_ms (ms), draws
        let jaxe = "elapsed_s,dt_ms,draws\n10.000,16.667,3000\n10.017,16.700,3100\n";
        let rows = read_csv_header(jaxe, "dt_ms", None, "elapsed_s", Some(1000.0)).unwrap();
        assert_eq!(rows.len(), 2);
        assert!((rows[0].0 - 1010.0).abs() < 1e-9 && (rows[1].0 - 1010.017).abs() < 1e-9, "{rows:?}");
        assert_eq!((rows[0].1, rows[1].1), (16.667, 16.7));
        // the same rows in ms place the same
        let ms = "elapsed_ms,frame_ms\n10000,16.667\n10017,16.7\n";
        let same = read_csv_header(ms, "frame_ms", None, "elapsed_ms", Some(1000.0)).unwrap();
        assert!((same[1].0 - rows[1].0).abs() < 1e-9);
        // through the profile's [frame_log] table
        let spec = serde_json::json!({"columns": {"frame_ms": "dt_ms", "elapsed_ms": "elapsed_s", "draws": "draws"}});
        assert_eq!(read("csv-header", jaxe, &spec, Some(1000.0)).unwrap(), rows);
    }

    /// 1.0.19: one unreadable row no longer aborts the whole run; NaN, inf, 0 and negative frame
    /// times are left out and counted, like rows whose time cannot be read.
    #[test]
    fn bad_rows_are_skipped_and_counted_not_fatal() {
        let csv = "elapsed_ms,frame_ms\n10000,16.7\n10017,NaN\n10034,inf\n10051,abc\n10068,0\n10085,-3\nxx,16.7\n10102,16.6\n10119,\n";
        let (rows, bad) = read_csv_header_counted(csv, "frame_ms", None, "elapsed_ms", Some(1000.0)).unwrap();
        assert_eq!(rows.len(), 2, "{rows:?}");
        assert!(rows.iter().all(|r| r.1.is_finite() && r.1 > 0.0 && r.0.is_finite()));
        // the empty frame time is not a row (as before); the six bad values and the bad time are
        assert_eq!(bad, 6);
        let spec = serde_json::json!({});
        assert_eq!(read_counted("csv-header", csv, &spec, Some(1000.0)).unwrap(), (rows.clone(), 6));
        assert_eq!(read("csv-header", csv, &spec, Some(1000.0)).unwrap(), rows);
        // an epoch column that is not a number is a bad row too
        let ep = "epoch_us,frame_ms\n1000000000,16.7\nlater,16.7\n";
        let (rows, bad) = read_csv_header_counted(ep, "frame_ms", Some("epoch_us"), "elapsed_ms", None).unwrap();
        assert_eq!((rows.len(), bad), (1, 1));
        // nothing to place the rows on the clock with is still an error
        assert!(read_csv_header_counted("frame_ms\n16.7\n", "frame_ms", None, "elapsed_ms", None).is_err());
    }
}

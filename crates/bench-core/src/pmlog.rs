// SPDX-License-Identifier: GPL-3.0-or-later
//! The run's frame-time log in PresentMon's CSV format (docs/DESIGN.md, "Frame-time log"):
//! `frame-time-log.csv` beside the run's HTML, written from Bench's own present capture
//! (`presents.csv`, the ETW session of the game PID) so results sites that take a PresentMon,
//! CapFrameX or OCAT log accept it, PresentMon installed or not. It holds the measured pass (the
//! first measured shot's start to the last one's end) of the main swap chain, the one the report's
//! frame times use; `data/frame-time-log-full.csv` holds the whole capture while raw data is kept.
//!
//! The columns are PresentMon's "1.x metrics" CSV, as PresentMon 2.6.0 writes it with
//! `--v1_metrics --no_track_gpu --no_track_input` (the PresentMon 1.7+ layout CapFrameX and most
//! uploaders read), read from that exe's own format strings: see [`HEADER`] and the README for how
//! each column is derived. The file is written the way that PresentMon writes it: UTF-8 with a
//! byte-order mark (it opens the file `w,ccs=UTF-8`), CRLF line ends, `0x%016llX` swap chains.
//! Columns Bench does not measure hold PresentMon's own value for "nothing": 0
//! (msUntilRenderComplete, msFlipDelay), -1 (SyncInterval unknown), "Other" (PresentMode unknown).
//!
//! Without a measured capture (Bench not elevated and the account not in Performance Log Users)
//! no file is written and the HTML says so in one line ([`NOT_ADMIN_LINE`]); when only the
//! user's own PresentMon measured, its CSV is copied unchanged as `frame-time-log.csv`.

use crate::presents::{self, Mode};
use serde_json::{json, Value};
use std::path::Path;

/// PresentMon's 1.x-metrics CSV header (PresentMon 2.6.0 `--v1_metrics`, display tracking on, GPU
/// and input tracking off), in its order.
pub const HEADER: &str = "Application,ProcessID,SwapChainAddress,Runtime,SyncInterval,PresentFlags,Dropped,TimeInSeconds,msInPresentAPI,\
msBetweenPresents,AllowsTearing,PresentMode,msUntilRenderComplete,msUntilDisplayed,msBetweenDisplayChange,msFlipDelay";
/// The UTF-8 byte-order mark PresentMon's CSV starts with.
pub const BOM: &str = "\u{feff}";

/// The measured pass's log, at the top of the run folder (kept with the HTML).
pub const FILE: &str = "frame-time-log.csv";
/// The whole capture's log, in data/ (a raw file: deleted with data/).
pub const FULL_FILE: &str = "frame-time-log-full.csv";
/// The HTML's words for the link.
pub const LINK_WORDS: &str = "Frame-time log (PresentMon format)";
/// The HTML's line when the capture was refused for lack of rights (never on the result image).
pub const NOT_ADMIN_LINE: &str = "No PresentMon-format log: run Bench as administrator to record one";
/// `recording.frame_time_log.format`.
pub const FORMAT_BENCH: &str = "PresentMon CSV, 1.x metrics (as PresentMon 2.6.0 --v1_metrics)";
pub const FORMAT_PRESENTMON: &str = "PresentMon CSV, as the user's PresentMon wrote it";

/// PresentMon's words for a present mode (2.6.0 has no word for a composition-atlas present: Other).
pub fn mode_name(m: Mode) -> &'static str {
    match m {
        Mode::HardwareLegacyFlip => "Hardware: Legacy Flip",
        Mode::HardwareLegacyCopy => "Hardware: Legacy Copy to front buffer",
        Mode::HardwareIndependentFlip => "Hardware: Independent Flip",
        Mode::ComposedFlip => "Composed: Flip",
        // the copy's GDI kind is not told apart; GPU GDI is the usual one
        Mode::ComposedCopy => "Composed: Copy with GPU GDI",
        Mode::ComposedComposition | Mode::Unknown => "Other",
    }
}

/// One row of `presents.csv`, every column the log needs.
#[derive(Clone, Debug, PartialEq)]
pub struct Present {
    /// the present call's start, epoch seconds
    pub t: f64,
    pub call_ms: Option<f64>,
    pub latency_ms: Option<f64>,
    pub state: String,
    pub mode: Mode,
    pub basis: String,
    pub runtime: String,
    pub swap_chain: String,
    pub sync_interval: Option<i64>,
    pub flags: u64,
}

fn hex_or_dec(s: &str) -> Option<u64> {
    let s = s.trim();
    match s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        Some(h) => u64::from_str_radix(h, 16).ok(),
        None => s.parse().ok(),
    }
}

/// Read `presents.csv` (by its header's names; rows without a time are skipped).
pub fn read(text: &str) -> Vec<Present> {
    let mut lines = text.lines().filter(|l| !l.trim().is_empty());
    let Some(h) = lines.next() else { return vec![] };
    let head: Vec<&str> = h.split(',').map(str::trim).collect();
    let col = |n: &str| head.iter().position(|x| *x == n);
    let Some(ct) = col("epoch_s") else { return vec![] };
    let (cc, cl, cs, cm, cb, cr, csc, csi, cf) = (col("call_ms"), col("display_latency_ms"), col("state"), col("mode"), col("display_basis"),
        col("runtime"), col("swap_chain"), col("sync_interval"), col("flags"));
    lines.filter_map(|l| {
        let v: Vec<&str> = l.split(',').map(str::trim).collect();
        let s = |c: Option<usize>| c.and_then(|c| v.get(c)).copied().unwrap_or("");
        let f = |c: Option<usize>| s(c).parse::<f64>().ok();
        Some(Present {
            t: v.get(ct)?.parse().ok()?, call_ms: f(cc), latency_ms: f(cl), state: s(cs).to_string(), mode: Mode::from_label(s(cm)),
            basis: s(cb).to_string(), runtime: s(cr).to_string(), swap_chain: s(csc).to_string(), sync_interval: s(csi).parse().ok(),
            flags: hex_or_dec(s(cf)).unwrap_or(0),
        })
    }).collect()
}

/// What [`presentmon_csv`] wrote.
#[derive(Clone, Debug, PartialEq)]
pub struct Written {
    pub text: String,
    /// data rows (presents)
    pub rows: usize,
    pub displayed: usize,
    pub dropped: usize,
    /// from the first row's present to the last's, seconds
    pub span_s: f64,
    /// the main swap chain, as presents.csv writes it
    pub swap_chain: String,
}

fn csv_field(s: &str) -> String {
    s.replace([',', '"', '\r', '\n'], " ")
}

/// The PresentMon-format CSV of the main swap chain's presents whose call starts in `window`
/// (epoch seconds, `[a, b)`; None: all). Each row's `MsBetweenPresents` and
/// `MsBetweenDisplayChange` count from the swap chain's previous present and previous displayed
/// present even when those are before the window, so the first row has a true interval; the
/// capture's very first present has no previous one and gets no row (as in PresentMon).
/// `TimeInSeconds` counts from the first row's present. None: no row.
pub fn presentmon_csv(all: &[Present], app: &str, pid: u32, window: Option<(f64, f64)>) -> Option<Written> {
    let main = presents::main_swap_chain(all.iter().map(|p| p.swap_chain.as_str()))?.to_string();
    let mut v: Vec<&Present> = all.iter().filter(|p| p.swap_chain == main).collect();
    v.sort_by(|a, b| a.t.total_cmp(&b.t));
    let app = csv_field(app);
    let swap = hex_or_dec(&main).map(|a| format!("0x{a:016X}")).unwrap_or_else(|| csv_field(&main));
    let mut text = format!("{BOM}{HEADER}\r\n");
    let (mut rows, mut displayed, mut dropped) = (0usize, 0usize, 0usize);
    let (mut prev_t, mut last_disp, mut origin, mut last_t): (Option<f64>, Option<f64>, Option<f64>, f64) = (None, None, None, 0.0);
    for p in v {
        let shown = p.state == "displayed";
        let disp = if shown { p.latency_ms.map(|l| p.t + l / 1000.0) } else { None };
        let inside = window.is_none_or(|(a, b)| a <= p.t && p.t < b);
        if let (true, Some(prev)) = (inside, prev_t) {
            let o = *origin.get_or_insert(p.t);
            let between_disp = match (disp, last_disp) {
                (Some(d), Some(l)) => (d - l) * 1000.0,
                _ => 0.0,
            };
            let tearing = p.basis == "immediate" && matches!(p.mode, Mode::HardwareLegacyFlip | Mode::HardwareIndependentFlip);
            let runtime = if p.runtime.is_empty() { "Other".to_string() } else { csv_field(&p.runtime) };
            text.push_str(&format!("{app},{pid},{swap},{runtime},{},{},{},{:.6},{:.4},{:.4},{},{},0.0000,{:.4},{:.4},0.0000\r\n",
                p.sync_interval.unwrap_or(-1), p.flags, (!shown) as u8, p.t - o, p.call_ms.unwrap_or(0.0).max(0.0), (p.t - prev) * 1000.0,
                tearing as u8, mode_name(p.mode), if shown { p.latency_ms.unwrap_or(0.0).max(0.0) } else { 0.0 }, between_disp));
            rows += 1;
            if shown { displayed += 1 } else { dropped += 1 }
            last_t = p.t - o;
        }
        prev_t = Some(p.t);
        if disp.is_some() {
            last_disp = disp;
        }
    }
    (rows > 0).then_some(Written { text, rows, displayed, dropped, span_s: last_t, swap_chain: main })
}

/// The measured pass on the epoch clock: the first measured segment's start to the last one's end
/// (the report's `segments[].start_s/end_s`, seconds from t0). None without a measured segment.
pub fn measured_window(rep: &Value, t0: f64) -> Option<(f64, f64)> {
    let segs: Vec<(f64, f64)> = rep.get("segments").and_then(Value::as_array).into_iter().flatten()
        .filter(|s| s.get("measured").and_then(Value::as_bool) == Some(true))
        .filter_map(|s| Some((s.get("start_s")?.as_f64()?, s.get("end_s")?.as_f64()?)))
        .filter(|(a, b)| b > a).collect();
    let a = segs.iter().map(|s| s.0).reduce(f64::min)?;
    let b = segs.iter().map(|s| s.1).reduce(f64::max)?;
    Some((t0 + a, t0 + b))
}

/// The path's t0 (epoch seconds) from `markers.jsonl`.
pub fn t0_from_markers(text: &str) -> Option<f64> {
    text.lines().filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .find(|m| m.get("event").and_then(Value::as_str) == Some("t0"))
        .and_then(|m| m.get("t")?.as_f64())
}

/// Write the run's frame-time logs: from the raw files in `raw` (data/), `top`/[`FILE`] (the
/// measured pass) and `raw`/[`FULL_FILE`] (the whole capture). Returns the report's
/// `recording.frame_time_log` record and the names of the files written into `raw` (they go with
/// data/). Bench's own capture first; else the user's PresentMon's CSV, copied unchanged; else no
/// file, and the record says why.
pub fn write_logs(raw: &Path, top: &Path, rep: &Value) -> (Value, Vec<String>) {
    let meta: Value = std::fs::read_to_string(raw.join("run.json")).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or(Value::Null);
    let etw = &meta["external_tools"]["present_etw"];
    let pm = &meta["external_tools"]["presentmon"];
    let mut made = vec![];
    let presents_csv = raw.join("presents.csv");
    let mut why: Option<String> = None;
    if etw["status"] == "measured" && presents_csv.is_file() {
        let all = read(&std::fs::read_to_string(&presents_csv).unwrap_or_default());
        let app = meta.pointer("/process/name").and_then(Value::as_str).unwrap_or("unknown");
        let pid = meta.pointer("/process/pid").or(etw.get("pid")).and_then(Value::as_u64).unwrap_or(0) as u32;
        if let Some(full) = presentmon_csv(&all, app, pid, None) {
            if std::fs::write(raw.join(FULL_FILE), &full.text).is_ok() {
                made.push(FULL_FILE.to_string());
            }
        }
        let t0 = std::fs::read_to_string(raw.join("markers.jsonl")).ok().and_then(|t| t0_from_markers(&t));
        match t0.and_then(|t0| measured_window(rep, t0)) {
            None => why = Some("No PresentMon-format log: no shot was measured".into()),
            Some(w) => match presentmon_csv(&all, app, pid, Some(w)) {
                None => why = Some("No PresentMon-format log: no present of the game in the measured shots".into()),
                Some(m) => match std::fs::write(top.join(FILE), &m.text) {
                    Ok(()) => return (json!({
                        "file": FILE, "format": FORMAT_BENCH, "source": "bench", "scope": "measured pass",
                        "presents": m.rows, "displayed": m.displayed, "dropped": m.dropped, "span_s": (m.span_s * 1000.0).round() / 1000.0,
                        "swap_chain": m.swap_chain, "full_capture": made.first().map(|f| format!("data/{f}")),
                    }), made),
                    Err(e) => why = Some(format!("No PresentMon-format log: {FILE} could not be written ({e})")),
                },
            },
        }
    }
    let pm_csv = raw.join("presentmon.csv");
    if pm["status"] == "measured" && pm_csv.is_file() && std::fs::copy(&pm_csv, top.join(FILE)).is_ok() {
        return (json!({"file": FILE, "format": FORMAT_PRESENTMON, "source": "presentmon", "scope": "PresentMon's whole capture"}), made);
    }
    let reason = why.unwrap_or_else(|| match etw["status"].as_str() {
        Some("no_rights") => NOT_ADMIN_LINE.to_string(),
        Some("disabled") => "No PresentMon-format log: Bench's present capture is turned off ([collectors] present_etw = false)".into(),
        _ => match etw["reason"].as_str() {
            Some(r) if !r.is_empty() => format!("No PresentMon-format log: Bench's present capture did not measure this run ({r})"),
            _ => "No PresentMon-format log: Bench's present capture did not measure this run".into(),
        },
    });
    (json!({"file": null, "reason": reason}), made)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::presents::{EventIn, Tracker};

    const F: i64 = 10_000_000;
    const T: f64 = 1_796_000_000.0;

    /// presents.csv of a synthetic composed-flip game at 100 fps (every 4th dropped) and a small
    /// second swap chain.
    fn presents_text() -> String {
        let mut t = Tracker::new(9, F);
        for e in &presents::synthetic_composed_flip(9, 1, 0, F, 100.0, 0, 300, 4) {
            t.feed(&EventIn { provider: e.0, id: e.1, version: e.2, pid: e.3, tid: e.4, qpc: e.5, ptr64: true, data: &e.6 });
        }
        let (mut recs, _) = t.finish_all();
        // a second, smaller swap chain (a launcher window): left out
        for i in 0..20i64 {
            let mut r = recs[0].clone();
            r.swapchain = 0x9999;
            r.qpc_start = 5_000 + i * F / 10;
            r.qpc_stop = Some(r.qpc_start + 40);
            r.qpc_display = Some(r.qpc_start + 60_000);
            recs.push(r);
        }
        presents::presents_csv(&recs, F, &|q| T + q as f64 / F as f64)
    }

    fn cols(text: &str) -> (Vec<String>, Vec<Vec<String>>) {
        let mut l = text.lines();
        let h = l.next().unwrap().trim_start_matches('\u{feff}').split(',').map(String::from).collect();
        (h, l.map(|r| r.split(',').map(String::from).collect()).collect())
    }

    #[test]
    fn header_is_presentmon_v1_metrics_in_order() {
        // PresentMon 2.6.0's 1.x-metrics header (its format strings), GPU and input tracking off
        let want = ["Application", "ProcessID", "SwapChainAddress", "Runtime", "SyncInterval", "PresentFlags", "Dropped", "TimeInSeconds",
            "msInPresentAPI", "msBetweenPresents", "AllowsTearing", "PresentMode", "msUntilRenderComplete", "msUntilDisplayed",
            "msBetweenDisplayChange", "msFlipDelay"];
        assert_eq!(HEADER.split(',').collect::<Vec<_>>(), want);
        let w = presentmon_csv(&read(&presents_text()), "victory.exe", 9, None).unwrap();
        assert!(w.text.starts_with(&format!("\u{feff}{HEADER}\r\n")), "UTF-8 BOM and CRLF line ends, like PresentMon");
        assert_eq!(w.text.matches("\r\n").count(), w.text.matches('\n').count(), "every line ends CRLF");
        let (h, rows) = cols(&w.text);
        assert_eq!(h.len(), 16);
        assert!(rows.iter().all(|r| r.len() == 16), "every row has every column");
        let c = |n: &str| h.iter().position(|x| x == n).unwrap();
        let r = &rows[0];
        let v = |n: &str| r[c(n)].as_str();
        assert_eq!((v("Application"), v("ProcessID"), v("SwapChainAddress"), v("Runtime"), v("PresentMode")),
                   ("victory.exe", "9", "0x0000000000001234", "DXGI", "Composed: Flip"));
        assert_eq!((v("SyncInterval"), v("PresentFlags"), v("AllowsTearing"), v("msUntilRenderComplete"), v("msFlipDelay")),
                   ("0", "0", "0", "0.0000", "0.0000"));
        assert_eq!(v("TimeInSeconds"), "0.000000", "TimeInSeconds counts from the first row");
        // only the main swap chain
        assert!(rows.iter().all(|r| r[c("SwapChainAddress")] == "0x0000000000001234"));
    }

    #[test]
    fn round_trip_gives_the_same_frame_times_as_presents_csv() {
        let text = presents_text();
        let rows = presents::read_presents_csv(&text);
        let want = presents::frames_from_presents(&rows);
        let w = presentmon_csv(&read(&text), "victory.exe", 9, None).unwrap();
        // every present after the first, the same intervals (msBetweenPresents, 4 decimals)
        let (h, csv) = cols(&w.text);
        let c = |n: &str| h.iter().position(|x| x == n).unwrap();
        let got: Vec<f64> = csv.iter().map(|r| r[c("msBetweenPresents")].parse().unwrap()).collect();
        assert_eq!(got.len(), want.len());
        assert_eq!(w.rows, want.len());
        for (g, (_, ms)) in got.iter().zip(&want) {
            assert!((g - ms).abs() < 0.0001, "{g} vs {ms}");
        }
        // framelogs (Bench's own PresentMon reader) finds the same displayed presents and display times
        let pm = crate::framelogs::read_presentmon(&w.text).unwrap();
        assert_eq!(pm.unit, "s");
        assert_eq!(pm.rows as usize, w.rows);
        let main: Vec<&presents::PresentRow> = rows.iter().filter(|r| r.swap_chain.as_deref() == Some("0x1234")).collect();
        let first_t = main.iter().map(|r| r.t).fold(f64::MAX, f64::min);
        let origin = main.iter().map(|r| r.t).filter(|t| *t > first_t).fold(f64::MAX, f64::min);
        let mut disp: Vec<f64> = main.iter().filter(|r| r.t > first_t && r.state == "displayed")
            .map(|r| r.t + r.display_latency_ms.unwrap() / 1000.0 - origin).collect();
        disp.sort_by(f64::total_cmp);
        assert_eq!(pm.displayed.len(), disp.len());
        assert_eq!(w.displayed, disp.len());
        assert!(w.dropped > 0 && w.displayed + w.dropped == w.rows);
        for (g, e) in pm.displayed.iter().zip(&disp) {
            assert!((g - e).abs() < 2e-6, "{g} vs {e}");
        }
        // dropped presents: Dropped 1, nothing displayed
        let dropped: Vec<&Vec<String>> = csv.iter().filter(|r| r[c("Dropped")] == "1").collect();
        assert_eq!(dropped.len(), w.dropped);
        assert!(dropped.iter().all(|r| r[c("msUntilDisplayed")] == "0.0000" && r[c("msBetweenDisplayChange")] == "0.0000"));
        // displayed ones after a displayed one: the display change interval is about one frame or two
        let shown: Vec<f64> = csv.iter().filter(|r| r[c("Dropped")] == "0").map(|r| r[c("msBetweenDisplayChange")].parse().unwrap()).collect();
        assert!(shown.iter().skip(1).all(|v| (9.0..=21.0).contains(v)), "{shown:?}");
    }

    #[test]
    fn a_window_keeps_true_intervals_at_its_start() {
        let all = read(&presents_text());
        let w = presentmon_csv(&all, "x.exe", 9, Some((T + 1.0, T + 2.0))).unwrap();
        let (h, csv) = cols(&w.text);
        let c = |n: &str| h.iter().position(|x| x == n).unwrap();
        assert!((99..=101).contains(&w.rows), "{}", w.rows);
        let first: f64 = csv[0][c("msBetweenPresents")].parse().unwrap();
        assert!((first - 10.0).abs() < 0.01, "the first row's interval reaches back before the window: {first}");
        assert!((w.span_s - 0.99).abs() < 0.011, "{}", w.span_s);
        assert!(presentmon_csv(&all, "x.exe", 9, Some((T + 100.0, T + 101.0))).is_none());
    }

    #[test]
    fn measured_window_and_t0() {
        let rep = json!({"segments": [
            {"measured": false, "start_s": 0.0, "end_s": 5.0},
            {"measured": true, "start_s": 5.0, "end_s": 25.0},
            {"measured": true, "start_s": 30.0, "end_s": null},
            {"measured": true, "start_s": 31.0, "end_s": 50.5}]});
        assert_eq!(measured_window(&rep, 100.0), Some((105.0, 150.5)));
        assert_eq!(measured_window(&json!({"segments": []}), 1.0), None);
        assert_eq!(t0_from_markers("{\"event\":\"launch\",\"t\":1}\n{\"event\":\"t0\",\"t\":12.5}\n"), Some(12.5));
    }

    fn tmp(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("gtavi-bench-pmlog-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("data")).unwrap();
        d
    }

    #[test]
    fn write_logs_measured_unelevated_and_presentmon() {
        let rep = json!({"segments": [{"measured": true, "start_s": 0.5, "end_s": 2.5}]});
        // measured: the pass beside the HTML, the whole capture in data/
        let d = tmp("measured");
        let raw = d.join("data");
        std::fs::write(raw.join("run.json"), json!({"process": {"name": "victory.exe", "pid": 9},
            "external_tools": {"present_etw": {"status": "measured"}, "presentmon": {"status": "not_found"}}}).to_string()).unwrap();
        std::fs::write(raw.join("presents.csv"), presents_text()).unwrap();
        std::fs::write(raw.join("markers.jsonl"), format!("{{\"event\":\"t0\",\"t\":{}}}\n", T + 0.5)).unwrap();
        let (rec, made) = write_logs(&raw, &d, &rep);
        assert_eq!(rec["file"], FILE, "{rec}");
        assert_eq!((rec["source"].as_str(), rec["full_capture"].as_str()), (Some("bench"), Some("data/frame-time-log-full.csv")));
        assert_eq!(made, vec![FULL_FILE.to_string()]);
        let pass = std::fs::read_to_string(d.join(FILE)).unwrap();
        let full = std::fs::read_to_string(raw.join(FULL_FILE)).unwrap();
        assert!(pass.lines().count() < full.lines().count());
        assert_eq!(rec["presents"].as_u64().unwrap() as usize, pass.lines().count() - 1);
        let _ = std::fs::remove_dir_all(&d);

        // not elevated: no file, the one line
        let d = tmp("norights");
        let raw = d.join("data");
        std::fs::write(raw.join("run.json"), json!({"external_tools": {"present_etw": {"status": "no_rights", "reason": "access denied"},
            "presentmon": {"status": "not_found"}}}).to_string()).unwrap();
        let (rec, made) = write_logs(&raw, &d, &rep);
        assert_eq!(rec, json!({"file": null, "reason": NOT_ADMIN_LINE}));
        assert!(made.is_empty() && !d.join(FILE).exists() && !raw.join(FULL_FILE).exists());
        // the user's PresentMon measured instead: its CSV is copied unchanged
        let theirs = "Application,ProcessID,SwapChainAddress,PresentRuntime,CPUStartTime,MsUntilDisplayed\nv.exe,9,0xA,DXGI,1.0,2.0\n";
        std::fs::write(raw.join("presentmon.csv"), theirs).unwrap();
        std::fs::write(raw.join("run.json"), json!({"external_tools": {"present_etw": {"status": "not_needed"},
            "presentmon": {"status": "measured"}}}).to_string()).unwrap();
        let (rec, _) = write_logs(&raw, &d, &rep);
        assert_eq!((rec["file"].as_str(), rec["source"].as_str()), (Some(FILE), Some("presentmon")));
        assert_eq!(std::fs::read_to_string(d.join(FILE)).unwrap(), theirs);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn the_record_fits_the_report_schema() {
        let errs = |log: Value| -> Vec<String> {
            let doc = json!({"recording": {"video": {"path": null, "present": false}, "frame_time_log": log}});
            crate::defs::validate_against(&doc, "report.schema.json").into_iter().filter(|e| e.starts_with("recording")).collect()
        };
        let ok = json!({"file": FILE, "format": FORMAT_BENCH, "source": "bench", "scope": "measured pass", "presents": 10, "displayed": 9,
            "dropped": 1, "span_s": 0.1, "swap_chain": "0x1234", "full_capture": "data/frame-time-log-full.csv"});
        assert_eq!(errs(ok), Vec::<String>::new());
        assert_eq!(errs(json!({"file": null, "reason": NOT_ADMIN_LINE})), Vec::<String>::new());
        assert!(!errs(json!({"file": FILE, "source": "elsewhere"})).is_empty());
    }

    #[test]
    fn modes_are_presentmon_words() {
        assert_eq!(mode_name(Mode::HardwareIndependentFlip), "Hardware: Independent Flip");
        assert_eq!(mode_name(Mode::Unknown), "Other");
        assert_eq!(read("epoch_s,flags,sync_interval\n1.5,0x200,1\n")[0].flags, 0x200);
    }
}

// SPDX-License-Identifier: GPL-3.0-or-later
//! Which shot or loading phase each raw row belongs to: after the run, `segment`, `shot`, `role`
//! and `phase` columns are appended to the per-frame CSV and to every sampler CSV, from the same
//! windows the report cuts: the segments ([`crate::report::segment_windows`]: planned windows from
//! t0) and the loading phases ([`crate::report::LoadMarks::phase_windows`]); a row belongs to the
//! window whose `[start, end)` holds its time. Empty cells outside every window and on rows without
//! a time. Additive: every reader finds its columns by name, and the original bytes of each row are
//! kept (the cells are appended to the line).

use std::path::Path;

use serde_json::{json, Value};

/// The appended columns.
pub const COLUMNS: [&str; 4] = ["segment", "shot", "role", "phase"];

/// One segment on the run's clock (epoch seconds).
#[derive(Debug, Clone, PartialEq)]
pub struct SegWindow {
    pub id: String,
    /// the shot's id (None: a settle or transition segment)
    pub shot: Option<String>,
    /// "settle", "measure", ...
    pub role: String,
    pub measured: bool,
    pub start: f64,
    pub end: f64,
}

/// The segment holding time `t` (`start <= t < end`).
pub fn segment_at(windows: &[SegWindow], t: f64) -> Option<&SegWindow> {
    windows.iter().find(|w| w.start <= t && t < w.end)
}

fn cell(s: &str) -> String {
    if s.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

/// How a CSV's rows are placed on the clock.
pub enum RowTime {
    /// a column of epoch seconds (`epoch`, `epoch_s`, `t`)
    EpochS(String),
    /// the per-frame CSV: a column of epoch microseconds, else `origin + elapsed_ms / 1000`
    Frames { epoch_us: Option<String>, elapsed_ms: String, origin_s: Option<f64> },
}

/// `text` with the three columns appended, or why it was left alone. Rows keep their bytes and
/// their line ends; a file that already has a `segment` column is left alone (run twice, same file).
pub fn annotate_csv(text: &str, time: &RowTime, windows: &[SegWindow], phases: &[(String, f64, f64)]) -> Result<(String, usize), String> {
    let bom = text.starts_with('\u{feff}');
    let body = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut lines = body.split_inclusive('\n');
    let head = lines.next().ok_or("empty file")?;
    let (head_text, head_end) = split_end(head);
    let names: Vec<String> = head_text.split(',').map(|h| h.trim().trim_matches('"').to_string()).collect();
    if names.iter().any(|n| n == COLUMNS[0]) {
        return Err("already has a segment column".into());
    }
    let col = |n: &str| names.iter().position(|h| h == n);
    let time_of: Box<dyn Fn(&[&str]) -> Option<f64>> = match time {
        RowTime::EpochS(c) => {
            let i = col(c).ok_or(format!("no {c} column"))?;
            Box::new(move |v: &[&str]| v.get(i).and_then(|s| s.trim().parse::<f64>().ok()))
        }
        RowTime::Frames { epoch_us, elapsed_ms, origin_s } => {
            let ep = epoch_us.as_deref().and_then(col);
            let el = col(elapsed_ms);
            if ep.is_none() && (el.is_none() || origin_s.is_none()) {
                return Err(format!("no epoch column, and no {elapsed_ms} column with a clock origin"));
            }
            let o = *origin_s;
            let per_unit = crate::framelogs::elapsed_ms_per_unit(elapsed_ms);
            Box::new(move |v: &[&str]| match ep {
                Some(i) => v.get(i).and_then(|s| s.trim().parse::<f64>().ok()).map(|us| us / 1e6),
                None => v.get(el?).and_then(|s| s.trim().parse::<f64>().ok()).and_then(|x| o.map(|o| o + x * per_unit / 1000.0)),
            })
        }
    };
    let mut out = String::with_capacity(text.len() + text.len() / 4);
    if bom {
        out.push('\u{feff}');
    }
    out.push_str(head_text);
    out.push_str(",segment,shot,role,phase");
    out.push_str(head_end);
    let mut labelled = 0;
    for line in lines {
        let (t, end) = split_end(line);
        if t.trim().is_empty() {
            out.push_str(line);
            continue;
        }
        let v: Vec<&str> = t.split(',').collect();
        let ts = time_of(&v);
        let w = ts.and_then(|ts| segment_at(windows, ts));
        let ph = ts.and_then(|ts| phases.iter().find(|p| p.1 <= ts && ts < p.2)).map(|p| cell(&p.0)).unwrap_or_default();
        out.push_str(t);
        match w {
            Some(w) => {
                labelled += 1;
                out.push_str(&format!(",{},{},{},{ph}", cell(&w.id), cell(w.shot.as_deref().unwrap_or("")), cell(&w.role)));
            }
            None => out.push_str(&format!(",,,,{ph}")),
        }
        out.push_str(end);
    }
    Ok((out, labelled))
}

fn split_end(line: &str) -> (&str, &str) {
    if let Some(t) = line.strip_suffix("\r\n") {
        (t, "\r\n")
    } else if let Some(t) = line.strip_suffix('\n') {
        (t, "\n")
    } else {
        (line, "")
    }
}

/// The run folder's CSVs that get the columns: the sampler files (epoch seconds) and the per-frame
/// CSV when run.json's `frame_log` is a `csv-header` file. Other frame logs (`frame-epoch-us`
/// text, the present trace) keep their format: their readers expect fixed fields.
pub fn targets(meta: &Value) -> Vec<(String, RowTime)> {
    let mut v: Vec<(String, RowTime)> = [("procmem.csv", "epoch"), ("gpumem.csv", "epoch"), ("host.csv", "epoch"), ("gpu.csv", "epoch"),
        ("gpuengine.csv", "epoch"), ("presents.csv", "epoch_s"), ("camera-hold.csv", "t")]
        .into_iter().map(|(f, c)| (f.to_string(), RowTime::EpochS(c.into()))).collect();
    let spec = meta.get("frame_log").filter(|v| !v.is_null()).cloned()
        .unwrap_or(json!({"kind": "csv-header", "file": "frames.csv", "columns": {"frame_ms": "frame_ms", "elapsed_ms": "elapsed_ms"}}));
    if spec.get("kind").and_then(|v| v.as_str()) == Some("csv-header") {
        let cols = spec.get("columns");
        let c = |k: &str| cols.and_then(|c| c.get(k)).and_then(|v| v.as_str()).map(String::from);
        v.insert(0, (spec.get("file").and_then(|v| v.as_str()).unwrap_or("frames.csv").to_string(), RowTime::Frames {
            epoch_us: c("epoch_us"), elapsed_ms: c("elapsed_ms").unwrap_or_else(|| "elapsed_ms".into()),
            origin_s: meta.pointer("/clock/frames_epoch_origin_s").and_then(|v| v.as_f64()),
        }));
    }
    v
}

/// Append the columns to every target CSV present in `folder`. `frames_ok` false (the layer may
/// still be writing its per-frame file) leaves the per-frame CSV alone. One record per file:
/// `{"file", "rows_in_segments"}` or `{"file", "skipped": why}`.
pub fn annotate_folder(folder: &Path, meta: &Value, windows: &[SegWindow], phases: &[(String, f64, f64)], frames_ok: bool) -> Vec<Value> {
    let mut out = vec![];
    for (name, time) in targets(meta) {
        let p = folder.join(&name);
        if !p.is_file() {
            continue;
        }
        if matches!(time, RowTime::Frames { .. }) && !frames_ok {
            out.push(json!({"file": name, "skipped": "the game had not exited: its per-frame file may still be written"}));
            continue;
        }
        let r = std::fs::read_to_string(&p).map_err(|e| e.to_string())
            .and_then(|t| annotate_csv(&t, &time, windows, phases))
            .and_then(|(t, n)| std::fs::write(&p, t).map(|_| n).map_err(|e| e.to_string()));
        out.push(match r {
            Ok(n) => json!({"file": name, "rows_in_segments": n}),
            Err(e) => json!({"file": name, "skipped": e}),
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wins() -> Vec<SegWindow> {
        let w = |id: &str, shot: Option<&str>, role: &str, a: f64, b: f64| SegWindow {
            id: id.into(), shot: shot.map(String::from), role: role.into(), measured: role == "measure", start: a, end: b };
        vec![w("settle-1", None, "settle", 100.0, 110.0), w("s1-measure", Some("s1"), "measure", 110.0, 130.0),
             w("s2-measure", Some("s2"), "measure", 130.0, 150.0)]
    }

    fn phases() -> Vec<(String, f64, f64)> {
        vec![("launch_to_window".into(), 50.0, 60.0), ("first_world_frame_to_ready".into(), 90.0, 99.0)]
    }

    #[test]
    fn sampler_rows_get_their_segment_shot_and_loading_phase() {
        let text = "epoch,working_set\n55,0\n95,0\n99.5,1\n105,2\n110,3\n129.999,4\n130,5\n\n150,6\n";
        let (out, n) = annotate_csv(text, &RowTime::EpochS("epoch".into()), &wins(), &phases()).unwrap();
        assert_eq!(out, "epoch,working_set,segment,shot,role,phase\n55,0,,,,launch_to_window\n95,0,,,,first_world_frame_to_ready\n99.5,1,,,,\n\
                         105,2,settle-1,,settle,\n110,3,s1-measure,s1,measure,\n129.999,4,s1-measure,s1,measure,\n130,5,s2-measure,s2,measure,\n\n150,6,,,,\n");
        assert_eq!(n, 4);
        assert!(annotate_csv(&out, &RowTime::EpochS("epoch".into()), &wins(), &phases()).is_err(), "never twice");
    }

    #[test]
    fn frame_rows_are_placed_by_the_origin_or_their_epoch() {
        let el = RowTime::Frames { epoch_us: None, elapsed_ms: "elapsed_ms".into(), origin_s: Some(100.0) };
        let text = "frame,elapsed_ms,frame_ms,draws\r\n1,9000.0,16.6,3000\r\n2,10000.0,16.6,3000\r\n3,30500,16.6,3000\r\n";
        let (out, n) = annotate_csv(text, &el, &wins(), &[]).unwrap();
        assert_eq!(out, "frame,elapsed_ms,frame_ms,draws,segment,shot,role,phase\r\n1,9000.0,16.6,3000,settle-1,,settle,\r\n\
                         2,10000.0,16.6,3000,s1-measure,s1,measure,\r\n3,30500,16.6,3000,s2-measure,s2,measure,\r\n");
        assert_eq!(n, 3);
        let ep = RowTime::Frames { epoch_us: Some("epoch_us".into()), elapsed_ms: "elapsed_ms".into(), origin_s: None };
        let (out, _) = annotate_csv("frame_ms,epoch_us\n16.6,120000000\n", &ep, &wins(), &[]).unwrap();
        assert_eq!(out, "frame_ms,epoch_us,segment,shot,role,phase\n16.6,120000000,s1-measure,s1,measure,\n");
        let none = RowTime::Frames { epoch_us: None, elapsed_ms: "elapsed_ms".into(), origin_s: None };
        assert!(annotate_csv(text, &none, &wins(), &[]).is_err(), "no clock: left alone");
        // jaxe-amd's elapsed_s column is seconds: the same rows as above in seconds land in the same segments
        let secs = RowTime::Frames { epoch_us: None, elapsed_ms: "elapsed_s".into(), origin_s: Some(100.0) };
        let (out, n) = annotate_csv("elapsed_s,dt_ms,draws\n9.000,16.6,3000\n10.000,16.6,3000\n30.500,16.6,3000\n", &secs, &wins(), &[]).unwrap();
        assert_eq!(out, "elapsed_s,dt_ms,draws,segment,shot,role,phase\n9.000,16.6,3000,settle-1,,settle,\n\
                         10.000,16.6,3000,s1-measure,s1,measure,\n30.500,16.6,3000,s2-measure,s2,measure,\n");
        assert_eq!(n, 3);
    }

    #[test]
    fn the_folder_pass_skips_a_frame_file_still_being_written() {
        let d = std::env::temp_dir().join(format!("bench-core-segcols-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("frames.csv"), "frame,elapsed_ms,frame_ms,draws\n1,15000,16.6,3000\n").unwrap();
        std::fs::write(d.join("host.csv"), "epoch,host_cpu_pct\n115,10\n").unwrap();
        let meta = json!({"clock": {"frames_epoch_origin_s": 100.0}});
        let r = annotate_folder(&d, &meta, &wins(), &phases(), false);
        assert_eq!(r[0]["file"], "frames.csv");
        assert!(r[0]["skipped"].is_string(), "{r:?}");
        assert_eq!(r[1], json!({"file": "host.csv", "rows_in_segments": 1}));
        assert_eq!(std::fs::read_to_string(d.join("host.csv")).unwrap(), "epoch,host_cpu_pct,segment,shot,role,phase\n115,10,s1-measure,s1,measure,\n");
        let r = annotate_folder(&d, &meta, &wins(), &phases(), true);
        assert_eq!(r[0], json!({"file": "frames.csv", "rows_in_segments": 1}));
        assert!(r[1]["skipped"].is_string(), "host.csv is not annotated twice");
        let _ = std::fs::remove_dir_all(&d);
    }
}

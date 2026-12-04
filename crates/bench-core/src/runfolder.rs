// SPDX-License-Identifier: GPL-3.0-or-later
//! Read a recorded run folder (`gtavi-bench/run/1` or the legacy bench layout) into `RunData`.
//! Files only (std::fs); nothing starts or attaches to a process.

use crate::framelogs::{self, parse_stats_line};
use crate::pyfmt::truthy;
use crate::shadercache::CompileLine;
use crate::stats::SummaryLine;
use chrono::NaiveDateTime;
use indexmap::IndexMap;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

pub const NATIVE_SCHEMA: &str = "gtavi-bench/run/1";
pub const WORLD_DRAWS: f64 = 1000.0;

fn rx(c: &'static OnceLock<regex::Regex>, p: &str) -> &'static regex::Regex {
    c.get_or_init(|| regex::Regex::new(p).unwrap())
}

/// Remove machine-specific details (absolute paths, machine names, user folders) from text.
pub fn scrub(text: &str) -> String {
    static W: OnceLock<regex::Regex> = OnceLock::new();
    static U: OnceLock<regex::Regex> = OnceLock::new();
    static S: OnceLock<regex::Regex> = OnceLock::new();
    static B: OnceLock<regex::Regex> = OnceLock::new();
    let t = rx(&W, r#"(?:\\\\\?\\)?\b[A-Za-z]:(?:\\\\|\\|/)[^\s"'<>|,;=]*"#).replace_all(text, |c: &regex::Captures| {
        let p = c[0].trim_end_matches(['\\', '/']);
        let base = rx(&B, r"[\\/]+").split(p).last().unwrap_or("").to_string();
        format!("<path>/{}", if c[0].is_empty() { c[0].to_string() } else { base })
    });
    // \\NAME\ (not \\?\) -> \\HOST\  (the regex crate has no look-ahead: check the name by hand)
    let t = rx(&U, r"\\\\([A-Za-z0-9_.?-]+)\\").replace_all(&t, |c: &regex::Captures| {
        if c[1].starts_with('?') { c[0].to_string() } else { "\\\\HOST\\".to_string() }
    });
    rx(&S, r"(?i)(users[\\/]+)[^\\/\s\x22']+").replace_all(&t, "${1}<user>").into_owned()
}

#[derive(Clone, Debug, Default)]
pub struct ProcMem {
    pub t: f64,
    pub working_set: Option<f64>,
    pub private_working_set: Option<f64>,
    pub private_bytes: Option<f64>,
    pub shared_commit: Option<f64>,
    pub page_faults: Option<f64>,
    pub hard_faults: Option<f64>,
    pub host_available_mb: Option<f64>,
    pub host_pages_input_s: Option<f64>,
    pub io_read_bytes: Option<f64>,
    pub io_write_bytes: Option<f64>,
}

impl ProcMem {
    pub fn get(&self, name: &str) -> Option<f64> {
        match name {
            "working_set" => self.working_set,
            "private_working_set" => self.private_working_set,
            "private_bytes" => self.private_bytes,
            "shared_commit" => self.shared_commit,
            "page_faults" => self.page_faults,
            "hard_faults" => self.hard_faults,
            "host_available_mb" => self.host_available_mb,
            "host_pages_input_s" => self.host_pages_input_s,
            "io_read_bytes" => self.io_read_bytes,
            "io_write_bytes" => self.io_write_bytes,
            _ => None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct HostLine {
    pub t: f64,
    pub fps: f64,
    pub ms: f64,
    pub draws: f64,
    pub making: Option<i64>,
}

#[derive(Clone, Debug)]
pub struct CameraSample {
    pub t: f64,
    pub max_abs_dev: f64,
    pub identical: bool,
    pub clock_flag: Option<i64>,
    pub clock_hms: Option<String>,
}

/// Everything the report builder reads from a run folder.
#[derive(Clone, Debug, Default)]
pub struct RunData {
    pub layout: String,
    pub folder: PathBuf,
    pub run_id: String,
    pub process_name: String,
    pub pid: Option<i64>,
    pub frames: Option<Vec<(f64, f64)>>,
    /// present-trace.csv (displayed frames, generated ones included), when recorded
    pub presents: Option<Vec<(f64, f64)>>,
    /// why `presents` is None
    pub presents_reason: Option<String>,
    pub summary_lines: Option<Vec<SummaryLine>>,
    pub host_lines: Vec<HostLine>,
    pub procmem: Vec<ProcMem>,
    pub gpumem: Vec<(f64, Option<f64>, Option<f64>)>,
    /// gpuengine.csv: PDH "GPU Engine" utilisation of the game PID by engine kind (epoch + columns)
    pub gpu_engine: Vec<IndexMap<String, Option<f64>>>,
    /// presents.csv: one row per present of the game PID (the tool's own ETW capture)
    pub present_rows: Option<Vec<crate::presents::PresentRow>>,
    pub proc_cpu: Vec<(f64, f64)>,
    pub host_cpu: Vec<(f64, f64)>,
    pub disk: Vec<IndexMap<String, f64>>,
    pub camera: Vec<CameraSample>,
    pub events: Vec<Value>,
    pub markers: Vec<Value>,
    pub switches: IndexMap<String, String>,
    pub menu: IndexMap<String, String>,
    pub console: Option<String>,
    pub output_size: Option<(i64, i64)>,
    pub adapter: Option<String>,
    pub log_times: Vec<f64>,
    pub pressure_times: Vec<f64>,
    pub provenance: serde_json::Map<String, Value>,
    pub gpu_telemetry: Vec<IndexMap<String, Option<f64>>>,
    pub busiest_core: Vec<(f64, f64)>,
    pub system: Option<Value>,
    pub pretest: Option<Value>,
    pub meta: Value,
    pub video: Value,
    pub files: Vec<Value>,
}

fn match_ev(e: &Value, name: &str, m: &[(&str, Value)]) -> bool {
    e.get("event").and_then(|v| v.as_str()) == Some(name) && m.iter().all(|(k, v)| e.get(*k).map(|x| x == v).unwrap_or(v.is_null()))
}

impl RunData {
    pub fn event(&self, name: &str, m: &[(&str, Value)]) -> Option<&Value> {
        self.events.iter().find(|e| match_ev(e, name, m))
    }
    pub fn t_launch(&self) -> Option<f64> {
        self.event("launch", &[]).and_then(|e| e["t"].as_f64())
    }
    pub fn t_first_3d_frame(&self) -> Option<f64> {
        if let Some(e) = self.event("nav-done", &[]).or_else(|| self.event("first_3d_frame", &[])).or_else(|| self.event("world", &[])) /* "world": run folders before the rename */ {
            return e["t"].as_f64();
        }
        self.host_lines.iter().find(|h| h.draws >= WORLD_DRAWS).map(|h| h.t)
    }
    pub fn t_pin(&self) -> Option<f64> {
        self.event("camfreeze", &[("action", json!("patch"))]).or_else(|| self.event("camera-pinned", &[])).and_then(|e| e["t"].as_f64())
    }
    pub fn compile_lines(&self) -> Vec<CompileLine> {
        self.host_lines.iter().map(|h| CompileLine { t: h.t, making: h.making }).collect()
    }
    pub fn readback_input(&self) -> crate::layers::ReadbackInput {
        crate::layers::ReadbackInput { switches: self.switches.clone(), menu: self.menu.clone(), console: self.console.clone(), output_size: self.output_size }
    }
}

pub fn detect_layout(folder: &Path) -> Result<String, String> {
    let rj = folder.join("run.json");
    if rj.is_file() {
        let v: Value = serde_json::from_str(&read_text(&rj)).map_err(|e| e.to_string())?;
        let s = v.get("schema").and_then(|s| s.as_str());
        if s == Some(NATIVE_SCHEMA) {
            return Ok(NATIVE_SCHEMA.into());
        }
        return Err(format!("{}: unknown run schema {}", rj.display(), crate::pyfmt::py_repr(v.get("schema").unwrap_or(&Value::Null))));
    }
    if folder.join("events.jsonl").is_file() && folder.join("play-log.log").is_file() {
        return Ok("legacy-bench".into());
    }
    Err(format!("{}: neither a {NATIVE_SCHEMA} run (run.json) nor a legacy bench run (events.jsonl + play-log.log)", folder.display()))
}

fn read_text(p: &Path) -> String {
    let b = std::fs::read(p).unwrap_or_default();
    let s = String::from_utf8_lossy(&b).into_owned();
    s.strip_prefix('\u{feff}').map(String::from).unwrap_or(s)
}

pub fn sha256_file(p: &Path) -> String {
    hex::encode(Sha256::digest(std::fs::read(p).unwrap_or_default()))
}

pub fn load(folder: &Path, hash_video: bool) -> Result<RunData, String> {
    let layout = detect_layout(folder)?;
    let mut run = if layout == NATIVE_SCHEMA { load_native(folder)? } else { load_legacy(folder)? };
    load_present_trace(&mut run, folder);
    for (name, which) in [("system.json", 0), ("pretest.json", 1)] {
        let f = folder.join(name);
        if f.is_file() {
            let v: Value = serde_json::from_str(&read_text(&f)).map_err(|e| e.to_string())?;
            if which == 0 { run.system = Some(v) } else { run.pretest = Some(v) }
        }
    }
    run.files = file_list(folder);
    run.video = video(folder, hash_video);
    video_details(folder, &run.meta, &mut run.video);
    Ok(run)
}

/// The layer's present trace (one row per Present call, generated frames included), for the
/// framegen counts. run.json may name it (`present_trace`: file, column, origin_s); the
/// default is `present-trace.csv`, column 4, placed on the clock by `clock.frames_epoch_origin_s`.
fn load_present_trace(run: &mut RunData, folder: &Path) {
    let spec = run.meta.get("present_trace").filter(|v| truthy(v)).cloned().unwrap_or(json!({}));
    let name = spec.get("file").and_then(|v| v.as_str()).unwrap_or("present-trace.csv").to_string();
    let p = folder.join(&name);
    if !p.is_file() {
        run.presents_reason = Some("no present trace recorded".into());
        return;
    }
    let origin = match spec.get("origin_s") {
        Some(v) => v.as_f64(),
        None => run.meta.pointer("/clock/frames_epoch_origin_s").and_then(|v| v.as_f64()),
    };
    let Some(origin) = origin else {
        run.presents_reason = Some(format!("{name} has no clock origin (run.json clock.frames_epoch_origin_s)"));
        return;
    };
    let column = spec.get("column").and_then(|v| v.as_u64()).unwrap_or(4) as usize;
    run.presents = Some(framelogs::read_present_trace(&read_text(&p), origin, column));
}

const KEEP: [&str; 23] = ["run.json", "frames.csv", "markers.jsonl", "procmem.csv", "gpumem.csv", "host.csv", "events.jsonl",
    "play-log.log", "pidmem.csv", "mem.csv", "hostcpu.csv", "dsamp.csv", "camera-hold.csv", "gate.json",
    "victory-settings.txt", "source.json", "system.json", "pretest.json", "gpu.csv", "frame-times.txt", "present-trace.csv",
    "gpuengine.csv", "presents.csv"];

fn file_list(folder: &Path) -> Vec<Value> {
    KEEP.iter().filter_map(|n| {
        let p = folder.join(n);
        let md = std::fs::metadata(&p).ok().filter(|m| m.is_file())?;
        Some(json!({"name": n, "bytes": md.len(), "sha256": sha256_file(&p)}))
    }).collect()
}

fn video(folder: &Path, hash: bool) -> Value {
    let p = folder.join("video.mp4");
    if let Ok(md) = std::fs::metadata(&p) {
        if md.is_file() {
            return json!({"path": "video.mp4", "present": true, "bytes": md.len(), "sha256": if hash { json!(sha256_file(&p)) } else { Value::Null }});
        }
    }
    let r = folder.join("video.ref.json");
    if r.is_file() {
        let d: Value = serde_json::from_str(&read_text(&r)).unwrap_or(json!({}));
        return json!({"path": d.get("path").cloned().unwrap_or(json!("video.mp4")), "present": false,
                      "bytes": d.get("bytes").cloned().unwrap_or(Value::Null), "sha256": d.get("sha256").cloned().unwrap_or(Value::Null),
                      "note": "recording kept with the source run, not in this folder"});
    }
    json!({"path": null, "present": false, "bytes": null, "sha256": null, "note": "no recording found"})
}

/// What the tool's own recorder wrote beside the video (run.json `video.recorder`, the markers
/// file, the stills and their contact sheet), added to `recording.video` when present.
fn video_details(folder: &Path, meta: &Value, v: &mut Value) {
    let rec = meta.pointer("/video/recorder").filter(|r| r.is_object());
    if let Some(r) = rec {
        let keep = ["width", "height", "fps", "encoder", "duration_s", "frames_written", "frames_dropped", "frames_captured",
                    "capture_cpu_s", "encoder_cpu_s", "worker_cpu_s", "cpu_core_share", "cost_high", "border_disabled"];
        let mut m = serde_json::Map::new();
        for k in keep {
            if let Some(x) = r.get(k) {
                m.insert(k.into(), x.clone());
            }
        }
        v["recorder"] = Value::Object(m);
    }
    if folder.join("video-markers.json").is_file() {
        v["markers"] = json!("video-markers.json");
    }
    // the shot stills: the stills worker's stills.json (2026-12-04, independent of the video), or an
    // older run's recorder stills
    let sj: Option<Value> = folder.join("stills.json").is_file().then(|| serde_json::from_str(&read_text(&folder.join("stills.json"))).ok()).flatten();
    let from_json: Vec<String> = sj.as_ref().and_then(|d| d["shots"].as_array()).into_iter().flatten()
        .filter_map(|s| s["file"].as_str()).filter(|f| folder.join(f).is_file()).map(String::from).collect();
    let stills: Vec<String> = if !from_json.is_empty() { from_json } else {
        rec.and_then(|r| r["stills"].as_array()).into_iter().flatten()
            .filter_map(|s| s["file"].as_str()).filter(|f| folder.join(f).is_file()).map(String::from).collect()
    };
    if let Some(h) = sj.as_ref().and_then(|d| d["hero"]["file"].as_str()).filter(|f| folder.join(f).is_file()) {
        v["hero_still"] = json!(h);
    }
    if !stills.is_empty() {
        v["stills"] = json!(stills);
    }
    if folder.join("stills").join("contact.jpg").is_file() {
        v["contact_sheet"] = json!("stills/contact.jpg");
    }
}

fn read_events(p: &Path) -> Vec<Value> {
    if !p.is_file() {
        return vec![];
    }
    read_text(p).lines().filter(|l| !l.trim().is_empty()).filter_map(|l| serde_json::from_str(l).ok()).collect()
}

/// csv.DictReader rows (header -> value); short rows miss the trailing keys.
fn dict_rows(text: &str) -> Vec<IndexMap<String, String>> {
    let mut rdr = csv::ReaderBuilder::new().flexible(true).has_headers(true).from_reader(text.as_bytes());
    let Ok(h) = rdr.headers().cloned() else { return vec![] };
    rdr.records().flatten().filter(|r| !(r.len() == 1 && r.get(0) == Some("")) && r.len() > 0)
        .map(|r| h.iter().zip(r.iter()).map(|(k, v)| (k.to_string(), v.to_string())).collect()).collect()
}

fn simple_csv(p: &Path) -> Vec<IndexMap<String, String>> {
    if !p.is_file() {
        return vec![];
    }
    dict_rows(&read_text(p))
}

fn fl(s: &str) -> Option<f64> {
    s.trim().parse().ok()
}

fn read_pidmem(p: &Path) -> Vec<ProcMem> {
    let mut out = vec![];
    for r in simple_csv(p) {
        let opt = |k: &str| -> Result<Option<f64>, ()> {
            match r.get(k) {
                Some(v) if !v.is_empty() => fl(v).map(Some).ok_or(()),
                _ => Ok(None),
            }
        };
        let req = |k: &str| -> Result<f64, ()> { r.get(k).and_then(|v| fl(v)).ok_or(()) };
        let row = (|| -> Result<ProcMem, ()> {
            Ok(ProcMem {
                t: req("epoch")?,
                working_set: Some(req("working_set")?),
                private_working_set: opt("private_working_set")?,
                private_bytes: Some(req("private_bytes")?),
                shared_commit: opt("shared_commit")?,
                page_faults: opt("page_faults")?,
                hard_faults: match r.get("proc_hard_faults").map(|s| s.as_str()) {
                    None | Some("") | Some("-1") => None,
                    Some(v) => Some(fl(v).ok_or(())?),
                },
                host_available_mb: opt("host_available_mb")?,
                host_pages_input_s: opt("host_pages_input_s")?,
                io_read_bytes: opt("io_read_bytes")?,
                io_write_bytes: opt("io_write_bytes")?,
            })
        })();
        if let Ok(row) = row {
            out.push(row);
        }
    }
    out
}

/// GPU dedicated/shared bytes and process CPU from a typeperf CSV (first header: time zone bias).
fn read_typeperf(p: &Path) -> (Vec<(f64, Option<f64>, Option<f64>)>, Vec<(f64, f64)>) {
    if !p.is_file() {
        return (vec![], vec![]);
    }
    let text = read_text(p);
    let mut rdr = csv::ReaderBuilder::new().flexible(true).has_headers(false).from_reader(text.as_bytes());
    let rows: Vec<Vec<String>> = rdr.records().flatten().map(|r| r.iter().map(String::from).collect()).collect();
    let Some(head) = rows.first() else { return (vec![], vec![]) };
    static BIAS: OnceLock<regex::Regex> = OnceLock::new();
    let bias: i64 = rx(&BIAS, r#"\((-?\d+)\)"?$"#).captures(head[0].trim()).and_then(|c| c[1].parse().ok()).unwrap_or(0);
    let ded = head.iter().position(|h| h.ends_with("\\Dedicated Usage"));
    let sha = head.iter().position(|h| h.ends_with("\\Shared Usage"));
    let cpu = head.iter().position(|h| { let l = h.to_lowercase(); l.contains("processor") || l.contains("processeur") });
    let (mut gpu, mut proc) = (vec![], vec![]);
    for r in &rows[1..] {
        let Some(t0) = r.first().and_then(|s| NaiveDateTime::parse_from_str(s, "%m/%d/%Y %H:%M:%S%.f").ok()) else { continue };
        let t = (t0 + chrono::Duration::minutes(bias)).and_utc().timestamp_micros() as f64 / 1e6;
        let num = |i: Option<usize>| i.and_then(|i| r.get(i)).filter(|s| !s.trim().is_empty()).and_then(|s| fl(s));
        if ded.is_some() || sha.is_some() {
            gpu.push((t, num(ded), num(sha)));
        }
        if let Some(c) = num(cpu) {
            proc.push((t, c));
        }
    }
    (gpu, proc)
}


/// '# console=series-x build=release switches: A=1 B=2' -> (console, switches)
pub fn parse_switch_line(line: &str) -> (Option<String>, IndexMap<String, String>) {
    static C: OnceLock<regex::Regex> = OnceLock::new();
    static N: OnceLock<regex::Regex> = OnceLock::new();
    let console = rx(&C, r"console=(\S+)").captures(line).map(|c| c[1].to_string());
    let mut sw = IndexMap::new();
    if let Some((_, rest)) = line.split_once("switches:") {
        let rest = rest.trim();
        // a value runs up to the next ' VICTORY_NAME=' at the top level
        let names: Vec<regex::Match> = rx(&N, r"(?:^| )(VICTORY_[A-Z0-9_]+)=").find_iter(rest).collect();
        for (i, m) in names.iter().enumerate() {
            let s = m.as_str().trim_start();
            let name = &s[..s.len() - 1];
            let end = names.get(i + 1).map(|n| n.start()).unwrap_or(rest.len());
            sw.insert(name.to_string(), scrub(rest[m.end()..end].trim()));
        }
    }
    (console, sw)
}

fn parse_play_log(run: &mut RunData, p: &Path, local: Option<&framelogs::LocalClock>) {
    static TIMES: OnceLock<regex::Regex> = OnceLock::new();
    static WIN: OnceLock<regex::Regex> = OnceLock::new();
    static AD: OnceLock<regex::Regex> = OnceLock::new();
    let times = rx(&TIMES, r"frame times: (\d+) frames, median ([\d.]+) ms, p95 ([\d.]+), p99 ([\d.]+), longest ([\d.]+); (\d+) over 50 ms, (\d+) over 100 ms");
    let mut prev_t: Option<f64> = None;
    let mut lines = vec![];
    for raw in read_text(p).split_inclusive('\n') {
        let line = &*framelogs::strip_ansi(raw);
        if line.starts_with("# console=") && run.switches.is_empty() {
            let (c, s) = parse_switch_line(line.trim_end_matches(['\n', '\r']));
            run.console = c;
            run.switches = s;
            continue;
        }
        let Some(t) = framelogs::log_time(line, local) else { continue };
        run.log_times.push(t);
        if line.contains("frame times:") {
            if let Some(m) = times.captures(line) {
                let span = prev_t.map(|p| t - p);
                prev_t = Some(t);
                if let Some(span) = span {
                    lines.push(SummaryLine { t_end: t, span_s: span, frames: m[1].parse().unwrap(), median_ms: m[2].parse().unwrap(),
                        p95_ms: m[3].parse().unwrap(), p99_ms: m[4].parse().unwrap(), longest_ms: m[5].parse().unwrap(),
                        over_50: m[6].parse().unwrap(), over_100: m[7].parse().unwrap() });
                }
            }
            continue;
        }
        if framelogs::is_stats_line(line) {
            if let Some(h) = parse_stats_line(line) {
                run.host_lines.push(HostLine { t, fps: h.fps, ms: h.ms, draws: h.draws.trunc(), making: h.making });
                continue;
            }
        }
        if line.contains("host memory pressure: limiting") {
            run.pressure_times.push(t);
            continue;
        }
        if let Some(m) = rx(&WIN, r"presenting to a window width=(\d+) height=(\d+)").captures(line) {
            if run.output_size.is_none() {
                run.output_size = Some((m[1].parse().unwrap(), m[2].parse().unwrap()));
                continue;
            }
        }
        if let Some(m) = rx(&AD, r"adapter=(.+?) own_memory_mb=(\d+)").captures(line) {
            if run.adapter.is_none() {
                run.adapter = Some(m[1].trim().to_string());
            }
        }
    }
    run.summary_lines = Some(lines);
}

fn read_camera_hold(run: &mut RunData, p: &Path) {
    for r in simple_csv(p) {
        let s = (|| -> Option<CameraSample> {
            let _ = (fl(r.get("x")?)?, fl(r.get("y")?)?, fl(r.get("z")?)?);
            Some(CameraSample {
                t: fl(r.get("t")?)?,
                max_abs_dev: fl(r.get("max_abs_dev")?)?,
                identical: r.get("identical")? == "1",
                clock_flag: match r.get("clock_flag").map(|s| s.as_str()) { None | Some("") => None, Some(v) => Some(v.trim().parse().ok()?) },
                clock_hms: r.get("clock_hms").filter(|s| !s.is_empty()).cloned(),
            })
        })();
        if let Some(s) = s {
            run.camera.push(s);
        }
    }
}

fn load_legacy(folder: &Path) -> Result<RunData, String> {
    let mut run_id = folder.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let src = folder.join("source.json");
    if src.is_file() {
        let v: Value = serde_json::from_str(&read_text(&src)).map_err(|e| e.to_string())?;
        if let Some(s) = v.get("source_run").and_then(|s| s.as_str()).filter(|s| !s.is_empty()) {
            run_id = s.into();
        }
    }
    let mut run = RunData { layout: "legacy-bench".into(), folder: folder.into(), run_id, process_name: "victory.exe".into(), meta: json!({}), ..Default::default() };
    run.events = read_events(&folder.join("events.jsonl"));
    run.pid = run.event("launch", &[]).and_then(|e| e.get("pid")).and_then(|v| v.as_i64());
    parse_play_log(&mut run, &folder.join("play-log.log"), None);
    run.procmem = read_pidmem(&folder.join("pidmem.csv"));
    run.gpumem = read_typeperf(&folder.join("mem.csv")).0;
    for r in simple_csv(&folder.join("hostcpu.csv")) {
        if let (Some(t), Some(h), Some(v)) = (r.get("epoch").and_then(|s| fl(s)), r.get("host_cpu_pct").and_then(|s| fl(s)), r.get("victory_cpu_pct").and_then(|s| fl(s))) {
            run.host_cpu.push((t, h));
            run.proc_cpu.push((t, v));
        }
    }
    for r in simple_csv(&folder.join("dsamp.csv")) {
        let row: Option<IndexMap<String, f64>> = r.iter().filter(|(_, v)| !v.is_empty()).map(|(k, v)| fl(v).map(|x| (k.clone(), x))).collect();
        if let Some(row) = row {
            run.disk.push(row);
        }
    }
    read_camera_hold(&mut run, &folder.join("camera-hold.csv"));
    let menu = folder.join("victory-settings.txt");
    if menu.is_file() {
        for l in read_text(&menu).lines() {
            if let Some((k, v)) = l.split_once('=').filter(|_| !l.starts_with('#')) {
                run.menu.insert(k.trim().into(), scrub(v.trim()));
            }
        }
    }
    let gate = folder.join("gate.json");
    if gate.is_file() {
        let g: Value = serde_json::from_str(&read_text(&gate)).map_err(|e| e.to_string())?;
        let h = |k: &str| g.get(k).and_then(|v| v.as_str()).filter(|s| !s.is_empty()).map(|s| json!(s.to_lowercase())).unwrap_or(Value::Null);
        run.provenance.insert("layer_exe_sha256".into(), h("layer_sha256"));
        run.provenance.insert("game_exe_sha256".into(), h("game_sha256"));
    }
    let so = folder.join("stdout.txt");
    if so.is_file() {
        static B: OnceLock<regex::Regex> = OnceLock::new();
        for l in read_text(&so).lines().take(40) {
            if let Some(m) = rx(&B, r"^build\s+(.+?)\s+\(([0-9a-f]{64})\)").captures(l.trim()) {
                run.provenance.insert("game_build_label".into(), json!(&m[1]));
                run.provenance.insert("game_build_id".into(), json!(&m[2]));
            }
        }
    }
    Ok(run)
}

fn load_native(folder: &Path) -> Result<RunData, String> {
    let meta: Value = serde_json::from_str(&read_text(&folder.join("run.json"))).map_err(|e| e.to_string())?;
    let s = |v: Option<&Value>| v.and_then(|x| x.as_str()).map(String::from);
    let mut run = RunData {
        layout: NATIVE_SCHEMA.into(),
        folder: folder.into(),
        run_id: s(meta.get("run_id")).unwrap_or_else(|| folder.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default()),
        process_name: s(meta.pointer("/process/name")).unwrap_or_else(|| "victory.exe".into()),
        pid: meta.pointer("/process/pid").and_then(|v| v.as_i64()),
        ..Default::default()
    };
    run.events = read_events(&folder.join("events.jsonl"));
    run.markers = read_events(&folder.join("markers.jsonl"));
    for (k, target) in [("switches", 0), ("menu", 1)] {
        for (kk, v) in meta.get(k).and_then(|m| m.as_object()).into_iter().flatten() {
            let v = scrub(&crate::pyfmt::py_str(v));
            if target == 0 { run.switches.insert(kk.clone(), v) } else { run.menu.insert(kk.clone(), v) };
        }
    }
    run.console = s(meta.get("console"));
    if let Some(a) = meta.get("output_size").and_then(|v| v.as_array()).filter(|a| a.len() == 2) {
        run.output_size = Some((a[0].as_i64().unwrap_or(0), a[1].as_i64().unwrap_or(0)));
    }
    run.adapter = s(meta.get("adapter"));
    if let Some(p) = meta.get("provenance").and_then(|p| p.as_object()) {
        run.provenance.extend(p.clone());
    }
    let origin = meta.pointer("/clock/frames_epoch_origin_s").and_then(|v| v.as_f64());
    let spec = meta.get("frame_log").filter(|v| !v.is_null()).cloned()
        .unwrap_or(json!({"kind": "csv-header", "file": "frames.csv", "columns": {"frame_ms": "frame_ms", "elapsed_ms": "elapsed_ms"}}));
    if folder.join("play-log.log").is_file() {
        let local: Option<framelogs::LocalClock> = meta.pointer("/clock/log_local").and_then(|v| serde_json::from_value(v.clone()).ok());
        parse_play_log(&mut run, &folder.join("play-log.log"), local.as_ref());
    }
    let flog = folder.join(spec.get("file").and_then(|v| v.as_str()).unwrap_or("frames.csv"));
    let kind = spec.get("kind").and_then(|v| v.as_str()).unwrap_or("");
    if ["csv-header", "frame-epoch-us", "present-trace"].contains(&kind) && flog.is_file() {
        let frames = framelogs::read(kind, &read_text(&flog), &spec, origin)?;
        run.log_times = frames.iter().map(|f| f.0).collect();
        run.frames = Some(frames);
    }
    run.procmem = read_pidmem(&folder.join("procmem.csv"));
    for r in simple_csv(&folder.join("gpumem.csv")) {
        let o = |k: &str| r.get(k).filter(|s| !s.is_empty()).and_then(|s| fl(s));
        if let Some(t) = r.get("epoch").and_then(|s| fl(s)) {
            run.gpumem.push((t, o("dedicated_bytes"), o("shared_bytes")));
        }
    }
    for r in simple_csv(&folder.join("host.csv")) {
        let Some(t) = r.get("epoch").and_then(|s| fl(s)) else { continue };
        let o = |k: &str| r.get(k).filter(|s| !s.is_empty()).and_then(|s| fl(s));
        if let Some(v) = o("host_cpu_pct") { run.host_cpu.push((t, v)) }
        if let Some(v) = o("process_cpu_pct") { run.proc_cpu.push((t, v)) }
        if let Some(v) = o("disk_busy_pct") {
            let mut m = IndexMap::new();
            m.insert("epoch".into(), t);
            m.insert("disk_busy_pct".into(), v);
            run.disk.push(m);
        }
        if let Some(v) = o("busiest_core_pct") { run.busiest_core.push((t, v)) }
    }
    for r in simple_csv(&folder.join("gpu.csv")) {
        let Some(t) = r.get("epoch").and_then(|s| fl(s)) else { continue };
        let mut rec = IndexMap::new();
        rec.insert("t".to_string(), Some(t));
        for (k, v) in &r {
            if k != "epoch" {
                rec.insert(k.clone(), fl(v));
            }
        }
        run.gpu_telemetry.push(rec);
    }
    for r in simple_csv(&folder.join("gpuengine.csv")) {
        let Some(t) = r.get("epoch").and_then(|s| fl(s)) else { continue };
        let mut rec = IndexMap::new();
        rec.insert("t".to_string(), Some(t));
        for (k, v) in &r {
            if k != "epoch" {
                rec.insert(k.clone(), fl(v));
            }
        }
        run.gpu_engine.push(rec);
    }
    let presents = folder.join("presents.csv");
    if presents.is_file() {
        run.present_rows = Some(crate::presents::read_presents_csv(&read_text(&presents)));
    }
    read_camera_hold(&mut run, &folder.join("camera-hold.csv"));
    run.meta = meta;
    Ok(run)
}

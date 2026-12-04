// SPDX-License-Identifier: GPL-3.0-or-later
//! Build a `gtavi-bench/report/1.5.0` document from a recorded run and its definitions, validate it
//! (JSON Schema + semantic checks), port of report.py and validate.py.

use crate::defs::{self, Loaded, Source};
use crate::layers::{self, Profile};
use crate::pyfmt::{fixed, median, num, opt_num, py_str, pysum, round, truthy};
use crate::runfolder::RunData;
use crate::shadercache::compiles_in;
use crate::stats::{empty_stats, framegen_stats, frame_stats, series_stat, summary_stats, FrameStats, SeriesStat, STATS_DEFINITIONS};
use indexmap::IndexMap;
use serde_json::{json, Map, Value};

pub const SCHEMA_ID: &str = "gtavi-bench/report/1.6.0";
/// Earlier report versions, checked against `schema/report-1.4.schema.json`.
pub const OLD_SCHEMA_IDS: [&str; 4] = ["gtavi-bench/report/1.1.0", "gtavi-bench/report/1.2.0", "gtavi-bench/report/1.3.0", "gtavi-bench/report/1.4.0"];
/// The program's version, from the one place it is set: `[workspace.package] version`.
pub const GENERATOR_VERSION: &str = env!("CARGO_PKG_VERSION");
const GIB: f64 = (1u64 << 30) as f64;
const HOST_CPU_WARN_PCT: f64 = 90.0;
const DISK_BUSY_WARN_PCT: f64 = 50.0;
const LOG_GAP_S: f64 = 2.0;
const SAMPLE_GAP_FACTOR: f64 = 3.0;
const CAMERA_DEV_EPS: f64 = 1e-4;
const TIMING_TOLERANCE_S: f64 = 0.05;
const READY_DRAWS: f64 = 1000.0;

/// A report document. It is kept as JSON (its schema is the contract); see `schema/report.schema.json`.
pub type Report = Value;

/// The collectors the harness knows (name, implementation status, source, interval, external tool).
pub const COLLECTORS: [(&str, &str, &str, Option<f64>, Option<&str>); 10] = [
    ("host_state", "implemented", "GlobalMemoryStatusEx + PDH counters", Some(1.0), None),
    ("process_memory", "implemented", "GetProcessMemoryInfo + system process list + GetProcessIoCounters", Some(1.0), None),
    ("gpu_process_memory", "implemented", "PDH GPU Process Memory", Some(1.0), None),
    ("layer_frame_log", "implemented", "layer per-frame CSV (adapter profile frame_log)", None, None),
    ("nvidia_smi", "implemented", "nvidia-smi --query-gpu", Some(1.0), Some("nvidia-smi")),
    ("presentmon", "implemented", "PresentMon CSV (displayed presents, for framegen)", None, Some("PresentMon")),
    ("shader_compiles", "stub", "layer log pattern", None, None),
    ("video", "implemented", "Windows Graphics Capture of the game window, Media Foundation H.264", None, None),
    // 1.6.0
    ("gpu_engine", "implemented", "PDH GPU Engine utilisation of the game PID", Some(1.0), None),
    ("present_etw", "implemented", "ETW real-time session: DXGI, DxgKrnl and Win32k present events of the game PID", None, None),
];

/// `datetime.fromtimestamp(t, utc)` formatted `%Y-%m-%dT%H:%M:%S.mmmZ` (milliseconds, truncated).
pub fn utc(t: Option<f64>) -> Value {
    let Some(t) = t else { return Value::Null };
    let micros = (t * 1e6).round() as i64;
    let dt = chrono::DateTime::from_timestamp_micros(micros).unwrap();
    json!(format!("{}.{:03}Z", dt.format("%Y-%m-%dT%H:%M:%S"), dt.timestamp_subsec_micros() / 1000))
}

#[derive(Default)]
struct Flags {
    items: IndexMap<String, (String, String, Vec<String>)>,
}

impl Flags {
    fn add(&mut self, code: &str, severity: &str, detail: impl Into<String>, segment: Option<&str>) {
        let order = |s: &str| match s { "info" => 0, "warn" => 1, _ => 2 };
        let detail = detail.into();
        let f = self.items.entry(code.to_string()).or_insert_with(|| (severity.to_string(), detail.clone(), vec![]));
        if order(severity) > order(&f.0) {
            f.0 = severity.into();
            f.1 = detail;
        }
        if let Some(s) = segment {
            if !f.2.iter().any(|x| x == s) {
                f.2.push(s.into());
            }
        }
    }
    fn out(&self) -> Value {
        Value::Array(self.items.iter().map(|(code, (sev, det, segs))| {
            let mut m = Map::new();
            m.insert("code".into(), json!(code));
            m.insert("severity".into(), json!(sev));
            m.insert("detail".into(), json!(det));
            if !segs.is_empty() {
                m.insert("segments".into(), json!(segs));
            }
            Value::Object(m)
        }).collect())
    }
    fn any_invalid(&self) -> bool {
        self.items.values().any(|f| f.0 == "invalid")
    }
    fn run_wide_invalid(&self) -> bool {
        self.items.values().any(|f| f.0 == "invalid" && f.2.is_empty())
    }
}

fn ser<T: serde::Serialize>(t: &T) -> Value {
    serde_json::to_value(t).unwrap()
}

fn sstat(v: &[f64], nd: usize) -> Value {
    ser(&series_stat(v, nd))
}

fn interval(times: &[f64]) -> Option<f64> {
    if times.len() < 2 {
        return None;
    }
    let d: Vec<f64> = times.windows(2).map(|w| w[1] - w[0]).collect();
    Some(round(median(&d), 3))
}

fn memory_block(run: &RunData, a: f64, b: f64) -> (Value, Vec<String>) {
    let rows: Vec<&crate::runfolder::ProcMem> = run.procmem.iter().filter(|r| a <= r.t && r.t < b).collect();
    let times: Vec<f64> = rows.iter().map(|r| r.t).collect();
    let col = |n: &str| -> Vec<f64> { rows.iter().filter_map(|r| r.get(n)).map(|x| x / GIB).collect() };
    let faults = |n: &str, note: &str| -> Value {
        let vals: Vec<f64> = rows.iter().filter_map(|r| r.get(n)).collect();
        if vals.len() < 2 {
            return json!({"status": "not_measured", "count": null, "per_s": null, "note": note});
        }
        let span = times[times.len() - 1] - times[0];
        let n = (vals[vals.len() - 1] - vals[0]) as i64;
        json!({"status": "measured", "count": n, "per_s": if span > 0.0 { num(round(n as f64 / span, 3)) } else { Value::Null }, "note": note})
    };
    let gpu: Vec<&(f64, Option<f64>, Option<f64>)> = run.gpumem.iter().filter(|g| a <= g.0 && g.0 < b).collect();
    let iv = interval(&times);
    let mem = json!({
        "interval_s": opt_num(iv),
        "private_commit_gib": sstat(&col("private_bytes"), 3),
        "working_set_gib": sstat(&col("working_set"), 3),
        "private_working_set_gib": sstat(&col("private_working_set"), 3),
        "shared_commit_gib": sstat(&col("shared_commit"), 3),
        "hard_faults": faults("hard_faults", "process hard faults (pages read from disk or the page file), cumulative counter difference"),
        "page_faults_all": faults("page_faults", "soft and hard faults together: a churn signal, not paging"),
        "paged_out": {"status": "not_measured", "note": "bytes stored in the page file are not measured; never inferred from commit minus working set"},
        "gpu_dedicated_gib": sstat(&gpu.iter().filter_map(|g| g.1).map(|x| x / GIB).collect::<Vec<_>>(), 3),
        "gpu_shared_gib": sstat(&gpu.iter().filter_map(|g| g.2).map(|x| x / GIB).collect::<Vec<_>>(), 3),
    });
    let mut notes = vec![];
    if let Some(iv) = iv.filter(|x| *x != 0.0) {
        let gaps: Vec<f64> = times.windows(2).map(|w| w[1] - w[0]).filter(|g| *g > SAMPLE_GAP_FACTOR * iv).collect();
        if !gaps.is_empty() {
            notes.push(format!("{} memory sample gaps, longest {:.1} s", gaps.len(), gaps.iter().copied().fold(f64::MIN, f64::max)));
        }
    }
    (mem, notes)
}

fn cpu_block(run: &RunData, a: f64, b: f64) -> Value {
    let w = |v: &[(f64, f64)]| v.iter().filter(|x| a <= x.0 && x.0 < b).map(|x| x.1).collect::<Vec<_>>();
    json!({"process_pct_of_all_logical": sstat(&w(&run.proc_cpu), 2), "host_busiest_core_pct": sstat(&w(&run.busiest_core), 1)})
}

const GPU_FIELDS: [(&str, &str); 5] = [("utilisation_pct", "gpu_util_pct"), ("clock_mhz", "gpu_clock_mhz"), ("memory_clock_mhz", "mem_clock_mhz"),
    ("temperature_c", "gpu_temp_c"), ("power_w", "gpu_power_w")];

fn gpu_block(run: &RunData, a: f64, b: f64) -> Value {
    let rows: Vec<&IndexMap<String, Option<f64>>> = run.gpu_telemetry.iter().filter(|r| r.get("t").copied().flatten().map(|t| a <= t && t < b).unwrap_or(false)).collect();
    let mut m = Map::new();
    m.insert("source".into(), if rows.is_empty() { Value::Null } else { json!("nvidia-smi") });
    for (name, k) in GPU_FIELDS {
        m.insert(name.into(), sstat(&rows.iter().filter_map(|r| r.get(k).copied().flatten()).collect::<Vec<_>>(), 1));
    }
    // 1.3.0: card memory in use, only when nvidia-smi gave it
    let vram: Vec<f64> = rows.iter().filter_map(|r| r.get("vram_used_mib").copied().flatten()).collect();
    if !vram.is_empty() {
        m.insert("memory_used_mib".into(), sstat(&vram, 1));
    }
    // 1.6.0: the game PID's own GPU engine utilisation (PDH "GPU Engine"), when sampled
    let eng: Vec<&IndexMap<String, Option<f64>>> = run.gpu_engine.iter().filter(|r| r.get("t").copied().flatten().map(|t| a <= t && t < b).unwrap_or(false)).collect();
    if !eng.is_empty() {
        let mut e = Map::new();
        e.insert("source".into(), json!("PDH GPU Engine (game PID; each kind is its busiest engine)"));
        for k in ["engine_3d_pct", "compute_pct", "copy_pct", "video_decode_pct", "video_encode_pct", "busiest_pct"] {
            e.insert(k.into(), sstat(&eng.iter().filter_map(|r| r.get(k).copied().flatten()).collect::<Vec<_>>(), 1));
        }
        m.insert("process_engines".into(), Value::Object(e));
    }
    Value::Object(m)
}

/// 1.6.0: where displayed frames came from: the user's PresentMon, else the tool's own ETW capture
/// (`[collectors] present_etw`), with each one's status and reason as the runner recorded them.
fn present_capture(run: &RunData) -> Option<Value> {
    let ext = run.meta.get("external_tools")?;
    let etw = ext.get("present_etw").filter(|v| truthy(v))?;
    let pm = ext.get("presentmon").cloned().unwrap_or(Value::Null);
    let have = run.presents.as_ref().map(|p| !p.is_empty()).unwrap_or(false);
    let source = if !have { Value::Null } else if pm["status"] == "measured" { json!("presentmon") } else if etw["status"] == "measured" { etw.get("source").cloned().unwrap_or(json!("etw-native")) } else { Value::Null };
    let brief = |v: &Value| json!({"status": v.get("status").cloned().unwrap_or(Value::Null), "reason": v.get("reason").cloned().unwrap_or(Value::Null)});
    let mut e = brief(etw);
    for k in ["source", "events_lost", "rights"] {
        if let Some(x) = etw.get(k) {
            e[k] = x.clone();
        }
    }
    Some(json!({"displayed_source": source, "presentmon": brief(&pm), "present_etw": e}))
}

/// 1.6.0: the presents of the game PID with their call time in any of `windows` (presents.csv,
/// the tool's own ETW capture): how many were displayed, discarded or of unknown fate, by mode.
fn presents_block(run: &RunData, windows: &[(f64, f64)]) -> Option<Value> {
    let rows = run.present_rows.as_ref()?;
    let inside = |t: f64| windows.iter().any(|(a, b)| *a <= t && t < *b);
    let c = crate::presents::counts(rows.iter().filter(|r| inside(r.t)).map(|r| (r.state.as_str(), r.mode)));
    let lat: Vec<f64> = rows.iter().filter(|r| inside(r.t) && r.state == "displayed").filter_map(|r| r.display_latency_ms).collect();
    Some(json!({
        "source": run.meta.pointer("/external_tools/present_etw/source").cloned().unwrap_or(json!("etw-native")),
        "presented": c.presented, "displayed": c.displayed, "discarded": c.discarded, "unknown": c.unknown,
        "modes": c.modes, "display_latency_ms": sstat(&lat, 2),
    }))
}

fn io_block(run: &RunData, a: f64, b: f64) -> Value {
    let rows: Vec<&crate::runfolder::ProcMem> = run.procmem.iter().filter(|r| a <= r.t && r.t < b).collect();
    let mut m = Map::new();
    for (name, k) in [("read_mib_per_s", "io_read_bytes"), ("write_mib_per_s", "io_write_bytes")] {
        let pts: Vec<(f64, f64)> = rows.iter().filter_map(|r| r.get(k).map(|v| (r.t, v))).collect();
        let rates: Vec<f64> = pts.windows(2).filter(|w| w[1].0 > w[0].0).map(|w| (w[1].1 - w[0].1) / (w[1].0 - w[0].0) / (1u64 << 20) as f64).collect();
        m.insert(name.into(), sstat(&rates, 2));
    }
    Value::Object(m)
}

fn frame_block(run: &RunData, a: f64, b: f64) -> (FrameStats, Option<f64>, Option<f64>, u64) {
    if let Some(frames) = &run.frames {
        let sel: Vec<&(f64, f64)> = frames.iter().filter(|f| a <= f.0 && f.0 < b).collect();
        let st = if sel.is_empty() { empty_stats("exact_per_frame") } else { frame_stats(&sel.iter().map(|f| f.1).collect::<Vec<_>>()) };
        return (st, sel.first().map(|f| f.0), sel.last().map(|f| f.0), 0);
    }
    let lines = run.summary_lines.as_deref().unwrap_or(&[]);
    let is_inside = |l: &crate::stats::SummaryLine| l.t_end - l.span_s >= a && l.t_end <= b;
    let inside: Vec<crate::stats::SummaryLine> = lines.iter().filter(|l| is_inside(l)).cloned().collect();
    let straddle = lines.iter().filter(|l| !is_inside(l) && l.t_end > a && l.t_end - l.span_s < b).count() as u64;
    let st = if inside.is_empty() { empty_stats("approx_per_second_summary") } else { summary_stats(&inside) };
    (st, inside.first().map(|l| l.t_end - l.span_s), inside.last().map(|l| l.t_end), straddle)
}

pub const FRAME_GEN_SOURCE: &str = "present trace (displayed) + layer per-frame log (rendered)";

/// Rendered frames (the layer's per-frame log) against displayed frames (its present trace,
/// generated frames included) with their present time in any of `windows`.
fn framegen_block(run: &RunData, windows: &[(f64, f64)]) -> Value {
    let inside = |t: f64| windows.iter().any(|(a, b)| *a <= t && t < *b);
    let mut reasons: Vec<String> = vec![];
    let frame_log_is_trace = run.meta.get("frame_log").and_then(|v| v.get("kind")).and_then(|v| v.as_str()) == Some("present-trace");
    let rendered: Option<Vec<f64>> = match &run.frames {
        None => {
            reasons.push("no per-frame log, so rendered frames are not counted".into());
            None
        }
        Some(_) if frame_log_is_trace => {
            reasons.push("the frame log is the present trace, so rendered frames are not counted separately".into());
            None
        }
        Some(f) => Some(f.iter().filter(|x| inside(x.0)).map(|x| x.1).collect()),
    };
    let displayed: Option<Vec<f64>> = match &run.presents {
        None => {
            reasons.push(run.presents_reason.clone().unwrap_or_else(|| "no present trace recorded".into()));
            None
        }
        Some(p) => Some(p.iter().filter(|x| inside(x.0)).map(|x| x.1).collect()),
    };
    if rendered.as_ref().map(|r| r.is_empty()).unwrap_or(false) && displayed.is_some() {
        reasons.push("no rendered frames in the window".into());
    }
    let (generated, ratio) = match (&rendered, &displayed) {
        (Some(r), Some(d)) => {
            let g = framegen_stats(r, d);
            (g.generated_frames, g.ratio)
        }
        _ => (None, None),
    };
    json!({"rendered_frames": rendered.map(|r| r.len()), "displayed_frames": displayed.map(|d| d.len()),
           "generated_frames": generated, "ratio": ratio.map(num).unwrap_or(Value::Null),
           "source": FRAME_GEN_SOURCE, "reason": if reasons.is_empty() { Value::Null } else { json!(reasons.join("; ")) }})
}

/// The path's requested time of day ("HH:MM[:SS]") and weather, when it names one.
pub fn time_of_day_request(path: &Value) -> Option<(String, Option<String>)> {
    let c = path.get("clock")?;
    let t = c.get("time_of_day")?.as_str().filter(|s| !s.trim().is_empty())?;
    let w = c.get("weather").and_then(|v| v.as_str()).filter(|s| !s.trim().is_empty()).map(str::to_string);
    Some((t.trim().to_string(), w))
}

fn camera_block(run: &RunData, a: f64, b: f64) -> Value {
    let cam: Vec<&crate::runfolder::CameraSample> = run.camera.iter().filter(|c| a <= c.t && c.t < b).collect();
    if cam.is_empty() {
        return json!({"pinned": null, "samples": 0, "max_abs_dev": null, "clock_pinned": null, "clock_hms": null});
    }
    let mut hms: Vec<Option<String>> = cam.iter().map(|c| c.clock_hms.clone()).collect();
    hms.sort();
    hms.dedup();
    json!({"pinned": cam.iter().all(|c| c.identical), "samples": cam.len(),
           "max_abs_dev": num(cam.iter().map(|c| c.max_abs_dev).fold(f64::MIN, f64::max)),
           // no clock data at all (a map without a clock section): unknown, not "moved"
           "clock_pinned": if cam.iter().all(|c| c.clock_flag.is_none() && c.clock_hms.is_none()) { Value::Null }
                           else { json!(cam.iter().all(|c| c.clock_flag == Some(1)) && hms.len() == 1) },
           "clock_hms": if hms.len() == 1 { json!(hms[0]) } else { Value::Null }})
}

fn disk_cols(run: &RunData, a: f64, b: f64) -> IndexMap<String, Vec<f64>> {
    let mut out: IndexMap<String, Vec<f64>> = IndexMap::new();
    for r in &run.disk {
        let Some(t) = r.get("epoch").copied() else { continue };
        if !(a <= t && t < b) {
            continue;
        }
        for (k, v) in r {
            if k.ends_with("disktime_pct") || k == "disk_busy_pct" {
                out.entry(k.clone()).or_default().push(*v);
            }
        }
    }
    out
}

fn collectors_report(run: &RunData) -> Vec<Value> {
    let have = |n: &str| match n {
        "host_state" => !run.host_cpu.is_empty() || !run.disk.is_empty() || run.pretest.as_ref().map(truthy).unwrap_or(false),
        "process_memory" => !run.procmem.is_empty(),
        "gpu_process_memory" => !run.gpumem.is_empty(),
        "layer_frame_log" => run.frames.is_some() || run.summary_lines.as_ref().map(|l| !l.is_empty()).unwrap_or(false),
        "nvidia_smi" => !run.gpu_telemetry.is_empty(),
        "presentmon" => run.meta.pointer("/external_tools/presentmon/status").and_then(|v| v.as_str()) == Some("measured") && run.presents.is_some(),
        "video" => run.video.get("present").map(truthy).unwrap_or(false),
        "gpu_engine" => !run.gpu_engine.is_empty(),
        "present_etw" => run.meta.pointer("/external_tools/present_etw/status").and_then(|v| v.as_str()) == Some("measured") && run.presents.is_some(),
        _ => false,
    };
    COLLECTORS.iter().map(|(n, imp, src, iv, tool)| json!({"name": n, "implementation": imp,
        "status": if have(n) { "measured" } else { "not_measured" }, "source": src, "interval_s": iv, "external_tool": tool})).collect()
}

fn shader_cache_block(meta: &Value, profile: &Profile, rows: Vec<Value>) -> Value {
    let before = meta.get("shader_cache").filter(|v| truthy(v)).cloned()
        .unwrap_or(json!({"state": "unknown", "evidence": {"notes": ["not recorded for this run"]}}));
    let src = profile.cap("shader_compile_log").filter(|v| truthy(v)).cloned().unwrap_or(Value::Null);
    json!({
        "before_run": before,
        "warmup_pass_before": meta.get("warmup_before").cloned().unwrap_or(Value::Null),
        "this_run_is_warmup": meta.get("warmup_pass").map(truthy).unwrap_or(false),
        "compiles": {"source": src, "per_segment": rows,
                     "definition": "lines of the layer's 5 s stats line ending inside the segment; 'being made' is the number of pipelines compiling at that moment (a line covers about the 5 s before its stamp)"},
    })
}

/// Options of `build` beyond the run and its definitions.
#[derive(Default, Clone)]
pub struct BuildOptions {
    /// profile id (default: the run's recorded profile, else "victory")
    pub layer: Option<String>,
    pub t0: Option<f64>,
    pub game_build: Option<String>,
    /// per-setting overrides (default: those the run recorded)
    pub overrides: Option<IndexMap<String, Value>>,
    /// {"root_label", "run_folder"}
    pub output: Option<Value>,
    /// the generator's git commit, if known
    pub git_commit: Option<String>,
    /// fixed generation time (epoch seconds) for reproducible output; default: now
    pub generated_at: Option<f64>,
    /// the version written as the generator's and harness's (default: [`GENERATOR_VERSION`];
    /// the golden tests pin the Python prototype's)
    pub generator_version: Option<String>,
}

fn sha_list(run: &RunData) -> Vec<Value> {
    run.files.iter().map(|f| f["sha256"].clone()).collect()
}

/// Python's json.dumps (default separators) of the report-id inputs.
fn id_inputs(run: &RunData, sc: &Loaded, path: &Loaded, preset: &Loaded) -> String {
    let files: Vec<String> = sha_list(run).iter().map(|s| format!("\"{}\"", py_str(s))).collect();
    format!("[\"{}\", \"{}\", \"{}\", \"{}\", [{}]]", run.run_id, sc.sha256, path.sha256, preset.sha256, files.join(", "))
}

/// Build the report from a loaded run folder.
pub fn build(run: &RunData, scenario: &Loaded, path: &Loaded, preset: &Loaded, src: &Source, opt: &BuildOptions) -> Result<Report, String> {
    let mut flags = Flags::default();
    let notes: Vec<String> = vec![];
    let meta = &run.meta;
    let layer = opt.layer.clone().or_else(|| meta.pointer("/layer/profile").and_then(|v| v.as_str()).filter(|s| !s.is_empty()).map(String::from))
        .unwrap_or_else(|| "victory".into());
    let profile = layers::get_profile(&layer, src).map_err(|e| e.0)?;
    let ov = match &opt.overrides {
        Some(o) => o.clone(),
        None => layers::overrides_from_value(meta.get("overrides").unwrap_or(&Value::Null))?,
    };
    let resolved = layers::resolve(preset, &ov);
    if resolved.custom() {
        flags.add("CUSTOM_SETTINGS", "info", format!("settings changed from the preset: {}", resolved.overrides.iter()
            .map(|o| format!("{} {} -> {}", o.key, py_str(&o.preset_value), py_str(&o.value))).collect::<Vec<_>>().join(", ")), None);
    }
    if profile.status == "fallback" {
        flags.add("LAYER_UNKNOWN", "warn", "no adapter profile recognised the layer: settings and camera were not controlled", None);
    }
    let unc: Vec<&String> = resolved.settings.keys().filter(|k| !profile.supports_setting(k)).collect();
    if !unc.is_empty() {
        flags.add("SETTINGS_UNCONTROLLED", "warn", format!("the layer cannot set these, so they ran at its own defaults: {}",
            unc.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", ")), None);
    }
    let sc_before = meta.pointer("/shader_cache/state").and_then(|v| v.as_str());
    if matches!(sc_before, Some("cold" | "stale" | "unknown")) && !meta.get("warmup_before").map(truthy).unwrap_or(false) {
        flags.add("SHADER_CACHE_NOT_WARM", "warn", format!("the shader cache was {} before the run and no warm-up pass ran", sc_before.unwrap()), None);
    }
    if meta.get("warmup_pass").map(truthy).unwrap_or(false) {
        flags.add("WARMUP_PASS", "invalid", "this run was a shader warm-up pass: its results are discarded by design", None);
    }
    let requires: Vec<String> = path.data.get("requires").and_then(|v| v.as_array()).into_iter().flatten().map(py_str).collect();
    let tool_player = profile.has("camera_pin")
        || run.events.iter().any(|e| e.get("event").and_then(|v| v.as_str()) == Some("camera-path") && e["played"] == json!(true));
    for req in &requires {
        // the tool's own path player plays the moves through the camera pin: no layer player needed
        if req == "camera_path_player" && tool_player {
            continue;
        }
        if req != "camera_pin" && !profile.has(req) {
            flags.add("CAPABILITY_MISSING", "warn", format!("the path needs {req}, which the {} adapter does not provide", profile.id), None);
        }
    }

    // --- t0
    let mut t0 = opt.t0;
    let mut t0_source = "camera_pin_event";
    if t0.is_none() {
        t0 = run.t_pin();
        if !run.markers.is_empty() {
            if let Some(m) = run.markers.iter().find(|m| m.get("event").and_then(|v| v.as_str()) == Some("t0")) {
                t0 = m["t"].as_f64();
                t0_source = "markers";
            }
        }
    }
    if t0.is_none() {
        if let Some(w) = run.t_first_3d_frame() {
            t0 = Some(w + path.data.pointer("/timing/world_entry_to_pin_s").and_then(|v| v.as_f64()).unwrap_or(0.0));
            t0_source = "world_entry_plus_offset";
            flags.add("T0_FALLBACK", "warn", "no camera-pin event: t0 is world entry plus the path's pin offset", None);
        }
    }
    let t0 = t0.ok_or("cannot place the path: no camera-pin event, marker or world entry in the run")?;

    let shots = defs::path_shots(&path.data);
    let shot_of: IndexMap<String, &Value> = shots.iter().map(|s| (py_str(&s["id"]), s)).collect();
    let pstatus = path.data.get("status").and_then(|v| v.as_str()).unwrap_or("");
    if !["scouted", "partial"].contains(&pstatus) {
        flags.add("PATH_UNSCOUTED", "invalid", format!("path {} is {pstatus}: its poses are placeholders", path.id), None);
    }

    let source = if run.frames.is_some() {
        json!({"kind": "per_frame_csv", "clock": "layer present timestamps, aligned to the harness clock by the run's recorded origin",
               "boundary_rule": "a frame belongs to the segment containing its present time", "exact": true})
    } else {
        flags.add("APPROXIMATE_FRAME_TIMES", "info", "frame times come from per-second summaries: percentiles and lows are reconstructed, p1/p5, jitter and stutter are unavailable, >=250/1000 ms counts are lower bounds", None);
        json!({"kind": "per_second_log_summary", "clock": "layer log lines stamped in UTC; segment boundaries on the same wall clock (about 1 s resolution)",
               "boundary_rule": "a summary line counts when the second it covers lies wholly inside the segment", "exact": false})
    };

    // --- segments
    let timeline = defs::plan(&path.data);
    let live_sets: Vec<f64> = run.events.iter().filter(|e| e.get("event").and_then(|v| v.as_str()) == Some("live-set")).filter_map(|e| e["t"].as_f64()).collect();
    let pinned_needed = requires.iter().any(|r| r == "camera_pin");
    let clock_needed = requires.iter().any(|r| r == "clock_pin");
    // The user's own PresentMon / nvidia-smi (never bundled): the runner records whether it found
    // and ran them (run.json `external_tools`); older runs say nothing and get no flag.
    for (tool, code, what) in [("presentmon", "FG_DISPLAYED_NOT_MEASURED", "displayed frames (and so generated frames) were not measured"),
                               ("nvidia_smi", "GPU_TELEMETRY_NOT_MEASURED", "GPU clocks, power, temperature and memory were not measured")] {
        if let Some(t) = run.meta.pointer(&format!("/external_tools/{tool}")) {
            let status = t["status"].as_str().unwrap_or("");
            let have_presents = run.presents.as_ref().map(|p| !p.is_empty()).unwrap_or(false);
            // displayed frames come from PresentMon or, when it is not used, the tool's own ETW capture (1.6.0)
            let etw = run.meta.pointer("/external_tools/present_etw");
            let etw_measured = tool == "presentmon" && etw.and_then(|e| e["status"].as_str()) == Some("measured");
            let measured = (status == "measured" || etw_measured) && (tool != "presentmon" || have_presents);
            if !measured {
                let mut why = t["reason"].as_str().unwrap_or(status).to_string();
                if let Some(e) = etw.filter(|_| tool == "presentmon") {
                    let es = e["status"].as_str().unwrap_or("");
                    why = format!("PresentMon: {why}; the tool's own capture: {}", e["reason"].as_str().unwrap_or(es));
                }
                flags.add(code, "info", format!("{what}: {why}"), None);
            }
        }
    }
    // A runtime the layer loads from its home (DLSS) was not found for the harness's layer home:
    // a warning when the settings ask for it, else information.
    for e in run.events.iter().filter(|e| e.get("event").and_then(|v| v.as_str()) == Some("layer-runtime") && e["found"] == json!(false)) {
        let wanted = e["wanted"] == json!(true);
        flags.add(e["flag"].as_str().unwrap_or("DLSS_UNAVAILABLE"), if wanted { "warn" } else { "info" },
            format!("{}: {}", if wanted { "the settings ask for DLSS, but its runtime is unavailable" } else { "DLSS's runtime is unavailable" },
                e["reason"].as_str().unwrap_or("no reason recorded")), None);
    }
    // 1.4.0: the path's fixed time of day (and weather), set straight after the pause; requested
    // and observed at pin and at the end of each measured segment, as plain data: no flag and no
    // effect on validity (the owner, 2026-12-04: the TIME_OF_DAY_NOT_SET warning is removed), and
    // no CLOCK_NOT_PINNED either when the path names a time.
    let tod = time_of_day_request(&path.data);
    let tod_ev = run.event("time-of-day", &[]);
    let wx_ev = run.event("weather", &[]);
    let mut run_tod = Value::Null;
    if let Some((req, wreq)) = &tod {
        let set = tod_ev.map(|e| e["set"] == json!(true)).unwrap_or(false);
        let reason = |e: Option<&Value>| e.map(|e| e["reason"].as_str().unwrap_or("no reason recorded").to_string())
            .unwrap_or_else(|| "the run recorded no attempt to set it".into());
        let wset = wreq.as_ref().map(|_| wx_ev.map(|e| e["set"] == json!(true)).unwrap_or(false));
        run_tod = json!({"requested": req, "set": set, "observed_at_pin": tod_ev.map(|e| e["observed"].clone()).unwrap_or(Value::Null),
                         "weather_requested": wreq, "weather_set": wset,
                         "weather_at_pin": wx_ev.map(|e| e["observed"].clone()).unwrap_or(Value::Null),
                         "reason": if set { Value::Null } else { json!(reason(tod_ev)) }});
    }
    if clock_needed && tod.is_none() {
        if let Some(e) = run.event("clock-pin", &[("pinned", json!(false))]) {
            flags.add("CLOCK_NOT_PINNED", "warn", format!("the game clock was not paused: {}", e["reason"].as_str().unwrap_or("no reason recorded")), None);
        }
    }
    // A verified camera pin is a precondition of measurement (the owner, 2026-12-04): a pin that
    // failed before t0 means nothing was measured; one lost during the path ends the measurement
    // there (the run stopped). Data after that moment are not counted.
    let why = |e: &Value| e["reason"].as_str().unwrap_or("no reason recorded").to_string();
    let pin_failed = run.event("camera-pin", &[("pinned", json!(false))]).map(why);
    let pin_lost = run.event("camera-pin-lost", &[]).map(|e| (e["t"].as_f64().unwrap_or(t0), py_str(&e["segment"]), why(e)));
    if let Some(w) = &pin_failed {
        flags.add("CAMERA_NOT_PINNED", "invalid", format!("the camera could not be pinned, so nothing was measured: {w}"), None);
    }
    let pin_cut = if pin_failed.is_some() { Some(t0) } else { pin_lost.as_ref().map(|l| l.0) };
    let compile_lines = run.compile_lines();
    let mut segments: Vec<Value> = vec![];
    let mut compile_rows = vec![];
    let mut windows: Vec<(f64, f64)> = vec![];
    // the steady-state windows: every measured window but the streaming shots' (fast camera runs measured on their own)
    let mut steady: Vec<(f64, f64)> = vec![];
    // 0.6.0: each measured segment's clock (its shot's own time of day, else the path's), by segment id
    let mut seg_clock: IndexMap<String, Value> = IndexMap::new();
    // 0.6.0: the streaming focus (the world streamed around the camera, not the player): set when the run recorded
    // a stream-focus event that set it; else why not
    let focus_set = run.event("stream-focus", &[("set", json!(true))]).is_some();
    let focus_why = run.event("stream-focus", &[]).and_then(|e| e["reason"].as_str()).unwrap_or("the run recorded no streaming focus").to_string();
    for seg in &timeline {
        let (a, b) = (t0 + seg.start, t0 + seg.end);
        // without a held pin from `cut` on, the segment's data stop there
        let unpinned = pin_cut.filter(|c| *c < b);
        let b = unpinned.map(|c| c.max(a)).unwrap_or(b);
        let id = seg.id.as_str();
        let mut sf: Vec<&str> = vec![];
        let (ft, s_start, s_end, straddle) = frame_block(run, a, b);
        let (mem, mem_notes) = memory_block(run, a, b);
        let cam = camera_block(run, a, b);
        let draws: Vec<f64> = run.host_lines.iter().filter(|h| a <= h.t && h.t < b).map(|h| h.draws).collect();
        let compiles = if profile.has("shader_compile_log") { compiles_in(&compile_lines, a, b) } else {
            json!({"status": "not_measured", "lines": null, "lines_with_compiles": null, "max_being_made": null})
        };
        let mut row = Map::new();
        row.insert("id".into(), json!(id));
        row.insert("measured".into(), json!(seg.measured));
        for (k, v) in compiles.as_object().unwrap() {
            row.insert(k.clone(), v.clone());
        }
        compile_rows.push(Value::Object(row));
        let shot = seg.shot.as_ref().and_then(|s| shot_of.get(s));
        let streaming = shot.map(|s| is_streaming(s)).unwrap_or(false);
        if seg.measured {
            if let Some(sh) = shot {
                if sh.get("status").and_then(|v| v.as_str()) != Some("scouted") && !sh.get("implicit").map(truthy).unwrap_or(false) {
                    flags.add("SHOT_UNSCOUTED", "invalid", "the shot's poses are placeholders: it ran its time slot unmeasurable", Some(id));
                    sf.push("SHOT_UNSCOUTED");
                }
            }
            // the tool's own path player (a pinned camera) records a played camera-path event;
            // without one, only a layer's own path player moves the camera
            let played = run.events.iter().any(|e| e.get("event").and_then(|v| v.as_str()) == Some("camera-path")
                && e["segment"] == json!(id) && e["played"] == json!(true));
            if seg.kind == "move" && !played && !profile.has("camera_path_player") {
                let why = run.events.iter().find(|e| e.get("event").and_then(|v| v.as_str()) == Some("camera-path") && e["segment"] == json!(id))
                    .and_then(|e| e["reason"].as_str()).map(|r| format!("the path player could not play it ({r}): the camera held still"))
                    .unwrap_or_else(|| "no path player in the layer: the moving shot held its first keyframe instead of moving".into());
                flags.add("CAMERA_PATH_UNAVAILABLE", "invalid", why, Some(id));
                sf.push("CAMERA_PATH_UNAVAILABLE");
            }
            if !draws.is_empty() {
                let mn = draws.iter().copied().fold(f64::MAX, f64::min);
                if mn < READY_DRAWS && streaming {
                    flags.add("STREAMING_NOT_READY", "warn", format!("the world was not ready during the streaming run (down to {:.0} draws a frame): what a streaming shot measures, not a fault", mn), Some(id));
                    sf.push("STREAMING_NOT_READY");
                } else if mn < READY_DRAWS {
                    flags.add("SHOT_NOT_READY", "invalid", format!("the scene was not ready in the measured window (down to {:.0} draws a frame); the harness never extends a shot", mn), Some(id));
                    sf.push("SHOT_NOT_READY");
                }
            }
            if compiles["status"] == "measured" && compiles["lines_with_compiles"].as_u64().unwrap_or(0) > 0 {
                flags.add("SHADERS_COMPILED_DURING_MEASUREMENT", "warn", format!("pipelines were being compiled during measurement ({} of {} stats lines, up to {} at once)",
                    compiles["lines_with_compiles"], compiles["lines"], compiles["max_being_made"]), Some(id));
                sf.push("SHADERS_COMPILED_DURING_MEASUREMENT");
            }
            // a shot that needs the streaming focus (`requires: ["focus"]`, a far view whose world must stream around
            // the camera) in a run without it measured the player's surroundings: invalid, and left out of the pools
            let no_focus = shot.map(|s| needs_focus(s)).unwrap_or(false) && !focus_set;
            if no_focus {
                flags.add("FOCUS_UNAVAILABLE", "invalid", format!("the shot needs the world streamed around the camera and the run had no streaming focus: {focus_why}"), Some(id));
                sf.push("FOCUS_UNAVAILABLE");
            }
            windows.push((a, b));
            if !streaming && !no_focus {
                steady.push((a, b));
            }
            if ft.frames == 0 {
                flags.add("SEGMENT_INCOMPLETE", "invalid", "a measured segment has no frame data", Some(id));
                sf.push("SEGMENT_INCOMPLETE");
            } else if let (Some(s0), Some(s1)) = (s_start, s_end) {
                if s1 - s0 < (b - a) * 0.9 {
                    flags.add("SEGMENT_INCOMPLETE", "warn", "frame data cover less than 90% of a measured segment", Some(id));
                    sf.push("SEGMENT_INCOMPLETE");
                }
            }
            if let Some(ms) = run.markers.iter().find(|m| m.get("event").and_then(|v| v.as_str()) == Some("segment-start") && m.get("id").and_then(|v| v.as_str()) == Some(id)) {
                let mt = ms["t"].as_f64().unwrap_or(a);
                if (mt - a).abs() > TIMING_TOLERANCE_S {
                    flags.add("SEGMENT_TIMING_DEVIATION", "warn", format!("segment started {:+.3} s off its planned time", mt - a), Some(id));
                    sf.push("SEGMENT_TIMING_DEVIATION");
                }
            }
            if mem["private_commit_gib"]["samples"] == 0 {
                flags.add("MEMORY_NOT_SAMPLED", "warn", "no process memory samples in a measured segment", Some(id));
                sf.push("MEMORY_NOT_SAMPLED");
            }
            if !mem_notes.is_empty() {
                flags.add("SAMPLES_DROPPED", "warn", mem_notes.join("; "), Some(id));
                sf.push("SAMPLES_DROPPED");
            }
            let samples = cam["samples"].as_u64().unwrap_or(0);
            if let Some(c) = unpinned {
                let msg = match (&pin_failed, &pin_lost) {
                    (Some(w), _) => format!("the camera could not be pinned: {w}"),
                    (None, Some((_, sid, w))) if c > a => format!("the camera pin was lost {:.1} s into this segment ({sid}): {w}", c - a),
                    (None, Some((_, sid, w))) => format!("the run stopped before this segment: the camera pin was lost in {sid}: {w}"),
                    (None, None) => "the camera was not pinned".into(),
                };
                flags.add("CAMERA_NOT_PINNED", "invalid", msg, Some(id));
                sf.push("CAMERA_NOT_PINNED");
            } else if pinned_needed && !profile.has("camera_pin") {
                flags.add("CAMERA_UNCONTROLLED", "invalid", format!("the {} adapter cannot pin the camera: segments ran with the game's own camera", profile.id), Some(id));
                sf.push("CAMERA_UNCONTROLLED");
            } else if pinned_needed {
                if samples == 0 && run.event("camfreeze", &[("action", json!("patch"))]).is_none() && run.event("camera-pinned", &[]).is_none() {
                    flags.add("CAMERA_NOT_PINNED", "invalid", "the path needs a pinned camera and the run has no pin", Some(id));
                    sf.push("CAMERA_NOT_PINNED");
                } else if samples > 0 && cam["max_abs_dev"].as_f64().unwrap_or(0.0) > CAMERA_DEV_EPS {
                    flags.add("CAMERA_DRIFT", "invalid", format!("camera moved {} from its pose", py_str(&cam["max_abs_dev"])), Some(id));
                    sf.push("CAMERA_DRIFT");
                }
            }
            if clock_needed && tod.is_none() && samples > 0 && cam["clock_pinned"] == json!(false) {
                flags.add("CLOCK_NOT_PINNED", "warn", "the game clock moved during a measured segment", Some(id));
                sf.push("CLOCK_NOT_PINNED");
            }
            if live_sets.iter().any(|t| a <= *t && *t < b) {
                flags.add("SETTING_CHANGED_IN_SEGMENT", "invalid", "a layer switch was changed live inside a measured segment", Some(id));
                sf.push("SETTING_CHANGED_IN_SEGMENT");
            }
            let gaps: Vec<f64> = run.log_times.windows(2).filter(|w| a <= w[0] && w[0] < b && w[1] - w[0] > LOG_GAP_S).map(|w| w[1] - w[0]).collect();
            if !gaps.is_empty() {
                flags.add("FRAMES_MISSING", "warn", format!("layer records stop for up to {:.1} s", gaps.iter().copied().fold(f64::MIN, f64::max)), Some(id));
                sf.push("FRAMES_MISSING");
            }
            let cpu_host: Vec<f64> = run.host_cpu.iter().filter(|x| a <= x.0 && x.0 < b).map(|x| x.1).collect();
            if !cpu_host.is_empty() && median(&cpu_host) > HOST_CPU_WARN_PCT {
                flags.add("HOST_LOAD", "warn", format!("whole-machine CPU median {:.0}%", median(&cpu_host)), Some(id));
                sf.push("HOST_LOAD");
            }
            for (col, vals) in disk_cols(run, a, b) {
                if !vals.is_empty() && median(&vals) > DISK_BUSY_WARN_PCT {
                    flags.add("DISK_ACTIVITY", "warn", format!("{col} median {:.0}% busy", median(&vals)), Some(id));
                    sf.push("DISK_ACTIVITY");
                }
            }
            if run.pressure_times.iter().any(|t| a <= *t && *t < b) {
                flags.add("LAYER_MEMORY_PRESSURE", "warn", "the layer reported host memory pressure (it limits prefetch)", Some(id));
                sf.push("LAYER_MEMORY_PRESSURE");
            }
            // picture checks (the tool's image-check event per measured segment): the idle camera's
            // letterbox makes the shot invalid, a softened picture is a warning (held shots only: a
            // moving shot's view changes between its stills)
            if let Some(e) = run.events.iter().find(|e| e.get("event").and_then(|v| v.as_str()) == Some("image-check") && e["segment"] == json!(id)) {
                let detail = e["detail"].as_str().unwrap_or("");
                if e["letterbox"] == json!(true) {
                    flags.add("IDLE_CAMERA_ACTIVE", "invalid", format!("letterbox bars on the picture: the title's idle camera was running ({detail})"), Some(id));
                    sf.push("IDLE_CAMERA_ACTIVE");
                }
                if e["softened"] == json!(true) && seg.kind == "hold" {
                    flags.add("IMAGE_SOFTENED", "warn", format!("the picture lost most of its sharpness after the segment's first second ({detail})"), Some(id));
                    sf.push("IMAGE_SOFTENED");
                }
            }
            // 0.6.0: the shot's time of day (its own, else the path's): requested, set, read at the start and the end
            // of the window; a time that was set and then drifted is CLOCK_NOT_HELD (a time that could not be set is
            // recorded, not flagged)
            let req = shot.and_then(|s| s.get("time_of_day")).and_then(|v| v.as_str()).filter(|t| !t.trim().is_empty())
                .map(|t| t.trim().to_string()).or_else(|| tod.as_ref().map(|t| t.0.clone()));
            if let Some(req) = req {
                let (c, drift) = shot_clock(run, &timeline, id, &req, tod_ev);
                if let Some(msg) = drift {
                    flags.add("CLOCK_NOT_HELD", "warn", msg, Some(id));
                    sf.push("CLOCK_NOT_HELD");
                }
                seg_clock.insert(id.to_string(), c);
            }
        }
        let mut sfs: Vec<String> = sf.iter().map(|s| s.to_string()).collect();
        sfs.sort();
        sfs.dedup();
        let draw_stat: SeriesStat = series_stat(&draws, 0);
        segments.push(json!({
            "id": id, "kind": seg.kind, "measured": seg.measured, "shot": seg.shot, "role": seg.role,
            "planned_start_s": num(round(seg.start, 3)), "planned_end_s": num(round(seg.end, 3)),
            "start_s": s_start.map(|s| num(round(s - t0, 3))).unwrap_or(Value::Null),
            "end_s": s_end.map(|s| num(round(s - t0, 3))).unwrap_or(Value::Null),
            "frame_time": ser(&ft), "framegen": framegen_block(run, &[(a, b)]), "memory": mem, "cpu": cpu_block(run, a, b), "camera": cam,
            "gpu": gpu_block(run, a, b), "process_io": io_block(run, a, b),
            "context": {"draws_per_frame": ser(&draw_stat), "boundary_units_excluded": straddle},
            "flags": sfs,
        }));
        if let Some(p) = presents_block(run, &[(a, b)]) {
            segments.last_mut().unwrap()["presents"] = p;
        }
    }

    // --- run summary
    let run_ft = pooled_frame_time(run, &steady);
    let wa = windows.iter().map(|w| w.0).fold(None, |m: Option<f64>, x| Some(m.map_or(x, |m| m.min(x)))).unwrap_or(t0);
    let wb = windows.iter().map(|w| w.1).fold(None, |m: Option<f64>, x| Some(m.map_or(x, |m| m.max(x)))).unwrap_or(t0);
    let (run_mem, _) = memory_block(run, wa, wb);

    // --- shots
    let flag_hits = |flags: &Flags, ids: &[&str]| -> (Vec<String>, bool) {
        let mut codes: Vec<String> = flags.items.iter().filter(|(_, f)| f.2.iter().any(|s| ids.contains(&s.as_str()))).map(|(c, _)| c.clone()).collect();
        codes.sort();
        let bad = flags.items.values().any(|f| f.0 == "invalid" && f.2.iter().any(|s| ids.contains(&s.as_str())));
        (codes, bad)
    };
    let rwi = flags.run_wide_invalid();
    let mut shot_rows: Vec<Value> = vec![];
    for sh in &shots {
        let sid = py_str(&sh["id"]);
        let mine: Vec<&defs::TimelineEntry> = timeline.iter().filter(|x| x.shot.as_deref() == Some(sid.as_str())).collect();
        let meas = mine.iter().find(|x| x.measured);
        let ids: Vec<&str> = mine.iter().map(|x| x.id.as_str()).collect();
        let (codes, bad) = flag_hits(&flags, &ids);
        let m = meas.and_then(|me| segments.iter().find(|s| s["id"] == json!(me.id)));
        let ser_or = |k: &str, f: &dyn Fn() -> Value| m.map(|s| s[k].clone()).unwrap_or_else(|| f());
        shot_rows.push(json!({
            "id": sid, "title": sh.get("title").cloned().unwrap_or(Value::Null), "area": sh["area"], "camera": sh["camera"],
            "category": shot_category(sh),
            "dynamic_content": sh.get("dynamic_content").cloned().unwrap_or(Value::Null), "status": sh["status"],
            "planned": {
                "start_s": if mine.is_empty() { num(0.0) } else { num(round(mine.iter().map(|x| x.start).fold(f64::MAX, f64::min), 3)) },
                "settle_s": num(round(pysum(mine.iter().filter(|x| !x.measured).map(|x| x.end - x.start)), 3)),
                "measured_s": meas.map(|x| num(round(x.end - x.start, 3))).unwrap_or(num(0.0)),
                "end_s": if mine.is_empty() { num(0.0) } else { num(round(mine.iter().map(|x| x.end).fold(f64::MIN, f64::max), 3)) },
            },
            "measured_segment": meas.map(|x| json!(x.id)).unwrap_or(Value::Null),
            "valid": m.is_some() && !bad && !rwi, "flags": codes,
            "frame_time": ser_or("frame_time", &|| ser(&empty_stats("exact_per_frame"))),
            "framegen": ser_or("framegen", &|| framegen_block(run, &[])),
            "memory": ser_or("memory", &|| memory_block(run, t0, t0).0),
            "cpu": ser_or("cpu", &|| cpu_block(run, t0, t0)),
            "gpu": ser_or("gpu", &|| gpu_block(run, t0, t0)),
            "camera_hold": ser_or("camera", &|| camera_block(run, t0, t0)),
        }));
        if sh.get("hero") == Some(&json!(true)) {
            shot_rows.last_mut().unwrap()["hero"] = json!(true);
        }
        // 0.6.0: the shot's clock (requested, lighting, set, read at the start and the end of its window)
        let req = sh.get("time_of_day").and_then(|v| v.as_str()).filter(|t| !t.trim().is_empty()).map(|t| t.trim().to_string())
            .or_else(|| tod.as_ref().map(|t| t.0.clone()));
        if let Some(req) = req {
            let c = meas.and_then(|me| seg_clock.get(&me.id).cloned()).unwrap_or_else(|| json!({
                "requested": req, "lighting": lighting_of(&req), "set": false, "reason": "the shot has no measured window",
                "observed_at_start": null, "observed_at_end": null, "weather_at_end": null}));
            shot_rows.last_mut().unwrap()["time_of_day"] = c;
        }
    }
    let mut summary = json!({
        "segments_measured": windows.len(), "window_s": num(round(pysum(windows.iter().map(|(a, b)| b - a)), 3)),
        "shots_total": shot_rows.len(), "shots_valid": shot_rows.iter().filter(|s| s["valid"] == json!(true)).count(),
        "fixed_length_s": path.data.get("fixed_length_s").cloned().unwrap_or(Value::Null),
        "timeline_s": num(round(timeline.iter().map(|x| x.end).fold(0.0f64, f64::max), 3)),
        "frame_time": ser(&run_ft), "framegen": framegen_block(run, &steady), "memory": run_mem, "cpu": cpu_block(run, wa, wb), "gpu": gpu_block(run, wa, wb),
        "process_io": io_block(run, wa, wb),
    });
    summary["categories"] = categories(run, &shot_rows, &timeline, t0, pin_cut);
    if shot_rows.iter().any(|r| r.get("time_of_day").is_some()) {
        summary["lighting"] = lighting(run, &shot_rows, &timeline, t0, pin_cut);
    }
    if let Some(p) = presents_block(run, &steady) {
        summary["presents"] = p;
    }

    // --- host context
    let in_w = |t: f64| wa <= t && t < wb;
    let mut disk = Map::new();
    for (k, v) in disk_cols(run, wa, wb) {
        disk.insert(k, sstat(&v, 1));
    }
    let host = json!({
        "secondary": true,
        "note": "Machine-wide context over the measured window. Not the game's usage; never evidence of a saving.",
        "available_physical_mib": sstat(&run.procmem.iter().filter(|r| in_w(r.t)).filter_map(|r| r.host_available_mb).collect::<Vec<_>>(), 0),
        "host_pages_input_per_s": sstat(&run.procmem.iter().filter(|r| in_w(r.t)).filter_map(|r| r.host_pages_input_s).collect::<Vec<_>>(), 1),
        "host_cpu_pct": sstat(&run.host_cpu.iter().filter(|x| in_w(x.0)).map(|x| x.1).collect::<Vec<_>>(), 1),
        "disk_busy_pct": disk,
        "layer_memory_pressure_events": run.pressure_times.iter().filter(|t| in_w(**t)).count(),
        "before_test": run.pretest.clone().filter(truthy).unwrap_or(json!({"label": "before test", "status": "not_measured"})),
    });

    // --- provenance and settings
    let eff_map = layers::effective_settings(&profile, &run.readback_input());
    let mism = layers::compare_settings(&eff_map, &resolved.settings);
    let mut eff: Map<String, Value> = eff_map.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
    let any_known = eff_map.values().any(|v| !v.is_null());
    eff.insert("matches_requested".into(), if any_known { json!(mism.is_empty()) } else { Value::Null });
    eff.insert("mismatches".into(), json!(mism));
    if !mism.is_empty() {
        flags.add("PRESET_MISMATCH", "invalid", mism.join("; "), None);
    }
    let commit = run.provenance.get("layer_commit").filter(|v| truthy(v)).cloned()
        .or_else(|| meta.pointer("/layer/version/commit").filter(|v| truthy(v)).cloned());
    if commit.is_none() {
        flags.add("LAYER_COMMIT_UNKNOWN", "info", "the run folder does not record the layer's source commit", None);
    }

    // --- launch/exit timeline and window state
    let launch = run.t_launch();
    let world = run.t_first_3d_frame();
    let win = run.event("window", &[]);
    let menu = run.event("screen", &[("phase", json!("menu"))]).or_else(|| run.event("menu", &[]));
    let kill = run.event("kill", &[]);
    let ready_ev = run.event("ready", &[]);
    let readiness = meta.get("readiness").filter(|v| truthy(v)).cloned().unwrap_or(Value::Null);
    let det_rec = meta.pointer("/layer/detection").filter(|v| truthy(v)).cloned().unwrap_or(json!({}));
    if det_rec.get("chosen_by_hand").map(truthy).unwrap_or(false) {
        let det = det_rec.get("detected_profile").filter(|v| truthy(v)).map(py_str).unwrap_or_else(|| "unknown".into());
        flags.add("PROFILE_FORCED", "warn", format!("the layer profile was forced with --force-profile (detected: {det})"), None);
    }
    let ov = meta.get("overlay").filter(|v| truthy(v)).cloned().unwrap_or(json!({}));
    if ov.get("enabled").map(truthy).unwrap_or(false) && ov.get("visible_during_measurement").map(truthy).unwrap_or(false) {
        flags.add("OVERLAY_VISIBLE_DURING_MEASUREMENT", "info",
            "the progress overlay was shown on the game during measurement (its effect on frame pacing is not yet validated)", None);
    }
    let ovs = meta.get("overlay_status").cloned().unwrap_or(json!({}));
    if ovs.get("status").and_then(|v| v.as_str()) == Some("failed") {
        let why = ovs.get("error").and_then(|v| v.as_str()).unwrap_or("unknown");
        flags.add("OVERLAY_FAILED", "warn", format!("the progress overlay failed and was turned off; the run went on without it ({why})"), None);
    }
    let title_gate = meta.pointer("/navigation/title").filter(|v| v.is_object()).cloned();
    if let Some(tg) = title_gate.as_ref() {
        let n = tg.get("presses").and_then(|v| v.as_u64()).unwrap_or(0);
        if n > 1 {
            flags.add("TITLE_PRESS_RETRIED", "info", format!("the title screen needed {n} presses (the first was not taken)"), None);
        }
        if tg.get("passed_by").and_then(|v| v.as_str()) == Some("not after a tool press") {
            flags.add("TITLE_GATE_MANUAL", "warn", "the title screen was left, but not right after one of the tool's presses (a press by hand, or the game moved on by itself)", None);
        }
    }
    match ready_ev.and_then(|e| e.get("method")).and_then(|v| v.as_str()) {
        Some("manual") => flags.add("MANUAL_START", "warn", "the timeline was started by hand (start.now), not by the ready detector", None),
        Some("fixed-wait") => flags.add("READY_NOT_DETECTED", "warn", "the layer gives no ready signal: the timeline started after a fixed wait", None),
        _ => {}
    }
    let info = win.and_then(|w| w.get("info")).cloned().unwrap_or(json!({}));
    if info.get("minimized").map(truthy).unwrap_or(false) {
        flags.add("WINDOW_MINIMIZED", "invalid", "the game window was minimised (presents may be throttled)", None);
    }
    if info.get("foreground").map(truthy).unwrap_or(false) {
        flags.add("WINDOW_FOREGROUND", "info", "the game window had focus at launch", None);
    }
    let mut exit = json!({"graceful": null, "method": null, "graceful_s": null, "forced": null});
    if let Some(k) = kill {
        let graceful = k.get("graceful").map(truthy).unwrap_or(false);
        exit = json!({"graceful": k.get("graceful").cloned().unwrap_or(Value::Null),
                      "method": if k.get("close_via").map(truthy).unwrap_or(false) { "window close request" } else { "forced" },
                      "graceful_s": k.get("graceful_s").cloned().unwrap_or(Value::Null), "forced": !graceful});
        if !graceful {
            flags.add("UNGRACEFUL_EXIT", "warn", "the game did not close on request and was stopped", None);
        }
    } else {
        flags.add("UNGRACEFUL_EXIT", "warn", "no record of how the game was closed", None);
    }
    let vmeta = meta.get("video").cloned().unwrap_or(Value::Null);
    let video_file = run.video.get("sha256").map(truthy).unwrap_or(false) || run.video.get("present").map(truthy).unwrap_or(false);
    // a file the recorder reports as failed (an MP4 it could not finish) is not the run's video
    let video_failed = vmeta.get("status").and_then(|v| v.as_str()) == Some("failed");
    if !video_file || video_failed {
        // the recorder's own reason when it recorded one (off, window hidden, capture refused, ...)
        let why = match (vmeta.get("status").and_then(|v| v.as_str()), vmeta.get("error").and_then(|v| v.as_str())) {
            (Some("off"), _) => " (video recording was turned off for this run)".to_string(),
            (_, Some(e)) => format!(" ({e})"),
            (Some(s), None) => format!(" (recorder: {s})"),
            _ => String::new(),
        };
        let what = if video_file { "no finished recording of the run" } else { "no recording of the run" };
        flags.add("VIDEO_MISSING", "warn", format!("{what}{why}"), None);
    }
    let rec = vmeta.get("recorder").cloned().unwrap_or(Value::Null);
    if rec.get("cost_high").map(truthy).unwrap_or(false) {
        flags.add("VIDEO_COST_HIGH", "warn", format!("the video recorder used {} % of one core and dropped {} of {} frames; its cost may have affected the measurement",
            fixed(rec["cpu_core_share"].as_f64().unwrap_or(0.0) * 100.0, 1), py_str(&rec["frames_dropped"]), py_str(&rec["ticks"])), None);
    }
    // PortWatch: the criteria ask for a 3840x2160 game frame (the run records the size it captured)
    if let Some(pw) = meta.get("portwatch").filter(|v| v.is_object()) {
        match (pw.pointer("/frame/width").and_then(|v| v.as_u64()), pw.pointer("/frame/height").and_then(|v| v.as_u64())) {
            (Some(w), Some(h)) => {
                if !crate::portwatch::frame_is_4k(w as u32, h as u32) {
                    flags.add(crate::portwatch::FLAG_NOT_4K, "warn", format!("the captured game frame is {w}x{h}, not {}x{}: the PortWatch evidence does not meet the criteria",
                        crate::portwatch::REQUIRED.0, crate::portwatch::REQUIRED.1), None);
                }
            }
            _ => {
                let why = pw.get("error").and_then(|v| v.as_str()).unwrap_or("not captured");
                flags.add(crate::portwatch::FLAG_NO_EVIDENCE, "warn", format!("no full-resolution picture of the game window was captured ({why})"), None);
            }
        }
    }
    let collectors = collectors_report(run);
    let enabled: Vec<String> = meta.get("collectors_enabled").and_then(|v| v.as_array()).into_iter().flatten().map(py_str).collect();
    let dropped: Vec<String> = collectors.iter().filter(|c| enabled.contains(&py_str(&c["name"])) && c["status"] != "measured").map(|c| py_str(&c["name"])).collect();
    if !dropped.is_empty() {
        flags.add("COLLECTOR_DROPPED", "warn", format!("enabled collectors delivered no data: {}", dropped.join(", ")), None);
    }
    let rwi = flags.run_wide_invalid();
    for row in shot_rows.iter_mut() {
        let v = row["valid"] == json!(true) && !rwi;
        row["valid"] = json!(v);
    }
    summary["shots_valid"] = json!(shot_rows.iter().filter(|s| s["valid"] == json!(true)).count());

    let inputs = id_inputs(run, scenario, path, preset);
    let report_id = format!("{}/{}/{}", run.run_id, scenario.id, &defs::sha256_hex(inputs.as_bytes())[..12]);
    let generated = opt.generated_at.unwrap_or_else(|| chrono::Utc::now().timestamp_micros() as f64 / 1e6);
    let r3 = |x: Option<f64>| x.map(|v| num(round(v, 3))).unwrap_or(Value::Null);
    let pv = |k: &str| run.provenance.get(k).cloned().unwrap_or(Value::Null);
    let sorted = |m: &IndexMap<String, String>| -> Value {
        let mut v: Vec<(&String, &String)> = m.iter().collect();
        v.sort();
        Value::Object(v.into_iter().map(|(k, x)| (k.clone(), json!(x))).collect())
    };
    let pref = preset.reference();
    let mut preset_ref = pref.clone();
    if let (Some(m), Value::Object(b)) = (preset_ref.as_object_mut(), crate::presets::preset_block(preset, &resolved)) {
        m.extend(b);
    }
    let report = json!({
        "schema": SCHEMA_ID,
        "report_id": report_id,
        "generated_utc": utc(Some(generated)),
        "generator": {"name": "gtavi-bench", "version": opt.generator_version.as_deref().unwrap_or(GENERATOR_VERSION), "git_commit": opt.git_commit, "stats_definitions": STATS_DEFINITIONS},
        "run": {
            "run_id": run.run_id, "source_layout": run.layout, "source_files": run.files,
            "started_utc": utc(launch), "scenario": scenario.reference(), "path": path.reference(), "preset": preset_ref,
            "settings": {"base_preset": pref, "overrides": ser(&resolved.overrides), "custom": resolved.custom(), "resolved": ser(&resolved.settings)},
            "output": opt.output.clone().or_else(|| meta.get("output").filter(|v| truthy(v)).cloned()).unwrap_or(json!({"root_label": null, "run_folder": null})),
            "t0_utc": utc(Some(t0)), "t0_source": t0_source,
            "timeline_s": {
                "launch_to_window_s": win.and_then(|w| w.get("after_s")).cloned().unwrap_or(Value::Null),
                "launch_to_menu_s": match (menu, launch.filter(|l| *l != 0.0)) { (Some(m), Some(l)) => r3(m["t"].as_f64().map(|t| t - l)), _ => Value::Null },
                "launch_to_first_3d_frame_s": match (world.filter(|w| *w != 0.0), launch.filter(|l| *l != 0.0)) { (Some(w), Some(l)) => r3(Some(w - l)), _ => Value::Null },
                "first_3d_frame_to_ready_s": match (ready_ev, world.filter(|w| *w != 0.0)) { (Some(r), Some(w)) => r3(r["t"].as_f64().map(|t| t - w)), _ => Value::Null },
                "first_3d_frame_to_t0_s": match world.filter(|w| *w != 0.0) { Some(w) => r3(Some(t0 - w)), None => Value::Null },
                "t0_to_close_s": kill.map(|k| r3(k["t"].as_f64().map(|t| t - t0))).unwrap_or(Value::Null),
            },
            "exit": exit,
            "readiness": readiness,
            "overlay": meta.get("overlay").cloned().unwrap_or(Value::Null),
        },
        "provenance": {
            "save": meta.get("save").cloned().unwrap_or(Value::Null),
            "game": {"exe_sha256": pv("game_exe_sha256"), "build": opt.game_build.clone().map(Value::from).or_else(|| path.data.get("game_build").cloned()).unwrap_or(Value::Null),
                     "build_label": pv("game_build_label"), "build_id": pv("game_build_id")},
            "layer": {"name": profile.id, "exe_sha256": pv("layer_exe_sha256"), "commit": commit.clone().unwrap_or(Value::Null),
                      "commit_status": if commit.is_some() { "recorded" } else { "unknown" },
                      "profile": {"id": profile.id, "version": profile.version, "status": profile.status},
                      "detection": meta.pointer("/layer/detection").cloned().unwrap_or(Value::Null),
                      "capabilities": profile.capability_matrix()},
            "effective_settings": eff,
            "env": sorted(&run.switches),
            "menu_file": sorted(&run.menu),
            "machine": {"os": pv("os"), "cpu": pv("cpu"), "logical_processors": pv("logical_processors"), "gpu": run.adapter,
                        "gpu_memory_mib": pv("gpu_memory_mib"), "ram_gib": pv("ram_gib")},
            "harness": {"version": opt.generator_version.as_deref().unwrap_or(GENERATOR_VERSION)},
        },
        "system": run.system.clone().filter(truthy).unwrap_or(json!({"status": "not_measured"})),
        "collectors": collectors,
        "shader_cache": shader_cache_block(meta, &profile, compile_rows),
        "frame_time_source": source,
        "process_scope": {"pid": run.pid, "process_name": run.process_name, "label": "combined game+layer (the title runs inside the layer's process)",
                          "auxiliary_processes": []},
        "segments": segments,
        "shots": shot_rows,
        "run_summary": summary,
        "host_context": host,
        "validity": {"valid": !flags.any_invalid(), "flags": flags.out()},
        "recording": {"video": run.video},
        "notes": notes,
    });
    // Python's dict literal has "save" twice in provenance: the later value wins, the first position stays
    let mut report = report;
    if !run_tod.is_null() {
        report["run"]["time_of_day"] = run_tod;
    }
    if let Some(tg) = title_gate {
        report["run"]["title_gate"] = tg;
    }
    if let Some(pc) = present_capture(run) {
        report["present_capture"] = pc;
    }
    report["provenance"]["save"] = json!({"name": scenario.data.get("save").cloned().unwrap_or(Value::Null), "tree_sha256": pv("save_tree_sha256")});
    Ok(report)
}

/// Checks a schema cannot express.
pub fn semantic_errors(r: &Value) -> Vec<String> {
    let mut out = vec![];
    let flags = r.pointer("/validity/flags").and_then(|v| v.as_array()).cloned().unwrap_or_default();
    let invalid = flags.iter().any(|f| f.get("severity").and_then(|v| v.as_str()) == Some("invalid"));
    if r.pointer("/validity/valid") == Some(&json!(invalid)) {
        out.push("validity.valid disagrees with the flags' severities".into());
    }
    let codes: Vec<String> = flags.iter().map(|f| py_str(f.get("code").unwrap_or(&Value::Null))).collect();
    let mut prev_end: Option<f64> = None;
    for s in r.get("segments").and_then(|v| v.as_array()).into_iter().flatten() {
        let id = py_str(&s["id"]);
        let (ps, pe) = (s["planned_start_s"].as_f64().unwrap_or(0.0), s["planned_end_s"].as_f64().unwrap_or(0.0));
        if pe <= ps {
            out.push(format!("segment {id}: planned end before start"));
        }
        if let Some(p) = prev_end {
            if (ps - p).abs() > 1e-6 {
                out.push(format!("segment {id}: planned start {} does not follow the previous end {}", py_str(&s["planned_start_s"]), crate::pyfmt::repr_f64(p)));
            }
        }
        prev_end = Some(pe);
        for c in s.get("flags").and_then(|v| v.as_array()).into_iter().flatten() {
            if !codes.contains(&py_str(c)) {
                out.push(format!("segment {id}: flag {} has no entry in validity.flags", py_str(c)));
            }
        }
        let ft = &s["frame_time"];
        let seq: Vec<f64> = ["p1_ms", "p5_ms", "median_ms", "p95_ms", "p99_ms", "p99_9_ms", "max_ms"].iter().filter_map(|k| ft[*k].as_f64()).collect();
        if seq.windows(2).any(|w| w[1] < w[0] - 1e-9) {
            out.push(format!("segment {id}: percentiles not in increasing order"));
        }
        for k in ft["unavailable_fields"].as_array().into_iter().flatten().filter_map(|v| v.as_str()) {
            if !k.contains('.') {
                if let Some(v) = ft.get(k) {
                    if !v.is_null() && !v.is_object() {
                        out.push(format!("segment {id}: {k} listed unavailable but has a value"));
                    }
                }
            }
        }
    }
    // 1.5.0 `framegen`; 1.2.0 to 1.4.0 `frame_generation`
    let fg_of = |v: &'_ Value| -> Option<Value> { v.get("framegen").or_else(|| v.get("frame_generation")).cloned() };
    let mut fgs: Vec<(String, Value)> = r.get("segments").and_then(|v| v.as_array()).into_iter().flatten()
        .filter_map(|s| fg_of(s).map(|fg| (format!("segment {}", py_str(&s["id"])), fg))).collect();
    if let Some(fg) = r.get("run_summary").and_then(fg_of) {
        fgs.push(("run_summary".into(), fg));
    }
    for (place, fg) in fgs {
        let missing = ["rendered_frames", "displayed_frames", "generated_frames", "ratio"].iter().any(|k| fg[*k].is_null());
        if missing && !truthy(&fg["reason"]) {
            out.push(format!("{place}: framegen has a missing count and no reason"));
        }
    }
    if r.pointer("/frame_time_source/exact") == Some(&json!(true)) && codes.iter().any(|c| c == "APPROXIMATE_FRAME_TIMES") {
        out.push("exact frame source but APPROXIMATE_FRAME_TIMES flag".into());
    }
    if r.pointer("/host_context/secondary") != Some(&json!(true)) {
        out.push("host_context must be marked secondary".into());
    }
    out
}

/// Frames pooled over measured windows (exact per frame, else the per-second summary lines).
fn pooled_frame_time(run: &RunData, windows: &[(f64, f64)]) -> Value {
    let st = if let Some(frames) = &run.frames {
        let pooled: Vec<f64> = frames.iter().filter(|f| windows.iter().any(|(a, b)| *a <= f.0 && f.0 < *b)).map(|f| f.1).collect();
        if pooled.is_empty() { empty_stats("exact_per_frame") } else { frame_stats(&pooled) }
    } else {
        let pooled: Vec<crate::stats::SummaryLine> = run.summary_lines.as_deref().unwrap_or(&[]).iter()
            .filter(|l| windows.iter().any(|(a, b)| l.t_end - l.span_s >= *a && l.t_end <= *b)).cloned().collect();
        if pooled.is_empty() { empty_stats("approx_per_second_summary") } else { summary_stats(&pooled) }
    };
    ser(&st)
}

pub const CATEGORIES: [&str; 4] = ["indoor-static", "indoor-moving", "outdoor-static", "outdoor-moving"];
/// 0.6.0 paths: a fast camera run that measures streaming (hitches, disk reads, texture uploads). Its shots are
/// summarised in their own category and left out of the run's steady-state frame_time, framegen and presents.
pub const STREAMING: &str = "streaming";

fn is_streaming(shot: &Value) -> bool {
    shot.get("category").and_then(|v| v.as_str()) == Some(STREAMING)
}

/// A shot's category: the path's `streaming`, else area x camera.
fn shot_category(shot: &Value) -> String {
    if is_streaming(shot) { STREAMING.into() } else { format!("{}-{}", py_str(&shot["area"]), py_str(&shot["camera"])) }
}

/// 0.6.0: a shot that needs the streaming focus (`requires: ["focus"]`).
fn needs_focus(shot: &Value) -> bool {
    shot.get("requires").and_then(|v| v.as_array()).map(|a| a.iter().any(|x| x == "focus")).unwrap_or(false)
}

/// A shot row flagged FOCUS_UNAVAILABLE: left out of the pooled frames (categories, lighting).
fn no_focus_row(r: &Value) -> bool {
    r["flags"].as_array().map(|f| f.contains(&json!("FOCUS_UNAVAILABLE"))).unwrap_or(false)
}

/// 0.6.0: the lighting conditions in run order, and how far (game minutes) a held clock may move
/// before CLOCK_NOT_HELD.
pub const LIGHTINGS: [&str; 4] = ["dawn", "day", "dusk", "night"];
pub const CLOCK_HOLD_TOLERANCE_MIN: i64 = 5;

/// "h:m[:s]" -> minutes of the day (seconds dropped); None when it is not a clock reading.
fn clock_minutes(t: &str) -> Option<i64> {
    let p: Vec<i64> = t.trim().split(':').map(|x| x.trim().parse::<i64>().ok()).collect::<Option<Vec<_>>>()?;
    if !(2..=3).contains(&p.len()) || !(0..24).contains(&p[0]) || !(0..60).contains(&p[1]) {
        return None;
    }
    Some(p[0] * 60 + p[1])
}

/// Minutes between two clock readings, the short way round midnight.
fn clock_gap(a: i64, b: i64) -> i64 {
    let d = (a - b).rem_euclid(1440);
    d.min(1440 - d)
}

/// The lighting a time of day gives: dawn 05:00-07:59, day 08:00-17:59, dusk 18:00-20:59, night otherwise.
pub fn lighting_of(t: &str) -> Value {
    match clock_minutes(t).map(|m| m / 60) {
        Some(5..=7) => json!("dawn"),
        Some(8..=17) => json!("day"),
        Some(18..=20) => json!("dusk"),
        Some(_) => json!("night"),
        None => Value::Null,
    }
}

/// A measured segment's clock: the time requested, its lighting, whether it was set (the last clock change at or
/// before the segment in the timeline, else the run's own setting), the clock read at the start and at the end of
/// the window, and a CLOCK_NOT_HELD message when a time that was set moved more than CLOCK_HOLD_TOLERANCE_MIN
/// (start or end against the request, or start against end).
fn shot_clock(run: &RunData, timeline: &[defs::TimelineEntry], id: &str, req: &str, run_set: Option<&Value>) -> (Value, Option<String>) {
    let ev = |name: &str| run.events.iter().find(|e| e.get("event").and_then(|v| v.as_str()) == Some(name) && e["segment"] == json!(id));
    let pos = |s: &str| timeline.iter().position(|x| x.id == s);
    let here = pos(id).unwrap_or(usize::MAX);
    let change = run.events.iter()
        .filter(|e| e.get("event").and_then(|v| v.as_str()) == Some("shot-time-of-day"))
        .filter(|e| e["segment"].as_str().and_then(pos).map(|p| p <= here).unwrap_or(false))
        .last();
    let (set, reason) = match change.or(run_set) {
        None => (false, json!("the run recorded no attempt to set it")),
        Some(e) if e["requested"].as_str().map(str::trim) != Some(req) =>
            (false, json!(format!("the clock in force was {}", e["requested"].as_str().unwrap_or("not set")))),
        Some(e) if e["set"] == json!(true) => (true, Value::Null),
        Some(e) => (false, json!(e["reason"].as_str().unwrap_or("no reason recorded"))),
    };
    let (start, end) = (ev("time-of-day-start"), ev("time-of-day-check"));
    let obs = |e: Option<&Value>| e.map(|e| e["observed"].clone()).unwrap_or(Value::Null);
    let mins = |e: Option<&Value>| e.and_then(|e| e["observed"].as_str()).and_then(clock_minutes);
    let (ms, me, mr) = (mins(start), mins(end), clock_minutes(req));
    let worst = [(ms, mr), (me, mr), (ms, me)].iter().filter_map(|(a, b)| Some(clock_gap((*a)?, (*b)?))).max();
    let drift = match worst {
        Some(w) if set && w > CLOCK_HOLD_TOLERANCE_MIN => Some(format!(
            "the clock was not held at {req}: {} at the start of the window, {} at the end ({w} game minutes off; tolerance {CLOCK_HOLD_TOLERANCE_MIN})",
            obs(start).as_str().unwrap_or("not read"), obs(end).as_str().unwrap_or("not read"))),
        _ => None,
    };
    (json!({"requested": req, "lighting": lighting_of(req), "set": set, "reason": reason,
            "observed_at_start": obs(start), "observed_at_end": obs(end),
            "weather_at_end": end.map(|e| e["weather"].clone()).unwrap_or(Value::Null)}), drift)
}

/// 0.6.0: the shots summarised by lighting (from each shot's time of day): ids, counts, the times requested,
/// and the steady-state shots' measured time and frames pooled over their windows (streaming shots are listed
/// but not pooled, as in the run's frame_time). Only the conditions the path has, in run order.
fn lighting(run: &RunData, shot_rows: &[Value], timeline: &[defs::TimelineEntry], t0: f64, cut: Option<f64>) -> Value {
    let mut out = Map::new();
    for l in LIGHTINGS {
        let rows: Vec<&Value> = shot_rows.iter().filter(|r| r.pointer("/time_of_day/lighting") == Some(&json!(l))).collect();
        if rows.is_empty() {
            continue;
        }
        let mut times: Vec<String> = rows.iter().filter_map(|r| r.pointer("/time_of_day/requested").and_then(|v| v.as_str()).map(String::from)).collect();
        times.sort();
        times.dedup();
        let windows: Vec<(f64, f64)> = rows.iter().filter(|r| r["category"] != json!(STREAMING) && !no_focus_row(r))
            .filter_map(|r| r["measured_segment"].as_str().and_then(|m| timeline.iter().find(|x| x.id == m)))
            .map(|x| (t0 + x.start, cut.map(|c| c.max(t0 + x.start)).unwrap_or(f64::MAX).min(t0 + x.end))).collect();
        out.insert(l.into(), json!({
            "shots": rows.iter().map(|r| r["id"].clone()).collect::<Vec<_>>(),
            "shots_total": rows.len(),
            "shots_valid": rows.iter().filter(|r| r["valid"] == json!(true)).count(),
            "times": times,
            "streaming_shots": rows.iter().filter(|r| r["category"] == json!(STREAMING)).map(|r| r["id"].clone()).collect::<Vec<_>>(),
            "measured_s": num(round(pysum(windows.iter().map(|(a, b)| b - a)), 3)),
            "frame_time": pooled_frame_time(run, &windows),
        }));
    }
    Value::Object(out)
}

/// The shots summarised by category (area x camera): ids, counts, measured time and frames pooled
/// over their measured windows (cut where the camera pin failed or was lost: `cut`).
fn categories(run: &RunData, shot_rows: &[Value], timeline: &[defs::TimelineEntry], t0: f64, cut: Option<f64>) -> Value {
    let mut out = Map::new();
    let streaming = shot_rows.iter().any(|r| r["category"] == json!(STREAMING));
    for cat in CATEGORIES.iter().copied().chain(streaming.then_some(STREAMING)) {
        let rows: Vec<&Value> = shot_rows.iter().filter(|r| r["category"] == json!(cat)).collect();
        let windows: Vec<(f64, f64)> = rows.iter().filter(|r| !no_focus_row(r))
            .filter_map(|r| r["measured_segment"].as_str().and_then(|m| timeline.iter().find(|x| x.id == m)))
            .map(|x| (t0 + x.start, cut.map(|c| c.max(t0 + x.start)).unwrap_or(f64::MAX).min(t0 + x.end))).collect();
        out.insert(cat.into(), json!({
            "shots": rows.iter().map(|r| r["id"].clone()).collect::<Vec<_>>(),
            "shots_total": rows.len(),
            "shots_valid": rows.iter().filter(|r| r["valid"] == json!(true)).count(),
            "measured_s": num(round(pysum(windows.iter().map(|(a, b)| b - a)), 3)),
            "dynamic_content_shots": rows.iter().filter(|r| truthy(&r["dynamic_content"])).map(|r| r["id"].clone()).collect::<Vec<_>>(),
            "frame_time": pooled_frame_time(run, &windows),
        }));
    }
    Value::Object(out)
}

/// The schema file for a report's `schema` version: 1.1.0 to 1.4.0 use `report-1.4.schema.json`.
pub fn schema_file(r: &Value) -> &'static str {
    match r.get("schema").and_then(|v| v.as_str()) {
        Some(v) if OLD_SCHEMA_IDS.contains(&v) => "report-1.4.schema.json",
        _ => "report.schema.json",
    }
}

/// Schema errors, else semantic errors (empty: valid).
pub fn validate(r: &Value) -> Vec<String> {
    let e = defs::validate_against(r, schema_file(r));
    if e.is_empty() { semantic_errors(r) } else { e }
}

/// `report-from-run`: load the run folder, the scenario (and its path and preset) and build the report.
pub fn report_from_run(run_dir: &std::path::Path, scenario: &str, src: &Source, preset: Option<&str>, hash_video: bool, opt: &BuildOptions)
    -> Result<(Report, Vec<String>), String> {
    let run = crate::runfolder::load(run_dir, hash_video)?;
    let sc = defs::load_scenario(scenario, src).map_err(|e| e.0)?;
    let path = defs::load_path(sc.data["path"].as_str().unwrap_or_default(), src).map_err(|e| e.0)?;
    let pr = defs::load_preset(preset.unwrap_or(sc.data["preset"].as_str().unwrap_or_default()), src).map_err(|e| e.0)?;
    let r = build(&run, &sc, &path, &pr, src, opt)?;
    let errs = validate(&r);
    Ok((r, errs))
}

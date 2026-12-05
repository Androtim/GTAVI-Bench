// SPDX-License-Identifier: GPL-3.0-or-later
//! Definitions: presets, scenarios, camera paths, layer profiles and the bundled save manifest,
//! embedded at compile time from the repository (`presets/`, `scenarios/`, `paths/`, `adapters/`,
//! `schema/`, `saves/*.sha256`). A definitions folder on disk may be given instead (same layout);
//! it falls back to the embedded files, like the Python `root` argument falls back to the repository.

use crate::pyfmt::{py_repr, repr_f64};
use include_dir::{include_dir, Dir};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

static PRESETS: Dir = include_dir!("$CARGO_MANIFEST_DIR/../../presets");
static SCENARIOS: Dir = include_dir!("$CARGO_MANIFEST_DIR/../../scenarios");
static PATHS: Dir = include_dir!("$CARGO_MANIFEST_DIR/../../paths");
static ADAPTERS: Dir = include_dir!("$CARGO_MANIFEST_DIR/../../adapters");
static SCHEMAS: Dir = include_dir!("$CARGO_MANIFEST_DIR/../../schema");
pub const SAVE_MANIFEST_FIRST: &str = include_str!("../../../saves/first.sha256");
pub const SAVE_MANIFEST_V1_0: &str = include_str!("../../../saves/benchmark-save-v1.0.sha256");

pub const PRESET_SCHEMA: &str = "gtavi-bench/preset/1.0.0";
pub const SCENARIO_SCHEMA: &str = "gtavi-bench/scenario/1.0.0";
pub const PROFILE_SCHEMA: &str = "gtavi-bench/layer-profile/1.0.0";
pub const MAX_FIXED_LENGTH_S: f64 = 300.0;

pub const SETTING_FIELDS: [&str; 10] = ["console_profile", "output_width", "output_height", "upscaler", "upscaler_mode",
    "framegen", "framegen_type", "ray_tracing", "frame_cap_fps", "window_mode"];

fn allowed(k: &str) -> Option<&'static [&'static str]> {
    Some(match k {
        "console_profile" => &["series-x", "series-s"],
        "upscaler" => &["dlss", "title", "none", "fsr", "xess"],
        "upscaler_mode" => &["dlaa", "quality", "balanced", "performance", "ultraperformance", "native", "ultraquality"],
        "framegen" => &["off", "2x", "3x", "4x", "5x", "6x"],
        "framegen_type" => &["auto", "dlss", "fsr", "fsr4"],
        "ray_tracing" => &["off", "software", "hardware"],
        "window_mode" => &["windowed", "borderless"],
        _ => return None,
    })
}

/// The warning for a window mode that asks for exclusive fullscreen (owner, 2026-12-04).
pub const EXCLUSIVE_FULLSCREEN_WARNING: &str = "pictures and alt-tab are unreliable in exclusive fullscreen: a minimized exclusive-fullscreen game window     cannot be put back without taking focus, so its stills and video stop. No supported port runs exclusive fullscreen; use windowed or borderless";

/// Does this `window_mode` value ask for exclusive fullscreen? Presets allow only windowed and
/// borderless; this names the refusal, and the run's window guard never restores such a window.
pub fn exclusive_fullscreen_asked(window_mode: &str) -> bool {
    let m = window_mode.trim().to_ascii_lowercase().replace(['-', ' '], "_");
    matches!(m.as_str(), "fullscreen" | "exclusive" | "exclusive_fullscreen" | "fullscreen_exclusive" | "full_screen")
}

#[derive(Debug)]
pub struct DefError(pub String);
impl std::fmt::Display for DefError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for DefError {}
pub type Result<T> = std::result::Result<T, DefError>;

fn err<T>(s: impl Into<String>) -> Result<T> {
    Err(DefError(s.into()))
}

/// A loaded definition file (preset, scenario or path).
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Loaded {
    pub kind: String,
    pub id: String,
    pub version: String,
    pub sha256: String,
    pub file: String,
    pub data: Value,
}

impl Loaded {
    /// `{"id", "version", "sha256"[, "status"]}` as the report records it.
    pub fn reference(&self) -> Value {
        let mut m = Map::new();
        m.insert("id".into(), json!(self.id));
        m.insert("version".into(), json!(self.version));
        m.insert("sha256".into(), json!(self.sha256));
        if let Some(s) = self.data.get("status") {
            m.insert("status".into(), s.clone());
        }
        Value::Object(m)
    }
}

pub fn toml_to_json(v: toml::Value) -> Value {
    match v {
        toml::Value::String(s) => Value::String(s),
        toml::Value::Integer(i) => json!(i),
        toml::Value::Float(f) => crate::pyfmt::num(f),
        toml::Value::Boolean(b) => Value::Bool(b),
        toml::Value::Datetime(d) => Value::String(d.to_string()),
        toml::Value::Array(a) => Value::Array(a.into_iter().map(toml_to_json).collect()),
        toml::Value::Table(t) => Value::Object(t.into_iter().map(|(k, v)| (k, toml_to_json(v))).collect()),
    }
}

pub fn parse_toml(text: &str) -> Result<Value> {
    let t: toml::Table = text.parse().map_err(|e: toml::de::Error| DefError(e.to_string()))?;
    Ok(toml_to_json(toml::Value::Table(t)))
}

pub fn sha256_hex(b: &[u8]) -> String {
    hex::encode(Sha256::digest(b))
}

fn embedded(folder: &str) -> &'static Dir<'static> {
    match folder {
        "presets" => &PRESETS,
        "scenarios" => &SCENARIOS,
        "paths" => &PATHS,
        "adapters" => &ADAPTERS,
        _ => &SCHEMAS,
    }
}

/// Where definitions come from: the embedded repository files, optionally overlaid by a folder.
#[derive(Clone, Debug, Default)]
pub struct Source {
    pub root: Option<PathBuf>,
}

impl Source {
    pub fn embedded() -> Self {
        Source { root: None }
    }
    pub fn dir(root: impl Into<PathBuf>) -> Self {
        Source { root: Some(root.into()) }
    }

    /// (raw bytes, display name) of `<folder>/<ident><suffix>`; an existing file path is read as is.
    pub fn find(&self, folder: &str, ident: &str, suffix: &str) -> Result<(Vec<u8>, String)> {
        let p = Path::new(ident);
        if ident.ends_with(suffix) && p.is_file() {
            return std::fs::read(p).map(|b| (b, ident.to_string())).map_err(|e| DefError(e.to_string()));
        }
        let name = format!("{ident}{suffix}");
        if folder == "presets" {
            // Base presets are locked: a local preset may not shadow one (names compared ignoring case).
            if let (Some(base), Some(local)) = (embedded("presets").files().filter_map(|f| f.path().file_name()?.to_str()?.strip_suffix(suffix))
                    .find(|b| b.eq_ignore_ascii_case(ident)), self.shadowing(ident, suffix)) {
                return err(crate::presets::shadow_message(&local, base));
            }
        }
        if let Some(root) = &self.root {
            let f = root.join(folder).join(&name);
            if f.is_file() {
                return std::fs::read(&f).map(|b| (b, f.display().to_string())).map_err(|e| DefError(e.to_string()));
            }
        }
        if let Some(f) = embedded(folder).get_file(&name) {
            return Ok((f.contents().to_vec(), format!("{folder}/{name}")));
        }
        err(format!("no {} named {} ({folder}/{name})", &folder[..folder.len() - 1], py_repr(&json!(ident))))
    }

    /// The local preset file stem (in the definitions folder) matching `ident` ignoring case.
    fn shadowing(&self, ident: &str, suffix: &str) -> Option<String> {
        let root = self.root.as_ref()?;
        std::fs::read_dir(root.join("presets")).ok()?.flatten()
            .filter_map(|e| e.file_name().to_str().and_then(|n| n.strip_suffix(suffix)).map(String::from))
            .find(|n| n.eq_ignore_ascii_case(ident))
    }

    /// Local presets (definitions folder) that shadow a base preset: (local name, base name).
    pub fn shadowed_presets(&self) -> Vec<(String, String)> {
        let Some(root) = &self.root else { return vec![] };
        let bases: Vec<String> = Source::embedded().list("presets", ".toml");
        let mut out = vec![];
        for e in std::fs::read_dir(root.join("presets")).into_iter().flatten().flatten() {
            if let Some(n) = e.file_name().to_str().and_then(|n| n.strip_suffix(".toml")) {
                if let Some(b) = bases.iter().find(|b| b.eq_ignore_ascii_case(n)) {
                    out.push((n.to_string(), b.clone()));
                }
            }
        }
        out.sort();
        out
    }

    /// Names (without suffix) available in a folder, embedded and overlaid.
    pub fn list(&self, folder: &str, suffix: &str) -> Vec<String> {
        let mut out: Vec<String> = embedded(folder).files().filter_map(|f| {
            let n = f.path().file_name()?.to_str()?;
            n.strip_suffix(suffix).map(String::from)
        }).collect();
        if let Some(root) = &self.root {
            if let Ok(rd) = std::fs::read_dir(root.join(folder)) {
                for e in rd.flatten() {
                    if let Some(n) = e.file_name().to_str().and_then(|n| n.strip_suffix(suffix)) {
                        out.push(n.to_string());
                    }
                }
            }
        }
        out.sort();
        out.dedup();
        out
    }

    /// Every port profile file: (file name, text), sorted by name; a folder's files replace embedded ones.
    pub fn adapter_files(&self) -> Vec<(String, String)> {
        let mut map = std::collections::BTreeMap::new();
        for f in ADAPTERS.files() {
            if let (Some(n), Some(t)) = (f.path().file_name().and_then(|n| n.to_str()), f.contents_utf8()) {
                if n.ends_with(".toml") {
                    map.insert(n.to_string(), t.to_string());
                }
            }
        }
        if let Some(root) = &self.root {
            if let Ok(rd) = std::fs::read_dir(root.join("adapters")) {
                for e in rd.flatten() {
                    let n = e.file_name().to_string_lossy().to_string();
                    if n.ends_with(".toml") {
                        if let Ok(t) = std::fs::read_to_string(e.path()) {
                            map.insert(n, t);
                        }
                    }
                }
            }
        }
        map.into_iter().collect()
    }
}

pub fn schema_text(name: &str) -> Option<&'static str> {
    SCHEMAS.get_file(name).and_then(|f| f.contents_utf8())
}

fn s_of<'a>(d: &'a Value, k: &str) -> Option<&'a str> {
    d.get(k).and_then(|v| v.as_str())
}

pub fn check_preset(d: &Value) -> Vec<String> {
    let mut out = vec![];
    if s_of(d, "schema") != Some(PRESET_SCHEMA) {
        out.push(format!("schema must be {PRESET_SCHEMA}"));
    }
    for k in ["id", "version", "title"] {
        if s_of(d, k).is_none() {
            out.push(format!("missing {k}"));
        }
    }
    let empty = json!({});
    let s = d.get("settings").unwrap_or(&empty);
    for k in SETTING_FIELDS {
        if s.get(k).is_none() {
            out.push(format!("settings.{k} missing"));
        }
    }
    for k in ["console_profile", "upscaler", "upscaler_mode", "framegen", "framegen_type", "ray_tracing", "window_mode"] {
        if let (Some(v), Some(a)) = (s.get(k), allowed(k)) {
            if !v.as_str().map(|x| a.contains(&x)).unwrap_or(false) {
                let mut sorted: Vec<&str> = a.to_vec();
                sorted.sort();
                out.push(format!("settings.{k}={} not in [{}]", py_repr(v), sorted.iter().map(|x| format!("'{x}'")).collect::<Vec<_>>().join(", ")));
                if k == "window_mode" && v.as_str().is_some_and(exclusive_fullscreen_asked) {
                    out.push(format!("settings.window_mode: {EXCLUSIVE_FULLSCREEN_WARNING}"));
                }
            }
        }
    }
    for k in ["output_width", "output_height", "frame_cap_fps"] {
        if let Some(v) = s.get(k) {
            if !(v.is_i64() && v.as_i64().unwrap() >= 0) {
                out.push(format!("settings.{k} must be a non-negative integer"));
            }
        }
    }
    out.extend(check_vendor_tables(d));
    out
}

/// The GPU vendors a preset's `[vendor.<name>]` tables may name.
pub const VENDOR_KEYS: [&str; 3] = ["nvidia", "amd", "intel"];
/// The settings a `[vendor.<name>]` table may replace.
pub const VENDOR_SETTINGS: [&str; 2] = ["upscaler", "upscaler_mode"];

/// Problems in a preset's optional `[vendor.<nvidia|amd|intel>]` tables (each replaces `upscaler`
/// and/or `upscaler_mode` when the primary GPU is from that vendor).
fn check_vendor_tables(d: &Value) -> Vec<String> {
    let mut out = vec![];
    let Some(v) = d.get("vendor") else { return out };
    let Some(tables) = v.as_object() else {
        out.push("vendor must be a table of tables".into());
        return out;
    };
    for (name, t) in tables {
        if !VENDOR_KEYS.contains(&name.as_str()) {
            out.push(format!("vendor.{name}: not one of {}", VENDOR_KEYS.join(", ")));
            continue;
        }
        let Some(t) = t.as_object() else {
            out.push(format!("vendor.{name} must be a table"));
            continue;
        };
        for (k, val) in t {
            match (VENDOR_SETTINGS.contains(&k.as_str()), allowed(k)) {
                (true, Some(a)) if val.as_str().map(|x| a.contains(&x)).unwrap_or(false) => {}
                (true, Some(_)) => out.push(format!("vendor.{name}.{k}={} is not an allowed value", py_repr(val))),
                _ => out.push(format!("vendor.{name}.{k}: only {} may differ per vendor", VENDOR_SETTINGS.join(" and "))),
            }
        }
    }
    out
}

fn parse_any(raw: &[u8], file: &str) -> Result<Value> {
    let text = std::str::from_utf8(raw).map_err(|e| DefError(e.to_string()))?;
    if file.ends_with(".toml") {
        parse_toml(text)
    } else {
        serde_json::from_str(text).map_err(|e| DefError(e.to_string()))
    }
}

fn loaded(kind: &str, raw: &[u8], file: String, d: Value) -> Loaded {
    Loaded {
        kind: kind.into(),
        id: s_of(&d, "id").unwrap_or_default().into(),
        version: s_of(&d, "version").unwrap_or_default().into(),
        sha256: sha256_hex(raw),
        file,
        data: d,
    }
}

pub fn load_preset(ident: &str, src: &Source) -> Result<Loaded> {
    let (raw, file) = src.find("presets", ident, ".toml")?;
    let d = parse_any(&raw, &file)?;
    let p = check_preset(&d);
    if !p.is_empty() {
        return err(format!("{file}: {}", p.join("; ")));
    }
    Ok(loaded("preset", &raw, file, d))
}

pub fn load_scenario(ident: &str, src: &Source) -> Result<Loaded> {
    let (raw, file) = src.find("scenarios", ident, ".toml")?;
    let d = parse_any(&raw, &file)?;
    let mut out = vec![];
    if s_of(&d, "schema") != Some(SCENARIO_SCHEMA) {
        out.push(format!("schema must be {SCENARIO_SCHEMA}"));
    }
    for k in ["id", "version", "title", "save", "path", "preset", "status"] {
        if s_of(&d, k).is_none() {
            out.push(format!("missing {k}"));
        }
    }
    if !out.is_empty() {
        return err(format!("{file}: {}", out.join("; ")));
    }
    Ok(loaded("scenario", &raw, file, d))
}

pub fn load_path(ident: &str, src: &Source) -> Result<Loaded> {
    let (raw, file) = src.find("paths", ident, ".json")?;
    let d = parse_any(&raw, &file)?;
    let mut errors = validate_against(&d, "camera-path.schema.json");
    if errors.is_empty() {
        errors.extend(check_path_semantics(&d));   // the semantic checks index fields the schema guarantees
    }
    if !errors.is_empty() {
        return err(format!("{file}: {}", errors.join("; ")));
    }
    Ok(loaded("path", &raw, file, d))
}

/// JSON Schema (draft 2020-12) errors of `doc` against an embedded schema, "<pointer>: <message>".
pub fn validate_against(doc: &Value, schema_name: &str) -> Vec<String> {
    let Some(text) = schema_text(schema_name) else { return vec![format!("no schema {schema_name}")] };
    let schema: Value = serde_json::from_str(text).expect("embedded schema is JSON");
    let compiled = match jsonschema::JSONSchema::options().with_draft(jsonschema::Draft::Draft202012).compile(&schema) {
        Ok(c) => c,
        Err(e) => return vec![format!("schema {schema_name}: {e}")],
    };
    let mut out: Vec<(String, String)> = match compiled.validate(doc) {
        Ok(()) => vec![],
        Err(errs) => errs.map(|e| {
            let p = e.instance_path.to_string();
            let p = p.trim_start_matches('/').to_string();
            (p.clone(), format!("{}: {}", if p.is_empty() { "<root>".into() } else { p }, e))
        }).collect(),
    };
    out.sort();
    out.into_iter().map(|x| x.1).collect()
}

fn arr<'a>(d: &'a Value, k: &str) -> Vec<&'a Value> {
    d.get(k).and_then(|v| v.as_array()).map(|a| a.iter().collect()).unwrap_or_default()
}

fn f(d: &Value, k: &str) -> f64 {
    d.get(k).and_then(|v| v.as_f64()).unwrap_or(0.0)
}

pub fn segment_poses(seg: &Value) -> Vec<String> {
    if s_of(seg, "kind") == Some("hold") {
        vec![s_of(seg, "pose").unwrap_or_default().to_string()]
    } else {
        arr(seg, "keyframes").iter().map(|k| s_of(k, "pose").unwrap_or_default().to_string()).collect()
    }
}

fn g(x: f64) -> String {
    // Python's "{:g}"
    if x == x.trunc() && x.abs() < 1e16 {
        format!("{}", x as i64)
    } else {
        let r = repr_f64(x);
        r
    }
}

/// A pose with neither captured values (position and forward) nor a `derive` (1.2.0).
fn pose_empty(p: &Value) -> bool {
    let null = |k: &str| p.get(k).map(|v| v.is_null()).unwrap_or(true);
    (null("position_m") || null("forward")) && null("derive")
}

pub fn check_path_semantics(d: &Value) -> Vec<String> {
    let mut out = vec![];
    let empty = json!({});
    let poses = d.get("poses").unwrap_or(&empty);
    let mut ids = std::collections::HashSet::new();
    for seg in arr(d, "segments") {
        let id = s_of(seg, "id").unwrap_or_default();
        if !ids.insert(id.to_string()) {
            out.push(format!("duplicate segment id {id}"));
        }
        for n in segment_poses(seg) {
            if poses.get(&n).is_none() {
                out.push(format!("segment {id}: unknown pose '{n}'"));
            }
        }
        if s_of(seg, "kind") == Some("move") {
            let ts: Vec<f64> = arr(seg, "keyframes").iter().map(|k| f(k, "t_s")).collect();
            let sorted = ts.windows(2).all(|w| w[0] <= w[1]);
            if !sorted || ts.first() != Some(&0.0) || (ts.last().copied().unwrap_or(0.0) - f(seg, "duration_s")).abs() > 1e-9 {
                out.push(format!("segment {id}: keyframes must run from 0 to duration_s in order"));
            }
        }
    }
    if let Some(e) = d.get("evidence_screenshot_shot").and_then(Value::as_str) {
        if !path_shots(d).iter().any(|s| s["id"].as_str() == Some(e)) {
            out.push(format!("evidence_screenshot_shot: '{e}' is not one of the path's shots"));
        }
    }
    if s_of(d, "status") == Some("scouted") {
        if let Some(m) = poses.as_object() {
            for (name, p) in m {
                if pose_empty(p) {
                    out.push(format!("scouted path with an empty pose '{name}'"));
                }
            }
        }
    }
    let requires: Vec<&str> = arr(d, "requires").iter().filter_map(|v| v.as_str()).collect();
    if arr(d, "segments").iter().any(|s| s_of(s, "kind") == Some("move")) && !requires.contains(&"camera_path_player") {
        out.push("move segments need 'camera_path_player' in requires".into());
    }
    out.extend(check_shots(d));
    out
}

fn measured(s: &Value) -> bool {
    s.get("measured").and_then(|v| v.as_bool()).unwrap_or(false)
}

pub fn check_shots(d: &Value) -> Vec<String> {
    let mut out = vec![];
    let segs = arr(d, "segments");
    let empty = json!({});
    let timing = d.get("timing").unwrap_or(&empty);
    let total = crate::pyfmt::pysum(segs.iter().map(|s| f(s, "duration_s"))) + f(timing, "settle_s") + f(timing, "warmup_s");
    if let Some(fl) = d.get("fixed_length_s").and_then(|v| v.as_f64()) {
        if (total - fl).abs() > 1e-6 {
            out.push(format!("fixed_length_s is {} but the timeline adds up to {} s", g(fl), g(total)));
        }
        if fl > MAX_FIXED_LENGTH_S {
            out.push(format!("fixed_length_s over {} s", g(MAX_FIXED_LENGTH_S)));
        }
    }
    let Some(shots) = d.get("shots").and_then(|v| v.as_array()) else { return out };
    if d.get("fixed_length_s").is_none() {
        out.push("a path with shots needs fixed_length_s".into());
    }
    let ids: Vec<&str> = shots.iter().filter_map(|s| s_of(s, "id")).collect();
    let uniq: std::collections::HashSet<_> = ids.iter().collect();
    if uniq.len() != ids.len() {
        out.push("duplicate shot ids".into());
    }
    // 0.6.0: the hero shot's still is the score card's background; one at most
    if shots.iter().filter(|s| s.get("hero") == Some(&json!(true))).count() > 1 {
        out.push("more than one hero shot".into());
    }
    let poses = d.get("poses").unwrap_or(&empty);
    for shot in shots {
        let sid = s_of(shot, "id").unwrap_or_default();
        let mine: Vec<&&Value> = segs.iter().filter(|s| s_of(s, "shot") == Some(sid)).collect();
        let measures: Vec<&&&Value> = mine.iter().filter(|s| s_of(s, "role") == Some("measure")).collect();
        if measures.len() != 1 {
            out.push(format!("shot {sid}: needs exactly one measure segment (has {})", measures.len()));
            continue;
        }
        let m = measures[0];
        if !measured(m) {
            out.push(format!("shot {sid}: its measure segment is not measured"));
        }
        let cam = s_of(shot, "camera").unwrap_or_default();
        let kind = s_of(m, "kind").unwrap_or_default();
        if (cam == "static") != (kind == "hold") {
            out.push(format!("shot {sid}: camera {cam} but its measure segment is a {kind}"));
        }
        if s_of(shot, "category") == Some("streaming") {
            // 0.6.0: a streaming shot is a fast camera run, so it moves
            if cam != "moving" {
                out.push(format!("shot {sid}: category streaming but camera {cam} (a streaming shot moves)"));
            }
        } else if let Some(c) = s_of(shot, "category") {
            let area = s_of(shot, "area").unwrap_or_default();
            if c != format!("{area}-{cam}") {
                out.push(format!("shot {sid}: category {c} but area {area} and camera {cam}"));
            }
        }
        if s_of(shot, "status") == Some("scouted") {
            for s in &mine {
                for n in segment_poses(s) {
                    let p = poses.get(&n).unwrap_or(&empty);
                    if pose_empty(p) {
                        out.push(format!("scouted shot {sid} uses the empty pose '{n}'"));
                    }
                }
            }
        }
    }
    for s in &segs {
        let id = s_of(s, "id").unwrap_or_default();
        match s_of(s, "role") {
            None => out.push(format!("segment {id}: a path with shots needs a role on every segment")),
            Some("transition") => {
                if measured(s) || s.get("shot").map(crate::pyfmt::truthy).unwrap_or(false) {
                    out.push(format!("segment {id}: a transition is unmeasured and belongs to no shot"));
                }
            }
            Some(role) => {
                let shot = s_of(s, "shot");
                if !shot.map(|x| ids.contains(&x)).unwrap_or(false) {
                    out.push(format!("segment {id}: unknown shot {}", py_repr(s.get("shot").unwrap_or(&Value::Null))));
                }
                if (role == "measure") != measured(s) {
                    out.push(format!("segment {id}: only measure segments are measured"));
                }
            }
        }
    }
    out
}

/// The path's shots; a 1.0.0 path without them has one implicit shot per measured segment.
/// The evidence screenshot's shot when the path names none (owner, 2026-12-05: the house yard and
/// drive of the standard path). A code default, so the standard path's file and hash stay as they were.
pub const DEFAULT_EVIDENCE_SHOT: &str = "house-yard-wide";

/// The shot whose middle is saved as the evidence screenshot: the path's optional
/// `evidence_screenshot_shot` when it is one of its shots, else [`DEFAULT_EVIDENCE_SHOT`] when the
/// path has it, else the path's first shot.
pub fn evidence_shot(d: &Value) -> Option<String> {
    let shots = path_shots(d);
    let ids: Vec<&str> = shots.iter().filter_map(|s| s["id"].as_str()).collect();
    d.get("evidence_screenshot_shot").and_then(Value::as_str).filter(|e| ids.contains(e))
        .or(ids.iter().copied().find(|i| *i == DEFAULT_EVIDENCE_SHOT))
        .or(ids.first().copied()).map(String::from)
}

pub fn path_shots(d: &Value) -> Vec<Value> {
    if let Some(s) = d.get("shots").filter(|v| !v.is_null()) {
        return s.as_array().cloned().unwrap_or_default();
    }
    let area = match s_of(d, "area") {
        Some(a @ ("indoor" | "outdoor")) => a,
        _ => "indoor",
    };
    arr(d, "segments").iter().filter(|s| measured(s)).map(|s| json!({
        "id": s["id"], "area": area,
        "camera": if s_of(s, "kind") == Some("hold") { "static" } else { "moving" },
        "status": if s_of(d, "status") == Some("scouted") { "scouted" } else { "unscouted" },
        "implicit": true,
    })).collect()
}

// ------------------------------------------------------------------ shot sets

pub const SHOT_SETS_SCHEMA: &str = "gtavi-bench/shot-sets/1.0.0";
/// The short run (owner, 2026-12-05: "build a fast mode with only those 4 shots"): the set the
/// launcher's "Short run" checkbox and the CLI's `--short` ask for.
pub const SHORT_SET: &str = "short";
/// What a run without a shot set is called when sets are compared: every shot of the path.
pub const FULL_SET: &str = "full";
/// The longest settle a set may give a shot.
const MAX_SET_SETTLE_S: f64 = 60.0;

fn major(v: &str) -> &str {
    v.split('.').next().unwrap_or("")
}

/// The problems of a shot-set file against its path (empty: fine): schema, the path's id and major
/// version, and per set a title, at least one shot, known and unique shot ids in the path's order,
/// and settle overrides only for the set's own shots, on a hold settle segment, within 60 s.
pub fn check_shot_sets(d: &Value, path: &Value) -> Vec<String> {
    let mut out = vec![];
    if s_of(d, "schema") != Some(SHOT_SETS_SCHEMA) {
        out.push(format!("schema must be {SHOT_SETS_SCHEMA}"));
    }
    if s_of(d, "path") != s_of(path, "id") {
        out.push(format!("made for path {} but the path is {}", py_repr(d.get("path").unwrap_or(&Value::Null)), py_repr(path.get("id").unwrap_or(&Value::Null))));
    }
    let (pv, sv) = (s_of(path, "version").unwrap_or(""), s_of(d, "path_version").unwrap_or(""));
    if major(pv) != major(sv) {
        out.push(format!("made for path version {sv} but the path is version {pv} (another major version may have other shots)"));
    }
    let order: Vec<String> = path_shots(path).iter().filter_map(|s| s_of(s, "id").map(String::from)).collect();
    let segs = arr(path, "segments");
    let Some(sets) = d.get("sets").and_then(|v| v.as_object()).filter(|m| !m.is_empty()) else {
        out.push("no sets".into());
        return out;
    };
    for (name, set) in sets {
        let at = format!("set {name}");
        if name == FULL_SET || name.is_empty() || !name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-') {
            out.push(format!("{at}: a set name is lower-case letters, digits and '-', and not '{FULL_SET}'"));
        }
        if s_of(set, "title").map(str::trim).unwrap_or("").is_empty() {
            out.push(format!("{at}: needs a title"));
        }
        let Some(shots) = set.get("shots").and_then(|v| v.as_array()) else {
            out.push(format!("{at}: needs a list of shots"));
            continue;
        };
        if shots.is_empty() {
            out.push(format!("{at}: has no shots"));
        }
        let mut seen: Vec<&str> = vec![];
        for s in shots {
            match s.as_str() {
                Some(id) if !order.iter().any(|o| o == id) => out.push(format!("{at}: unknown shot {}", py_repr(s))),
                Some(id) if seen.contains(&id) => out.push(format!("{at}: shot {id} twice")),
                Some(id) => seen.push(id),
                None => out.push(format!("{at}: a shot id is a string, not {}", py_repr(s))),
            }
        }
        let pos: Vec<usize> = seen.iter().filter_map(|id| order.iter().position(|o| o == id)).collect();
        if pos.windows(2).any(|w| w[0] > w[1]) {
            out.push(format!("{at}: shots must be in the path's order ({})", order.join(", ")));
        }
        if let Some(st) = set.get("settle_s") {
            let Some(m) = st.as_object() else {
                out.push(format!("{at}: settle_s is a table of shot = seconds"));
                continue;
            };
            for (shot, v) in m {
                if !seen.contains(&shot.as_str()) {
                    out.push(format!("{at}: settle_s for {shot}, which is not one of the set's shots"));
                    continue;
                }
                match v.as_f64() {
                    Some(x) if x > 0.0 && x <= MAX_SET_SETTLE_S => {}
                    _ => out.push(format!("{at}: settle_s for {shot} must be over 0 and at most {} s, not {}", g(MAX_SET_SETTLE_S), py_repr(v))),
                }
                let settle = segs.iter().find(|s| s_of(s, "shot") == Some(shot.as_str()) && s_of(s, "role") == Some("settle"));
                match settle.map(|s| s_of(s, "kind")) {
                    None => out.push(format!("{at}: settle_s for {shot}, which has no settle segment")),
                    Some(k) if k != Some("hold") => out.push(format!("{at}: settle_s for {shot}, whose settle is not a hold")),
                    _ => {}
                }
            }
        }
    }
    out
}

/// A path's shot-set file, `paths/<path id>.shot-sets.toml` (embedded, or the definitions folder's),
/// checked against the path; None when the path has none.
pub fn load_shot_sets(path: &Loaded, src: &Source) -> Result<Option<Loaded>> {
    let ident = format!("{}.shot-sets", path.id);
    let (raw, file) = match src.find("paths", &ident, ".toml") {
        Ok(x) => x,
        Err(e) if e.0.starts_with("no ") => return Ok(None),
        Err(e) => return Err(e),
    };
    let d = parse_any(&raw, &file)?;
    let p = check_shot_sets(&d, &path.data);
    if !p.is_empty() {
        return err(format!("{file}: {}", p.join("; ")));
    }
    Ok(Some(Loaded { kind: "shot-sets".into(), id: ident, version: s_of(&d, "version").unwrap_or_default().into(), sha256: sha256_hex(&raw), file, data: d }))
}

/// The path with only a set's shots: their segments in the path's order (an unmeasured transition
/// goes with the shot after it, and is dropped with it), the set's settle overrides, `shots` and
/// `fixed_length_s` to match, and `shot_set` saying which set this is and of how many shots. The id,
/// version, file and sha256 stay the path file's own: the file is unchanged. Everything planned from
/// the path (the timeline, the shot list, the warm-up route, the estimates) then follows the set.
pub fn apply_shot_set(path: &Loaded, sets: &Loaded, name: &str) -> Result<Loaded> {
    let Some(set) = sets.data.get("sets").and_then(|s| s.get(name)) else {
        return err(format!("{}: no shot set named {}", sets.file, py_repr(&json!(name))));
    };
    let keep: Vec<&str> = set["shots"].as_array().into_iter().flatten().filter_map(|v| v.as_str()).collect();
    let all = path_shots(&path.data);
    let settle = set.get("settle_s").and_then(|v| v.as_object());
    let mut segs: Vec<Value> = vec![];
    let mut pending: Vec<Value> = vec![];
    for seg in arr(&path.data, "segments") {
        match s_of(seg, "shot").filter(|s| !s.is_empty()) {
            None => pending.push(seg.clone()),
            Some(shot) if keep.contains(&shot) => {
                segs.append(&mut pending);
                let mut s = seg.clone();
                if s_of(seg, "role") == Some("settle") {
                    if let Some(v) = settle.and_then(|m| m.get(shot)).and_then(|v| v.as_f64()) {
                        s["duration_s"] = crate::pyfmt::num(v);
                    }
                }
                segs.push(s);
            }
            Some(_) => pending.clear(),
        }
    }
    let mut d = path.data.clone();
    let full_length = d.get("fixed_length_s").cloned().unwrap_or(Value::Null);
    let timing = d.get("timing").cloned().unwrap_or(json!({}));
    let total = crate::pyfmt::pysum(segs.iter().map(|s| f(s, "duration_s"))) + f(&timing, "settle_s") + f(&timing, "warmup_s");
    d["segments"] = Value::Array(segs);
    if d.get("shots").is_some_and(|v| !v.is_null()) {
        d["shots"] = Value::Array(all.iter().filter(|s| s_of(s, "id").is_some_and(|id| keep.contains(&id))).cloned().collect());
    }
    d["fixed_length_s"] = crate::pyfmt::num((total * 1e6).round() / 1e6);
    // a path setting naming a shot outside the set does not apply to the set's run
    for k in ["evidence_screenshot_shot"] {
        if d.get(k).and_then(|v| v.as_str()).is_some_and(|s| !keep.contains(&s)) {
            if let Some(o) = d.as_object_mut() {
                o.remove(k);
            }
        }
    }
    d["shot_set"] = json!({
        "id": name, "title": set.get("title"), "label": set.get("label"), "hint": set.get("hint"),
        "shots": keep, "of": all.len(), "settle_s": set.get("settle_s").cloned().unwrap_or(json!({})),
        "fixed_length_s": d["fixed_length_s"], "full_fixed_length_s": full_length,
        "file": sets.file, "version": sets.version, "sha256": sets.sha256,
    });
    let p = check_path_semantics(&d);
    if !p.is_empty() {
        return err(format!("{} with shot set {name}: {}", path.file, p.join("; ")));
    }
    Ok(Loaded { data: d, ..path.clone() })
}

/// The path (or a report's `run`) with a shot set applied: its `shot_set` record, else None (a
/// full run: every shot of the path).
pub fn shot_set_of(d: &Value) -> Option<&Value> {
    d.get("shot_set").filter(|v| v.is_object())
}

/// The name of the set a path or report `run` measures: its shot set's id, or "full".
pub fn shot_set_id(d: &Value) -> String {
    shot_set_of(d).and_then(|s| s_of(s, "id")).unwrap_or(FULL_SET).to_string()
}

/// "Short run · 4 of 10 scenes": a shot set's words for the result card and the HTML.
pub fn shot_set_words(set: &Value) -> Option<String> {
    let n = set["shots"].as_array().map(|a| a.len())?;
    let title = s_of(set, "title").filter(|t| !t.trim().is_empty()).unwrap_or("Shot set");
    Some(match set["of"].as_u64() {
        Some(of) => format!("{title} \u{00b7} {n} of {of} scenes"),
        None => format!("{title} \u{00b7} {n} scenes"),
    })
}

/// The path with the named set applied (`None` or "full": the path as it is), for a run asking for it.
pub fn path_for_set(path: Loaded, set: Option<&str>, src: &Source) -> Result<Loaded> {
    match set.filter(|s| !s.is_empty() && *s != FULL_SET) {
        None => Ok(path),
        Some(name) => match load_shot_sets(&path, src)? {
            Some(sets) => apply_shot_set(&path, &sets, name),
            None => err(format!("{} has no shot sets: the {name} run is not available", path.file)),
        },
    }
}

/// One entry of the fixed shot timeline, planned [start, end) seconds from t0.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct TimelineEntry {
    pub id: String,
    pub kind: String,
    pub measured: bool,
    pub start: f64,
    pub end: f64,
    pub pose: String,
    pub keyframes: Option<Value>,
    pub shot: Option<String>,
    pub role: String,
}

/// The path's timeline: settle, warm-up, then its segments (the fixed, at most 300 s shot timeline).
pub fn plan(path: &Value) -> Vec<TimelineEntry> {
    let mut t = 0.0;
    let mut out = vec![];
    let timing = &path["timing"];
    let segs = arr(path, "segments");
    let first = segs.first().map(|s| s_of(s, "pose").map(String::from).unwrap_or_else(|| segment_poses(s).first().cloned().unwrap_or_default())).unwrap_or_default();
    for (sid, dur) in [("settle", f(timing, "settle_s")), ("warmup", f(timing, "warmup_s"))] {
        if dur > 0.0 {
            out.push(TimelineEntry { id: sid.into(), kind: sid.into(), measured: false, start: t, end: t + dur, pose: first.clone(),
                keyframes: None, shot: None, role: "settle".into() });
            t += dur;
        }
    }
    let implicit = path.get("shots").map(|v| v.is_null()).unwrap_or(true);
    for seg in segs {
        let m = measured(seg);
        let role = s_of(seg, "role").filter(|r| !r.is_empty()).map(String::from).unwrap_or_else(|| if m { "measure".into() } else { "settle".into() });
        let shot = s_of(seg, "shot").filter(|s| !s.is_empty()).map(String::from)
            .or_else(|| if implicit && m { s_of(seg, "id").map(String::from) } else { None });
        let dur = f(seg, "duration_s");
        out.push(TimelineEntry {
            id: s_of(seg, "id").unwrap_or_default().into(),
            kind: s_of(seg, "kind").unwrap_or_default().into(),
            measured: m,
            start: t,
            end: t + dur,
            pose: s_of(seg, "pose").map(String::from).unwrap_or_else(|| segment_poses(seg).first().cloned().unwrap_or_default()),
            keyframes: seg.get("keyframes").cloned().filter(|v| !v.is_null()),
            shot,
            role,
        });
        t += dur;
    }
    out
}

/// The bundled save's manifest: (sha256, relative path) per file.
pub fn save_manifest(name: &str) -> Option<Vec<(String, String)>> {
    let text = match name {
        "first" => SAVE_MANIFEST_FIRST,
        "benchmark-save-v1.0" => SAVE_MANIFEST_V1_0,
        _ => return None,
    };
    Some(text.lines().filter_map(|l| {
        let (h, p) = l.split_once(' ')?;
        Some((h.to_string(), p.trim_start_matches('*').to_string()))
    }).collect())
}

#[cfg(test)]
mod evidence_tests {
    use super::*;

    #[test]
    fn the_evidence_shot_is_the_paths_setting_else_its_first_shot() {
        let d = json!({"evidence_screenshot_shot": "b", "shots": [{"id": "a"}, {"id": "b"}], "segments": []});
        assert_eq!(evidence_shot(&d).as_deref(), Some("b"));
        assert!(!check_path_semantics(&d).iter().any(|e| e.contains("evidence_screenshot_shot")));
        // unknown: said by the semantic checks, and the first shot is used
        let bad = json!({"evidence_screenshot_shot": "zz", "shots": [{"id": "a"}, {"id": "b"}], "segments": []});
        assert_eq!(evidence_shot(&bad).as_deref(), Some("a"));
        assert!(check_path_semantics(&bad).iter().any(|e| e.contains("evidence_screenshot_shot")));
        let none = json!({"shots": [{"id": "a"}], "segments": []});
        assert_eq!(evidence_shot(&none).as_deref(), Some("a"));
        // not named: the code default when the path has that shot
        let std_like = json!({"shots": [{"id": "a"}, {"id": DEFAULT_EVIDENCE_SHOT}], "segments": []});
        assert_eq!(evidence_shot(&std_like).as_deref(), Some(DEFAULT_EVIDENCE_SHOT));
    }
}

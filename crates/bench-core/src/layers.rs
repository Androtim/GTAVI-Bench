// SPDX-License-Identifier: GPL-3.0-or-later
//! Layer profiles (adapters/*.toml): family files with `[[variant]]` tables and `{P}`/`{p}` prefix
//! templates, the capability matrix, abstract settings (preset + overrides) and their mapping to a
//! profile's channels (`[[map]]`, `[[constraint]]`), the launch plan, and settings read-back.

use crate::defs::{parse_toml, DefError, Loaded, Result, Source, PROFILE_SCHEMA};
use crate::pyfmt::{py_eq, py_repr, py_str, round_int, truthy};
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

pub const CAPABILITY_KEYS: [&str; 13] = ["key_file_input", "live_settings", "camera_pin", "clock_pin", "weather_pin", "time_of_day",
    "teleport", "camera_path_player", "frame_log", "frame_log_summary", "graceful_close", "effective_settings_readback",
    "shader_compile_log"];
/// `supported`: the launch and settings interface was validated in game on its family's reference
/// profile and the frame times are per frame (the port's log, or Bench's present capture); this
/// exact layer was not itself run by Bench (`reference` is).
pub const STATUSES: [&str; 8] = ["reference", "supported", "unverified", "partial", "stub", "unsupported", "generic", "fallback"];
const APPENDED: [&str; 3] = ["map", "constraint", "evidence"];

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Profile {
    pub id: String,
    pub version: String,
    pub status: String,
    pub title: String,
    /// the merged, prefix-substituted profile table
    pub data: Value,
    /// the family file it came from (file name)
    pub file: String,
}

impl Profile {
    pub fn capabilities(&self) -> &Value {
        self.data.get("capabilities").unwrap_or(empty_obj())
    }
    pub fn cap(&self, k: &str) -> Option<&Value> {
        self.capabilities().get(k)
    }
    pub fn has(&self, cap: &str) -> bool {
        self.cap(cap).map(truthy).unwrap_or(false)
    }
    pub fn supports_setting(&self, key: &str) -> bool {
        self.cap("settings").and_then(|v| v.as_array()).map(|a| a.iter().any(|x| x.as_str() == Some(key))).unwrap_or(false)
    }
    pub fn launchable(&self) -> bool {
        self.data.get("launch").and_then(|l| l.get("supported")).map(truthy).unwrap_or(false)
    }
    pub fn detect(&self) -> &Value {
        self.data.get("detect").unwrap_or(empty_obj())
    }
    pub fn capability_matrix(&self) -> Value {
        let mut m = Map::new();
        m.insert("settings".into(), self.cap("settings").cloned().unwrap_or(json!([])));
        for k in CAPABILITY_KEYS {
            let v = self.cap(k).filter(|v| truthy(v)).cloned().unwrap_or(Value::Null);
            m.insert(k.into(), v);
        }
        m.insert("launch".into(), json!(self.launchable()));
        Value::Object(m)
    }
}

pub(crate) fn empty_obj() -> &'static Value {
    static V: std::sync::OnceLock<Value> = std::sync::OnceLock::new();
    V.get_or_init(|| Value::Object(Default::default()))
}

fn merge(base: &Value, over: &Value) -> Value {
    let mut out = base.as_object().cloned().unwrap_or_default();
    for (k, v) in over.as_object().into_iter().flatten() {
        match (v, out.get(k)) {
            (Value::Object(_), Some(b @ Value::Object(_))) => {
                let m = merge(b, v);
                out.insert(k.clone(), m);
            }
            (Value::Array(a), prev) if APPENDED.contains(&k.as_str()) => {
                let mut l = prev.and_then(|p| p.as_array()).cloned().unwrap_or_default();
                l.extend(a.iter().cloned());
                out.insert(k.clone(), Value::Array(l));
            }
            _ => {
                out.insert(k.clone(), v.clone());
            }
        }
    }
    Value::Object(out)
}

pub fn subst(v: &Value, prefix: &str) -> Value {
    let s = |x: &str| x.replace("{P}", &prefix.to_uppercase()).replace("{p}", &prefix.to_lowercase());
    match v {
        Value::String(x) => Value::String(s(x)),
        Value::Array(a) => Value::Array(a.iter().map(|x| subst(x, prefix)).collect()),
        Value::Object(o) => Value::Object(o.iter().map(|(k, x)| (s(k), subst(x, prefix))).collect()),
        o => o.clone(),
    }
}

fn str_of<'a>(d: &'a Value, k: &str) -> Option<&'a str> {
    d.get(k).and_then(|v| v.as_str())
}

fn expand_variants(d: &Value) -> Vec<Value> {
    let base: Map<String, Value> = d.as_object().unwrap().iter().filter(|(k, _)| *k != "variant").map(|(k, v)| (k.clone(), v.clone())).collect();
    let base = Value::Object(base);
    let fam_prefix = str_of(d, "prefix").unwrap_or("");
    match d.get("variant").and_then(|v| v.as_array()).filter(|a| !a.is_empty()) {
        None => vec![subst(&base, fam_prefix)],
        Some(vs) => vs.iter().map(|v| subst(&merge(&base, v), str_of(v, "prefix").unwrap_or(fam_prefix))).collect(),
    }
}

/// All profiles by id and alias (an alias maps to the same profile). Ordered by file, then variant.
pub fn load_profiles(src: &Source) -> Result<IndexMap<String, Profile>> {
    let mut out = IndexMap::new();
    for (file, text) in src.adapter_files() {
        let raw = parse_toml(&text).map_err(|e| DefError(format!("{file}: {e}")))?;
        if str_of(&raw, "status") == Some("template") {
            continue;
        }
        if str_of(&raw, "schema") != Some(PROFILE_SCHEMA) {
            return Err(DefError(format!("{file}: schema must be {PROFILE_SCHEMA}")));
        }
        for d in expand_variants(&raw) {
            let status = str_of(&d, "status").unwrap_or("");
            if !STATUSES.contains(&status) {
                return Err(DefError(format!("{file}: {}: status must be one of {}", py_str(d.get("id").unwrap_or(&Value::Null)), STATUSES.join(", "))));
            }
            let id = str_of(&d, "id").unwrap_or_default().to_string();
            let p = Profile {
                id: id.clone(),
                version: str_of(&d, "version").unwrap_or_default().into(),
                status: status.into(),
                title: str_of(&d, "title").map(String::from).unwrap_or_else(|| id.clone()),
                data: d.clone(),
                file: file.clone(),
            };
            let mut names = vec![id];
            names.extend(d.get("aliases").and_then(|a| a.as_array()).into_iter().flatten().filter_map(|x| x.as_str().map(String::from)));
            for n in names {
                if out.contains_key(&n) {
                    return Err(DefError(format!("{file}: profile id '{n}' defined twice")));
                }
                out.insert(n, p.clone());
            }
        }
    }
    Ok(out)
}

/// Distinct profiles (aliases removed), in load order.
pub fn distinct_profiles(src: &Source) -> Result<Vec<Profile>> {
    let mut seen = IndexMap::new();
    for p in load_profiles(src)?.into_values() {
        seen.entry(p.id.clone()).or_insert(p);
    }
    Ok(seen.into_values().collect())
}

pub fn get_profile(name: &str, src: &Source) -> Result<Profile> {
    let all = load_profiles(src)?;
    all.get(name).cloned().ok_or_else(|| {
        let mut k: Vec<&String> = all.keys().collect();
        k.sort();
        DefError(format!("no port profile '{name}' (known: {})", k.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", ")))
    })
}

/// A profile for an unknown VIctory-derived fork from its switch prefix (renamed-fork family, unverified).
pub fn infer_fork(prefix: &str, exe_name: &str, src: &Source) -> Option<Profile> {
    let (file, text) = src.adapter_files().into_iter().find(|(n, _)| n == "victory-renamed.toml")?;
    let raw = parse_toml(&text).ok()?;
    let base: Map<String, Value> = raw.as_object()?.iter().filter(|(k, _)| *k != "variant").map(|(k, v)| (k.clone(), v.clone())).collect();
    let mut d = subst(&Value::Object(base), prefix);
    let o = d.as_object_mut()?;
    let id = format!("inferred-{}", prefix.to_lowercase());
    let title = format!("Unknown VIctory-derived fork ({prefix}_* switches), inferred from its executable's strings");
    o.insert("id".into(), json!(id));
    o.insert("status".into(), json!("unverified"));
    o.insert("prefix".into(), json!(prefix.to_uppercase()));
    o.insert("title".into(), json!(title));
    let det = o.entry("detect").or_insert(json!({}));
    det.as_object_mut()?.insert("exe_names".into(), json!([exe_name]));
    let version = str_of(&d, "version").unwrap_or("0.0.0").to_string();
    Some(Profile { id, version, status: "unverified".into(), title, data: d, file })
}

// ---------------------------------------------------------------- abstract settings

/// (key, allowed values or None for "integer >= 0", help)
pub const SETTINGS: [(&str, Option<&[&str]>, &str); 9] = [
    ("console_profile", Some(&["series-x", "series-s"]), "console profile the title runs as"),
    ("output_resolution", Some(&["1920x1080", "2560x1440", "3840x2160"]), "presented picture, WIDTHxHEIGHT"),
    ("upscaler", Some(&["dlss", "title", "none", "fsr", "xess"]), "dlss, the title's own path, none, or fsr / xess (a port must offer them)"),
    ("upscaler_mode", Some(&["dlaa", "quality", "balanced", "performance", "ultraperformance", "native", "ultraquality"]), "upscaler quality mode (ultraquality: XeSS)"),
    ("framegen", Some(&["off", "2x", "3x", "4x", "5x", "6x"]), "presented frames per rendered frame"),
    ("framegen_type", Some(&["auto", "dlss", "fsr", "fsr4"]), "framegen implementation"),
    ("ray_tracing", Some(&["off", "software", "hardware"]), "the title's ray tracing: off, software BVH builder, or hardware"),
    ("frame_cap_fps", None, "frame-rate cap, 0 = uncapped"),
    ("window_mode", Some(&["windowed", "borderless"]), "window mode"),
];

pub fn setting_keys() -> impl Iterator<Item = &'static str> {
    SETTINGS.iter().map(|s| s.0)
}

/// One override as recorded: the preset's value and the value in force.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Override {
    pub key: String,
    pub preset_value: Value,
    pub value: Value,
}

/// A preset plus overrides: the effective abstract settings (output_resolution as WxH).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Resolved {
    pub preset_id: String,
    pub preset_version: String,
    pub preset_sha256: String,
    pub settings: IndexMap<String, Value>,
    pub overrides: Vec<Override>,
}

impl Resolved {
    /// "custom": at least one setting differs from the preset.
    pub fn custom(&self) -> bool {
        !self.overrides.is_empty()
    }
}

pub fn from_preset(preset: &Value) -> IndexMap<String, Value> {
    from_preset_for(preset, None)
}

/// The preset's settings; with `vendor` ("nvidia", "amd" or "intel") the preset's
/// `[vendor.<vendor>]` table replaces `upscaler` and `upscaler_mode` (a preset without one is unchanged).
pub fn from_preset_for(preset: &Value, vendor: Option<&str>) -> IndexMap<String, Value> {
    let mut s = preset.get("settings").and_then(|v| v.as_object()).cloned().unwrap_or_default();
    if let Some(t) = vendor.and_then(|v| preset.get("vendor")?.get(v)?.as_object()) {
        for (k, v) in t {
            s.insert(k.clone(), v.clone());
        }
    }
    let mut m: IndexMap<String, Value> = s.into_iter().collect();
    let w = m.shift_remove("output_width").unwrap_or(Value::Null);
    let h = m.shift_remove("output_height").unwrap_or(Value::Null);
    m.insert("output_resolution".into(), json!(format!("{}x{}", py_str(&w), py_str(&h))));
    setting_keys().filter_map(|k| m.get(k).map(|v| (k.to_string(), v.clone()))).collect()
}

pub fn parse_value(key: &str, raw: &Value) -> std::result::Result<Value, String> {
    let Some((_, allowed, _)) = SETTINGS.iter().find(|s| s.0 == key) else {
        return Err(format!("unknown setting '{key}' (known: {})", setting_keys().collect::<Vec<_>>().join(", ")));
    };
    match allowed {
        None => {
            let v: Option<i64> = match raw {
                Value::Number(n) => n.as_i64(),
                Value::String(s) => s.trim().parse().ok(),
                Value::Bool(b) => Some(*b as i64),
                _ => None,
            };
            match v {
                None => Err(format!("{key} must be an integer >= 0, got {}", py_repr(raw))),
                Some(v) if v < 0 => Err(format!("{key} must be >= 0")),
                Some(v) => Ok(json!(v)),
            }
        }
        Some(a) => {
            let v = py_str(raw).trim().to_lowercase();
            if a.contains(&v.as_str()) {
                Ok(json!(v))
            } else if key == "window_mode" && crate::defs::exclusive_fullscreen_asked(&v) {
                // owner, 2026-12-04: say why, before the run
                Err(format!("{key}={} not one of {}: {}", py_repr(raw), a.join(", "), crate::defs::EXCLUSIVE_FULLSCREEN_WARNING))
            } else {
                Err(format!("{key}={} not one of {}", py_repr(raw), a.join(", ")))
            }
        }
    }
}

/// `["key=value", ...]` → parsed overrides (in order).
pub fn parse_overrides(items: &[String]) -> std::result::Result<IndexMap<String, Value>, String> {
    let mut out = IndexMap::new();
    for i in items {
        let (k, v) = match i.split_once('=') {
            Some((k, v)) => (k.trim(), Some(v)),
            None => (i.trim(), None),
        };
        let Some(v) = v else { return Err(format!("override '{k}' needs key=value")) };
        out.insert(k.to_string(), parse_value(k, &json!(v))?);
    }
    Ok(out)
}

/// `{key: value}` overrides (values as JSON) → parsed overrides.
pub fn parse_override_map(items: &IndexMap<String, Value>) -> std::result::Result<IndexMap<String, Value>, String> {
    let mut out = IndexMap::new();
    for (k, v) in items {
        let k = k.trim();
        out.insert(k.to_string(), parse_value(k, v)?);
    }
    Ok(out)
}

/// Preset + overrides. Overrides equal to the preset's value are dropped from the record.
pub fn resolve(preset: &Loaded, overrides: &IndexMap<String, Value>) -> Resolved {
    resolve_for(preset, overrides, None)
}

/// [`resolve`] for a machine whose primary GPU is from `vendor` (see [`from_preset_for`]).
pub fn resolve_for(preset: &Loaded, overrides: &IndexMap<String, Value>, vendor: Option<&str>) -> Resolved {
    let base = from_preset_for(&preset.data, vendor);
    let mut eff = base.clone();
    let mut rec = vec![];
    for (k, v) in overrides {
        let pv = base.get(k).cloned().unwrap_or(Value::Null);
        if !py_eq(&pv, v) {
            rec.push(Override { key: k.clone(), preset_value: pv, value: v.clone() });
        }
        eff.insert(k.clone(), v.clone());
    }
    Resolved { preset_id: preset.id.clone(), preset_version: preset.version.clone(), preset_sha256: preset.sha256.clone(), settings: eff, overrides: rec }
}

/// Overrides from a JSON value as the run records them (list of "k=v" strings or a {k: v} map).
pub fn overrides_from_value(v: &Value) -> std::result::Result<IndexMap<String, Value>, String> {
    match v {
        Value::Null => Ok(IndexMap::new()),
        Value::Array(a) => parse_overrides(&a.iter().map(py_str).collect::<Vec<_>>()),
        Value::Object(o) => parse_override_map(&o.iter().map(|(k, v)| (k.clone(), v.clone())).collect()),
        _ => Ok(IndexMap::new()),
    }
}

// ---------------------------------------------------------------- mapping

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Mapping {
    /// channel ("menu" | "set" | "env" | "cli") -> key -> value
    pub channels: IndexMap<String, IndexMap<String, Value>>,
    /// setting -> "channel:KEY=value" (several joined by "; "), or "none"
    pub applied: IndexMap<String, String>,
    /// "setting=value: why" (blocks the run)
    pub unsupported: Vec<String>,
    /// settings the port cannot set (left at its own default, flagged)
    pub uncontrolled: Vec<String>,
}

impl Default for Mapping {
    fn default() -> Self {
        let mut channels = IndexMap::new();
        for c in ["menu", "set", "env", "cli"] {
            channels.insert(c.to_string(), IndexMap::new());
        }
        Mapping { channels, applied: IndexMap::new(), unsupported: vec![], uncontrolled: vec![] }
    }
}

fn matches(when: Option<&Value>, s: &IndexMap<String, Value>) -> bool {
    for (k, v) in when.and_then(|w| w.as_object()).into_iter().flatten() {
        let have = s.get(k).unwrap_or(&Value::Null);
        match v {
            Value::Array(a) => {
                if !a.iter().any(|x| py_eq(x, have)) {
                    return false;
                }
            }
            _ => {
                if !py_eq(have, v) {
                    return false;
                }
            }
        }
    }
    true
}

/// Whether every entry of a rule's `when` table matches `settings` (a list means any of; an
/// absent table matches).
pub fn settings_match(when: Option<&Value>, settings: &IndexMap<String, Value>) -> bool {
    matches(when, settings)
}

/// The profile's `[[constraint]]` entries these settings break: (the settings each one names,
/// its message). The same test [`map_settings`] makes, with the keys it depends on.
pub fn constraint_violations(profile: &Profile, settings: &IndexMap<String, Value>) -> Vec<(Vec<String>, String)> {
    let keys = |vs: &[Option<&Value>]| -> Vec<String> {
        let mut k: Vec<String> = vec![];
        for v in vs.iter().flatten() {
            for name in v.as_object().into_iter().flat_map(|o| o.keys()) {
                if !k.contains(name) {
                    k.push(name.clone());
                }
            }
        }
        k
    };
    let mut out = vec![];
    for c in profile.data.get("constraint").and_then(|v| v.as_array()).into_iter().flatten() {
        if let Some(f) = c.get("forbid") {
            if matches(Some(f), settings) {
                out.push((keys(&[Some(f)]), str_of(c, "message").map(String::from).unwrap_or_else(|| format!("not offered: {}", f))));
            }
        } else if matches(c.get("when"), settings) && !matches(c.get("require"), settings) {
            out.push((keys(&[c.get("when"), c.get("require")]), str_of(c, "message").map(String::from).unwrap_or_else(|| format!("constraint {}", c))));
        }
    }
    out
}

/// The settings without what this port cannot apply (owner, 2026-12-04, "Yes, warnings": a run
/// skips such settings and goes ahead with the rest, warned): every `unsupported` entry of
/// [`map_settings`] resolved by leaving a setting to the port. A value no rule offers drops that
/// setting. A broken constraint is resolved one at a time until the rest are accepted, by the
/// change that leaves the fewest unsupported entries (the earlier on a tie): its `require` settings
/// set to what the port requires (the port's own value: Series S at 2560x1440 runs at its
/// 1920x1080), else one of its `forbid`/`when` settings dropped. So a skip never takes others with
/// it (dropping `console_profile` would leave the resolution and upscaler with no rule to map
/// them). Returns the settings kept (with any value the port imposes) and the entries skipped
/// (their messages, as `unsupported` words them); entries nothing can resolve stay unsupported.
pub fn drop_unsupported(profile: &Profile, settings: &IndexMap<String, Value>) -> (IndexMap<String, Value>, Vec<String>) {
    let mut kept = settings.clone();
    let mut skipped: Vec<String> = vec![];
    for _ in 0..=settings.len() {
        let m = map_settings(profile, &kept);
        let Some(msg) = m.unsupported.first().cloned() else { break };
        let by_value = kept.keys().find(|k| msg.starts_with(&format!("{k}="))).map(|k| {
            let mut t = kept.clone();
            t.shift_remove(k);
            t
        });
        let by_rule = || profile.data.get("constraint").and_then(|v| v.as_array()).into_iter().flatten().find_map(|c| {
            let word = str_of(c, "message").map(String::from).unwrap_or_default();
            if !word.is_empty() && word != msg {
                return None;
            }
            let mut trials: Vec<IndexMap<String, Value>> = vec![];
            let drops = |t: &Value, trials: &mut Vec<IndexMap<String, Value>>| {
                for k in t.as_object().into_iter().flat_map(|o| o.keys().rev()).filter(|k| kept.contains_key(*k)) {
                    let mut t = kept.clone();
                    t.shift_remove(k);
                    trials.push(t);
                }
            };
            match c.get("forbid") {
                Some(f) if matches(Some(f), &kept) => drops(f, &mut trials),
                Some(_) => return None,
                None if matches(c.get("when"), &kept) && !matches(c.get("require"), &kept) => {
                    // the port's own value: what the constraint requires (a list: its first)
                    if let Some(req) = c.get("require").and_then(|r| r.as_object()) {
                        let mut t = kept.clone();
                        for (k, v) in req {
                            if !matches(Some(&serde_json::json!({ k.clone(): v.clone() })), &t) {
                                t.insert(k.clone(), v.as_array().and_then(|a| a.first()).unwrap_or(v).clone());
                            }
                        }
                        trials.push(t);
                    }
                    if let Some(w) = c.get("when") {
                        drops(w, &mut trials);
                    }
                }
                None => return None,
            }
            trials.into_iter().map(|t| (map_settings(profile, &t).unsupported.len(), t))
                .enumerate().min_by_key(|(i, (n, _))| (*n, *i)).map(|(_, (_, t))| t)
        });
        let Some(next) = by_value.or_else(by_rule) else { break };
        if next == kept {
            break;
        }
        kept = next;
        skipped.push(msg);
    }
    (kept, skipped)
}

pub fn map_settings(profile: &Profile, settings: &IndexMap<String, Value>) -> Mapping {
    let mut m = Mapping::default();
    for key in settings.keys() {
        if !profile.supports_setting(key) {
            m.uncontrolled.push(key.clone());
        }
    }
    for c in profile.data.get("constraint").and_then(|v| v.as_array()).into_iter().flatten() {
        if let Some(f) = c.get("forbid") {
            if matches(Some(f), settings) {
                m.unsupported.push(str_of(c, "message").map(String::from).unwrap_or_else(|| format!("not offered: {}", f)));
            }
        } else if matches(c.get("when"), settings) && !matches(c.get("require"), settings) {
            m.unsupported.push(str_of(c, "message").map(String::from).unwrap_or_else(|| format!("constraint {}", c)));
        }
    }
    let mut covered = std::collections::HashSet::new();
    for rule in profile.data.get("map").and_then(|v| v.as_array()).into_iter().flatten() {
        if !matches(rule.get("when"), settings) {
            continue;
        }
        let setting = str_of(rule, "setting").unwrap_or_default();
        if !profile.supports_setting(setting) {
            continue;
        }
        let src = str_of(rule, "from").unwrap_or(setting);
        // a setting left out of the settings is left to the port's own default (closest PortWatch,
        // portwatch::plan): nothing to set for it
        if !settings.contains_key(src) && rule.get("value").is_none() {
            continue;
        }
        let raw = settings.get(src).cloned().unwrap_or(Value::Null);
        let out = if let Some(v) = rule.get("value") {
            v.clone()
        } else {
            let key = py_str(&raw);
            match rule.get("values").and_then(|v| v.get(&key)) {
                Some(v) => v.clone(),
                None => {
                    m.unsupported.push(format!("{src}={}: not offered by the {} layer", py_str(&raw), profile.id));
                    continue;
                }
            }
        };
        covered.insert(setting.to_string());
        let ch = str_of(rule, "channel").unwrap_or("none");
        // "uncontrolled": this value is left to the port (no switch the tool can set), flagged
        // SETTINGS_UNCONTROLLED like a setting the profile does not list at all
        if ch == "uncontrolled" {
            if !m.uncontrolled.iter().any(|u| u == setting) {
                m.uncontrolled.push(setting.to_string());
            }
            continue;
        }
        if ch == "none" {
            m.applied.entry(setting.to_string()).or_insert_with(|| "none".into());
            continue;
        }
        let key = str_of(rule, "key").unwrap_or_default();
        m.channels.entry(ch.to_string()).or_default().insert(key.to_string(), out.clone());
        let entry = format!("{ch}:{key}={}", py_str(&out));
        let new = match m.applied.get(setting) {
            None => entry,
            Some(prev) => format!("{prev}; {entry}"),
        };
        m.applied.insert(setting.to_string(), new);
    }
    for (key, v) in settings {
        if profile.supports_setting(key) && !covered.contains(key) && !m.unsupported.iter().any(|u| u.starts_with(&format!("{key}="))) {
            m.unsupported.push(format!("{key}={}: no mapping rule matched", py_str(v)));
        }
    }
    m
}

/// `{name}` placeholders replaced from `values`; unknown names are kept.
pub fn expand(template: &str, values: &IndexMap<String, String>) -> String {
    let re = regex::Regex::new(r"\{(\w+)\}").unwrap();
    re.replace_all(template, |c: &regex::Captures| values.get(&c[1]).cloned().unwrap_or_else(|| c[0].to_string())).into_owned()
}

/// The launch the harness would make (nothing is started here).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct LaunchPlan {
    pub supported: bool,
    pub argv: Vec<String>,
    pub env: IndexMap<String, String>,
    /// {"path", "format", "entries"} or {}
    pub settings_file: Value,
    pub files: IndexMap<String, String>,
    pub mapping: Mapping,
}

/// Paths as strings (the caller formats them for its platform).
pub struct LaunchPaths<'a> {
    pub layer_exe: &'a str,
    pub game_exe: &'a str,
    pub run_dir: &'a str,
    pub cache_dir: &'a str,
    pub save_dir: Option<&'a str>,
    /// default: "<run_dir>/home"
    pub home_dir: Option<&'a str>,
}

/// `{layer}`: the port executable's folder. On Windows with backslashes only: a folder picked
/// above the exe gives `C:\...\larp/bin`, and larp joins `{layer}\fsr` into a LoadLibraryExW path
/// with LOAD_WITH_ALTERED_SEARCH_PATH, which wants backslashes.
pub fn layer_dir(layer_exe: &str) -> String {
    let d = std::path::Path::new(layer_exe).parent().map(|d| d.to_string_lossy().into_owned()).unwrap_or_default();
    if cfg!(windows) { d.replace('/', "\\") } else { d }
}

/// 1.0.19 `argv_tail` taken back off a plan's argv (what [`launch_plan`] put last), so that
/// arguments added after the plan (`--port-env` through a set flag, the pre-warm's `--set` pairs)
/// go before it; put it back with `argv.extend(tail)`. Empty when the argv does not end with it
/// (an argv override gets no tail).
pub fn take_argv_tail(profile: &Profile, argv: &mut Vec<String>) -> Vec<String> {
    let tail: Vec<String> = profile.data.pointer("/launch/argv_tail").and_then(|a| a.as_array()).into_iter().flatten().map(py_str).collect();
    let n = tail.len();
    if n == 0 || argv.len() <= n {
        return vec![];
    }
    // a templated entry (`{...}`) was expanded: only plain ones are compared
    let ends = argv[argv.len() - n..].iter().zip(&tail).all(|(a, t)| a == t || t.contains('{'));
    if ends { argv.split_off(argv.len() - n) } else { vec![] }
}

pub fn launch_plan(profile: &Profile, settings: &IndexMap<String, Value>, p: &LaunchPaths, argv_override: Option<&[String]>) -> LaunchPlan {
    let empty = json!({});
    let launch = profile.data.get("launch").unwrap_or(&empty);
    let mut vals = IndexMap::new();
    vals.insert("layer_exe".to_string(), p.layer_exe.to_string());
    // `{layer}`: the port executable's folder (larp's LARP_FSR_PATH names the FSR folder its release ships beside it)
    vals.insert("layer".into(), layer_dir(p.layer_exe));
    vals.insert("game_exe".into(), p.game_exe.to_string());
    vals.insert("run".into(), p.run_dir.to_string());
    vals.insert("cache".into(), p.cache_dir.to_string());
    vals.insert("save".into(), p.save_dir.unwrap_or("").to_string());
    vals.insert("home".into(), p.home_dir.map(String::from).unwrap_or_else(|| format!("{}{}home", p.run_dir, std::path::MAIN_SEPARATOR)));
    let mapping = map_settings(profile, settings);
    if !launch.get("supported").map(truthy).unwrap_or(false) {
        return LaunchPlan { supported: false, argv: vec![], env: IndexMap::new(), settings_file: json!({}), files: IndexMap::new(), mapping };
    }
    let strs = |v: Option<&Value>| -> Vec<String> { v.and_then(|a| a.as_array()).into_iter().flatten().map(py_str).collect() };
    let base_argv = match argv_override {
        Some(a) => a.to_vec(),
        None => strs(launch.get("argv")),
    };
    let mut argv: Vec<String> = base_argv.iter().map(|a| expand(a, &vals)).collect();
    let flag = str_of(launch, "set_flag");
    let mut sets: IndexMap<String, String> = launch.get("set").and_then(|s| s.as_object()).into_iter().flatten()
        .map(|(k, v)| (k.clone(), expand(&py_str(v), &vals))).filter(|(_, v)| !v.is_empty()).collect(); // "" in a variant: the switch is not in that build
    for (k, v) in &mapping.channels["set"] {
        sets.insert(k.clone(), py_str(v));
    }
    for (k, v) in &sets {
        if let Some(f) = flag {
            argv.push(f.to_string());
        }
        argv.push(format!("{k}={v}"));
    }
    for (k, v) in &mapping.channels["cli"] {
        argv.push(k.clone());
        let v = py_str(v);
        if !v.is_empty() {
            argv.push(v);
        }
    }
    // 1.0.19 `argv_tail`: arguments after the mapped switches (larp: `-- -skipToIIS`, the title's
    // own), always last ([`take_argv_tail`]); not with an argv override (the generic profile's list)
    if argv_override.is_none() {
        argv.extend(strs(launch.get("argv_tail")).iter().map(|a| expand(a, &vals)));
    }
    let mut env: IndexMap<String, String> = launch.get("env").and_then(|s| s.as_object()).into_iter().flatten()
        .map(|(k, v)| (k.clone(), expand(&py_str(v), &vals))).filter(|(_, v)| !v.is_empty()).collect();
    for (k, v) in &mapping.channels["env"] {
        env.insert(k.clone(), py_str(v));
    }
    let settings_file = match str_of(launch, "settings_file").filter(|s| !s.is_empty()) {
        Some(sf) => json!({"path": expand(sf, &vals), "format": str_of(launch, "settings_file_format").unwrap_or("name=value"),
                           "entries": Value::Object(mapping.channels["menu"].iter().map(|(k, v)| (k.clone(), v.clone())).collect())}),
        None => json!({}),
    };
    // files the harness creates or reads, whether the port takes them through `--set` or its environment
    let is_file = |k: &str| k.ends_with("_FILE") || k.ends_with("_CSV") || k.ends_with("_TIMES");
    let mut files: IndexMap<String, String> = sets.iter().filter(|(k, _)| is_file(k)).map(|(k, v)| (k.to_lowercase(), v.clone())).collect();
    for (k, v) in env.iter().filter(|(k, _)| is_file(k)) {
        files.entry(k.to_lowercase()).or_insert_with(|| v.clone());
    }
    LaunchPlan { supported: true, argv, env, settings_file, files, mapping }
}

/// How the process is started beyond argv and the variables (`[launch]` keys, placeholders expanded).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct LaunchExtras {
    /// `cwd`: the folder the port starts in (None: the port's own folder). `{run}` keeps a port
    /// that reads a config file from its current folder (victory.toml, leonida.toml) away from the
    /// user's.
    pub cwd: Option<String>,
    /// `scrub_env`: inherited variables with these prefixes (case-insensitive) are not passed on
    /// (the user's own VICTORY_* / DARNER_* settings must not reach a test run).
    pub scrub_env: Vec<String>,
    /// `make_dirs`: folders created before the start (a redirected LOCALAPPDATA).
    pub make_dirs: Vec<String>,
    /// `[[launch.write_file]]` path + text, written before the start (e.g. a port's own automation script).
    pub write_files: Vec<(String, String)>,
    /// `play_log = "stdout"`: the port logs to stderr only, so the run folder's stdout.txt (stdout
    /// and stderr together) is the play log.
    pub play_log_is_stdout: bool,
}

/// [`LaunchExtras`] of a profile, with the same placeholders as [`launch_plan`] (`{layer}`: the
/// layer executable's folder).
pub fn launch_extras(profile: &Profile, p: &LaunchPaths) -> LaunchExtras {
    let empty = json!({});
    let launch = profile.data.get("launch").unwrap_or(&empty);
    let mut vals = IndexMap::new();
    vals.insert("layer_exe".to_string(), p.layer_exe.to_string());
    vals.insert("layer".into(), layer_dir(p.layer_exe));
    vals.insert("game_exe".into(), p.game_exe.to_string());
    vals.insert("run".into(), p.run_dir.to_string());
    vals.insert("cache".into(), p.cache_dir.to_string());
    vals.insert("save".into(), p.save_dir.unwrap_or("").to_string());
    vals.insert("home".into(), p.home_dir.map(String::from).unwrap_or_else(|| format!("{}{}home", p.run_dir, std::path::MAIN_SEPARATOR)));
    let list = |k: &str| -> Vec<String> { launch.get(k).and_then(|a| a.as_array()).into_iter().flatten().map(|v| expand(&py_str(v), &vals)).collect() };
    LaunchExtras {
        cwd: str_of(launch, "cwd").filter(|s| !s.is_empty()).map(|s| expand(s, &vals)),
        scrub_env: launch.get("scrub_env").and_then(|a| a.as_array()).into_iter().flatten().map(|v| expand(&py_str(v), &vals).to_uppercase()).collect(),
        make_dirs: list("make_dirs"),
        write_files: launch.get("write_file").and_then(|a| a.as_array()).into_iter().flatten()
            .filter_map(|f| Some((expand(str_of(f, "path")?, &vals), expand(str_of(f, "text").unwrap_or(""), &vals)))).collect(),
        play_log_is_stdout: str_of(launch, "play_log") == Some("stdout"),
    }
}

/// The child's environment when `scrub` is non-empty: the parent's minus the scrubbed prefixes,
/// then `set` on top. None: inherit as usual (only `set` is added).
pub fn scrubbed_env(parent: impl IntoIterator<Item = (String, String)>, scrub: &[String], set: &IndexMap<String, String>)
    -> Option<Vec<(String, String)>> {
    if scrub.is_empty() {
        return None;
    }
    let mut out: Vec<(String, String)> = parent.into_iter()
        .filter(|(k, _)| { let u = k.to_uppercase(); !scrub.iter().any(|p| u.starts_with(p.as_str())) && !set.keys().any(|s| s.eq_ignore_ascii_case(k)) })
        .collect();
    out.extend(set.iter().map(|(k, v)| (k.clone(), v.clone())));
    Some(out)
}

/// A runtime the port loads from its home (`[launch.runtime]`: NVIDIA's DLSS files for VIctory),
/// looked for where the user keeps it, because the harness gives the port its own empty home.
#[derive(Debug, Clone, PartialEq)]
pub struct RuntimeLookup {
    /// The switch that names the folder (e.g. `VICTORY_STREAMLINE_DIR`).
    pub env: String,
    /// The folder found, if any.
    pub dir: Option<String>,
    /// Which search entry matched (the template, e.g. `{layer}/nvidia-sdk/...`).
    pub how: Option<String>,
    /// Why it is unavailable (none found).
    pub reason: Option<String>,
    /// The settings ask for it (`wanted_when`): a missing runtime is then a warning.
    pub wanted: bool,
    pub flag: String,
}

/// Whether these settings ask for the profile's `[launch.runtime]` (its `wanted_when`: DLSS
/// Quality asks for NVIDIA's DLSS files). False without such a runtime.
pub fn runtime_wanted(p: &Profile, settings: &IndexMap<String, Value>) -> bool {
    let Some(rt) = p.data.get("launch").and_then(|l| l.get("runtime")).filter(|r| r.is_object()) else { return false };
    let matches = |when: &Value| when.as_object().map(|o| o.iter().all(|(k, want)| {
        let have = settings.get(k).map(py_str).unwrap_or_default();
        match want {
            Value::Array(a) => a.iter().any(|w| py_str(w) == have),
            w => py_str(w) == have,
        }
    })).unwrap_or(false);
    rt.get("wanted_when").and_then(|w| w.as_array()).map(|a| a.iter().any(matches)).unwrap_or(false)
}

/// `[launch.runtime]` against the settings, the port exe and the environment. `getenv` reads the
/// harness's environment; `is_file` checks a path (tests use fakes). None: the profile has no such runtime.
pub fn find_runtime(p: &Profile, settings: &IndexMap<String, Value>, layer_exe: &str, getenv: &dyn Fn(&str) -> Option<String>,
                    is_file: &dyn Fn(&std::path::Path) -> bool) -> Option<RuntimeLookup> {
    let rt = p.data.get("launch").and_then(|l| l.get("runtime")).filter(|r| r.is_object())?;
    let env = str_of(rt, "env").unwrap_or("").to_string();
    let file = str_of(rt, "file").unwrap_or("").to_string();
    let flag = str_of(rt, "flag").unwrap_or("RUNTIME_UNAVAILABLE").to_string();
    let wanted = runtime_wanted(p, settings);
    let layer_dir = std::path::Path::new(layer_exe).parent().map(|d| d.to_string_lossy().into_owned()).unwrap_or_default();
    let mut vals = IndexMap::new();
    vals.insert("layer".to_string(), layer_dir);
    vals.insert("localappdata".to_string(), getenv("LOCALAPPDATA").unwrap_or_default());
    let mut searched = vec![];
    for t in rt.get("search").and_then(|s| s.as_array()).into_iter().flatten().map(py_str) {
        let dir = if t == "{parent_env}" { getenv(&env).unwrap_or_default() } else { expand(&t, &vals) };
        if dir.is_empty() || (t.contains("{localappdata}") && vals["localappdata"].is_empty()) {
            continue;
        }
        let dir = dir.replace('/', "\\");
        if !file.is_empty() && is_file(&std::path::Path::new(&dir).join(&file)) {
            return Some(RuntimeLookup { env, dir: Some(dir), how: Some(t), reason: None, wanted, flag });
        }
        searched.push(t);
    }
    let reason = format!("no {file} found ({env} unset; looked in {})", if searched.is_empty() { "nothing".into() } else { searched.join(", ") });
    Some(RuntimeLookup { env, dir: None, how: None, reason: Some(reason), wanted, flag })
}

/// The switch through which the port reads its save folder, if known.
pub fn save_env(p: &Profile) -> Option<String> {
    if let Some(s) = p.data.get("save").and_then(|s| str_of(s, "data_env")).filter(|s| !s.is_empty()) {
        return Some(s.into());
    }
    for table in ["env", "set"] {
        for (k, v) in p.data.get("launch").and_then(|l| l.get(table)).and_then(|t| t.as_object()).into_iter().flatten() {
            if py_str(v).contains("{save}") {
                return Some(k.clone());
            }
        }
    }
    None
}

/// The capability matrix in words.
pub fn capability_lines(p: &Profile) -> Vec<String> {
    let c = |k: &str| p.cap(k).filter(|v| truthy(v)).map(py_str);
    let settings: Vec<String> = p.cap("settings").and_then(|v| v.as_array()).into_iter().flatten().map(py_str).collect();
    vec![
        format!("settings controlled: {} (others: SETTINGS_UNCONTROLLED)", if settings.is_empty() { "none".into() } else { settings.join(", ") }),
        format!("per-frame log: {}", c("frame_log").unwrap_or_else(|| "no (Bench measures frame times from present events; without them, 5 s averages: APPROXIMATE_FRAME_TIMES)".into())),
        format!("camera pin: {}", c("camera_pin").unwrap_or_else(|| "no: runs are refused (CAMERA_NOT_PINNED)".into())),
        format!("moving shots: {}", c("camera_path_player").unwrap_or_else(|| "no path player (CAMERA_PATH_UNAVAILABLE)".into())),
        format!("clock pin: {}", c("clock_pin").unwrap_or_else(|| "no (CLOCK_NOT_PINNED)".into())),
        format!("title-screen press: {}", c("key_file_input").unwrap_or_else(|| "no key file".into())),
        format!("compile count: {}", c("shader_compile_log").unwrap_or_else(|| "not measured".into())),
        format!("settings read back: {}", c("effective_settings_readback").unwrap_or_else(|| "no".into())),
    ]
}

// ---------------------------------------------------------------- read-back

/// What a run recorded about the port's switches and menu file (input to the read-back).
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct ReadbackInput {
    pub switches: IndexMap<String, String>,
    pub menu: IndexMap<String, String>,
    pub console: Option<String>,
    pub output_size: Option<(i64, i64)>,
}

fn victory_readback(r: &ReadbackInput) -> IndexMap<String, Value> {
    let (sw, menu) = (&r.switches, &r.menu);
    let mut out = IndexMap::new();
    if sw.is_empty() && menu.is_empty() {
        return out;
    }
    let g = |k: &str| sw.get(k).map(|s| s.as_str());
    let dlss_on = g("VICTORY_DLSS") == Some("1");
    let fg_x = g("VICTORY_FRAMEGEN_X");
    let fg_on = (g("VICTORY_FRAMEGEN") == Some("1") || sw.contains_key("VICTORY_FSR_FRAMEGEN")) && !matches!(fg_x, None | Some("0"));
    let mut cap = Value::Null;
    if let Some(i) = g("VICTORY_FRAME_INTERVAL_US").filter(|s| !s.is_empty() && s.chars().all(|c| c.is_ascii_digit())) {
        let i: i64 = i.parse().unwrap_or(0);
        if i > 0 {
            let fps = round_int(1_000_000.0 / i as f64);
            cap = json!(if fps >= 1000 { 0 } else { fps });
        }
    }
    let fs = g("VICTORY_FULLSCREEN");
    let s = |x: Option<&str>| x.map(|v| json!(v)).unwrap_or(Value::Null);
    out.insert("console_profile".into(), s(r.console.as_deref().or(menu.get("VICTORY_MENU_CONSOLE").map(|x| x.as_str()))));
    out.insert("output_resolution".into(), r.output_size.map(|(w, h)| json!(format!("{w}x{h}"))).unwrap_or(Value::Null));
    out.insert("upscaler".into(), json!(if dlss_on { "dlss" } else { "title" }));
    out.insert("upscaler_mode".into(), if dlss_on { s(g("VICTORY_DLSS_MODE")) } else { Value::Null });
    out.insert("framegen".into(), json!(if fg_on { format!("{}x", fg_x.unwrap()) } else { "off".into() }));
    out.insert("framegen_type".into(), s(menu.get("VICTORY_MENU_FG_TYPE").map(|x| x.as_str())));
    out.insert("ray_tracing".into(), json!(if g("VICTORY_BVH_BUILDER") == Some("1") {
        if g("VICTORY_HW_RT") == Some("1") { "hardware" } else { "software" }
    } else { "off" }));
    out.insert("frame_cap_fps".into(), cap);
    out.insert("window_mode".into(), match fs { None => Value::Null, Some("1") => json!("borderless"), Some(_) => json!("windowed") });
    out
}

/// Effective settings read back from the run by the profile's named hook (None per unknown field).
pub fn effective_settings(p: &Profile, r: &ReadbackInput) -> IndexMap<String, Value> {
    let got = match p.cap("effective_settings_readback").and_then(|v| v.as_str()) {
        Some("victory-play-log") => victory_readback(r),
        _ => IndexMap::new(),
    };
    setting_keys().map(|k| (k.to_string(), got.get(k).cloned().unwrap_or(Value::Null))).collect()
}

/// Fields where the run's effective settings differ from the resolved ones (unknowns skipped).
pub fn compare_settings(effective: &IndexMap<String, Value>, wanted: &IndexMap<String, Value>) -> Vec<String> {
    setting_keys().filter_map(|k| {
        let e = effective.get(k).filter(|v| !v.is_null())?;
        let w = wanted.get(k)?;
        if py_eq(e, w) { None } else { Some(format!("{k}: run {}, wanted {}", py_repr(e), py_repr(w))) }
    }).collect()
}

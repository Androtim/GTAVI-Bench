// SPDX-License-Identifier: GPL-3.0-or-later
//! Is the port's shader/pipeline cache warm? Classifies a directory *listing* (bench-win lists the
//! folder and reads the harness stamp; nothing here touches the disk). States: warm, cold, stale,
//! unknown (never guessed upward). Also counts compiles from 5 s stats lines.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

pub const STAMP: &str = ".gtavi-bench-cache.json";
pub const STAMP_SCHEMA: &str = "gtavi-bench/cache-stamp/1";

/// One entry of the cache folder listing (recursive), path relative to the cache folder with '/'.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct CacheEntry {
    pub path: String,
    pub dir: bool,
    pub bytes: u64,
}

/// What bench-win gathers about a cache folder.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct CacheListing {
    /// a cache folder is configured
    pub configured: bool,
    pub exists: bool,
    pub entries: Vec<CacheEntry>,
    /// the parsed harness stamp, if present and readable
    pub stamp: Option<Value>,
    /// the stamp file exists but could not be read
    pub stamp_unreadable: bool,
    /// the port's warm-up marks: number of files and whether this executable's mark exists
    /// ("match" | "mismatch" | "unknown"); None when the profile names no marks folder
    pub warm_marks: Option<(u64, String)>,
}

/// Python's json.dumps(settings, sort_keys=True) → sha256 → first 16 hex.
pub fn settings_key(settings: &Value) -> String {
    hex::encode(Sha256::digest(py_json_sorted(settings).as_bytes()))[..16].to_string()
}

/// json.dumps with sort_keys=True and default separators (", ", ": "), ensure_ascii.
pub fn py_json_sorted(v: &Value) -> String {
    match v {
        Value::Object(o) => {
            let mut keys: Vec<&String> = o.keys().collect();
            keys.sort();
            format!("{{{}}}", keys.iter().map(|k| format!("{}: {}", py_json_str(k), py_json_sorted(&o[*k]))).collect::<Vec<_>>().join(", "))
        }
        Value::Array(a) => format!("[{}]", a.iter().map(py_json_sorted).collect::<Vec<_>>().join(", ")),
        Value::String(s) => py_json_str(s),
        Value::Number(n) if n.is_f64() => crate::pyfmt::repr_f64(n.as_f64().unwrap()),
        Value::Null => "null".into(),
        other => other.to_string(),
    }
}

fn py_json_str(s: &str) -> String {
    let mut o = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            '\r' => o.push_str("\\r"),
            '\t' => o.push_str("\\t"),
            c if (c as u32) < 0x20 || (c as u32) > 0x7e => {
                let mut b = [0u16; 2];
                for u in c.encode_utf16(&mut b) {
                    o.push_str(&format!("\\u{:04x}", u));
                }
            }
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

/// Is `name` (a file name, no folder) one of the port's compiled pipeline files for `prefix`
/// ("host-pipelines.bin")? The prefix itself and its numbered parts ("host-pipelines.bin.1"), and the
/// per-card names some forks write ("host-pipelines-10de-2c05.bin": ReVIctory keys the file by the
/// GPU's vendor and device ids). Lock files and the other "*-pipelines-*" lists never count.
pub fn is_compiled_pipeline(name: &str, prefix: &str) -> bool {
    if name.starts_with(prefix) {
        return true;
    }
    match prefix.strip_suffix(".bin") {
        Some(stem) => name.strip_prefix(stem).and_then(|r| r.strip_prefix('-'))
            .is_some_and(|r| r.ends_with(".bin") || r.contains(".bin.")),
        None => false,
    }
}

/// Which settings differ between the stamp and this run, in words: "upscaler fsr, this run uses
/// dlss". Empty when the stamp has no settings to compare (an old stamp) or none differs.
pub fn settings_diff(stamped: Option<&Value>, now: &Value) -> Vec<String> {
    let (Some(Value::Object(a)), Value::Object(b)) = (stamped, now) else { return vec![] };
    let word = |v: Option<&Value>| match v {
        None | Some(Value::Null) => "nothing".to_string(),
        Some(Value::String(s)) => s.clone(),
        Some(o) => o.to_string(),
    };
    let mut keys: Vec<&String> = a.keys().chain(b.keys()).collect();
    keys.sort();
    keys.dedup();
    keys.into_iter().filter(|k| a.get(*k) != b.get(*k))
        .map(|k| format!("{} {}, this run uses {}", k.replace('_', " "), word(a.get(k)), word(b.get(k)))).collect()
}

fn short_sha(s: &str) -> String {
    s.chars().take(8).collect()
}

/// What made a cache stale, one item per cause, for the launcher's notice and the evidence:
/// "warmed by port build 824832b6, this run uses 1a2b3c4d", "warmed with upscaler fsr, this run uses
/// dlss", "the pipeline list is there but no compiled pipelines". Empty for a cache that is not stale.
pub fn mismatch_detail(state: &Value, stamp: Option<&Value>, settings: Option<&Value>, layer_exe_sha256: Option<&str>) -> Vec<String> {
    if state["state"] != "stale" {
        return vec![];
    }
    let ev = &state["evidence"];
    let mut out = vec![];
    if ev["build_match"] == "mismatch" {
        let notes = ev["notes"].to_string();
        if notes.contains("warm mark missing") && stamp.is_none() {
            out.push("no finished first-start preload is recorded for this port executable".to_string());
        } else {
            let was = stamp.and_then(|s| s["layer_exe_sha256"].as_str()).map(short_sha).unwrap_or_else(|| "unknown".into());
            out.push(format!("warmed by port build {was}, this run uses {}", layer_exe_sha256.map(short_sha).unwrap_or_else(|| "unknown".into())));
        }
    }
    if ev["settings_match"] == "mismatch" {
        let d = settings.map(|s| settings_diff(stamp.and_then(|st| st.get("settings")), s)).unwrap_or_default();
        if d.is_empty() {
            out.push(format!("warmed with other settings (settings key {}, this run uses {})",
                             stamp.and_then(|s| s["settings_key"].as_str()).unwrap_or("none"), settings.map(settings_key).unwrap_or_default()));
        } else {
            out.extend(d.into_iter().map(|x| format!("warmed with {x}")));
        }
    }
    if out.is_empty() && ev["layer_files"]["pipeline_book"] == true && ev["layer_files"]["compiled_pipeline_files"] == 0 {
        out.push("the pipeline list is there but no compiled pipelines".to_string());
    }
    out
}

/// The stamp the harness writes after a run that used the cache.
pub fn stamp(layer_exe_sha256: &str, settings: &Value, profile_id: &str, when_utc: &str) -> Value {
    json!({"schema": STAMP_SCHEMA, "layer_exe_sha256": layer_exe_sha256, "profile": profile_id,
           "settings_key": settings_key(settings), "settings": settings, "written_utc": when_utc})
}

/// The cache's state before a run, with its evidence. `spec` is the profile's [shader_cache] table.
pub fn classify(l: &CacheListing, spec: &Value, settings: Option<&Value>, layer_exe_sha256: Option<&str>, label: &str) -> Value {
    let mut notes: Vec<String> = vec![];
    let mut ev = json!({"path": label, "exists": null, "files": null, "bytes": null, "layer_files": null,
                        "build_match": "unknown", "settings_match": "unknown", "notes": []});
    let finish = |state: &str, mut ev: Value, notes: Vec<String>| {
        ev["notes"] = json!(notes);
        json!({"state": state, "evidence": ev})
    };
    if !l.configured {
        notes.push("no cache folder configured".into());
        return finish("unknown", ev, notes);
    }
    ev["exists"] = json!(l.exists);
    let kind = spec.get("kind").and_then(|v| v.as_str()).unwrap_or("");
    if !l.exists {
        if kind.is_empty() {
            notes.push("the profile does not say where this port keeps its shader cache".into());
            return finish("unknown", ev, notes);
        }
        notes.push("the cache folder does not exist yet".into());
        return finish("cold", ev, notes);
    }
    let files: Vec<&CacheEntry> = l.entries.iter().filter(|e| !e.dir).collect();
    let nfiles = files.len() as i64;
    let bytes: u64 = files.iter().map(|e| e.bytes).sum();
    ev["files"] = json!(nfiles);
    ev["bytes"] = json!(bytes);
    if l.stamp_unreadable {
        notes.push("unreadable harness stamp".into());
    }
    let stamp = l.stamp.as_ref().filter(|s| s.as_object().map(|o| !o.is_empty()).unwrap_or(false));
    // a cache seeded from the owner's play cache (bench_core::playseed) that no run has written over
    // yet; any stamp's `seeded_from` goes into the evidence so runs stay traceable
    let play = crate::playseed::only_seeded(stamp).cloned();
    if let Some(sf) = stamp.and_then(|s| s.get("seeded_from")).filter(|v| !v.is_null()) {
        ev["seeded_from"] = sf.clone();
        ev["seeded_only"] = json!(play.is_some());
    }
    if let Some(st) = stamp {
        if let Some(h) = layer_exe_sha256 {
            ev["build_match"] = json!(if st.get("layer_exe_sha256").and_then(|v| v.as_str()) == Some(h) { "match" } else { "mismatch" });
        }
        if let Some(s) = settings {
            ev["settings_match"] = json!(if st.get("settings_key").and_then(|v| v.as_str()) == Some(&settings_key(s)) { "match" } else { "mismatch" });
        }
    }
    let min_bytes = spec.get("min_bytes").and_then(|v| v.as_u64()).unwrap_or(1 << 20);
    let real = nfiles - if stamp.is_some() { 1 } else { 0 };
    if real <= 0 || bytes < min_bytes {
        notes.push(format!("empty or under {min_bytes} bytes"));
        return finish("cold", ev, notes);
    }
    if kind == "victory-pipelines" {
        let pipes = spec.get("pipelines_dir").and_then(|v| v.as_str()).unwrap_or("pipelines");
        let book = format!("{pipes}/{}", spec.get("book").and_then(|v| v.as_str()).unwrap_or("known-pipelines.bin"));
        let prefix = spec.get("compiled_prefix").and_then(|v| v.as_str()).unwrap_or("host-pipelines.bin");
        let book_present = files.iter().any(|e| e.path == book);
        let compiled: Vec<&&CacheEntry> = files.iter().filter(|e| {
            e.path.starts_with(&format!("{pipes}/")) && e.path.rsplit('/').next().is_some_and(|n| is_compiled_pipeline(n, prefix)) && e.bytes > 0
        }).collect();
        let mut lf = json!({"pipeline_book": book_present, "compiled_pipeline_files": compiled.len(),
                            "compiled_pipeline_bytes": compiled.iter().map(|e| e.bytes).sum::<u64>()});
        if let Some((n, mark)) = &l.warm_marks {
            lf["warm_marks"] = json!(n);
            lf["warm_mark_for_this_exe"] = json!(mark);
            if mark == "mismatch" && ev["build_match"] == "unknown" {
                ev["build_match"] = json!("mismatch");
                notes.push("warm mark missing: no finished first-start preload is recorded for this port executable".into());
            }
        }
        ev["layer_files"] = lf;
        if compiled.is_empty() {
            if let Some(p) = play.as_ref().filter(|_| book_present && ev["build_match"] != "mismatch") {
                // only the pipeline list was copied (another port build): the port recompiles from it
                let w = crate::playseed::partial_block(p);
                notes.push(partial_note(&w));
                ev["partial"] = w;
                return finish("partial", ev, notes);
            }
            notes.push(if book_present {
                "pipeline book present but no compiled pipelines (the port's own sign of a cache made for another version)".into()
            } else {
                "no compiled pipelines".into()
            });
            return finish(if book_present { "stale" } else { "cold" }, ev, notes);
        }
    } else if kind.is_empty() {
        notes.push("the profile does not describe this port's cache files: contents not checked".into());
        if stamp.is_none() {
            return finish("unknown", ev, notes);
        }
    }
    let state = if ev["build_match"] == "mismatch" {
        if !notes.iter().any(|n| n.starts_with("warm mark missing")) {
            notes.push("made by another port executable".into());
        }
        "stale"
    } else if ev["settings_match"] == "mismatch" {
        notes.push("warmed with other settings (pipelines for these settings may be missing)".into());
        "stale"
    } else if let Some(p) = play.as_ref() {
        if crate::playseed::warm_from_play(p) {
            ev["from_play"] = json!(true);
            notes.push("shaders copied from your play cache".into());
            "warm"
        } else {
            let w = crate::playseed::partial_block(p);
            notes.push(partial_note(&w));
            ev["partial"] = w;
            "partial"
        }
    } else if let Some(w) = stamp.and_then(|s| s.get("warmup")).filter(|w| w["complete"] == false) {
        // the last warm-up did not reach its end (failed, cancelled or killed): the shaders and
        // pipeline lists it made are kept, the next warm-up continues from them
        ev["partial"] = w.clone();
        notes.push(partial_note(w));
        "partial"
    } else if stamp.is_none() && !l.warm_marks.as_ref().is_some_and(|(_, m)| m == "match") {
        // content without a completed-warm-up stamp (and no finished preload of the port's own) is
        // never "warm": nothing says how far it got
        ev["partial"] = json!({"complete": false, "percent": null, "why": "no completed warm-up is recorded for this cache"});
        notes.push("shaders partly warmed: no completed warm-up is recorded for this cache".into());
        "partial"
    } else {
        if ev["build_match"] == "unknown" {
            notes.push("build match not checked (no harness stamp yet)".into());
        }
        "warm"
    };
    finish(state, ev, notes)
}

/// The shot set a cache's last warm-up route covered (the stamp's `warmup.shot_set`; a short run's
/// warm-up visits only its own shots' places), or None when it covered every shot.
pub fn warmed_shot_set(stamp: Option<&Value>) -> Option<&str> {
    stamp?.get("warmup")?.get("shot_set")?.as_str().filter(|s| !s.is_empty() && *s != crate::defs::FULL_SET)
}

/// The cache's state for a run of shot set `wanted` (None: every shot): a cache warmed by a short
/// run's warm-up (only its scenes' places) is warm for that set, and only partly warmed for a run of
/// every shot or of another set (owner, 2026-12-05: the short run's warm-up visits only its 4 shots).
/// Any other state is left as it is.
pub fn for_shot_set(mut state: Value, stamp: Option<&Value>, wanted: Option<&str>) -> Value {
    let wanted = wanted.filter(|s| !s.is_empty() && *s != crate::defs::FULL_SET);
    let Some(warmed) = warmed_shot_set(stamp) else { return state };
    if state["state"] != "warm" || stamp.and_then(|s| s.get("warmup")).is_some_and(|w| w["complete"] != true) || wanted == Some(warmed) {
        return state;
    }
    let w = json!({"complete": false, "percent": null, "shot_set": warmed,
                   "why": format!("warmed for the {warmed} run only"), "for": wanted.unwrap_or(crate::defs::FULL_SET)});
    let note = partial_note(&w);
    state["state"] = json!("partial");
    state["evidence"]["partial"] = w;
    if let Some(a) = state.pointer_mut("/evidence/notes").and_then(|v| v.as_array_mut()) {
        a.push(json!(note));
    }
    state
}

/// The `warmup` block a pass leaves in the stamp, for a route of shot set `set` (None: every shot):
/// a warm-up of a set's route is marked with the set ([`warmed_shot_set`]), unless the cache it
/// warmed was already warm for every shot (`prior_full_warm`: the same build and settings, and no
/// partial or set-only warm-up recorded). A measured run's own stamp keeps the prior block when that
/// is partial or set-only ([`keep_prior_warmup`]).
pub fn mark_shot_set(mut block: Value, set: Option<&str>, prior_full_warm: bool) -> Value {
    if let Some(s) = set.filter(|s| !s.is_empty() && *s != crate::defs::FULL_SET) {
        if !prior_full_warm && block.is_object() {
            block["shot_set"] = json!(s);
        }
    }
    block
}

/// Is the stamp's cache warm for every shot (a stamp of this build and settings with no partial and
/// no set-only warm-up)? `build_settings_match`: the stamp is this layer build's, with these settings.
pub fn full_warm_stamp(stamp: Option<&Value>, build_settings_match: bool) -> bool {
    let Some(st) = stamp else { return false };
    build_settings_match && warmed_shot_set(Some(st)).is_none() && st.get("warmup").map(|w| w["complete"] != false).unwrap_or(true)
}

/// The prior stamp's warm-up block a measured (not warm-up) run keeps in its own stamp: a partial
/// one (the cache is no warmer for being measured) or one warmed for a shot set only.
pub fn keep_prior_warmup(prior: Option<&Value>) -> Option<Value> {
    prior.filter(|w| w["complete"] == false || w.get("shot_set").and_then(|s| s.as_str()).is_some_and(|s| !s.is_empty())).cloned()
}

/// How far a stopped warm-up got, as a whole-number percent from 1 to 99, or None when that is not
/// known. A stored 0 (or a missing number) is never shown as "0 %": the cache has content, so 0 is
/// wrong; use pipelines made / expected when they are there, else say nothing.
pub fn partial_percent(w: &Value) -> Option<f64> {
    let p = w["percent"].as_f64().filter(|p| *p >= 1.0).or_else(|| match (w["made"].as_f64(), w["expected"].as_f64()) {
        (Some(m), Some(e)) if e > 0.0 && m > 0.0 => Some(m / e * 100.0),
        _ => None,
    })?;
    Some(p.round().clamp(1.0, 99.0))
}

/// The short notice for a partial cache: "Shaders partly warmed (about 40 %). The last warm-up was
/// cancelled." The reason is shown only when it is a few words.
pub fn partial_message(w: &Value) -> String {
    if w["play"] == true {
        return crate::playseed::partial_message(w);
    }
    // warmed by a short run's warm-up, asked for a run of every shot (or another set)
    if let (Some(s), false) = (w["shot_set"].as_str(), w["complete"] == true) {
        if w.get("for").is_some() {
            return if s == crate::defs::SHORT_SET {
                "Shaders warmed for the short run only: the full run's other scenes are not warmed.".to_string()
            } else {
                format!("Shaders warmed for the {s} run only: the other scenes are not warmed.")
            };
        }
    }
    let how = partial_percent(w).map(|p| format!(" (about {p:.0} %)")).unwrap_or_default();
    let why = w["why"].as_str().map(str::trim).filter(|s| !s.is_empty() && s.len() <= 30);
    let end = match why {
        Some("cancelled") | Some("canceled") => "was cancelled".to_string(),
        Some(y) => format!("was stopped: {y}"),
        None => "was stopped".to_string(),
    };
    format!("Shaders partly warmed{how}. The last warm-up {end}.")
}

/// The note for a partial cache (same wording, lower-case start).
pub fn partial_note(w: &Value) -> String {
    let m = partial_message(w);
    m[..1].to_lowercase() + &m[1..]
}

pub fn needs_attention(state: &Value) -> bool {
    state.get("state").and_then(|v| v.as_str()) != Some("warm")
}

/// One warning text for the launcher and the console, or None when every cache is warm.
pub fn banner(states: &[(String, Value)]) -> Option<String> {
    let bad: Vec<&(String, Value)> = states.iter().filter(|(_, v)| needs_attention(v)).collect();
    if bad.is_empty() {
        return None;
    }
    let mut lines = vec!["WARNING: shaders may not be preloaded / warmed for this run.".to_string()];
    for (k, v) in bad {
        let st = v["state"].as_str().unwrap_or("");
        let notes: Vec<String> = v["evidence"]["notes"].as_array().into_iter().flatten().filter_map(|n| n.as_str().map(String::from)).collect();
        let why = if notes.is_empty() { st.to_string() } else { notes.join("; ") };
        lines.push(format!("  {k}: {} ({why})", st.to_uppercase()));
    }
    lines.push("Compiles during a measured segment cause hitches and invalidate the comparison.".into());
    lines.push("Options: run a warm-up pass first (results discarded), proceed anyway (flagged), or cancel.".into());
    Some(lines.join("\n"))
}

/// A 5 s stats line's time and its "being made" count (None: not printed).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct CompileLine {
    pub t: f64,
    pub making: Option<i64>,
}

/// Compile activity from stats lines whose interval ends inside [start, end).
pub fn compiles_in(lines: &[CompileLine], start: f64, end: f64) -> Value {
    let inside: Vec<&CompileLine> = lines.iter().filter(|h| start <= h.t && h.t < end).collect();
    let known: Vec<i64> = inside.iter().filter_map(|h| h.making).collect();
    if known.is_empty() {
        return json!({"status": "not_measured", "lines": inside.len(), "lines_with_compiles": null, "max_being_made": null});
    }
    json!({"status": "measured", "lines": known.len(), "lines_with_compiles": known.iter().filter(|m| **m > 0).count(),
           "max_being_made": known.iter().max()})
}

#[cfg(test)]
mod tests {
    use super::*;

    fn listing(mark: &str) -> CacheListing {
        let e = |p: &str, b: u64| CacheEntry { path: p.into(), dir: false, bytes: b };
        CacheListing { configured: true, exists: true, entries: vec![e("pipelines/known-pipelines.bin", 10), e("pipelines/host-pipelines.bin", 2 << 20)],
                       warm_marks: Some((0, mark.into())), ..Default::default() }
    }

    #[test]
    fn partial_message_is_short_and_never_zero_percent() {
        use serde_json::json;
        assert_eq!(partial_message(&json!({"percent": 40.0, "why": "cancelled"})), "Shaders partly warmed (about 40 %). The last warm-up was cancelled.");
        assert_eq!(partial_message(&json!({"percent": 0.0, "why": "cancelled"})), "Shaders partly warmed. The last warm-up was cancelled.");
        assert_eq!(partial_message(&json!({"percent": 0.0, "made": 900.0, "expected": 2200.0, "why": "cancelled"})), "Shaders partly warmed (about 41 %). The last warm-up was cancelled.");
        assert_eq!(partial_message(&json!({"percent": 100.0, "why": "the game did not close cleanly after the warm-up"})), "Shaders partly warmed (about 99 %). The last warm-up was stopped.");
        assert_eq!(partial_message(&json!({"percent": null})), "Shaders partly warmed. The last warm-up was stopped.");
    }

    #[test]
    fn a_missing_warm_mark_says_so() {
        let spec = json!({"kind": "victory-pipelines"});
        let v = classify(&listing("mismatch"), &spec, None, None, "<cache>");
        assert_eq!(v["state"], "stale");
        let notes = v["evidence"]["notes"].to_string();
        assert!(notes.contains("warm mark missing") && !notes.contains("made by another port executable"), "{notes}");
        let v = classify(&listing("match"), &spec, None, None, "<cache>");
        assert_eq!(v["state"], "warm", "{v}");
    }

    fn stamped(l: &mut CacheListing, warmup: Option<Value>) {
        let mut st = json!({"schema": STAMP_SCHEMA, "layer_exe_sha256": "x", "settings_key": "k"});
        if let Some(w) = warmup {
            st["warmup"] = w;
        }
        l.stamp = Some(st);
        l.warm_marks = None;
    }

    #[test]
    fn content_without_a_completed_stamp_is_partial_never_warm() {
        let spec = json!({"kind": "victory-pipelines"});
        let mut l = listing("unknown");
        l.warm_marks = None;
        let v = classify(&l, &spec, None, None, "<cache>");
        assert_eq!(v["state"], "partial", "{v}");
        assert!(v["evidence"]["notes"].to_string().contains("partly warmed"), "{v}");
    }

    #[test]
    fn a_stopped_warmup_is_partial_with_how_far_and_why() {
        let spec = json!({"kind": "victory-pipelines"});
        let mut l = listing("unknown");
        stamped(&mut l, Some(json!({"complete": false, "percent": 40.0, "why": "the scene did not settle"})));
        let v = classify(&l, &spec, None, None, "<cache>");
        assert_eq!(v["state"], "partial", "{v}");
        let n = v["evidence"]["notes"].to_string();
        assert!(n.contains("about 40 %") && n.contains("the scene did not settle"), "{n}");
        assert!(needs_attention(&v));
    }

    #[test]
    fn only_a_warmup_that_reached_its_end_is_warm() {
        let spec = json!({"kind": "victory-pipelines"});
        let mut l = listing("unknown");
        stamped(&mut l, Some(json!({"complete": true, "percent": 100.0})));
        assert_eq!(classify(&l, &spec, None, None, "<cache>")["state"], "warm");
        stamped(&mut l, None);
        assert_eq!(classify(&l, &spec, None, None, "<cache>")["state"], "warm", "a stamp from a finished run without a warm-up block");
    }

    fn play_seeded(what: &str, covered: bool, coverage: Option<f64>, compiled: bool) -> CacheListing {
        let e = |p: &str, b: u64| CacheEntry { path: p.into(), dir: false, bytes: b };
        let mut entries = vec![e("pipelines/known-pipelines.bin", 2 << 20), e(STAMP, 10)];
        if compiled {
            entries.push(e("pipelines/host-pipelines.bin", 2 << 20));
        }
        let rec = json!({"kind": "play", "what": what, "route": {"covered": covered, "coverage": coverage}});
        let st = crate::playseed::stamp("x", &json!({"a": 1}), "victory", "2026-12-04T12:00:00Z", &rec);
        CacheListing { configured: true, exists: true, entries, stamp: Some(st), warm_marks: Some((0, "mismatch".into())), ..Default::default() }
    }

    #[test]
    fn a_play_seeded_cache_is_warm_only_when_copied_whole_and_covering_the_route() {
        let spec = json!({"kind": "victory-pipelines"});
        let s = json!({"a": 1});
        let v = classify(&play_seeded("all", true, Some(0.99), true), &spec, Some(&s), Some("x"), "<cache>");
        assert_eq!(v["state"], "warm", "{v}");
        assert_eq!(v["evidence"]["from_play"], true);
        assert_eq!(v["evidence"]["seeded_from"]["kind"], "play", "the seed is in the evidence (run.json, report)");
        // the route only partly covered: partial, with how far
        let v = classify(&play_seeded("all", false, Some(0.6), true), &spec, Some(&s), Some("x"), "<cache>");
        assert_eq!(v["state"], "partial", "{v}");
        assert_eq!(partial_message(&v["evidence"]["partial"]), "Shaders copied from your play cache (about 60 % of the route). Run warms the rest first.");
        // another port build: only the list was copied, no compiled pipelines
        let v = classify(&play_seeded("book", false, None, false), &spec, Some(&s), Some("x"), "<cache>");
        assert_eq!(v["state"], "partial", "{v}");
        assert!(v["evidence"]["notes"].to_string().contains("another port build"), "{v}");
        // the port executable changed since the seed: stale as any cache of another build
        let v = classify(&play_seeded("all", true, Some(1.0), true), &spec, Some(&s), Some("y"), "<cache>");
        assert_eq!(v["state"], "stale", "{v}");
        let tr = crate::prewarm::apply_translator_rule(&v, "match");
        assert_eq!(tr["state"], "warm", "same translator, seed covering the route: {tr}");
        let v = classify(&play_seeded("all", false, Some(0.5), true), &spec, Some(&s), Some("y"), "<cache>");
        assert_eq!(crate::prewarm::apply_translator_rule(&v, "match")["state"], "partial", "the translator rule never lifts a partial seed to warm");
        // once a run writes its own stamp the cache is an ordinary Bench cache, its seed still recorded
        let mut ran = play_seeded("all", false, Some(0.5), true);
        ran.stamp.as_mut().unwrap()["seeded_only"] = json!(false);
        let v = classify(&ran, &spec, Some(&s), Some("x"), "<cache>");
        assert_eq!(v["state"], "warm", "{v}");
        assert_eq!(v["evidence"]["seeded_only"], false);
        assert!(v["evidence"].get("from_play").is_none());
    }

    /// The owner's ReVIctory cache of 2026-12-04 (run 20261204-142116, Warm up shaders) exactly as its
    /// stamp and listing were: Run right after it read "stale" because the per-card compiled file
    /// host-pipelines-10de-2c05.bin did not match the "host-pipelines.bin" prefix.
    fn revictory_stamp() -> Value {
        json!({
          "schema": "gtavi-bench/cache-stamp/1",
          "layer_exe_sha256": "824832b675082e93e0acd6675f7630732f33b4a9828dcb416f7e88878b4a3001",
          "profile": "revictory",
          "settings_key": "9afa9506ce25fbf4",
          "settings": {"console_profile": "series-x", "output_resolution": "3840x2160", "upscaler": "dlss", "upscaler_mode": "dlaa",
                       "framegen": "off", "framegen_type": "auto", "ray_tracing": "off", "frame_cap_fps": 0, "window_mode": "windowed"},
          "written_utc": "2026-12-04T13:31:20.062Z",
          "warmup": {"complete": true, "percent": 100.0, "made": null, "expected": 840.0, "why": null, "written_utc": "2026-12-04T13:31:20.006Z"},
          "translator_tokens": ["0000000000000000000000000000000000000000000000000000000000000000",
                                "81032d87ad4da14fc6ca95ccca9cb3ada5514abff361b548644f2692ae987076",
                                "b99f876b74d4a77f03af5f878223b27bd647b5c35a79d5decd9f716504239e93"],
          "book": {"route_complete": true, "game_exe_sha256": "e95020b2fa4a721db3df59fdecf75621730ac559d8835252f6c3b658d5a08993",
                   "early_lines": 2385, "warmup_pass": true, "run_folder": "20261204-142116-revictory-standard-series-x-4k-dlaa-warmup", "seeded_from": null}
        })
    }

    fn revictory_listing() -> CacheListing {
        let f = |p: &str, b: u64| CacheEntry { path: p.into(), dir: false, bytes: b };
        let d = |p: &str| CacheEntry { path: p.into(), dir: true, bytes: 0 };
        CacheListing { configured: true, exists: true, stamp: Some(revictory_stamp()), warm_marks: None, stamp_unreadable: false, entries: vec![
            f(STAMP, 1223), d("images"), d("pipelines"),
            f("pipelines/early-pipelines.txt", 78704), f("pipelines/host-pipelines-10de-2c05.bin", 232780062),
            f("pipelines/known-pipelines.bin", 50328129), f("pipelines/known-shaders.bin", 198519304),
            f("pipelines/slow-pipelines-10de-2c05.txt", 30594), f("pipelines/slow-pipelines.txt", 39),
            f("pipelines/static-samplers.txt", 793), f("pipelines/warm-bad.txt", 0), f("pipelines/warm-done.txt", 440), d("shaders"),
        ] }
    }

    #[test]
    fn a_warmup_only_stamp_then_the_run_check_reads_warm() {
        // the warm-up-only pass stamps what runner::stamp_cache writes (ctx.settings = the resolved
        // preset); the Run path classifies with the same resolved settings
        let settings = revictory_stamp()["settings"].clone();
        let sha = "824832b675082e93e0acd6675f7630732f33b4a9828dcb416f7e88878b4a3001";
        assert_eq!(settings_key(&settings), "9afa9506ce25fbf4", "the stamp's key is the key of its own settings");
        assert_eq!(stamp(sha, &settings, "revictory", "t")["settings_key"], revictory_stamp()["settings_key"]);
        let spec = json!({"kind": "victory-pipelines", "min_bytes": 1048576});   // adapters/victory-env.toml [shader_cache]
        let v = classify(&revictory_listing(), &spec, Some(&settings), Some(sha), "<cache>/standard");
        assert_eq!(v["state"], "warm", "{v}");
        assert_eq!(v["evidence"]["build_match"], "match");
        assert_eq!(v["evidence"]["settings_match"], "match");
        assert_eq!(v["evidence"]["layer_files"]["compiled_pipeline_files"], 1, "{v}");
        let st = revictory_stamp();
        assert!(mismatch_detail(&v, Some(&st), Some(&settings), Some(sha)).is_empty());
    }

    #[test]
    fn compiled_pipeline_names() {
        let p = "host-pipelines.bin";
        for yes in ["host-pipelines.bin", "host-pipelines.bin.1", "host-pipelines-10de-2c05.bin", "host-pipelines-1002-73bf.bin.2"] {
            assert!(is_compiled_pipeline(yes, p), "{yes}");
        }
        for no in ["host-pipelines.lock", "host-pipelines-10de.lock", "slow-pipelines-10de-2c05.txt", "known-pipelines.bin", "host-pipelines-x.txt"] {
            assert!(!is_compiled_pipeline(no, p), "{no}");
        }
    }

    #[test]
    fn a_stale_cache_names_what_differs() {
        let spec = json!({"kind": "victory-pipelines"});
        let sha = "824832b675082e93e0acd6675f7630732f33b4a9828dcb416f7e88878b4a3001";
        // warmed with FSR, this run uses DLSS
        let mut l = revictory_listing();
        let mut st = revictory_stamp();
        st["settings"]["upscaler"] = json!("fsr");
        st["settings"]["upscaler_mode"] = json!("quality");
        st["settings_key"] = json!(settings_key(&st["settings"]));
        l.stamp = Some(st.clone());
        let now = revictory_stamp()["settings"].clone();
        let v = classify(&l, &spec, Some(&now), Some(sha), "<cache>");
        assert_eq!(v["state"], "stale", "{v}");
        assert_eq!(mismatch_detail(&v, Some(&st), Some(&now), Some(sha)),
                   vec!["warmed with upscaler fsr, this run uses dlss", "warmed with upscaler mode quality, this run uses dlaa"]);
        // another port build
        let v = classify(&revictory_listing(), &spec, Some(&now), Some("abcdef0123456789"), "<cache>");
        assert_eq!(v["state"], "stale");
        assert_eq!(mismatch_detail(&v, Some(&revictory_stamp()), Some(&now), Some("abcdef0123456789")),
                   vec!["warmed by port build 824832b6, this run uses abcdef01"]);
        // only the pipeline list, no compiled pipelines
        let mut l = revictory_listing();
        l.entries.retain(|e| !e.path.contains("host-pipelines"));
        let v = classify(&l, &spec, Some(&now), Some(sha), "<cache>");
        assert_eq!(v["state"], "stale");
        assert_eq!(mismatch_detail(&v, Some(&revictory_stamp()), Some(&now), Some(sha)), vec!["the pipeline list is there but no compiled pipelines"]);
    }
}

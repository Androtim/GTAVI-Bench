// SPDX-License-Identifier: GPL-3.0-or-later
//! Base and custom presets.
//!
//! **Base presets** are the files in the repository's `presets/`, built into the exe. They are
//! read-only: nothing changes their settings at run time, and a preset in a local definitions
//! folder whose name matches a base preset (ignoring case) is rejected. **Custom presets** are made
//! by duplicating a base preset; they live apart from the base presets (the app keeps them in
//! `%LOCALAPPDATA%\GTAVI-Bench\app\presets\<name>.toml`), record the base they came from (`based_on`:
//! name, version and settings hash at creation) and may be edited, renamed and deleted.
//!
//! The **settings hash** is the SHA-256 (lower-case hex) of the canonical form of the effective
//! abstract settings a run applies: a JSON object of every setting (`output_resolution` as
//! `WIDTHxHEIGHT`), keys sorted, no whitespace, integers in decimal, ASCII only
//! (Python: `json.dumps(s, sort_keys=True, separators=(",", ":"), ensure_ascii=True)`).

use crate::defs::{self, Loaded, Source};
use crate::layers::{self, Resolved};
use indexmap::IndexMap;
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;

pub const MAX_NAME_LEN: usize = 40;

/// Canonical text of a settings object (see the module documentation).
pub fn canonical_settings(settings: &IndexMap<String, Value>) -> String {
    let sorted: BTreeMap<&String, &Value> = settings.iter().collect();
    let text = serde_json::to_string(&sorted).expect("settings serialize");
    // ensure_ascii: escape anything outside ASCII as \uXXXX (UTF-16 units), like Python.
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if c.is_ascii() {
            out.push(c);
        } else {
            let mut buf = [0u16; 2];
            for u in c.encode_utf16(&mut buf) {
                out.push_str(&format!("\\u{:04x}", u));
            }
        }
    }
    out
}

pub fn settings_hash(settings: &IndexMap<String, Value>) -> String {
    defs::sha256_hex(canonical_settings(settings).as_bytes())
}

/// The built-in base preset names (sorted).
pub fn base_names() -> Vec<String> {
    Source::embedded().list("presets", ".toml")
}

/// The base preset whose name matches `name` ignoring case.
pub fn base_match(name: &str) -> Option<String> {
    base_names().into_iter().find(|b| b.eq_ignore_ascii_case(name))
}

/// True when `p` is a built-in base preset, byte for byte.
pub fn is_base(p: &Loaded) -> bool {
    match defs::load_preset(&p.id, &Source::embedded()) {
        Ok(b) => b.id == p.id && b.sha256 == p.sha256 && p.data.get("based_on").is_none(),
        Err(_) => false,
    }
}

/// The message for a local preset that would shadow a base preset.
pub fn shadow_message(name: &str, base: &str) -> String {
    format!("the local preset \"{name}\" has the name of the base preset \"{base}\"; base presets are locked and \
             cannot be replaced. Rename the file, or create a custom preset from \"{base}\" instead")
}

/// The report's `run.preset` block: kind, name, version, settings hash, and for a custom preset
/// `based_on`. A base preset run with per-setting changes (older run folders) is reported as
/// custom, based on that base preset.
pub fn preset_block(preset: &Loaded, resolved: &Resolved) -> Value {
    let mut m = Map::new();
    let base = is_base(preset);
    let custom = !base || resolved.custom();
    m.insert("kind".into(), json!(if custom { "custom" } else { "base" }));
    m.insert("name".into(), json!(preset.id));
    m.insert("version".into(), json!(preset.version));
    m.insert("settings_hash".into(), json!(settings_hash(&resolved.settings)));
    if custom {
        let based_on = if base {
            json!({"name": preset.id, "version": preset.version, "settings_hash": settings_hash(&layers::from_preset(&preset.data))})
        } else {
            match preset.data.get("based_on") {
                Some(b) => json!({"name": b.get("name").cloned().unwrap_or(Value::Null),
                                  "version": b.get("version").cloned().unwrap_or(Value::Null),
                                  "settings_hash": b.get("settings_hash").cloned().unwrap_or(Value::Null)}),
                None => Value::Null,
            }
        };
        m.insert("based_on".into(), based_on);
    }
    Value::Object(m)
}

/// A name for a custom preset: 1..=40 characters of letters, digits, `-` and `_`, starting with a
/// letter or digit.
pub fn check_name(name: &str) -> Result<(), String> {
    let ok = !name.is_empty() && name.len() <= MAX_NAME_LEN
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        && name.chars().next().map(|c| c.is_ascii_alphanumeric()).unwrap_or(false);
    if ok {
        Ok(())
    } else {
        Err(format!("\"{name}\" is not a valid preset name: use 1 to {MAX_NAME_LEN} letters, digits, - or _, starting with a letter or digit"))
    }
}

/// The folder of custom presets.
#[derive(Clone, Debug)]
pub struct CustomStore {
    pub dir: PathBuf,
}

fn toml_str(s: &str) -> String {
    serde_json::to_string(s).expect("string")
}

fn render(name: &str, version: u64, title: &str, based_on: &Value, settings: &IndexMap<String, Value>) -> String {
    let mut out = String::new();
    out.push_str("# A custom preset made with GTAVI-Bench (edit it in the app or with `GTAVI-Bench preset`).\n");
    out.push_str(&format!("schema = {}\n", toml_str(defs::PRESET_SCHEMA)));
    out.push_str(&format!("id = {}\nversion = \"{version}\"\ntitle = {}\ncheck_settings = false\n\n", toml_str(name), toml_str(title)));
    out.push_str("[based_on]\n");
    for k in ["name", "version", "settings_hash"] {
        out.push_str(&format!("{k} = {}\n", toml_str(based_on.get(k).and_then(|v| v.as_str()).unwrap_or(""))));
    }
    out.push_str("\n[settings]\n");
    let mut s = settings.clone();
    let res = s.shift_remove("output_resolution").and_then(|v| v.as_str().map(String::from)).unwrap_or_default();
    let (w, h) = res.split_once('x').unwrap_or(("0", "0"));
    for k in defs::SETTING_FIELDS {
        let v = match k {
            "output_width" => json!(w.parse::<i64>().unwrap_or(0)),
            "output_height" => json!(h.parse::<i64>().unwrap_or(0)),
            _ => s.get(k).cloned().unwrap_or(Value::Null),
        };
        let text = match &v {
            Value::String(x) => toml_str(x),
            other => other.to_string(),
        };
        out.push_str(&format!("{k} = {text}\n"));
    }
    out
}

impl CustomStore {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        CustomStore { dir: dir.into() }
    }

    fn file(&self, name: &str) -> PathBuf {
        self.dir.join(format!("{name}.toml"))
    }

    /// Every custom preset's name (sorted, case-insensitively).
    pub fn names(&self) -> Vec<String> {
        let mut out: Vec<String> = std::fs::read_dir(&self.dir).into_iter().flatten().flatten()
            .filter_map(|e| e.file_name().to_str().and_then(|n| n.strip_suffix(".toml")).map(String::from))
            .filter(|n| check_name(n).is_ok())
            .collect();
        out.sort_by_key(|n| n.to_lowercase());
        out
    }

    /// The stored name matching `name` ignoring case.
    pub fn find(&self, name: &str) -> Option<String> {
        self.names().into_iter().find(|n| n.eq_ignore_ascii_case(name))
    }

    pub fn load(&self, name: &str) -> Result<Loaded, String> {
        let stored = self.find(name).ok_or_else(|| format!("there is no custom preset called \"{name}\""))?;
        let raw = std::fs::read(self.file(&stored)).map_err(|e| format!("custom preset \"{stored}\": {e}"))?;
        let text = String::from_utf8(raw.clone()).map_err(|e| e.to_string())?;
        let d = defs::parse_toml(&text).map_err(|e| format!("custom preset \"{stored}\": {e}"))?;
        let mut problems = defs::check_preset(&d);
        if d.get("id").and_then(|v| v.as_str()) != Some(stored.as_str()) {
            problems.push(format!("id must be \"{stored}\" (the file name)"));
        }
        if !problems.is_empty() {
            return Err(format!("custom preset \"{stored}\": {}", problems.join("; ")));
        }
        Ok(Loaded {
            kind: "preset".into(),
            id: stored.clone(),
            version: d["version"].as_str().unwrap_or_default().into(),
            sha256: defs::sha256_hex(&raw),
            file: format!("custom/{stored}.toml"),
            data: d,
        })
    }

    /// Fails when `name` is invalid or taken by a base preset, a custom preset (other than
    /// `except`) or a preset in the definitions folder `src`.
    fn check_free(&self, name: &str, src: &Source, except: Option<&str>) -> Result<(), String> {
        check_name(name)?;
        if let Some(b) = base_match(name) {
            return Err(format!("\"{name}\" is the name of the base preset \"{b}\"; choose another name"));
        }
        if let Some(c) = self.find(name) {
            if except.map(|e| !e.eq_ignore_ascii_case(&c)).unwrap_or(true) {
                return Err(format!("a custom preset called \"{c}\" already exists"));
            }
        }
        if src.list("presets", ".toml").iter().any(|n| n.eq_ignore_ascii_case(name)) {
            return Err(format!("a preset called \"{name}\" exists in the definitions folder"));
        }
        Ok(())
    }

    /// Duplicate the base preset `base` as the custom preset `name`.
    pub fn create(&self, name: &str, base: &str, src: &Source) -> Result<Loaded, String> {
        self.check_free(name, src, None)?;
        let b_name = base_match(base).ok_or_else(|| format!("there is no base preset called \"{base}\""))?;
        let b = defs::load_preset(&b_name, &Source::embedded()).map_err(|e| e.0)?;
        let settings = layers::from_preset(&b.data);
        let based_on = json!({"name": b.id, "version": b.version, "settings_hash": settings_hash(&settings)});
        std::fs::create_dir_all(&self.dir).map_err(|e| format!("{}: {e}", self.dir.display()))?;
        let title = format!("Custom, from {} {}", b.id, b.version);
        std::fs::write(self.file(name), render(name, 1, &title, &based_on, &settings)).map_err(|e| e.to_string())?;
        self.load(name)
    }

    /// Change settings of a custom preset (abstract keys, values as text or JSON); bumps its version.
    pub fn edit(&self, name: &str, changes: &IndexMap<String, Value>) -> Result<Loaded, String> {
        let cur = self.load(name)?;
        let parsed = layers::parse_override_map(changes)?;
        let mut settings = layers::from_preset(&cur.data);
        let mut changed = false;
        for (k, v) in parsed {
            if settings.get(&k) != Some(&v) {
                settings.insert(k, v);
                changed = true;
            }
        }
        if !changed {
            return Ok(cur);
        }
        let version = cur.version.parse::<u64>().unwrap_or(1) + 1;
        let title = cur.data.get("title").and_then(|v| v.as_str()).unwrap_or_default().to_string();
        let based_on = cur.data.get("based_on").cloned().unwrap_or(Value::Null);
        std::fs::write(self.file(&cur.id), render(&cur.id, version, &title, &based_on, &settings)).map_err(|e| e.to_string())?;
        self.load(&cur.id)
    }

    pub fn rename(&self, name: &str, new_name: &str, src: &Source) -> Result<Loaded, String> {
        let cur = self.load(name)?;
        self.check_free(new_name, src, Some(&cur.id))?;
        let settings = layers::from_preset(&cur.data);
        let version = cur.version.parse::<u64>().unwrap_or(1);
        let title = cur.data.get("title").and_then(|v| v.as_str()).unwrap_or_default().to_string();
        let based_on = cur.data.get("based_on").cloned().unwrap_or(Value::Null);
        let tmp = self.file(new_name);
        std::fs::write(&tmp, render(new_name, version, &title, &based_on, &settings)).map_err(|e| e.to_string())?;
        if !cur.id.eq(new_name) {
            let old = self.file(&cur.id);
            if old != tmp && !(cfg!(windows) && cur.id.eq_ignore_ascii_case(new_name)) {
                std::fs::remove_file(old).map_err(|e| e.to_string())?;
            }
        }
        self.load(new_name)
    }

    pub fn delete(&self, name: &str) -> Result<(), String> {
        let stored = self.find(name).ok_or_else(|| format!("there is no custom preset called \"{name}\""))?;
        std::fs::remove_file(self.file(&stored)).map_err(|e| e.to_string())
    }
}

/// Where a preset name resolves: a base preset (always the built-in file), a custom preset, or a
/// preset in the definitions folder (one shadowing a base preset is rejected, see [`shadow_message`]).
pub fn load_any(name: &str, src: &Source, store: Option<&CustomStore>) -> Result<Loaded, String> {
    if let Some(b) = base_match(name) {
        if b == name {
            // Always the built-in file: a definitions-folder file of that name is rejected, never used.
            let _ = src;
            return defs::load_preset(&b, &Source::embedded()).map_err(|e| e.0);
        }
        return Err(format!("there is no preset called \"{name}\" (did you mean the base preset \"{b}\"?)"));
    }
    if let Some(store) = store {
        if store.find(name).is_some() {
            return store.load(name);
        }
    }
    defs::load_preset(name, src).map_err(|e| e.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("gtavi-bench-presets-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn canonical_form_is_sorted_and_compact() {
        let mut s = IndexMap::new();
        s.insert("b".to_string(), json!("x"));
        s.insert("a".to_string(), json!(3));
        assert_eq!(canonical_settings(&s), r#"{"a":3,"b":"x"}"#);
        assert_eq!(settings_hash(&s), defs::sha256_hex(br#"{"a":3,"b":"x"}"#));
    }

    #[test]
    fn base_presets_are_base_and_unchanged_runs_report_base() {
        let src = Source::embedded();
        for n in base_names() {
            let p = defs::load_preset(&n, &src).unwrap();
            assert!(is_base(&p), "{n}");
            let r = layers::resolve(&p, &IndexMap::new());
            let b = preset_block(&p, &r);
            assert_eq!(b["kind"], "base");
            assert!(b.get("based_on").is_none());
            assert_eq!(b["settings_hash"].as_str().unwrap().len(), 64);
        }
    }

    #[test]
    fn local_preset_may_not_shadow_a_base_preset() {
        let d = tmp("shadow");
        std::fs::create_dir_all(d.join("presets")).unwrap();
        let text = Source::embedded().find("presets", "series-x-default", ".toml").unwrap().0;
        std::fs::write(d.join("presets").join("Series-X-Default.toml"), &text).unwrap();
        let src = Source::dir(&d);
        let e = defs::load_preset("series-x-default", &src).unwrap_err().0;
        assert!(e.contains("base presets are locked"), "{e}");
        assert_eq!(src.shadowed_presets(), vec![("Series-X-Default".to_string(), "series-x-default".to_string())]);
        assert!(load_any("Series-X-Default", &src, None).is_err());
    }

    #[test]
    fn custom_preset_lifecycle() {
        let d = tmp("store");
        let store = CustomStore::new(d.join("presets"));
        let src = Source::embedded();
        assert!(store.create("series-x-default", "series-x-default", &src).unwrap_err().contains("base preset"));
        assert!(store.create("bad name", "series-x-default", &src).is_err());
        let c = store.create("my-fg", "series-x-default", &src).unwrap();
        assert_eq!(c.version, "1");
        let base = defs::load_preset("series-x-default", &src).unwrap();
        let r = layers::resolve(&c, &IndexMap::new());
        let b = preset_block(&c, &r);
        assert_eq!(b["kind"], "custom");
        assert_eq!(b["based_on"]["name"], "series-x-default");
        assert_eq!(b["based_on"]["version"], base.version.as_str());
        assert_eq!(b["settings_hash"], b["based_on"]["settings_hash"]);
        assert!(store.create("MY-FG", "series-x-default", &src).unwrap_err().contains("already exists"));
        let mut ch = IndexMap::new();
        ch.insert("window_mode".to_string(), json!("borderless"));
        let e = store.edit("my-fg", &ch).unwrap();
        assert_eq!(e.version, "2");
        let b2 = preset_block(&e, &layers::resolve(&e, &IndexMap::new()));
        assert_ne!(b2["settings_hash"], b2["based_on"]["settings_hash"]);
        ch.insert("window_mode".to_string(), json!("sideways"));
        assert!(store.edit("my-fg", &ch).is_err());
        // exclusive fullscreen is refused with the reason (owner, 2026-12-04: pictures and alt-tab)
        ch.insert("window_mode".to_string(), json!("exclusive-fullscreen"));
        let why = store.edit("my-fg", &ch).unwrap_err();
        assert!(why.contains("pictures and alt-tab are unreliable in exclusive fullscreen"), "{why}");
        ch.insert("window_mode".to_string(), json!("borderless"));
        assert!(defs::exclusive_fullscreen_asked("Fullscreen") && defs::exclusive_fullscreen_asked("exclusive") && !defs::exclusive_fullscreen_asked("borderless"));
        let r = store.rename("my-fg", "fg-test", &src).unwrap();
        assert_eq!(r.id, "fg-test");
        assert_eq!(store.names(), vec!["fg-test".to_string()]);
        assert_eq!(load_any("fg-test", &src, Some(&store)).unwrap().id, "fg-test");
        assert!(store.rename("fg-test", "series-s", &src).is_err());
        store.delete("fg-test").unwrap();
        assert!(store.names().is_empty());
    }
}

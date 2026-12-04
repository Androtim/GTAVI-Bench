// SPDX-License-Identifier: GPL-3.0-or-later
//! Layer detection scoring and the support indicator (port of layers.detect / layers.support).
//!
//! Clue *extraction* (walking the folder, reading the executable's bytes, Git files) is the
//! platform crate's job: it fills a [`Clues`] (see `tests/golden/gen_golden.py`, `clues_for`, for
//! the reference extraction). Everything here is pure: the profiles, the scoring, the confidence,
//! the source-tree / helper / no-exe classification and the green/amber/red indicator.

use crate::defs::{Result, Source};
use crate::layers::{capability_lines, distinct_profiles, get_profile, infer_fork, save_env, Profile};
use crate::pyfmt::{py_str, truthy};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;

pub const SOURCE_MARKERS: [&str; 5] = ["Cargo.toml", "Cargo.lock", "CMakeLists.txt", "crates", ".git"];
pub const HELPER_DIRS: [&str; 5] = ["deps", "build", "examples", "incremental", ".fingerprint"];
pub const CONFIDENT: i64 = 5;
pub const MARGIN: i64 = 3;

/// One path under the folder (relative, '/' separators).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Entry {
    pub rel: String,
    pub dir: bool,
    /// modification time, epoch seconds
    pub mtime: f64,
}

/// What was read from one executable (never executed).
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct ExeClues {
    /// the needles (see [`needles`]) found in its bytes; None when it could not be read
    pub found: Option<Vec<String>>,
    /// [`env_prefixes`] of its bytes
    pub env_prefixes: Vec<String>,
    pub bytes: u64,
    pub pdb: Option<String>,
    pub version_resource: Option<Value>,
}

/// Git state of the source tree (from .git files; no git process).
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct GitClues {
    pub commit: Option<String>,
    #[serde(rename = "ref")]
    pub ref_: Option<String>,
    pub moved_s: Option<f64>,
}

/// Everything detection needs, extracted by the platform crate.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Clues {
    /// the chosen path exists
    pub exists: bool,
    /// the chosen path is a file (an executable); else a folder
    pub is_file: bool,
    /// file name of the chosen path
    pub name: String,
    /// display form of the folder (the file's folder, or the folder itself)
    pub folder: String,
    /// paths under the folder, depth <= 4 (contents of .git may be skipped)
    pub entries: Vec<Entry>,
    /// 1..=3 when a parent folder is the source tree (has Cargo.toml or crates/): how many levels up
    pub source_up: Option<usize>,
    /// that parent's paths, depth <= 4
    pub source_entries: Vec<Entry>,
    /// small text files of the source tree by relative path (README.md), for text markers
    pub texts: BTreeMap<String, String>,
    /// every executable under the folder (rel path -> clues)
    pub exes: BTreeMap<String, ExeClues>,
    /// Git state of the folder or its nearest parent (up to 3)
    pub git: Option<GitClues>,
    /// [package] version from Cargo.toml / apps/*/Cargo.toml of the source tree
    pub package_version: Option<String>,
}

/// Detection result.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Detection {
    pub profile: Profile,
    pub score: i64,
    /// the executable used, relative to the folder
    pub exe: Option<String>,
    pub version: Map<String, Value>,
    pub evidence: Vec<String>,
    pub alternatives: Vec<String>,
    pub content: i64,
    /// high | low | name-only | none
    pub confidence: String,
    pub missed: Vec<String>,
    /// build | source | helper | incomplete | no-exe | unrelated | missing
    pub kind: String,
    /// a built executable to use instead (relative to the folder)
    pub suggestion: Option<String>,
    pub exe_info: Map<String, Value>,
    pub notes: Vec<String>,
    pub inferred_prefix: Option<String>,
    pub capability_evidence: Map<String, Value>,
    pub overridden: bool,
}

impl Detection {
    fn new(profile: Profile, kind: &str) -> Self {
        Detection { profile, score: 0, exe: None, version: Map::new(), evidence: vec![], alternatives: vec![], content: 0, confidence: "none".into(),
            missed: vec![], kind: kind.into(), suggestion: None, exe_info: Map::new(), notes: vec![], inferred_prefix: None,
            capability_evidence: Map::new(), overridden: false }
    }

    /// What a run records about the detection (run.json and the report).
    pub fn record(&self) -> Value {
        let mut exe = Map::new();
        exe.insert("name".into(), self.exe.as_ref().map(|e| json!(base(e))).unwrap_or(Value::Null));
        exe.extend(self.exe_info.clone());
        json!({"profile": self.profile.id, "status": self.profile.status, "score": self.score, "content": self.content,
               "confidence": self.confidence, "kind": self.kind, "evidence": self.evidence, "missed": self.missed,
               "alternatives": self.alternatives, "notes": self.notes, "inferred_prefix": self.inferred_prefix,
               "capability_evidence": self.capability_evidence, "override": self.overridden, "exe": exe, "version": self.version})
    }
}

fn base(rel: &str) -> &str {
    rel.rsplit('/').next().unwrap_or(rel)
}

fn parent(rel: &str) -> &str {
    rel.rsplit_once('/').map(|x| x.0).unwrap_or("")
}

/// Upper-case prefixes P for which both `P_KEYS_FILE` and `P_DATA_DIR` occur in the bytes.
pub fn env_prefixes(data: &[u8]) -> Vec<String> {
    let re = regex::bytes::Regex::new(r"([A-Z0-9]{3,24})_KEYS_FILE").unwrap();
    let mut out = std::collections::BTreeSet::new();
    let contains = |needle: &[u8]| data.windows(needle.len()).any(|w| w == needle);
    let mut pos = 0;
    while let Some(m) = re.captures_at(data, pos) {
        let whole = m.get(0).unwrap();
        let run = m.get(1).unwrap().as_bytes();
        for i in 0..run.len().saturating_sub(2) {
            let cand = &run[i..];
            if cand.len() > 12 || !cand[0].is_ascii_alphabetic() {
                continue;
            }
            let mut c = cand.to_vec();
            c.extend_from_slice(b"_DATA_DIR");
            if contains(&c) {
                out.insert(String::from_utf8_lossy(cand).into_owned());
                break;
            }
        }
        pos = whole.end();
    }
    out.into_iter().collect()
}

fn all_needles(profiles: &[Profile]) -> Vec<String> {
    let mut out = std::collections::BTreeSet::new();
    for p in profiles {
        for k in p.detect().get("exe_strings").and_then(|v| v.as_object()).into_iter().flatten().map(|(k, _)| k) {
            out.insert(k.clone());
        }
        for v in p.data.get("capability_evidence").and_then(|v| v.as_object()).into_iter().flatten().map(|(_, v)| v) {
            out.insert(py_str(v));
        }
    }
    out.into_iter().collect()
}

fn detectable(src: &Source) -> Result<Vec<Profile>> {
    Ok(distinct_profiles(src)?.into_iter().filter(|p| p.status != "fallback" && p.status != "generic").collect())
}

/// The strings to look for in an executable whose env prefixes are `prefixes` (from [`env_prefixes`]).
pub fn needles(prefixes: &[String], src: &Source) -> Result<Vec<String>> {
    let profiles = detectable(src)?;
    let mut n = all_needles(&profiles);
    for p in prefixes {
        if let Some(inf) = infer_fork(p, "x.exe", src) {
            n.extend(all_needles(&[inf]));
        }
    }
    n.sort();
    n.dedup();
    Ok(n)
}

/// The subset of `needles` present in `data` (plain byte search).
pub fn scan(data: &[u8], needles: &[String]) -> Vec<String> {
    needles.iter().filter(|n| !n.is_empty() && data.windows(n.len()).any(|w| w == n.as_bytes())).cloned().collect()
}

struct Tree<'a> {
    entries: &'a [Entry],
}

impl Tree<'_> {
    fn get(&self, rel: &str) -> Option<&Entry> {
        let rel = rel.trim_end_matches('/');
        self.entries.iter().find(|e| e.rel == rel)
    }
    fn exists(&self, rel: &str) -> bool {
        self.get(rel).is_some()
    }
    fn is_file(&self, rel: &str) -> bool {
        self.get(rel).map(|e| !e.dir).unwrap_or(false)
    }
    fn is_dir(&self, rel: &str) -> bool {
        self.get(rel).map(|e| e.dir).unwrap_or(false)
    }
    fn children(&self, dir: &str) -> Vec<&Entry> {
        self.entries.iter().filter(|e| parent(&e.rel) == dir).collect()
    }
}

/// A build-helper or test binary (target/*/deps, build-script outputs, examples), not the layer.
pub fn is_helper(path_parts: &[String]) -> bool {
    let parts: Vec<String> = path_parts.iter().map(|p| p.to_lowercase()).collect();
    if let Some(i) = parts.iter().position(|p| p == "target") {
        let after = &parts[i + 1..parts.len().saturating_sub(1).max(i + 1)];
        return after.iter().skip(1).any(|p| HELPER_DIRS.contains(&p.as_str())) || after.first().map(|p| HELPER_DIRS.contains(&p.as_str())).unwrap_or(false);
    }
    false
}

fn helper_rel(folder_parts: &[String], rel: &str) -> bool {
    let mut p = folder_parts.to_vec();
    p.extend(rel.split('/').map(String::from));
    is_helper(&p)
}

fn is_source_tree(t: &Tree) -> bool {
    SOURCE_MARKERS.iter().any(|m| t.exists(m))
}

fn built_candidates(t: &Tree, names: &[String], folder_parts: &[String]) -> Vec<String> {
    let mut dirs: Vec<String> = vec![];
    for e in t.entries.iter().filter(|e| e.dir) {
        let parts: Vec<&str> = e.rel.split('/').collect();
        let ok = match parts.as_slice() {
            ["target", _] | ["target", _, _] | ["build"] | ["build", _] => true,
            [_, "target", _] => true,
            _ => false,
        };
        if ok {
            dirs.push(e.rel.clone());
        }
    }
    let mut out: Vec<&Entry> = vec![];
    for d in &dirs {
        for f in t.children(d) {
            if !f.dir && names.contains(&base(&f.rel).to_lowercase()) && !helper_rel(folder_parts, &f.rel) && !out.iter().any(|x| x.rel == f.rel) {
                out.push(f);
            }
        }
    }
    let key = |e: &Entry| {
        let parts: Vec<&str> = e.rel.split('/').collect();
        let n = parts.len();
        let rel_is = n >= 3 && parts[n - 2].eq_ignore_ascii_case("release") && parts[n - 3].eq_ignore_ascii_case("target");
        (rel_is, e.mtime)
    };
    out.sort_by(|a, b| key(b).partial_cmp(&key(a)).unwrap());
    out.into_iter().map(|e| e.rel.clone()).collect()
}

fn find_exe(t: &Tree, names: &[String], extra: &[String], folder_parts: &[String]) -> Option<String> {
    let lower: Vec<String> = names.iter().map(|n| n.to_lowercase()).collect();
    let mut dirs = vec![String::new()];
    dirs.extend(extra.iter().cloned());
    for d in dirs {
        if let Some(f) = t.children(&d).into_iter().find(|f| !f.dir && lower.contains(&base(&f.rel).to_lowercase())) {
            return Some(f.rel.clone());
        }
    }
    built_candidates(t, &lower, folder_parts).into_iter().next()
}

fn strs(v: Option<&Value>) -> Vec<String> {
    v.and_then(|a| a.as_array()).into_iter().flatten().map(py_str).collect()
}

fn source_points(det: &Value, src: &Tree, texts: &BTreeMap<String, String>) -> (i64, Vec<String>) {
    let (mut pts, mut ev) = (0i64, vec![]);
    for c in strs(det.get("cargo_crates")) {
        if src.is_file(&format!("crates/{c}/Cargo.toml")) {
            pts += 1;
            ev.push(format!("crate {c}"));
        }
    }
    for rel in strs(det.get("files")) {
        if src.exists(&rel) {
            pts += 1;
            ev.push(format!("has {rel}"));
        }
    }
    for rel in strs(det.get("absent_files")) {
        if src.exists(&rel) {
            pts -= 2;
            ev.push(format!("has {rel} (another lineage)"));
        }
    }
    let tree = src.is_file("Cargo.toml") || src.is_dir("crates");
    if tree {
        for rel in strs(det.get("lacks")) {
            if !src.exists(&rel) {
                pts += 1;
                ev.push(format!("source tree without {rel}"));
            }
        }
        // the source counterpart of exe_strings_required: a variant defined by one feature file
        for rel in strs(det.get("files_required")) {
            if !src.exists(&rel) {
                pts -= 3;
                ev.push(format!("source tree without {rel} (required by this profile)"));
            }
        }
    }
    for (name, marker) in det.get("text_markers").and_then(|v| v.as_object()).into_iter().flatten() {
        let m = py_str(marker);
        if src.is_file(name) && texts.get(name).map(|t| t.len() < 4 << 20 && t.contains(&m)).unwrap_or(false) {
            pts += 1;
            ev.push(format!("{name} mentions {m}"));
        }
    }
    (pts, ev)
}

struct Scored {
    total: i64,
    content: i64,
    priority: i64,
    profile: Profile,
    exe: Option<String>,
    ev: Vec<String>,
    missed: Vec<String>,
}

fn score(p: &Profile, t: &Tree, exe: Option<String>, found: Option<&[String]>, src: &Tree, texts: &BTreeMap<String, String>, folder_parts: &[String]) -> Scored {
    let det = p.detect();
    let names = strs(det.get("exe_names"));
    let lower: Vec<String> = names.iter().map(|n| n.to_lowercase()).collect();
    let exe = if exe.is_none() && !names.is_empty() { find_exe(t, &names, &strs(det.get("exe_dirs")), folder_parts) } else { exe };
    let (mut ev, mut missed, mut total, mut content) = (vec![], vec![], 0i64, 0i64);
    if let Some(e) = &exe {
        if lower.contains(&base(e).to_lowercase()) {
            total += 1;
            ev.push(format!("executable named {}", base(e)));
        }
    }
    if let Some(found) = found {
        for (s, w) in det.get("exe_strings").and_then(|v| v.as_object()).into_iter().flatten() {
            let w = w.as_i64().unwrap_or(0);
            if found.contains(s) {
                content += w;
                ev.push(format!("exe {} {s}", if w > 0 { "contains" } else { "contains (against)" }));
            } else if w > 0 {
                missed.push(format!("exe string {s}"));
            }
        }
        for s in strs(det.get("exe_strings_required")) {
            if !found.contains(&s) {
                content -= 3;
                ev.push(format!("exe lacks {s} (required by this profile)"));
            }
        }
    }
    let (pts, sev) = source_points(det, src, texts);
    content += pts;
    ev.extend(sev);
    Scored { total: total + content, content, priority: det.get("priority").and_then(|v| v.as_i64()).unwrap_or(0), profile: p.clone(), exe, ev, missed }
}

fn with_capability_evidence(p: &Profile, found: Option<&[String]>) -> (Profile, Map<String, Value>, Vec<String>) {
    let Some(req) = p.data.get("capability_evidence").and_then(|v| v.as_object()).filter(|o| !o.is_empty()) else {
        return (p.clone(), Map::new(), vec![]);
    };
    let (mut status, mut notes) = (Map::new(), vec![]);
    let mut caps = p.capabilities().as_object().cloned().unwrap_or_default();
    let orig = caps.clone();
    for (cap, s) in req {
        let s = py_str(s);
        match found {
            None => { status.insert(cap.clone(), json!("not checked")); }
            Some(f) if f.contains(&s) => { status.insert(cap.clone(), json!("found")); }
            Some(_) => {
                status.insert(cap.clone(), json!("missing"));
                if caps.get(cap).map(truthy).unwrap_or(false) {
                    caps.insert(cap.clone(), json!(""));
                    notes.push(format!("{cap} disabled: the executable does not contain {s}"));
                }
            }
        }
    }
    if caps == orig {
        return (p.clone(), status, notes);
    }
    let mut q = p.clone();
    q.data["capabilities"] = Value::Object(caps);
    (q, status, notes)
}

/// Identify the layer family from extracted clues. Static only.
pub fn detect(c: &Clues, src: &Source) -> Result<Detection> {
    let mut profiles = detectable(src)?;
    let all_names: Vec<String> = profiles.iter().flat_map(|p| strs(p.detect().get("exe_names"))).map(|n| n.to_lowercase()).collect();
    let unknown = get_profile("unknown", src)?;
    if !c.exists {
        let mut d = Detection::new(unknown, "missing");
        d.evidence = vec!["the path does not exist".into()];
        return Ok(d);
    }
    let folder_parts: Vec<String> = c.folder.split(['/', '\\']).filter(|s| !s.is_empty()).map(String::from).collect();
    let t = Tree { entries: &c.entries };
    let (mut kind, mut suggestion, mut exe) = ("build".to_string(), None::<String>, None::<String>);
    if c.is_file {
        exe = Some(c.name.clone());
        if helper_rel(&folder_parts, &c.name) {
            kind = "helper".into();
        }
    }
    let use_parent = (c.is_file || !is_source_tree(&t)) && c.source_up.is_some();
    let src_tree = if use_parent { Tree { entries: &c.source_entries } } else { Tree { entries: &c.entries } };
    if !c.is_file {
        let top: Vec<&Entry> = t.children("").into_iter().filter(|e| !e.dir && e.rel.to_lowercase().ends_with(".exe")).collect();
        let top_layer: Vec<&&Entry> = top.iter().filter(|e| all_names.contains(&e.rel.to_lowercase())).collect();
        if let Some(e) = top_layer.first() {
            exe = Some(e.rel.clone());
        } else if is_source_tree(&t) {
            kind = "source".into();
            if let Some(b) = built_candidates(&t, &all_names, &folder_parts).into_iter().next() {
                suggestion = Some(b.clone());
                exe = Some(b);
            }
        } else if let Some(e) = top.first() {
            exe = Some(e.rel.clone());
        } else {
            kind = "no-exe".into();
            suggestion = built_candidates(&t, &all_names, &folder_parts).into_iter().next();
        }
    }
    let xc = exe.as_ref().and_then(|e| c.exes.get(e));
    let readable = xc.map(|x| x.found.is_some()).unwrap_or(false);
    let mut found: Option<Vec<String>> = xc.and_then(|x| x.found.clone());
    let mut inferred: Option<Profile> = None;
    if let (Some(x), Some(e)) = (xc.filter(|_| readable), &exe) {
        let known: Vec<String> = profiles.iter().map(|p| p.data.get("prefix").map(py_str).unwrap_or_default().to_uppercase()).collect();
        // env_prefixes already requires <P>_DATA_DIR in the bytes
        if let Some(pf) = x.env_prefixes.iter().find(|p| !known.contains(p)) {
            if let Some(inf) = infer_fork(pf, base(e), src) {
                profiles.push(inf.clone());
                inferred = Some(inf);
            }
        }
        if found.is_none() {
            found = Some(vec![]);
        }
    }
    let found_ref = found.as_deref();
    let mut scored: Vec<Scored> = vec![];
    for p in &profiles {
        let names: Vec<String> = strs(p.detect().get("exe_names")).iter().map(|n| n.to_lowercase()).collect();
        let is_inf = inferred.as_ref().map(|i| i.id == p.id).unwrap_or(false);
        if let Some(e) = &exe {
            if !names.is_empty() && !names.contains(&base(e).to_lowercase()) && !is_inf {
                continue;
            }
        }
        let pass_exe = exe.clone().filter(|e| names.is_empty() || names.contains(&base(e).to_lowercase()));
        let s = score(p, &t, pass_exe, found_ref, &src_tree, &c.texts, &folder_parts);
        if s.exe.is_none() && !names.is_empty() && s.content < 3 {
            continue;
        }
        if s.total >= 1 && (s.exe.is_some() || s.content >= 3) {
            scored.push(s);
        }
    }
    // Python's sort(reverse=True) is stable: equal keys keep their order
    scored.sort_by(|a, b| (b.total, b.priority).cmp(&(a.total, a.priority)));
    let mut d;
    if scored.is_empty() {
        let k = if ["source", "no-exe", "helper"].contains(&kind.as_str()) { kind.clone() } else if exe.is_some() { "unrelated".into() } else { "no-exe".into() };
        d = Detection::new(unknown, &k);
        d.exe = exe.clone();
        d.suggestion = suggestion.clone();
        d.evidence = vec!["no profile matched".into()];
    } else {
        let top = &scored[0];
        let (p, cap_ev, cap_notes) = with_capability_evidence(&top.profile, found_ref);
        d = Detection::new(p.clone(), &kind);
        d.score = top.total;
        d.exe = top.exe.clone();
        d.evidence = top.ev.clone();
        d.content = top.content;
        d.missed = top.missed.clone();
        d.suggestion = suggestion.clone();
        d.capability_evidence = cap_ev;
        d.notes = cap_notes;
        d.inferred_prefix = if p.id.starts_with("inferred-") { p.data.get("prefix").map(py_str) } else { None };
        let close: Vec<&Scored> = scored[1..].iter().filter(|s| s.total >= top.total - 2).collect();
        d.alternatives = close.iter().map(|s| s.profile.id.clone()).collect();
        let need = p.detect().get("confident").and_then(|v| v.as_i64()).unwrap_or(CONFIDENT);
        if found_ref.is_none() {
            d.confidence = if top.content >= 3 { "low".into() } else { "name-only".into() };
            if exe.is_some() && !readable {
                d.notes.push("the executable could not be read (empty or too large): name and folder clues only".into());
            }
        } else if top.content <= 0 {
            d.confidence = "name-only".into();
        } else if top.content >= need && !scored[1..].iter().any(|s| s.content > top.content - MARGIN) {
            d.confidence = "high".into();
        } else {
            d.confidence = "low".into();
        }
        let against: Vec<String> = top.ev.iter().filter_map(|e| e.strip_prefix("exe contains (against) ").map(String::from)).collect();
        if (!close.is_empty() || !against.is_empty()) && d.confidence == "high" {
            d.confidence = "low".into();
        }
        if !close.is_empty() {
            d.notes.push(format!("conflicting clues: also looks like {}", close.iter().map(|s| s.profile.id.clone()).collect::<Vec<_>>().join(", ")));
        }
        if !against.is_empty() {
            d.notes.push(format!("conflicting clues: the executable also contains {}", against.join(", ")));
        }
        if kind == "build" {
            if let Some(pe) = &top.exe {
                let rt = strs(p.detect().get("runtime_files"));
                let dir = parent(pe);
                let gone: Vec<String> = rt.into_iter().filter(|r| !t.exists(&if dir.is_empty() { r.clone() } else { format!("{dir}/{r}") })).collect();
                if !gone.is_empty() {
                    d.kind = "incomplete".into();
                    d.notes.push(format!("incomplete build: missing {}", gone.join(", ")));
                }
            }
        }
    }
    if let Some(x) = d.exe.as_ref().and_then(|e| c.exes.get(e)).filter(|x| x.found.is_some()) {
        if x.bytes > 0 {
            d.exe_info.insert("bytes".into(), json!(x.bytes));
        }
        if let Some(p) = x.pdb.as_ref().filter(|s| !s.is_empty()) {
            d.exe_info.insert("pdb".into(), json!(p));
        }
        if let Some(v) = x.version_resource.as_ref().filter(|v| truthy(v)) {
            d.exe_info.insert("version_resource".into(), v.clone());
        }
    }
    if let Some(g) = &c.git {
        let mut st = Map::new();
        st.insert("commit".into(), json!(g.commit));
        st.insert("ref".into(), json!(g.ref_));
        if let (Some(e), Some(moved)) = (d.exe.as_ref().and_then(|e| t.get(e)), g.moved_s) {
            if e.mtime < moved {
                d.notes.push("the source tree's HEAD moved after this executable was built: the executable is probably not that commit".into());
                st.insert("exe_older_than_head".into(), json!(true));
            } else {
                // built after HEAD last moved: the executable can be attributed to that commit
                st.insert("exe_newer_than_head".into(), json!(true));
            }
        }
        d.version.insert("source_tree".into(), Value::Object(st));
    }
    if let Some(v) = &c.package_version {
        d.version.insert("package_version".into(), json!(v));
    }
    Ok(d)
}

/// Host facts the indicator checks against a profile's [requires].
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Host {
    /// "windows", "linux", ...
    pub platform: String,
    /// "nvidia" | "amd" | "intel"; empty when unknown
    pub gpu_vendors: Vec<String>,
}

pub fn host_problems(p: &Profile, host: &Host) -> Vec<String> {
    let req = p.data.get("requires").filter(|v| v.is_object()).cloned().unwrap_or(json!({}));
    let msg = req.get("message").filter(|m| truthy(m)).map(py_str);
    let mut out: Vec<String> = vec![];
    let os = strs(req.get("os"));
    if !os.is_empty() && !os.contains(&host.platform) {
        out.push(msg.clone().unwrap_or_else(|| format!("needs {}", os.join(" or "))));
    }
    let gv = strs(req.get("gpu_vendor"));
    if !gv.is_empty() && !host.gpu_vendors.is_empty() && !host.gpu_vendors.iter().any(|v| gv.contains(v)) {
        out.push(msg.unwrap_or_else(|| format!("needs an {} GPU", gv.join(" or ").to_uppercase())));
    }
    let mut seen = vec![];
    out.retain(|x| if seen.contains(x) { false } else { seen.push(x.clone()); true });
    out
}

/// The launcher's coloured indicator: green OK, amber PARTIAL, red UNSUPPORTED, with reasons.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Support {
    pub level: String,
    pub color: String,
    pub word: String,
    pub profile: String,
    pub title: String,
    pub reasons: Vec<String>,
    pub suggestion: Option<String>,
    pub details: Vec<String>,
}

/// `exe_sha256`: the executable's hash when the profile lists verified builds (None: not hashed).
pub fn support(d: &Detection, host: &Host, folder_display: &str, exe_sha256: Option<&str>) -> Support {
    let p = &d.profile;
    let (mut red, mut amber): (Vec<String>, Vec<String>) = (vec![], vec![]);
    let sugg = d.suggestion.as_ref().map(|s| if folder_display.is_empty() { s.clone() } else { format!("{folder_display}/{s}") });
    match d.kind.as_str() {
        "missing" => red.push("the path does not exist".into()),
        "source" => red.push(format!("This is source code, not a build{}", match &sugg { Some(s) => format!(": use {s} instead"), None => ": build it first (see the layer's README)".into() })),
        "helper" => red.push("this executable is a build helper or test binary, not the layer".into()),
        "incomplete" => red.push(d.notes.iter().find(|n| n.starts_with("incomplete build")).cloned().unwrap_or_else(|| "incomplete build".into())),
        "no-exe" => red.push(format!("no layer executable in this folder{}", sugg.as_ref().map(|s| format!(": use {s} instead")).unwrap_or_default())),
        k if k == "unrelated" || p.status == "fallback" => red.push(format!("not a known compatibility layer{}", d.exe.as_ref().map(|e| format!(" ({})", base(e))).unwrap_or_default())),
        _ => {}
    }
    if p.status == "unsupported" {
        red.push(p.data.get("reason").map(py_str).unwrap_or_else(|| "this layer cannot reach gameplay".into()));
    } else if p.status == "stub" || (p.status != "fallback" && !p.launchable()) {
        let todo = p.data.get("todo").filter(|t| truthy(t)).map(|t| format!(": {}", py_str(t))).unwrap_or_default();
        red.push(format!("recognised, but the tool cannot drive it yet{todo}"));
    }
    red.extend(host_problems(p, host));
    // a verified camera pin is a precondition of every run (the owner, 2026-12-04)
    if red.is_empty() && !p.has("camera_pin") {
        red.push("cannot pin the camera: GTAVI-Bench measures only with a pinned camera (CAMERA_NOT_PINNED)".into());
    }
    if red.is_empty() {
        if p.status == "unverified" || p.status == "generic" {
            amber.push(format!("{} profile: never validated by this tool", p.status));
        }
        if p.status == "partial" {
            amber.push("partial support".into());
        }
        if d.overridden {
            amber.push("profile chosen by hand".into());
        }
        if d.confidence == "name-only" {
            amber.push("identified by its file name only".into());
        } else if d.confidence == "low" {
            amber.push("low-confidence detection".into());
        }
        amber.extend(d.notes.iter().filter(|n| n.starts_with("conflicting clues")).cloned());
        if let Some(pf) = &d.inferred_prefix {
            amber.push(format!("untested fork ({pf}_* switches) inferred from its strings"));
        }
        let ver = strs(p.detect().get("verified_sha256"));
        if !ver.is_empty() && d.exe.is_some() && !exe_sha256.map(|h| ver.iter().any(|v| v == h)).unwrap_or(false) {
            amber.push("untested build of this layer".into());
        }
        let fl = p.cap("frame_log").map(truthy).unwrap_or(false);
        if !fl && p.cap("frame_log_summary").map(truthy).unwrap_or(false) {
            amber.push("5 s stats only: approximate frame times".into());
        }
        if !p.has("key_file_input") {
            if p.data.pointer("/launch/self_title_press").map(truthy).unwrap_or(false) {
                amber.push("no key file: the layer presses A on the title screen itself (its own automation, unverified in game)".into());
            } else {
                amber.push("no key file: press A on the title screen yourself (or use Start test now)".into());
            }
        }
        if save_env(p).is_none() && p.status != "generic" {
            amber.push("can't place the benchmark save: this layer's save folder switch is unknown".into());
        }
    }
    let level = if !red.is_empty() { "unsupported" } else if !amber.is_empty() { "partial" } else { "ok" };
    let mut reasons: Vec<String> = vec![];
    for r in if red.is_empty() { amber } else { red } {
        if !reasons.contains(&r) {
            reasons.push(r);
        }
    }
    let mut details = capability_lines(p);
    details.extend(d.notes.iter().filter(|n| n.contains(" disabled: ")).cloned());
    Support {
        level: level.into(),
        color: match level { "ok" => "green", "partial" => "amber", _ => "red" }.into(),
        word: match level { "ok" => "OK", "partial" => "PARTIAL", _ => "UNSUPPORTED" }.into(),
        profile: p.id.clone(),
        title: p.title.clone(),
        reasons,
        suggestion: sugg,
        details,
    }
}

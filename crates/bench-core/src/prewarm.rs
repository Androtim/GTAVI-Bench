// SPDX-License-Identifier: GPL-3.0-or-later
//! Shader pre-warm before a launch (docs/DESIGN.md, "Shader pre-warm"). Pure decisions only:
//! bench-win reads the folders and copies files, the runner starts processes.
//!
//! - **Seed** a cold cache with the translator-independent pipeline list (the "book") of the same
//!   layer's most recent previous GTAVI-Bench cache. Never from the owner's own caches.
//! - **Let the layer preload** (`[prewarm] mode`):
//!   - `play-preload`: the layer's `play` preloads by itself when its book exists and no compiled
//!     pipelines do, once `omit_set` (the timed warm-up restart) is no longer sent;
//!   - `explicit-preload`: a variable (`cold_env`) asks for the preload, set only when the cache is
//!     not warm;
//!   - `commands`: `run --execute` layers get their `shaders` / `warm --used` commands run before
//!     the launch, with exactly the launch environment.
//! - **Skip the warm-up pass** when the seeded book was written by a run that finished the route.
//! - Read the layer's preload lines to show the wait with its own reason and to time it.

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// The pipeline list files a seed copies (folder `pipelines/`). They do not depend on the
/// translator: they name pipelines by the title's own shader hashes and states.
pub const PIPELINES: &str = "pipelines";
pub const SEED_FILES: [&str; 5] = ["known-pipelines.bin", "known-shaders.bin", "early-pipelines.txt", "slow-pipelines.txt", "static-samplers.txt"];
/// The book itself: without it nothing is seeded.
pub const BOOK: &str = "known-pipelines.bin";
/// The pipelines the route used, in first-use order.
pub const EARLY: &str = "early-pipelines.txt";
/// Where a seed records its provenance (cache root).
pub const SEED_RECORD: &str = ".gtavi-bench-seed.json";
pub const SEED_SCHEMA: &str = "gtavi-bench/cache-seed/1";
/// A route's used list below this many lines is not taken as covering the route.
pub const USED_LIST_MIN: u64 = 1000;

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum Mode {
    PlayPreload,
    ExplicitPreload,
    Commands,
}

/// One command run before the launch: the layer executable with these arguments.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Command {
    pub name: String,
    /// arguments after the executable; `{game_dir}`, `{game_exe}`, `{cache}`, `{run}`, `{home}` expanded by the runner
    pub args: Vec<String>,
    /// only when the cache holds a book (`warm --used` has nothing to warm without one)
    pub needs_book: bool,
}

/// A profile's `[prewarm]` table.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Spec {
    pub mode: Mode,
    /// `--set` keys no longer sent (the timed warm-up restart)
    pub omit_set: Vec<String>,
    /// `--set` pairs added
    pub set: Vec<(String, String)>,
    /// environment pairs added only when the cache is not warm
    pub cold_env: Vec<(String, String)>,
    pub commands: Vec<Command>,
    /// seed a cold cache's book from the same layer's previous Bench cache (default true)
    pub seed: bool,
    /// also copy `shaders/` when the source's translator matches this executable (default true)
    pub seed_shaders: bool,
    /// the layer executable must contain this text for `play-preload` (otherwise the old behaviour)
    pub requires_exe_string: Option<String>,
}

fn pairs(v: Option<&Value>) -> Vec<(String, String)> {
    v.and_then(|o| o.as_object()).into_iter().flatten().map(|(k, v)| (k.clone(), crate::pyfmt::py_str(v))).collect()
}

fn strings(v: Option<&Value>) -> Vec<String> {
    v.and_then(|a| a.as_array()).into_iter().flatten().map(crate::pyfmt::py_str).collect()
}

impl Spec {
    /// The profile's `[prewarm]` table (prefix placeholders already substituted), None without one
    /// or with an unknown mode.
    pub fn from_profile(data: &Value) -> Option<Spec> {
        let t = data.get("prewarm")?;
        let mode: Mode = serde_json::from_value(t.get("mode")?.clone()).ok()?;
        let commands = t.get("commands").and_then(|a| a.as_array()).into_iter().flatten().filter_map(|c| {
            Some(Command {
                name: c.get("name").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                args: strings(c.get("args")),
                needs_book: c.get("needs_book").and_then(|v| v.as_bool()).unwrap_or(false),
            }).filter(|c| !c.args.is_empty())
        }).collect();
        Some(Spec {
            mode,
            omit_set: strings(t.get("omit_set")),
            set: pairs(t.get("set")),
            cold_env: pairs(t.get("cold_env")),
            commands,
            seed: t.get("seed").and_then(|v| v.as_bool()).unwrap_or(true),
            seed_shaders: t.get("seed_shaders").and_then(|v| v.as_bool()).unwrap_or(true),
            requires_exe_string: t.get("requires_exe_string").and_then(|v| v.as_str()).filter(|s| !s.is_empty()).map(String::from),
        })
    }
}

/// The launch after the pre-warm adjustments, with what changed (for the run's events).
/// `cache_warm`: the cache was warm before the run (then the launch is left exactly as before: a
/// layer whose first start of a new executable preloads would otherwise preload into a warm
/// cache); `gate_ok`: `requires_exe_string` was found (or none is asked).
pub fn adjust_launch(argv: &mut Vec<String>, env: &mut indexmap::IndexMap<String, String>, set_flag: Option<&str>, spec: &Spec,
                     cache_warm: bool, gate_ok: bool) -> Value {
    let mut omitted = vec![];
    let mut added_set = vec![];
    let mut added_env = vec![];
    if !gate_ok {
        return json!({"applied": false, "why": "the layer executable lacks the text this pre-warm needs: old behaviour kept",
                      "omitted_set": [], "added_set": [], "added_env": []});
    }
    if cache_warm {
        return json!({"applied": false, "why": "the shader cache is warm: launch unchanged",
                      "omitted_set": [], "added_set": [], "added_env": []});
    }
    if spec.mode == Mode::PlayPreload {
        for key in &spec.omit_set {
            let pfx = format!("{key}=");
            let mut i = 0;
            while i < argv.len() {
                if argv[i].starts_with(&pfx) {
                    omitted.push(argv[i].clone());
                    let flag_before = i > 0 && set_flag.map(|f| argv[i - 1] == f).unwrap_or(false);
                    argv.remove(i);
                    if flag_before {
                        argv.remove(i - 1);
                        i -= 1;
                    }
                } else {
                    i += 1;
                }
            }
        }
    }
    for (k, v) in &spec.set {
        if let Some(f) = set_flag {
            argv.push(f.to_string());
        }
        argv.push(format!("{k}={v}"));
        added_set.push(format!("{k}={v}"));
    }
    for (k, v) in &spec.cold_env {
        env.insert(k.clone(), v.clone());
        added_env.push(format!("{k}={v}"));
    }
    json!({"applied": true, "omitted_set": omitted, "added_set": added_set, "added_env": added_env})
}

// ---- translator rule (F) -------------------------------------------------------------------

/// Every run of exactly 64 lowercase hex characters (ASCII) in `data`, deduplicated and sorted.
/// The VIctory family embeds its translator id (a BLAKE3 of the shader translator's sources) as one.
pub fn hex64_tokens(data: &[u8]) -> Vec<String> {
    let mut out = std::collections::BTreeSet::new();
    let is_hex = |b: u8| b.is_ascii_digit() || (b'a'..=b'f').contains(&b);
    let mut i = 0;
    while i < data.len() {
        if is_hex(data[i]) {
            let s = i;
            while i < data.len() && is_hex(data[i]) {
                i += 1;
            }
            if i - s == 64 {
                out.insert(String::from_utf8_lossy(&data[s..i]).into_owned());
            }
        } else {
            i += 1;
        }
    }
    out.into_iter().collect()
}

/// The translator id of a `translator.txt` ("<64 hex> <format>"), if well formed.
pub fn translator_id(text: &str) -> Option<String> {
    let id = text.split_whitespace().next()?.to_ascii_lowercase();
    (id.len() == 64 && id.bytes().all(|b| b.is_ascii_hexdigit())).then_some(id)
}

/// Do the cache's translated shaders fit this executable? "match" | "mismatch" | "unknown".
/// `cache_translator`: the cache's `translator.txt` id; `stamp_tokens`: the 64-hex tokens of the
/// executable that last wrote the cache (its stamp); `exe_tokens`: those of this executable.
/// A token set match is only taken when both sets are non-empty and equal: a different translator
/// changes its id, so equal sets mean the same translator (other 64-hex literals do not vary).
pub fn translator_match(cache_translator: Option<&str>, stamp_tokens: Option<&[String]>, exe_tokens: Option<&[String]>) -> &'static str {
    let Some(exe) = exe_tokens.filter(|t| !t.is_empty()) else { return "unknown" };
    if let Some(id) = cache_translator {
        return if exe.iter().any(|t| t == id) { "match" } else { "mismatch" };
    }
    match stamp_tokens.filter(|t| !t.is_empty()) {
        Some(st) => if st == exe { "match" } else { "mismatch" },
        None => "unknown",
    }
}

/// F: a cache classified stale only because another layer executable made it stays warm when its
/// translator matches. Anything else (other settings, no compiled pipelines, a missing warm mark
/// with no stamp) keeps the classification. Returns the (possibly) changed state.
pub fn apply_translator_rule(state: &Value, translator: &str) -> Value {
    let mut s = state.clone();
    s["evidence"]["translator_match"] = json!(translator);
    if s["state"] != "stale" || translator != "match" {
        return s;
    }
    let ev = &s["evidence"];
    let notes: Vec<String> = ev["notes"].as_array().into_iter().flatten().filter_map(|n| n.as_str().map(String::from)).collect();
    let only_build = ev["build_match"] == "mismatch" && ev["settings_match"] != "mismatch"
        && notes.iter().all(|n| n == "made by another layer executable" || n.starts_with("warm mark missing") || n == "unreadable harness stamp");
    let compiled = ev["layer_files"].get("compiled_pipeline_files").and_then(|v| v.as_u64()).map(|n| n > 0).unwrap_or(true);
    if !only_build || !compiled {
        return s;
    }
    let mut notes = notes;
    notes.push("made by another layer executable with the same shader translator: translated shaders and compiled pipelines kept".into());
    // a cache only seeded from the play cache so far stays partial unless that seed reads warm
    // (bench_core::playseed: the whole state copied and the route covered)
    if s["evidence"]["seeded_only"] == true && !crate::playseed::warm_from_play(&s["evidence"]["seeded_from"]) {
        let w = crate::playseed::partial_block(&s["evidence"]["seeded_from"]);
        notes.push(crate::shadercache::partial_note(&w));
        s["evidence"]["partial"] = w;
        s["state"] = json!("partial");
    } else {
        s["state"] = json!("warm");
    }
    s["evidence"]["notes"] = json!(notes);
    s
}

// ---- seed choice (A) -------------------------------------------------------------------------

/// What bench-win found about a possible seed source (a previous GTAVI-Bench cache folder).
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Candidate {
    pub dir: String,
    /// its `.gtavi-bench-cache.json`
    pub stamp: Option<Value>,
    /// sizes of the `SEED_FILES` present (name, bytes)
    pub files: Vec<(String, u64)>,
    /// lines of `early-pipelines.txt`
    pub early_lines: u64,
    pub has_shaders_dir: bool,
    /// its `translator.txt` id
    pub translator: Option<String>,
}

/// The cache to seed.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Target {
    pub dir: String,
    pub profile: String,
    /// the target already has a book (nothing is seeded over it)
    pub has_book: bool,
    /// folders never read from: the owner's own caches (`%LOCALAPPDATA%\victory`, owner layer homes)
    pub owner_roots: Vec<String>,
}

fn norm(p: &str) -> String {
    p.replace('\\', "/").trim_end_matches('/').to_ascii_lowercase()
}

fn under(p: &str, root: &str) -> bool {
    let (p, r) = (norm(p), norm(root));
    !r.is_empty() && (p == r || p.starts_with(&format!("{r}/")))
}

/// The seed to copy, or None with every candidate's reason. The newest stamp of the same profile
/// wins; ties go to the longer used list.
pub fn choose_seed(target: &Target, cands: &[Candidate]) -> (Option<usize>, Value) {
    let mut rejected = vec![];
    let mut ok: Vec<usize> = vec![];
    if target.has_book {
        return (None, json!({"chosen": null, "why": "the cache already has its own pipeline book: nothing seeded over it", "rejected": []}));
    }
    for (i, c) in cands.iter().enumerate() {
        let why = if norm(&c.dir) == norm(&target.dir) {
            Some("the cache itself".to_string())
        } else if let Some(r) = target.owner_roots.iter().find(|r| under(&c.dir, r)) {
            Some(format!("the owner's own cache ({r}): never read"))
        } else if norm(&c.dir).contains("gtavi-owner-layers") {
            Some("an owner layer folder: never read".into())
        } else if c.stamp.as_ref().and_then(|s| s.get("schema")).and_then(|v| v.as_str()) != Some(crate::shadercache::STAMP_SCHEMA) {
            Some("no GTAVI-Bench stamp: not a Bench cache".into())
        } else if c.stamp.as_ref().and_then(|s| s.get("profile")).and_then(|v| v.as_str()) != Some(target.profile.as_str()) {
            Some(format!("made by another profile ({})", c.stamp.as_ref().and_then(|s| s.get("profile")).map(crate::pyfmt::py_str).unwrap_or_default()))
        } else if !c.files.iter().any(|(n, b)| n == BOOK && *b > 0) {
            Some("no pipeline book".into())
        } else {
            None
        };
        match why {
            Some(w) => rejected.push(json!({"dir": c.dir, "why": w})),
            None => ok.push(i),
        }
    }
    let written = |i: &usize| cands[*i].stamp.as_ref().and_then(|s| s.get("written_utc")).and_then(|v| v.as_str()).unwrap_or("").to_string();
    ok.sort_by(|a, b| written(b).cmp(&written(a)).then(cands[*b].early_lines.cmp(&cands[*a].early_lines)));
    let chosen = ok.first().copied();
    for i in ok.iter().skip(1) {
        rejected.push(json!({"dir": cands[*i].dir, "why": "an older or shorter list of the same profile"}));
    }
    let rec = match chosen {
        Some(i) => json!({"chosen": cands[i].dir, "written_utc": written(&i), "early_lines": cands[i].early_lines,
                          "book": cands[i].stamp.as_ref().and_then(|s| s.get("book")).cloned().unwrap_or(Value::Null), "rejected": rejected}),
        None => json!({"chosen": null, "why": "no previous GTAVI-Bench cache of this profile with a pipeline book", "rejected": rejected}),
    };
    (chosen, rec)
}

/// The files a seed copies from `c` (relative paths), and whether `shaders/` goes too.
pub fn seed_files(c: &Candidate, spec: &Spec, translator: &str) -> (Vec<String>, bool) {
    let files = SEED_FILES.iter().filter(|n| c.files.iter().any(|(m, b)| m == *n && *b > 0)).map(|n| format!("{PIPELINES}/{n}")).collect();
    (files, spec.seed_shaders && c.has_shaders_dir && translator == "match")
}

/// The provenance a seed leaves next to the book (`SEED_RECORD`).
pub fn seed_record(c: &Candidate, files: &[String], shaders: bool, when_utc: &str) -> Value {
    json!({"schema": SEED_SCHEMA, "seeded_utc": when_utc, "from": c.dir, "files": files, "shaders": shaders,
           "early_lines": c.early_lines,
           "source_stamp": c.stamp.as_ref().map(|s| json!({"profile": s.get("profile"), "layer_exe_sha256": s.get("layer_exe_sha256"),
                                                           "written_utc": s.get("written_utc"), "book": s.get("book")}))})
}

/// The `book` block a stamp carries after a run: where its pipeline list came from.
pub fn book_provenance(route_complete: bool, game_exe_sha256: Option<&str>, early_lines: Option<u64>, warmup_pass: bool,
                       run_folder: &str, seeded_from: Option<&str>) -> Value {
    json!({"route_complete": route_complete, "game_exe_sha256": game_exe_sha256, "early_lines": early_lines,
           "warmup_pass": warmup_pass, "run_folder": run_folder, "seeded_from": seeded_from})
}

/// B: does a book with this provenance cover the route, so the warm-up pass can be skipped?
pub fn covers_route(book: &Value, game_exe_sha256: Option<&str>) -> (bool, String) {
    if book.get("route_complete").and_then(|v| v.as_bool()) != Some(true) {
        return (false, "the list was not written by a run that finished the route".into());
    }
    match (book.get("game_exe_sha256").and_then(|v| v.as_str()), game_exe_sha256) {
        (Some(a), Some(b)) if !a.eq_ignore_ascii_case(b) => return (false, "written for another game executable".into()),
        (None, _) | (_, None) => return (false, "game executable of the list unknown".into()),
        _ => {}
    }
    match book.get("early_lines").and_then(|v| v.as_u64()) {
        Some(n) if n >= USED_LIST_MIN => (true, format!("written by a run that finished the route ({n} pipelines used)")),
        Some(n) => (false, format!("used list too short ({n} pipelines, under {USED_LIST_MIN})")),
        None => (false, "used list length unknown".into()),
    }
}

/// The `shaders` command is pointless when the cache already holds every shader the game
/// translates, written by this translator: `files` counted in the shader folders against the
/// game's translatable total. Returns why it is skipped (None: run it).
pub fn skip_shaders_command(files: u64, translatable: u64, translator: &str) -> Option<String> {
    if translatable == 0 || files < translatable {
        return None;
    }
    if translator != "match" {
        return None;
    }
    Some(format!("the cache already holds {files} shader files (the game has {translatable} to translate) from this layer's translator"))
}

// ---- the preload's progress, from the layer's lines -------------------------------------------

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum Phase {
    Translate,
    Warm,
    Library,
}

const WEIGHTS: [(Phase, f64); 3] = [(Phase::Translate, 0.45), (Phase::Warm, 0.45), (Phase::Library, 0.10)];

struct Patterns {
    translate: Regex,
    translate_done: Regex,
    translate_count: Regex,
    warm_plan: Regex,
    warm: Regex,
    warm_done: Regex,
    library: Regex,
    library_done: Regex,
    done: Regex,
}

fn patterns() -> &'static Patterns {
    static P: std::sync::OnceLock<Patterns> = std::sync::OnceLock::new();
    P.get_or_init(|| Patterns {
        translate: Regex::new(r"(\d+) shaders in the cache, file (\d+) of (\d+) \((\d+(?:\.\d+)?) %").unwrap(),
        translate_done: Regex::new(r"(\d+) shaders in the cache, (\d+) do not translate, (\d+(?:\.\d+)?) s").unwrap(),
        // a layer that counts without a total ("12000 shaders in the cache, 31 s", every 1000 shaders)
        translate_count: Regex::new(r"(\d+) shaders in the cache, (\d+(?:\.\d+)?) s\b").unwrap(),
        warm_plan: Regex::new(r"(\d+) pipelines known, (\d+) to warm").unwrap(),
        warm: Regex::new(r"(\d+) of (\d+), (\d+(?:\.\d+)?) s").unwrap(),
        warm_done: Regex::new(r"(\d+) made in (\d+(?:\.\d+)?) s").unwrap(),
        library: Regex::new(r"(\d+) of (\d+) in the library").unwrap(),
        library_done: Regex::new(r"(\d+) of (\d+) in the pipeline library in (\d+(?:\.\d+)?) s").unwrap(),
        done: Regex::new(r"Shaders preloaded in (\d+(?:\.\d+)?) min").unwrap(),
    })
}

/// Follows a preload through the layer's console lines (`play`'s own preload, or the `shaders` and
/// `warm` commands). Times are seconds on the caller's clock.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct PreloadWatch {
    pub started_s: Option<f64>,
    pub phase: Option<Phase>,
    /// per phase: fraction done (0..1)
    pub done: [f64; 3],
    pub shaders: Option<u64>,
    /// A translate line gave a percentage: the translation's total is known.
    #[serde(default)]
    pub translate_pct_seen: bool,
    /// What this game build is known to hold (its total) and how this layer ran before; set by the
    /// caller before the lines are fed.
    #[serde(default)]
    pub expect: Option<crate::shadertotals::Expect>,
    /// When the command started on the caller's clock (the layer prints nothing while it walks the
    /// game folder: its first count comes late); `started_s` is the first line otherwise.
    #[serde(default)]
    pub origin_s: Option<f64>,
    /// Files in the cache's shader folders, counted by the caller (the layer prints nothing for a
    /// minute or more while it reads the game): the count now, and the count when the command began.
    #[serde(default)]
    pub files: Option<u64>,
    #[serde(default)]
    pub files_base: Option<u64>,
    /// (layer seconds, shaders counted) as printed, for the next run's ETA.
    #[serde(default)]
    pub curve: Vec<(f64, u64)>,
    /// When the latest count line came (caller's clock).
    #[serde(default)]
    pub last_count_s: Option<f64>,
    pub shaders_untranslated: Option<u64>,
    pub translate_s: Option<f64>,
    pub pipelines_to_warm: Option<u64>,
    pub pipelines_made: Option<u64>,
    pub warm_s: Option<f64>,
    pub library_s: Option<f64>,
    /// "ok" | "stopped" | "did_not_start" | "exited" once over
    pub outcome: Option<String>,
    pub ended_s: Option<f64>,
    pub last_line: String,
}

fn idx(p: Phase) -> usize {
    WEIGHTS.iter().position(|(q, _)| *q == p).unwrap()
}

impl PreloadWatch {
    /// Feeds one console line; returns an event to record when the preload starts, changes phase or ends.
    pub fn feed(&mut self, line: &str, now_s: f64) -> Option<Value> {
        let p = patterns();
        let l = line.trim();
        let num = |c: &regex::Captures, i: usize| c.get(i).and_then(|m| m.as_str().parse::<f64>().ok());
        let mut ev = None;
        let start_words = l.contains("Preloading shaders") || l.contains("preloading shaders") || l.contains("has no pipelines made for this version");
        if self.started_s.is_none() && (start_words || p.translate.is_match(l) || p.translate_count.is_match(l)) {
            self.started_s = Some(now_s);
            self.phase = Some(Phase::Translate);
            ev = Some(json!({"event": "preload-start", "line": l}));
        }
        if self.started_s.is_none() || self.outcome.is_some() {
            return ev;
        }
        let set_phase = |w: &mut Self, ph: Phase| -> Option<Value> {
            if w.phase == Some(ph) {
                return None;
            }
            if let Some(prev) = w.phase {
                if idx(prev) < idx(ph) {
                    w.done[idx(prev)] = 1.0;
                }
            }
            w.phase = Some(ph);
            Some(json!({"event": "preload-phase", "phase": ph, "line": l}))
        };
        if let Some(c) = p.translate.captures(l) {
            self.done[0] = (num(&c, 4).unwrap_or(0.0) / 100.0).clamp(0.0, 1.0);
            self.shaders = num(&c, 1).map(|x| x as u64);
            self.translate_pct_seen = true;
        } else if let Some(c) = p.translate_done.captures(l) {
            self.done[0] = 1.0;
            self.shaders = num(&c, 1).map(|x| x as u64);
            self.shaders_untranslated = num(&c, 2).map(|x| x as u64);
            self.translate_s = num(&c, 3);
            if let (Some(n), Some(t)) = (self.shaders, self.translate_s) {
                self.curve.push((t, n));
            }
            ev = ev.or(Some(json!({"event": "preload-phase", "phase": "translate-done", "shaders": self.shaders, "seconds": self.translate_s})));
        } else if let Some(c) = p.translate_count.captures(l) {
            // a count with no total: the count only, no fraction
            self.shaders = num(&c, 1).map(|x| x as u64);
            self.last_count_s = Some(now_s);
            if let (Some(n), Some(t)) = (self.shaders, num(&c, 2)) {
                self.curve.push((t, n));
            }
            self.shaders = self.shaders.max(self.files);
            self.update_translate_share();
        } else if l.contains("Pipeline warm-up") {
            ev = ev.or(set_phase(self, Phase::Warm));
        } else if let Some(c) = p.warm_plan.captures(l) {
            ev = ev.or(set_phase(self, Phase::Warm));
            self.pipelines_to_warm = num(&c, 2).map(|x| x as u64);
        } else if l.contains("nothing to warm") {
            ev = ev.or(set_phase(self, Phase::Warm));
            self.done[1] = 1.0;
            self.pipelines_made = Some(0);
        } else if let Some(c) = p.library_done.captures(l) {
            ev = ev.or(set_phase(self, Phase::Library));
            self.done[2] = 1.0;
            self.library_s = num(&c, 3);
        } else if let Some(c) = p.library.captures(l) {
            ev = ev.or(set_phase(self, Phase::Library));
            if let (Some(a), Some(b)) = (num(&c, 1), num(&c, 2)) {
                self.done[2] = if b > 0.0 { (a / b).clamp(0.0, 1.0) } else { 1.0 };
            }
        } else if l.contains("into the pipeline library") {
            ev = ev.or(set_phase(self, Phase::Library));
        } else if let Some(c) = p.warm_done.captures(l) {
            self.done[1] = 1.0;
            self.pipelines_made = num(&c, 1).map(|x| x as u64);
            self.warm_s = num(&c, 2);
            ev = ev.or(Some(json!({"event": "preload-phase", "phase": "warm-done", "made": self.pipelines_made, "seconds": self.warm_s})));
        } else if let Some(c) = p.warm.captures(l) {
            if self.phase == Some(Phase::Warm) {
                if let (Some(a), Some(b)) = (num(&c, 1), num(&c, 2)) {
                    self.done[1] = if b > 0.0 { (a / b).clamp(0.0, 1.0) } else { 1.0 };
                }
            }
        } else if p.done.is_match(l) {
            return Some(self.end("ok", now_s, l));
        } else if l.contains("The preload stopped") {
            return Some(self.end("stopped", now_s, l));
        } else if l.contains("The preload did not start") {
            return Some(self.end("did_not_start", now_s, l));
        }
        self.last_line = l.chars().take(160).collect();
        ev
    }

    /// Ends the preload (its own last line, or the command's exit for `exited`).
    pub fn end(&mut self, outcome: &str, now_s: f64, line: &str) -> Value {
        if self.outcome.is_none() {
            self.outcome = Some(outcome.into());
            self.ended_s = Some(now_s);
        }
        json!({"event": "preload-end", "outcome": outcome, "seconds": self.seconds(), "line": line})
    }

    /// The preload is running (started, not over).
    pub fn active(&self) -> bool {
        self.started_s.is_some() && self.outcome.is_none()
    }

    pub fn seconds(&self) -> Option<f64> {
        Some(self.ended_s? - self.started_s?)
    }

    /// The preload gives no total (so no percentage and no time left can be told): it is still
    /// translating (or has shown nothing yet) and never printed a percentage. A layer such as
    /// hitman-v7's `shaders <game folder>` prints only "N shaders in the cache, S s".
    pub fn indeterminate(&self) -> bool {
        self.expect.is_none() && !self.translate_pct_seen && matches!(self.phase, None | Some(Phase::Translate))
    }

    /// Counting against a known total: the count is the share of the whole precompile (a layer
    /// that gives a total of its own, a percentage, is read as before).
    pub fn counting_to_total(&self) -> Option<u64> {
        if self.translate_pct_seen || !matches!(self.phase, None | Some(Phase::Translate)) {
            return None;
        }
        // the shaders that write a file (the ones that never translate leave none)
        self.expect.as_ref().map(|e| e.translatable()).filter(|t| *t > 0)
    }

    /// The caller counted the files in the cache's shader folders. Progress is the new files over
    /// the ones still to come (all of them for a cold cache); the layer's own count counts when it
    /// is higher. Never 100 % before the command ends.
    pub fn observe_files(&mut self, count: u64, now_s: f64) {
        if self.outcome.is_some() {
            return;
        }
        self.files_base.get_or_insert(count);
        if self.files.is_none_or(|f| count > f) {
            self.last_count_s = Some(now_s);
        }
        self.files = Some(count);
        if self.shaders.is_none_or(|n| count > n) && self.translate_s.is_none() {
            self.shaders = Some(count);
        }
        self.update_translate_share();
    }

    /// done[0] from the best count (files or the layer's line) against the translation's total.
    fn update_translate_share(&mut self) {
        let Some(total) = self.counting_to_total() else { return };
        if self.translate_s.is_some() {
            return;
        }
        let base = self.files_base.unwrap_or(0).min(total);
        let n = self.shaders.unwrap_or(0).max(self.files.unwrap_or(0));
        let left = total.saturating_sub(base).max(1) as f64;
        self.done[0] = (n.saturating_sub(base) as f64 / left).clamp(0.0, 0.99);
    }

    /// The total the translation reached (translated + untranslated), once its final line is in.
    pub fn translate_total(&self) -> Option<u64> {
        self.translate_s?;
        Some(self.shaders? + self.shaders_untranslated.unwrap_or(0))
    }

    /// Seconds left while counting against a known total, and whether it is only a rough estimate
    /// (no earlier curve of this layer: the rate so far, which is not linear).
    pub fn count_eta(&self, now_s: f64) -> Option<(f64, bool)> {
        let total = self.counting_to_total()?;
        if self.translate_s.is_some() {
            return Some((0.0, false));
        }
        let origin = self.origin_s.or(self.started_s)?;
        let el = (now_s - origin).max(0.0);
        let base = self.files_base.unwrap_or(0).min(total);
        let n = self.shaders.unwrap_or(0);
        let (tl, curve) = (self.last_count_s.map(|t| (t - origin).max(0.0)), self.expect.as_ref().map(|e| e.curve.as_slice()).unwrap_or(&[]));
        if curve.len() >= 2 {
            let d = curve.last()?.0;
            // the earlier run's pace over what has been counted, kept within reason
            let scale = match (self.shaders, tl, crate::shadertotals::curve_time(curve, n)) {
                (Some(n), Some(tl), Some(tp)) if n > 0 && tp > 5.0 => (tl / tp).clamp(0.5, 2.0),
                _ => 1.0,
            };
            return Some(((d * scale - el).max(1.0), false));
        }
        let tl = tl.filter(|t| *t >= 5.0 && n > base)?;
        let rate = n.saturating_sub(base).max(1) as f64 / tl;
        Some((((total.saturating_sub(n)) as f64 / rate - (el - tl)).max(1.0), true))
    }

    /// Fraction of the whole preload done (weighted phases).
    pub fn fraction(&self) -> f64 {
        if self.counting_to_total().is_some() {
            return self.done[0].clamp(0.0, 1.0);
        }
        WEIGHTS.iter().enumerate().map(|(i, (_, w))| w * self.done[i]).sum::<f64>().clamp(0.0, 1.0)
    }

    /// Seconds left from the pace so far, once there is enough to go by.
    pub fn left_s(&self, now_s: f64) -> Option<f64> {
        if self.counting_to_total().is_some() {
            return self.count_eta(now_s).map(|e| e.0);
        }
        let el = now_s - self.started_s?;
        if self.indeterminate() {
            return None;
        }
        let f = self.fraction();
        (self.active() && f >= 0.03 && el >= 10.0).then(|| el * (1.0 - f) / f)
    }

    /// The step shown under the bar.
    pub fn step(&self) -> String {
        match self.phase {
            Some(Phase::Translate) | None if self.counting_to_total().is_some() => match self.shaders {
                Some(n) => format!("{} of about {} shaders", crate::status::thousands(n), crate::status::thousands(self.counting_to_total().unwrap_or(0))),
                None => "Reading the game's shaders".into(),
            },
            Some(Phase::Translate) => match self.shaders {
                Some(n) => format!("Translating the title's shaders ({n} so far)"),
                None => "Translating the title's shaders".into(),
            },
            Some(Phase::Warm) => match self.pipelines_to_warm {
                Some(n) => format!("Compiling {n} pipelines"),
                None => "Compiling pipelines".into(),
            },
            Some(Phase::Library) => "Saving the pipeline library".into(),
            None => String::new(),
        }
    }

    /// The run.json / event record.
    pub fn record(&self) -> Value {
        json!({"started": self.started_s.is_some(), "outcome": self.outcome, "seconds": self.seconds(),
               "translate_s": self.translate_s, "shaders": self.shaders, "shaders_untranslated": self.shaders_untranslated,
               "pipelines_to_warm": self.pipelines_to_warm, "pipelines_made": self.pipelines_made, "warm_s": self.warm_s,
               "library_s": self.library_s, "translate_total": self.translate_total(), "curve": self.curve})
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use indexmap::IndexMap;

    fn spec_play() -> Spec {
        Spec::from_profile(&json!({"prewarm": {"mode": "play-preload", "omit_set": ["VICTORY_WARMUP_RESTART"],
                                               "set": {"DARNER_FIRST_START_PRELOAD": "1"}, "requires_exe_string": "has no pipelines"}})).unwrap()
    }

    fn counted_watch(untranslated: u64) -> PreloadWatch {
        let mut w = PreloadWatch::default();
        w.expect = Some(crate::shadertotals::Expect { total: 25985, untranslated, curve: vec![], seconds: None });
        w.origin_s = Some(100.0);
        w
    }

    #[test]
    fn files_in_the_cache_give_the_progress_before_the_layer_prints() {
        let mut w = counted_watch(216);
        // nothing yet: no share, no time
        w.observe_files(0, 101.0);
        assert_eq!(w.fraction(), 0.0);
        assert!(w.left_s(101.0).is_none());
        // 12,884 of 25,769 translatable files after 40 s, the layer still silent
        w.observe_files(12884, 140.0);
        assert!((w.fraction() - 0.5).abs() < 0.001, "{}", w.fraction());
        assert_eq!(w.step(), "12,884 of about 25,769 shaders");
        let (left, rough) = w.count_eta(140.0).unwrap();
        assert!(rough && (left - 40.0).abs() < 3.0, "{left}");
        // all of them: held under 100 % until the command ends
        w.observe_files(25769, 180.0);
        assert!((w.fraction() - 0.99).abs() < 1e-9);
        // the layer's own count counts when it is higher
        let mut w = counted_watch(216);
        w.observe_files(0, 101.0);
        w.observe_files(1000, 110.0);
        w.feed("5000 shaders in the cache, 31.0 s", 131.0);
        assert!(w.fraction() > 0.19 && w.fraction() < 0.2, "{}", w.fraction());
        w.observe_files(2000, 132.0);
        assert!(w.fraction() > 0.19 && w.fraction() < 0.2, "{}", w.fraction());
    }

    #[test]
    fn a_partly_full_cache_counts_only_the_new_files() {
        let mut w = counted_watch(216);
        w.observe_files(20000, 101.0); // already there at the start
        assert_eq!(w.fraction(), 0.0);
        w.observe_files(22884, 121.0); // 2,884 of the 5,769 still missing
        assert!((w.fraction() - 0.5).abs() < 0.001, "{}", w.fraction());
        let (left, _) = w.count_eta(121.0).unwrap();
        assert!((left - 20.0).abs() < 3.0, "{left}");
    }

    #[test]
    fn a_full_cache_of_the_same_translator_skips_the_shaders_command() {
        assert!(skip_shaders_command(25769, 25769, "match").unwrap().contains("25769"));
        assert!(skip_shaders_command(26000, 25769, "match").is_some());
        assert!(skip_shaders_command(25768, 25769, "match").is_none());
        assert!(skip_shaders_command(25769, 25769, "mismatch").is_none());
        assert!(skip_shaders_command(25769, 25769, "unknown").is_none());
        assert!(skip_shaders_command(100, 0, "match").is_none());
    }

    #[test]
    fn spec_reads_the_table() {
        let s = spec_play();
        assert_eq!(s.mode, Mode::PlayPreload);
        assert_eq!(s.omit_set, vec!["VICTORY_WARMUP_RESTART"]);
        assert_eq!(s.set, vec![("DARNER_FIRST_START_PRELOAD".to_string(), "1".to_string())]);
        assert!(s.seed && s.seed_shaders);
        let c = Spec::from_profile(&json!({"prewarm": {"mode": "commands", "commands": [
            {"name": "shaders", "args": ["shaders", "{game_dir}"]}, {"name": "warm", "args": ["warm", "--used"], "needs_book": true}, {"name": "empty"}]}})).unwrap();
        assert_eq!(c.commands.len(), 2);
        assert!(c.commands[1].needs_book && !c.commands[0].needs_book);
        assert!(Spec::from_profile(&json!({"prewarm": {"mode": "bogus"}})).is_none());
        assert!(Spec::from_profile(&json!({})).is_none());
    }

    #[test]
    fn launch_adjustments() {
        let s = spec_play();
        let mut argv: Vec<String> = ["victory.exe", "play", "--set", "VICTORY_WARMUP_RESTART=0", "--set", "VICTORY_KEYS_FILE=k"].iter().map(|x| x.to_string()).collect();
        let mut env = IndexMap::new();
        let r = adjust_launch(&mut argv, &mut env, Some("--set"), &s, false, true);
        assert_eq!(argv, ["victory.exe", "play", "--set", "VICTORY_KEYS_FILE=k", "--set", "DARNER_FIRST_START_PRELOAD=1"]);
        assert_eq!(r["omitted_set"], json!(["VICTORY_WARMUP_RESTART=0"]));
        // without the exe text nothing changes
        let mut argv2: Vec<String> = ["v", "--set", "VICTORY_WARMUP_RESTART=0"].iter().map(|x| x.to_string()).collect();
        let r = adjust_launch(&mut argv2, &mut env, Some("--set"), &s, false, false);
        assert_eq!(argv2.len(), 3);
        assert_eq!(r["applied"], false);
        // a warm cache: the launch is left as it was
        let r = adjust_launch(&mut argv2, &mut env, Some("--set"), &s, true, true);
        assert_eq!(argv2.len(), 3);
        assert_eq!(r["applied"], false);
        // explicit preload: the variable only for a cache that is not warm, the key stays
        let e = Spec::from_profile(&json!({"prewarm": {"mode": "explicit-preload", "omit_set": ["LONGROAD_WARMUP_RESTART"], "cold_env": {"LONGROAD_PRELOAD": "1"}}})).unwrap();
        let mut a3: Vec<String> = ["v", "--set", "LONGROAD_WARMUP_RESTART=0"].iter().map(|x| x.to_string()).collect();
        let mut env3 = IndexMap::new();
        adjust_launch(&mut a3, &mut env3, Some("--set"), &e, true, true);
        assert!(env3.is_empty() && a3.len() == 3);
        adjust_launch(&mut a3, &mut env3, Some("--set"), &e, false, true);
        assert_eq!(env3.get("LONGROAD_PRELOAD").map(String::as_str), Some("1"));
        assert_eq!(a3.len(), 3, "explicit-preload never drops the restart key");
    }

    #[test]
    fn translator_rule() {
        let id = "a".repeat(64);
        let mut exe = b"xx".to_vec();
        exe.extend(id.as_bytes());
        exe.extend(b" FORMAT\0");
        exe.extend("b".repeat(65).as_bytes()); // 65 hex: not a token
        let toks = hex64_tokens(&exe);
        assert_eq!(toks, vec![id.clone()]);
        assert_eq!(translator_id(&format!("{id} DXIL")), Some(id.clone()));
        assert_eq!(translator_id("short x"), None);
        let t: &[String] = &toks;
        let other = ["d".repeat(64)];
        assert_eq!(translator_match(Some(id.as_str()), None, Some(t)), "match");
        assert_eq!(translator_match(Some("c".repeat(64).as_str()), None, Some(t)), "mismatch");
        assert_eq!(translator_match(None, Some(t), Some(t)), "match");
        assert_eq!(translator_match(None, Some(&other[..]), Some(t)), "mismatch");
        assert_eq!(translator_match(None, None, Some(t)), "unknown");
        assert_eq!(translator_match(Some(id.as_str()), None, Some(&[][..])), "unknown");

        let stale = json!({"state": "stale", "evidence": {"build_match": "mismatch", "settings_match": "match",
            "layer_files": {"compiled_pipeline_files": 3}, "notes": ["made by another layer executable"]}});
        assert_eq!(apply_translator_rule(&stale, "match")["state"], "warm");
        assert_eq!(apply_translator_rule(&stale, "mismatch")["state"], "stale");
        assert_eq!(apply_translator_rule(&stale, "unknown")["evidence"]["translator_match"], "unknown");
        let mut other = stale.clone();
        other["evidence"]["settings_match"] = json!("mismatch");
        assert_eq!(apply_translator_rule(&other, "match")["state"], "stale", "other settings stay stale");
        let mut none = stale.clone();
        none["evidence"]["layer_files"]["compiled_pipeline_files"] = json!(0);
        assert_eq!(apply_translator_rule(&none, "match")["state"], "stale", "no compiled pipelines stays stale");
        let cold = json!({"state": "cold", "evidence": {"notes": []}});
        assert_eq!(apply_translator_rule(&cold, "match")["state"], "cold");
    }

    fn cand(dir: &str, profile: &str, written: &str, early: u64) -> Candidate {
        Candidate { dir: dir.into(), stamp: Some(json!({"schema": crate::shadercache::STAMP_SCHEMA, "profile": profile, "written_utc": written,
            "book": {"route_complete": true, "game_exe_sha256": "G", "early_lines": early}})),
            files: vec![(BOOK.into(), 10), (EARLY.into(), 5)], early_lines: early, ..Default::default() }
    }

    #[test]
    fn seed_choice() {
        let t = Target { dir: "C:/b/cache/standard".into(), profile: "victory".into(), has_book: false,
                         owner_roots: vec!["C:\\Users\\o\\AppData\\Local\\victory".into()] };
        let mut nostamp = cand("C:/b/x", "victory", "2026-12-04T05:00:00Z", 9000);
        nostamp.stamp = None;
        let mut nobook = cand("C:/b/y", "victory", "2026-12-04T06:00:00Z", 9000);
        nobook.files.clear();
        let cands = vec![
            cand("C:/b/cache/standard/", "victory", "2026-12-04T09:00:00Z", 9000),               // itself
            cand("C:/Users/O/AppData/Local/victory/cache", "victory", "2026-12-04T09:00:00Z", 9000), // owner
            cand("C:/b/darner", "darner", "2026-12-04T09:00:00Z", 9000),                          // other profile
            nostamp, nobook,
            cand("C:/b/old", "victory", "2026-12-01T00:00:00Z", 9000),
            cand("C:/b/new", "victory", "2026-12-04T03:48:17Z", 2000),
            cand("C:/a/GTAVI-owner-layers/darner/cache", "victory", "2026-12-04T09:00:00Z", 9000),
        ];
        let (i, rec) = choose_seed(&t, &cands);
        assert_eq!(i, Some(6), "{rec}");
        assert_eq!(rec["rejected"].as_array().unwrap().len(), 7);
        let (i, _) = choose_seed(&Target { has_book: true, ..t.clone() }, &cands);
        assert_eq!(i, None);
        let (i, rec) = choose_seed(&t, &cands[..5]);
        assert!(i.is_none() && rec["chosen"].is_null());

        let s = spec_play();
        let mut c = cands[6].clone();
        c.has_shaders_dir = true;
        let (files, sh) = seed_files(&c, &s, "match");
        assert_eq!(files, vec!["pipelines/known-pipelines.bin", "pipelines/early-pipelines.txt"]);
        assert!(sh);
        assert!(!seed_files(&c, &s, "unknown").1);
        let r = seed_record(&c, &files, sh, "2026-12-04T12:00:00Z");
        assert_eq!(r["from"], "C:/b/new");
        assert_eq!(r["source_stamp"]["book"]["early_lines"], 2000);
    }

    #[test]
    fn route_coverage() {
        let b = book_provenance(true, Some("G"), Some(5000), true, "runs/x", None);
        assert!(covers_route(&b, Some("g")).0);
        assert!(!covers_route(&b, Some("H")).0);
        assert!(!covers_route(&b, None).0);
        assert!(!covers_route(&book_provenance(false, Some("G"), Some(5000), true, "r", None), Some("G")).0);
        assert!(!covers_route(&book_provenance(true, Some("G"), Some(10), true, "r", None), Some("G")).0);
        assert!(!covers_route(&Value::Null, Some("G")).0);
    }

    #[test]
    fn preload_progress() {
        let mut w = PreloadWatch::default();
        assert!(w.feed("Log: C:/x/victory.log", 0.0).is_none());
        assert!(!w.active());
        assert_eq!(w.feed("The shader cache has no pipelines made for this version: preloading shaders before the game starts.", 1.0).unwrap()["event"], "preload-start");
        w.feed("Preloading on 16 threads at a time", 1.0);
        w.feed("12000 shaders in the cache, file 3 of 10 (40 %, 38 % of bytes), 20 s", 21.0);
        assert!((w.fraction() - 0.18).abs() < 1e-9);
        assert!(w.left_s(21.0).unwrap() > 0.0);
        let e = w.feed("30000 shaders in the cache, 12 do not translate, 50 s", 51.0).unwrap();
        assert_eq!(e["phase"], "translate-done");
        assert_eq!(w.feed("Pipeline warm-up: reading the book", 52.0).unwrap()["phase"], "warm");
        w.feed("9000 pipelines known, 6000 to warm, named in early-pipelines.txt; 6000 to make, 8 processes", 52.0);
        w.feed("3000 of 6000, 30 s", 82.0);
        assert!((w.fraction() - (0.45 + 0.225)).abs() < 1e-9);
        assert!(w.step().contains("6000"));
        w.feed("6000 made in 60 s (100 per second)", 112.0);
        w.feed("into the pipeline library: 6000 pipelines", 112.0);
        w.feed("3000 of 6000 in the library, 5 s", 117.0);
        w.feed("6000 of 6000 in the pipeline library in 10 s", 122.0);
        assert!(w.active());
        let e = w.feed("Shaders preloaded in 2.0 min. Starting the game.", 123.0).unwrap();
        assert_eq!(e["outcome"], "ok");
        assert_eq!(w.seconds(), Some(122.0));
        assert!(!w.active());
        let r = w.record();
        assert_eq!((r["shaders"].as_u64(), r["pipelines_made"].as_u64(), r["warm_s"].as_f64()), (Some(30000), Some(6000), Some(60.0)));
        // a stopped preload
        let mut s = PreloadWatch::default();
        s.feed("Preloading shaders: every shader of the title is translated...", 0.0);
        assert_eq!(s.feed("The preload stopped (no memory) after 1.2 min", 72.0).unwrap()["outcome"], "stopped");
        // a command's output (no own end line) ends at its exit
        let mut c = PreloadWatch::default();
        c.feed("100 shaders in the cache, file 1 of 4 (25 %, 20 % of bytes), 5 s", 0.0);
        assert!(c.active());
        assert_eq!(c.end("exited", 30.0, "")["seconds"], 30.0);
    }

    #[test]
    fn a_count_without_a_total_is_indeterminate() {
        // the exact hitman-v7 `shaders <game folder>` lines
        let mut w = PreloadWatch::default();
        assert!(w.indeterminate());
        assert!(w.feed("12000 shaders in the cache, 31 s", 31.0).is_some_and(|e| e["event"] == "preload-start"));
        assert!(w.active());
        assert_eq!(w.shaders, Some(12000));
        assert!(w.indeterminate());
        assert_eq!(w.fraction(), 0.0);
        assert_eq!(w.left_s(200.0), None);
        w.feed("13000 shaders in the cache, 33.5 s", 33.5);
        assert_eq!(w.shaders, Some(13000));
        assert!(w.indeterminate());
        let e = w.feed("40000 shaders in the cache, 25 do not translate, 120.4 s", 120.4).unwrap();
        assert_eq!(e["phase"], "translate-done");
        assert_eq!((w.shaders, w.shaders_untranslated), (Some(40000), Some(25)));
        assert!(w.indeterminate(), "no total was ever given");
        assert_eq!(w.left_s(200.0), None);
        // a percentage anywhere makes it determinate
        let mut p = PreloadWatch::default();
        p.feed("100 shaders in the cache, file 1 of 4 (25 %, 20 % of bytes), 5 s", 5.0);
        assert!(!p.indeterminate());
    }

    fn hitman_lines() -> Vec<(f64, &'static str)> {
        // the real run: 77 s walking the game folder, then the counts, 174 s in all
        vec![(77.0, "1000 shaders in the cache, 77 s"), (79.0, "2000 shaders in the cache, 79 s"), (114.0, "22000 shaders in the cache, 114 s"),
             (171.0, "24000 shaders in the cache, 171 s"), (172.0, "25000 shaders in the cache, 172 s"),
             (174.0, "25769 shaders in the cache, 216 do not translate, 174 s")]
    }

    #[test]
    fn a_known_total_gives_a_percent_and_a_rough_eta_without_a_curve() {
        let mut w = PreloadWatch::default();
        w.expect = Some(crate::shadertotals::Expect { total: 25985, untranslated: 216, curve: vec![], seconds: None });
        w.origin_s = Some(0.0);
        assert!(!w.indeterminate());
        assert!(w.counting_to_total().is_some());
        // before the first count: 0 %, nothing to estimate from
        assert_eq!(w.fraction(), 0.0);
        assert_eq!(w.left_s(40.0), None);
        let l = hitman_lines();
        w.feed(l[0].1, l[0].0);
        w.feed(l[1].1, l[1].0);
        assert!((w.fraction() - 2000.0 / 25769.0).abs() < 1e-9);
        let (left, rough) = w.count_eta(79.0).unwrap();
        assert!(rough && left > 1.0);
        assert!(w.step().contains("2,000 of about 25,769 shaders"), "{}", w.step());
        w.feed(l[3].1, l[3].0);
        w.feed(l[4].1, l[4].0);
        // 25,000 of 25,985 is under 100 %, and the last line before the final one never reads 100 %
        assert!(w.fraction() < 0.99 + 1e-9 && w.fraction() > 0.96);
        // the final line: done, the total learned is translated + untranslated
        let e = w.feed(l[5].1, l[5].0).unwrap();
        assert_eq!(e["phase"], "translate-done");
        assert_eq!(w.fraction(), 1.0);
        assert_eq!(w.translate_total(), Some(25985));
        assert_eq!(w.left_s(175.0), Some(0.0));
        assert_eq!(w.curve.len(), 5);
        assert_eq!(w.record()["translate_total"], 25985);
    }

    #[test]
    fn an_earlier_curve_gives_the_eta() {
        let prev: Vec<(f64, u64)> = hitman_lines().iter().map(|(_, l)| {
            let n: u64 = l.split(' ').next().unwrap().parse().unwrap();
            (l.rsplit(' ').nth(1).unwrap().parse::<f64>().unwrap(), n)
        }).collect();
        let mut w = PreloadWatch::default();
        w.expect = Some(crate::shadertotals::Expect { total: 25985, untranslated: 216, curve: prev, seconds: Some(174.0) });
        w.origin_s = Some(0.0);
        // from the start the earlier run's length is the ETA
        let (left, rough) = w.count_eta(30.0).unwrap();
        assert!(!rough);
        assert!((left - 144.0).abs() < 1e-9, "{left}");
        // at the pace of the earlier run
        w.feed("2000 shaders in the cache, 79 s", 79.0);
        let (left, rough) = w.count_eta(100.0).unwrap();
        assert!(!rough && (left - 74.0).abs() < 1e-9, "{left}");
        // a run twice as slow doubles the rest (kept within 2x)
        let mut s = PreloadWatch::default();
        s.expect = w.expect.clone();
        s.origin_s = Some(0.0);
        s.feed("2000 shaders in the cache, 158 s", 158.0);
        let (left, _) = s.count_eta(158.0).unwrap();
        assert!((left - (348.0 - 158.0)).abs() < 1e-9, "{left}");
    }
}

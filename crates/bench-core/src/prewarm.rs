// SPDX-License-Identifier: GPL-3.0-or-later
//! Shader pre-warm before a launch (docs/DESIGN.md, "Shader pre-warm"). Pure decisions only:
//! bench-win reads the folders and copies files, the runner starts processes.
//!
//! - **Seed** a cold cache with the translator-independent pipeline list (the "book") of the same
//!   layer's most recent previous GTAVI-Bench cache. Never from the owner's own caches.
//! - **Let the port preload** (`[prewarm] mode`):
//!   - `play-preload`: the port's `play` preloads by itself when its book exists and no compiled
//!     pipelines do, once `omit_set` (the timed warm-up restart) is no longer sent;
//!   - `explicit-preload`: a variable (`cold_env`) asks for the preload, set only when the cache is
//!     not warm;
//!   - `commands`: `run --execute` layers get their `shaders` / `warm --used` commands run before
//!     the launch, with exactly the launch environment.
//! - **Skip the warm-up pass** when the seeded book was written by a run that finished the route.
//! - Read the port's preload lines to show the wait with its own reason and to time it.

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

/// One command run before the launch: the port executable with these arguments.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Command {
    pub name: String,
    /// arguments after the executable; `{game_dir}`, `{game_exe}`, `{cache}`, `{run}`, `{home}` expanded by the runner
    pub args: Vec<String>,
    /// only when the cache holds a book (`warm --used` has nothing to warm without one)
    pub needs_book: bool,
    /// environment pairs added for this command only (a `play` default the command does not set
    /// itself but that is part of the translation's key, e.g. longroad's `LONGROAD_EARLY_DEPTH=1`)
    #[serde(default)]
    pub env: Vec<(String, String)>,
    /// `launch_set_env`: the launch's `--set` pairs go into this command's environment too, as the
    /// port's `play` puts them there before it translates (Darner's `prepare`): switches that are
    /// part of the translation's key (the ray-tracing ones) then match the launch's
    #[serde(default)]
    pub launch_set_env: bool,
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
    /// seed a cold cache's book from the same port's previous Bench cache (default true)
    pub seed: bool,
    /// also copy `shaders/` when the source's translator matches this executable (default true)
    pub seed_shaders: bool,
    /// the port executable must contain this text for `play-preload` (otherwise the old behaviour)
    pub requires_exe_string: Option<String>,
    /// Retired in 1.0.13 (owner, 2026-12-05: "for all layers: never build all shaders"): always
    /// false. A `[prewarm.full]` table is never read and no setting turns a full preload on.
    #[serde(default)]
    pub full_available: bool,
    /// Retired in 1.0.13: always false (kept for old records).
    #[serde(default)]
    pub full: bool,
    /// The profile has a `[prewarm.used]` table: the port's own preload of only the pipelines an
    /// earlier run drew with, taken instead of the base table when the cache holds such a list of
    /// at least [`Spec::used_min`] pipelines ([`choose_path`]).
    #[serde(default)]
    pub used_available: bool,
    /// This spec is the `[prewarm.used]` one.
    #[serde(default)]
    pub used: bool,
    /// `used_min`: the fewest pipelines the cache's used list must hold for the `[prewarm.used]`
    /// table (default [`USED_LIST_MIN`], the VIctory family's own `USED_LIST_MIN`: below it its
    /// preload makes every pipeline of the book).
    #[serde(default)]
    pub used_min: u64,
    /// The sub-steps the port's own preload goes through, in order (`steps`; the play preloads of
    /// the VIctory family translate, make pipelines, then fill the pipeline library).
    #[serde(default)]
    pub steps: Vec<Phase>,
    /// Commands of the table that translate every shader of the game before the launch (`shaders
    /// <game>`), dropped (1.0.17, owner 2026-12-05: "for all layers: never build all shaders"): never
    /// run. Every port translates a shader the first time the game uses it, so the in-game warm-up
    /// route translates what it draws ([`translates_whole_game`]).
    #[serde(default)]
    pub retired: Vec<String>,
}

/// Does this pre-launch command translate every shader of the game (the VIctory family's
/// `shaders <game folder>`: about 25,770 shaders, 73 to 174 s measured)? Such a command is never
/// run (1.0.17): every port translates a shader on its first use in the game (its pipeline code
/// asks the shader cache, which translates on a miss), so the warm-up route translates what it uses.
pub fn translates_whole_game(c: &Command) -> bool {
    c.name == "shaders" || c.args.first().is_some_and(|a| a == "shaders")
}

fn pairs(v: Option<&Value>) -> Vec<(String, String)> {
    v.and_then(|o| o.as_object()).into_iter().flatten().map(|(k, v)| (k.clone(), crate::pyfmt::py_str(v))).collect()
}

fn strings(v: Option<&Value>) -> Vec<String> {
    v.and_then(|a| a.as_array()).into_iter().flatten().map(crate::pyfmt::py_str).collect()
}

impl Spec {
    /// The profile's `[prewarm]` table (prefix placeholders already substituted), None without one
    /// or with an unknown mode. A `[prewarm.full]` table is never read: the full preload is retired
    /// (1.0.13, owner 2026-12-05: "for all layers: never build all shaders").
    pub fn from_profile(data: &Value) -> Option<Spec> {
        let base = data.get("prewarm")?;
        Spec::from_table(&overlay(base, None))
    }

    /// The same; `_full_preload` (the retired opt-in) is ignored: no port builds its whole
    /// pipeline book through Bench.
    pub fn from_profile_with(data: &Value, _full_preload: bool) -> Option<Spec> {
        Spec::from_profile(data)
    }

    /// The profile's `[prewarm.used]` keys over its `[prewarm]` ones: the port's own preload of the
    /// pipelines an earlier run drew with, for a cache whose used list is long enough
    /// ([`choose_path`]). None without such a table.
    pub fn used_from_profile(data: &Value) -> Option<Spec> {
        let base = data.get("prewarm")?;
        let used_t = base.get("used").filter(|f| f.is_object())?;
        let mut s = Spec::from_table(&overlay(base, Some(used_t)))?;
        s.used = true;
        Some(s)
    }

    fn from_table(t: &Value) -> Option<Spec> {
        let mode: Mode = serde_json::from_value(t.get("mode")?.clone()).ok()?;
        let all: Vec<Command> = t.get("commands").and_then(|a| a.as_array()).into_iter().flatten().filter_map(|c| {
            Some(Command {
                name: c.get("name").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                args: strings(c.get("args")),
                needs_book: c.get("needs_book").and_then(|v| v.as_bool()).unwrap_or(false),
                env: pairs(c.get("env")),
                launch_set_env: c.get("launch_set_env").and_then(|v| v.as_bool()).unwrap_or(false),
            }).filter(|c| !c.args.is_empty())
        }).collect();
        // 1.0.17: a whole-game translation never runs, whatever a profile says
        let (retired, commands): (Vec<Command>, Vec<Command>) = all.into_iter().partition(translates_whole_game);
        let retired = retired.iter().map(|c| format!("{} {}", c.name, c.args.join(" "))).collect();
        Some(Spec {
            mode,
            omit_set: strings(t.get("omit_set")),
            set: pairs(t.get("set")),
            cold_env: pairs(t.get("cold_env")),
            commands,
            seed: t.get("seed").and_then(|v| v.as_bool()).unwrap_or(true),
            seed_shaders: t.get("seed_shaders").and_then(|v| v.as_bool()).unwrap_or(true),
            requires_exe_string: t.get("requires_exe_string").and_then(|v| v.as_str()).filter(|s| !s.is_empty()).map(String::from),
            full_available: false,
            full: false,
            used_available: t.get("used").is_some_and(|f| f.is_object()),
            used: false,
            used_min: t.get("used_min").and_then(|v| v.as_u64()).unwrap_or(USED_LIST_MIN).max(USED_LIST_MIN),
            steps: match t.get("steps") {
                Some(v) => serde_json::from_value(v.clone()).unwrap_or_default(),
                None if mode != Mode::Commands => vec![Phase::Translate, Phase::Warm, Phase::Library],
                None => vec![],
            },
            retired,
        })
    }

    /// Does anything run before the game for this spec (a command, or the port's own preload)?
    pub fn precompiles(&self) -> bool {
        !self.commands.is_empty() || self.mode != Mode::Commands
    }

    /// What this spec has the port do before the game, in a word (the `prewarm-plan` event's
    /// `path.taken`): `in-game` (nothing: the warm-up route translates the shaders and makes the
    /// pipelines it uses), `warm-used` (only `warm --used`: the pipelines earlier runs drew with,
    /// their shaders translated as needed), `used-preload` (the port's own preload of the used
    /// list), `translate-only` / `translate-and-warm-used` (old records: a `shaders` command, never
    /// run since 1.0.17), `commands`, else `port-preload`.
    pub fn path_name(&self) -> &'static str {
        if self.mode == Mode::Commands && self.commands.is_empty() {
            "in-game"
        } else if self.mode == Mode::Commands && self.commands.iter().all(|c| c.name == "warm" && c.args.iter().any(|a| a == "--used")) {
            "warm-used"
        } else if self.used {
            "used-preload"
        } else if self.mode == Mode::Commands {
            if self.commands.iter().all(|c| c.name == "shaders") {
                "translate-only"
            } else if self.commands.iter().all(|c| c.name == "shaders" || (c.name == "warm" && c.args.iter().any(|a| a == "--used"))) {
                "translate-and-warm-used"
            } else {
                "commands"
            }
        } else {
            "port-preload"
        }
    }
}

/// A `[prewarm]` table with a sub-table's keys (`full`, `used`) over its own; the sub-tables
/// themselves stay (as markers of what the profile offers). A sub-table that is not commands and
/// names none runs none.
fn overlay(base: &Value, sub: Option<&Value>) -> Value {
    let mut merged = base.clone();
    if let (Some(f), Some(o)) = (sub.and_then(|f| f.as_object()), merged.as_object_mut()) {
        for (k, v) in f {
            o.insert(k.clone(), v.clone());
        }
        if o.get("mode").and_then(|m| m.as_str()) != Some("commands") && !f.contains_key("commands") {
            o.remove("commands");
        }
        // the markers are the base table's
        for k in ["full", "used"] {
            match base.get(k) {
                Some(v) => o.insert(k.to_string(), v.clone()),
                None => o.remove(k),
            };
        }
    }
    merged
}

/// What the cache holds when the launch is prepared (after any seed), for [`choose_path`].
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct CacheFacts {
    /// the pipeline book (`pipelines/known-pipelines.bin`)
    pub book: bool,
    /// lines of the used list (`pipelines/early-pipelines.txt`)
    pub used_lines: u64,
    /// compiled host pipelines with bytes (`host-pipelines.bin*` under `pipelines/`)
    pub made_pipelines: bool,
}

/// Which spec a "Warm shaders and run" uses for this launch: the base (`[prewarm]`, or the full
/// one when opted in), or `used` (`[prewarm.used]`) when the cache holds a book, a used list of at
/// least `used.used_min` pipelines and no compiled pipelines (the port's own preload then makes
/// only the used pipelines, a few minutes; with a shorter list it would make every pipeline of the
/// book, tens of minutes: owner, 2026-12-04, never without the opt-in). Returns (take `used`, the
/// record for the `prewarm-plan` event's `path`).
pub fn choose_path(base: &Spec, used: Option<&Spec>, facts: &CacheFacts, cache_warm: bool) -> (bool, Value) {
    let rec = |taken: &str, why: String| json!({"taken": taken, "why": why, "book": facts.book, "used_lines": facts.used_lines,
                                                 "made_pipelines": facts.made_pipelines, "used_min": used.map(|u| u.used_min)});
    if cache_warm {
        return (false, rec("none", "the shader cache is warm: nothing precompiles".into()));
    }
    let Some(u) = used else {
        return (false, rec(base.path_name(), "the profile's own pre-warm".into()));
    };
    let why_not = if u.mode != Mode::Commands {
        // 1.0.17: the port's own preload translates every shader of the game before the used list
        // (kilo-nvidia `preload`): never taken, whatever a profile says
        Some("the profile's used-list path is the port's own preload, which translates every shader of the game first: never taken (1.0.17)".to_string())
    } else if !facts.book {
        Some("the cache has no pipeline book".to_string())
    } else if facts.used_lines < u.used_min {
        Some(format!("the used list holds {} pipelines, under {}: the port's preload would make every pipeline of the book", facts.used_lines, u.used_min))
    } else if facts.made_pipelines {
        Some("the cache already has compiled pipelines: the port's preload would not run".to_string())
    } else {
        None
    };
    match why_not {
        Some(w) => (false, rec(base.path_name(), format!("{w}; the warm-up route translates the shaders and makes the pipelines it uses"))),
        None => (true, rec(u.path_name(), format!("the used list holds {} pipelines (at least {}): only those are made before the game, their shaders translated as needed", facts.used_lines, u.used_min))),
    }
}

/// Does this spec, taken without the opt-in, make every pipeline the port knows before the game
/// (a full preload: tens of minutes)? The structural check of every profile (owner, 2026-12-04:
/// "Warm shaders and run" translates only, the full build is opt-in). `prefix`: the profile's
/// switch prefix. A `play-preload` or `explicit-preload` is full unless it is the `used` spec
/// (taken only with a used list of [`USED_LIST_MIN`] or more: [`choose_path`]).
pub fn does_full_preload(s: &Spec, prefix: &str) -> Option<String> {
    if s.mode != Mode::Commands && !s.used {
        return Some(format!("mode {:?}: the port's own preload of the book", s.mode));
    }
    if s.used && s.used_min < USED_LIST_MIN {
        return Some(format!("used_min {} under {USED_LIST_MIN}", s.used_min));
    }
    for c in &s.commands {
        if c.name == "preload" || c.args.first().is_some_and(|a| a == "preload") || c.args.iter().any(|a| a == "--all") {
            return Some(format!("command {} {:?}", c.name, c.args));
        }
        if (c.name == "warm" || c.args.first().is_some_and(|a| a == "warm")) && !c.args.iter().any(|a| a == "--used") {
            return Some(format!("command {} {:?}: every known pipeline", c.name, c.args));
        }
    }
    let p = if prefix.is_empty() { String::new() } else { format!("{prefix}_") };
    for (k, v) in s.set.iter().chain(&s.cold_env).chain(s.commands.iter().flat_map(|c| c.env.iter())) {
        let name = k.strip_prefix(&p).unwrap_or(k);
        if (name == "PRELOAD" || name == "FIRST_START_PRELOAD") && v != "0" {
            return Some(format!("{k}={v}"));
        }
    }
    None
}

/// Does this spec translate every shader of the game before the launch (1.0.17, owner 2026-12-05:
/// "for all layers: never build all shaders")? A `shaders` command (dropped by [`Spec::from_profile`],
/// listed in `retired`), or the port's own preload in any form: the VIctory family's `preload`
/// translates the whole game before it makes even the used pipelines (kilo-nvidia main.rs
/// `Command::Preload`: `translate::precompile`, then `warm`). The structural check of every
/// profile; `warm --used` alone translates only the shaders of the pipelines it makes.
pub fn does_whole_game_translation(s: &Spec) -> Option<String> {
    if let Some(r) = s.retired.first() {
        return Some(format!("command {r} (dropped: never run)"));
    }
    if let Some(c) = s.commands.iter().find(|c| translates_whole_game(c)) {
        return Some(format!("command {} {:?}", c.name, c.args));
    }
    if s.mode != Mode::Commands {
        return Some(format!("mode {:?}: the port's own preload translates every shader of the game first", s.mode));
    }
    None
}

/// The plan's line on what runs before the game (1.0.17), in plain words, for a cache that is not
/// warm, from the profile's specs and what the cache holds now.
pub fn before_game_line(base: &Spec, used: Option<&Spec>, facts: &CacheFacts) -> String {
    before_game_line_seeded(base, used, facts, false)
}

/// [`before_game_line`] with `facts` read after the run's seed (1.0.17): `seeded_book` says the
/// book comes from the seed ("the seed brings one: it runs"), not from the cache as it is now.
pub fn before_game_line_seeded(base: &Spec, used: Option<&Spec>, facts: &CacheFacts, seeded_book: bool) -> String {
    let cmd = |c: &Command| format!("`{}`", c.args.join(" "));
    let mut parts: Vec<String> = base.commands.iter().map(|c| if c.needs_book {
        format!("{} (only with a pipeline book in the cache; {})", cmd(c),
                if seeded_book { "the seed brings one: it runs" } else if facts.book { "there is one" } else { "there is none yet: skipped" })
    } else {
        cmd(c)
    }).collect();
    if parts.is_empty() {
        parts.push("nothing".into());
    }
    let mut line = format!("before the game (cache not warm): {}", parts.join(", "));
    if let Some(u) = used.filter(|u| u.mode == Mode::Commands && !u.commands.is_empty()) {
        line += &format!("; {} instead when the cache holds a pipeline book and a list of at least {} pipelines earlier runs drew with, and none made yet (now: {}, {} listed)",
                         u.commands.iter().map(cmd).collect::<Vec<_>>().join(", "), u.used_min,
                         if facts.book { "a book" } else { "no book" }, facts.used_lines);
    }
    if !base.retired.is_empty() {
        line += &format!("; never run: {} (it would translate the whole game)", base.retired.join(", "));
    }
    line
}

/// The `--set NAME=VALUE` pairs of a launch's argv (`set_flag`: the profile's `[launch] set_flag`),
/// in order; none without a set flag.
pub fn set_pairs(argv: &[String], set_flag: Option<&str>) -> Vec<(String, String)> {
    let Some(flag) = set_flag.filter(|f| !f.is_empty()) else { return vec![] };
    argv.windows(2).filter(|w| w[0] == flag).filter_map(|w| w[1].split_once('=')).map(|(k, v)| (k.trim().to_string(), v.to_string()))
        .filter(|(k, _)| !k.is_empty()).collect()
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
        return json!({"applied": false, "why": "the port executable lacks the text this pre-warm needs: old behaviour kept",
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

/// F: a cache classified stale only because another port executable made it stays warm when its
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
        && notes.iter().all(|n| n == "made by another port executable" || n.starts_with("warm mark missing") || n == "unreadable harness stamp");
    let compiled = ev["layer_files"].get("compiled_pipeline_files").and_then(|v| v.as_u64()).map(|n| n > 0).unwrap_or(true);
    if !only_build || !compiled {
        return s;
    }
    let mut notes = notes;
    notes.push("made by another port executable with the same shader translator: translated shaders and compiled pipelines kept".into());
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
            Some("an owner port folder: never read".into())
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
    Some(format!("the cache already holds {files} shader files (the game has {translatable} to translate) from this port's translator"))
}

/// Can the shader files already in the cache be reused by this run's translation? `state`: the
/// cache's classification (`shadercache::classify` after [`apply_translator_rule`]). Another
/// translator's files are translated again, so they are no progress of this run; a cache that is
/// stale only for other settings or missing pipelines keeps its shaders (the 2026-12-04 16:45
/// hitman-v7 run: stale for other settings, all 25,771 files read back, none written again).
/// Returns (reusable, why).
pub fn shader_files_reusable(state: &Value) -> (bool, &'static str) {
    let ev = &state["evidence"];
    match ev["translator_match"].as_str() {
        Some("mismatch") => (false, "the cache's shaders were translated by another translator"),
        Some("match") => (true, "the cache's shaders were translated by this port's translator"),
        _ if ev["build_match"] == "mismatch" => (false, "the cache was made by another port executable and its translator is not known"),
        _ => (true, "the cache was made by this port executable"),
    }
}

// ---- the preload's progress, from the port's lines -------------------------------------------

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum Phase {
    Translate,
    Warm,
    Library,
}

/// The share of each sub-step when no earlier run of this port says how long they take: making
/// the pipelines is the long part (longroad's full preload, 2026-12-04: 156 s translating 25,776
/// shaders, then about 35 min for 83,553 pipelines in 16 processes).
const SPLIT: [(Phase, f64); 3] = [(Phase::Translate, 0.25), (Phase::Warm, 0.65), (Phase::Library, 0.10)];

/// The pipeline library's length when nothing better is known ([`PreloadWatch::guessed_s`]).
const LIBRARY_GUESS_S: f64 = 60.0;

/// The pipeline rate is read over this many seconds of samples at most.
const RATE_WINDOW_S: f64 = 120.0;

struct Patterns {
    translate: Regex,
    translate_done: Regex,
    translate_count: Regex,
    make_plan: Regex,
    made_before: Regex,
    processes: Regex,
    warm_plan: Regex,
    warm: Regex,
    warm_done: Regex,
    library: Regex,
    library_done: Regex,
    done: Regex,
    step: Regex,
    step_total: Regex,
    step_count: Regex,
}

fn patterns() -> &'static Patterns {
    static P: std::sync::OnceLock<Patterns> = std::sync::OnceLock::new();
    P.get_or_init(|| Patterns {
        translate: Regex::new(r"(\d+) shaders in the cache, file (\d+) of (\d+) \((\d+(?:\.\d+)?) %").unwrap(),
        translate_done: Regex::new(r"(\d+) shaders in the cache, (\d+) do not translate, (\d+(?:\.\d+)?) s").unwrap(),
        // a port that counts without a total ("12000 shaders in the cache, 31 s", every 1000 shaders)
        translate_count: Regex::new(r"(\d+) shaders in the cache, (\d+(?:\.\d+)?) s\b").unwrap(),
        // the VIctory family's `warm` plan line, whatever comes before the count to make:
        // longroad "83553 pipelines known, 0 made before (ea09..., on NVIDIA ...), 0 bad; 83553 to make, 16 processes",
        // Darner/kilo-nvidia "83559 pipelines known, 83559 to warm, named in 2.1 s (...); ... 3 bad; 62500 to make, 10 processes"
        make_plan: Regex::new(r"(\d+) pipelines known\b.*;\s*(\d+) to make\b").unwrap(),
        made_before: Regex::new(r"(\d+) made before\b").unwrap(),
        // its plan line's process count ("...; 83553 to make, 16 processes"): the jobs it makes them in
        processes: Regex::new(r"to make, (\d+) process").unwrap(),
        warm_plan: Regex::new(r"(\d+) pipelines known, (\d+) to warm").unwrap(),
        warm: Regex::new(r"(\d+) of (\d+), (\d+(?:\.\d+)?) s").unwrap(),
        warm_done: Regex::new(r"(\d+) made in (\d+(?:\.\d+)?) s").unwrap(),
        library: Regex::new(r"(\d+) of (\d+) in the library").unwrap(),
        library_done: Regex::new(r"(\d+) of (\d+) in the pipeline library in (\d+(?:\.\d+)?) s").unwrap(),
        done: Regex::new(r"Shaders preloaded in (\d+(?:\.\d+)?) min").unwrap(),
        // Arbor-mix's `play` preload (apps/victory/src/notice.rs, 350fbe0): "step 1 of 3: translating
        // shaders: 23000, 98 s", "step 2 of 3: building pipelines: 1000 of 83562 (1 %), 37 s, about
        // 51 min left", "step 3 of 3: storing the loading pipelines: starting"
        step: Regex::new(r"^step (\d+) of (\d+): ([^:]+): (.+)$").unwrap(),
        step_total: Regex::new(r"^(\d+) of (\d+) \((\d+(?:\.\d+)?) %\), (\d+(?:\.\d+)?) s").unwrap(),
        step_count: Regex::new(r"^(\d+), (\d+(?:\.\d+)?) s").unwrap(),
    })
}

/// The sub-step a "step N of M: <what>" line names: by its words, else by its number of three.
fn step_phase(what: &str, n: u64, of: u64) -> Option<Phase> {
    let w = what.to_lowercase();
    if w.contains("librar") || w.contains("storing") {
        Some(Phase::Library)
    } else if w.contains("pipeline") {
        Some(Phase::Warm)
    } else if w.contains("translat") || w.contains("shader") {
        Some(Phase::Translate)
    } else if of == 3 {
        [Phase::Translate, Phase::Warm, Phase::Library].get((n as usize).wrapping_sub(1)).copied()
    } else {
        None
    }
}

/// A console line as the launcher shows it ("The port says: ..."): colour codes, a log line's
/// time stamp and level taken off, at most 120 characters. Empty for a blank line.
pub fn console_line(raw: &str) -> String {
    static RE: std::sync::OnceLock<(Regex, Regex)> = std::sync::OnceLock::new();
    let (ansi, stamp) = RE.get_or_init(|| {
        (Regex::new(r"\x1b\[[0-9;?]*[A-Za-z]").unwrap(),
         Regex::new(r"^(?:\[?\d{4}-\d\d-\d\d[T ][\d:.]+Z?\]?\s+|\[?\d\d:\d\d:\d\d(?:\.\d+)?\]?\s+)?(?:\[?(?:TRACE|DEBUG|INFO|WARN|WARNING|ERROR)\]?:?\s+)?").unwrap())
    });
    let clean = ansi.replace_all(raw, "");
    let clean = stamp.replace(clean.trim(), "");
    let clean = clean.trim();
    if clean.chars().count() > 120 {
        clean.chars().take(119).collect::<String>() + "\u{2026}"
    } else {
        clean.to_string()
    }
}

/// Follows a preload through the port's console lines (`play`'s own preload, or the `shaders` and
/// `warm` commands). Times are seconds on the caller's clock.
///
/// A preload has sub-steps (`steps`, from the profile: translating the shaders, making the
/// pipelines, filling the pipeline library). Each takes its share of the bar by its expected
/// length (this port's previous run, else [`SPLIT`]); the steps already done are frozen in
/// `base`, so the bar never goes back. A step is never at 100 % and the time left never 0 s while
/// a later step is still to come.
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
    /// What this game build is known to hold (its total) and how this port ran before; set by the
    /// caller before the lines are fed.
    #[serde(default)]
    pub expect: Option<crate::shadertotals::Expect>,
    /// The sub-steps this preload goes through, in order (set by the caller; empty: the ones seen).
    #[serde(default)]
    pub steps: Vec<Phase>,
    /// The overall fraction when the current sub-step began (the earlier steps, counted in full).
    #[serde(default)]
    pub base: f64,
    /// When each sub-step began and ended (caller's clock).
    #[serde(default)]
    pub step_started: [Option<f64>; 3],
    #[serde(default)]
    pub step_ended: [Option<f64>; 3],
    /// When the command started on the caller's clock (the port prints nothing while it walks the
    /// game folder: its first count comes late); `started_s` is the first line otherwise.
    #[serde(default)]
    pub origin_s: Option<f64>,
    /// Files in the cache's shader folders, counted by the caller (the port prints nothing for a
    /// minute or more while it reads the game): the count now, and the count when the command began.
    /// For a cache whose files cannot be reused ([`shader_files_reusable`]) the caller counts only
    /// the files written since the command began, from a base of 0.
    #[serde(default)]
    pub files: Option<u64>,
    #[serde(default)]
    pub files_base: Option<u64>,
    /// All the files in the shader folders when the command began, reusable or not (the record).
    #[serde(default)]
    pub files_at_start: Option<u64>,
    /// (layer seconds, shaders counted) as printed, for the next run's ETA.
    #[serde(default)]
    pub curve: Vec<(f64, u64)>,
    /// When the latest count line came (caller's clock).
    #[serde(default)]
    pub last_count_s: Option<f64>,
    pub shaders_untranslated: Option<u64>,
    pub translate_s: Option<f64>,
    /// Pipelines to make (the plan line's "N to make").
    pub pipelines_to_warm: Option<u64>,
    pub pipelines_made: Option<u64>,
    #[serde(default)]
    pub pipelines_known: Option<u64>,
    #[serde(default)]
    pub pipelines_before: Option<u64>,
    /// Pipelines tried so far by the port's own count ("1000 of 83553, 63 s", every 1000).
    #[serde(default)]
    pub pipelines_counted: Option<u64>,
    /// Lines the caller counted in the cache's `pipelines/warm-done.txt` (one per pipeline made),
    /// in all and when the pipeline step began: the count between the port's lines.
    #[serde(default)]
    pub pipe_file_lines: Option<u64>,
    #[serde(default)]
    pub pipe_file_base: Option<u64>,
    /// (caller's clock, pipelines made) for the rate.
    #[serde(default)]
    pub pipe_samples: Vec<(f64, u64)>,
    /// The library's "a of b" (every 500).
    #[serde(default)]
    pub library_count: Option<(u64, u64)>,
    pub warm_s: Option<f64>,
    pub library_s: Option<f64>,
    /// "ok" | "stopped" | "did_not_start" | "exited" once over
    pub outcome: Option<String>,
    pub ended_s: Option<f64>,
    pub last_line: String,
    /// The port numbers its steps itself ("step 2 of 3: ..."): its plan is known.
    #[serde(default)]
    pub port_steps: bool,
    /// The processes its pipeline step runs in: its plan line's "J processes", else the cap Bench
    /// set (1.0.12, [`crate::preloadcap`]); kept for the next preload's time left.
    #[serde(default)]
    pub pipeline_jobs: Option<u32>,
}

fn idx(p: Phase) -> usize {
    match p {
        Phase::Translate => 0,
        Phase::Warm => 1,
        Phase::Library => 2,
    }
}

impl PreloadWatch {
    /// Feeds one console line; returns an event to record when the preload starts, changes phase or ends.
    pub fn feed(&mut self, line: &str, now_s: f64) -> Option<Value> {
        let p = patterns();
        let l = line.trim();
        let num = |c: &regex::Captures, i: usize| c.get(i).and_then(|m| m.as_str().parse::<f64>().ok());
        let mut ev = None;
        // Arbor-mix's locked builds (play.rs forced_preload, 350fbe0): "FIRST START: this build preloads
        // its shaders ...", "NEW VERSION: this build preloads its shaders again ...", "PRELOADING
        // AGAIN: ...", then "step 1 of 3: translating shaders: starting"
        let start_words = l.contains("Preloading shaders") || l.contains("preloading shaders") || l.contains("has no pipelines made for this version")
            || l.contains("this build preloads its shaders") || l.starts_with("PRELOADING AGAIN:") || l.starts_with("step 1 of 3: translating shaders");
        if self.started_s.is_none() {
            let stepped = p.step.captures(l).and_then(|c| {
                let n = c[1].parse().ok()?;
                let of = c[2].parse().ok()?;
                step_phase(&c[3], n, of)
            });
            let first = if let Some(ph) = stepped {
                Some(ph)
            } else if start_words || p.translate.is_match(l) || p.translate_count.is_match(l) {
                Some(Phase::Translate)
            } else if l.contains("Pipeline warm-up") || p.make_plan.is_match(l) || p.warm_plan.is_match(l) {
                // a `warm` command's output starts with its plan
                Some(Phase::Warm)
            } else {
                None
            };
            if let Some(ph) = first {
                self.started_s = Some(now_s);
                self.phase = Some(ph);
                self.step_started[idx(ph)].get_or_insert(now_s);
                if self.steps.is_empty() {
                    self.steps.push(ph);
                }
                ev = Some(json!({"event": "preload-start", "line": l}));
            }
        }
        if self.started_s.is_none() || self.outcome.is_some() {
            return ev;
        }
        let stepped = p.step.captures(l).and_then(|c| {
            let (n, of) = (num(&c, 1)? as u64, num(&c, 2)? as u64);
            Some((step_phase(&c[3], n, of)?, of, c.get(4)?.as_str().trim().to_string()))
        });
        if let Some((ph, of, rest)) = stepped {
            // three steps (translate, pipelines, library) from the port itself: the plan
            if of == 3 && self.steps.iter().all(|s| [Phase::Translate, Phase::Warm, Phase::Library].contains(s)) {
                self.steps = vec![Phase::Translate, Phase::Warm, Phase::Library];
                self.port_steps = true;
            }
            if self.phase != Some(ph) {
                ev = ev.or(self.advance(ph, now_s).map(|_| json!({"event": "preload-phase", "phase": ph, "line": l})));
            }
            if let Some(c) = p.step_total.captures(&rest) {
                let (a, b) = (num(&c, 1).unwrap_or(0.0), num(&c, 2).unwrap_or(0.0));
                match ph {
                    Phase::Translate => {
                        self.done[0] = (num(&c, 3).unwrap_or(0.0) / 100.0).clamp(0.0, 0.99);
                        self.shaders = Some(a as u64);
                        self.translate_pct_seen = true;
                        self.last_count_s = Some(now_s);
                    }
                    Phase::Warm => {
                        self.pipelines_counted = Some(a as u64);
                        self.pipelines_to_warm.get_or_insert(b as u64);
                        self.update_pipes(now_s);
                    }
                    Phase::Library => {
                        self.done[2] = if b > 0.0 { (a / b).clamp(0.0, 0.99) } else { 0.99 };
                        self.library_count = Some((a as u64, b as u64));
                    }
                }
            } else if let Some(c) = p.step_count.captures(&rest) {
                let a = num(&c, 1).unwrap_or(0.0) as u64;
                match ph {
                    Phase::Translate => {
                        self.shaders = Some(a);
                        self.last_count_s = Some(now_s);
                        if let Some(t) = num(&c, 2) {
                            self.curve.push((t, a));
                        }
                        self.shaders = self.shaders.max(self.files);
                        self.update_translate_share();
                    }
                    Phase::Warm => {
                        self.pipelines_counted = Some(a);
                        self.update_pipes(now_s);
                    }
                    Phase::Library => {}
                }
            }
        } else if let Some(c) = p.translate.captures(l) {
            self.shaders = num(&c, 1).map(|x| x as u64);
            if self.expect.as_ref().is_some_and(|e| e.translatable() > 0) {
                // the build's total is known: the count against it. The file percentage is the
                // file being read, and stalls at the biggest one (Darner 8a7ff4c's play preload,
                // 2026-12-04: "file 27 of 34 (79 %)" from 1,000 shaders to 25,000, 85 s of 92)
                self.last_count_s = Some(now_s);
                let secs = l.rsplit(", ").next().and_then(|x| x.trim().strip_suffix(" s")).and_then(|x| x.parse::<f64>().ok());
                if let (Some(n), Some(t)) = (self.shaders, secs) {
                    self.curve.push((t, n));
                }
                self.shaders = self.shaders.max(self.files);
                self.update_translate_share();
            } else {
                self.done[0] = (num(&c, 4).unwrap_or(0.0) / 100.0).clamp(0.0, 1.0);
                self.translate_pct_seen = true;
            }
        } else if let Some(c) = p.translate_done.captures(l) {
            self.done[0] = 1.0;
            self.shaders = num(&c, 1).map(|x| x as u64);
            self.shaders_untranslated = num(&c, 2).map(|x| x as u64);
            self.translate_s = num(&c, 3);
            if let (Some(n), Some(t)) = (self.shaders, self.translate_s) {
                self.curve.push((t, n));
            }
            let next = self.next_step();
            ev = ev.or(Some(json!({"event": "preload-phase", "phase": "translate-done", "shaders": self.shaders, "seconds": self.translate_s,
                                   "next": next})));
            // the translation is over: the next sub-step starts now (longroad prints nothing until
            // its plan line, then its first count a minute later)
            if let Some(n) = next {
                self.advance(n, now_s);
            }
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
            ev = ev.or(self.advance(Phase::Warm, now_s).map(|_| json!({"event": "preload-phase", "phase": Phase::Warm, "line": l})));
        } else if let Some(c) = p.make_plan.captures(l) {
            ev = ev.or(self.advance(Phase::Warm, now_s).map(|_| json!({"event": "preload-phase", "phase": Phase::Warm, "line": l})));
            self.pipelines_known = num(&c, 1).map(|x| x as u64);
            self.pipelines_to_warm = num(&c, 2).map(|x| x as u64);
            self.pipelines_before = p.made_before.captures(l).and_then(|m| num(&m, 1)).map(|x| x as u64);
            self.pipeline_jobs = p.processes.captures(l).and_then(|m| num(&m, 1)).map(|x| x as u32).or(self.pipeline_jobs);
            if self.pipelines_to_warm == Some(0) {
                self.done[1] = 1.0;
            }
            self.update_pipes(now_s);
        } else if let Some(c) = p.warm_plan.captures(l) {
            ev = ev.or(self.advance(Phase::Warm, now_s).map(|_| json!({"event": "preload-phase", "phase": Phase::Warm, "line": l})));
            self.pipelines_known = num(&c, 1).map(|x| x as u64);
            self.pipelines_to_warm = num(&c, 2).map(|x| x as u64);
        } else if l.contains("nothing to warm") {
            ev = ev.or(self.advance(Phase::Warm, now_s).map(|_| json!({"event": "preload-phase", "phase": Phase::Warm, "line": l})));
            self.done[1] = 1.0;
            self.pipelines_made = Some(0);
        } else if let Some(c) = p.library_done.captures(l) {
            ev = ev.or(self.advance(Phase::Library, now_s).map(|_| json!({"event": "preload-phase", "phase": Phase::Library, "line": l})));
            self.done[2] = 1.0;
            self.library_s = num(&c, 3);
            if let (Some(a), Some(b)) = (num(&c, 1), num(&c, 2)) {
                self.library_count = Some((a as u64, b as u64));
            }
            self.step_ended[2].get_or_insert(now_s);
        } else if let Some(c) = p.library.captures(l) {
            ev = ev.or(self.advance(Phase::Library, now_s).map(|_| json!({"event": "preload-phase", "phase": Phase::Library, "line": l})));
            if let (Some(a), Some(b)) = (num(&c, 1), num(&c, 2)) {
                self.done[2] = if b > 0.0 { (a / b).clamp(0.0, 0.99) } else { 0.99 };
                self.library_count = Some((a as u64, b as u64));
            }
        } else if l.contains("into the pipeline library") {
            ev = ev.or(self.advance(Phase::Library, now_s).map(|_| json!({"event": "preload-phase", "phase": Phase::Library, "line": l})));
        } else if let Some(c) = p.warm_done.captures(l) {
            self.done[1] = 1.0;
            self.pipelines_made = num(&c, 1).map(|x| x as u64);
            self.warm_s = num(&c, 2);
            self.step_ended[1].get_or_insert(now_s);
            ev = ev.or(Some(json!({"event": "preload-phase", "phase": "warm-done", "made": self.pipelines_made, "seconds": self.warm_s})));
        } else if let Some(c) = p.warm.captures(l) {
            if self.phase == Some(Phase::Warm) {
                if let (Some(a), Some(b)) = (num(&c, 1), num(&c, 2)) {
                    self.pipelines_counted = Some(a as u64);
                    self.pipelines_to_warm.get_or_insert(b as u64);
                    self.update_pipes(now_s);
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

    /// The sub-steps in order: those expected, with the current one where it was not.
    fn plan(&self) -> Vec<Phase> {
        let mut s = self.steps.clone();
        if let Some(p) = self.phase {
            if !s.contains(&p) {
                s.push(p);
            }
        }
        if s.is_empty() {
            s.push(Phase::Translate);
        }
        s
    }

    /// The plan and the index of the current sub-step in it.
    fn cur(&self) -> (Vec<Phase>, usize) {
        let plan = self.plan();
        let i = self.phase.and_then(|p| plan.iter().position(|q| *q == p)).unwrap_or(0);
        (plan, i)
    }

    /// The sub-step after the current one, if any is expected.
    fn next_step(&self) -> Option<Phase> {
        let (plan, i) = self.cur();
        plan.get(i + 1).copied()
    }

    /// A later sub-step is still to come.
    pub fn later_steps(&self) -> bool {
        self.next_step().is_some()
    }

    /// (current sub-step, its number from 1, how many) for the display.
    pub fn part(&self) -> (Phase, usize, usize) {
        let (plan, i) = self.cur();
        (plan[i], i + 1, plan.len())
    }

    /// Moves to sub-step `ph` (forward only): the steps before it count in full from now on.
    fn advance(&mut self, ph: Phase, now_s: f64) -> Option<()> {
        if self.phase == Some(ph) {
            return None;
        }
        if !self.steps.contains(&ph) {
            // a sub-step the profile did not name: after the current one
            let at = self.phase.and_then(|p| self.steps.iter().position(|q| *q == p)).map(|i| i + 1).unwrap_or(self.steps.len());
            self.steps.insert(at.min(self.steps.len()), ph);
        }
        let (plan, i) = self.cur();
        let j = plan.iter().position(|q| *q == ph).unwrap_or(plan.len());
        if j <= i && self.phase.is_some() {
            return None;
        }
        if let Some(prev) = self.phase {
            let w = self.weights(&plan[i..]);
            let share: f64 = w[..(j - i).min(w.len())].iter().sum();
            self.base = (self.base + (1.0 - self.base) * share).clamp(self.base, 1.0);
            for p in &plan[i..j] {
                self.done[idx(*p)] = 1.0;
            }
            self.step_ended[idx(prev)].get_or_insert(now_s);
        }
        self.phase = Some(ph);
        self.step_started[idx(ph)].get_or_insert(now_s);
        if ph == Phase::Warm {
            self.pipe_file_base = self.pipe_file_lines;
        }
        Some(())
    }

    /// The expected seconds of a sub-step from this port's previous run (the pipelines scaled by
    /// how many are to make this time).
    pub fn expected_s(&self, p: Phase) -> Option<f64> {
        let e = self.expect.as_ref()?;
        match p {
            Phase::Translate => e.seconds,
            Phase::Warm => {
                let s = e.pipelines_s?;
                Some(match (self.pipelines_to_warm, e.pipelines) {
                    (Some(now), Some(then)) if then > 0 => s * now as f64 / then as f64,
                    (Some(0), _) => 0.0,
                    _ => s,
                })
            }
            Phase::Library => e.library_s,
        }
    }

    /// The shares of `rest` (the current sub-step and those after it): by their expected lengths
    /// when all are known, else by the fixed split.
    fn weights(&self, rest: &[Phase]) -> Vec<f64> {
        let exp: Option<Vec<f64>> = rest.iter().map(|p| self.expected_s(*p)).collect();
        let v = match exp {
            Some(v) if v.iter().sum::<f64>() > 0.0 => v,
            _ => rest.iter().map(|p| SPLIT[idx(*p)].1).collect(),
        };
        let sum: f64 = v.iter().sum::<f64>().max(1e-9);
        v.iter().map(|x| x / sum).collect()
    }

    /// Ends the preload (its own last line, or the command's exit for `exited`).
    pub fn end(&mut self, outcome: &str, now_s: f64, line: &str) -> Value {
        if self.outcome.is_none() {
            self.outcome = Some(outcome.into());
            self.ended_s = Some(now_s);
            if let Some(p) = self.phase {
                self.step_ended[idx(p)].get_or_insert(now_s);
            }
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
    /// translating (or has shown nothing yet) and never printed a percentage. A port such as
    /// hitman-v7's `shaders <game folder>` prints only "N shaders in the cache, S s".
    pub fn indeterminate(&self) -> bool {
        self.expect.is_none() && !self.translate_pct_seen && matches!(self.phase, None | Some(Phase::Translate))
    }

    /// Counting against a known total: the count is the share of the translation (a port that
    /// gives a total of its own, a percentage, is read as before).
    pub fn counting_to_total(&self) -> Option<u64> {
        if self.translate_pct_seen || !matches!(self.phase, None | Some(Phase::Translate)) {
            return None;
        }
        // the shaders that write a file (the ones that never translate leave none)
        self.expect.as_ref().map(|e| e.translatable()).filter(|t| *t > 0)
    }

    /// The caller counted the files in the cache's shader folders. Progress is the new files over
    /// the ones still to come (all of them for a cold cache); the port's own count counts when it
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

    /// The caller counted the lines added to the cache's `pipelines/warm-done.txt` since it began
    /// watching (one per pipeline made): between the port's own counts (every 1000).
    pub fn observe_pipeline_file(&mut self, lines: u64, now_s: f64) {
        if self.outcome.is_some() {
            return;
        }
        self.pipe_file_lines = Some(lines);
        if self.phase == Some(Phase::Warm) {
            self.pipe_file_base.get_or_insert(lines);
            self.update_pipes(now_s);
        }
    }

    /// Pipelines made so far in this step: the port's count or the file's, whichever is higher,
    /// never above the number to make.
    pub fn pipelines_now(&self) -> u64 {
        let file = match (self.pipe_file_lines, self.pipe_file_base) {
            (Some(n), Some(b)) => n.saturating_sub(b),
            _ => 0,
        };
        let n = self.pipelines_made.unwrap_or(0).max(self.pipelines_counted.unwrap_or(0)).max(file);
        match self.pipelines_to_warm {
            Some(m) => n.min(m),
            None => n,
        }
    }

    fn update_pipes(&mut self, now_s: f64) {
        let made = self.pipelines_now();
        if self.done[1] < 1.0 {
            if let Some(m) = self.pipelines_to_warm.filter(|m| *m > 0) {
                self.done[1] = (made as f64 / m as f64).clamp(0.0, 0.99);
            }
        }
        if self.pipe_samples.last().is_none_or(|s| s.1 != made || now_s - s.0 >= 5.0) {
            self.pipe_samples.push((now_s, made));
        }
        let keep_from = now_s - 2.0 * RATE_WINDOW_S;
        let drop = self.pipe_samples.iter().take_while(|s| s.0 < keep_from).count();
        if drop > 0 && self.pipe_samples.len() > drop + 1 {
            self.pipe_samples.drain(..drop);
        }
    }

    /// Pipelines made per second over the newest samples (up to [`RATE_WINDOW_S`], at least 20 s).
    pub fn pipe_rate(&self) -> Option<f64> {
        let last = *self.pipe_samples.last()?;
        let first = self.pipe_samples.iter().find(|s| last.0 - s.0 <= RATE_WINDOW_S)?;
        let (dt, dn) = (last.0 - first.0, last.1.saturating_sub(first.1));
        (dt >= 20.0 && dn > 0).then(|| dn as f64 / dt)
    }

    /// done[0] from the best count (files or the port's line) against the translation's total.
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
    /// (no earlier curve of this port: the rate so far, which is not linear).
    pub fn count_eta(&self, now_s: f64) -> Option<(f64, bool)> {
        let total = self.counting_to_total()?;
        if self.translate_s.is_some() {
            // over (a later sub-step, if any, has taken over by now)
            return Some((if self.later_steps() { 1.0 } else { 0.0 }, false));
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
        // the expected length of the whole translation, from cold runs (shadertotals::Store::prior):
        // before the first count, what is left of it; after, a floor under the pace so far, which
        // is not linear (longroad, 2026-12-04: 22,000 shaders in 55 s, the last 3,776 in 90 s), so
        // the time left does not start low and then climb
        let prior_left = self.expect.as_ref().and_then(|e| e.prior_s).filter(|p| p.is_finite() && *p > 0.0).map(|p| p - el);
        let by_pace = tl.filter(|t| *t >= 5.0 && n > base).map(|tl| {
            let rate = n.saturating_sub(base).max(1) as f64 / tl;
            // a count at a read's pace (cached files, thousands a second) is no translation: the
            // cold prior is no floor under it
            ((total.saturating_sub(n)) as f64 / rate - (el - tl), rate >= crate::shadertotals::CACHED_RATE)
        });
        let est = match by_pace {
            Some((p, true)) => Some(p),
            Some((p, false)) => Some(p.max(prior_left.unwrap_or(f64::MIN))),
            None => prior_left,
        };
        match est {
            Some(e) if e >= 1.0 => Some((e, true)),
            // every estimate is used up and the command still runs (the count stalled, or the port
            // still reads the game): never "about 1 s left" for minutes (the 2026-12-04 16:45
            // hitman-v7 run). Near the total it is finishing; else the time left is not known
            // (the step's time so far is shown)
            _ if n as f64 >= 0.97 * total as f64 && (n > base || prior_left.is_some()) => Some((0.5, true)),
            _ => None,
        }
    }

    /// The share of the current step by time: its time so far over that and its time left (None:
    /// neither is known). Keeps the bar moving while the port reads the game and nothing is
    /// counted yet (the 2026-12-04 16:45 run sat at 0 % for 78 s).
    fn time_share(&self, now_s: f64) -> Option<f64> {
        let el = self.step_elapsed_s(now_s);
        // over, or not begun (the port's first line may come a minute after the command began)
        if self.outcome.is_some() || el <= 0.0 {
            return None;
        }
        let whole = match self.step_left_s(now_s) {
            Some(l) => el + l.max(0.0),
            // no time left: by the prior, while the command runs past it
            None => self.expect.as_ref().and_then(|e| e.prior_s).filter(|p| p.is_finite() && *p > 0.0)?.max(el),
        };
        Some((el / whole.max(1e-9)).clamp(0.0, 0.95))
    }

    /// Fraction of the whole preload done: the steps before the current one in full, the current
    /// one by its share. Under 100 % while a later sub-step is still to come.
    pub fn fraction(&self) -> f64 {
        let (plan, i) = self.cur();
        let w = self.weights(&plan[i..]);
        let own = self.done[idx(plan[i])].clamp(0.0, 1.0);
        let f = (self.base + (1.0 - self.base) * w[0] * own).clamp(0.0, 1.0);
        if i + 1 < plan.len() {
            f.min(0.99)
        } else {
            f
        }
    }

    /// When the current sub-step began (caller's clock).
    pub fn step_origin(&self) -> Option<f64> {
        let (plan, i) = self.cur();
        if i == 0 {
            return self.origin_s.or(self.started_s).or(self.step_started[idx(plan[0])]);
        }
        self.step_started[idx(plan[i])].or(self.started_s)
    }

    /// Seconds the current sub-step has been running.
    pub fn step_elapsed_s(&self, now_s: f64) -> f64 {
        self.step_origin().map(|s| (now_s - s).max(0.0)).unwrap_or(0.0)
    }

    /// Seconds left in the current sub-step, from its own count and pace (None: not known).
    pub fn step_left_s(&self, now_s: f64) -> Option<f64> {
        let (plan, i) = self.cur();
        let later = i + 1 < plan.len();
        let p = plan[i];
        let el = self.step_elapsed_s(now_s);
        // by the step's own fraction and the time it has taken
        let pace = |d: f64| (self.active() && d >= 0.03 && el >= 10.0).then(|| el * (1.0 - d) / d);
        // by this port's previous run, while there is still time in it
        let learned = || self.expected_s(p).filter(|x| *x > el).map(|x| x - el);
        let floor = |x: f64| if later { x.max(1.0) } else { x };
        match p {
            Phase::Translate => {
                if self.counting_to_total().is_some() {
                    return self.count_eta(now_s).map(|e| floor(e.0));
                }
                if self.indeterminate() {
                    return None;
                }
                pace(self.done[0]).or_else(learned).map(floor)
            }
            Phase::Warm => {
                if self.done[1] >= 1.0 {
                    return Some(floor(0.0));
                }
                let m = self.pipelines_to_warm?;
                match self.pipe_rate() {
                    Some(r) => Some(((m.saturating_sub(self.pipelines_now())) as f64 / r).max(1.0)),
                    None => learned().map(floor),
                }
            }
            Phase::Library => {
                if self.done[2] >= 1.0 {
                    return Some(floor(0.0));
                }
                pace(self.done[2]).or_else(learned).map(floor)
            }
        }
    }

    /// The expected seconds of the sub-steps after the current one (None: one is not known).
    pub fn later_s(&self) -> Option<f64> {
        let (plan, i) = self.cur();
        plan[i + 1..].iter().map(|p| self.expected_s(*p).or_else(|| self.guessed_s(*p))).sum()
    }

    /// A later step's length with no earlier run of this port to go by: only the pipeline
    /// library of a port that numbers its steps itself ("step 3 of 3", Arbor-mix), the short last
    /// one (longroad, 2026-12-04: 2,400 pipelines in 40 s), so the time left of a first preload
    /// is told (rough) instead of "unknown" for 45 minutes.
    fn guessed_s(&self, p: Phase) -> Option<f64> {
        (self.port_steps && p == Phase::Library).then_some(LIBRARY_GUESS_S)
    }

    /// Seconds left in the whole preload: the current sub-step's and the later ones' (None: not
    /// known, never a made-up number).
    pub fn left_s(&self, now_s: f64) -> Option<f64> {
        if self.started_s.is_none() && self.counting_to_total().is_none() {
            return None;
        }
        Some(self.step_left_s(now_s)? + self.later_s()?)
    }

    /// No time left can be given and none is coming soon: a later sub-step of unknown length, or a
    /// step that has run a while with no count to go by.
    pub fn left_unknown(&self, now_s: f64) -> bool {
        if self.left_s(now_s).is_some() {
            return false;
        }
        self.later_s().is_none() || self.step_elapsed_s(now_s) >= 30.0
    }

    /// The step shown under the bar, starting lower case ("making pipelines: 41,200 of 83,553").
    pub fn step(&self) -> String {
        let th = crate::status::thousands;
        match self.phase {
            Some(Phase::Translate) | None if self.translate_s.is_some() => match self.shaders {
                Some(n) => format!("translating shaders: {} done", th(n)),
                None => "translating shaders: done".into(),
            },
            Some(Phase::Translate) | None if self.counting_to_total().is_some() => {
                let total = self.counting_to_total().unwrap_or(0);
                let base = self.files_base.unwrap_or(0);
                match self.shaders {
                    // nothing new yet over files already in the cache: never a count near the total
                    // in the first seconds (the 2026-12-04 16:45 run: "25,771 of about 25,776" while
                    // the port read the game for 78 s)
                    Some(n) if base > 0 && n <= base => format!("translating shaders: reading the game's shaders ({} already in the cache)", th(base)),
                    // never more done than the total shown (longroad translates 25,776 where another
                    // layer's run left 25,769 as the total)
                    Some(n) if n >= total => format!("translating shaders: {} so far, the last ones", th(n)),
                    Some(n) => format!("translating shaders: {} of about {}", th(n), th(total)),
                    None => "translating shaders: reading the game's shaders".into(),
                }
            }
            Some(Phase::Translate) => match self.shaders {
                Some(n) => format!("translating shaders: {} so far", th(n)),
                None => "translating shaders".into(),
            },
            Some(Phase::Warm) => match self.pipelines_to_warm {
                Some(m) => format!("making pipelines: {} of {}", th(self.pipelines_now()), th(m)),
                None => "making pipelines: starting".into(),
            },
            Some(Phase::Library) => match self.library_count {
                Some((a, b)) => format!("saving the pipeline library: {} of {}", th(a.min(b)), th(b)),
                None => "saving the pipeline library".into(),
            },
            None => String::new(),
        }
    }

    /// What the status shows of it (the runner's tick, about once a second).
    pub fn progress(&self, now_s: f64) -> crate::status::PreloadProgress {
        let counting = self.counting_to_total().is_some();
        let guessed = {
            let (plan, i) = self.cur();
            plan[i + 1..].iter().any(|p| self.expected_s(*p).is_none() && self.guessed_s(*p).is_some())
        };
        let rough = counting && self.count_eta(now_s).is_some_and(|e| e.1) || guessed;
        let (_, part, parts) = self.part();
        let shown = self.started_s.is_some() || counting;
        // counting against a total: the count's share, or the time's while nothing new is counted
        // (the precompile's part of the overall bar and the headline's "N % of the test" follow it)
        let time_share = if counting { self.time_share(now_s) } else { None };
        let fraction = match time_share {
            Some(t) => {
                let (plan, i) = self.cur();
                let by_time = self.base + (1.0 - self.base) * self.weights(&plan[i..])[0] * t;
                self.fraction().max(by_time.min(0.99))
            }
            None => self.fraction(),
        };
        crate::status::PreloadProgress {
            fraction,
            left_s: self.left_s(now_s),
            eta_rough: rough,
            step: self.step(),
            elapsed_s: self.origin_s.or(self.started_s).map(|s| (now_s - s).max(0.0)).unwrap_or(0.0),
            indeterminate: self.indeterminate(),
            count: self.shaders,
            // nothing counted and no time to go by: "starting" (with an expected length the bar
            // moves by time instead)
            starting: counting && self.shaders.unwrap_or(0) <= self.files_base.unwrap_or(0) && time_share.is_none(),
            part: part as u8,
            parts: if shown { parts as u8 } else { 0 },
            step_elapsed_s: self.step_elapsed_s(now_s),
            step_left_s: self.step_left_s(now_s),
            left_unknown: self.left_unknown(now_s),
        }
    }

    /// The run.json / event record.
    pub fn record(&self) -> Value {
        let span = |p: Phase| match (self.step_started[idx(p)], self.step_ended[idx(p)]) {
            (Some(a), Some(b)) => json!(((b - a) * 10.0).round() / 10.0),
            _ => Value::Null,
        };
        json!({"started": self.started_s.is_some(), "outcome": self.outcome, "seconds": self.seconds(),
               "translate_s": self.translate_s, "shaders": self.shaders, "shaders_untranslated": self.shaders_untranslated,
               "pipelines_known": self.pipelines_known, "pipelines_before": self.pipelines_before,
               "pipelines_to_warm": self.pipelines_to_warm, "pipelines_made": self.pipelines_made, "pipelines_now": self.pipelines_now(),
               "warm_s": self.warm_s, "library_s": self.library_s, "translate_total": self.translate_total(), "curve": self.curve,
               "pipeline_jobs": self.pipeline_jobs,
               "files_before": self.files_base, "files_after": self.files, "files_at_start": self.files_at_start,
               "steps": self.plan(), "step_seconds": {"translate": span(Phase::Translate), "warm": span(Phase::Warm), "library": span(Phase::Library)}})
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
        w.expect = Some(crate::shadertotals::Expect { total: 25985, untranslated, curve: vec![], seconds: None, ..Default::default() });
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
        // 12,884 of 25,769 translatable files after 40 s, the port still silent
        w.observe_files(12884, 140.0);
        assert!((w.fraction() - 0.5).abs() < 0.001, "{}", w.fraction());
        assert_eq!(w.step(), "translating shaders: 12,884 of about 25,769");
        let (left, rough) = w.count_eta(140.0).unwrap();
        assert!(rough && (left - 40.0).abs() < 3.0, "{left}");
        // all of them: held under 100 % until the command ends
        w.observe_files(25769, 180.0);
        assert!((w.fraction() - 0.99).abs() < 1e-9);
        // the port's own count counts when it is higher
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

    /// The 2026-12-04 16:45 hitman-v7 "Warm shaders and run": a stale cache (other settings) of
    /// 25,771 files, all reusable; `shaders <game folder>` read the game for 78 s, then printed its
    /// counts (prewarm-1-shaders.txt) up to 25,769 at 88 s. Prior: its earlier full-cache run read
    /// for 65 s (shadertotals::Prior::read_s) plus 5 shaders.
    fn hitman_full_cache_watch() -> PreloadWatch {
        let mut w = PreloadWatch { files_base: Some(25771), files_at_start: Some(25771), steps: vec![Phase::Translate], ..Default::default() };
        w.expect = Some(crate::shadertotals::Expect { total: 25985, untranslated: 209, prior_s: Some(65.03), ..Default::default() });
        w.origin_s = Some(0.0);
        w
    }

    fn hitman_count_lines() -> Vec<(f64, String)> {
        let mut v: Vec<(f64, String)> = (1..=25u64).map(|k| (78.0 + k as f64 * 0.4, format!("{} shaders in the cache, {} s", k * 1000, 78 + k * 2 / 5))).collect();
        v.push((88.2, "25769 shaders in the cache, 216 do not translate, 88 s".into()));
        v
    }

    #[test]
    fn a_stale_cache_read_back_never_says_1_s_left_or_0_percent() {
        let mut w = hitman_full_cache_watch();
        let lines = hitman_count_lines();
        let mut li = 0;
        let mut one_s = 0;
        for t in 1..=90u32 {
            let t = t as f64;
            w.observe_files(25771, t);
            while li < lines.len() && lines[li].0 <= t {
                w.feed(&lines[li].1, lines[li].0);
                li += 1;
            }
            let p = w.progress(t);
            if t <= 88.0 {
                // never a count near the total while nothing new is written
                assert!(!p.step.contains("of about"), "{t}: {}", p.step);
                // "about 1 s left" for one tick at most: the prior's rest, then "finishing" (under 1 s)
                if p.step_left_s.is_some_and(|l| (1.0..2.0).contains(&l)) {
                    one_s += 1;
                }
                assert!(one_s <= 1, "{t}: {p:?}");
            }
            if t == 40.0 {
                assert_eq!(p.step, "translating shaders: reading the game's shaders (25,771 already in the cache)");
                let l = p.step_left_s.unwrap();
                assert!((l - 25.0).abs() < 1.0, "{l}");
                // the bar moves by time: 40 of 65 s
                assert!(!p.starting && (p.fraction - 40.0 / 65.03).abs() < 0.02, "{p:?}");
            }
            if t == 70.0 {
                // the prior is used up, the port still reads: finishing, the bar under its end
                assert!(p.step_left_s.unwrap() < 1.0 && p.left_s.unwrap() < 1.0, "{p:?}");
                assert!(p.fraction > 0.9 && p.fraction < 1.0, "{p:?}");
                let lines = crate::status::preload_lines(&p);
                assert!(lines[2].text.ends_with("finishing"), "{:?}", lines[2].text);
            }
        }
        assert_eq!(w.translate_s, Some(88.0));
    }

    #[test]
    fn a_cache_of_another_translator_counts_from_0_with_the_whole_prior() {
        // the caller counts only the files written since the command began, from a base of 0
        let mut w = PreloadWatch { files_base: Some(0), files_at_start: Some(25771), steps: vec![Phase::Translate], ..Default::default() };
        w.expect = Some(crate::shadertotals::Expect { total: 25985, untranslated: 216, prior_s: Some(150.0), ..Default::default() });
        w.origin_s = Some(0.0);
        w.observe_files(0, 1.0);
        let p = w.progress(1.0);
        assert_eq!(p.step, "translating shaders: 0 of about 25,769");
        assert!((p.step_left_s.unwrap() - 149.0).abs() < 0.5, "{p:?}");
        // half of them written at 60 s: half done, the time left never under the prior's rest
        w.observe_files(12884, 60.0);
        let p = w.progress(60.0);
        assert_eq!(p.step, "translating shaders: 12,884 of about 25,769");
        assert!((p.fraction - 0.5).abs() < 0.01, "{p:?}");
        assert!(p.step_left_s.unwrap() >= 90.0 - 1e-6, "{p:?}");
    }

    #[test]
    fn a_stalled_count_is_never_1_s_left_for_minutes() {
        let mut w = PreloadWatch { files_base: Some(0), steps: vec![Phase::Translate], ..Default::default() };
        w.expect = Some(crate::shadertotals::Expect { total: 25985, untranslated: 216, prior_s: Some(60.0), ..Default::default() });
        w.origin_s = Some(0.0);
        for t in 1..=40u32 {
            w.observe_files(t as u64 * 300, t as f64);
        }
        // 12,000 counted at 40 s, then nothing new while the command runs
        for t in 41..=400u32 {
            w.observe_files(12000, t as f64);
            let p = w.progress(t as f64);
            if let Some(l) = p.step_left_s {
                assert!(l >= 1.5 || l < 1.0, "{t}: {l}");
            }
            if t >= 100 {
                // far from the total: not "finishing", the time left not known, the time so far shown
                assert_eq!(p.step_left_s, None, "{t}");
                assert!(p.left_unknown, "{t}");
                let lines = crate::status::preload_lines(&p);
                assert!(lines[2].text.contains(&format!("{} so far", crate::status::clock(t as f64))) && lines[2].text.ends_with("time left unknown"),
                        "{:?}", lines[2].text);
                assert!(p.fraction >= 12000.0 / 25769.0 - 1e-9, "{p:?}");
            }
        }
        // near the total and stalled: finishing
        w.observe_files(25600, 401.0);
        let p = w.progress(460.0);
        assert!(p.step_left_s.unwrap() < 1.0, "{p:?}");
    }

    #[test]
    fn shader_files_are_reusable_unless_another_translator_made_them() {
        let st = |tr: &str, build: &str| json!({"state": "stale", "evidence": {"translator_match": tr, "build_match": build}});
        assert!(!shader_files_reusable(&st("mismatch", "match")).0);
        assert!(shader_files_reusable(&st("match", "mismatch")).0);
        assert!(!shader_files_reusable(&st("unknown", "mismatch")).0);
        // the 16:45 run: stale for other settings, the same port executable
        assert!(shader_files_reusable(&st("unknown", "match")).0);
        assert!(shader_files_reusable(&json!({"state": "cold"})).0);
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
        // 1.0.17: the whole-game translation is dropped, never run
        assert_eq!(c.commands.len(), 1);
        assert!(c.commands[0].needs_book && c.commands[0].name == "warm");
        assert_eq!(c.retired, vec!["shaders shaders {game_dir}"]);
        assert_eq!(c.path_name(), "warm-used");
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
            "layer_files": {"compiled_pipeline_files": 3}, "notes": ["made by another port executable"]}});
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

    /// Arbor-mix's locked builds announce their forced preload in words of their own (play.rs
    /// forced_preload, 350fbe0): each announcement, or its first step's line, starts the watch.
    #[test]
    fn arbor_locked_preload_lines_start_the_watch() {
        for l in [
            "FIRST START: this build preloads its shaders before it plays. This one is short (a few minutes).",
            "NEW VERSION: this build preloads its shaders again before it plays, with the pipelines the game",
            "PRELOADING AGAIN: the game wrote down many new pipelines since the last preload, and they are",
            "step 1 of 3: translating shaders: starting",
        ] {
            let mut w = PreloadWatch { steps: vec![Phase::Translate, Phase::Warm, Phase::Library], ..Default::default() };
            assert_eq!(w.feed(l, 1.0).map(|e| e["event"].clone()), Some(json!("preload-start")), "{l}");
            assert!(w.active(), "{l}");
        }
        let mut w = PreloadWatch::default();
        assert!(w.feed("Arbor-mix FPS: a locked build; it plays the profile it was built with and nothing else.", 0.0).is_none());
        assert!(!w.active());
    }

    #[test]
    fn preload_progress() {
        let mut w = PreloadWatch { steps: vec![Phase::Translate, Phase::Warm, Phase::Library], ..Default::default() };
        assert!(w.feed("Log: C:/x/victory.log", 0.0).is_none());
        assert!(!w.active());
        assert_eq!(w.feed("The shader cache has no pipelines made for this version: preloading shaders before the game starts.", 1.0).unwrap()["event"], "preload-start");
        w.feed("Preloading on 16 threads at a time", 1.0);
        w.feed("12000 shaders in the cache, file 3 of 10 (40 %, 38 % of bytes), 20 s", 21.0);
        // the fixed split: translating is 25 % of the preload
        assert!((w.fraction() - 0.1).abs() < 1e-9, "{}", w.fraction());
        assert!(w.step_left_s(21.0).unwrap() > 0.0);
        // making pipelines has no known length yet: the whole time left is not known
        assert_eq!(w.left_s(21.0), None);
        assert!(w.left_unknown(21.0));
        let e = w.feed("30000 shaders in the cache, 12 do not translate, 50 s", 51.0).unwrap();
        assert_eq!(e["phase"], "translate-done");
        assert_eq!(e["next"], "warm");
        // the next sub-step starts at once
        assert_eq!(w.phase, Some(Phase::Warm));
        assert!((w.fraction() - 0.25).abs() < 1e-9);
        assert_eq!(w.step(), "making pipelines: starting");
        assert!(w.feed("Pipeline warm-up: reading the book", 52.0).is_none());
        w.feed("9000 pipelines known, 6000 to warm, named in early-pipelines.txt; 6000 to make, 8 processes", 52.0);
        assert_eq!((w.pipelines_known, w.pipelines_to_warm), (Some(9000), Some(6000)));
        // the processes it makes them in (1.0.12: the next preload's time left scales with them)
        assert_eq!(w.pipeline_jobs, Some(8));
        assert_eq!(w.record()["pipeline_jobs"], 8);
        w.feed("3000 of 6000, 30 s", 82.0);
        assert!((w.fraction() - (0.25 + 0.75 * (0.65 / 0.75) * 0.5)).abs() < 1e-9, "{}", w.fraction());
        assert_eq!(w.step(), "making pipelines: 3,000 of 6,000");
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
        w.expect = Some(crate::shadertotals::Expect { total: 25985, untranslated: 216, curve: vec![], seconds: None, ..Default::default() });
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
        assert!(w.step().contains("translating shaders: 2,000 of about 25,769"), "{}", w.step());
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
        w.expect = Some(crate::shadertotals::Expect { total: 25985, untranslated: 216, curve: prev, seconds: Some(174.0), ..Default::default() });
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

    /// longroad's own lines (owner's run 20261204-151841, `longroad.exe play ... --dlss dlaa` with
    /// LONGROAD_PRELOAD=1): times on the caller's clock are the port's seconds plus 2.
    fn longroad_translate() -> Vec<(f64, &'static str)> {
        vec![(1.0, "Preloading shaders: every shader of the title is translated, then the pipelines the game"),
             (9.0, "1000 shaders in the cache, 7 s"), (68.0, "22000 shaders in the cache, 66 s"), (112.0, "23000 shaders in the cache, 110 s"),
             (153.0, "24000 shaders in the cache, 151 s"), (154.0, "25000 shaders in the cache, 152 s"),
             (158.0, "25776 shaders in the cache, 209 do not translate, 156 s")]
    }

    const LR_PLAN: &str = "83553 pipelines known, 0 made before (ea092c075040b227, on NVIDIA GeForce RTX 5070 Ti), 0 bad; 83553 to make, 16 processes";

    fn three_steps() -> Vec<Phase> {
        vec![Phase::Translate, Phase::Warm, Phase::Library]
    }

    fn texts_of(p: &crate::status::PreloadProgress) -> Vec<String> {
        crate::status::preload_lines(p).into_iter().map(|l| l.text).collect()
    }

    #[test]
    fn longroad_full_preload_has_a_pipeline_step_and_never_shows_0_s_left() {
        let mut w = PreloadWatch { steps: three_steps(), ..Default::default() };
        // the game's total from the seed (hitman-v7: 216 do not translate, so 25,769 files)
        w.expect = Some(crate::shadertotals::Expect { total: 25985, untranslated: 216, ..Default::default() });
        for (t, l) in longroad_translate().iter().take(6) {
            w.feed(l, *t);
        }
        assert_eq!(w.part(), (Phase::Translate, 1, 3));
        assert!(w.step().starts_with("translating shaders: 25,000 of about 25,769"), "{}", w.step());
        // the fixed split: translating is a quarter of the precompile
        assert!(w.fraction() < 0.25, "{}", w.fraction());
        let e = w.feed(longroad_translate()[6].1, 158.0).unwrap();
        assert_eq!((e["phase"].as_str(), e["shaders"].as_u64()), (Some("translate-done"), Some(25776)));
        // the translation is over: making pipelines is the step now, the bar a quarter in
        assert_eq!(w.part(), (Phase::Warm, 2, 3));
        assert!((w.fraction() - 0.25).abs() < 1e-9);
        // the plan line, then 16 processes print nothing for a minute
        assert!(w.feed(LR_PLAN, 158.0).is_none(), "already in the pipeline step");
        assert_eq!((w.pipelines_known, w.pipelines_before, w.pipelines_to_warm), (Some(83553), Some(0), Some(83553)));
        for now in [160.0, 200.0, 220.0] {
            let p = w.progress(now);
            let t = texts_of(&p);
            assert!(!t.iter().any(|l| l.contains("0 s left") || l.contains(" 100 %")), "{t:?}");
            assert!(p.fraction < 0.99 && p.left_s.is_none() && p.left_unknown, "{p:?}");
            assert!(t[0].ends_with("time left unknown"), "{t:?}");
            assert_eq!(t[2], format!("Making pipelines: 0 of 83,553 (part 2 of 3) \u{b7} {} so far \u{b7} time left unknown",
                                     crate::status::clock(now - 158.0)), "{t:?}");
        }
        // the cache's warm-done.txt grows between the port's counts (every 1000)
        w.observe_pipeline_file(0, 158.0); // taken as the base only if none was set at the step's start
        w.observe_pipeline_file(400, 200.0);
        assert_eq!(w.pipelines_now(), 400);
        w.feed("1000 of 83553, 63 s", 223.0);
        w.observe_pipeline_file(1500, 236.0);
        w.feed("2000 of 83553, 106 s", 266.0);
        w.observe_pipeline_file(2100, 270.0);
        assert_eq!(w.pipelines_now(), 2100);
        for (t, n) in [(290.0, "3000 of 83553, 130 s"), (314.0, "4000 of 83553, 154 s"), (340.0, "5000 of 83553, 180 s")] {
            w.feed(n, t);
        }
        let p = w.progress(340.0);
        // about 1000 every 25 s now: 78,553 to go is about 33 min
        let own = p.step_left_s.unwrap();
        assert!(own > 25.0 * 60.0 && own < 45.0 * 60.0, "{own}");
        assert_eq!(p.step, "making pipelines: 5,000 of 83,553");
        // the library's length is not known yet: the whole time left is not either
        assert!(p.left_s.is_none() && p.left_unknown);
        let t = texts_of(&p);
        assert!(t[2].starts_with("Making pipelines: 5,000 of 83,553 (part 2 of 3) \u{b7} 3:02 so far \u{b7} about "), "{t:?}");
        assert!(!t.iter().any(|l| l.contains("0 s left")), "{t:?}");
        assert!(p.fraction > 0.25 && p.fraction < 0.35, "{}", p.fraction);
        // all made: held under 100 % until the port's own line, then the library
        w.observe_pipeline_file(83553, 2400.0);
        assert!(w.fraction() < 0.99 && w.done[1] <= 0.99);
        w.feed("83553 made in 2240 s (12 have no host pipeline, 0 ended their process); ms each: median 300.0, p90 900.0, p99 2000.0, most 9000, sum 30000 s", 2402.0);
        w.feed("into the pipeline library: 2400 pipelines (loading and slow ones), 16 threads", 2402.0);
        assert_eq!(w.part(), (Phase::Library, 3, 3));
        w.feed("500 of 2400 in the library, 10 s", 2412.0);
        assert_eq!(w.step(), "saving the pipeline library: 500 of 2,400");
        w.feed("2400 of 2400 in the pipeline library in 40 s", 2442.0);
        assert_eq!(w.feed("Shaders preloaded in 40.7 min. Starting the game.", 2443.0).unwrap()["outcome"], "ok");
        // what the next preload of this port goes by
        let r = w.record();
        assert_eq!((r["warm_s"].as_f64(), r["pipelines_made"].as_u64(), r["library_s"].as_f64()), (Some(2240.0), Some(83553), Some(40.0)));
        assert_eq!(r["steps"], json!(["translate", "warm", "library"]));
        assert_eq!(r["step_seconds"]["warm"], json!(2244.0));
    }

    #[test]
    fn earlier_durations_weight_the_sub_steps() {
        let mut w = PreloadWatch { steps: three_steps(), ..Default::default() };
        // this port's previous preload: 156 s translating, 2240 s for 83,553 pipelines, 40 s library
        w.expect = Some(crate::shadertotals::Expect { total: 25985, untranslated: 216, layer_untranslated: Some(209), seconds: Some(156.0),
            curve: vec![(7.0, 1000), (152.0, 25000)], pipelines_s: Some(2240.0), pipelines: Some(83553), library_s: Some(40.0), prior_s: None, pipelines_jobs: None });
        w.origin_s = Some(0.0);
        // the port's own total: 25,776 files, not the 25,769 another port left
        assert_eq!(w.counting_to_total(), Some(25776));
        w.feed("Preloading shaders: every shader of the title is translated", 0.0);
        w.feed("25000 shaders in the cache, 152 s", 152.0);
        // translating is 156 / 2436 of the bar
        let tshare = 156.0 / (156.0 + 2240.0 + 40.0);
        assert!(w.fraction() < tshare && w.fraction() > 0.9 * tshare, "{} {tshare}", w.fraction());
        // the whole time left: the translation's own plus the later steps' learned lengths
        let left = w.left_s(152.0).unwrap();
        assert!(left > 2280.0 && left < 2300.0, "{left}");
        w.feed("25776 shaders in the cache, 209 do not translate, 156 s", 156.0);
        assert!((w.fraction() - tshare).abs() < 1e-9);
        // fewer pipelines to make this time: the step's expected length scales with them
        w.feed("83553 pipelines known, 41776 made before (ea092c075040b227, on NVIDIA GeForce RTX 5070 Ti), 0 bad; 41777 to make, 16 processes", 157.0);
        let exp = w.expected_s(Phase::Warm).unwrap();
        assert!((exp - 2240.0 * 41777.0 / 83553.0).abs() < 1e-6, "{exp}");
        // known lengths: the time left is given from the start of the step
        let p = w.progress(160.0);
        assert!(p.left_s.is_some_and(|l| l > 1000.0) && !p.left_unknown, "{p:?}");
        let mut c = w.clone();
        // the share already shown never goes back
        let before = c.fraction();
        c.feed("into the pipeline library: 10 pipelines", 170.0);
        assert!(c.fraction() >= before);
        // with no earlier run at all: the fixed split favours the pipelines
        let s = PreloadWatch { steps: three_steps(), phase: Some(Phase::Translate), ..Default::default() };
        let w3 = s.weights(&three_steps());
        assert!(w3[1] > w3[0] + w3[2], "{w3:?}");
    }

    #[test]
    fn a_count_above_the_expected_total_is_never_shown_as_done_over_total() {
        let mut w = PreloadWatch { steps: vec![Phase::Translate], ..Default::default() };
        w.expect = Some(crate::shadertotals::Expect { total: 25985, untranslated: 216, ..Default::default() });
        w.feed("25000 shaders in the cache, 152 s", 152.0);
        w.feed("25776 shaders in the cache, 159 s", 159.0);
        assert_eq!(w.step(), "translating shaders: 25,776 so far, the last ones");
        assert!(w.fraction() <= 0.99);
        let t = texts_of(&w.progress(160.0));
        assert!(!t.iter().any(|l| l.contains("of about 25,769")), "{t:?}");
        // the final line: done, the count it gives
        w.feed("25776 shaders in the cache, 209 do not translate, 156 s", 161.0);
        assert_eq!(w.step(), "translating shaders: 25,776 done");
        let t = texts_of(&w.progress(161.0));
        assert!(!t.iter().any(|l| l.contains("0 s left")), "{t:?}");
    }

    #[test]
    fn the_full_preload_is_retired() {
        // longroad's old table, prefix substituted: a `[prewarm.full]` left in a profile is never read
        let prof = json!({"prewarm": {"mode": "commands",
            "commands": [{"name": "shaders", "args": ["shaders", "{game_dir}"], "env": {"LONGROAD_EARLY_DEPTH": "1"}}],
            "full": {"mode": "explicit-preload", "cold_env": {"LONGROAD_PRELOAD": "1"}}}});
        let s = Spec::from_profile(&prof).unwrap();
        assert_eq!(s.mode, Mode::Commands);
        assert!(!s.full_available && !s.full && s.cold_env.is_empty());
        // 1.0.17: its `shaders` command is dropped too: nothing runs before the game
        assert!(s.commands.is_empty() && !s.precompiles());
        assert_eq!(s.retired.len(), 1);
        assert_eq!(s.path_name(), "in-game");
        assert!(s.steps.is_empty());
        // the old opt-in changes nothing: no full-preload variable, the same spec
        let f = Spec::from_profile_with(&prof, true).unwrap();
        assert_eq!(f, s);
        for spec in [&s, &f] {
            let mut env = IndexMap::new();
            let mut argv: Vec<String> = vec!["longroad.exe".into(), "play".into()];
            adjust_launch(&mut argv, &mut env, Some("--set"), spec, false, true);
            assert!(!env.contains_key("LONGROAD_PRELOAD"));
            assert_eq!(does_full_preload(spec, "LONGROAD"), None);
        }
    }

    /// The VIctory family's table (kilo-nvidia, VIctory-NVIDIA; prefix substituted), 1.0.17: nothing
    /// before the game, or `warm --used` alone for a used list of 1000 or more.
    fn victory_table() -> Value {
        json!({"prewarm": {"mode": "commands", "requires_exe_string": "has no pipelines made for this version",
            "used": {"mode": "commands", "used_min": 1000,
                     "commands": [{"name": "warm", "args": ["warm", "--used"], "needs_book": true, "launch_set_env": true}]},
            "full": {"mode": "play-preload", "omit_set": ["VICTORY_WARMUP_RESTART"]}}})
    }

    /// The 1.0.16 table: a whole-game `shaders` command and play's own used preload.
    fn victory_table_1016() -> Value {
        json!({"prewarm": {"mode": "commands", "requires_exe_string": "has no pipelines made for this version",
            "commands": [{"name": "shaders", "args": ["shaders", "{game_dir}"], "launch_set_env": true}],
            "used": {"mode": "play-preload", "omit_set": ["VICTORY_WARMUP_RESTART"], "used_min": 1000}}})
    }

    fn victory_argv() -> Vec<String> {
        ["victory.exe", "play", "g.exe", "--set", "VICTORY_WARMUP_RESTART=0", "--set", "VICTORY_BVH_BUILDER=1"].iter().map(|s| s.to_string()).collect()
    }

    /// Owner, 2026-12-05: "for all layers: never build all shaders". A cold cache without a long
    /// enough used list runs nothing before the game: the warm-up route translates the shaders and
    /// makes the pipelines it uses.
    #[test]
    fn victory_cold_cache_without_a_list_runs_nothing_before_the_game() {
        let prof = victory_table();
        let base = Spec::from_profile(&prof).unwrap();
        let used = Spec::used_from_profile(&prof).unwrap();
        assert_eq!((base.mode, base.path_name()), (Mode::Commands, "in-game"));
        assert!(!base.full_available && base.used_available && !base.full && !base.used && !base.precompiles());
        assert_eq!((used.mode, used.path_name(), used.used_min), (Mode::Commands, "warm-used", 1000));
        assert!(used.commands.len() == 1 && used.commands[0].launch_set_env && used.commands[0].needs_book && used.used && !used.full);
        assert_eq!(used.requires_exe_string, base.requires_exe_string, "the used path keeps the base's gate");
        assert_eq!(does_whole_game_translation(&base), None);
        assert_eq!(does_whole_game_translation(&used), None);
        assert_eq!(does_full_preload(&used, "VICTORY"), None);
        for facts in [CacheFacts::default(),                                                           // nothing at all
                      CacheFacts { book: true, used_lines: 0, made_pipelines: false },                 // a seeded book, no list
                      CacheFacts { book: true, used_lines: 999, made_pipelines: false },               // a list under 1000
                      CacheFacts { book: false, used_lines: 2400, made_pipelines: false },             // a list but no book
                      CacheFacts { book: true, used_lines: 2400, made_pipelines: true }] {             // play's preload would not run
            let (take, rec) = choose_path(&base, Some(&used), &facts, false);
            assert!(!take, "{facts:?}");
            assert_eq!(rec["taken"], "in-game", "{facts:?}");
            assert!(rec["why"].as_str().unwrap().contains("the warm-up route translates the shaders"), "{rec}");
            assert_eq!(rec["used_lines"], facts.used_lines);
        }
        // the launch keeps the restart key: play preloads nothing
        let mut argv = victory_argv();
        let mut env = IndexMap::new();
        let adj = adjust_launch(&mut argv, &mut env, Some("--set"), &base, false, true);
        assert_eq!(argv, victory_argv(), "{adj}");
        assert!(env.is_empty());
    }

    #[test]
    fn victory_with_a_used_list_of_1000_makes_only_those_pipelines() {
        let prof = victory_table();
        let (base, used) = (Spec::from_profile(&prof).unwrap(), Spec::used_from_profile(&prof).unwrap());
        for n in [1000u64, 2400] {
            let facts = CacheFacts { book: true, used_lines: n, made_pipelines: false };
            let (take, rec) = choose_path(&base, Some(&used), &facts, false);
            assert!(take, "{n}");
            assert_eq!(rec["taken"], "warm-used");
            assert_eq!(rec["used_min"], 1000);
            // `warm --used` before the game; the launch itself unchanged (the restart key stays:
            // play preloads nothing)
            let mut argv = victory_argv();
            adjust_launch(&mut argv, &mut IndexMap::new(), Some("--set"), &used, false, true);
            assert_eq!(argv, victory_argv());
        }
        // a warm cache: nothing, the launch unchanged
        let (take, rec) = choose_path(&base, Some(&used), &CacheFacts { book: true, used_lines: 2400, made_pipelines: false }, true);
        assert!(!take);
        assert_eq!(rec["taken"], "none");
        // a used_min under the port's own is raised to it
        let mut low = prof.clone();
        low["prewarm"]["used"]["used_min"] = json!(10);
        assert_eq!(Spec::used_from_profile(&low).unwrap().used_min, USED_LIST_MIN);
    }

    #[test]
    fn victory_full_preload_is_unreachable() {
        // the old `full` table (play's preload of the whole book) is never taken, opt-in or not
        let prof = victory_table();
        let f = Spec::from_profile_with(&prof, true).unwrap();
        assert!(!f.full && !f.used && f.commands.is_empty());
        assert_eq!((f.mode, f.path_name()), (Mode::Commands, "in-game"));
        let (take, rec) = choose_path(&f, Some(&Spec::used_from_profile(&prof).unwrap()),
                                      &CacheFacts { book: true, used_lines: 0, made_pipelines: false }, false);
        assert!(!take);
        assert_eq!(rec["taken"], "in-game");
        let mut argv = victory_argv();
        adjust_launch(&mut argv, &mut IndexMap::new(), Some("--set"), &f, false, true);
        assert!(argv.iter().any(|a| a == "VICTORY_WARMUP_RESTART=0"), "the restart key stays: play preloads nothing");
        assert!(does_full_preload(&f, "VICTORY").is_none());
        assert!(does_full_preload(&Spec::from_profile(&prof).unwrap(), "VICTORY").is_none());
        assert!(does_full_preload(&Spec::used_from_profile(&prof).unwrap(), "VICTORY").is_none());
    }

    /// 1.0.17: the 1.0.16 table's whole-game translations are recognised: its `shaders` command
    /// (dropped, never run) and play's own used preload (`victory preload` translates the whole
    /// game before the used pipelines).
    #[test]
    fn whole_game_translations_are_recognised() {
        let old = victory_table_1016();
        let base = Spec::from_profile(&old).unwrap();
        assert!(base.commands.is_empty(), "the `shaders` command never runs");
        assert!(does_whole_game_translation(&base).unwrap().contains("dropped"));
        let old_used = Spec::used_from_profile(&old).unwrap();
        assert!(does_whole_game_translation(&old_used).unwrap().contains("every shader of the game"));
        // and such a used path is never taken, even with a long used list
        let (take, rec) = choose_path(&base, Some(&old_used), &CacheFacts { book: true, used_lines: 2400, made_pipelines: false }, false);
        assert!(!take, "{rec}");
        assert!(rec["why"].as_str().unwrap().contains("never taken"), "{rec}");
        let one =|t: Value| Spec::from_profile(&json!({"prewarm": t})).unwrap();
        assert!(does_whole_game_translation(&one(json!({"mode": "explicit-preload", "cold_env": {"X_PRELOAD": "1"}}))).is_some());
        assert!(does_whole_game_translation(&one(json!({"mode": "commands", "commands": [{"name": "t", "args": ["shaders", "g"]}]}))).is_some());
        assert_eq!(does_whole_game_translation(&one(json!({"mode": "commands", "commands": [{"name": "warm", "args": ["warm", "--used"], "needs_book": true}]}))), None);
        assert_eq!(does_whole_game_translation(&one(json!({"mode": "commands"}))), None);
    }

    /// 1.0.17: the plan's line on what runs before the game, in plain words.
    #[test]
    fn the_plan_says_what_runs_before_the_game() {
        let none = CacheFacts { book: false, used_lines: 0, made_pipelines: false };
        let prof = victory_table();
        let (b, u) = (Spec::from_profile(&prof).unwrap(), Spec::used_from_profile(&prof).unwrap());
        let l = before_game_line(&b, Some(&u), &none);
        assert!(l.starts_with("before the game (cache not warm): nothing; `warm --used` instead when the cache holds a pipeline book and a list of at least 1000"), "{l}");
        assert!(l.ends_with("(now: no book, 0 listed)"), "{l}");
        let env = Spec::from_profile(&json!({"prewarm": {"mode": "commands", "commands": [
            {"name": "shaders", "args": ["shaders", "{game_dir}"]}, {"name": "warm", "args": ["warm", "--used"], "needs_book": true}]}})).unwrap();
        let l = before_game_line(&env, None, &none);
        assert_eq!(l, "before the game (cache not warm): `warm --used` (only with a pipeline book in the cache; there is none yet: skipped); \
                       never run: shaders shaders {game_dir} (it would translate the whole game)");
    }

    #[test]
    fn full_preload_shapes_are_recognised() {
        let one = |t: Value| Spec::from_profile(&json!({"prewarm": t})).unwrap();
        assert!(does_full_preload(&one(json!({"mode": "play-preload"})), "X").is_some());
        assert!(does_full_preload(&one(json!({"mode": "explicit-preload", "cold_env": {"X_PRELOAD": "1"}})), "X").is_some());
        assert!(does_full_preload(&one(json!({"mode": "commands", "commands": [{"name": "warm", "args": ["warm"]}]})), "X").is_some());
        assert!(does_full_preload(&one(json!({"mode": "commands", "commands": [{"name": "p", "args": ["preload", "{game_dir}"]}]})), "X").is_some());
        assert!(does_full_preload(&one(json!({"mode": "commands", "set": {"X_FIRST_START_PRELOAD": "1"},
                                              "commands": [{"name": "shaders", "args": ["shaders"]}]})), "X").is_some());
        let ok = one(json!({"mode": "commands", "commands": [{"name": "shaders", "args": ["shaders", "{game_dir}"]},
                                                             {"name": "warm", "args": ["warm", "--used"], "needs_book": true}]}));
        assert!(does_full_preload(&ok, "X").is_none());
        assert_eq!(ok.path_name(), "warm-used", "the `shaders` command is dropped (1.0.17)");
    }

    /// Bench 0.5.23, run 20261204-174101-darner-standard-portwatch: Darner's play preload (its
    /// stdout, times as printed). The preload window was up from 4.8 s; the run must stay in its
    /// precompile step and read "N of M, S s" into the bar while it is.
    #[test]
    fn darner_play_preload_replay_reads_the_pipeline_count() {
        let mut w = PreloadWatch { steps: vec![Phase::Translate, Phase::Warm, Phase::Library], ..Default::default() };
        let lines: &[(&str, f64)] = &[
            ("The shader cache has no pipelines made for this version: preloading shaders before the game starts.", 4.8),
            ("This can take a while.", 4.8),
            ("1000 shaders in the cache, file 27 of 34 (79 %, 84 % of bytes), 6 s", 11.0),
            ("25000 shaders in the cache, file 27 of 34 (79 %, 84 % of bytes), 91 s", 96.0),
            ("25772 shaders in the cache, 213 do not translate, 92 s", 97.0),
            ("88825 pipelines known, 88825 to warm, named in 3.6 s (18 have no host pipeline here); 0 made before by what is in them \
              (b6a9e8322b6afb76, on NVIDIA GeForce RTX 5070 Ti), 12194 the same as another, 0 bad; 76631 to make, 16 processes", 100.0),
            ("200 of 76631, 20 s", 120.0),
            ("400 of 76631, 35 s", 135.0),
        ];
        let mut evs = vec![];
        for (l, t) in lines {
            if let Some(e) = w.feed(l, *t) {
                evs.push(e);
            }
        }
        assert_eq!(evs[0]["event"], "preload-start");
        assert!(evs.iter().all(|e| e["event"] != "preload-end"), "{evs:?}");
        assert!(w.active());
        assert_eq!(w.phase, Some(Phase::Warm));
        assert_eq!((w.pipelines_known, w.pipelines_to_warm), (Some(88825), Some(76631)));
        let p0 = w.progress(135.0);
        // 10+ minutes on ("14800 of 76631, 580 s" when it was reported): the bar moves on, with time left
        for (n, s, t) in [(14800u64, 580.0, 680.0), (17000, 644.0, 744.0)] {
            assert!(w.feed(&format!("{n} of 76631, {s} s"), t).is_none());
        }
        assert_eq!(w.pipelines_counted, Some(17000));
        let p1 = w.progress(744.0);
        assert!(w.active());
        assert!(p1.fraction > p0.fraction, "{} -> {}", p0.fraction, p1.fraction);
        assert!(p1.fraction < 1.0);
        // the pipelines' time left from their pace (the library step after them has no known
        // length on a first run, so the whole preload's is not made up)
        assert!(w.step_left_s(744.0).is_some_and(|l| l > 1000.0), "{:?}", w.step_left_s(744.0));
        assert!(p1.step_left_s.is_some());
        assert_eq!((p1.part, p1.parts), (2, 3));
    }

    #[test]
    fn set_pairs_of_a_launch() {
        let argv: Vec<String> = ["d.exe", "play", "g.exe", "--set", "DARNER_KEYS_FILE=R/keys.txt", "--res", "4k", "--set", "DARNER_BVH_BUILDER=1",
                                 "--set", "X=a=b"].iter().map(|s| s.to_string()).collect();
        assert_eq!(set_pairs(&argv, Some("--set")), vec![("DARNER_KEYS_FILE".to_string(), "R/keys.txt".to_string()),
                   ("DARNER_BVH_BUILDER".into(), "1".into()), ("X".into(), "a=b".into())]);
        assert!(set_pairs(&argv, None).is_empty());
    }
}

/// Arbor-mix's `play` preload (350fbe0, apps/victory/src/notice.rs), from a real run's console
/// (2026-12-05, Bench 1.0.7, scrubbed): the launcher sat at "waiting for its window" with nothing
/// read from the console. Replayed line by line through the watch the runner uses: a real
/// percentage, the step and a time left that folds into TOTAL TIME LEFT.
#[cfg(test)]
mod arbor_replay_tests {
    use super::{console_line, Phase, PreloadWatch};
    use crate::shadertotals::Store;
    use crate::status::{overlay_lines, Stage, Status};

    const LOG: &str = include_str!("../tests/fixtures/arbor/arbor-mix-350fbe0-play-preload-stdout.txt");
    const GAME: &str = "e95020b2fa4a721db3df59fdecf75621730ac559d8835252f6c3b658d5a08993";

    /// The watch as the runner makes it for an unexpected preload: all three steps, the build's total.
    fn watch() -> PreloadWatch {
        let mut w = PreloadWatch::default();
        w.steps = vec![Phase::Translate, Phase::Warm, Phase::Library];
        w.expect = Store::parse("").expect(GAME, "victory");
        w
    }

    /// The log fed line by line; the clock is the port's own seconds where a line gives them
    /// (launch at 0, the translation starting at 20 s, the pipelines from their step's start).
    #[derive(Default)]
    struct Replay {
        at: usize,
        t: f64,
        pipes_from: Option<f64>,
    }

    impl Replay {
        /// Feeds the next lines until (and including) the first one containing `upto`.
        fn until(&mut self, w: &mut PreloadWatch, upto: &str) -> f64 {
            for l in LOG.lines().skip(self.at) {
                self.at += 1;
                let secs = l.split(", ").find_map(|p| p.strip_suffix(" s").and_then(|x| x.parse::<f64>().ok()));
                if l.starts_with("step 2 of 3") && self.pipes_from.is_none() {
                    self.pipes_from = Some(self.t);
                }
                if let Some(s) = secs {
                    self.t = if l.starts_with("step 2") { self.pipes_from.unwrap_or(self.t) + s } else { 20.0 + s };
                }
                w.feed(l, self.t);
                if l.contains(upto) {
                    return self.t;
                }
            }
            panic!("{upto} is not in the rest of the log");
        }
    }

    #[test]
    fn arbor_preload_lines_give_a_real_percentage_and_a_time_left() {
        let mut w = watch();
        let mut r = Replay::default();
        let t = r.until(&mut w, "Preloading shaders");
        assert!(w.active(), "the preload starts with its notice");
        assert_eq!(w.phase, Some(Phase::Translate));

        let t2 = r.until(&mut w, "translating shaders: 23000,");
        assert!(t2 > t);
        let p = w.progress(t2);
        assert!(!p.indeterminate, "the build's shader total gives a percentage: {p:?}");
        assert!(p.step.starts_with("translating shaders: 23,000 of about 25,769"), "{}", p.step);
        assert_eq!((p.part, p.parts), (1, 3));
        assert!(p.fraction > 0.1 && p.fraction < 0.35, "{p:?}");

        let t3 = r.until(&mut w, "do not translate");
        assert_eq!(w.phase, Some(Phase::Warm), "the translation's end starts the pipelines");
        assert_eq!(w.shaders, Some(25765));
        let after_translate = w.progress(t3).fraction;

        let t4 = r.until(&mut w, "building pipelines: 22000 of 83562");
        assert_eq!(w.pipelines_to_warm, Some(83562));
        assert_eq!(w.pipelines_counted, Some(22000));
        let p = w.progress(t4);
        assert_eq!((p.part, p.parts), (2, 3));
        assert!(p.step.contains("22,000 of 83,562"), "{}", p.step);
        assert!(p.fraction > after_translate, "the bar goes on: {} after {after_translate}", p.fraction);
        let left = p.left_s.expect("a time left from the pipeline pace");
        // the port itself said "about 25 min left" at that line
        assert!((15.0 * 60.0..40.0 * 60.0).contains(&left), "{left}");

        // the launcher's and the overlay's lines: a percentage, the step, the time left
        let s = Status { stage: Stage::Launching, preload: Some(p), total_left_s: Some(left + 300.0), total_estimated: true, ..Default::default() };
        let lines: Vec<String> = overlay_lines(&s).into_iter().map(|l| l.text).collect();
        assert!(lines[2].starts_with("Precompiling shaders before the game starts: ") && lines[2].contains(" % \u{b7} about "), "{lines:?}");
        assert!(lines.iter().any(|l| l.starts_with("Making pipelines: 22,000 of 83,562 (part 2 of 3)")), "{lines:?}");
    }

    #[test]
    fn the_third_step_and_the_end() {
        let mut w = watch();
        Replay::default().until(&mut w, "building pipelines: 1000 of 83562");
        w.feed("step 3 of 3: storing the loading pipelines: starting", 3000.0);
        assert_eq!(w.phase, Some(Phase::Library));
        w.feed("step 3 of 3: storing the loading pipelines: 500 of 2400 (21 %), 12 s", 3012.0);
        assert_eq!(w.library_count, Some((500, 2400)));
        assert_eq!(w.progress(3012.0).part, 3);
        let e = w.feed("Shaders preloaded in 52.1 min. Starting the game: its window opens in a few seconds,", 3100.0).expect("the end");
        assert_eq!(e["outcome"], "ok");
        assert!(!w.active());
    }

    #[test]
    fn any_port_line_is_shown_cleaned() {
        let info = LOG.lines().find(|l| l.contains("host D3D12 device ready")).expect("an INFO line");
        assert_eq!(console_line(info), "victory_gpu::host: host D3D12 device ready");
        assert_eq!(console_line("step 2 of 3: building pipelines: 1000 of 83562 (1 %), 37 s, about 51 min left"),
                   "step 2 of 3: building pipelines: 1000 of 83562 (1 %), 37 s, about 51 min left");
        assert_eq!(console_line("   \r"), "");
        assert_eq!(console_line(&"x".repeat(300)).chars().count(), 120);
        assert_eq!(console_line("[12:03:04.123] [INFO] title: ready"), "title: ready");
    }
}

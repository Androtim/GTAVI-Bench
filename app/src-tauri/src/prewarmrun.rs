// SPDX-License-Identifier: GPL-3.0-or-later
//! The runner's side of the shader pre-warm (docs/DESIGN.md, "Shader pre-warm"): the plan made at
//! the start of a run (seed source, warm-up decision), the seed copy, the preload watch on the
//! layer's console output, the pre-launch commands of `run --execute` layers and the cache
//! registry. The decisions themselves are bench-core's (`bench_core::prewarm`).

use bench_core::{layers, prewarm};
use bench_win::winproc;
use indexmap::IndexMap;
use serde_json::{json, Value};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// The tool's list of the cache folders its runs used (`<tool home>/cache/cache-registry.json`):
/// where a cold cache looks for a seed, besides its sibling folders and `[prewarm] seed_from`.
pub(crate) const REGISTRY: &str = "cache-registry.json";

struct SeedPlan {
    from: PathBuf,
    files: Vec<String>,
    shaders: bool,
    record: Value,
}

/// What the pre-warm does for one run (both passes).
pub(crate) struct Plan {
    pub spec: prewarm::Spec,
    /// `requires_exe_string` found in the layer executable (or none asked)
    pub gate_ok: bool,
    /// B: why the warm-up pass can be skipped (None: it cannot)
    pub skip_warmup_why: Option<String>,
    /// the plan record (event `prewarm-plan`, run.json `prewarm.plan`)
    pub record: Value,
    /// the longest preload or pre-launch command wait (seconds)
    pub preload_max_s: f64,
    pub registry: PathBuf,
    /// the layer executable's 64-hex tokens (the translator id), for the stamp
    pub translator_tokens: Option<Vec<String>>,
    seed: Mutex<Option<SeedPlan>>,
    seed_result: Mutex<Option<Value>>,
}

fn cfg_dirs(v: &Value) -> Vec<PathBuf> {
    let one = |s: &str| {
        let local = std::env::var("LOCALAPPDATA").unwrap_or_default();
        PathBuf::from(s.replace("%LOCALAPPDATA%", &local).replace("{localappdata}", &local))
    };
    match v {
        Value::String(s) if !s.trim().is_empty() => vec![one(s.trim())],
        Value::Array(a) => a.iter().filter_map(|x| x.as_str()).filter(|s| !s.trim().is_empty()).map(|s| one(s.trim())).collect(),
        _ => vec![],
    }
}

/// A folder and the folders right inside it that carry a GTAVI-Bench stamp.
fn stamped_under(dir: &Path, out: &mut Vec<PathBuf>) {
    if dir.join(bench_win::shadercache::STAMP).is_file() {
        out.push(dir.to_path_buf());
    }
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = e.path();
        if p.is_dir() && p.join(bench_win::shadercache::STAMP).is_file() {
            out.push(p);
        }
    }
}

fn registry_dirs(registry: &Path) -> Vec<PathBuf> {
    std::fs::read_to_string(registry).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .and_then(|v| v["caches"].as_array().cloned()).into_iter().flatten()
        .filter_map(|c| c["dir"].as_str().map(PathBuf::from)).collect()
}

/// Records `cache_dir` in the registry (newest first, at most 64 entries).
pub(crate) fn register(registry: &Path, cache_dir: &Path, profile: &str, when_utc: &str) {
    let mut list: Vec<Value> = std::fs::read_to_string(registry).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .and_then(|v| v["caches"].as_array().cloned()).unwrap_or_default();
    let me = cache_dir.to_string_lossy().into_owned();
    list.retain(|c| !c["dir"].as_str().is_some_and(|d| d.eq_ignore_ascii_case(&me)));
    list.insert(0, json!({"dir": me, "profile": profile, "used_utc": when_utc}));
    list.truncate(64);
    if let Some(d) = registry.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    let _ = std::fs::write(registry, serde_json::to_string_pretty(&json!({"schema": "gtavi-bench/cache-registry/1", "caches": list})).unwrap_or_default());
}

/// The owner's own caches: never a seed source.
fn owner_roots(profile: &layers::Profile) -> Vec<String> {
    let Ok(local) = std::env::var("LOCALAPPDATA") else { return vec![] };
    let mut names = vec!["victory".to_string(), "revictory".into(), "leonida".into(), "GTAVI-owner-layers".into()];
    if let Some(p) = profile.data.get("prefix").and_then(|v| v.as_str()).filter(|p| !p.is_empty()) {
        names.push(p.to_lowercase());
    }
    names.into_iter().map(|n| Path::new(&local).join(n).to_string_lossy().into_owned()).collect()
}

/// The translator of a cache folder against this executable (F), "unknown" for a layer whose
/// cache is not the VIctory family's.
pub(crate) fn translator_of(profile: &layers::Profile, exe_tokens: Option<&[String]>, cache_translator: Option<&str>, stamp: Option<&Value>) -> &'static str {
    if profile.data.pointer("/shader_cache/kind").and_then(|v| v.as_str()) != Some("victory-pipelines") {
        return "unknown";
    }
    let stamp_tokens: Option<Vec<String>> = stamp.and_then(|s| s.get("translator_tokens")).and_then(|v| v.as_array())
        .map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect());
    prewarm::translator_match(cache_translator, stamp_tokens.as_deref(), exe_tokens)
}

/// The plan, or None when the profile has no `[prewarm]` table or `[prewarm] enabled = false`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn plan(cfg: &Value, tool_home: &Path, profile: &layers::Profile, layer_exe: &Path, game_exe: &Path, croot: &Path, cache_dir: &Path,
                   cache_state: &str) -> Option<Plan> {
    let spec = prewarm::Spec::from_profile(&profile.data)?;
    let pc = &cfg["prewarm"];
    if pc["enabled"].as_bool() == Some(false) {
        return None;
    }
    let (gate_ok, gate) = match &spec.requires_exe_string {
        Some(t) => {
            let found = bench_win::shadercache::exe_contains(layer_exe, t).unwrap_or(false);
            (found, json!({"text": t, "found": found}))
        }
        None => (true, Value::Null),
    };
    let preload_max_s = pc["preload_max_s"].as_f64().filter(|x| x.is_finite() && *x > 0.0).unwrap_or(prewarm::PRELOAD_MAX_S);
    let registry = tool_home.join("cache").join(REGISTRY);
    let exe_tokens = bench_win::shadercache::exe_hex64_tokens(layer_exe);
    let kind_victory = profile.data.pointer("/shader_cache/kind").and_then(|v| v.as_str()) == Some("victory-pipelines");
    let cold = cache_state != "warm";
    // something precompiles before the game: the layer's own preload (with its text), the
    // explicit switch, or the commands
    let preloads = gate_ok && (!spec.commands.is_empty() || spec.mode != prewarm::Mode::Commands);
    let mut rec = json!({"mode": spec.mode, "gate": gate, "gate_ok": gate_ok, "cache_state": cache_state, "preload_max_s": preload_max_s,
                         "seed": Value::Null, "skip_warmup": Value::Null});
    let mut seed = None;
    let mut skip_warmup_why = None;
    if cold && spec.seed && preloads {
        let mut dirs: Vec<PathBuf> = vec![];
        stamped_under(croot, &mut dirs);
        for d in registry_dirs(&registry) {
            stamped_under(&d, &mut dirs);
        }
        for d in cfg_dirs(&pc["seed_from"]) {
            stamped_under(&d, &mut dirs);
        }
        let mut seen = std::collections::HashSet::new();
        dirs.retain(|d| seen.insert(d.to_string_lossy().to_lowercase()));
        let cands: Vec<prewarm::Candidate> = dirs.iter().map(|d| bench_win::shadercache::seed_candidate(d)).collect();
        let target = prewarm::Target {
            dir: cache_dir.to_string_lossy().into_owned(),
            profile: profile.id.clone(),
            has_book: cache_dir.join(prewarm::PIPELINES).join(prewarm::BOOK).is_file(),
            owner_roots: owner_roots(profile),
        };
        let (chosen, mut choice) = prewarm::choose_seed(&target, &cands);
        if let Some(i) = chosen {
            let c = &cands[i];
            let tr = if kind_victory { translator_of(profile, exe_tokens.as_deref(), c.translator.as_deref(), c.stamp.as_ref()) } else { "unknown" };
            let (files, shaders) = prewarm::seed_files(c, &spec, tr);
            choice["translator_match"] = json!(tr);
            choice["files"] = json!(files);
            choice["shaders"] = json!(shaders);
            // B: a list written by a run that finished the route covers it (`[prewarm] skip_warmup`:
            // "route" by default, "always", "never")
            let mode = pc["skip_warmup"].as_str().unwrap_or("route");
            let game_sha = crate::maps::game_exe_sha256(game_exe);
            let book = c.stamp.as_ref().and_then(|s| s.get("book")).cloned().unwrap_or(Value::Null);
            let (covers, why) = prewarm::covers_route(&book, game_sha.as_deref());
            choice["covers_route"] = json!({"covers": covers, "why": why});
            skip_warmup_why = match mode {
                "never" => None,
                "always" => Some(format!("seeded from {} ([prewarm] skip_warmup = \"always\"; {why})", c.dir)),
                _ => covers.then(|| format!("seeded from {}, {why}", c.dir)),
            };
            let record = prewarm::seed_record(c, &files, shaders, "");
            seed = Some(SeedPlan { from: PathBuf::from(&c.dir), files, shaders, record });
        }
        rec["seed"] = choice;
    } else {
        let why = if !cold {
            "the shader cache is warm"
        } else if !preloads {
            "nothing precompiles for this layer build: no seed"
        } else {
            "seeding is off for this profile"
        };
        rec["seed"] = json!({"chosen": null, "why": why});
    }
    rec["skip_warmup"] = json!(skip_warmup_why);
    Some(Plan { spec, gate_ok, skip_warmup_why, record: rec, preload_max_s, registry, translator_tokens: exe_tokens.filter(|_| kind_victory),
                seed: Mutex::new(seed), seed_result: Mutex::new(None) })
}

impl Plan {
    /// Copies the seed (once per run, before the first pass). The record says what was copied, from
    /// where and how long it took; `ok: false` when the copy failed.
    pub(crate) fn do_seed(&self, cache_dir: &Path, when_utc: &str) -> Option<Value> {
        let s = self.seed.lock().unwrap_or_else(|e| e.into_inner()).take()?;
        let mut record = s.record.clone();
        record["seeded_utc"] = json!(when_utc);
        let r = match bench_win::shadercache::copy_seed(&s.from, cache_dir, &s.files, s.shaders, &record) {
            Ok(c) => json!({"event": "prewarm-seed", "ok": true, "from": s.from.to_string_lossy(), "files": s.files, "shaders": s.shaders,
                            "copied_files": c.files, "copied_bytes": c.bytes, "seconds": (c.seconds * 10.0).round() / 10.0}),
            Err(e) => json!({"event": "prewarm-seed", "ok": false, "from": s.from.to_string_lossy(), "error": e.to_string()}),
        };
        *self.seed_result.lock().unwrap_or_else(|e| e.into_inner()) = Some(r.clone());
        Some(r)
    }

    pub(crate) fn seed_result(&self) -> Option<Value> {
        self.seed_result.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Where the cache's list came from (`seeded_from` of the stamp's `book` block).
    pub(crate) fn seeded_from(&self) -> Option<String> {
        self.seed_result().filter(|r| r["ok"] == true).and_then(|r| r["from"].as_str().map(String::from))
    }

    /// The layer preloads during this launch's start (its own preload or the explicit switch).
    pub(crate) fn preload_expected(&self, cache_warm: bool) -> bool {
        !cache_warm && self.gate_ok && self.spec.mode != prewarm::Mode::Commands
    }
}

/// Follows a growing console file (the run folder's stdout.txt) line by line into a
/// [`prewarm::PreloadWatch`].
pub(crate) struct Tail {
    path: PathBuf,
    pos: u64,
    part: String,
    pub watch: prewarm::PreloadWatch,
}

impl Tail {
    pub(crate) fn new(path: PathBuf) -> Tail {
        Tail { path, pos: 0, part: String::new(), watch: prewarm::PreloadWatch::default() }
    }

    /// New complete lines since the last call; returns the watch's events.
    pub(crate) fn poll(&mut self, now_s: f64) -> Vec<Value> {
        let mut out = vec![];
        let Ok(mut f) = std::fs::File::open(&self.path) else { return out };
        if f.seek(SeekFrom::Start(self.pos)).is_err() {
            return out;
        }
        let mut buf = vec![];
        // at most 4 MiB a call: the preload prints a line per 1000 shaders
        if f.take(4 << 20).read_to_end(&mut buf).is_err() {
            return out;
        }
        self.pos += buf.len() as u64;
        self.part.push_str(&String::from_utf8_lossy(&buf));
        while let Some(i) = self.part.find('\n') {
            let line: String = self.part.drain(..=i).collect();
            // a progress line may be rewritten with '\r'
            for l in line.split('\r') {
                if let Some(e) = self.watch.feed(l, now_s) {
                    out.push(e);
                }
            }
        }
        out
    }

    pub(crate) fn progress(&self, now_s: f64) -> bench_core::status::PreloadProgress {
        bench_core::status::PreloadProgress {
            fraction: self.watch.fraction(),
            left_s: self.watch.left_s(now_s),
            step: self.watch.step(),
            elapsed_s: self.watch.started_s.map(|s| now_s - s).unwrap_or(0.0),
        }
    }
}

/// How one pre-launch command is started: the launch's own environment and folder.
pub(crate) struct CmdEnv {
    pub exe: PathBuf,
    pub cwd: Option<PathBuf>,
    pub env: std::collections::BTreeMap<String, String>,
    pub env_clear: bool,
    pub desktop: Option<String>,
    /// `{game_dir}`, `{game_exe}`, `{cache}`, `{run}`, `{home}`
    pub vals: IndexMap<String, String>,
}

/// Runs the plan's commands (`run --execute` layers: `shaders <game folder>`, `warm --used`) one
/// after another, each bounded by what is left of `preload_max_s`. `tick` is called about once a
/// second with the command's name and progress; `cancelled` stops (the command is ended: the tool
/// started it). Returns the record (run.json `prewarm.commands`).
pub(crate) fn run_commands(plan: &Plan, ce: &CmdEnv, run_dir: &Path, cache_dir: &Path, now: &dyn Fn() -> f64, cancelled: &dyn Fn() -> bool,
                           ev: &dyn Fn(Value), tick: &mut dyn FnMut(&str, &bench_core::status::PreloadProgress)) -> Vec<Value> {
    let mut recs = vec![];
    let t_all = Instant::now();
    for (n, c) in plan.spec.commands.iter().enumerate() {
        let args: Vec<String> = c.args.iter().map(|a| layers::expand(a, &ce.vals)).collect();
        if c.needs_book && !cache_dir.join(prewarm::PIPELINES).join(prewarm::BOOK).is_file() {
            let r = json!({"name": c.name, "args": args, "outcome": "skipped", "why": "no pipeline book in the cache yet"});
            ev(json!({"event": "prewarm-command", "record": r}));
            recs.push(r);
            continue;
        }
        let left = plan.preload_max_s - t_all.elapsed().as_secs_f64();
        if left <= 0.0 || cancelled() {
            let r = json!({"name": c.name, "args": args, "outcome": "skipped", "why": if cancelled() { "cancelled" } else { "no time left of preload_max_s" }});
            ev(json!({"event": "prewarm-command", "record": r}));
            recs.push(r);
            continue;
        }
        let out_file = run_dir.join(format!("prewarm-{}-{}.txt", n + 1, if c.name.is_empty() { "command" } else { &c.name }));
        let spec = winproc::LaunchSpec { exe: ce.exe.clone(), args: args.clone(), cwd: ce.cwd.clone(), env: ce.env.clone(), env_clear: ce.env_clear,
                                         stdout_path: Some(out_file.clone()), desktop: ce.desktop.clone() };
        let t0 = now();
        ev(json!({"event": "prewarm-command-start", "name": c.name, "args": args, "t": t0}));
        let p = match winproc::launch(&spec) {
            Ok(p) => p,
            Err(e) => {
                let r = json!({"name": c.name, "args": args, "outcome": "not_started", "error": e.to_string()});
                ev(json!({"event": "prewarm-command", "record": r}));
                recs.push(r);
                continue;
            }
        };
        let mut tail = Tail::new(out_file.clone());
        let deadline = Instant::now() + Duration::from_secs_f64(left);
        let mut last_tick = Instant::now() - Duration::from_secs(2);
        let outcome = loop {
            for e in tail.poll(now()) {
                ev(e);
            }
            if !p.running() {
                break match p.exit_code() {
                    Some(0) => "ok".to_string(),
                    Some(x) => format!("exit code {x}"),
                    None => "exited".to_string(),
                };
            }
            if cancelled() {
                p.kill();
                break "cancelled".into();
            }
            if Instant::now() > deadline {
                p.kill();
                break "timeout".into();
            }
            if last_tick.elapsed() >= Duration::from_secs(1) {
                last_tick = Instant::now();
                let mut pr = tail.progress(now());
                if tail.watch.started_s.is_none() {
                    pr.elapsed_s = now() - t0;
                }
                tick(&c.name, &pr);
            }
            std::thread::sleep(Duration::from_millis(250));
        };
        for e in tail.poll(now()) {
            ev(e);
        }
        let t1 = now();
        if tail.watch.active() {
            tail.watch.end(if outcome == "ok" { "exited" } else { outcome.as_str() }, t1, "");
        }
        let r = json!({"name": c.name, "args": args, "outcome": outcome, "seconds": ((t1 - t0) * 10.0).round() / 10.0,
                       "output": out_file.file_name().map(|f| f.to_string_lossy().into_owned()), "watch": tail.watch.record()});
        ev(json!({"event": "prewarm-command", "record": r}));
        recs.push(r);
        if outcome == "cancelled" {
            break;
        }
    }
    recs
}

/// The stamp's pre-warm fields: the executable's translator tokens and the book's provenance.
pub(crate) fn stamp_extras(stamp: &mut Value, plan: Option<&Plan>, route_complete: bool, game_exe: &Path, cache_dir: &Path, warmup_pass: bool,
                           run_folder: &str) {
    if let Some(t) = plan.and_then(|p| p.translator_tokens.as_ref()) {
        stamp["translator_tokens"] = json!(t);
    }
    let early = bench_win::shadercache::early_lines(cache_dir);
    if plan.is_some() || early > 0 {
        let game_sha = crate::maps::game_exe_sha256(game_exe);
        stamp["book"] = prewarm::book_provenance(route_complete, game_sha.as_deref(), Some(early), warmup_pass, run_folder,
                                                 plan.and_then(|p| p.seeded_from()).as_deref());
    }
}

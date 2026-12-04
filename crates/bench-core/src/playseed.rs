// SPDX-License-Identifier: GPL-3.0-or-later
//! Seed a GTAVI-Bench shader cache that is not warm from the owner's own play cache for the same
//! layer (docs/DESIGN.md, "Seed from the play cache"; owner, 2026-12-04: "Yes, build it"). Pure
//! decisions only: bench-win lists and copies (the play cache is only ever read), the app finds
//! the folders and writes the stamp.
//!
//! - **Where.** The profile names the candidates as data (`[shader_cache.play_cache] candidates`):
//!   `{env:NAME}` (the tool's own environment, skipped when unset), `{localappdata}`, `{layer}`.
//!   The first that holds a pipeline book or compiled pipelines is taken.
//! - **What.** With the same shader translator as the port executable (`translator.txt`), the
//!   whole warm state (`copy`: pipelines/, shaders/, translator.txt); otherwise only the
//!   translator-independent pipeline list (`book_only`), which the port recompiles from.
//! - **When.** Only a cold, stale or partial Bench cache, never a warm one, and never again from
//!   a play cache that has not changed since it was copied.
//! - **Classification.** A cache only seeded so far (`seeded_only` in its stamp) reads warm when
//!   the whole state was copied and the play cache's used list covers the route's; otherwise
//!   partial, and the existing top-up/warm-up applies.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

pub const KIND: &str = "play";
/// Share of the route's used pipelines the play cache's used list must hold to count as covering it.
pub const ROUTE_COVERED_MIN: f64 = 0.98;
/// The default `copy` list: what makes the VIctory family's shaders warm.
pub const DEFAULT_COPY: [&str; 3] = ["pipelines", "shaders", "translator.txt"];
/// Never copied: a writer's lock and the tool's own partial copies.
pub const NEVER_COPIED_SUFFIXES: [&str; 2] = [".lock", ".gtavi-bench-part"];

/// A profile's `[shader_cache.play_cache]` table.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Spec {
    pub candidates: Vec<String>,
    /// top-level files or folders copied when the translator matches
    pub copy: Vec<String>,
    /// relative files copied otherwise (the translator-independent pipeline list)
    pub book_only: Vec<String>,
}

fn strings(v: Option<&Value>) -> Vec<String> {
    v.and_then(|a| a.as_array()).into_iter().flatten().filter_map(|x| x.as_str()).map(str::trim).filter(|s| !s.is_empty()).map(String::from).collect()
}

impl Spec {
    /// The table (prefix placeholders already substituted), None without one or without candidates.
    pub fn from_profile(data: &Value) -> Option<Spec> {
        let t = data.pointer("/shader_cache/play_cache")?;
        let candidates = strings(t.get("candidates"));
        if candidates.is_empty() {
            return None;
        }
        let mut copy = strings(t.get("copy"));
        if copy.is_empty() {
            copy = DEFAULT_COPY.iter().map(|s| s.to_string()).collect();
        }
        let mut book_only = strings(t.get("book_only"));
        if book_only.is_empty() {
            book_only = crate::prewarm::SEED_FILES.iter().map(|f| format!("{}/{f}", crate::prewarm::PIPELINES)).collect();
        }
        Some(Spec { candidates, copy, book_only })
    }
}

/// One candidate template as a folder: `{env:NAME}` from `getenv` (None when unset or empty),
/// `{localappdata}` (None when unknown), `{layer}` (the port executable's folder). A template
/// with any other placeholder left is None.
pub fn resolve(template: &str, getenv: &dyn Fn(&str) -> Option<String>, layer_dir: &str) -> Option<String> {
    let re = regex::Regex::new(r"\{env:([A-Za-z0-9_]+)\}").unwrap();
    let mut missing = false;
    let s = re.replace_all(template, |c: &regex::Captures| match getenv(&c[1]).filter(|v| !v.trim().is_empty()) {
        Some(v) => v.trim().trim_end_matches(['/', '\\']).to_string(),
        None => {
            missing = true;
            String::new()
        }
    }).into_owned();
    if missing {
        return None;
    }
    let mut s = s;
    if s.contains("{localappdata}") {
        let la = getenv("LOCALAPPDATA").filter(|v| !v.trim().is_empty())?;
        s = s.replace("{localappdata}", la.trim().trim_end_matches(['/', '\\']));
    }
    if s.contains("{layer}") {
        if layer_dir.is_empty() {
            return None;
        }
        s = s.replace("{layer}", layer_dir.trim_end_matches(['/', '\\']));
    }
    (!s.contains('{') && !s.trim().is_empty()).then(|| s.replace('/', "\\"))
}

/// Every candidate folder (template, folder), in the profile's order, without repeats.
pub fn candidates(spec: &Spec, getenv: &dyn Fn(&str) -> Option<String>, layer_dir: &str) -> Vec<(String, String)> {
    let mut seen = std::collections::HashSet::new();
    spec.candidates.iter().filter_map(|t| resolve(t, getenv, layer_dir).map(|d| (t.clone(), d)))
        .filter(|(_, d)| seen.insert(norm(d))).collect()
}

fn norm(p: &str) -> String {
    p.replace('\\', "/").trim_end_matches('/').to_ascii_lowercase()
}

fn under(p: &str, root: &str) -> bool {
    let (p, r) = (norm(p), norm(root));
    !r.is_empty() && (p == r || p.starts_with(&format!("{r}/")))
}

/// Why a folder is never a play-cache source: the Bench cache itself, anything under the tool's
/// cache root, or a folder that holds the Bench cache. None: it may be read.
pub fn refused(source: &str, bench_cache: &str, bench_root: &str) -> Option<&'static str> {
    if under(source, bench_cache) || under(bench_cache, source) {
        Some("the GTAVI-Bench cache itself")
    } else if under(source, bench_root) {
        Some("a GTAVI-Bench cache folder, not a play cache")
    } else {
        None
    }
}

/// What bench-win found in one candidate folder (read only).
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Source {
    pub dir: String,
    /// the profile's template it came from
    pub how: String,
    pub exists: bool,
    /// a pipeline book (`pipelines/known-pipelines.bin`) is there
    pub book: bool,
    pub compiled_files: u64,
    /// its `translator.txt` id
    pub translator: Option<String>,
}

/// The source to copy (the first that holds a book or compiled pipelines), with every candidate's
/// fate for the record.
pub fn choose(sources: &[Source]) -> (Option<usize>, Value) {
    let mut seen = vec![];
    let mut chosen = None;
    for (i, s) in sources.iter().enumerate() {
        let why = if !s.exists {
            "does not exist"
        } else if !s.book && s.compiled_files == 0 {
            "no pipeline book and no compiled pipelines"
        } else if chosen.is_some() {
            "a play cache earlier in the profile's list was taken"
        } else {
            chosen = Some(i);
            "taken"
        };
        seen.push(json!({"dir": s.dir, "how": s.how, "why": why}));
    }
    (chosen, json!(seen))
}

/// What is copied: ("all", the `copy` entries) when the source's translator matches this port
/// executable, else ("book", the translator-independent list): translated shaders and compiled
/// pipelines of another translator are of no use to this build, which recompiles from the list.
pub fn what_to_copy<'a>(spec: &'a Spec, translator_match: &str) -> (&'static str, &'a [String]) {
    if translator_match == "match" {
        ("all", &spec.copy)
    } else {
        ("book", &spec.book_only)
    }
}

/// Is a file (relative path, '/') one a copy never takes?
pub fn never_copied(rel: &str) -> bool {
    let name = rel.rsplit('/').next().unwrap_or(rel).to_ascii_lowercase();
    NEVER_COPIED_SUFFIXES.iter().any(|s| name.ends_with(s))
}

/// The play cache's identity for "has it changed since it was copied": the files a copy takes,
/// their bytes and the newest modification time (seconds since 1970).
pub fn signature(files: &[(String, u64, u64)]) -> Value {
    json!({"files": files.len(), "bytes": files.iter().map(|f| f.1).sum::<u64>(), "newest": files.iter().map(|f| f.2).max().unwrap_or(0)})
}

/// May a Bench cache in this state be seeded from a play cache with this signature? Err: why not.
/// Only a cold, stale or partial cache is seeded; never a warm one (runs start from a known
/// state), and never again from a play cache that has not changed since it was copied.
pub fn should_seed(state: &str, stamp: Option<&Value>, sig: &Value) -> Result<(), String> {
    match state {
        "warm" => return Err("the GTAVI-Bench cache is warm: never seeded over".into()),
        "cold" | "stale" | "partial" => {}
        other => return Err(format!("the GTAVI-Bench cache's state is {other}: not seeded")),
    }
    if let Some(sf) = stamp.and_then(|s| s.get("seeded_from")).filter(|s| s["kind"] == KIND) {
        if &sf["source_signature"] == sig {
            return Err("already copied from this play cache, which has not changed since".into());
        }
    }
    Ok(())
}

/// The `play-seed` event when no seed is made (`why`): with the cache's own stamp, the seed that
/// is already in the cache (`seeded_before`), so a run whose launcher seeded the cache a moment
/// before it does not read as if nothing had been copied (Bench 0.5.23, 2026-12-04 17:41: the
/// launcher seeded the recreated `standard-darner` at 16:41:01 UTC and the run's own check said
/// only "already copied from this play cache"). The seed's record lives in the cache folder's own
/// stamp, so a deleted cache folder is seeded again.
pub fn skipped_event(why: &str, stamp: Option<&Value>) -> Value {
    let before = stamp.and_then(|s| s.get("seeded_from")).filter(|s| s["kind"] == KIND).map(|s| {
        json!({"seeded_utc": s["seeded_utc"], "source": s["source"], "what": s["what"], "files": s["files"], "bytes": s["bytes"],
               "only_seeded": stamp.is_some_and(|st| st["seeded_only"] == true)})
    });
    let mut e = json!({"event": "play-seed", "ok": null, "why": why});
    if let Some(b) = before {
        e["seeded_before"] = b;
    }
    e
}

/// May a Bench cache holding these files be seeded? Err: why not. A cache with shaders or
/// pipelines of its own (any content not vouched for as only an earlier seed's by `seeded_only`
/// in its stamp) is never seeded over, whatever its state (2026-12-04: a launcher seed at
/// 15:48:57 replaced longroad's partial cache, holding the 25,776 shaders the 15:18 run's preload
/// had translated, by a pipeline book alone, and the next run translated all of them again for
/// 145 s). The copy itself only ever adds missing files (bench-win `copy_play_seed`); this keeps
/// the seed off a cache the runs own altogether.
pub fn own_content(stamp: Option<&Value>, shader_files: u64, pipeline_files: u64) -> Result<(), String> {
    if shader_files == 0 && pipeline_files == 0 {
        return Ok(());
    }
    if stamp.is_some_and(|s| s["seeded_only"] == true) {
        return Ok(());
    }
    Err(format!("the GTAVI-Bench cache holds shaders or pipelines of its own ({shader_files} shader files, {pipeline_files} pipeline files): \
                 never seeded over (the warm-up continues from it)"))
}

/// The route's used list against the play cache's (`early-pipelines.txt` texts: one pipeline key
/// per line, the same keys in every cache of the title). `reference`: where the route's list came
/// from (None: no Bench cache has a list from a run that finished the route).
pub fn route_coverage(route_list: Option<&str>, play_list: &str, reference: Option<&str>) -> Value {
    let Some(route) = route_list else {
        return json!({"covered": false, "coverage": null, "route_lines": null, "covered_lines": null, "reference": null,
                      "why": "no GTAVI-Bench cache has the route's pipeline list yet"});
    };
    let lines = |t: &str| t.lines().map(str::trim).filter(|l| !l.is_empty()).map(String::from).collect::<std::collections::HashSet<String>>();
    let (r, p) = (lines(route), lines(play_list));
    if r.is_empty() {
        return json!({"covered": false, "coverage": null, "route_lines": 0, "covered_lines": null, "reference": reference,
                      "why": "the route's pipeline list is empty"});
    }
    let n = r.iter().filter(|k| p.contains(*k)).count();
    let f = n as f64 / r.len() as f64;
    let covered = f >= ROUTE_COVERED_MIN;
    json!({"covered": covered, "coverage": (f * 10000.0).round() / 10000.0, "route_lines": r.len(), "covered_lines": n, "reference": reference,
           "why": if covered { format!("the play cache's used list holds {n} of the route's {} pipelines", r.len()) }
                  else { format!("the play cache's used list holds {n} of the route's {} pipelines (under {:.0} %)", r.len(), ROUTE_COVERED_MIN * 100.0) }})
}

/// The reference for the route's list among Bench caches (`prewarm::Candidate`s): one whose stamp
/// says its list was written by a run that finished the route for this game executable; the same
/// profile first, then the newest.
pub fn route_reference(cands: &[crate::prewarm::Candidate], profile: &str, game_exe_sha256: Option<&str>) -> Option<usize> {
    let mut ok: Vec<usize> = cands.iter().enumerate().filter(|(_, c)| {
        let st = c.stamp.as_ref();
        st.and_then(|s| s.get("schema")).and_then(|v| v.as_str()) == Some(crate::shadercache::STAMP_SCHEMA)
            && crate::prewarm::covers_route(st.and_then(|s| s.get("book")).unwrap_or(&Value::Null), game_exe_sha256).0
    }).map(|(i, _)| i).collect();
    let prof = |i: &usize| cands[*i].stamp.as_ref().and_then(|s| s.get("profile")).and_then(|v| v.as_str()) == Some(profile);
    let written = |i: &usize| cands[*i].stamp.as_ref().and_then(|s| s.get("written_utc")).and_then(|v| v.as_str()).unwrap_or("").to_string();
    ok.sort_by(|a, b| prof(b).cmp(&prof(a)).then(written(b).cmp(&written(a))));
    ok.first().copied()
}

/// The `seeded_from` record of a play seed (stamp, run.json evidence, report).
#[allow(clippy::too_many_arguments)]
pub fn record(source: &Source, what: &str, translator_match: &str, layer_exe_sha256: &str, files: u64, bytes: u64, seconds: f64,
              skipped: &[(String, String)], sig: &Value, route: &Value, when_utc: &str) -> Value {
    json!({"kind": KIND, "source": source.dir, "how": source.how, "what": what, "translator_match": translator_match,
           "layer_exe_sha256": layer_exe_sha256, "files": files, "bytes": bytes, "seconds": (seconds * 10.0).round() / 10.0,
           "skipped": skipped.len(), "skipped_files": skipped.iter().take(20).map(|(f, w)| json!({"file": f, "why": w})).collect::<Vec<_>>(),
           "source_signature": sig, "route": route, "seeded_utc": when_utc,
           "settings": "the play cache's own (unknown to the tool)"})
}

/// The stamp a play seed writes: the Bench cache stamp for this port build and these settings,
/// with `seeded_from` and `seeded_only` (cleared by the first run that writes its own stamp).
pub fn stamp(layer_exe_sha256: &str, settings: &Value, profile_id: &str, when_utc: &str, record: &Value) -> Value {
    let mut st = crate::shadercache::stamp(layer_exe_sha256, settings, profile_id, when_utc);
    st["seeded_from"] = record.clone();
    st["seeded_only"] = json!(true);
    st
}

/// The play seed of a stamp that no run has written over yet.
pub fn only_seeded(stamp: Option<&Value>) -> Option<&Value> {
    stamp.filter(|s| s["seeded_only"] == true).and_then(|s| s.get("seeded_from")).filter(|s| s["kind"] == KIND)
}

/// Does a play-seeded cache read warm? Only when the whole state was copied and its used list
/// covers the route's.
pub fn warm_from_play(seed: &Value) -> bool {
    seed["what"] == "all" && seed["route"]["covered"] == true
}

/// The `partial` block of a play-seeded cache that does not read warm.
pub fn partial_block(seed: &Value) -> Value {
    let other = seed["what"] != "all";
    let pct = seed["route"]["coverage"].as_f64().filter(|_| !other).map(|f| f * 100.0);
    json!({"complete": false, "play": true, "other_build": other, "percent": pct,
           "why": if other { "copied from the play cache of another port build" } else { "copied from the play cache" }})
}

/// The short notice for a play-seeded cache that is not warm.
pub fn partial_message(w: &Value) -> String {
    if w["other_build"] == true {
        return "Shaders copied from your play cache (another port build: this one recompiles them).".into();
    }
    match crate::shadercache::partial_percent(w) {
        Some(p) => format!("Shaders copied from your play cache (about {p:.0} % of the route). Run warms the rest first."),
        None => "Shaders copied from your play cache. Run tops them up with a warm-up first.".into(),
    }
}

/// The notice for a play-seeded cache that reads warm.
pub const WARM_MESSAGE: &str = "Shaders copied from your play cache.";

#[cfg(test)]
mod tests {
    use super::*;
    use crate::prewarm::{Candidate, BOOK};

    fn spec() -> Spec {
        Spec::from_profile(&json!({"shader_cache": {"play_cache": {"candidates": [
            "{env:VICTORY_CACHE_DIR}", "{env:VICTORY_HOME}/cache", "{localappdata}/victory/cache"]}}})).unwrap()
    }

    #[test]
    fn the_table_and_its_defaults() {
        let s = spec();
        assert_eq!(s.copy, vec!["pipelines", "shaders", "translator.txt"]);
        assert_eq!(s.book_only.len(), 5);
        assert!(s.book_only.iter().all(|f| f.starts_with("pipelines/")));
        assert!(Spec::from_profile(&json!({"shader_cache": {"play_cache": {"candidates": []}}})).is_none());
        assert!(Spec::from_profile(&json!({"shader_cache": {}})).is_none());
    }

    #[test]
    fn candidates_resolve_from_the_environment() {
        let env = |k: &str| match k {
            "LOCALAPPDATA" => Some(r"C:\Users\o\AppData\Local".to_string()),
            "VICTORY_HOME" => Some(r"D:\vh\".to_string()),
            _ => None,
        };
        let c = candidates(&spec(), &env, r"C:\layer");
        assert_eq!(c.iter().map(|(_, d)| d.as_str()).collect::<Vec<_>>(), vec![r"D:\vh\cache", r"C:\Users\o\AppData\Local\victory\cache"],
                   "an unset variable is skipped, a set one goes first");
        assert_eq!(resolve("{layer}/home/cache", &env, r"C:\l"), Some(r"C:\l\home\cache".into()));
        assert_eq!(resolve("{layer}/cache", &env, ""), None);
        assert_eq!(resolve("{unknown}/cache", &env, "x"), None);
        assert_eq!(resolve("{localappdata}/x", &|_| None, "x"), None);
        // the same folder twice is listed once
        let twice = Spec { candidates: vec!["{localappdata}/victory/cache".into(), "{localappdata}\\VICTORY\\cache".into()], ..spec() };
        assert_eq!(candidates(&twice, &env, "").len(), 1);
    }

    #[test]
    fn bench_folders_are_never_sources() {
        let (cache, root) = (r"C:\Users\o\Documents\GTAVI-Bench\cache\standard", r"C:\Users\o\Documents\GTAVI-Bench\cache");
        assert!(refused(cache, cache, root).is_some());
        assert!(refused(r"C:\Users\o\Documents\GTAVI-Bench\cache\standard-darner", cache, root).is_some());
        assert!(refused(r"C:\Users\o\Documents\GTAVI-Bench", cache, root).is_some(), "a folder holding the Bench cache");
        assert!(refused(r"C:\Users\o\AppData\Local\victory\cache", cache, root).is_none());
    }

    #[test]
    fn the_first_usable_source_is_taken() {
        let s = |d: &str, exists: bool, book: bool, compiled: u64| Source { dir: d.into(), how: "t".into(), exists, book, compiled_files: compiled, translator: None };
        let (i, rec) = choose(&[s("a", false, false, 0), s("b", true, false, 0), s("c", true, true, 0), s("d", true, true, 3)]);
        assert_eq!(i, Some(2));
        assert_eq!(rec[3]["why"], "a play cache earlier in the profile's list was taken");
        assert_eq!(choose(&[s("x", true, false, 2)]).0, Some(0), "compiled pipelines alone are enough");
        assert_eq!(choose(&[]).0, None);
    }

    #[test]
    fn another_translator_copies_only_the_list() {
        let sp = spec();
        assert_eq!(what_to_copy(&sp, "match"), ("all", &sp.copy[..]));
        assert_eq!(what_to_copy(&sp, "mismatch").0, "book");
        assert_eq!(what_to_copy(&sp, "unknown").0, "book", "an unknown translator is not trusted with translated shaders");
        assert!(never_copied("pipelines/host-pipelines.lock") && never_copied("x.gtavi-bench-part") && !never_copied("pipelines/host-pipelines.bin"));
    }

    #[test]
    fn only_a_cache_that_is_not_warm_is_seeded_and_only_once_per_play_cache_state() {
        let sig = signature(&[("a".into(), 10, 5), ("b".into(), 20, 9)]);
        assert_eq!(sig, json!({"files": 2, "bytes": 30, "newest": 9}));
        assert!(should_seed("warm", None, &sig).is_err());
        assert!(should_seed("unknown", None, &sig).is_err());
        for s in ["cold", "stale", "partial"] {
            assert!(should_seed(s, None, &sig).is_ok(), "{s}");
        }
        let seeded = json!({"seeded_from": {"kind": "play", "source_signature": sig.clone()}});
        assert!(should_seed("partial", Some(&seeded), &sig).is_err(), "the same play cache is not copied again");
        let newer = signature(&[("a".into(), 10, 5), ("b".into(), 25, 12)]);
        assert!(should_seed("partial", Some(&seeded), &newer).is_ok(), "the owner played since: copied again");
    }

    #[test]
    fn a_cache_with_shaders_or_pipelines_of_its_own_is_never_seeded_over() {
        // 2026-12-04 15:48:57, standard-longroad: "partial", holding the 25,776 shaders the 15:18
        // run's preload had translated, and a stamp a run wrote without the seed's record, so the
        // play cache's signature check let the seed through and the copy replaced the folder: the
        // next run's `shaders` command translated everything again
        let run_stamp = json!({"schema": "gtavi-bench/cache-stamp/1", "settings_key": "2344cc22e990c234",
                               "warmup": {"complete": false, "percent": 1.0}});
        let sig = signature(&[("pipelines/known-pipelines.bin".into(), 248914659, 1796284884)]);
        assert!(should_seed("partial", Some(&run_stamp), &sig).is_ok(), "the state alone allowed it");
        let why = own_content(Some(&run_stamp), 25776, 6).unwrap_err();
        assert!(why.contains("25776 shader files") && why.contains("never seeded over"), "{why}");
        assert!(own_content(None, 0, 3).is_err(), "pipelines alone are the cache's own too");
        assert!(own_content(None, 10, 0).is_err(), "no stamp: nothing says the files are only a seed's");
        // an empty cache, or one holding only what an earlier seed copied, may be seeded
        assert!(own_content(Some(&run_stamp), 0, 0).is_ok());
        let seeded = json!({"seeded_only": true, "seeded_from": {"kind": "play"}});
        assert!(own_content(Some(&seeded), 0, 5).is_ok());
        let ran = json!({"seeded_only": false, "seeded_from": {"kind": "play"}});
        assert!(own_content(Some(&ran), 0, 5).is_err(), "a run wrote its own stamp since the seed");
    }

    #[test]
    fn route_coverage_counts_the_routes_pipelines_in_the_play_list() {
        let route: String = (0..100).map(|i| format!("k{i}\n")).collect();
        let play: String = (0..99).map(|i| format!("k{i}\n")).chain(["other\n".to_string()]).collect();
        let c = route_coverage(Some(&route), &play, Some("C:/b/standard"));
        assert_eq!((c["covered"].as_bool(), c["covered_lines"].as_u64(), c["route_lines"].as_u64()), (Some(true), Some(99), Some(100)));
        let half: String = (0..50).map(|i| format!("k{i}\n")).collect();
        let c = route_coverage(Some(&route), &half, None);
        assert_eq!((c["covered"].as_bool(), c["coverage"].as_f64()), (Some(false), Some(0.5)));
        assert_eq!(route_coverage(None, &play, None)["covered"], false);
    }

    #[test]
    fn the_route_reference_is_a_finished_routes_list_same_profile_first() {
        let c = |dir: &str, profile: &str, written: &str, complete: bool| Candidate { dir: dir.into(),
            stamp: Some(json!({"schema": crate::shadercache::STAMP_SCHEMA, "profile": profile, "written_utc": written,
                               "book": {"route_complete": complete, "game_exe_sha256": "G", "early_lines": 5000}})),
            files: vec![(BOOK.into(), 1)], early_lines: 5000, ..Default::default() };
        let cands = vec![c("a", "darner", "2026-12-04T09:00:00Z", true), c("b", "victory", "2026-12-03T00:00:00Z", true),
                         c("c", "victory", "2026-12-04T10:00:00Z", false), c("d", "victory", "2026-12-04T08:00:00Z", true)];
        assert_eq!(route_reference(&cands, "victory", Some("g")), Some(3));
        assert_eq!(route_reference(&cands, "sixmoon", Some("G")), Some(0), "another profile's list when none of this one");
        assert_eq!(route_reference(&cands, "victory", Some("H")), None, "another game build");
        assert_eq!(route_reference(&cands, "victory", None), None);
    }

    #[test]
    fn records_stamps_and_messages() {
        let src = Source { dir: r"C:\U\victory\cache".into(), how: "{localappdata}/victory/cache".into(), exists: true, book: true, compiled_files: 3, translator: None };
        let route = json!({"covered": true, "coverage": 0.99});
        let r = record(&src, "all", "match", "abc", 100, 1 << 30, 3.21, &[("pipelines/x".into(), "changed while copying".into())],
                       &json!({"files": 101}), &route, "2026-12-04T12:00:00Z");
        assert_eq!((r["kind"].as_str(), r["files"].as_u64(), r["skipped"].as_u64(), r["seconds"].as_f64()), (Some("play"), Some(100), Some(1), Some(3.2)));
        let st = stamp("abc", &json!({"a": 1}), "victory", "2026-12-04T12:00:00Z", &r);
        assert_eq!(st["schema"], crate::shadercache::STAMP_SCHEMA);
        assert!(only_seeded(Some(&st)).is_some());
        assert!(warm_from_play(only_seeded(Some(&st)).unwrap()));
        let mut ran = st.clone();
        ran["seeded_only"] = json!(false);
        assert!(only_seeded(Some(&ran)).is_none(), "a run's own stamp is an ordinary Bench cache");
        let mut book = r.clone();
        book["what"] = json!("book");
        assert!(!warm_from_play(&book));
        assert_eq!(partial_message(&partial_block(&book)), "Shaders copied from your play cache (another port build: this one recompiles them).");
        let mut short = r.clone();
        short["route"] = json!({"covered": false, "coverage": 0.85});
        assert_eq!(partial_message(&partial_block(&short)), "Shaders copied from your play cache (about 85 % of the route). Run warms the rest first.");
        short["route"] = json!({"covered": false, "coverage": null});
        assert_eq!(partial_message(&partial_block(&short)), "Shaders copied from your play cache. Run tops them up with a warm-up first.");
    }

    /// Bench 0.5.23, 2026-12-04 17:41 (run 20261204-174101-darner-standard-portwatch): the cache
    /// folder had been deleted; the launcher seeded the new one at 16:41:01 and the run's own check
    /// found that seed in the folder's stamp. The event now says so; a folder deleted again (no
    /// stamp) is seeded again.
    #[test]
    fn a_seed_is_tied_to_the_cache_folder_and_named_when_skipped() {
        let sig = json!({"files": 5, "bytes": 252064958u64, "newest": 1796377810u64});
        let rec = json!({"kind": "play", "source": r"C:\Users\Alex\AppData\Local\darner\cache", "what": "book", "files": 5,
                         "bytes": 252064958u64, "source_signature": sig, "seeded_utc": "2026-12-04T16:41:01.953Z"});
        let st = stamp("51156bb2", &json!({"a": 1}), "darner", "2026-12-04T16:41:01.953Z", &rec);
        // the launcher's seed is in the folder: the run's check does not copy again, and says what is there
        let why = should_seed("partial", Some(&st), &sig).unwrap_err();
        assert_eq!(why, "already copied from this play cache, which has not changed since");
        let e = skipped_event(&why, Some(&st));
        assert_eq!(e["ok"], Value::Null);
        assert_eq!(e["seeded_before"]["seeded_utc"], "2026-12-04T16:41:01.953Z");
        assert_eq!(e["seeded_before"]["what"], "book");
        assert_eq!(e["seeded_before"]["only_seeded"], true);
        // the folder deleted (to the Recycle Bin): no stamp, so the same play cache is copied again
        assert!(should_seed("cold", None, &sig).is_ok());
        assert!(skipped_event("x", None).get("seeded_before").is_none());
    }
}

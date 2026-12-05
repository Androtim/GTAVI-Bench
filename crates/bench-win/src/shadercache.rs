// SPDX-License-Identifier: GPL-3.0-or-later
//! Read-only facts about a port's shader/pipeline cache folder, for bench-core's warm/cold/stale
//! decision: file census, the harness's own stamp, the VIctory family's pipeline files and its
//! warm-up mark (`<home>/warmed/<first 16 hex of BLAKE3(exe bytes)>`).

use std::path::Path;

use serde::{Deserialize, Serialize};

pub const STAMP: &str = ".gtavi-bench-cache.json";

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Census {
    pub exists: bool,
    pub files: u64,
    pub bytes: u64,
}

/// Files and bytes under `folder` (recursive).
pub fn census(folder: &Path) -> Census {
    let mut c = Census { exists: folder.is_dir(), ..Default::default() };
    let mut stack = vec![folder.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            match e.file_type() {
                Ok(t) if t.is_dir() => stack.push(e.path()),
                Ok(t) if t.is_file() => {
                    c.files += 1;
                    c.bytes += e.metadata().map(|m| m.len()).unwrap_or(0);
                }
                _ => {}
            }
        }
    }
    c
}

/// The harness's stamp (JSON) if present and parseable.
pub fn read_stamp(cache_dir: &Path) -> Option<serde_json::Value> {
    serde_json::from_slice(&std::fs::read(cache_dir.join(STAMP)).ok()?).ok()
}

/// Writes the stamp (content built by bench-core).
pub fn write_stamp(cache_dir: &Path, stamp: &serde_json::Value) -> crate::Result<std::path::PathBuf> {
    let f = cache_dir.join(STAMP);
    std::fs::write(&f, serde_json::to_string_pretty(stamp).map_err(|e| e.to_string())?)?;
    Ok(f)
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct VictoryPipelines {
    pub book_bytes: Option<u64>,
    /// Files whose name starts with the compiled prefix, in `pipelines/` and `pipelines/adapters/*/`.
    pub compiled_files: u64,
    pub compiled_bytes: u64,
}

pub fn victory_pipelines(cache_dir: &Path, pipelines_dir: &str, book: &str, compiled_prefix: &str) -> VictoryPipelines {
    let base = cache_dir.join(pipelines_dir);
    let mut v = VictoryPipelines { book_bytes: std::fs::metadata(base.join(book)).ok().map(|m| m.len()), ..Default::default() };
    let mut dirs = vec![base.clone()];
    if let Ok(rd) = std::fs::read_dir(base.join("adapters")) {
        dirs.extend(rd.flatten().map(|e| e.path()).filter(|p| p.is_dir()));
    }
    for d in dirs {
        if let Ok(rd) = std::fs::read_dir(&d) {
            for e in rd.flatten() {
                if bench_core::shadercache::is_compiled_pipeline(&e.file_name().to_string_lossy(), compiled_prefix) && e.path().is_file() {
                    v.compiled_files += 1;
                    v.compiled_bytes += e.metadata().map(|m| m.len()).unwrap_or(0);
                }
            }
        }
    }
    v
}

/// "match" | "mismatch" | "unknown" for the VIctory warm-up mark of `layer_exe` in `marks_dir`.
pub fn victory_mark(marks_dir: &Path, layer_exe: &Path) -> &'static str {
    let Some(digest) = blake3_file_cached(layer_exe) else { return "unknown" };
    if marks_dir.join(&digest[..16]).is_file() {
        "match"
    } else {
        "mismatch"
    }
}

/// The BLAKE3 hex digest of a file, remembered by path, size and modification time (the launcher
/// checks the warm-up mark on every port or preset change).
fn blake3_file_cached(path: &Path) -> Option<String> {
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};
    type Key = (std::path::PathBuf, u64, Option<std::time::SystemTime>);
    static CACHE: OnceLock<Mutex<HashMap<Key, String>>> = OnceLock::new();
    let meta = std::fs::metadata(path).ok()?;
    let key = (path.to_path_buf(), meta.len(), meta.modified().ok());
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(h) = cache.lock().ok().and_then(|m| m.get(&key).cloned()) {
        return Some(h);
    }
    let h = blake3::hash(&std::fs::read(path).ok()?).to_hex().to_string();
    if let Ok(mut m) = cache.lock() {
        m.insert(key, h.clone());
    }
    Some(h)
}

// ---- a port's own preload mark (Arbor-mix's locked builds) -------------------------------------

/// The title's folder as Arbor-mix's `play` names it (apps/victory/src/play.rs `prepare`, 350fbe0):
/// the title exe canonicalized (the path as given when that fails), Windows' `\\?\` prefix
/// dropped, then its parent.
pub fn title_folder_as_port_sees_it(game_exe: &Path) -> std::path::PathBuf {
    let exe = std::fs::canonicalize(game_exe).unwrap_or_else(|_| game_exe.to_path_buf());
    let exe = std::path::PathBuf::from(exe.to_string_lossy().trim_start_matches(r"\\?\").to_owned());
    exe.parent().map(Path::to_path_buf).unwrap_or_default()
}

/// The pipeline book's path as Arbor-mix's `forced_preload` builds it from `{P}_CACHE_DIR`:
/// `cache_subdir("shaders")`, its file name replaced by `pipelines`, then `known-pipelines.bin`.
pub fn book_as_port_sees_it(cache_dir: &Path) -> std::path::PathBuf {
    cache_dir.join("shaders").with_file_name("pipelines").join("known-pipelines.bin")
}

/// Arbor-mix's preload mark name (play.rs `forced_preload`): the first 16 hex digits of
/// BLAKE3(the port exe's bytes, then the title's folder, then the pipeline book's path, both as
/// their OS bytes). One mark per exe, title copy and cache: another cache is preloaded again.
/// None: the port exe could not be read. Remembered by the exe's path, size and time.
pub fn arbor_preload_key(layer_exe: &Path, game_exe: &Path, cache_dir: &Path) -> Option<String> {
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};
    type Key = (std::path::PathBuf, u64, Option<std::time::SystemTime>, std::path::PathBuf, std::path::PathBuf);
    static CACHE: OnceLock<Mutex<HashMap<Key, String>>> = OnceLock::new();
    let folder = title_folder_as_port_sees_it(game_exe);
    let book = book_as_port_sees_it(cache_dir);
    let meta = std::fs::metadata(layer_exe).ok()?;
    let key = (layer_exe.to_path_buf(), meta.len(), meta.modified().ok(), folder.clone(), book.clone());
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(h) = cache.lock().ok().and_then(|m| m.get(&key).cloned()) {
        return Some(h);
    }
    let mut hasher = blake3::Hasher::new();
    hasher.update(&std::fs::read(layer_exe).ok()?);
    hasher.update(folder.as_os_str().as_encoded_bytes());
    hasher.update(book.as_os_str().as_encoded_bytes());
    let h = hasher.finalize().to_hex()[..16].to_string();
    if let Ok(mut m) = cache.lock() {
        m.insert(key, h.clone());
    }
    Some(h)
}

/// The port's preload mark for this exe, title and cache in `marks_dir` (`<home>/preloaded`),
/// judged as the port judges it (bench_core::shadercache::preload_verdict): the book's size now
/// against the size the mark holds.
pub fn arbor_preload_mark(marks_dir: &Path, layer_exe: &Path, game_exe: &Path, cache_dir: &Path) -> bench_core::shadercache::PreloadMark {
    let book_bytes = std::fs::metadata(book_as_port_sees_it(cache_dir)).map(|m| m.len()).unwrap_or(0);
    let Some(key) = arbor_preload_key(layer_exe, game_exe, cache_dir) else {
        return bench_core::shadercache::PreloadMark { state: "unknown".into(), marked_bytes: None, book_bytes, by_bench: false };
    };
    // the port: read_to_string, trim, parse as a u64; anything else is no mark
    let marked = std::fs::read_to_string(marks_dir.join(&key)).ok().and_then(|t| t.trim().parse::<u64>().ok());
    // Bench's own record beside it: the mark still holds what Bench wrote (the port rewrites the
    // mark only after a preload of its own)
    let by_bench = marked.is_some() && std::fs::read_to_string(marks_dir.join(format!("{key}{}", bench_core::shadercache::BENCH_MARK_SUFFIX))).ok()
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        .is_some_and(|v| v["mark_bytes"].as_u64() == marked);
    bench_core::shadercache::PreloadMark { state: bench_core::shadercache::preload_verdict(marked, book_bytes).into(), marked_bytes: marked, book_bytes, by_bench }
}

/// What [`write_arbor_preload_mark`] did.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct MarkWrite {
    /// the mark file
    pub mark: std::path::PathBuf,
    /// the verdict before ("match" | "missing" | "outdated")
    pub before: String,
    /// the mark was (re)written; false: it already passed
    pub written: bool,
    /// the book's size the mark holds now
    pub book_bytes: u64,
}

/// 1.0.13 (owner, 2026-12-05: "never build all shaders"): makes Arbor-mix's locked build skip its
/// forced preload of the whole pipeline book. Before a launch, when its mark for this exe, title
/// and cache is missing or would not pass, writes it in `marks_dir` (Bench's private home, never
/// the user's: `forbidden` lists the roots it must not be under) holding the book's size now, as
/// the port writes it ("<n>\r\n"), with Bench's own record beside it. Called before every launch,
/// so a book that grew past 2 % during the last warm-up never makes the next start preload.
/// Err: not written (the port may then preload: the caller warns).
pub fn write_arbor_preload_mark(marks_dir: &Path, layer_exe: &Path, game_exe: &Path, cache_dir: &Path, forbidden: &[std::path::PathBuf],
                                when_utc: &str) -> Result<MarkWrite, String> {
    let norm = |p: &Path| p.to_string_lossy().replace('/', "\\").trim_end_matches('\\').to_lowercase();
    let dir = norm(marks_dir);
    if let Some(r) = forbidden.iter().map(|r| norm(r)).filter(|r| !r.is_empty()).find(|r| dir == *r || dir.starts_with(&format!("{r}\\"))) {
        return Err(format!("the mark folder {} is in the user's own data ({r}): never written", marks_dir.display()));
    }
    let now = arbor_preload_mark(marks_dir, layer_exe, game_exe, cache_dir);
    let key = arbor_preload_key(layer_exe, game_exe, cache_dir).ok_or_else(|| format!("{} could not be read", layer_exe.display()))?;
    let mark = marks_dir.join(&key);
    if now.state == "match" {
        return Ok(MarkWrite { mark, before: now.state, written: false, book_bytes: now.marked_bytes.unwrap_or(now.book_bytes) });
    }
    std::fs::create_dir_all(marks_dir).map_err(|e| format!("{}: {e}", marks_dir.display()))?;
    std::fs::write(&mark, format!("{}\r\n", now.book_bytes)).map_err(|e| format!("{}: {e}", mark.display()))?;
    let rec = serde_json::json!({"schema": "gtavi-bench/port-preload-mark/1", "mark_bytes": now.book_bytes, "written_utc": when_utc,
        "why": "written by GTAVI-Bench so the port skips its preload of the whole pipeline book; not a finished preload",
        "before": now.state, "before_bytes": now.marked_bytes});
    let _ = std::fs::write(marks_dir.join(format!("{key}{}", bench_core::shadercache::BENCH_MARK_SUFFIX)),
                           serde_json::to_string_pretty(&rec).unwrap_or_default());
    Ok(MarkWrite { mark, before: now.state, written: true, book_bytes: now.book_bytes })
}

// ---- shader pre-warm (bench_core::prewarm) -----------------------------------------------------

/// The 64-hex ASCII tokens of an executable (the VIctory family's translator id is one), memoised
/// by path, size and modification time. None: unreadable.
pub fn exe_hex64_tokens(exe: &Path) -> Option<Vec<String>> {
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};
    type Key = (std::path::PathBuf, u64, Option<std::time::SystemTime>);
    static CACHE: OnceLock<Mutex<HashMap<Key, Vec<String>>>> = OnceLock::new();
    let meta = std::fs::metadata(exe).ok()?;
    let key = (exe.to_path_buf(), meta.len(), meta.modified().ok());
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(t) = cache.lock().unwrap().get(&key) {
        return Some(t.clone());
    }
    let t = bench_core::prewarm::hex64_tokens(&std::fs::read(exe).ok()?);
    cache.lock().unwrap().insert(key, t.clone());
    Some(t)
}

/// Does the executable contain `text` (ASCII or UTF-16LE)? None: unreadable.
pub fn exe_contains(exe: &Path, text: &str) -> Option<bool> {
    let data = std::fs::read(exe).ok()?;
    Some(!crate::clues::scan_needles(&data, &[text.to_string()]).is_empty())
}

/// The id in a cache's `translator.txt` ("<64 hex> <format>"), if any.
pub fn translator_txt(cache_dir: &Path) -> Option<String> {
    bench_core::prewarm::translator_id(&std::fs::read_to_string(cache_dir.join("translator.txt")).ok()?)
}

/// What a possible seed source holds (read-only).
pub fn seed_candidate(dir: &Path) -> bench_core::prewarm::Candidate {
    use bench_core::prewarm::{EARLY, PIPELINES, SEED_FILES};
    let pipes = dir.join(PIPELINES);
    let files = SEED_FILES.iter().filter_map(|n| std::fs::metadata(pipes.join(n)).ok().filter(|m| m.is_file()).map(|m| (n.to_string(), m.len()))).collect();
    let early_lines = std::fs::read(pipes.join(EARLY)).map(|b| b.split(|c| *c == b'\n').filter(|l| l.iter().any(|c| !c.is_ascii_whitespace())).count() as u64).unwrap_or(0);
    bench_core::prewarm::Candidate {
        dir: dir.to_string_lossy().into_owned(),
        stamp: read_stamp(dir),
        files,
        early_lines,
        has_shaders_dir: dir.join("shaders").is_dir(),
        translator: translator_txt(dir),
    }
}

/// Lines of the cache's own used list (0: none).
pub fn early_lines(cache_dir: &Path) -> u64 {
    seed_candidate(cache_dir).early_lines
}

/// What a seed copied.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SeedCopy {
    pub files: u64,
    pub bytes: u64,
    pub seconds: f64,
}

fn copy_one(from: &Path, to: &Path, out: &mut SeedCopy) -> crate::Result<()> {
    if let Some(d) = to.parent() {
        std::fs::create_dir_all(d)?;
    }
    // a partial copy never takes the real name
    let part = to.with_extension(format!("{}gtavi-bench-part", to.extension().map(|e| format!("{}.", e.to_string_lossy())).unwrap_or_default()));
    out.bytes += std::fs::copy(from, &part)?;
    std::fs::rename(&part, to)?;
    out.files += 1;
    Ok(())
}

/// What [`copy_seed`] would copy into `to` now (files not already there, and their bytes), read
/// only: for the plan before a run (1.0.17). `seconds` stays 0.
pub fn seed_size(from: &Path, to: &Path, files: &[String], shaders: bool) -> SeedCopy {
    let mut out = SeedCopy::default();
    for rel in seed_list(from, files, shaders) {
        if to.join(&rel).exists() {
            continue;
        }
        if let Ok(m) = std::fs::metadata(from.join(&rel)) {
            out.files += 1;
            out.bytes += m.len();
        }
    }
    out
}

/// Copies the seed's files (`files`: relative paths) and, with `shaders`, its `shaders/` folder
/// from `from` into `to`, then writes `record` as `SEED_RECORD`. Never deletes anything; a file
/// already in `to` is left as it is.
pub fn copy_seed(from: &Path, to: &Path, files: &[String], shaders: bool, record: &serde_json::Value) -> crate::Result<SeedCopy> {
    let t0 = std::time::Instant::now();
    let mut out = SeedCopy::default();
    std::fs::create_dir_all(to)?;
    for rel in &seed_list(from, files, shaders) {
        let dest = to.join(rel);
        if dest.exists() {
            continue;
        }
        copy_one(&from.join(rel), &dest, &mut out)?;
    }
    std::fs::write(to.join(bench_core::prewarm::SEED_RECORD), serde_json::to_string_pretty(record).map_err(|e| e.to_string())?)?;
    out.seconds = t0.elapsed().as_secs_f64();
    Ok(out)
}

/// The files a seed copy takes from `from` (relative, '/'): the named files, then every file under
/// its `shaders` folder when `shaders`.
pub fn seed_list(from: &Path, files: &[String], shaders: bool) -> Vec<String> {
    let mut list: Vec<String> = files.to_vec();
    if shaders {
        let mut stack = vec![from.join("shaders")];
        while let Some(d) = stack.pop() {
            let Ok(rd) = std::fs::read_dir(&d) else { continue };
            for e in rd.flatten() {
                let p = e.path();
                match e.file_type() {
                    Ok(t) if t.is_dir() => stack.push(p),
                    Ok(t) if t.is_file() => {
                        if let Ok(rel) = p.strip_prefix(from) {
                            list.push(rel.to_string_lossy().replace('\\', "/"));
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    list
}

// ---- seed from the owner's play cache (bench_core::playseed) --------------------------------------
//
// The play cache is only ever read: listed, opened read-only with every share flag (a running
// layer is never blocked), never written, renamed, locked or deleted.

/// Opens a file read-only without blocking anyone: read, write and delete sharing.
fn open_shared(p: &Path) -> std::io::Result<std::fs::File> {
    use std::os::windows::fs::OpenOptionsExt;
    std::fs::OpenOptions::new().read(true).share_mode(0x7).open(p)
}

/// A whole text file of the play cache, read the same way (None: missing or unreadable).
pub fn read_shared(p: &Path) -> Option<String> {
    use std::io::Read;
    let mut s = String::new();
    open_shared(p).ok()?.read_to_string(&mut s).ok()?;
    Some(s)
}

fn mtime_s(m: &std::fs::Metadata) -> u64 {
    m.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs()).unwrap_or(0)
}

/// The files a play seed takes from `src`: every file under the `entries` (top-level files or
/// folders, '/' separated), as (relative path, bytes, modification time in seconds), sorted. Lock
/// files and the tool's partial copies are left out. Read only.
pub fn play_files(src: &Path, entries: &[String]) -> Vec<(String, u64, u64)> {
    let mut out = vec![];
    for e in entries {
        let p = src.join(e);
        let Ok(m) = std::fs::metadata(&p) else { continue };
        if m.is_file() {
            if !bench_core::playseed::never_copied(e) {
                out.push((e.replace('\\', "/"), m.len(), mtime_s(&m)));
            }
            continue;
        }
        let mut stack = vec![p];
        while let Some(d) = stack.pop() {
            let Ok(rd) = std::fs::read_dir(&d) else { continue };
            for x in rd.flatten() {
                let xp = x.path();
                match x.file_type() {
                    Ok(t) if t.is_dir() => stack.push(xp),
                    Ok(t) if t.is_file() => {
                        let Ok(rel) = xp.strip_prefix(src) else { continue };
                        let rel = rel.to_string_lossy().replace('\\', "/");
                        if bench_core::playseed::never_copied(&rel) {
                            continue;
                        }
                        let m = x.metadata().ok();
                        out.push((rel, m.as_ref().map(|m| m.len()).unwrap_or(0), m.as_ref().map(mtime_s).unwrap_or(0)));
                    }
                    _ => {}
                }
            }
        }
    }
    out.sort();
    out.dedup_by(|a, b| a.0 == b.0);
    out
}

/// One file: `from` opened with [`open_shared`], written to `to`; `step(bytes so far)` as it goes.
fn copy_shared(from: &Path, to: &Path, buf: &mut [u8], step: &mut dyn FnMut(u64)) -> std::io::Result<u64> {
    use std::io::{Read, Write};
    let mut r = open_shared(from)?;
    let mut w = std::fs::File::create(to)?;
    let mut n = 0u64;
    loop {
        let k = r.read(buf)?;
        if k == 0 {
            break;
        }
        w.write_all(&buf[..k])?;
        n += k as u64;
        step(n);
    }
    w.flush()?;
    Ok(n)
}

/// A folder beside `target` (same parent): `<name><suffix>`.
fn beside(target: &Path, suffix: &str) -> std::path::PathBuf {
    let name = target.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "cache".into());
    target.with_file_name(format!("{name}{suffix}"))
}

pub const PLAY_PART: &str = ".play-seed-part";
pub const PLAY_OLD: &str = ".play-seed-old";

/// What a play seed copied.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PlayCopy {
    pub files: u64,
    pub bytes: u64,
    pub seconds: f64,
    /// files left out (relative path, why): unreadable, or changed while being copied
    pub skipped: Vec<(String, String)>,
    /// files the Bench cache already had: kept as they were, never overwritten
    #[serde(default)]
    pub kept: u64,
}

/// Copies `files` (from [`play_files`]) of the play cache `src` into a folder beside `target`,
/// writes the stamp `stamp_for` builds from what was copied, then puts the folder in place of
/// `target` when there is no Bench cache there yet. An existing Bench cache with any content is
/// never renamed, replaced or deleted: only the files it lacks are moved into it, and its stamp
/// stays `seeded_only` only if it was (owner/coordinator, 2026-12-04, after a seed wiped
/// longroad's translated shaders). A cancelled or failed copy removes its own folder and leaves
/// `target` as it was, so nothing half-copied ever looks warm. `progress(done, total)` is called
/// as bytes go by. The source is only read.
pub fn copy_play_seed(src: &Path, files: &[(String, u64, u64)], target: &Path, stamp_for: &dyn Fn(&PlayCopy) -> serde_json::Value,
                      progress: &mut dyn FnMut(u64, u64), cancelled: &dyn Fn() -> bool) -> crate::Result<PlayCopy> {
    let t0 = std::time::Instant::now();
    let part = beside(target, PLAY_PART);
    if part.exists() {
        std::fs::remove_dir_all(&part)?; // a copy that was cut short earlier (the tool's own folder)
    }
    std::fs::create_dir_all(&part)?;
    // an existing Bench cache with content is never replaced: only its missing files are added
    // (2026-12-04 15:48:57: a seed replaced longroad's cache and its 25,776 translated shaders)
    let merge = has_content(target);
    let old_stamp = read_stamp(target);
    let mut out = PlayCopy::default();
    let files: Vec<(String, u64, u64)> = files.iter().filter(|f| {
        let there = merge && target.join(&f.0).exists();
        if there {
            out.kept += 1;
        }
        !there
    }).cloned().collect();
    let total: u64 = files.iter().map(|f| f.1).sum();
    let mut done = 0u64;
    let mut buf = vec![0u8; 1 << 20];
    progress(0, total);
    let fail = |part: &Path, e: crate::Error| -> crate::Result<PlayCopy> {
        let _ = std::fs::remove_dir_all(part);
        Err(e)
    };
    for (rel, bytes, mtime) in &files {
        if cancelled() {
            return fail(&part, "cancelled".into());
        }
        let from = src.join(rel);
        let to = part.join(rel);
        if let Some(d) = to.parent() {
            if let Err(e) = std::fs::create_dir_all(d) {
                return fail(&part, e.into());
            }
        }
        let copied = copy_shared(&from, &to, &mut buf, &mut |n| progress((done + n).min(total), total));
        // a file the port rewrote while it was read is not trusted: left out
        let after = std::fs::metadata(&from).ok().map(|m| (m.len(), mtime_s(&m)));
        match copied {
            Ok(n) if after == Some((*bytes, *mtime)) && n == *bytes => {
                out.files += 1;
                out.bytes += n;
            }
            Ok(_) => {
                let _ = std::fs::remove_file(&to);
                out.skipped.push((rel.clone(), "changed while it was copied".into()));
            }
            Err(e) => {
                let _ = std::fs::remove_file(&to);
                out.skipped.push((rel.clone(), format!("not readable: {e}")));
            }
        }
        done += bytes;
        progress(done.min(total), total);
    }
    if out.files == 0 && out.kept == 0 {
        return fail(&part, "no file of the play cache could be read".into());
    }
    if cancelled() {
        return fail(&part, "cancelled".into());
    }
    out.seconds = t0.elapsed().as_secs_f64();
    if merge {
        // into the existing cache: each new file moved in beside what is there (nothing of it is
        // renamed, replaced or deleted); a file that appeared meanwhile is kept as it is
        let mut moved = PlayCopy { kept: out.kept, skipped: out.skipped.clone(), ..Default::default() };
        for (rel, bytes, _) in &files {
            let (from, to) = (part.join(rel), target.join(rel));
            if !from.is_file() {
                continue;
            }
            if to.exists() {
                moved.kept += 1;
                continue;
            }
            if let Some(d) = to.parent() {
                let _ = std::fs::create_dir_all(d);
            }
            match std::fs::rename(&from, &to) {
                Ok(()) => {
                    moved.files += 1;
                    moved.bytes += *bytes;
                }
                Err(e) => moved.skipped.push((rel.clone(), format!("not moved into the cache: {e}"))),
            }
        }
        let _ = std::fs::remove_dir_all(&part);
        moved.seconds = t0.elapsed().as_secs_f64();
        let mut st = stamp_for(&moved);
        // the cache keeps content of its own: only a cache that was nothing but a seed stays one
        let was_seed_only = old_stamp.as_ref().is_some_and(|s| s["seeded_only"] == true);
        st["seeded_only"] = serde_json::json!(was_seed_only);
        st["seed_merged"] = serde_json::json!(true);
        write_stamp(target, &st)?;
        return Ok(moved);
    }
    if let Err(e) = write_stamp(&part, &stamp_for(&out)) {
        return fail(&part, e);
    }
    // into place: `target` is absent, or an empty folder or one holding only a stamp (removed
    // first: nothing else is ever deleted, owner 2026-12-04)
    if target.exists() {
        let _ = std::fs::remove_file(target.join(STAMP));
        if let Err(e) = std::fs::remove_dir(target) {
            return fail(&part, format!("the GTAVI-Bench cache {} could not be replaced (in use?): {e}", target.display()).into());
        }
    }
    if let Err(e) = std::fs::rename(&part, target) {
        if let Some(st) = &old_stamp {
            let _ = std::fs::create_dir_all(target);
            let _ = write_stamp(target, st);
        }
        return fail(&part, e.into());
    }
    out.seconds = t0.elapsed().as_secs_f64();
    Ok(out)
}

/// `target` holds anything beside the tool's stamp (a file or a folder, even an empty one).
fn has_content(target: &Path) -> bool {
    std::fs::read_dir(target).into_iter().flatten().flatten().any(|e| e.file_name() != STAMP)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arbors_preload_mark_key_and_verdict() {
        let d = tempfile_dir("arbor-mark");
        let (game_dir, cache, marks) = (d.join("GTAVI-Game"), d.join("cache").join("standard-victory-locked"), d.join("preloaded"));
        std::fs::create_dir_all(&game_dir).unwrap();
        std::fs::create_dir_all(cache.join("pipelines")).unwrap();
        std::fs::create_dir_all(&marks).unwrap();
        let game = game_dir.join("game_scarlett_master.exe");
        std::fs::write(&game, b"title").unwrap();
        let exe = d.join("victory-fps.exe");
        std::fs::write(&exe, b"locked port").unwrap();
        // the key: BLAKE3 over the exe's bytes, the canonical title folder (no \\?\), the book path
        let canon = std::fs::canonicalize(&game_dir).unwrap().to_string_lossy().trim_start_matches(r"\\?\").to_string();
        assert_eq!(title_folder_as_port_sees_it(&game).to_string_lossy(), canon);
        assert!(!canon.starts_with(r"\\"));
        let book = format!("{}\\pipelines\\known-pipelines.bin", cache.to_string_lossy());
        assert_eq!(book_as_port_sees_it(&cache).to_string_lossy(), book);
        let mut want = blake3::Hasher::new();
        want.update(b"locked port");
        want.update(canon.as_bytes());
        want.update(book.as_bytes());
        let want = want.finalize().to_hex()[..16].to_string();
        assert_eq!(arbor_preload_key(&exe, &game, &cache).as_deref(), Some(want.as_str()));
        // no mark, a mark with the book's size, the book grown past 2 %
        assert_eq!(arbor_preload_mark(&marks, &exe, &game, &cache).state, "missing");
        std::fs::write(cache.join("pipelines/known-pipelines.bin"), vec![0u8; 1000]).unwrap();
        std::fs::write(marks.join(&want), "1000\r\n").unwrap();
        let m = arbor_preload_mark(&marks, &exe, &game, &cache);
        assert_eq!((m.state.as_str(), m.marked_bytes, m.book_bytes), ("match", Some(1000), 1000));
        std::fs::write(cache.join("pipelines/known-pipelines.bin"), vec![0u8; 1100]).unwrap();
        assert_eq!(arbor_preload_mark(&marks, &exe, &game, &cache).state, "outdated");
        // another cache folder: another key, no mark
        assert_eq!(arbor_preload_mark(&marks, &exe, &game, &d.join("cache").join("standard")).state, "missing");
        // no port exe: not checked
        assert_eq!(arbor_preload_mark(&marks, &d.join("none.exe"), &game, &cache).state, "unknown");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// 1.0.13: Bench writes the port's mark in its own home so its full preload is skipped, rewrites
    /// it when the book outgrew it, leaves a passing mark alone and never writes in the user's home.
    #[test]
    fn bench_writes_the_arbor_mark_in_its_own_home_only() {
        let d = tempfile_dir("arbor-mark-write");
        let (game_dir, cache) = (d.join("GTAVI-Game"), d.join("cache").join("standard-victory-locked"));
        let bench_marks = d.join("GTAVI-bench").join("home").join("localappdata").join("victory").join("preloaded");
        let user_home = d.join("Users").join("Alex").join("AppData").join("Local").join("victory");
        std::fs::create_dir_all(&game_dir).unwrap();
        std::fs::create_dir_all(cache.join("pipelines")).unwrap();
        let game = game_dir.join("game_scarlett_master.exe");
        std::fs::write(&game, b"title").unwrap();
        let exe = d.join("Arbor-mix-pw.exe");
        std::fs::write(&exe, b"locked port 2").unwrap();
        let key = arbor_preload_key(&exe, &game, &cache).unwrap();
        let forbidden = vec![user_home.clone(), d.join("GTAVI-owner-layers")];
        // the user's own home: refused, nothing written
        let e = write_arbor_preload_mark(&user_home.join("preloaded"), &exe, &game, &cache, &forbidden, "t").unwrap_err();
        assert!(e.contains("user's own data"), "{e}");
        assert!(!user_home.exists());
        // no book yet: a mark of 0, which the port passes (0..=0 holds 0)
        let w = write_arbor_preload_mark(&bench_marks, &exe, &game, &cache, &forbidden, "t").unwrap();
        assert_eq!((w.before.as_str(), w.written, w.book_bytes), ("missing", true, 0));
        assert_eq!(std::fs::read_to_string(bench_marks.join(&key)).unwrap(), "0\r\n");
        let m = arbor_preload_mark(&bench_marks, &exe, &game, &cache);
        assert_eq!((m.state.as_str(), m.by_bench), ("match", true));
        // the warm-up wrote the book: grown past 2 %, rewritten before the next launch
        std::fs::write(cache.join("pipelines/known-pipelines.bin"), vec![0u8; 5000]).unwrap();
        assert_eq!(arbor_preload_mark(&bench_marks, &exe, &game, &cache).state, "outdated");
        let w = write_arbor_preload_mark(&bench_marks, &exe, &game, &cache, &forbidden, "t").unwrap();
        assert_eq!((w.before.as_str(), w.written, w.book_bytes), ("outdated", true, 5000));
        assert_eq!(std::fs::read_to_string(bench_marks.join(&key)).unwrap(), "5000\r\n");
        // exactly the port's rule: m - m/10 ..= m + m/50
        assert_eq!(bench_core::shadercache::preload_verdict(Some(5000), 5100), "match");
        assert_eq!(bench_core::shadercache::preload_verdict(Some(5000), 5101), "outdated");
        // passing: left alone
        let w = write_arbor_preload_mark(&bench_marks, &exe, &game, &cache, &forbidden, "t").unwrap();
        assert!(!w.written);
        // a mark the port wrote after a preload of its own (no Bench record): not Bench's
        std::fs::remove_file(bench_marks.join(format!("{key}{}", bench_core::shadercache::BENCH_MARK_SUFFIX))).unwrap();
        assert!(!arbor_preload_mark(&bench_marks, &exe, &game, &cache).by_bench);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Checks the key against a real mark (read only), when asked:
    /// GTAVI_BENCH_ARBOR_MARK=<port exe>|<title exe>|<cache folder>|<mark file name>.
    #[test]
    #[ignore]
    fn a_real_arbor_mark_matches() {
        let Ok(v) = std::env::var("GTAVI_BENCH_ARBOR_MARK") else { return };
        let p: Vec<&str> = v.split('|').collect();
        assert_eq!(arbor_preload_key(Path::new(p[0]), Path::new(p[1]), Path::new(p[2])).as_deref(), Some(p[3]));
    }

    fn tempfile_dir(tag: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("bench-win-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn census_and_marks() {
        let d = std::env::temp_dir().join(format!("bench-win-cache-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("pipelines/adapters/gpu0")).unwrap();
        std::fs::create_dir_all(d.join("warmed")).unwrap();
        std::fs::write(d.join("pipelines/known-pipelines.bin"), [0u8; 10]).unwrap();
        std::fs::write(d.join("pipelines/adapters/gpu0/host-pipelines.bin.1"), [0u8; 7]).unwrap();
        std::fs::write(d.join("layer.exe"), b"exe").unwrap();
        let c = census(&d.join("pipelines"));
        assert_eq!((c.files, c.bytes), (2, 17));
        let v = victory_pipelines(&d, "pipelines", "known-pipelines.bin", "host-pipelines.bin");
        assert_eq!((v.book_bytes, v.compiled_files), (Some(10), 1));
        assert_eq!(victory_mark(&d.join("warmed"), &d.join("layer.exe")), "mismatch");
        let h = blake3::hash(b"exe").to_hex();
        std::fs::write(d.join("warmed").join(&h.as_str()[..16]), b"").unwrap();
        assert_eq!(victory_mark(&d.join("warmed"), &d.join("layer.exe")), "match");
        write_stamp(&d, &serde_json::json!({"schema": "gtavi-bench/cache-stamp/1"})).unwrap();
        assert_eq!(read_stamp(&d).unwrap()["schema"], "gtavi-bench/cache-stamp/1");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn seed_copy() {
        let d = std::env::temp_dir().join(format!("bench-win-seed-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let (src, dst) = (d.join("src"), d.join("dst"));
        std::fs::create_dir_all(src.join("pipelines")).unwrap();
        std::fs::create_dir_all(src.join("shaders/ab")).unwrap();
        std::fs::write(src.join("pipelines/known-pipelines.bin"), [1u8; 10]).unwrap();
        std::fs::write(src.join("pipelines/early-pipelines.txt"), "a\nb\n\nc\n").unwrap();
        std::fs::write(src.join("pipelines/host-pipelines.bin"), [1u8; 5]).unwrap();
        std::fs::write(src.join("shaders/ab/x.dxil"), [2u8; 3]).unwrap();
        std::fs::write(src.join("translator.txt"), format!("{} DXIL", "e".repeat(64))).unwrap();
        let c = seed_candidate(&src);
        assert_eq!(c.early_lines, 3);
        assert_eq!(c.files.len(), 2);
        assert!(c.has_shaders_dir);
        assert_eq!(c.translator, Some("e".repeat(64)));
        let files = vec!["pipelines/known-pipelines.bin".to_string(), "pipelines/early-pipelines.txt".to_string()];
        let r = copy_seed(&src, &dst, &files, false, &serde_json::json!({"from": "src"})).unwrap();
        assert_eq!((r.files, r.bytes), (2, 17));
        assert!(!dst.join("pipelines/host-pipelines.bin").exists(), "compiled pipelines are never seeded");
        assert!(!dst.join("shaders").exists());
        assert!(dst.join(bench_core::prewarm::SEED_RECORD).is_file());
        let r = copy_seed(&src, &dst, &files, true, &serde_json::json!({})).unwrap();
        assert_eq!(r.files, 1, "files already there are kept, shaders/ copied");
        assert!(dst.join("shaders/ab/x.dxil").is_file());
        let _ = std::fs::remove_dir_all(&d);
    }

    fn tree_state(d: &Path) -> Vec<(String, u64, Option<std::time::SystemTime>, String)> {
        use sha2::Digest;
        let mut v = vec![];
        let mut stack = vec![d.to_path_buf()];
        while let Some(x) = stack.pop() {
            for e in std::fs::read_dir(&x).unwrap().flatten() {
                let p = e.path();
                if p.is_dir() {
                    stack.push(p.clone());
                    v.push((p.to_string_lossy().into_owned(), 0, None, String::new()));
                } else {
                    let m = std::fs::metadata(&p).unwrap();
                    v.push((p.to_string_lossy().into_owned(), m.len(), m.modified().ok(), hex::encode(sha2::Sha256::digest(std::fs::read(&p).unwrap()))));
                }
            }
        }
        v.sort();
        v
    }

    #[test]
    fn play_seed_copies_into_place_and_never_touches_the_play_cache() {
        let d = std::env::temp_dir().join(format!("bench-win-playseed-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let (src, root) = (d.join("play"), d.join("bench"));
        let target = root.join("standard");
        std::fs::create_dir_all(src.join("pipelines/adapters/hw-10de")).unwrap();
        std::fs::create_dir_all(src.join("shaders/ab")).unwrap();
        std::fs::create_dir_all(src.join("cpu-mirrors")).unwrap();
        std::fs::write(src.join("pipelines/known-pipelines.bin"), [1u8; 100]).unwrap();
        std::fs::write(src.join("pipelines/early-pipelines.txt"), "k1\nk2\n").unwrap();
        std::fs::write(src.join("pipelines/adapters/hw-10de/host-pipelines.bin"), [2u8; 3000]).unwrap();
        std::fs::write(src.join("pipelines/host-pipelines.lock"), b"").unwrap();
        std::fs::write(src.join("shaders/ab/x.dxil"), [3u8; 50]).unwrap();
        std::fs::write(src.join("translator.txt"), "id").unwrap();
        std::fs::write(src.join("cpu-mirrors/big.bin"), [4u8; 5000]).unwrap();
        // an old Bench cache that is not warm: the seed is added to it, nothing of it goes
        std::fs::create_dir_all(target.join("pipelines")).unwrap();
        std::fs::write(target.join("pipelines/stale.bin"), b"old").unwrap();
        let before = tree_state(&src);
        let entries: Vec<String> = ["pipelines", "shaders", "translator.txt", "missing"].iter().map(|s| s.to_string()).collect();
        let files = play_files(&src, &entries);
        assert_eq!(files.iter().map(|f| f.0.as_str()).collect::<Vec<_>>(),
                   vec!["pipelines/adapters/hw-10de/host-pipelines.bin", "pipelines/early-pipelines.txt", "pipelines/known-pipelines.bin",
                        "shaders/ab/x.dxil", "translator.txt"], "no lock file, nothing outside the list");
        let mut seen = vec![];
        let r = copy_play_seed(&src, &files, &target, &|c| serde_json::json!({"schema": "gtavi-bench/cache-stamp/1", "files": c.files}),
                               &mut |a, b| seen.push((a, b)), &|| false).unwrap();
        assert_eq!((r.files, r.bytes), (5, 3158));
        assert!(r.skipped.is_empty());
        assert_eq!(seen.last(), Some(&(3158, 3158)));
        assert!(target.join("pipelines/adapters/hw-10de/host-pipelines.bin").is_file());
        assert!(target.join("translator.txt").is_file());
        assert_eq!(std::fs::read(target.join("pipelines/stale.bin")).unwrap(), b"old", "the old Bench cache's files are never deleted");
        assert_eq!(read_stamp(&target).unwrap()["seeded_only"], false, "the cache has content of its own");
        assert!(!target.join("cpu-mirrors").exists() && !target.join("pipelines/host-pipelines.lock").exists());
        assert_eq!(read_stamp(&target).unwrap()["files"], 5);
        assert!(!beside(&target, PLAY_PART).exists() && !beside(&target, PLAY_OLD).exists());
        assert_eq!(tree_state(&src), before, "the play cache is byte for byte, time for time as it was");
        assert_eq!(read_shared(&src.join("pipelines/early-pipelines.txt")).as_deref(), Some("k1\nk2\n"));

        // a cancelled copy leaves the Bench cache as it was and no half copy
        let r = copy_play_seed(&src, &files, &target, &|_| serde_json::json!({}), &mut |_, _| {}, &|| true);
        assert!(r.is_err());
        assert_eq!(read_stamp(&target).unwrap()["files"], 5, "the earlier cache is untouched");
        assert!(!beside(&target, PLAY_PART).exists());
        // a file that cannot be read is left out and named
        let mut gone = files.clone();
        gone.push(("shaders/zz/missing.dxil".into(), 1, 0));
        let r = copy_play_seed(&src, &gone, &root.join("other"), &|_| serde_json::json!({}), &mut |_, _| {}, &|| false).unwrap();
        assert_eq!(r.files, 5);
        assert_eq!(r.skipped.len(), 1);
        assert!(r.skipped[0].1.starts_with("not readable"), "{:?}", r.skipped);
        // a file whose size or time differs from the listing (rewritten meanwhile) is left out
        let mut changed = files.clone();
        changed[1].2 += 7;
        let r = copy_play_seed(&src, &changed, &root.join("third"), &|_| serde_json::json!({}), &mut |_, _| {}, &|| false).unwrap();
        assert_eq!((r.files, r.skipped.len()), (4, 1));
        assert_eq!(r.skipped[0].1, "changed while it was copied");
        assert!(!root.join("third").join(&changed[1].0).exists());
        assert_eq!(tree_state(&src), before);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_seed_never_replaces_a_bench_cache_with_shaders_of_its_own() {
        // 2026-12-04 15:48:57: longroad's Bench cache held the 25,776 shaders a run had translated;
        // the play seed (the pipeline book only) moved it aside and deleted it
        let d = std::env::temp_dir().join(format!("bench-win-playseed-keep-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let (src, target) = (d.join("play"), d.join("bench").join("standard-longroad"));
        std::fs::create_dir_all(src.join("pipelines")).unwrap();
        std::fs::write(src.join("pipelines/known-pipelines.bin"), [1u8; 100]).unwrap();
        std::fs::write(src.join("pipelines/early-pipelines.txt"), "k1\n").unwrap();
        std::fs::create_dir_all(target.join("shaders/ab")).unwrap();
        std::fs::create_dir_all(target.join("pipelines")).unwrap();
        std::fs::write(target.join("shaders/ab/x.dxil"), b"translated by a run").unwrap();
        std::fs::write(target.join("pipelines/known-pipelines.bin"), b"the run's own book").unwrap();
        write_stamp(&target, &serde_json::json!({"schema": "gtavi-bench/cache-stamp/1", "warmup": {"complete": false}})).unwrap();
        let files = play_files(&src, &["pipelines/known-pipelines.bin".to_string(), "pipelines/early-pipelines.txt".to_string()]);
        assert_eq!(files.len(), 2);
        let r = copy_play_seed(&src, &files, &target, &|c| serde_json::json!({"schema": "gtavi-bench/cache-stamp/1", "seeded_only": true, "files": c.files}),
                               &mut |_, _| {}, &|| false).unwrap();
        assert_eq!((r.files, r.kept), (1, 1), "only the missing list was added");
        assert_eq!(std::fs::read(target.join("shaders/ab/x.dxil")).unwrap(), b"translated by a run");
        assert_eq!(std::fs::read(target.join("pipelines/known-pipelines.bin")).unwrap(), b"the run's own book", "never overwritten");
        assert_eq!(std::fs::read_to_string(target.join("pipelines/early-pipelines.txt")).unwrap(), "k1\n");
        let st = read_stamp(&target).unwrap();
        assert_eq!((st["seeded_only"].as_bool(), st["seed_merged"].as_bool()), (Some(false), Some(true)));
        assert!(!beside(&target, PLAY_PART).exists() && !beside(&target, PLAY_OLD).exists());
        // a folder holding only a stamp is replaced by the seed (nothing else was there)
        let empty = d.join("bench").join("standard-other");
        std::fs::create_dir_all(&empty).unwrap();
        write_stamp(&empty, &serde_json::json!({"old": true})).unwrap();
        let r = copy_play_seed(&src, &files, &empty, &|c| serde_json::json!({"seeded_only": true, "files": c.files}), &mut |_, _| {}, &|| false).unwrap();
        assert_eq!((r.files, r.kept), (2, 0));
        assert_eq!(read_stamp(&empty).unwrap()["seeded_only"], true);
        let _ = std::fs::remove_dir_all(&d);
    }
}

// SPDX-License-Identifier: GPL-3.0-or-later
//! Read-only facts about a layer's shader/pipeline cache folder, for bench-core's warm/cold/stale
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
                if e.file_name().to_string_lossy().starts_with(compiled_prefix) && e.path().is_file() {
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
/// checks the warm-up mark on every layer or preset change).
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

/// Copies the seed's files (`files`: relative paths) and, with `shaders`, its `shaders/` folder
/// from `from` into `to`, then writes `record` as `SEED_RECORD`. Never deletes anything; a file
/// already in `to` is left as it is.
pub fn copy_seed(from: &Path, to: &Path, files: &[String], shaders: bool, record: &serde_json::Value) -> crate::Result<SeedCopy> {
    let t0 = std::time::Instant::now();
    let mut out = SeedCopy::default();
    std::fs::create_dir_all(to)?;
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
    for rel in &list {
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

#[cfg(test)]
mod tests {
    use super::*;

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
}

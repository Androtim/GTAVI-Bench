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
    let Ok(data) = std::fs::read(layer_exe) else { return "unknown" };
    let digest = blake3::hash(&data).to_hex();
    if marks_dir.join(&digest.as_str()[..16]).is_file() {
        "match"
    } else {
        "mismatch"
    }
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
}

// SPDX-License-Identifier: GPL-3.0-or-later
//! Static clues about a compatibility-layer executable or folder, for bench-core's detection
//! scoring. Nothing here runs the file: the executable's bytes are read (strings in ASCII and
//! UTF-16LE, the debug directory's PDB name), its version resource is read through the Windows
//! version API (a resource read), and the folder's files and `.git` metadata are listed.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use regex::bytes::Regex;
use serde::{Deserialize, Serialize};

/// Larger executables are not scanned (same limit as the Python tool).
pub const MAX_SCAN_BYTES: u64 = 512 << 20;
/// Folder entries that mark a source tree.
pub const SOURCE_MARKERS: &[&str] = &["Cargo.toml", "Cargo.lock", "CMakeLists.txt", "crates", ".git"];

/// What to look for (from the adapter profiles; the integrator fills it from bench-core).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ClueRequest {
    /// Exact strings; each is searched as ASCII/UTF-8 and as UTF-16LE.
    pub needles: Vec<String>,
    /// Byte regexes (for example a profile's `build_stamp_regex`); the first match of each is returned.
    pub regexes: Vec<String>,
    /// Paths relative to the folder (or its source tree) whose existence is reported.
    pub files: Vec<String>,
    /// (relative file, marker) pairs: does that small text file mention the marker.
    pub text_markers: Vec<(String, String)>,
}

/// The default marker patterns every scan reports (env-var families and the unified-memory check).
pub const DEFAULT_PATTERNS: &[&str] = &[
    r"[A-Z][A-Z0-9_]{1,40}_KEYS_FILE",
    r"[A-Z][A-Z0-9_]{1,40}_PRESENT_TRACE",
    r"[A-Z][A-Z0-9_]{1,40}_BENCH_CSV",
    r"[A-Z][A-Z0-9_]{1,40}_DATA_DIR",
    r"LEONIDA_[A-Z0-9_]{2,40}",
    r"unified memory is not there",
];

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ExeClues {
    /// File name only (never the full path: it may hold a user name).
    pub name: String,
    pub bytes: u64,
    /// False when the file was empty, unreadable or larger than [`MAX_SCAN_BYTES`].
    pub scanned: bool,
    pub sha256: Option<String>,
    pub modified_s: Option<f64>,
    /// ProductName, CompanyName, FileVersion, ProductVersion, OriginalFilename, FileDescription.
    pub version_resource: BTreeMap<String, String>,
    /// File name of the debug database recorded in the executable's own debug directory.
    pub pdb_name: Option<String>,
    /// Requested needles found (ASCII or UTF-16LE).
    pub needles_found: Vec<String>,
    /// Distinct matches of [`DEFAULT_PATTERNS`] (sorted, at most 200).
    pub marker_strings: Vec<String>,
    /// Upper-case prefixes P with both `P_KEYS_FILE` and `P_DATA_DIR` (an unknown fork's switch prefix).
    pub env_prefixes: Vec<String>,
    /// Requested regex -> first match (ASCII, lossy).
    pub regex_matches: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct GitClues {
    pub commit: Option<String>,
    /// Branch name (last path component of the ref), None when detached.
    pub branch: Option<String>,
    /// Epoch seconds of HEAD's last move (reflog).
    pub head_moved_s: Option<i64>,
    /// `origin` URL from the config, with any user-info (`user@`, tokens) removed.
    pub remote_origin: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Clues {
    /// "file" or "folder" or "missing".
    pub input_kind: String,
    /// The executable that was read (the input file, or for a folder the first `.exe` named by the
    /// caller's preferred names, else the first `.exe`).
    pub exe: Option<ExeClues>,
    /// File names directly in the folder (sorted, at most 500).
    pub sibling_files: Vec<String>,
    /// Folder names directly in the folder.
    pub sibling_dirs: Vec<String>,
    /// The folder itself is a source tree (has one of [`SOURCE_MARKERS`]).
    pub folder_is_source_tree: bool,
    /// The nearest source-tree root at or up to 3 levels above the folder, as a relative hop count.
    pub source_tree_levels_up: Option<u32>,
    /// `crates/<name>` directories of that source tree that hold a Cargo.toml.
    pub cargo_crates: Vec<String>,
    /// `[package] version` (or `[workspace.package] version`) of the source tree's Cargo.toml.
    pub package_version: Option<String>,
    /// Requested relative files that exist (checked in the folder and in the source tree).
    pub files_present: Vec<String>,
    /// Requested text markers that were found, as "file: marker".
    pub text_markers_found: Vec<String>,
    pub git: Option<GitClues>,
    /// Built layer executables under the source tree (target/*/, target/*/*/, build/), names relative to it.
    pub built_candidates: Vec<String>,
}

/// Collect the clues for an executable or a folder. `exe_names`: names (lower-case compare) that
/// identify a layer executable when the input is a folder.
pub fn extract(path: &Path, req: &ClueRequest, exe_names: &[String]) -> Clues {
    let mut c = Clues::default();
    if !path.exists() {
        c.input_kind = "missing".into();
        return c;
    }
    let folder: PathBuf = if path.is_file() { path.parent().unwrap_or(Path::new(".")).to_path_buf() } else { path.to_path_buf() };
    c.input_kind = if path.is_file() { "file" } else { "folder" }.into();
    if let Ok(rd) = std::fs::read_dir(&folder) {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            match e.file_type() {
                Ok(t) if t.is_dir() => c.sibling_dirs.push(name),
                Ok(_) => c.sibling_files.push(name),
                Err(_) => {}
            }
        }
    }
    c.sibling_files.sort();
    c.sibling_files.truncate(500);
    c.sibling_dirs.sort();
    c.folder_is_source_tree = SOURCE_MARKERS.iter().any(|m| folder.join(m).exists());

    let lower: Vec<String> = exe_names.iter().map(|s| s.to_lowercase()).collect();
    let exe_path: Option<PathBuf> = if path.is_file() {
        Some(path.to_path_buf())
    } else {
        let exes: Vec<&String> = c.sibling_files.iter().filter(|f| f.to_lowercase().ends_with(".exe")).collect();
        exes.iter()
            .find(|f| lower.contains(&f.to_lowercase()))
            .or_else(|| if lower.is_empty() { exes.first() } else { None })
            .map(|f| folder.join(f))
    };

    // source tree: the folder or up to three parents
    let mut tree: Option<PathBuf> = None;
    for (i, up) in folder.ancestors().take(4).enumerate() {
        if up.join("Cargo.toml").is_file() || up.join("crates").is_dir() {
            tree = Some(up.to_path_buf());
            c.source_tree_levels_up = Some(i as u32);
            break;
        }
    }
    if let Some(t) = &tree {
        if let Ok(rd) = std::fs::read_dir(t.join("crates")) {
            for e in rd.flatten() {
                if e.path().join("Cargo.toml").is_file() {
                    c.cargo_crates.push(e.file_name().to_string_lossy().into_owned());
                }
            }
            c.cargo_crates.sort();
        }
        c.package_version = cargo_version(t);
        if !lower.is_empty() {
            c.built_candidates = built_candidates(t, &lower);
        }
    }
    for rel in &req.files {
        if folder.join(rel).exists() || tree.as_ref().map(|t| t.join(rel).exists()).unwrap_or(false) {
            c.files_present.push(rel.clone());
        }
    }
    for (rel, marker) in &req.text_markers {
        for base in std::iter::once(&folder).chain(tree.iter()) {
            let f = base.join(rel);
            let small = f.metadata().map(|m| m.is_file() && m.len() < (4 << 20)).unwrap_or(false);
            if small {
                if let Ok(t) = std::fs::read(&f) {
                    if String::from_utf8_lossy(&t).contains(marker.as_str()) {
                        c.text_markers_found.push(format!("{rel}: {marker}"));
                        break;
                    }
                }
            }
        }
    }
    for up in folder.ancestors().take(4) {
        if let Some(g) = git_info(up) {
            c.git = Some(g);
            break;
        }
    }
    c.exe = exe_path.map(|p| exe_clues(&p, req));
    c
}

/// Clues from one executable file.
pub fn exe_clues(path: &Path, req: &ClueRequest) -> ExeClues {
    let mut e = ExeClues { name: path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(), ..Default::default() };
    let meta = match std::fs::metadata(path) {
        Ok(m) => m,
        Err(_) => return e,
    };
    e.bytes = meta.len();
    e.modified_s = meta.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs_f64());
    e.version_resource = version_info(path);
    if meta.len() == 0 || meta.len() > MAX_SCAN_BYTES {
        return e;
    }
    let data = match std::fs::read(path) {
        Ok(d) => d,
        Err(_) => return e,
    };
    e.scanned = true;
    e.sha256 = Some(sha256_hex(&data));
    e.pdb_name = pdb_name(&data);
    e.needles_found = scan_needles(&data, &req.needles);
    e.marker_strings = marker_strings(&data);
    e.env_prefixes = env_prefixes(&data, "_KEYS_FILE", "_DATA_DIR");
    for rx in &req.regexes {
        if let Ok(r) = Regex::new(rx) {
            if let Some(m) = r.find(&data) {
                e.regex_matches.insert(rx.clone(), String::from_utf8_lossy(m.as_bytes()).into_owned());
            }
        }
    }
    e
}

pub fn sha256_hex(data: &[u8]) -> String {
    use sha2::Digest;
    hex::encode(sha2::Sha256::digest(data))
}

/// SHA-256 of a file, streamed.
pub fn sha256_file(path: &Path) -> Option<String> {
    use sha2::Digest;
    use std::io::Read;
    let mut f = std::fs::File::open(path).ok()?;
    let mut h = sha2::Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = f.read(&mut buf).ok()?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Some(hex::encode(h.finalize()))
}

/// [`sha256_file`], remembered by path, size and modification time: the launcher hashes the layer
/// exe on every layer or preset change (a rebuild changes the size or the time).
pub fn sha256_file_cached(path: &Path) -> Option<String> {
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
    let h = sha256_file(path)?;
    if let Ok(mut m) = cache.lock() {
        m.insert(key, h.clone());
    }
    Some(h)
}

fn utf16le(s: &str) -> Vec<u8> {
    s.encode_utf16().flat_map(|u| u.to_le_bytes()).collect()
}

fn contains(hay: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty() && memfind(hay, needle).is_some()
}

/// First offset of `needle` in `hay`.
pub fn memfind(hay: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || needle.len() > hay.len() {
        return None;
    }
    let first = needle[0];
    let last = hay.len() - needle.len();
    let mut i = 0;
    while i <= last {
        match hay[i..=last].iter().position(|&b| b == first) {
            None => return None,
            Some(p) => {
                i += p;
                if &hay[i..i + needle.len()] == needle {
                    return Some(i);
                }
                i += 1;
            }
        }
    }
    None
}

/// The needles that occur in `data` as UTF-8 or UTF-16LE (sorted, deduplicated).
pub fn scan_needles(data: &[u8], needles: &[String]) -> Vec<String> {
    let mut out: Vec<String> = needles
        .iter()
        .filter(|n| contains(data, n.as_bytes()) || contains(data, &utf16le(n)))
        .cloned()
        .collect();
    out.sort();
    out.dedup();
    out
}

/// Distinct matches of [`DEFAULT_PATTERNS`] in ASCII and in UTF-16LE text.
pub fn marker_strings(data: &[u8]) -> Vec<String> {
    let mut set = std::collections::BTreeSet::new();
    let ascii = Regex::new(&DEFAULT_PATTERNS.join("|")).expect("patterns");
    for m in ascii.find_iter(data) {
        set.insert(String::from_utf8_lossy(m.as_bytes()).into_owned());
        if set.len() >= 200 {
            break;
        }
    }
    // UTF-16LE: the same patterns with a NUL after each ASCII byte
    let wide_text = utf16_ascii_runs(data, 8);
    for run in wide_text {
        for m in ascii.find_iter(run.as_bytes()) {
            set.insert(String::from_utf8_lossy(m.as_bytes()).into_owned());
        }
        if set.len() >= 200 {
            break;
        }
    }
    set.into_iter().take(200).collect()
}

/// Printable-ASCII runs stored as UTF-16LE (at least `min` characters).
pub fn utf16_ascii_runs(data: &[u8], min: usize) -> Vec<String> {
    let mut out = Vec::new();
    for parity in 0..2 {
        let mut cur = String::new();
        let mut i = parity;
        while i + 1 < data.len() {
            let (lo, hi) = (data[i], data[i + 1]);
            if hi == 0 && (0x20..0x7f).contains(&lo) {
                cur.push(lo as char);
            } else {
                if cur.len() >= min {
                    out.push(std::mem::take(&mut cur));
                }
                cur.clear();
            }
            i += 2;
        }
        if cur.len() >= min {
            out.push(cur);
        }
    }
    out
}

/// Upper-case prefixes P for which both `P<suffix>` and `P<confirm>` occur. Compiled strings are
/// often stored back to back without a separator, so every tail of the upper-case run before the
/// suffix is tried and the longest confirmed one kept (port of `exeinfo.env_prefixes`).
pub fn env_prefixes(data: &[u8], suffix: &str, confirm: &str) -> Vec<String> {
    let rx = Regex::new(&format!(r"([A-Z0-9]{{3,24}}){}", regex::escape(suffix))).expect("regex");
    let mut out = std::collections::BTreeSet::new();
    for caps in rx.captures_iter(data) {
        let run = caps.get(1).unwrap().as_bytes();
        for i in 0..run.len().saturating_sub(2) {
            let cand = &run[i..];
            if cand.len() > 12 || !cand[0].is_ascii_alphabetic() {
                continue;
            }
            let mut probe = cand.to_vec();
            probe.extend_from_slice(confirm.as_bytes());
            if contains(data, &probe) {
                out.insert(String::from_utf8_lossy(cand).into_owned());
                break;
            }
        }
    }
    out.into_iter().collect()
}

fn rsds_name(blob: &[u8]) -> Option<String> {
    if blob.len() < 25 || &blob[..4] != b"RSDS" {
        return None;
    }
    let tail = &blob[24..];
    let end = tail.iter().take(261).position(|&b| b == 0)?;
    if end == 0 || !tail[..end].iter().all(|b| (0x20..0x7f).contains(b)) {
        return None;
    }
    let s = String::from_utf8_lossy(&tail[..end]).into_owned();
    s.rsplit(['\\', '/']).next().map(|x| x.to_string())
}

fn u16_at(d: &[u8], o: usize) -> Option<u16> {
    d.get(o..o + 2).map(|b| u16::from_le_bytes([b[0], b[1]]))
}
fn u32_at(d: &[u8], o: usize) -> Option<u32> {
    d.get(o..o + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

/// The debug database's file name (not its path) from the executable's own debug directory; falls
/// back to the first `RSDS…​.pdb` record in the file when the headers cannot be walked.
pub fn pdb_name(data: &[u8]) -> Option<String> {
    let walk = || -> Option<Option<String>> {
        let pe = u32_at(data, 0x3c)? as usize;
        if data.get(pe..pe + 4)? != b"PE\0\0" {
            return None;
        }
        let nsec = u16_at(data, pe + 6)? as usize;
        let opt_size = u16_at(data, pe + 20)? as usize;
        let opt = pe + 24;
        let magic = u16_at(data, opt)?;
        let dirs = opt + if magic == 0x20b { 112 } else { 96 };
        let rva = u32_at(data, dirs + 6 * 8)? as usize;
        let size = u32_at(data, dirs + 6 * 8 + 4)? as usize;
        let mut sections = Vec::new();
        for i in 0..nsec {
            let s = opt + opt_size + i * 40 + 8;
            sections.push((u32_at(data, s)? as usize, u32_at(data, s + 4)? as usize, u32_at(data, s + 8)? as usize, u32_at(data, s + 12)? as usize));
        }
        let off = |r: usize| sections.iter().find(|(vs, va, rs, _)| *va <= r && r < va + (*vs).max(*rs)).map(|(_, va, _, raw)| raw + r - va);
        if rva == 0 {
            return Some(None);
        }
        let start = off(rva)?;
        for i in 0..size / 28 {
            let e = start + i * 28;
            let typ = u32_at(data, e + 12)?;
            let raw = u32_at(data, e + 24)? as usize;
            if typ == 2 {
                if let Some(n) = data.get(raw..(raw + 300).min(data.len())).and_then(rsds_name) {
                    return Some(Some(n));
                }
            }
        }
        Some(None)
    };
    match walk() {
        Some(r) => r,
        None => {
            let mut at = 0;
            while let Some(p) = memfind(&data[at..], b"RSDS") {
                let s = at + p;
                if let Some(n) = rsds_name(&data[s..(s + 300).min(data.len())]) {
                    if n.to_lowercase().ends_with(".pdb") {
                        return Some(n);
                    }
                }
                at = s + 4;
            }
            None
        }
    }
}

/// PE version resource strings (read with the Windows version API; the file is not executed).
pub fn version_info(path: &Path) -> BTreeMap<String, String> {
    use windows::Win32::Storage::FileSystem::{GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW};
    let mut out = BTreeMap::new();
    let wpath = crate::util::wide_os(path.as_os_str());
    unsafe {
        let size = GetFileVersionInfoSizeW(crate::util::pcwstr(&wpath), None);
        if size == 0 {
            return out;
        }
        let mut buf = vec![0u8; size as usize];
        if GetFileVersionInfoW(crate::util::pcwstr(&wpath), None, size, buf.as_mut_ptr() as *mut _).is_err() {
            return out;
        }
        let mut ptr: *mut core::ffi::c_void = std::ptr::null_mut();
        let mut n: u32 = 0;
        let tq = crate::util::wide("\\VarFileInfo\\Translation");
        let mut pairs = vec!["040904b0".to_string(), "040904e4".to_string()];
        if VerQueryValueW(buf.as_ptr() as *const _, crate::util::pcwstr(&tq), &mut ptr, &mut n).as_bool() && n >= 4 {
            let p = ptr as *const u16;
            pairs.insert(0, format!("{:04x}{:04x}", *p, *p.add(1)));
        }
        for name in ["ProductName", "CompanyName", "FileVersion", "ProductVersion", "OriginalFilename", "FileDescription"] {
            for pair in &pairs {
                let q = crate::util::wide(&format!("\\StringFileInfo\\{pair}\\{name}"));
                let mut p: *mut core::ffi::c_void = std::ptr::null_mut();
                let mut len: u32 = 0;
                if VerQueryValueW(buf.as_ptr() as *const _, crate::util::pcwstr(&q), &mut p, &mut len).as_bool() && len > 0 {
                    let s = std::slice::from_raw_parts(p as *const u16, len as usize);
                    let v = crate::util::from_wide(s);
                    if !v.is_empty() {
                        out.insert(name.to_string(), v);
                    }
                    break;
                }
            }
        }
    }
    out
}

/// `[package] version` or `[workspace.package] version` (a small line-based reader; no TOML crate).
pub fn cargo_version(tree: &Path) -> Option<String> {
    let text = std::fs::read_to_string(tree.join("Cargo.toml")).ok()?;
    let mut section = String::new();
    for line in text.lines() {
        let l = line.trim();
        if l.starts_with('[') {
            section = l.trim_matches(|c| c == '[' || c == ']').trim().to_string();
            continue;
        }
        if section == "package" || section == "workspace.package" {
            if let Some(rest) = l.strip_prefix("version") {
                let rest = rest.trim_start();
                if let Some(v) = rest.strip_prefix('=') {
                    let v = v.trim().trim_matches('"');
                    if !v.is_empty() && !v.contains('{') {
                        return Some(v.to_string());
                    }
                }
            }
        }
    }
    None
}

const HELPER_DIRS: &[&str] = &["deps", "build", "examples", "incremental", ".fingerprint"];

fn built_candidates(tree: &Path, lower_names: &[String]) -> Vec<String> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    let sub = |p: &Path| -> Vec<PathBuf> {
        std::fs::read_dir(p).map(|rd| rd.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect()).unwrap_or_default()
    };
    for d in sub(&tree.join("target")) {
        if HELPER_DIRS.contains(&d.file_name().unwrap_or_default().to_string_lossy().to_lowercase().as_str()) {
            continue;
        }
        for d2 in sub(&d) {
            if !HELPER_DIRS.contains(&d2.file_name().unwrap_or_default().to_string_lossy().to_lowercase().as_str()) {
                dirs.push(d2);
            }
        }
        dirs.push(d);
    }
    dirs.push(tree.join("build"));
    let mut found: Vec<(bool, f64, String)> = Vec::new();
    for d in dirs {
        if let Ok(rd) = std::fs::read_dir(&d) {
            for e in rd.flatten() {
                let n = e.file_name().to_string_lossy().to_lowercase();
                if lower_names.contains(&n) && e.path().is_file() {
                    let rel = e.path().strip_prefix(tree).map(|p| p.to_string_lossy().replace('\\', "/")).unwrap_or_default();
                    let mt = e.metadata().ok().and_then(|m| m.modified().ok()).and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs_f64()).unwrap_or(0.0);
                    let ordinary = rel.to_lowercase().starts_with("target/release/");
                    found.push((ordinary, mt, rel));
                }
            }
        }
    }
    found.sort_by(|a, b| (b.0, b.1).partial_cmp(&(a.0, a.1)).unwrap_or(std::cmp::Ordering::Equal));
    found.into_iter().map(|f| f.2).collect()
}

/// Strip user-info from a URL ("https://user:tok@host/x" -> "https://host/x", "git@host:x" kept as host:x).
pub fn scrub_url(url: &str) -> String {
    if let Some((scheme, rest)) = url.split_once("://") {
        let rest = match rest.split_once('/') {
            Some((auth, path)) => format!("{}/{}", auth.rsplit('@').next().unwrap_or(auth), path),
            None => rest.rsplit('@').next().unwrap_or(rest).to_string(),
        };
        format!("{scheme}://{rest}")
    } else if let Some((_, host)) = url.split_once('@') {
        host.to_string()
    } else {
        url.to_string()
    }
}

/// Commit and branch from `.git` files (HEAD -> loose ref or packed-refs; worktree `gitdir:`
/// files followed); no git process is started.
pub fn git_info(folder: &Path) -> Option<GitClues> {
    let mut git = folder.join(".git");
    if git.is_file() {
        let t = std::fs::read_to_string(&git).ok()?;
        let p = t.trim().strip_prefix("gitdir:")?.trim().to_string();
        let pb = PathBuf::from(&p);
        git = if pb.is_absolute() { pb } else { folder.join(pb) };
    }
    let head = std::fs::read_to_string(git.join("HEAD")).ok()?;
    let head = head.trim();
    let mut g = GitClues::default();
    if let Ok(log) = std::fs::read_to_string(git.join("logs").join("HEAD")) {
        if let Some(last) = log.trim().lines().last() {
            let rx = regex::Regex::new(r"> (\d{9,11}) [+-]\d{4}\t").unwrap();
            g.head_moved_s = rx.captures(last).and_then(|c| c[1].parse().ok());
        }
    }
    let common = std::fs::read_to_string(git.join("commondir"))
        .ok()
        .map(|c| {
            let p = PathBuf::from(c.trim());
            if p.is_absolute() { p } else { git.join(p) }
        })
        .unwrap_or_else(|| git.clone());
    if let Ok(cfg) = std::fs::read_to_string(common.join("config")) {
        let mut in_origin = false;
        for line in cfg.lines() {
            let l = line.trim();
            if l.starts_with('[') {
                in_origin = l == "[remote \"origin\"]";
            } else if in_origin {
                if let Some(v) = l.strip_prefix("url").map(|r| r.trim_start()).and_then(|r| r.strip_prefix('=')) {
                    g.remote_origin = Some(scrub_url(v.trim()));
                }
            }
        }
    }
    let is_hex40 = |s: &str| s.len() == 40 && s.chars().all(|c| c.is_ascii_hexdigit());
    if is_hex40(head) {
        g.commit = Some(head.to_string());
        return Some(g);
    }
    let r = head.strip_prefix("ref:")?.trim().to_string();
    g.branch = r.rsplit('/').next().map(|s| s.to_string());
    for base in [&git, &common] {
        if let Ok(c) = std::fs::read_to_string(base.join(&r)) {
            g.commit = Some(c.trim().to_string());
            return Some(g);
        }
    }
    if let Ok(p) = std::fs::read_to_string(common.join("packed-refs")) {
        for line in p.lines() {
            if line.ends_with(&format!(" {r}")) {
                g.commit = line.split_whitespace().next().map(|s| s.to_string());
                break;
            }
        }
    }
    Some(g)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn needles_ascii_and_utf16() {
        let mut d = b"xxVICTORY_KEYS_FILE\0".to_vec();
        d.extend(utf16le("LEONIDA_FRAME_TIMES"));
        let f = scan_needles(&d, &["VICTORY_KEYS_FILE".into(), "LEONIDA_FRAME_TIMES".into(), "absent".into()]);
        assert_eq!(f, vec!["LEONIDA_FRAME_TIMES".to_string(), "VICTORY_KEYS_FILE".to_string()]);
        let m = marker_strings(&d);
        assert!(m.contains(&"VICTORY_KEYS_FILE".to_string()));
        assert!(m.contains(&"LEONIDA_FRAME_TIMES".to_string()));
    }

    #[test]
    fn env_prefix_back_to_back() {
        let d = b"..._LOGDARNER_KEYS_FILE\0DARNER_DATA_DIR\0";
        assert_eq!(env_prefixes(d, "_KEYS_FILE", "_DATA_DIR"), vec!["DARNER".to_string()]);
    }

    #[test]
    fn pdb_fallback_and_header() {
        let mut d = vec![0u8; 64];
        d.extend_from_slice(b"RSDS");
        d.extend_from_slice(&[1u8; 20]);
        d.extend_from_slice(b"C:\\build\\x\\victory.pdb\0");
        assert_eq!(pdb_name(&d), Some("victory.pdb".into()));
        // our own test binary is a real PE with a debug directory
        let me = std::fs::read(std::env::current_exe().unwrap()).unwrap();
        let n = pdb_name(&me);
        assert!(n.map(|n| n.ends_with(".pdb")).unwrap_or(true));
    }

    #[test]
    fn url_scrub() {
        assert_eq!(scrub_url("https://user:tok@github.com/a/b"), "https://github.com/a/b");
        assert_eq!(scrub_url("git@github.com:a/b.git"), "github.com:a/b.git");
    }

    #[test]
    fn folder_clues_with_git_and_cargo() {
        let dir = std::env::temp_dir().join(format!("bench-win-clues-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("crates/victory-gpu")).unwrap();
        std::fs::create_dir_all(dir.join("target/release")).unwrap();
        std::fs::create_dir_all(dir.join(".git/refs/heads")).unwrap();
        std::fs::write(dir.join("Cargo.toml"), "[workspace.package]\nversion = \"0.4.2\"\n").unwrap();
        std::fs::write(dir.join("crates/victory-gpu/Cargo.toml"), "").unwrap();
        std::fs::write(dir.join("README.md"), "set VICTORY_HOME").unwrap();
        std::fs::write(dir.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        std::fs::write(dir.join(".git/refs/heads/main"), format!("{}\n", "a".repeat(40))).unwrap();
        std::fs::write(dir.join(".git/config"), "[remote \"origin\"]\n\turl = https://me:x@example.org/r.git\n").unwrap();
        std::fs::write(dir.join("target/release/victory.exe"), b"MZ..VICTORY_KEYS_FILE..VICTORY_DATA_DIR").unwrap();
        let req = ClueRequest {
            needles: vec!["VICTORY_KEYS_FILE".into()],
            files: vec!["crates".into(), "apps/victory/src/play.rs".into()],
            text_markers: vec![("README.md".into(), "VICTORY_".into())],
            ..Default::default()
        };
        let c = extract(&dir.join("target/release/victory.exe"), &req, &["victory.exe".into()]);
        assert_eq!(c.input_kind, "file");
        assert_eq!(c.source_tree_levels_up, Some(2));
        assert_eq!(c.cargo_crates, vec!["victory-gpu".to_string()]);
        assert_eq!(c.package_version.as_deref(), Some("0.4.2"));
        assert_eq!(c.files_present, vec!["crates".to_string()]);
        assert_eq!(c.text_markers_found.len(), 1);
        let g = c.git.clone().unwrap();
        assert_eq!(g.branch.as_deref(), Some("main"));
        assert_eq!(g.remote_origin.as_deref(), Some("https://example.org/r.git"));
        let e = c.exe.unwrap();
        assert!(e.scanned);
        assert_eq!(e.needles_found, vec!["VICTORY_KEYS_FILE".to_string()]);
        assert_eq!(e.env_prefixes, vec!["VICTORY".to_string()]);
        let f = extract(&dir, &req, &["victory.exe".into()]);
        assert_eq!(f.built_candidates, vec!["target/release/victory.exe".to_string()]);
        assert!(f.folder_is_source_tree);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

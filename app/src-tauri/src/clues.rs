// SPDX-License-Identifier: GPL-3.0-or-later
//! Detection clues for bench-core's scoring, gathered with bench-win's file readers. Follows
//! `clues_for` in `crates/bench-core/tests/golden/gen_golden.py` (the reference): read-only file
//! checks, executables are read and never run.

use bench_core::defs::Source;
use bench_core::detect::{self, Clues, Entry, ExeClues, GitClues};
use std::path::{Path, PathBuf};

const DEPTH: usize = 4;

fn mtime(p: &Path) -> f64 {
    std::fs::metadata(p).and_then(|m| m.modified()).ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

/// Every path under `root` to depth 4, sorted, '/' separators (the contents of `.git` are skipped).
pub fn walk(root: &Path) -> Vec<Entry> {
    fn go(root: &Path, dir: &Path, depth: usize, out: &mut Vec<Entry>) {
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        for e in rd.filter_map(|e| e.ok()) {
            let p = e.path();
            let rel = p.strip_prefix(root).map(|r| r.to_string_lossy().replace('\\', "/")).unwrap_or_default();
            let is_dir = e.file_type().map(|t| t.is_dir()).unwrap_or(false);
            out.push(Entry { rel, dir: is_dir, mtime: mtime(&p) });
            if is_dir && depth < DEPTH && e.file_name() != ".git" {
                go(root, &p, depth + 1, out);
            }
        }
    }
    let mut out = vec![];
    if root.is_dir() {
        go(root, root, 1, &mut out);
    }
    out.sort_by(|a, b| a.rel.cmp(&b.rel));
    out
}

fn git(folder: &Path) -> Option<GitClues> {
    let g = bench_win::clues::git_info(folder)?;
    Some(GitClues {
        commit: g.commit,
        ref_: g.branch.map(|b| format!("refs/heads/{b}")),
        moved_s: g.head_moved_s.map(|s| s as f64),
    })
}

pub fn extract(path: &Path, src: &Source) -> Clues {
    let mut c = Clues {
        exists: path.exists(),
        is_file: path.is_file(),
        name: path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
        ..Default::default()
    };
    if !c.exists {
        return c;
    }
    let folder: PathBuf = if c.is_file { path.parent().map(Path::to_path_buf).unwrap_or_default() } else { path.to_path_buf() };
    c.folder = folder.to_string_lossy().replace('\\', "/");
    c.entries = walk(&folder);
    let parents: Vec<&Path> = folder.ancestors().skip(1).take(3).collect();
    for (i, up) in parents.iter().enumerate() {
        if up.join("Cargo.toml").is_file() || up.join("crates").is_dir() {
            c.source_up = Some(i + 1);
            c.source_entries = walk(up);
            break;
        }
    }
    let src_tree: PathBuf = match c.source_up {
        None => folder.clone(),
        Some(n) => parents[n - 1].to_path_buf(),
    };
    for name in ["README.md"] {
        for base in [&src_tree, &folder] {
            if !c.texts.contains_key(name) {
                if let Ok(b) = std::fs::read(base.join(name)) {
                    c.texts.insert(name.to_string(), String::from_utf8_lossy(&b).into_owned());
                }
            }
        }
    }
    let base_needles = detect::needles(&[], src).unwrap_or_default();
    let exes: Vec<String> = c.entries.iter().filter(|e| !e.dir && e.rel.to_lowercase().ends_with(".exe")).map(|e| e.rel.clone()).collect();
    for rel in exes {
        let f = folder.join(&rel);
        let size = std::fs::metadata(&f).map(|m| m.len()).unwrap_or(0);
        let data = if size == 0 || size > bench_win::clues::MAX_SCAN_BYTES { None } else { std::fs::read(&f).ok() };
        let Some(data) = data else {
            c.exes.insert(rel, ExeClues { found: None, ..Default::default() });
            continue;
        };
        let prefixes = detect::env_prefixes(&data);
        let needles = if prefixes.is_empty() { base_needles.clone() } else { detect::needles(&prefixes, src).unwrap_or_else(|_| base_needles.clone()) };
        let mut found: Vec<String> = needles.into_iter().filter(|n| !n.is_empty() && bench_win::clues::memfind(&data, n.as_bytes()).is_some()).collect();
        found.sort();
        let vi = bench_win::clues::version_info(&f);
        c.exes.insert(rel, ExeClues {
            found: Some(found),
            env_prefixes: prefixes,
            bytes: data.len() as u64,
            pdb: bench_win::clues::pdb_name(&data),
            version_resource: (!vi.is_empty()).then(|| serde_json::to_value(vi).unwrap_or_default()),
        });
    }
    for up in std::iter::once(folder.as_path()).chain(parents.iter().copied()) {
        if let Some(g) = git(up) {
            if g.commit.is_some() {
                c.git = Some(g);
                break;
            }
        }
    }
    c.package_version = bench_win::clues::cargo_version(&src_tree).or_else(|| parents.iter().find_map(|p| bench_win::clues::cargo_version(p)));
    c
}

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

/// A source tree's paths for the source clues: as [`walk`], but build output, Git and package
/// folders are never entered (`target`, `.git`, `node_modules`): the clues name source files only.
pub fn walk_src(root: &Path) -> Vec<Entry> {
    fn go(root: &Path, dir: &Path, depth: usize, out: &mut Vec<Entry>) {
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        for e in rd.filter_map(|e| e.ok()) {
            let p = e.path();
            let rel = p.strip_prefix(root).map(|r| r.to_string_lossy().replace('\\', "/")).unwrap_or_default();
            let is_dir = e.file_type().map(|t| t.is_dir()).unwrap_or(false);
            out.push(Entry { rel, dir: is_dir, mtime: 0.0 });
            let skip = matches!(e.file_name().to_string_lossy().to_lowercase().as_str(), "target" | ".git" | "node_modules");
            if is_dir && depth < DEPTH && !skip {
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

fn is_tree(p: &Path) -> bool {
    p.join("Cargo.toml").is_file() || p.join("crates").is_dir()
}

/// `<p>/src` when it is a source tree and `p` is not: the `<layer>/src` + `<layer>/target` layout.
fn src_child(p: &Path) -> Option<PathBuf> {
    let s = p.join("src");
    (!is_tree(p) && s.join("Cargo.toml").is_file() && s.join("crates").is_dir()).then_some(s)
}

/// The program a source tree's build beside it holds: one listing of `<tree>/../target` and one of
/// each of its profile folders (nothing deeper: no deps, build scripts or fingerprints), then the
/// choice of `detect::pick_beside` by name, folder and time; only that one program is read.
/// Rel path from the tree: `../target/<profile>/<name>.exe`.
fn beside_build(tree: &Path, src: &Source) -> Option<(Entry, PathBuf)> {
    let found = beside_listing(tree);
    let names = detect::known_exe_names(src);
    let entries: Vec<Entry> = found.iter().map(|(e, _)| e.clone()).collect();
    let pick = detect::pick_beside(&entries, &names)?;
    found.into_iter().find(|(e, _)| e.rel == pick)
}

fn beside_listing(tree: &Path) -> Vec<(Entry, PathBuf)> {
    let Some(up) = tree.parent() else { return vec![] };
    if is_tree(up) {
        return vec![];
    }
    let target = up.join("target");
    let Ok(rd) = std::fs::read_dir(&target) else { return vec![] };
    let mut out = vec![];
    for prof in rd.filter_map(|e| e.ok()).filter(|e| e.file_type().map(|t| t.is_dir()).unwrap_or(false)) {
        let pname = prof.file_name().to_string_lossy().into_owned();
        let Ok(files) = std::fs::read_dir(prof.path()) else { continue };
        for f in files.filter_map(|e| e.ok()) {
            let name = f.file_name().to_string_lossy().into_owned();
            if f.file_type().map(|t| t.is_file()).unwrap_or(false) && name.to_lowercase().ends_with(".exe") {
                let p = f.path();
                out.push((Entry { rel: format!("../target/{pname}/{name}"), dir: false, mtime: mtime(&p) }, p));
            }
        }
    }
    out.sort_by(|a, b| a.0.rel.cmp(&b.0.rel));
    out
}

fn exe_clues(f: &Path, src: &Source, base_needles: &[String]) -> ExeClues {
    let size = std::fs::metadata(f).map(|m| m.len()).unwrap_or(0);
    let data = if size == 0 || size > bench_win::clues::MAX_SCAN_BYTES { None } else { std::fs::read(f).ok() };
    let Some(data) = data else {
        return ExeClues { found: None, ..Default::default() };
    };
    let prefixes = detect::env_prefixes(&data);
    let needles = if prefixes.is_empty() { base_needles.to_vec() } else { detect::needles(&prefixes, src).unwrap_or_else(|_| base_needles.to_vec()) };
    let mut found: Vec<String> = needles.into_iter().filter(|n| !n.is_empty() && bench_win::clues::memfind(&data, n.as_bytes()).is_some()).collect();
    found.sort();
    let vi = bench_win::clues::version_info(f);
    ExeClues {
        found: Some(found),
        env_prefixes: prefixes,
        bytes: data.len() as u64,
        pdb: bench_win::clues::pdb_name(&data),
        version_resource: (!vi.is_empty()).then(|| serde_json::to_value(vi).unwrap_or_default()),
    }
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
    // the source tree: a parent with Cargo.toml or crates/ (a build folder inside the tree), or the
    // `src/` beside a build (`<layer>/target/release/x.exe` with `<layer>/src`, the owner's layout)
    let mut src_tree: PathBuf = folder.clone();
    let here_src = if c.is_file || !is_tree(&folder) { src_child(&folder) } else { None };
    if let Some(s) = here_src {
        c.source_up = Some(0);
        c.source_entries = walk_src(&s);
        src_tree = s;
    } else if c.is_file || !is_tree(&folder) {
        for (i, up) in parents.iter().enumerate() {
            if is_tree(up) {
                c.source_up = Some(i + 1);
                c.source_entries = walk_src(up);
                src_tree = up.to_path_buf();
                break;
            }
            if let Some(s) = src_child(up) {
                c.source_up = Some(i + 1);
                c.source_entries = walk_src(&s);
                src_tree = s;
                break;
            }
        }
    }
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
        let x = exe_clues(&folder.join(&rel), src, &base_needles);
        c.exes.insert(rel, x);
    }
    // a source tree picked: its build may sit beside it (../target); detection uses it only when
    // nothing is built inside the tree
    let source_folder = detect::SOURCE_MARKERS.iter().any(|m| folder.join(m).exists());
    if !c.is_file && source_folder {
        if let Some((e, f)) = beside_build(&folder, src) {
            let x = exe_clues(&f, src, &base_needles);
            c.exes.insert(e.rel.clone(), x);
            c.beside.push(e);
        }
    }
    let git_dirs: Vec<&Path> = std::iter::once(folder.as_path()).chain(std::iter::once(src_tree.as_path())).chain(parents.iter().copied()).collect();
    for up in git_dirs {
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

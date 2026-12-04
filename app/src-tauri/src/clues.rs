// SPDX-License-Identifier: GPL-3.0-or-later
//! Detection clues for bench-core's scoring, gathered with bench-win's file readers. Follows
//! `clues_for` in `crates/bench-core/tests/golden/gen_golden.py` (the reference): read-only file
//! checks, executables are read and never run.

use bench_core::defs::Source;
use bench_core::detect::{self, Clues, Detection, Entry, ExeClues, GitClues};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

const DEPTH: usize = 4;

/// At most this many paths are listed under one folder: a whole drive or a build folder with
/// hundreds of target directories picked by mistake ends the listing instead of running for minutes.
pub const MAX_ENTRIES: usize = 50_000;

fn mtime(p: &Path) -> f64 {
    secs(std::fs::metadata(p).and_then(|m| m.modified()).ok())
}

fn secs(t: Option<SystemTime>) -> f64 {
    t.and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

/// A build folder's helper directory (`target/**/deps`, `build`, `.fingerprint`, `incremental`,
/// `examples`): listed, never entered. Detection skips everything in them ([`detect::is_helper`]),
/// and one cargo build leaves thousands of files there.
fn helper_dir(root_parts: &[String], rel: &str, name: &str) -> bool {
    let name = name.to_lowercase();
    detect::HELPER_DIRS.contains(&name.as_str())
        && root_parts.iter().map(|p| p.as_str()).chain(rel.split('/')).any(|p| p.eq_ignore_ascii_case("target"))
}

/// Folders never entered (listed only): Git's own, package managers'.
const SKIP_DIRS: [&str; 2] = [".git", "node_modules"];

thread_local! {
    /// Folders [`walk`] has read on this thread (tests check that deep build folders are not).
    static DIRS_READ: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Every path under `root` to depth 4, sorted, '/' separators (the contents of `.git`,
/// `node_modules`, nested repositories and worktrees, and a build folder's helper directories are
/// skipped). At most [`MAX_ENTRIES`] paths. Times come from
/// the folder listing itself: no file is opened (each one used to be: 81 s for kilo-nvidia with
/// the exe reads, on a hard disk). A source tree's `target/<name>/` folders (one per
/// CARGO_TARGET_DIR build, hundreds in kilo-nvidia) are listed but entered only when
/// `target/release` holds no program: detection prefers that build to every other one.
pub fn walk(root: &Path) -> Vec<Entry> {
    fn go(root: &Path, root_parts: &[String], dir: &Path, depth: usize, out: &mut Vec<Entry>) {
        DIRS_READ.with(|n| n.set(n.get() + 1));
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        let mut items: Vec<std::fs::DirEntry> = rd.filter_map(|e| e.ok()).collect();
        // a Git worktree or another repository inside the folder: listed (by its parent), not entered:
        // none of its paths are clues of this layer
        if depth > 1 && items.iter().any(|e| e.file_name() == ".git") {
            return;
        }
        let in_target = depth == 2 && dir.file_name().map(|n| n.eq_ignore_ascii_case("target")).unwrap_or(false);
        if in_target {
            // release first: whether it holds a program decides whether the others are entered
            items.sort_by_key(|e| !e.file_name().eq_ignore_ascii_case("release"));
        }
        let mut release_built = false;
        for e in items {
            if out.len() >= MAX_ENTRIES {
                return;
            }
            let p = e.path();
            let rel = p.strip_prefix(root).map(|r| r.to_string_lossy().replace('\\', "/")).unwrap_or_default();
            let is_dir = e.file_type().map(|t| t.is_dir()).unwrap_or(false);
            let md = e.metadata().ok();
            out.push(Entry { rel: rel.clone(), dir: is_dir, mtime: secs(md.and_then(|m| m.modified().ok())) });
            let name = e.file_name().to_string_lossy().into_owned();
            let enter = is_dir && depth < DEPTH && !SKIP_DIRS.contains(&name.to_lowercase().as_str())
                && !helper_dir(root_parts, &rel, &name)
                && !(in_target && release_built && !name.eq_ignore_ascii_case("debug"));
            if enter {
                let before = out.len();
                go(root, root_parts, &p, depth + 1, out);
                if in_target && name.eq_ignore_ascii_case("release") {
                    release_built = out[before..].iter().any(|x| !x.dir && x.rel.to_lowercase().ends_with(".exe") && x.rel.split('/').count() == 3);
                }
            }
        }
    }
    let root_parts: Vec<String> = root.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
    let mut out = vec![];
    if root.is_dir() {
        go(root, &root_parts, root, 1, &mut out);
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

/// Read up front: only a picked executable. Every other exe is listed, and [`detect_with`] reads
/// the one detection chooses (a source folder's `target/<name>/release/*.exe`, hundreds of 20 MB
/// builds in kilo-nvidia, and test binaries were all read and searched, three times per layer pick
/// and twice per preset change; owner, 2026-12-04: "godly slow at checking the compat layer and
/// never completes the preset thing").
fn scanned_up_front(c: &Clues, rel: &str) -> bool {
    c.is_file && rel == c.name
}

/// The exes a release folder could hold its layer in (`wrapper/bin/x.exe` at most), never build
/// helpers: what detection reads the strings of when its first answer is not a known layer build.
fn release_candidates(c: &Clues) -> Vec<String> {
    let folder_parts: Vec<String> = c.folder.split(['/', '\\']).filter(|s| !s.is_empty()).map(String::from).collect();
    c.entries.iter().filter(|e| !e.dir && e.rel.to_lowercase().ends_with(".exe") && !c.exes.contains_key(&e.rel))
        .filter(|e| {
            let mut parts = folder_parts.clone();
            parts.extend(e.rel.split('/').map(String::from));
            e.rel.split('/').count() <= detect::RELEASE_DEPTH && !detect::is_helper(&parts)
        })
        .map(|e| e.rel.clone()).collect()
}

type ExeKey = (PathBuf, u64, Option<SystemTime>, u64);

/// One executable's clues, remembered by path, size, modification time and the needles searched
/// (the launcher asks on every layer or preset change; a rebuilt exe has another size or time).
fn exe_clues_cached(f: &Path, rel: &str, base_needles: &[String], src: &Source) -> ExeClues {
    static CACHE: OnceLock<Mutex<HashMap<ExeKey, ExeClues>>> = OnceLock::new();
    let meta = std::fs::metadata(f).ok();
    let size = meta.as_ref().map(|m| m.len()).unwrap_or(0);
    if size == 0 || size > bench_win::clues::MAX_SCAN_BYTES {
        return ExeClues { found: None, ..Default::default() };
    }
    let key: ExeKey = (f.to_path_buf(), size, meta.and_then(|m| m.modified().ok()), needles_key(base_needles));
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(x) = cache.lock().ok().and_then(|m| m.get(&key).cloned()) {
        return x;
    }
    let step = crate::activity::doing(format!("reading {rel} ({})", crate::activity::size(size)));
    let Ok(data) = std::fs::read(f) else {
        return ExeClues { found: None, ..Default::default() };
    };
    step.now(format!("searching {rel} ({})", crate::activity::size(size)));
    let prefixes = detect::env_prefixes(&data);
    let needles = if prefixes.is_empty() { base_needles.to_vec() } else { detect::needles(&prefixes, src).unwrap_or_else(|_| base_needles.to_vec()) };
    let mut found: Vec<String> = needles.into_iter().filter(|n| !n.is_empty() && bench_win::clues::memfind(&data, n.as_bytes()).is_some()).collect();
    found.sort();
    let vi = bench_win::clues::version_info(f);
    let x = ExeClues {
        found: Some(found),
        env_prefixes: prefixes,
        bytes: data.len() as u64,
        pdb: bench_win::clues::pdb_name(&data),
        version_resource: (!vi.is_empty()).then(|| serde_json::to_value(vi).unwrap_or_default()),
    };
    if let Ok(mut m) = cache.lock() {
        m.insert(key, x.clone());
    }
    x
}

fn needles_key(n: &[String]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    n.hash(&mut h);
    h.finish()
}

/// Read the strings of one more executable of the folder (detection picked it, but it was only
/// listed by [`extract`]).
pub fn add_exe(c: &mut Clues, folder: &Path, rel: &str, src: &Source) {
    if c.exes.contains_key(rel) {
        return;
    }
    let base_needles = detect::needles(&[], src).unwrap_or_default();
    let x = exe_clues_cached(&folder.join(rel), rel, &base_needles, src);
    c.exes.insert(rel.to_string(), x);
}

/// Clues and bench-core's verdict, reading as few executables as possible: detection first runs on
/// the listing (a layer exe is chosen by name, folder and time), then the chosen exe is read and
/// detection runs again with its strings. Only when that is not a known layer build (an unknown or
/// renamed program, a launcher picked by hand, no exe found) are the other candidates of a release
/// folder read, as before, so a renamed layer is still found by its strings.
pub fn detect_with(path: &Path, src: &Source) -> bench_core::defs::Result<(Detection, Clues)> {
    let folder = if path.is_file() { path.parent().unwrap_or(path) } else { path };
    let read_chosen = |c: &mut Clues, det: &mut Detection| -> bench_core::defs::Result<()> {
        if let Some(e) = det.exe.clone().filter(|e| !c.exes.contains_key(e) && c.entries.iter().chain(c.beside.iter()).any(|x| !x.dir && &x.rel == e)) {
            add_exe(c, folder, &e, src);
            *det = detect::detect(c, src)?;
        }
        Ok(())
    };
    let mut c = extract(path, src);
    let mut det = detect::detect(&c, src)?;
    read_chosen(&mut c, &mut det)?;
    let known = det.profile.id != "unknown" && !["unrelated", "no-exe", "installer"].contains(&det.kind.as_str());
    if !known {
        let more = release_candidates(&c);
        if !more.is_empty() {
            for rel in &more {
                add_exe(&mut c, folder, rel, src);
            }
            det = detect::detect(&c, src)?;
            read_chosen(&mut c, &mut det)?;
        }
    }
    Ok((det, c))
}

/// How long a detection is reused: the launcher asks for the layer check, the preset's settings and
/// the shader cache in a row, and again on every preset change.
pub const DETECT_FOR: Duration = Duration::from_secs(120);

type Stamp = Vec<Option<(u64, Option<SystemTime>)>>;

/// What says a detection still holds: the picked path, its folder's `target` and `target/release`,
/// and the executable detection chose (size and modification time; a rebuild changes them).
fn stamp(path: &Path, is_file: bool, exe: Option<&str>) -> Stamp {
    let folder = if is_file { path.parent().unwrap_or(path) } else { path };
    let mut ps = vec![path.to_path_buf(), folder.join("target"), folder.join("target").join("release")];
    if let Some(e) = exe {
        ps.push(folder.join(e));
    }
    ps.iter().map(|p| std::fs::metadata(p).ok().map(|m| (if m.is_dir() { 0 } else { m.len() }, m.modified().ok()))).collect()
}

/// [`detect_with`], remembered per path for [`DETECT_FOR`] while its [`stamp`] is unchanged.
pub fn detect_cached(path: &Path, src: &Source) -> bench_core::defs::Result<(Detection, Clues)> {
    type Memo = HashMap<PathBuf, (Instant, Stamp, (Detection, Clues))>;
    static MEMO: OnceLock<Mutex<Memo>> = OnceLock::new();
    let memo = MEMO.get_or_init(|| Mutex::new(HashMap::new()));
    let key = path.to_path_buf();
    let hit = memo.lock().ok().and_then(|m| m.get(&key).cloned());
    if let Some((t, st, (det, c))) = hit {
        if t.elapsed() < DETECT_FOR && stamp(path, c.is_file, det.exe.as_deref()) == st {
            return Ok((det, c));
        }
    }
    let (det, c) = detect_with(path, src)?;
    let st = stamp(path, c.is_file, det.exe.as_deref());
    if let Ok(mut m) = memo.lock() {
        m.retain(|_, (t, _, _)| t.elapsed() < DETECT_FOR);
        m.insert(key, (Instant::now(), st, (det.clone(), c.clone())));
    }
    Ok((det, c))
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
    let step = crate::activity::doing(format!("listing the files in {}", folder.display()));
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
    let exes: Vec<String> = c.entries.iter().filter(|e| !e.dir && e.rel.to_lowercase().ends_with(".exe")).map(|e| e.rel.clone())
        .filter(|rel| scanned_up_front(&c, rel)).collect();
    for rel in exes {
        let x = exe_clues_cached(&folder.join(&rel), &rel, &base_needles, src);
        c.exes.insert(rel, x);
    }
    // a source tree picked: its build may sit beside it (../target); detection uses it only when
    // nothing is built inside the tree. Only the one program chosen by name, folder and time is
    // listed here; [`detect_with`] reads it when detection uses it.
    let source_folder = detect::SOURCE_MARKERS.iter().any(|m| folder.join(m).exists());
    if !c.is_file && source_folder {
        if let Some((e, _)) = beside_build(&folder, src) {
            c.beside.push(e);
        }
    }
    step.now(format!("reading the Git state of {}", folder.display()));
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

#[cfg(test)]
mod tests {
    use super::*;

    fn put(root: &Path, rel: &str, bytes: &[u8]) {
        let p = root.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, bytes).unwrap();
    }

    /// A source tree like kilo-nvidia: a build in target/release, many more under target/<name>/,
    /// and cargo's helper folders full of test binaries.
    fn source_tree(root: &Path, with_release: bool) {
        put(root, "Cargo.toml", b"[workspace]\n");
        put(root, "crates/victory-gpu/src/lib.rs", b"");
        if with_release {
            put(root, "target/release/victory.exe", b"MZ release VICTORY_DATA_DIR");
        }
        for n in ["landing12", "landing13", "integ24"] {
            put(root, &format!("target/{n}/release/victory.exe"), b"MZ old build VICTORY_DATA_DIR");
        }
        put(root, "target/release/deps/victory_gpu-0123.exe", b"MZ test binary");
        put(root, "target/release/build/x-1/build-script-build.exe", b"MZ build script");
        put(root, "target/release/.fingerprint/x-1/lib-x", b"");
    }

    #[test]
    fn the_walk_lists_cargo_helper_folders_without_entering_them() {
        let d = tempfile::tempdir().unwrap();
        source_tree(d.path(), true);
        let rels: Vec<String> = walk(d.path()).into_iter().map(|e| e.rel).collect();
        assert!(rels.contains(&"target/release/deps".to_string()), "{rels:?}");
        assert!(rels.contains(&"target/landing13".to_string()), "the other builds' folders are listed");
        assert!(!rels.iter().any(|r| r.starts_with("target/landing13/")), "but not entered while target/release holds a program: {rels:?}");
        assert!(!rels.iter().any(|r| r.starts_with("target/release/deps/") || r.starts_with("target/release/.fingerprint/")
            || r.starts_with("target/release/build/")), "{rels:?}");
        // outside a build folder a folder called build is entered as before
        put(d.path(), "build/out/a.txt", b"");
        assert!(walk(d.path()).iter().any(|e| e.rel == "build/out/a.txt"));
        // times come from the listing
        assert!(walk(d.path()).iter().find(|e| e.rel == "Cargo.toml").unwrap().mtime > 0.0);
    }

    #[test]
    fn only_the_chosen_exe_is_read() {
        let d = tempfile::tempdir().unwrap();
        source_tree(d.path(), true);
        put(d.path(), "target/release/victory-memory-be7f052.exe", b"MZ a tool");
        let src = Source::embedded();
        assert!(extract(d.path(), &src).exes.is_empty(), "a source folder's builds are only listed");
        let (det, c) = detect_with(d.path(), &src).unwrap();
        assert_eq!(det.exe.as_deref(), Some("target/release/victory.exe"));
        assert_eq!(c.exes.keys().collect::<Vec<_>>(), vec!["target/release/victory.exe"]);
        // a release folder (the target/release folder picked): its layer exe only
        let (det, c) = detect_with(&d.path().join("target/release"), &src).unwrap();
        assert_eq!(det.exe.as_deref(), Some("victory.exe"));
        assert_eq!(c.exes.keys().collect::<Vec<_>>(), vec!["victory.exe"]);
    }

    #[test]
    fn a_big_build_folder_is_detected_without_entering_its_deep_folders() {
        let d = tempfile::tempdir().unwrap();
        source_tree(d.path(), true);
        for i in 0..60 {
            put(d.path(), &format!("target/build{i}/release/victory.exe"), b"MZ VICTORY_DATA_DIR");
            put(d.path(), &format!("target/build{i}/release/deps/t{i}.exe"), b"MZ test");
            put(d.path(), &format!("target/build{i}/release/build/x/out/a.rs"), b"");
        }
        for i in 0..200 {
            put(d.path(), &format!("target/release/deps/t{i}.exe"), b"MZ test");
        }
        put(d.path(), "wt/feature/.git", b"gitdir: ../../.git/worktrees/feature");
        put(d.path(), "wt/feature/crates/x/src/lib.rs", b"");
        put(d.path(), "node_modules/pkg/index.js", b"");
        DIRS_READ.with(|n| n.set(0));
        let (det, c) = detect_with(d.path(), &Source::embedded()).unwrap();
        let read = DIRS_READ.with(|n| n.get());
        assert_eq!(det.exe.as_deref(), Some("target/release/victory.exe"));
        // root, crates, crates/victory-gpu, crates/victory-gpu/src, target, target/release, wt, wt/feature
        assert!(read <= 10, "{read} folders read");
        assert!(!c.entries.iter().any(|e| e.rel.starts_with("target/build") && e.rel.matches('/').count() > 1), "other builds are not entered");
        assert!(!c.entries.iter().any(|e| e.rel.starts_with("target/release/deps/")));
        assert!(!c.entries.iter().any(|e| e.rel.starts_with("wt/feature/crates") || e.rel.starts_with("node_modules/pkg")));
        assert_eq!(c.exes.len(), 1, "only the chosen exe is read");
    }

    #[test]
    fn a_build_detection_picks_outside_the_scanned_set_is_read_afterwards() {
        let d = tempfile::tempdir().unwrap();
        source_tree(d.path(), false);
        let src = Source::embedded();
        let (det, c) = detect_with(d.path(), &src).unwrap();
        let exe = det.exe.clone().expect("a build under target/<name>/release is used");
        assert!(exe.starts_with("target/") && exe.ends_with("/release/victory.exe"), "{exe}");
        assert!(c.exes.get(&exe).and_then(|x| x.found.as_ref()).is_some(), "its strings were read");
        assert_eq!(c.exes.len(), 1);
    }

    #[test]
    fn a_source_folder_uses_the_build_beside_it_and_reads_only_that_one() {
        // the owner's layout: <layer>/src (the clone) and <layer>/target/<profile>/ (its builds)
        let d = tempfile::tempdir().unwrap();
        let layer = d.path().join("layer");
        put(&layer, "src/Cargo.toml", b"[workspace]");
        put(&layer, "src/crates/victory-gpu/src/lib.rs", b"");
        put(&layer, "target/release/victory.exe", b"MZ release VICTORY_DATA_DIR");
        put(&layer, "target/debug/victory.exe", b"MZ debug VICTORY_DATA_DIR");
        put(&layer, "target/release/deps/t1.exe", b"MZ test");
        let src = Source::embedded();
        for picked in [layer.join("src"), layer.clone()] {
            let (det, c) = detect_with(&picked, &src).unwrap();
            assert_eq!(det.kind, "build", "{picked:?}: {:?}", det.notes);
            let exe = det.exe.clone().unwrap();
            assert!(exe.ends_with("target/release/victory.exe"), "{exe}");
            assert_eq!(c.exes.len(), 1, "only the chosen exe is read: {:?}", c.exes.keys());
            assert!(c.exes[&exe].found.is_some());
        }
    }

    #[test]
    fn a_picked_exe_is_always_read() {
        let d = tempfile::tempdir().unwrap();
        source_tree(d.path(), true);
        let picked = d.path().join("target/release/deps/victory_gpu-0123.exe");
        let c = extract(&picked, &Source::embedded());
        assert!(c.exes.contains_key("victory_gpu-0123.exe"));
    }

    #[test]
    fn a_detection_is_reused_until_the_exe_changes() {
        let d = tempfile::tempdir().unwrap();
        source_tree(d.path(), true);
        let src = Source::embedded();
        let (a, ca) = detect_cached(d.path(), &src).unwrap();
        // a new file deep in a folder the stamp does not watch: the remembered answer is reused
        put(d.path(), "crates/victory-gpu/src/new.rs", b"");
        let (b, cb) = detect_cached(d.path(), &src).unwrap();
        assert_eq!((&a, &ca), (&b, &cb));
        // the detected exe rebuilt (another size): detected again
        put(d.path(), "target/release/victory.exe", b"MZ release rebuilt, longer VICTORY_DATA_DIR");
        let (_, cc) = detect_cached(d.path(), &src).unwrap();
        assert_ne!(cc.exes["target/release/victory.exe"].bytes, ca.exes["target/release/victory.exe"].bytes);
    }
}

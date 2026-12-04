// SPDX-License-Identifier: GPL-3.0-or-later
//! Gathers what bench_core::layerid names a layer from: the exe's version resource, its PE link
//! time and hash, a README next to it, a release's own version files (version.txt, SOURCE.txt,
//! a JSON build file), and the git checkout it sits in (branch, commit, tags at
//! HEAD, `git describe`, HEAD's subject, dirty). Reads files only; `git` (when installed) is run
//! read-only without a window. Nothing here keeps a full path.

use std::path::{Path, PathBuf};
use std::process::Command;

use bench_core::layerid::{self, Git, Inputs};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn git(dir: &Path, args: &[&str]) -> Option<String> {
    use std::os::windows::process::CommandExt;
    let out = Command::new("git").arg("-C").arg(dir).args(args).creation_flags(CREATE_NO_WINDOW)
        .stdin(std::process::Stdio::null()).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// The README's first heading next to the exe ("# Name"), as a name.
fn readme_name(folder: &Path) -> Option<String> {
    for n in ["README.md", "README.txt", "readme.md", "Readme.md", "README"] {
        let p = folder.join(n);
        if p.metadata().map(|m| m.is_file() && m.len() < (1 << 20)).unwrap_or(false) {
            let t = std::fs::read_to_string(&p).ok()?;
            let line = t.lines().map(str::trim).find(|l| !l.is_empty())?;
            let name = line.trim_start_matches('#').trim();
            return (!name.is_empty() && name.chars().count() <= 60).then(|| name.to_string());
        }
    }
    None
}

/// Release files read beside the exe (bench_core::layerid::sidecar), by lowercase name; plus
/// any plain version file (`layerid::is_version_file`).
const RELEASE_FILES: &[&str] = &["source.txt", "build.txt", "build-info.json", "linkoarts.json", "recomplauncher.json", "version.json", "build.json"];

/// Subfolders of the exe's folder never looked into for a version file.
const SKIP_SUBFOLDERS: &[&str] = &["deps", "incremental", "examples", "build", ".fingerprint", "node_modules", "shaders", "cache"];

/// The small text files that may name a release without git: in the exe's folder (release files
/// and version files), version files in its subfolders ("fire\fire-version.txt",
/// "source\BUILD-VERSION.txt"), and release files in the parent folder unless it is the
/// extraction folder "x" or a download folder (MANIFEST.json). Read only, files under 64 KiB,
/// the first 8 KiB of each; paths relative to the exe's folder, never full paths.
fn release_files(folder: &Path) -> Vec<(String, String)> {
    let read = |p: &Path| -> Option<String> {
        let m = p.metadata().ok()?;
        if !m.is_file() || m.len() > 64 * 1024 {
            return None;
        }
        let b = std::fs::read(p).ok()?;
        Some(String::from_utf8_lossy(&b[..b.len().min(8192)]).into_owned())
    };
    let list = |d: &Path| -> Vec<(String, PathBuf)> {
        std::fs::read_dir(d).map(|r| r.flatten().take(500).map(|e| (e.file_name().to_string_lossy().into_owned(), e.path())).collect()).unwrap_or_default()
    };
    let wanted = |n: &str| { let l = n.to_ascii_lowercase(); RELEASE_FILES.contains(&l.as_str()) || layerid::is_version_file(&l) };
    let mut out = vec![];
    let here = list(folder);
    for (n, p) in &here {
        if wanted(n) && p.is_file() {
            out.extend(read(p).map(|t| (n.clone(), t)));
        }
    }
    for (n, p) in &here {
        let l = n.to_ascii_lowercase();
        if !p.is_dir() || l.starts_with('.') || SKIP_SUBFOLDERS.contains(&l.as_str()) || layerid::GENERIC_FOLDERS.contains(&l.as_str()) {
            continue;
        }
        for (sn, sp) in list(p) {
            if layerid::is_version_file(&sn.to_ascii_lowercase()) {
                out.extend(read(&sp).map(|t| (format!("{n}/{sn}"), t)));
            }
        }
    }
    if let Some(parent) = folder.parent().filter(|p| p.parent().is_some()) {
        let pn = parent.file_name().map(|n| n.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
        if pn != "x" && !parent.join("MANIFEST.json").exists() {
            for (n, p) in list(parent) {
                if wanted(&n) && p.is_file() {
                    out.extend(read(&p).map(|t| (format!("../{n}"), t)));
                }
            }
        }
    }
    out
}

/// The git checkout holding `folder` (it or up to six parents).
fn git_of(folder: &Path, exe_mtime_s: Option<i64>) -> Option<Git> {
    let root: PathBuf = folder.ancestors().take(7).find(|d| d.join(".git").exists())?.to_path_buf();
    let clues = crate::clues::git_info(&root);
    let mut g = Git {
        branch: clues.as_ref().and_then(|c| c.branch.clone()),
        commit: clues.as_ref().and_then(|c| c.commit.clone()),
        ..Default::default()
    };
    if let (Some(m), Some(h)) = (exe_mtime_s, clues.as_ref().and_then(|c| c.head_moved_s)) {
        g.exe_older_than_head = m < h;
    }
    if let Some(t) = git(&root, &["tag", "--points-at", "HEAD"]) {
        g.tags = t.lines().map(str::trim).filter(|l| !l.is_empty()).map(String::from).collect();
    }
    g.describe = git(&root, &["describe", "--tags", "--always"]).filter(|s| !s.is_empty());
    g.subject = git(&root, &["log", "-1", "--format=%s"]).filter(|s| !s.is_empty());
    g.dirty = git(&root, &["status", "--porcelain", "--untracked-files=no"]).map(|s| !s.is_empty());
    if g.commit.is_none() {
        g.commit = git(&root, &["rev-parse", "HEAD"]);
    }
    Some(g)
}

/// Everything known about the layer exe at `exe`. `family`: the detected profile;
/// `user_label`: the user's own name for this exe (by its hash), when set.
pub fn gather(exe: &Path, family: Option<&str>, user_label: Option<String>) -> Inputs {
    let folder = exe.parent().unwrap_or(Path::new("."));
    let vr = crate::clues::version_info(exe);
    let get = |k: &str| vr.get(k).cloned();
    let mut head = vec![0u8; 4096];
    let n = std::fs::File::open(exe).and_then(|mut f| std::io::Read::read(&mut f, &mut head)).unwrap_or(0);
    head.truncate(n);
    let mtime = std::fs::metadata(exe).ok().and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs() as i64);
    Inputs {
        user_label,
        product_name: get("ProductName"),
        file_description: get("FileDescription"),
        file_version: get("FileVersion"),
        product_version: get("ProductVersion"),
        window_title: None,
        readme_name: readme_name(folder),
        exe_path: exe.to_string_lossy().into_owned(),
        family: family.map(String::from),
        link_time_utc: layerid::pe_link_time(&head).map(layerid::utc_of_epoch),
        sha256: crate::clues::sha256_file_cached(exe),
        git: git_of(folder, mtime),
        release_files: release_files(folder),
    }
}

/// The identity record for `exe` (report `provenance.layer.identity`).
pub fn identify(exe: &Path, family: Option<&str>, user_label: Option<String>) -> serde_json::Value {
    layerid::identify(&gather(exe, family, user_label))
}

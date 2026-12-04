// SPDX-License-Identifier: GPL-3.0-or-later
//! Gathers what bench_core::layerid names a layer from: the exe's version resource, its PE link
//! time and hash, a README next to it, and the git checkout it sits in (branch, commit, tags at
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
        sha256: crate::clues::sha256_file(exe),
        git: git_of(folder, mtime),
    }
}

/// The identity record for `exe` (report `provenance.layer.identity`).
pub fn identify(exe: &Path, family: Option<&str>, user_label: Option<String>) -> serde_json::Value {
    layerid::identify(&gather(exe, family, user_label))
}

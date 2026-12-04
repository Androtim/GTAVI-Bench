// SPDX-License-Identifier: GPL-3.0-or-later
//! The layer's identity for the result image and the run's HTML (docs/DESIGN.md, "Layer
//! identity"): a name people recognise, chosen from the first source that has one (the user's
//! label, the exe's version resource, the game window's title, a README next to the exe, the
//! folder, the exe name), plus the detected family, versions, the PE link date, the exe hash and
//! the git checkout it sits in. Pure: bench-win gathers the [`Inputs`]. Never a user-profile path
//! or user name: only a folder name (generic and user-profile folders skipped) is kept.

use serde_json::{json, Value};

/// Folder names that say nothing about the layer (compared case-insensitively).
pub const GENERIC_FOLDERS: &[&str] = &[
    "release", "debug", "target", "bin", "build", "builds", "x64", "x86", "win64", "win32", "dist", "out", "output",
    "publish", "binaries", "release-lto", "profiling", "x86_64-pc-windows-msvc", "deps", "app", "apps",
    // user-profile and system folders
    "users", "desktop", "downloads", "documents", "appdata", "local", "roaming", "programs", "program files",
    "program files (x86)", "temp", "tmp", "onedrive", "games", "jeux", "steamlibrary", "steamapps", "common",
];

/// Window titles that are the game's own, not a layer's name.
const GENERIC_TITLES: &[&str] = &["gta vi", "gta 6", "gtavi", "grand theft auto vi", "grand theft auto 6", "game"];

/// What bench-win found about a layer executable.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Inputs {
    /// The user's own name for this exe (launcher field / `[layer_names]`, by exe sha-256).
    pub user_label: Option<String>,
    pub product_name: Option<String>,
    pub file_description: Option<String>,
    pub file_version: Option<String>,
    pub product_version: Option<String>,
    /// The game window's title as the layer set it.
    pub window_title: Option<String>,
    /// A name from a README next to the exe (its first heading).
    pub readme_name: Option<String>,
    /// The exe's full path (only its folder names are used; never stored).
    pub exe_path: String,
    /// The detected profile family ("VIctory", "Leonida", ...).
    pub family: Option<String>,
    /// The PE header's link time, UTC ("2026-12-03 21:14 UTC"); None when 0 or not a PE.
    pub link_time_utc: Option<String>,
    pub sha256: Option<String>,
    pub git: Option<Git>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Git {
    pub branch: Option<String>,
    pub commit: Option<String>,
    /// tags at HEAD
    pub tags: Vec<String>,
    /// `git describe --tags --always`
    pub describe: Option<String>,
    /// HEAD's subject line (a release label like "landing13:" is read from it)
    pub subject: Option<String>,
    pub dirty: Option<bool>,
    /// HEAD moved after the exe was written: the exe is probably not that commit
    pub exe_older_than_head: bool,
}

/// `path` with the user-profile part (`C:\Users\<name>`, `/home/<name>`) replaced by `%USERPROFILE%`.
pub fn scrub_user(path: &str) -> String {
    let p = path.replace('/', "\\");
    let lower = p.to_ascii_lowercase();
    for root in ["\\users\\", "\\home\\"] {
        if let Some(i) = lower.find(root) {
            let after = i + root.len();
            let end = p[after..].find('\\').map(|j| after + j).unwrap_or(p.len());
            return format!("%USERPROFILE%{}", &p[end..]);
        }
    }
    p
}

fn user_name_of(path: &str) -> Option<String> {
    let p = path.replace('/', "\\");
    let lower = p.to_ascii_lowercase();
    for root in ["\\users\\", "\\home\\"] {
        if let Some(i) = lower.find(root) {
            let after = i + root.len();
            let end = p[after..].find('\\').map(|j| after + j).unwrap_or(p.len());
            return Some(p[after..end].to_string());
        }
    }
    None
}

/// The nearest folder above the exe whose name says something: generic build/output folders and
/// the user-profile folders (and the user's name) are skipped; None at the drive root.
pub fn folder_name(exe_path: &str) -> Option<String> {
    let p = exe_path.replace('/', "\\");
    let user = user_name_of(&p).map(|u| u.to_ascii_lowercase());
    let parts: Vec<&str> = p.split('\\').filter(|s| !s.is_empty()).collect();
    // drop the file name; walk up
    for name in parts.iter().rev().skip(1) {
        let l = name.to_ascii_lowercase();
        if l.ends_with(':') || GENERIC_FOLDERS.contains(&l.as_str()) || Some(&l) == user.as_ref() || l.starts_with('.') {
            continue;
        }
        return Some(name.to_string());
    }
    None
}

fn clean(s: &Option<String>) -> Option<String> {
    s.as_ref().map(|v| v.trim().to_string()).filter(|v| !v.is_empty() && v.chars().count() <= 80)
}

fn exe_name(exe_path: &str) -> String {
    exe_path.replace('/', "\\").rsplit('\\').next().unwrap_or("").to_string()
}

fn exe_stem(exe_path: &str) -> String {
    let n = exe_name(exe_path);
    n.rsplit_once('.').map(|(a, _)| a.to_string()).unwrap_or(n)
}

/// A release label in a commit subject: "landing13: ..." gives "landing13" (a word with a digit).
pub fn release_of_subject(subject: &str) -> Option<String> {
    let (head, _) = subject.split_once(':')?;
    let head = head.trim();
    let ok = !head.is_empty() && head.len() <= 32 && head.chars().all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
        && head.chars().any(|c| c.is_ascii_digit()) && head.chars().next().is_some_and(|c| c.is_ascii_alphabetic());
    ok.then(|| head.to_string())
}

/// The name and which source won, in the order the owner asked for.
pub fn name_of(i: &Inputs) -> (String, &'static str) {
    let stem = exe_stem(&i.exe_path).to_ascii_lowercase();
    let title = clean(&i.window_title).filter(|t| {
        let l = t.to_ascii_lowercase();
        !GENERIC_TITLES.contains(&l.as_str()) && l != stem
    });
    let cands: [(Option<String>, &'static str); 6] = [
        (clean(&i.user_label), "user label"),
        (clean(&i.product_name), "exe version resource (ProductName)"),
        (clean(&i.file_description), "exe version resource (FileDescription)"),
        (title, "game window title"),
        (clean(&i.readme_name), "README next to the exe"),
        (folder_name(&i.exe_path), "folder name"),
    ];
    for (v, src) in cands {
        if let Some(v) = v {
            return (v, src);
        }
    }
    (exe_name(&i.exe_path), "exe file name")
}

/// The identity record (report `provenance.layer.identity`).
pub fn identify(i: &Inputs) -> Value {
    let (name, source) = name_of(i);
    let mut sources = serde_json::Map::new();
    let mut put = |k: &str, v: Option<String>| {
        sources.insert(k.into(), json!(v));
    };
    put("user_label", clean(&i.user_label));
    put("product_name", clean(&i.product_name));
    put("file_description", clean(&i.file_description));
    put("window_title", clean(&i.window_title));
    put("readme", clean(&i.readme_name));
    put("folder_name", folder_name(&i.exe_path));
    put("exe_file_name", Some(exe_name(&i.exe_path)));
    let git = i.git.as_ref().map(|g| {
        let release = g.tags.first().cloned().or_else(|| g.subject.as_deref().and_then(release_of_subject));
        json!({
            "branch": g.branch, "commit": g.commit, "commit8": g.commit.as_ref().map(|c| c.chars().take(8).collect::<String>()),
            "tags": g.tags, "describe": g.describe, "release": release,
            "release_source": if !g.tags.is_empty() { Some("tag") } else if release.is_some() { Some("commit subject") } else { None },
            "dirty": g.dirty, "exe_older_than_head": g.exe_older_than_head,
        })
    });
    json!({
        "name": name,
        "name_source": source,
        "family": i.family,
        "file_version": clean(&i.file_version),
        "product_version": clean(&i.product_version),
        "build_date_utc": i.link_time_utc,
        "build_date_source": i.link_time_utc.as_ref().map(|_| "PE header link time"),
        "sha256": i.sha256,
        "sha8": i.sha256.as_ref().map(|s| s.chars().take(8).collect::<String>()),
        "exe": exe_name(&i.exe_path),
        "git": git,
        "sources": sources,
    })
}

fn st<'a>(v: &'a Value, k: &str) -> Option<&'a str> {
    v.get(k).and_then(Value::as_str).filter(|s| !s.is_empty())
}

/// The release or version shown beside the name: a tag, a release from the commit subject, the
/// product/file version.
pub fn release(id: &Value) -> Option<String> {
    st(&id["git"], "release").or(st(id, "product_version")).or(st(id, "file_version")).map(String::from)
}

/// `s` as a file-name slug: lowercase ASCII letters, digits and single dashes, at most `max`
/// characters (cut at a dash when one is near the end).
pub fn slugify(s: &str, max: usize) -> String {
    let mut out = String::new();
    for c in s.chars().flat_map(char::to_lowercase) {
        if c.is_ascii_alphanumeric() {
            out.push(c);
        } else if !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
    }
    let full = out.trim_matches('-').to_string();
    if full.len() <= max {
        return full;
    }
    // ASCII only, so byte indices are character indices
    let mut cut = full[..max].to_string();
    if full.as_bytes()[max] != b'-' {
        // a word cut in two is dropped when a dash leaves at least half the length
        if let Some(i) = cut.rfind('-').filter(|i| *i >= max / 2) {
            cut.truncate(i);
        }
    }
    cut.trim_matches('-').to_string()
}

/// The layer part of a run's folder and file names: the identity's name and release (a tag or a
/// "landingNN:" subject, never a commit), slugified, at most 32 characters: "kilo-nvidia-landing13".
/// Any word equal to the user's name in `exe_path` (its `Users\<name>` part) is dropped; a user
/// path never reaches the identity's name. None when nothing is left.
pub fn run_slug(identity: &Value, exe_path: Option<&str>) -> Option<String> {
    let name = st(identity, "name")?;
    let release = identity["git"]["release"].as_str().map(str::trim).filter(|r| !r.is_empty());
    let text = match release {
        Some(r) if !name.to_ascii_lowercase().contains(&r.to_ascii_lowercase()) => format!("{name} {r}"),
        _ => name.to_string(),
    };
    let user = exe_path.and_then(user_name_of).map(|u| slugify(&u, 64)).filter(|u| !u.is_empty());
    let words: Vec<String> = slugify(&text, 200).split('-').filter(|w| Some(*w) != user.as_deref()).map(String::from).collect();
    let slug = slugify(&words.join("-"), 32);
    (!slug.is_empty()).then_some(slug)
}

/// The card's two lines: "kilo-nvidia · landing13" and "VIctory · commit b52df860 · built
/// 2026-12-03 · exe 2899fece". From `provenance.layer.identity`, else the older fields.
pub fn card_lines(rep: &Value) -> (String, String) {
    let id = &rep["provenance"]["layer"]["identity"];
    let layer = &rep["provenance"]["layer"];
    let name = st(id, "name").or(st(layer, "name")).or(layer["profile"]["id"].as_str()).unwrap_or("unknown layer").to_string();
    let head = match release(id) {
        Some(r) if !name.to_ascii_lowercase().contains(&r.to_ascii_lowercase()) => format!("{name} \u{00b7} {r}"),
        _ => name,
    };
    let mut d = vec![];
    if let Some(f) = st(id, "family").or(layer["profile"]["id"].as_str()) {
        d.push(f.to_string());
    }
    if let Some(v) = st(id, "product_version").or(st(id, "file_version")) {
        if release(id).as_deref() != Some(v) {
            d.push(format!("version {v}"));
        }
    }
    let g = &id["git"];
    if let Some(c) = st(g, "commit8").or(layer["commit"].as_str()) {
        let br = st(g, "branch").map(|b| format!(" on {b}")).unwrap_or_default();
        let dirty = if g["dirty"] == true { ", dirty" } else { "" };
        d.push(format!("commit {}{br}{dirty}", c.chars().take(8).collect::<String>()));
    }
    if let Some(b) = st(id, "build_date_utc") {
        d.push(format!("built {}", b.get(..10).unwrap_or(b)));
    }
    if let Some(s) = st(id, "sha8").or(layer["exe_sha256"].as_str()) {
        d.push(format!("exe {}", s.chars().take(8).collect::<String>()));
    }
    (head, d.join(" \u{00b7} "))
}

/// Seconds since 1970 as "YYYY-MM-DD HH:MM UTC".
pub fn utc_of_epoch(s: i64) -> String {
    let days = s.div_euclid(86_400);
    let rem = s.rem_euclid(86_400);
    // civil from days (Howard Hinnant)
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}-{m:02}-{d:02} {:02}:{:02} UTC", rem / 3600, rem % 3600 / 60)
}

/// The PE header's link time (TimeDateStamp) from the first bytes of an executable.
pub fn pe_link_time(head: &[u8]) -> Option<i64> {
    if head.len() < 0x40 || &head[..2] != b"MZ" {
        return None;
    }
    let off = u32::from_le_bytes(head[0x3c..0x40].try_into().ok()?) as usize;
    if head.len() < off + 12 || &head[off..off + 4] != b"PE\0\0" {
        return None;
    }
    let t = u32::from_le_bytes(head[off + 8..off + 12].try_into().ok()?) as i64;
    // 0 or a reproducible-build hash is not a date: keep 2000..2100
    (946_684_800..4_102_444_800).contains(&t).then_some(t)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inp(path: &str) -> Inputs {
        Inputs { exe_path: path.into(), ..Default::default() }
    }

    #[test]
    fn resolution_order() {
        let mut i = inp(r"C:\Users\Someone\Games\kilo-nvidia\target\release\victory.exe");
        assert_eq!(name_of(&i), ("kilo-nvidia".into(), "folder name"));
        i.readme_name = Some("Readme Layer".into());
        assert_eq!(name_of(&i).1, "README next to the exe");
        i.window_title = Some("GTA VI".into());
        assert_eq!(name_of(&i).1, "README next to the exe", "the game's own title is not a layer name");
        i.window_title = Some("Mandy 0.3".into());
        assert_eq!(name_of(&i), ("Mandy 0.3".into(), "game window title"));
        i.file_description = Some("Leonida runtime".into());
        assert_eq!(name_of(&i).1, "exe version resource (FileDescription)");
        i.product_name = Some("ReVIctory".into());
        assert_eq!(name_of(&i).1, "exe version resource (ProductName)");
        i.user_label = Some("  my build  ".into());
        assert_eq!(name_of(&i), ("my build".into(), "user label"));
        // nothing but generic folders: the exe name
        assert_eq!(name_of(&inp(r"D:\release\bin\x64\victory.exe")), ("victory.exe".into(), "exe file name"));
    }

    #[test]
    fn generic_and_user_folders_are_skipped() {
        assert_eq!(folder_name(r"C:\Users\Someone\Downloads\Darner\bin\Release\darner.exe").as_deref(), Some("Darner"));
        assert_eq!(folder_name(r"C:\Users\Someone\Desktop\victory.exe"), None, "the user's name is never a layer name");
        assert_eq!(folder_name(r"C:\Users\Someone\AppData\Local\GTAVI-owner-layers\VIctory-xmem\target\release\victory.exe").as_deref(), Some("VIctory-xmem"));
        assert_eq!(folder_name("D:/GTAVI/compat-layer/kilo-nvidia/target/release/victory.exe").as_deref(), Some("kilo-nvidia"));
    }

    #[test]
    fn user_paths_are_scrubbed() {
        assert_eq!(scrub_user(r"C:\Users\Someone\Games\x\victory.exe"), r"%USERPROFILE%\Games\x\victory.exe");
        assert_eq!(scrub_user("/home/someone/x"), r"%USERPROFILE%\x");
        assert_eq!(scrub_user(r"D:\GTAVI\x.exe"), r"D:\GTAVI\x.exe");
        let id = identify(&Inputs { exe_path: r"C:\Users\Someone\kilo\victory.exe".into(), ..Default::default() });
        assert!(!id.to_string().contains("Someone"), "{id}");
    }

    #[test]
    fn card_lines_and_release() {
        let i = Inputs {
            exe_path: r"D:\GTAVI\compat-layer\kilo-nvidia\target\release\victory.exe".into(),
            family: Some("VIctory".into()),
            sha256: Some("2899fece2b797dfb".into()),
            link_time_utc: Some(utc_of_epoch(1_764_800_000)),
            git: Some(Git { branch: Some("master".into()), commit: Some("b52df860ce6feaca".into()), subject: Some("landing13: take late".into()),
                dirty: Some(false), ..Default::default() }),
            ..Default::default()
        };
        let rep = json!({"provenance": {"layer": {"identity": identify(&i)}}});
        let (h, d) = card_lines(&rep);
        assert_eq!(h, "kilo-nvidia \u{00b7} landing13");
        assert!(d.starts_with("VIctory \u{00b7} commit b52df860 on master \u{00b7} built 2025-12-03"), "{d}");
        assert!(d.ends_with("exe 2899fece"));
        assert_eq!(release_of_subject("mem: bound the mirrors"), None);
        assert_eq!(release_of_subject("landing13: x").as_deref(), Some("landing13"));
        // older reports: the detected name
        assert_eq!(card_lines(&json!({"provenance": {"layer": {"name": "victory", "exe_sha256": "2899fece00"}}})).0, "victory");
    }

    #[test]
    fn run_slugs() {
        assert_eq!(slugify("Kilo NVIDIA / x__y", 32), "kilo-nvidia-x-y");
        assert_eq!(slugify("  --é--  ", 32), "");
        assert_eq!(slugify("a-very-long-layer-name-that-goes-on-and-on", 32), "a-very-long-layer-name-that-goes");
        assert_eq!(slugify("a-very-long-layer-name-that-gone-wrong", 30), "a-very-long-layer-name-that");
        assert!(slugify("abcdefghijklmnopqrstuvwxyz0123456789", 32).len() <= 32);
        let id = json!({"name": "kilo-nvidia", "git": {"release": "landing13", "commit": "b52df860aaaa"}});
        assert_eq!(run_slug(&id, None).as_deref(), Some("kilo-nvidia-landing13"));
        // a release already in the name is not repeated; never the commit
        let id = json!({"name": "VIctory landing13", "git": {"release": "landing13", "commit": "b52df860"}});
        assert_eq!(run_slug(&id, None).as_deref(), Some("victory-landing13"));
        let id = json!({"name": "victory", "git": {"commit": "b52df860"}});
        assert_eq!(run_slug(&id, None).as_deref(), Some("victory"));
        // the user's name never appears
        let id = json!({"name": "Killian build"});
        assert_eq!(run_slug(&id, Some(r"C:\Users\Killian\layers\victory.exe")).as_deref(), Some("build"));
        assert_eq!(run_slug(&json!({"name": "###"}), None), None);
        assert_eq!(run_slug(&json!({}), None), None);
    }

    #[test]
    fn pe_time() {
        let mut h = vec![0u8; 0x100];
        h[..2].copy_from_slice(b"MZ");
        h[0x3c..0x40].copy_from_slice(&0x80u32.to_le_bytes());
        h[0x80..0x84].copy_from_slice(b"PE\0\0");
        h[0x88..0x8c].copy_from_slice(&1_764_800_000u32.to_le_bytes());
        assert_eq!(pe_link_time(&h), Some(1_764_800_000));
        assert_eq!(utc_of_epoch(0), "1970-01-01 00:00 UTC");
        assert_eq!(utc_of_epoch(1_709_210_096), "2024-02-29 12:34 UTC");
        h[0x88..0x8c].copy_from_slice(&0u32.to_le_bytes());
        assert_eq!(pe_link_time(&h), None);
    }
}

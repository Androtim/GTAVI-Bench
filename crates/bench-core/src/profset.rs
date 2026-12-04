// SPDX-License-Identifier: GPL-3.0-or-later
//! The title's profile settings (Display, HUD, radar, camera options) in a run's copy of the
//! save, edited before launch: no memory write, no running game. docs/DESIGN.md, "Profile
//! settings".
//!
//! The game keeps them in the save container `SettingsProfileSettings`
//! (`<data>/<title>/saves/<user>/<scid>/SettingsProfileSettings~<hash>/v<N>/{0,1,manifest}`):
//!
//! - blob 0 ("Save Game Data"): a 0x170-byte header, then JSON text whose keys are joaat hashes
//!   (`"$0x944fa9d9"` is `hud`). Header +0x1c and +0x168 hold the blob's size; header +0x160 is
//!   H(the header with +0x160 zeroed, seed 0x4bf672ed).
//! - blob 1 ("Save Game Header"): +4 blob 0's size, +8 H(blob 0, seed 0), +0xc a chain
//!   H(+0x10:8) -> H(+0x24:0x100) -> H(+0x18:4) -> H(+0x1c:4) -> H(+0x20:4) -> H(+8:4).
//! - H is one-at-a-time (joaat) over SIGNED bytes with a seed, finalised.
//!
//! Decoded from build 1.0.2.1 and checked on three containers (analysis/world-focus-20261204/
//! profset.py, the reference). An edit keeps blob 0's length: the whitespace before the edited
//! value absorbs the change, so only blob 1's +8 and +0xc change.

use std::path::{Path, PathBuf};

const HEADER: usize = 0x170;
const HEADER_SEED: u32 = 0x4bf6_72ed;

/// One-at-a-time hash over signed bytes, from `seed`.
pub fn h(data: &[u8], seed: u32) -> u32 {
    let mut x = seed;
    for &b in data {
        x = x.wrapping_add(b as i8 as i32 as u32);
        x = x.wrapping_add(x << 10);
        x ^= x >> 6;
    }
    x = x.wrapping_add(x << 3);
    x ^= x >> 11;
    x.wrapping_add(x << 15)
}

/// The key hash of a name (case-sensitive).
pub fn joaat(name: &str) -> u32 {
    h(name.as_bytes(), 0)
}

/// The stored key of one path part: a name, or `0x<8 hex>` for a key known only by its hash.
pub fn key_text(part: &str) -> Result<String, String> {
    let v = match part.strip_prefix("0x") {
        Some(hx) => u32::from_str_radix(hx, 16).map_err(|_| format!("bad hash key {part:?}"))?,
        None if !part.is_empty() => joaat(part),
        None => return Err("empty key".into()),
    };
    Ok(format!("\"$0x{v:08x}\": "))
}

fn u32_at(b: &[u8], off: usize) -> Option<u32> {
    b.get(off..off + 4).map(|s| u32::from_le_bytes(s.try_into().unwrap()))
}

fn chain(d1: &[u8]) -> Option<u32> {
    let mut x = h(d1.get(0x10..0x18)?, 0);
    x = h(d1.get(0x24..0x124)?, x);
    for a in [0x18usize, 0x1c, 0x20, 8] {
        x = h(d1.get(a..a + 4)?, x);
    }
    Some(x)
}

/// What is wrong with the pair's checksums and sizes (empty: all good).
pub fn check(d0: &[u8], d1: &[u8]) -> Vec<String> {
    let mut bad = vec![];
    if d0.len() < HEADER || d1.len() < 0x124 {
        return vec!["blob too short".into()];
    }
    let mut hdr = d0[..HEADER].to_vec();
    let want = u32_at(&hdr, 0x160);
    hdr[0x160..0x164].fill(0);
    if want != Some(h(&hdr, HEADER_SEED)) {
        bad.push("blob 0 header +0x160".into());
    }
    for off in [0x1c, 0x168] {
        if u32_at(d0, off) != Some(d0.len() as u32) {
            bad.push(format!("blob 0 size at +{off:#x}"));
        }
    }
    if u32_at(d1, 4) != Some(d0.len() as u32) {
        bad.push("blob 1 +4 size".into());
    }
    if u32_at(d1, 8) != Some(h(d0, 0)) {
        bad.push("blob 1 +8 data hash".into());
    }
    if u32_at(d1, 0xc) != chain(d1) {
        bad.push("blob 1 +0xc header hash".into());
    }
    bad
}

/// The pair's three checksums: blob 0 header +0x160, blob 1 +8 and +0xc.
pub fn checksums(d0: &[u8], d1: &[u8]) -> [u32; 3] {
    [u32_at(d0, 0x160).unwrap_or(0), u32_at(d1, 8).unwrap_or(0), u32_at(d1, 0xc).unwrap_or(0)]
}

/// One setting written: its path as given, the value found and the value written.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct Edit {
    pub key: String,
    pub old: String,
    pub new: String,
}

fn find(hay: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    if from > hay.len() || needle.is_empty() {
        return None;
    }
    hay[from..].windows(needle.len()).position(|w| w == needle).map(|p| p + from)
}

/// A JSON scalar's length at the start of `b` (`true`, `false` or `-?[0-9.]+`), 0 when none.
fn scalar_len(b: &[u8]) -> usize {
    if b.starts_with(b"true") {
        return 4;
    }
    if b.starts_with(b"false") {
        return 5;
    }
    let sign = usize::from(b.first() == Some(&b'-'));
    let digits = b[sign..].iter().take_while(|c| c.is_ascii_digit() || **c == b'.').count();
    if digits == 0 { 0 } else { sign + digits }
}

/// A value as the save writes it: `true`/`false` or a plain number.
pub fn value_text(v: &serde_json::Value) -> Result<String, String> {
    match v {
        serde_json::Value::Bool(b) => Ok(b.to_string()),
        serde_json::Value::Number(n) => Ok(n.to_string()),
        serde_json::Value::String(s) if scalar_len(s.as_bytes()) == s.len() && !s.is_empty() => Ok(s.clone()),
        other => Err(format!("{other} is not a boolean or a number")),
    }
}

/// Write `sets` (dotted path -> value text) into blob 0's JSON and fix blob 1's checksums.
/// Each path's objects are found in order, then the first scalar with the last key after them
/// (profset.py's rule). Nothing changes unless every edit applies and the result checks out.
pub fn apply(d0: &mut Vec<u8>, d1: &mut Vec<u8>, sets: &[(String, String)]) -> Result<Vec<Edit>, String> {
    let bad = check(d0, d1);
    if !bad.is_empty() {
        return Err(format!("the save's checksums are already wrong: {}", bad.join(", ")));
    }
    let mut text = d0[HEADER..].to_vec();
    let mut edits = vec![];
    for (path, value) in sets {
        if scalar_len(value.as_bytes()) != value.len() || value.is_empty() {
            return Err(format!("{path}: {value:?} is not a boolean or a number"));
        }
        let parts: Vec<&str> = path.split('.').collect();
        let mut pos = 0;
        for part in &parts[..parts.len() - 1] {
            let pat = format!("{}{{", key_text(part)?);
            pos = find(&text, pat.as_bytes(), pos).ok_or_else(|| format!("{path}: no object {part}"))? + pat.len();
        }
        let key = key_text(parts[parts.len() - 1])?;
        let mut at = pos;
        let (k, vlen) = loop {
            let k = find(&text, key.as_bytes(), at).ok_or_else(|| format!("{path}: no value {}", parts[parts.len() - 1]))?;
            let n = scalar_len(&text[k + key.len()..]);
            if n > 0 {
                break (k, n);
            }
            at = k + 1;
        };
        // the whitespace right before the key (from `pos` on) absorbs a change of length
        let mut ws_start = k;
        while ws_start > pos && text[ws_start - 1].is_ascii_whitespace() {
            ws_start -= 1;
        }
        let ws = text[ws_start..k].to_vec();
        let old = String::from_utf8_lossy(&text[k + key.len()..k + key.len() + vlen]).into_owned();
        let grow = value.len() as isize - vlen as isize;
        if grow > 0 && (ws.len() as isize) - grow < 2 {
            return Err(format!("{path}: no whitespace to absorb {old} -> {value}"));
        }
        let mut nws = if grow > 0 { ws[..ws.len() - grow as usize].to_vec() } else { ws.clone() };
        nws.extend(std::iter::repeat_n(b'\t', (-grow).max(0) as usize));
        let mut out = text[..ws_start].to_vec();
        out.extend_from_slice(&nws);
        out.extend_from_slice(key.as_bytes());
        out.extend_from_slice(value.as_bytes());
        out.extend_from_slice(&text[k + key.len() + vlen..]);
        text = out;
        edits.push(Edit { key: path.clone(), old, new: value.clone() });
    }
    if text.len() != d0.len() - HEADER {
        return Err("the settings' length changed; nothing written".into());
    }
    serde_json::from_slice::<serde_json::Value>(&text).map_err(|e| format!("the edited settings are not JSON ({e}); nothing written"))?;
    let mut n0 = d0.clone();
    n0[HEADER..].copy_from_slice(&text);
    let mut n1 = d1.clone();
    n1[8..12].copy_from_slice(&h(&n0, 0).to_le_bytes());
    let c = chain(&n1).ok_or("blob 1 too short")?;
    n1[0xc..0x10].copy_from_slice(&c.to_le_bytes());
    let bad = check(&n0, &n1);
    if !bad.is_empty() {
        return Err(format!("self-check failed ({}); nothing written", bad.join(", ")));
    }
    *d0 = n0;
    *d1 = n1;
    Ok(edits)
}

/// The newest `SettingsProfileSettings` container version under a save folder.
pub fn container(data_dir: &Path) -> Result<PathBuf, String> {
    let mut best: Option<(u64, PathBuf)> = None;
    let dirs = |p: &Path| -> Vec<PathBuf> {
        std::fs::read_dir(p).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect()
    };
    for title in dirs(data_dir) {
        for user in dirs(&title.join("saves")) {
            for scid in dirs(&user) {
                for c in dirs(&scid).into_iter().filter(|c| c.file_name().is_some_and(|n| n.to_string_lossy().starts_with("SettingsProfileSettings~"))) {
                    for v in dirs(&c) {
                        let name = v.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                        let n = name.strip_prefix('v').and_then(|s| s.parse::<u64>().ok());
                        if let (Some(n), true) = (n, v.join("0").is_file() && v.join("1").is_file()) {
                            if best.as_ref().is_none_or(|b| n > b.0) {
                                best = Some((n, v));
                            }
                        }
                    }
                }
            }
        }
    }
    best.map(|b| b.1).ok_or_else(|| format!("no SettingsProfileSettings container under {}", data_dir.display()))
}

/// What `apply_in_run` wrote.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct Applied {
    pub container: PathBuf,
    pub edits: Vec<Edit>,
    /// Blob 0 header +0x160, blob 1 +8 and +0xc, before and after.
    pub before: [u32; 3],
    pub after: [u32; 3],
}

/// Apply `sets` to the save copy `data_dir`, which must lie inside `run_dir` (the owner's own
/// data, `%LOCALAPPDATA%\victory`, is refused in any case).
pub fn apply_in_run(run_dir: &Path, data_dir: &Path, sets: &[(String, String)]) -> Result<Applied, String> {
    let owner = std::env::var_os("LOCALAPPDATA").map(|la| PathBuf::from(la).join("victory"));
    let data = guard(run_dir, data_dir, owner.as_deref())?;
    let c = container(&data)?;
    let (p0, p1) = (c.join("0"), c.join("1"));
    let mut d0 = std::fs::read(&p0).map_err(|e| format!("{}: {e}", p0.display()))?;
    let mut d1 = std::fs::read(&p1).map_err(|e| format!("{}: {e}", p1.display()))?;
    let before = checksums(&d0, &d1);
    let edits = apply(&mut d0, &mut d1, sets)?;
    std::fs::write(&p0, &d0).and_then(|_| std::fs::write(&p1, &d1)).map_err(|e| format!("{}: {e}", c.display()))?;
    Ok(Applied { container: c, edits, before, after: checksums(&d0, &d1) })
}

/// The folder an edit may go to: `data_dir` strictly inside `run_dir`, and neither of them in the
/// owner's own data (`owner`: `%LOCALAPPDATA%\victory`). Checked before anything is read;
/// compared case-blind, after resolving each path that exists.
fn guard(run_dir: &Path, data_dir: &Path, owner: Option<&Path>) -> Result<PathBuf, String> {
    let lexical = |p: &Path| -> PathBuf {
        let s = p.to_string_lossy().replace('/', "\\").to_lowercase();
        PathBuf::from(s.trim_start_matches(r"\\?\").trim_end_matches('\\').to_string())
    };
    let canon = |p: &Path| std::fs::canonicalize(p).map(|c| lexical(&c)).unwrap_or_else(|_| lexical(p));
    let (run, data) = (canon(run_dir), canon(data_dir));
    if let Some(o) = owner {
        let o = canon(o);
        if data.starts_with(&o) || run.starts_with(&o) {
            return Err(format!("refusing {}: the owner's own data ({})", data_dir.display(), o.display()));
        }
    }
    if !data.starts_with(&run) || data == run {
        return Err(format!("refusing {}: profile settings are only written in a run's own save copy (inside {})", data_dir.display(), run_dir.display()));
    }
    std::fs::canonicalize(data_dir).map_err(|e| format!("{}: {e}", data_dir.display()))
}

/// The bench's default set (the camera map's `profile_settings` replaces it):
/// - `camera.cinematic.CinematicIdleMode = false`: the title's idle cinematic camera never starts
///   (and with it no letterbox, depth of field or zoom);
/// - `display.0x814396ba = 0`: the candidate master HUD key (2 in the owner's and the bundled
///   saves, with the HUD shown; 0 is the guess for off). In int1 (2026-12-04) the context prompts
///   and the minimap were gone but the money display stayed, so the HUD toggles below are set too;
/// - every named on/off HUD toggle of the Display menu in the bundled save, `true` there, set to
///   `false`: the player status (money, heat, vehicle names and two unnamed ones), the HUD's
///   ammo, threat indicators, area name, ticker feed, help, tips, objective, notifications and
///   reticle messages, the radar's GPS route and the world's interaction markers. Non-boolean keys
///   (radar mode, size) and unnamed HUD keys are left alone.
///
/// HUD_VISIBLE checks the result per shot.
pub const DEFAULT_SET: &[(&str, &str)] = &[
    ("camera.cinematic.CinematicIdleMode", "false"),
    ("display.0x814396ba", "0"),
    ("display.playerStatus.money", "false"),
    ("display.playerStatus.heatIndicators", "false"),
    ("display.playerStatus.vehicleNames", "false"),
    ("display.playerStatus.0x9ac36035", "false"),
    ("display.playerStatus.0x4b6fbf61", "false"),
    ("display.hud.ammo", "false"),
    ("display.hud.threatIndicators", "false"),
    ("display.hud.areaName", "false"),
    ("display.hud.tickerFeed", "false"),
    ("display.hud.help", "false"),
    ("display.hud.tips", "false"),
    ("display.hud.objective", "false"),
    ("display.hud.phoneNotifications", "false"),
    ("display.hud.progressNotifications", "false"),
    ("display.hud.progressMapNotifications", "false"),
    ("display.hud.reticleMessages", "false"),
    ("display.0xb8462278.gps", "false"),
    ("display.prompts.interactionMarkers", "false"),
];

pub fn default_set() -> Vec<(String, String)> {
    DEFAULT_SET.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const D0: &[u8] = include_bytes!("../../../saves/benchmark-save-v1.0/7952987A/saves/0009000000000001/00000000-0000-0000-0000-00007952987a/SettingsProfileSettings~0b4e25fca06268d0/v1/0");
    const D1: &[u8] = include_bytes!("../../../saves/benchmark-save-v1.0/7952987A/saves/0009000000000001/00000000-0000-0000-0000-00007952987a/SettingsProfileSettings~0b4e25fca06268d0/v1/1");

    fn sets(v: &[(&str, &str)]) -> Vec<(String, String)> {
        v.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
    }

    fn json_at<'a>(d0: &'a [u8], path: &[&str]) -> serde_json::Value {
        let v: serde_json::Value = serde_json::from_slice(&d0[HEADER..]).unwrap();
        let mut cur = v.as_object().unwrap().values().next().unwrap().clone();
        for p in path {
            let k = key_text(p).unwrap();
            cur = cur[&k[1..k.len() - 3]].clone();
        }
        cur
    }

    #[test]
    fn hash_and_the_bundled_saves_checksums() {
        assert_eq!(joaat("hud"), 0x944f_a9d9);
        assert_eq!(key_text("0x814396ba").unwrap(), "\"$0x814396ba\": ");
        assert_eq!(check(D0, D1), Vec::<String>::new());
        // a flipped byte in the settings is caught
        let mut d0 = D0.to_vec();
        d0[HEADER + 10] ^= 1;
        assert!(check(&d0, D1).iter().any(|b| b.contains("+8")));
    }

    #[test]
    fn default_set_round_trips_byte_exactly() {
        let (mut d0, mut d1) = (D0.to_vec(), D1.to_vec());
        let path = |k: &str| k.split('.').map(str::to_string).collect::<Vec<_>>();
        let at = |d: &[u8], k: &str| json_at(d, &path(k).iter().map(String::as_str).collect::<Vec<_>>());
        // every key is in the bundled save, on (the master key: 2)
        for &(k, _) in DEFAULT_SET {
            assert_eq!(at(&d0, k), if k == "display.0x814396ba" { serde_json::json!(2) } else { serde_json::json!(true) }, "{k}");
        }
        let edits = apply(&mut d0, &mut d1, &default_set()).unwrap();
        assert_eq!(edits.len(), DEFAULT_SET.len());
        assert_eq!(edits[0], Edit { key: "camera.cinematic.CinematicIdleMode".into(), old: "true".into(), new: "false".into() });
        assert_eq!(edits[1], Edit { key: "display.0x814396ba".into(), old: "2".into(), new: "0".into() });
        assert_eq!(edits[2], Edit { key: "display.playerStatus.money".into(), old: "true".into(), new: "false".into() });
        assert_eq!((d0.len(), d1.len()), (D0.len(), D1.len()));
        assert_eq!(check(&d0, &d1), Vec::<String>::new());
        assert_eq!(&d0[..HEADER], &D0[..HEADER], "the header (and its checksum) is unchanged");
        assert_ne!(checksums(&d0, &d1)[1], checksums(D0, D1)[1]);
        for &(k, v) in DEFAULT_SET {
            assert_eq!(at(&d0, k), serde_json::from_str::<serde_json::Value>(v).unwrap(), "{k}");
        }
        // only the set keys changed: the decoded settings differ from the original nowhere else
        let mut want: serde_json::Value = serde_json::from_slice(&D0[HEADER..]).unwrap();
        let root = want.as_object().unwrap().keys().next().unwrap().clone();
        for &(k, v) in DEFAULT_SET {
            let mut cur = &mut want[&root];
            for p in path(k) {
                let kt = key_text(&p).unwrap();
                cur = &mut cur[&kt[1..kt.len() - 3]];
            }
            *cur = serde_json::from_str(v).unwrap();
        }
        assert_eq!(serde_json::from_slice::<serde_json::Value>(&d0[HEADER..]).unwrap(), want);
        // the reverse edit gives back the original bytes, both blobs
        let back: Vec<(String, String)> = edits.iter().map(|e| (e.key.clone(), e.old.clone())).collect();
        apply(&mut d0, &mut d1, &back).unwrap();
        assert_eq!(d0, D0);
        assert_eq!(d1, D1);
    }

    #[test]
    fn bad_edits_change_nothing() {
        let (mut d0, mut d1) = (D0.to_vec(), D1.to_vec());
        for bad in [("display.noSuchKey", "0"), ("display.0x814396ba", "\"x\""), ("nothing.0x814396ba", "1"), ("display.0x814396ba", "")] {
            assert!(apply(&mut d0, &mut d1, &sets(&[("camera.cinematic.CinematicIdleMode", "false"), bad])).is_err(), "{bad:?}");
            assert_eq!((&d0[..], &d1[..]), (D0, D1));
        }
        assert_eq!(value_text(&serde_json::json!(false)).unwrap(), "false");
        assert_eq!(value_text(&serde_json::json!(0)).unwrap(), "0");
        assert!(value_text(&serde_json::json!("off")).is_err());
    }

    #[test]
    fn only_a_save_copy_inside_the_run_folder_is_written() {
        let base = std::env::temp_dir().join(format!("gtavi-bench-profset-{}", std::process::id()));
        let run = base.join("run");
        let rel = "7952987A/saves/0009000000000001/00000000-0000-0000-0000-00007952987a/SettingsProfileSettings~0b4e25fca06268d0";
        let put = |data: &Path| {
            for v in ["v1", "v2"] {
                let c = data.join(rel).join(v);
                std::fs::create_dir_all(&c).unwrap();
                std::fs::write(c.join("0"), D0).unwrap();
                std::fs::write(c.join("1"), D1).unwrap();
            }
        };
        let (inside, outside) = (run.join("data"), base.join("elsewhere"));
        put(&inside);
        put(&outside);
        assert!(apply_in_run(&run, &outside, &default_set()).unwrap_err().contains("refusing"));
        assert!(apply_in_run(&run, &run, &default_set()).unwrap_err().contains("refusing"));
        assert_eq!(std::fs::read(outside.join(rel).join("v2/0")).unwrap(), D0);
        let a = apply_in_run(&run, &inside, &default_set()).unwrap();
        assert!(a.container.ends_with("v2"), "the newest version: {}", a.container.display());
        assert_eq!(a.before, checksums(D0, D1));
        assert_ne!(a.after, a.before);
        assert_eq!(std::fs::read(inside.join(rel).join("v1/0")).unwrap(), D0, "older versions untouched");
        let (d0, d1) = (std::fs::read(a.container.join("0")).unwrap(), std::fs::read(a.container.join("1")).unwrap());
        assert_eq!(check(&d0, &d1), Vec::<String>::new());
        assert_eq!(checksums(&d0, &d1), a.after);
        // the owner's data is refused even when a "run folder" sits inside it
        let fake_owner = base.join("victory");
        let run_in_owner = fake_owner.join("run");
        std::fs::create_dir_all(run_in_owner.join("data")).unwrap();
        assert!(guard(&run_in_owner, &run_in_owner.join("data"), Some(&fake_owner)).unwrap_err().contains("the owner's own data"));
        assert!(guard(&run, &inside, Some(&fake_owner)).is_ok());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn the_owners_victory_folder_is_refused_before_anything_is_read() {
        // %LOCALAPPDATA%\victory (existing or not): refused by the guard, nothing read or written
        let la = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let owner = la.join("victory");
        let run = std::env::temp_dir().join(format!("gtavi-bench-profset-owner-{}", std::process::id()));
        std::fs::create_dir_all(&run).unwrap();
        let e = apply_in_run(&run, &owner, &default_set()).unwrap_err();
        assert!(e.contains("refusing"), "{e}");
        let e = guard(&run, &owner.join("data"), Some(&owner)).unwrap_err();
        assert!(e.contains("the owner's own data"), "{e}");
        let _ = std::fs::remove_dir_all(&run);
    }
}

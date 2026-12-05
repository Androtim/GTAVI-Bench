// SPDX-License-Identifier: GPL-3.0-or-later
//! Which shader-cache and home folders a port build uses under the cache root (docs/DESIGN.md,
//! "Cache and home per port"). Two ports with the same profile (kilo-nvidia and Arbor-mix are
//! both `victory`) translate and compile with their own translators and pipeline formats, so each
//! port gets its own pair: `<scenario>-<profile>-<port>-<hash>` and `home-<profile>-<port>-<hash>`,
//! where `<port>` is the name of the port's folder (the nearest folder above the exe that is not a
//! build-output, source or user folder: `...\kilo-nvidia\target\release\victory.exe` gives
//! `kilo-nvidia`) and `<hash>` the first 8 hex digits of the SHA-256 of that folder's full path
//! (two ports whose folders share a name stay apart; the path itself is never written anywhere).
//! A rebuild in the same folder keeps its folders (whether its cache is still warm is the cache
//! check's business: stamp, translator, warm marks).
//!
//! Folders made before this (one pair per profile: `<scenario>` and `home-victory` for the
//! reference profile, `<scenario>-<profile>` and `home-<profile>` for the others) are never moved
//! or renamed: the first port that the earliest run of that profile was made with keeps them
//! (recorded once in `port-folders.json` in the cache root), every other port gets new ones.
//! Pure: the app reads the runs and the folders and writes the map.

use serde_json::{json, Value};
use sha2::{Digest, Sha256};

/// The map of port folders, in the cache root.
pub const MAP_FILE: &str = "port-folders.json";
pub const MAP_SCHEMA: &str = "gtavi-bench/port-folders/1";
/// The reference profile: its legacy cache folder is the bare scenario name.
pub const REFERENCE_PROFILE: &str = "victory";

/// Folders above a port exe that never name the port, besides [`crate::layerid::GENERIC_FOLDERS`]:
/// a checkout's source folder (the owner's ports sit in `<port>\src\...`) and the Leonida
/// lineage's `d3d12` (`mandy\src\d3d12\target\release\leonida.exe`).
const NOT_A_PORT_NAME: &[&str] = &["src", "source", "sources", "d3d12", "runner"];

/// A port build's identity for its folders: the port folder's name, slugified, and the first 8
/// hex digits of the SHA-256 of that folder's full path (lower case, `\` separators).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortId {
    pub slug: String,
    pub hash8: String,
}

impl PortId {
    /// `kilo-nvidia-1a2b3c4d`: the map's key part after the profile.
    pub fn key(&self) -> String {
        format!("{}-{}", self.slug, self.hash8)
    }
}

fn norm(p: &str) -> String {
    p.replace('/', "\\")
}

/// The port's own folder for an exe path and its name: walking up from the exe's folder past
/// build-output folders (`target\release`, `bin`, ...), source folders, user-profile folders and
/// version-only folders (`v2026.12.03.02`), the first folder whose name names something
/// ([`crate::layerid::split_release_name`]: `Darner-v1.2` names `Darner`). None: nothing above
/// the exe names the port (the exe's own folder is used then, with the exe's name).
pub fn port_root(exe_path: &str) -> Option<(String, String)> {
    let p = norm(exe_path);
    let parts: Vec<&str> = p.split('\\').collect();
    let lower_parts: Vec<String> = parts.iter().map(|s| s.to_ascii_lowercase()).collect();
    let user = {
        let i = lower_parts.iter().position(|s| s == "users" || s == "home");
        i.and_then(|i| lower_parts.get(i + 1)).cloned()
    };
    // the exe itself is the last part
    for idx in (0..parts.len().saturating_sub(1)).rev() {
        let n = parts[idx];
        let l = &lower_parts[idx];
        if n.is_empty() {
            continue;
        }
        if l.ends_with(':') {
            break;
        }
        let under_target = idx > 0 && lower_parts[idx - 1] == "target";
        if crate::layerid::GENERIC_FOLDERS.contains(&l.as_str()) || NOT_A_PORT_NAME.contains(&l.as_str()) || Some(l) == user.as_ref()
            || l.starts_with('.') || n.chars().count() <= 1 || under_target {
            continue;
        }
        if let (Some(name), ver) = crate::layerid::split_release_name(n) {
            // a bare `v7` is part of the port's name (HITMAN-V7), a dotted version is a release's
            let name = match ver {
                Some(v) if !v.contains('.') => n.to_string(),
                _ => name,
            };
            return Some((name, parts[..=idx].join("\\")));
        }
    }
    None
}

/// The [`PortId`] of a port exe (see [`port_root`]); with no named folder, the exe's name and its
/// own folder.
pub fn port_id(exe_path: &str) -> PortId {
    let p = norm(exe_path);
    let (name, root) = port_root(&p).unwrap_or_else(|| {
        let (dir, file) = p.rsplit_once('\\').unwrap_or(("", p.as_str()));
        let stem = file.rsplit_once('.').map(|(a, _)| a).unwrap_or(file);
        (stem.to_string(), dir.to_string())
    });
    let mut slug = crate::layerid::slugify(&name, 24);
    if slug.is_empty() {
        slug = "port".into();
    }
    let root = root.trim_end_matches('\\').to_ascii_lowercase();
    let hash8 = hex::encode(Sha256::digest(root.as_bytes()))[..8].to_string();
    PortId { slug, hash8 }
}

/// The [`PortId`] of a build whose settings are compiled in (`[upscaling] fixed_by_build`:
/// Arbor-mix's locked releases, `Arbor-mix-fps-v1.0.1.exe` and `Arbor-mix-pw-v1.0.1.exe` side by
/// side in one folder): one per exe, not per port folder (1.0.16). Each build makes its own
/// pipelines and keeps its own preload mark, so two of them never share a cache or a home. Its
/// slug is the exe's name, its hash the first 8 hex digits of the SHA-256 of the exe's full path.
pub fn exe_port_id(exe_path: &str) -> PortId {
    let p = norm(exe_path).trim_end_matches('\\').to_ascii_lowercase();
    let file = p.rsplit_once('\\').map(|(_, f)| f).unwrap_or(p.as_str());
    let stem = file.rsplit_once('.').map(|(a, _)| a).unwrap_or(file);
    let mut slug = crate::layerid::slugify(stem, 24);
    if slug.is_empty() {
        slug = "port".into();
    }
    PortId { slug, hash8: hex::encode(Sha256::digest(p.as_bytes()))[..8].to_string() }
}

/// For a per-exe build ([`exe_port_id`]) with no folders of its own yet: the folders its port's
/// builds shared before (`shared_key`, the port folder's entry), when their cache was warmed by
/// this very exe (`stamp_sha256`: the cache stamp's `layer_exe_sha256`) and no other build has
/// claimed them. The entry it leaves says who took them, so the other builds get new folders.
/// Nothing is moved. None: new folders as usual ([`choose`]).
pub fn claim_shared(map: &Value, profile: &str, id: &PortId, shared: &PortId, sha256: Option<&str>, stamp_sha256: Option<&str>, now_utc: &str)
    -> Option<Choice> {
    let (key, shared_key) = (map_key(profile, id), map_key(profile, shared));
    if map["ports"].get(&key).is_some() || key == shared_key {
        return None;
    }
    let e = map["ports"].get(&shared_key)?;
    if e.get("claimed_by").is_some_and(|c| !c.is_null()) {
        return None;
    }
    let (c, h) = (e["cache"].as_str()?, e["home"].as_str()?);
    let (Some(a), Some(b)) = (sha256, stamp_sha256) else { return None };
    if !a.eq_ignore_ascii_case(b) {
        return None;
    }
    let why = format!("kept the folders its port's builds shared before each build had its own ({c}): their cache was warmed by this build");
    let mut map = map.clone();
    map["ports"][&shared_key]["claimed_by"] = json!(key);
    map["ports"][&key] = json!({"profile": profile, "port": id.slug, "cache": c, "home": h, "how": "claimed", "why": why, "since_utc": now_utc});
    Some(Choice { cache: c.into(), home: h.into(), how: "claimed".into(), why, map: Some(map) })
}

/// The map's key for a port build: `<profile>/<port>-<hash>`.
pub fn map_key(profile: &str, id: &PortId) -> String {
    format!("{profile}/{}", id.key())
}

/// The new folder names of a port: `<scenario>-<profile>-<port>-<hash>` and
/// `home-<profile>-<port>-<hash>` (`-<port>` left out when it is the profile's own name:
/// `standard-darner-1a2b3c4d`).
pub fn new_names(scenario: &str, profile: &str, id: &PortId) -> (String, String) {
    let tail = if id.slug == profile { id.hash8.clone() } else { id.key() };
    (format!("{scenario}-{profile}-{tail}"), format!("home-{profile}-{tail}"))
}

/// The folders every port of a profile shared before ports had their own.
pub fn legacy_names(scenario: &str, profile: &str) -> (String, String) {
    let cache = if profile == REFERENCE_PROFILE { scenario.to_string() } else { format!("{scenario}-{profile}") };
    (cache, format!("home-{profile}"))
}

/// The earliest run made with a profile (its run folder's name and the port exe's SHA-256), the
/// evidence of whose the profile's legacy folders are.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FirstRun {
    pub folder: String,
    pub exe_sha256: Option<String>,
}

/// The port part of a run folder's name: what follows `YYYYMMDD-HHMMSS-`.
fn run_rest(folder: &str) -> &str {
    folder.get(16..).unwrap_or("")
}

/// Whether the port (`slug`, exe `sha256`) is the one the legacy folders were made with: the
/// earliest run of the profile was made with this very exe, or its folder name starts with the
/// port's name (`20261204-192029-kilo-nvidia-landing13-...` for `kilo-nvidia`). With no run of
/// the profile at all, the first port to come keeps them (nothing says another made them).
pub fn owns_legacy(first: Option<&FirstRun>, slug: &str, sha256: Option<&str>) -> (bool, String) {
    let Some(f) = first else {
        return (true, "no earlier run of this profile: the first port to use them keeps them".into());
    };
    if let (Some(a), Some(b)) = (f.exe_sha256.as_deref(), sha256) {
        if a.eq_ignore_ascii_case(b) {
            return (true, format!("the earliest run of this profile ({}) used this very port exe", f.folder));
        }
    }
    let rest = run_rest(&f.folder).to_ascii_lowercase();
    if !slug.is_empty() && (rest == slug || rest.starts_with(&format!("{slug}-"))) {
        return (true, format!("the earliest run of this profile ({}) was made with this port", f.folder));
    }
    (false, format!("the earliest run of this profile ({}) was made with another port", f.folder))
}

/// What the cache root holds for a decision: the map, whether the legacy folders exist, and the
/// earliest run of the profile (read only when needed: [`needs_first_run`]).
pub struct Facts<'a> {
    pub map: &'a Value,
    pub legacy_cache_exists: bool,
    pub legacy_home_exists: bool,
    pub first_run: Option<FirstRun>,
}

/// The folders chosen for a port build, how, and the map to write when it changed.
#[derive(Debug, Clone, PartialEq)]
pub struct Choice {
    pub cache: String,
    pub home: String,
    /// "mapped" (an earlier decision), "legacy" (the profile's old folders, kept by this port),
    /// "new" (folders of its own)
    pub how: String,
    pub why: String,
    pub map: Option<Value>,
}

fn entries(map: &Value) -> impl Iterator<Item = (&String, &Value)> {
    map["ports"].as_object().into_iter().flatten()
}

/// Whether a decision needs the earliest run of the profile (the legacy folders exist and no
/// port holds them yet, and the map has no entry for this port).
pub fn needs_first_run(map: &Value, key: &str, legacy_cache: &str, legacy_cache_exists: bool, legacy_home_exists: bool) -> bool {
    map["ports"].get(key).is_none() && (legacy_cache_exists || legacy_home_exists)
        && !entries(map).any(|(_, e)| e["cache"].as_str() == Some(legacy_cache))
}

/// The folders for a port build (profile, [`PortId`], exe SHA-256): its map entry; else the
/// profile's legacy folders when they exist, nobody holds them and this port made them
/// ([`owns_legacy`]); else new ones. `now_utc` stamps a new entry.
pub fn choose(scenario: &str, profile: &str, id: &PortId, sha256: Option<&str>, facts: &Facts, now_utc: &str) -> Choice {
    let key = map_key(profile, id);
    if let Some(e) = facts.map["ports"].get(&key) {
        if let (Some(c), Some(h)) = (e["cache"].as_str(), e["home"].as_str()) {
            return Choice { cache: c.into(), home: h.into(), how: "mapped".into(),
                            why: e["why"].as_str().unwrap_or("chosen earlier").into(), map: None };
        }
    }
    let (lc, lh) = legacy_names(scenario, profile);
    let held = entries(facts.map).any(|(_, e)| e["cache"].as_str() == Some(lc.as_str()) || e["home"].as_str() == Some(lh.as_str()));
    let (cache, home, how, why) = if (facts.legacy_cache_exists || facts.legacy_home_exists) && !held {
        let (mine, why) = owns_legacy(facts.first_run.as_ref(), &id.slug, sha256);
        if mine {
            (lc, lh, "legacy", format!("kept the folders this profile used before each port had its own: {why}"))
        } else {
            let (c, h) = new_names(scenario, profile, id);
            (c, h, "new", format!("folders of its own ({lc} and {lh} stay with the port that made them: {why})"))
        }
    } else {
        let (c, h) = new_names(scenario, profile, id);
        let why = if held { format!("folders of its own ({lc} and {lh} are another port's)") } else { "folders of its own".into() };
        (c, h, "new", why)
    };
    let mut map = facts.map.clone();
    if !map.is_object() {
        map = json!({});
    }
    map["schema"] = json!(MAP_SCHEMA);
    if !map["ports"].is_object() {
        map["ports"] = json!({});
    }
    map["ports"][&key] = json!({"profile": profile, "port": id.slug, "cache": cache, "home": home, "how": how, "why": why, "since_utc": now_utc});
    Choice { cache, home, how: how.into(), why, map: Some(map) }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KILO: &str = r"E:\ports\kilo-nvidia\target\release\victory.exe";
    const ARBOR_FPS: &str = r"C:\Users\Alex\AppData\Local\GTAVI-owner-layers\arbor\target\release\victory-fps.exe";
    const ARBOR_PLAIN: &str = r"C:\Users\Alex\AppData\Local\GTAVI-owner-layers\arbor\target\release\victory-plain.exe";

    #[test]
    fn the_port_folder_names_the_port() {
        assert_eq!(port_root(KILO).unwrap().0, "kilo-nvidia");
        assert_eq!(port_root(ARBOR_FPS).unwrap(), ("arbor".into(), r"C:\Users\Alex\AppData\Local\GTAVI-owner-layers\arbor".into()));
        // a checkout's src folder, the Leonida lineage's d3d12 and target\<profile>
        assert_eq!(port_root(r"C:\Users\Alex\AppData\Local\GTAVI-owner-layers\mandy\src\d3d12\target\release\leonida.exe").unwrap().0, "mandy");
        assert_eq!(port_root(r"C:\Users\Alex\AppData\Local\GTAVI-owner-layers\hitman-v7\src\target\release\victory.exe").unwrap().0, "hitman-v7");
        // a version folder is skipped; a release folder gives its name without the version
        assert_eq!(port_root(r"E:\ports\Darner\v2026.12.03.02\darner.exe").unwrap(), ("Darner".into(), r"E:\ports\Darner".into()));
        assert_eq!(port_root(r"E:\dl\jaxe-amd-v2026.12.03.1\jaxe.exe").unwrap().0, "jaxe-amd");
        // the user's own folder never names a port
        assert_eq!(port_root(r"C:\Users\Alex\victory.exe"), None);
        assert_eq!(port_id(r"C:\Users\Alex\victory.exe").slug, "victory");
    }

    #[test]
    fn builds_in_one_folder_share_an_id_and_two_folders_never_do() {
        let a = port_id(ARBOR_FPS);
        assert_eq!(a, port_id(ARBOR_PLAIN));
        assert_eq!(a.slug, "arbor");
        assert_eq!(a.hash8.len(), 8);
        // the case of the path and its separators do not matter
        assert_eq!(a, port_id(&ARBOR_FPS.to_uppercase().replace('\\', "/").replace("VICTORY-FPS.EXE", "victory.exe")));
        let k = port_id(KILO);
        assert_eq!(k.slug, "kilo-nvidia");
        assert_ne!(k.hash8, a.hash8);
        // same folder name elsewhere: same slug, another hash
        let other = port_id(r"E:\other\kilo-nvidia\target\release\victory.exe");
        assert_eq!(other.slug, "kilo-nvidia");
        assert_ne!(other.hash8, k.hash8);
        // the user's name never reaches the key
        assert!(!a.key().contains("alex"));
    }

    #[test]
    fn folder_names() {
        let k = PortId { slug: "kilo-nvidia".into(), hash8: "1a2b3c4d".into() };
        assert_eq!(new_names("standard", "victory", &k), ("standard-victory-kilo-nvidia-1a2b3c4d".into(), "home-victory-kilo-nvidia-1a2b3c4d".into()));
        let d = PortId { slug: "darner".into(), hash8: "0f0f0f0f".into() };
        assert_eq!(new_names("standard", "darner", &d), ("standard-darner-0f0f0f0f".into(), "home-darner-0f0f0f0f".into()));
        assert_eq!(legacy_names("standard", "victory"), ("standard".into(), "home-victory".into()));
        assert_eq!(legacy_names("standard", "hitman-v7"), ("standard-hitman-v7".into(), "home-hitman-v7".into()));
        assert_eq!(map_key("victory-locked", &k), "victory-locked/kilo-nvidia-1a2b3c4d");
    }

    /// 1.0.16: Arbor-mix's fps and pw release exes sit in one folder; with one id per port folder
    /// they shared one cache and one home (check-1015, 2026-12-05: the fps build's plan read the pw
    /// build's cache as stale). Each locked exe gets its own; the build that warmed the shared
    /// folders keeps them.
    #[test]
    fn locked_builds_side_by_side_get_folders_of_their_own_and_the_warmer_keeps_the_shared_ones() {
        let dir = r"C:\Users\Alex\AppData\Local\GTAVI-owner-layers\arbor\builds\v1.0.1\";
        let (fps, pw) = (format!("{dir}Arbor-mix-fps-v1.0.1.exe"), format!("{dir}Arbor-mix-pw-v1.0.1.exe"));
        assert_eq!(port_id(&fps), port_id(&pw), "one id per port folder: shared before 1.0.16");
        let (f, p) = (exe_port_id(&fps), exe_port_id(&pw));
        assert_ne!(f, p);
        assert_eq!((f.slug.as_str(), p.slug.as_str()), ("arbor-mix-fps-v1-0-1", "arbor-mix-pw-v1-0-1"));
        assert_eq!(f, exe_port_id(&fps.to_uppercase().replace('\\', "/")));
        assert!(!f.key().contains("alex"));
        let shared = port_id(&pw);
        let sk = map_key("victory-locked", &shared);
        let map = json!({"schema": MAP_SCHEMA, "ports": {sk.clone(): {"profile": "victory-locked", "port": "arbor",
            "cache": format!("standard-victory-locked-{}", shared.key()), "home": format!("home-victory-locked-{}", shared.key()), "how": "new"}}});
        // the fps build comes first: the cache was warmed by the pw build, not by it
        assert_eq!(claim_shared(&map, "victory-locked", &f, &shared, Some("2bfc5c69"), Some("f5cd8d0d"), "t"), None);
        // the pw build keeps them; the shared entry says so
        let c = claim_shared(&map, "victory-locked", &p, &shared, Some("F5CD8D0D"), Some("f5cd8d0d"), "t").unwrap();
        assert_eq!((c.cache, c.how.as_str()), (format!("standard-victory-locked-{}", shared.key()), "claimed"));
        let m = c.map.unwrap();
        assert_eq!(m["ports"][&sk]["claimed_by"], map_key("victory-locked", &p));
        // then the fps build: the shared folders are taken, new ones of its own
        assert_eq!(claim_shared(&m, "victory-locked", &f, &shared, Some("2bfc5c69"), Some("f5cd8d0d"), "t"), None);
        let n = choose("standard", "victory-locked", &f, Some("2bfc5c69"), &facts(&m, false, None), "t");
        assert_eq!((n.cache.as_str(), n.how.as_str()), (format!("standard-victory-locked-{}", f.key()).as_str(), "new"));
        // no stamp (never warmed): nobody claims, each gets its own
        assert_eq!(claim_shared(&map, "victory-locked", &p, &shared, Some("f5cd8d0d"), None, "t"), None);
    }

    fn first(folder: &str, sha: &str) -> FirstRun {
        FirstRun { folder: folder.into(), exe_sha256: Some(sha.into()) }
    }

    #[test]
    fn the_legacy_folders_stay_with_the_port_of_the_earliest_run() {
        let kilo_run = first("20261204-192029-kilo-nvidia-landing13-standard-portwatch", "2899fece");
        // by the exe, by the port's name (a new build of it), never another port
        assert!(owns_legacy(Some(&kilo_run), "whatever", Some("2899FECE")).0);
        assert!(owns_legacy(Some(&kilo_run), "kilo-nvidia", Some("aaaa")).0);
        assert!(!owns_legacy(Some(&kilo_run), "arbor", Some("f66cd932")).0);
        assert!(!owns_legacy(Some(&kilo_run), "nvidia", None).0);
        // no run of the profile: the first port to come keeps them
        assert!(owns_legacy(None, "arbor", None).0);
    }

    fn facts(map: &Value, cache: bool, first_run: Option<FirstRun>) -> Facts<'_> {
        Facts { map, legacy_cache_exists: cache, legacy_home_exists: cache, first_run }
    }

    #[test]
    fn kilo_keeps_standard_and_arbor_gets_its_own_whatever_comes_first() {
        let kilo = port_id(KILO);
        let arbor = port_id(ARBOR_PLAIN);
        let run = first("20261204-192029-kilo-nvidia-landing13-standard-portwatch", "2899fece");
        // Arbor's plain build first (it stamped the shared cache last: the stamp is not evidence)
        let empty = json!({});
        let a = choose("standard", "victory", &arbor, Some("f66cd932"), &facts(&empty, true, Some(run.clone())), "t1");
        assert_eq!((a.cache.as_str(), a.home.as_str(), a.how.as_str()),
                   (format!("standard-victory-arbor-{}", arbor.hash8).as_str(), format!("home-victory-arbor-{}", arbor.hash8).as_str(), "new"));
        assert!(a.why.contains("stay with the port that made them"), "{}", a.why);
        let map = a.map.unwrap();
        assert!(needs_first_run(&map, &map_key("victory", &kilo), "standard", true, true));
        // then kilo-nvidia, rebuilt since (another exe): it keeps standard and home-victory
        let k = choose("standard", "victory", &kilo, Some("0123abcd"), &facts(&map, true, Some(run.clone())), "t2");
        assert_eq!((k.cache.as_str(), k.home.as_str(), k.how.as_str()), ("standard", "home-victory", "legacy"));
        let map = k.map.unwrap();
        assert_eq!(map["schema"], MAP_SCHEMA);
        assert_eq!(map["ports"][map_key("victory", &kilo)]["cache"], "standard");
        // both are mapped from now on, with no run needed
        assert!(!needs_first_run(&map, &map_key("victory", &kilo), "standard", true, true));
        let again = choose("standard", "victory", &arbor, None, &facts(&map, true, None), "t3");
        assert_eq!((again.how.as_str(), again.map.is_none()), ("mapped", true));
        assert_eq!(again.cache, a.cache);
        // a third victory port finds the legacy folders held: its own, with no run read
        let third = port_id(r"E:\VIctory-NVIDIA\victory.exe");
        assert!(!needs_first_run(&map, &map_key("victory", &third), "standard", true, true));
        let t = choose("standard", "victory", &third, None, &facts(&map, true, None), "t4");
        assert_eq!(t.how, "new");
        assert!(t.why.contains("are another port's"), "{}", t.why);
    }

    #[test]
    fn each_other_profile_keeps_its_folders_and_a_fresh_cache_root_gets_new_ones() {
        let darner = port_id(r"C:\Users\Alex\AppData\Local\GTAVI-owner-layers\darner\target\release\darner.exe");
        let empty = json!({});
        let run = first("20261204-102359-darner-standard-portwatch-warmup", "51156bb2");
        let d = choose("standard", "darner", &darner, Some("51156bb2"), &facts(&empty, true, Some(run)), "t");
        assert_eq!((d.cache.as_str(), d.home.as_str(), d.how.as_str()), ("standard-darner", "home-darner", "legacy"));
        // Arbor's locked build: its folders came with its profile today
        let arbor = port_id(ARBOR_FPS);
        let run = first("20261205-060042-arbor-standard-portwatch", "e56f85a0");
        let l = choose("standard", "victory-locked", &arbor, Some("e56f85a0"), &facts(&empty, true, Some(run)), "t");
        assert_eq!((l.cache.as_str(), l.home.as_str()), ("standard-victory-locked", "home-victory-locked"));
        // nothing there yet: new folders, never the legacy names
        let n = choose("standard", "darner", &darner, None, &facts(&empty, false, None), "t");
        assert_eq!(n.cache, format!("standard-darner-{}", darner.hash8));
        assert_eq!(n.how, "new");
    }
}

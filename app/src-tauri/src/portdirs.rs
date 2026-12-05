// SPDX-License-Identifier: GPL-3.0-or-later
//! The cache and home folders of a port build under the cache root (docs/DESIGN.md, "Cache and
//! home per port"): bench-core's `portdirs` decides, this reads the facts (the map, the legacy
//! folders, the earliest run of the profile) and writes the map. Folders are never moved, renamed
//! or deleted here.

use bench_core::{layers, portdirs};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// One reader-writer of the map at a time (the launcher's check and a run may resolve together).
static MAP_LOCK: Mutex<()> = Mutex::new(());

/// A port build's folders and how they were chosen.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct PortDirs {
    pub cache: PathBuf,
    pub home: PathBuf,
    /// "mapped", "legacy", "new" (bench_core::portdirs::Choice), or "no port exe"
    pub how: String,
    pub why: String,
    /// the map's key (`<profile>/<port>-<hash>`), empty without a port exe
    pub port: String,
}

impl PortDirs {
    /// The folder names (for the in-use list and the event).
    pub fn names(&self) -> (String, String) {
        let n = |p: &Path| p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        (n(&self.cache), n(&self.home))
    }

    /// The run's event: which folders, why.
    pub fn event(&self) -> Value {
        let (c, h) = self.names();
        json!({"event": "cache-folders", "port": self.port, "cache": c, "home": h, "how": self.how, "why": self.why})
    }
}

fn read_map(croot: &Path) -> Value {
    std::fs::read_to_string(croot.join(portdirs::MAP_FILE)).ok()
        .and_then(|t| serde_json::from_str::<Value>(crate::real::strip_bom(&t)).ok())
        .filter(|v| v.is_object())
        .unwrap_or_else(|| json!({}))
}

fn write_map(croot: &Path, map: &Value) -> std::io::Result<()> {
    std::fs::create_dir_all(croot)?;
    let tmp = croot.join(format!("{}.tmp", portdirs::MAP_FILE));
    std::fs::write(&tmp, serde_json::to_string_pretty(map).unwrap_or_default() + "\n")?;
    std::fs::rename(&tmp, croot.join(portdirs::MAP_FILE))
}

/// The earliest run in `out_root` made with `profile` (run folders `YYYYMMDD-HHMMSS-...`, oldest
/// first; their `data/run.json`, or `run.json` for older ones, read until one matches).
pub(crate) fn first_run(out_root: &Path, profile: &str) -> Option<portdirs::FirstRun> {
    let mut names: Vec<String> = std::fs::read_dir(out_root).ok()?.flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| bench_core::retention::run_started(n).is_some())
        .collect();
    names.sort();
    for n in names {
        let dir = out_root.join(&n);
        let Some(f) = [dir.join("data").join("run.json"), dir.join("run.json")].into_iter()
            .find(|p| p.metadata().is_ok_and(|m| m.is_file() && m.len() < (64 << 20))) else { continue };
        let Some(v) = std::fs::read_to_string(&f).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok()) else { continue };
        if v.pointer("/layer/profile").and_then(|p| p.as_str()) != Some(profile) {
            continue;
        }
        let sha = v.pointer("/provenance/layer_exe_sha256").or(v.pointer("/layer/version/exe_sha256"))
            .and_then(|s| s.as_str()).filter(|s| !s.is_empty()).map(String::from);
        return Some(portdirs::FirstRun { folder: n, exe_sha256: sha });
    }
    None
}

/// The folders of `profile`'s port build `layer_exe` (see the module): the map's entry, the
/// profile's legacy folders for the port that made them, else its own. `write`: the decision is
/// written to the map once (a run's start only); a plan, the launcher's cache check or its
/// warnings only read (the same facts give the same decision, and nothing is created). Without a
/// port exe: the profile's legacy folders (nothing is written).
pub(crate) fn resolve(croot: &Path, out_root: &Path, scenario: &str, profile: &layers::Profile, layer_exe: Option<&Path>, write: bool) -> PortDirs {
    let (lc, lh) = portdirs::legacy_names(scenario, &profile.id);
    let Some(exe) = layer_exe else {
        return PortDirs { cache: croot.join(lc), home: croot.join(lh), how: "no port exe".into(),
                          why: "no port executable: the profile's own folders".into(), port: String::new() };
    };
    // 1.0.16: a build with its settings compiled in gets folders per exe (two locked releases side
    // by side in one folder shared one cache and one home before)
    let per_exe = bench_core::portwatch::fixed_by_build(profile);
    let shared = portdirs::port_id(&exe.to_string_lossy());
    let id = if per_exe { portdirs::exe_port_id(&exe.to_string_lossy()) } else { shared.clone() };
    let sha = bench_win::clues::sha256_file_cached(exe);
    let _g = MAP_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let map = read_map(croot);
    let key = portdirs::map_key(&profile.id, &id);
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0);
    let now = bench_core::report::utc(Some(secs)).as_str().unwrap_or_default().to_string();
    if per_exe {
        // the shared folders stay with the build that warmed them (its cache stamp's exe)
        let stamp_sha = map["ports"][portdirs::map_key(&profile.id, &shared)]["cache"].as_str()
            .and_then(|c| bench_win::shadercache::read_stamp(&croot.join(c)))
            .and_then(|s| s["layer_exe_sha256"].as_str().map(String::from));
        if let Some(c) = portdirs::claim_shared(&map, &profile.id, &id, &shared, sha.as_deref(), stamp_sha.as_deref(), &now) {
            if let Some(m) = c.map.as_ref().filter(|_| write) {
                let _ = write_map(croot, m);
            }
            return PortDirs { cache: croot.join(&c.cache), home: croot.join(&c.home), how: c.how, why: c.why, port: key };
        }
    }
    let (lce, lhe) = (croot.join(&lc).is_dir(), croot.join(&lh).is_dir());
    let first = if portdirs::needs_first_run(&map, &key, &lc, lce, lhe) { first_run(out_root, &profile.id) } else { None };
    let facts = portdirs::Facts { map: &map, legacy_cache_exists: lce, legacy_home_exists: lhe, first_run: first };
    let c = portdirs::choose(scenario, &profile.id, &id, sha.as_deref(), &facts, &now);
    if let Some(m) = c.map.as_ref().filter(|_| write) {
        // a map that cannot be written: the same decision is made again next time (same facts)
        let _ = write_map(croot, m);
    }
    PortDirs { cache: croot.join(&c.cache), home: croot.join(&c.home), how: c.how, why: c.why, port: key }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn profile(id: &str) -> layers::Profile {
        layers::get_profile(id, &bench_core::Source::embedded()).unwrap_or_else(|_| panic!("profile {id}"))
    }

    fn run(out: &Path, folder: &str, profile: &str, sha: &str) {
        let d = out.join(folder).join("data");
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("run.json"), json!({"layer": {"profile": profile}, "provenance": {"layer_exe_sha256": sha}}).to_string()).unwrap();
    }

    fn exe(root: &Path, rel: &str, bytes: &[u8]) -> PathBuf {
        let p = root.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, bytes).unwrap();
        p
    }

    fn sha(p: &Path) -> String {
        bench_win::clues::sha256_file(p).unwrap()
    }

    /// The owner's cache root of 2026-12-05 (names only; a temp copy): kilo-nvidia's and Arbor's
    /// files mixed in `standard`/`home-victory`, one pair per other profile.
    fn owner_like(d: &Path) -> (PathBuf, PathBuf) {
        let out = d.join("GTAVI-Bench");
        let croot = out.join("cache");
        for f in ["standard", "home-victory", "standard-darner", "home-darner", "standard-hitman-v7", "home-hitman-v7",
                  "standard-leonida", "home-leonida", "standard-longroad", "home-longroad", "standard-revictory", "home-revictory",
                  "standard-victory-locked", "home-victory-locked"] {
            std::fs::create_dir_all(croot.join(f)).unwrap();
        }
        std::fs::write(croot.join("standard").join("keep.bin"), b"kilo").unwrap();
        (out, croot)
    }

    #[test]
    fn existing_folders_go_to_the_ports_that_made_them_and_nothing_moves() {
        let d = tempfile::tempdir().unwrap();
        let (out, croot) = owner_like(d.path());
        let layers_root = d.path().join("layers");
        let kilo = exe(&layers_root, r"kilo-nvidia\target\release\victory.exe", b"kilo landing14");
        let plain = exe(&layers_root, r"arbor\target\release\victory-plain.exe", b"arbor plain");
        let fps = exe(&layers_root, r"arbor\target\release\victory-fps.exe", b"arbor fps");
        let darner = exe(&layers_root, r"darner\target\release\darner.exe", b"darner");
        // the runs: kilo-nvidia's first (another build of it), Arbor's fps build first as victory, then as victory-locked
        run(&out, "20261204-133137-kilo-nvidia-landing13-standard-portwatch-warmup", "victory", "2899fece");
        run(&out, "20261204-102359-darner-standard-portwatch-warmup", "darner", &sha(&darner));
        run(&out, "20261205-012222-arbor-standard-portwatch", "victory", &sha(&fps));
        run(&out, "20261205-060042-arbor-standard-portwatch", "victory-locked", &sha(&fps));
        // Arbor's plain build first: folders of its own
        let a = resolve(&croot, &out, "standard", &profile("victory"), Some(&plain), true);
        let id = portdirs::port_id(&plain.to_string_lossy());
        assert_eq!(a.names(), (format!("standard-victory-arbor-{}", id.hash8), format!("home-victory-arbor-{}", id.hash8)));
        assert_eq!(a.how, "new");
        assert!(!a.cache.exists(), "resolving makes no folder");
        // kilo-nvidia keeps standard and home-victory, untouched
        let k = resolve(&croot, &out, "standard", &profile("victory"), Some(&kilo), true);
        assert_eq!((k.names(), k.how.as_str()), (("standard".into(), "home-victory".into()), "legacy"));
        assert_eq!(std::fs::read(croot.join("standard").join("keep.bin")).unwrap(), b"kilo");
        // Arbor's locked build keeps the victory-locked pair, Darner its own
        let l = resolve(&croot, &out, "standard", &profile("victory-locked"), Some(&fps), true);
        assert_eq!((l.names(), l.how.as_str()), (("standard-victory-locked".into(), "home-victory-locked".into()), "legacy"));
        let dn = resolve(&croot, &out, "standard", &profile("darner"), Some(&darner), true);
        assert_eq!(dn.names(), ("standard-darner".into(), "home-darner".into()));
        // written once: the next time it is the map's, with the same folders
        let map = read_map(&croot);
        assert_eq!(map["schema"], portdirs::MAP_SCHEMA);
        assert_eq!(map["ports"].as_object().unwrap().len(), 4);
        let k2 = resolve(&croot, &out, "standard", &profile("victory"), Some(&kilo), true);
        assert_eq!((&k2.cache, k2.how.as_str()), (&k.cache, "mapped"));
        let e = k2.event();
        assert_eq!((e["event"].as_str(), e["cache"].as_str(), e["home"].as_str()), (Some("cache-folders"), Some("standard"), Some("home-victory")));
        // the map holds no path and no user name
        let text = std::fs::read_to_string(croot.join(portdirs::MAP_FILE)).unwrap();
        assert!(!text.contains(":\\\\") && !text.contains("layers"), "{text}");
        // every folder is still there
        for f in ["standard", "home-victory", "standard-darner", "standard-victory-locked"] {
            assert!(croot.join(f).is_dir(), "{f}");
        }
    }

    #[test]
    fn a_fresh_cache_root_gives_every_port_its_own_and_no_exe_the_profiles() {
        let d = tempfile::tempdir().unwrap();
        let out = d.path().join("out");
        let croot = out.join("cache");
        let a = exe(d.path(), r"a\VIctory-NVIDIA\victory.exe", b"a");
        let b = exe(d.path(), r"b\Arbor-mix\victory.exe", b"b");
        let ra = resolve(&croot, &out, "standard", &profile("victory"), Some(&a), true);
        let rb = resolve(&croot, &out, "standard", &profile("victory"), Some(&b), true);
        assert_ne!(ra.cache, rb.cache);
        assert_ne!(ra.home, rb.home);
        assert!(ra.names().0.starts_with("standard-victory-victory-nvidia-"), "{:?}", ra.names());
        let none = resolve(&croot, &out, "standard", &profile("victory"), None, true);
        assert_eq!(none.names(), ("standard".into(), "home-victory".into()));
    }

    /// 1.0.16: two locked releases in one folder; the pw build warmed the folders they shared.
    #[test]
    fn two_locked_builds_in_one_folder_never_share_and_the_warmer_keeps_its_cache() {
        let d = tempfile::tempdir().unwrap();
        let out = d.path().join("out");
        let croot = out.join("cache");
        let fps = exe(d.path(), r"arbor\builds\v1.0.1\Arbor-mix-fps-v1.0.1.exe", b"fps");
        let pw = exe(d.path(), r"arbor\builds\v1.0.1\Arbor-mix-pw-v1.0.1.exe", b"pw");
        // 1.0.15's map: one entry for the port folder, its cache stamped by the pw build
        let shared = portdirs::port_id(&pw.to_string_lossy());
        let (sc, sh) = (format!("standard-victory-locked-{}", shared.key()), format!("home-victory-locked-{}", shared.key()));
        std::fs::create_dir_all(croot.join(&sc)).unwrap();
        bench_win::shadercache::write_stamp(&croot.join(&sc), &json!({"layer_exe_sha256": sha(&pw), "settings_key": "x"})).unwrap();
        write_map(&croot, &json!({"schema": portdirs::MAP_SCHEMA, "ports": {portdirs::map_key("victory-locked", &shared):
            {"profile": "victory-locked", "port": shared.slug, "cache": sc, "home": sh, "how": "new"}}})).unwrap();
        let lp = profile("victory-locked");
        let f = resolve(&croot, &out, "standard", &lp, Some(&fps), true);
        let p = resolve(&croot, &out, "standard", &lp, Some(&pw), true);
        assert_eq!((p.names(), p.how.as_str()), ((sc.clone(), sh.clone()), "claimed"));
        assert_ne!(f.cache, p.cache);
        assert_ne!(f.home, p.home);
        assert_eq!(f.how, "new");
        assert!(f.names().0.starts_with("standard-victory-locked-arbor-mix-fps-v1-0-1-"), "{:?}", f.names());
        // mapped from now on
        assert_eq!(resolve(&croot, &out, "standard", &lp, Some(&pw), true).how, "mapped");
        assert_eq!(resolve(&croot, &out, "standard", &lp, Some(&fps), true).cache, f.cache);
        // a profile whose settings are not compiled in keeps one pair per port folder
        let a = resolve(&croot, &out, "standard", &profile("victory"), Some(&fps), true);
        let b = resolve(&croot, &out, "standard", &profile("victory"), Some(&pw), true);
        assert_eq!(a.cache, b.cache);
    }

    /// A plan, the launcher's cache check and its warnings only read: no map, no cache root made;
    /// the run's start then makes the same decision and writes it.
    #[test]
    fn resolving_for_a_plan_writes_nothing() {
        let d = tempfile::tempdir().unwrap();
        let out = d.path().join("out");
        let croot = out.join("cache");
        let a = exe(d.path(), r"a\VIctory-NVIDIA\victory.exe", b"a");
        let plan = resolve(&croot, &out, "standard", &profile("victory"), Some(&a), false);
        assert!(!croot.exists(), "a plan made the cache root");
        let run = resolve(&croot, &out, "standard", &profile("victory"), Some(&a), true);
        assert_eq!((plan.cache, plan.home), (run.cache.clone(), run.home.clone()));
        assert!(croot.join(portdirs::MAP_FILE).is_file());
    }

    #[test]
    fn the_earliest_run_of_the_profile_is_found() {
        let d = tempfile::tempdir().unwrap();
        run(d.path(), "20261205-012222-arbor-standard-portwatch", "victory", "e5");
        run(d.path(), "20261204-192029-kilo-nvidia-landing13-standard-portwatch", "victory", "28");
        run(d.path(), "20261204-102359-darner-standard-portwatch-warmup", "darner", "51");
        std::fs::create_dir_all(d.path().join("20261204-090000-broken")).unwrap();
        std::fs::create_dir_all(d.path().join("cache")).unwrap();
        let f = first_run(d.path(), "victory").unwrap();
        assert_eq!((f.folder.as_str(), f.exe_sha256.as_deref()), ("20261204-192029-kilo-nvidia-landing13-standard-portwatch", Some("28")));
        assert_eq!(first_run(d.path(), "leonida"), None);
    }
}

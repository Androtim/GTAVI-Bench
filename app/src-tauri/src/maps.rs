// SPDX-License-Identifier: GPL-3.0-or-later
//! Camera maps shipped with the tool (`maps/` in the repository, embedded in the executable).
//!
//! A run needs a camera map made for the game build (the pin patches the title's camera publish at
//! the addresses the map names). `[camera] map` in config.toml always wins; without it the map
//! whose game build matches the game executable's SHA-256 is used (written to `<home>\maps\`, since
//! the camera code reads a file). An unknown game build has no map: the run is refused with
//! "No camera map for this game build".

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::SystemTime;

/// One shipped camera map.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BundledMap {
    /// File name under `maps/` (and `<home>\maps\`).
    pub file: &'static str,
    /// The game build it was made for (the map's own `game_build`).
    pub game_build: &'static str,
    /// SHA-256 of the game executables of that build (lower case).
    pub game_exe_sha256: &'static [&'static str],
    /// The map itself.
    pub json: &'static str,
}

/// Oldest first; [`newest`] is the last.
pub const BUNDLED: &[BundledMap] = &[BundledMap {
    file: "camera-map-1.0.2.1-worldfocus.json",
    game_build: "1.0.2.1",
    // game_scarlett_master.exe of v1.0.2.1 (F:\GTAVI-Game and D:\GTAVI\exe, hashed 2026-12-04)
    game_exe_sha256: &["e95020b2fa4a721db3df59fdecf75621730ac559d8835252f6c3b658d5a08993"],
    json: include_str!("../../../maps/camera-map-1.0.2.1-worldfocus.json"),
}];

/// The shipped map for a game executable's SHA-256, if any.
pub fn for_game_sha256(sha: &str) -> Option<&'static BundledMap> {
    let sha = sha.trim().to_ascii_lowercase();
    BUNDLED.iter().find(|m| m.game_exe_sha256.iter().any(|h| *h == sha))
}

/// The newest shipped map (used before the game folder is known).
pub fn newest() -> Option<&'static BundledMap> {
    BUNDLED.last()
}

/// The refusal for a game build without a shipped map.
pub fn no_map_message(sha: &str) -> String {
    let known: Vec<&str> = BUNDLED.iter().map(|m| m.game_build).collect();
    format!("No camera map for this game build (game executable SHA-256 {}…; the tool has maps for build {}). \
             Set [camera] map in config.toml to a camera map made for this build",
            &sha[..sha.len().min(12)], if known.is_empty() { "none".into() } else { known.join(", ") })
}

/// Write the map into `dir` (only when missing or different) and return its path.
pub fn materialize(m: &BundledMap, dir: &Path) -> std::io::Result<PathBuf> {
    let p = dir.join(m.file);
    if std::fs::read(&p).ok().as_deref() != Some(m.json.as_bytes()) {
        std::fs::create_dir_all(dir)?;
        let tmp = dir.join(format!("{}.tmp", m.file));
        std::fs::write(&tmp, m.json)?;
        std::fs::rename(&tmp, &p)?;
    }
    Ok(p)
}

/// SHA-256 of the game executable, remembered by path, size and modification time (the exe is
/// over 100 MB and the launcher asks on every layer or preset change).
pub fn game_exe_sha256(exe: &Path) -> Option<String> {
    static CACHE: OnceLock<Mutex<HashMap<(PathBuf, u64, Option<SystemTime>), String>>> = OnceLock::new();
    let meta = std::fs::metadata(exe).ok()?;
    let key = (exe.to_path_buf(), meta.len(), meta.modified().ok());
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(h) = cache.lock().unwrap().get(&key) {
        return Some(h.clone());
    }
    let h = bench_win::clues::sha256_file(exe)?.to_ascii_lowercase();
    cache.lock().unwrap().insert(key, h.clone());
    Some(h)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_bundled_map_loads_and_names_its_build() {
        let d = tempfile::tempdir().unwrap();
        for m in BUNDLED {
            let p = materialize(m, d.path()).unwrap();
            let map = bench_win::camera::CameraMap::load(&p).unwrap();
            assert_eq!(map.game_build, m.game_build, "{}", m.file);
            assert!(m.game_exe_sha256.iter().all(|h| h.len() == 64 && *h == h.to_ascii_lowercase()));
            // written again only when different
            assert_eq!(materialize(m, d.path()).unwrap(), p);
        }
    }

    #[test]
    fn a_map_is_picked_by_the_game_exe_hash() {
        let m = for_game_sha256("E95020B2FA4A721DB3DF59FDECF75621730AC559D8835252F6C3B658D5A08993").expect("1.0.2.1");
        assert_eq!(m.game_build, "1.0.2.1");
        assert!(for_game_sha256(&"0".repeat(64)).is_none());
        let why = no_map_message(&"ab".repeat(32));
        assert!(why.starts_with("No camera map for this game build (game executable SHA-256 abababababab…"), "{why}");
        assert!(why.contains("1.0.2.1"), "{why}");
    }
}

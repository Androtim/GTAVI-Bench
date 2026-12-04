// SPDX-License-Identifier: GPL-3.0-or-later
//! Which source commit a layer executable was built from (run.json `layer.version`).
//!
//! In order of trust:
//! 1. the executable's SHA-256 is a known build: a profile's `[[known_build]]` table (the owner's
//!    layer builds, recorded with their hashes) or a build-manifest folder (`<dir>/*/MANIFEST.md`
//!    with an exe hash and a source commit, as the project's permanent build archives have);
//! 2. the source tree's HEAD, when the executable was built after HEAD last moved;
//! 3. unknown (with the reason).

use regex::Regex;
use serde_json::{json, Map, Value};

/// One executable whose source commit is recorded somewhere.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KnownBuild {
    pub sha256: String,
    pub commit: String,
    /// where the pair comes from (a profile id, a manifest path)
    pub source: String,
    pub repo: Option<String>,
}

/// A profile's `[[known_build]]` entries (`sha256`, `commit`, optional `repo`, `note`).
pub fn profile_builds(profile_id: &str, data: &Value) -> Vec<KnownBuild> {
    data.get("known_build").and_then(|v| v.as_array()).into_iter().flatten().filter_map(|b| {
        let sha = b.get("sha256")?.as_str()?.trim().to_lowercase();
        let commit = b.get("commit")?.as_str()?.trim().to_lowercase();
        (is_hex(&sha, 64) && is_hex(&commit, 40)).then(|| KnownBuild {
            sha256: sha, commit, source: format!("adapter profile {profile_id}"),
            repo: b.get("repo").and_then(|r| r.as_str()).map(String::from),
        })
    }).collect()
}

fn is_hex(s: &str, n: usize) -> bool {
    s.len() == n && s.chars().all(|c| c.is_ascii_hexdigit())
}

/// The builds one manifest text records: its source commit (the first 40-hex value on a line that
/// names a commit) paired with every exe hash (a 64-hex value after the word `exe`). A manifest
/// without both gives nothing.
pub fn manifest_builds(text: &str, source: &str) -> Vec<KnownBuild> {
    let commit_rx = Regex::new(r"(?i)commit[^\n]*?\b([0-9a-f]{40})\b").unwrap();
    let exe_rx = Regex::new(r"(?i)\bexe\b[^0-9a-f\n]{0,40}([0-9a-f]{64})\b").unwrap();
    let Some(commit) = commit_rx.captures(text).map(|c| c[1].to_lowercase()) else { return vec![] };
    let mut out: Vec<KnownBuild> = vec![];
    for c in exe_rx.captures_iter(text) {
        let sha = c[1].to_lowercase();
        if !out.iter().any(|b| b.sha256 == sha) {
            out.push(KnownBuild { sha256: sha, commit: commit.clone(), source: source.to_string(), repo: None });
        }
    }
    out
}

/// run.json's `layer.version`: `{commit, how, source[, repo]}` when the commit is known,
/// otherwise `{commit: null, how: "unknown", reason}`. `detection_version` is the detection's
/// `version` record (its `source_tree` part).
pub fn layer_version(detection_version: &Value, exe_sha256: &str, known: &[KnownBuild]) -> Value {
    let sha = exe_sha256.trim().to_lowercase();
    if !sha.is_empty() {
        if let Some(b) = known.iter().find(|b| b.sha256 == sha) {
            let mut m = Map::new();
            m.insert("commit".into(), json!(b.commit));
            m.insert("how".into(), json!("known-build"));
            m.insert("source".into(), json!(b.source));
            if let Some(r) = &b.repo {
                m.insert("repo".into(), json!(r));
            }
            m.insert("exe_sha256".into(), json!(sha));
            return Value::Object(m);
        }
    }
    let st = detection_version.get("source_tree");
    let tree_commit = st.and_then(|s| s.get("commit")).and_then(|c| c.as_str()).filter(|c| !c.is_empty());
    let newer = st.and_then(|s| s.get("exe_newer_than_head")).and_then(|v| v.as_bool()).unwrap_or(false);
    let older = st.and_then(|s| s.get("exe_older_than_head")).and_then(|v| v.as_bool()).unwrap_or(false);
    match tree_commit {
        Some(c) if newer => json!({"commit": c, "how": "source-tree",
            "source": "the source tree's HEAD (the executable was built after HEAD last moved; uncommitted changes are not seen)",
            "exe_sha256": sha}),
        Some(c) => json!({"commit": null, "how": "unknown", "source_tree_commit": c, "exe_sha256": sha,
            "reason": if older { "the executable is older than the source tree's HEAD and its hash is not a known build" }
                      else { "the source tree's HEAD time is unknown and the executable's hash is not a known build" }}),
        None => json!({"commit": null, "how": "unknown", "exe_sha256": sha,
            "reason": "no source tree beside the executable and its hash is not a known build"}),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHA: &str = "2899fece2b797dfbaec95f2bb349725d14457b90531dbcf35d130bd862ac9d7e";
    const COMMIT: &str = "b52df860ce6feaca9d64e755444a19b13316b7fd";

    #[test]
    fn manifest_pairs_exe_hashes_with_the_source_commit() {
        let text = format!("# landing13 `b52df860` (exe `2899fece`)\n\n- **Source commit:** `{COMMIT}`, kilo-nvidia `master`.\n\
            - **Hashes:** exe `{SHA}` (21,617,664 B), pdb `{}` (70,111,232 B).\n", "8".repeat(64));
        let b = manifest_builds(&text, "m");
        assert_eq!(b, vec![KnownBuild { sha256: SHA.into(), commit: COMMIT.into(), source: "m".into(), repo: None }]);
        assert!(manifest_builds("exe `aaaa` no commit", "m").is_empty());
    }

    #[test]
    fn known_hash_first_then_a_newer_exe_trusts_the_tree() {
        let known = manifest_builds(&format!("Source commit: `{COMMIT}`\nexe `{SHA}`"), "landing13");
        let v = layer_version(&json!({"source_tree": {"commit": "c".repeat(40), "exe_older_than_head": true}}), &SHA.to_uppercase(), &known);
        assert_eq!((v["commit"].as_str(), v["how"].as_str()), (Some(COMMIT), Some("known-build")));
        let v = layer_version(&json!({"source_tree": {"commit": "c".repeat(40), "exe_newer_than_head": true}}), &"1".repeat(64), &known);
        assert_eq!((v["commit"].as_str(), v["how"].as_str()), (Some("c".repeat(40).as_str()), Some("source-tree")));
        let v = layer_version(&json!({"source_tree": {"commit": "c".repeat(40), "exe_older_than_head": true}}), &"1".repeat(64), &known);
        assert!(v["commit"].is_null() && v["reason"].as_str().unwrap().contains("older"));
        let v = layer_version(&json!({}), "", &[]);
        assert!(v["commit"].is_null());
    }

    #[test]
    fn profile_table() {
        let d = json!({"known_build": [{"sha256": SHA, "commit": COMMIT, "repo": "x"}, {"sha256": "bad", "commit": COMMIT}]});
        let b = profile_builds("darner", &d);
        assert_eq!(b.len(), 1);
        assert_eq!(b[0].repo.as_deref(), Some("x"));
    }
}

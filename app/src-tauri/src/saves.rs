// SPDX-License-Identifier: GPL-3.0-or-later
//! The benchmark saves bundled in the executable, each checked against `saves/<name>.sha256`:
//! `benchmark-save-v1.0` (the default: the original with its title renamed to "GTAVI-Bench save
//! v1.0" and every checksum recomputed, body unchanged) and `first` (the original, as a fallback).
//! A run copies one into its own run folder; the user's own saves are never touched.

use include_dir::{include_dir, Dir};
use std::path::Path;

static FIRST: Dir = include_dir!("$CARGO_MANIFEST_DIR/../../saves/first");
static V1_0: Dir = include_dir!("$CARGO_MANIFEST_DIR/../../saves/benchmark-save-v1.0");

/// The bundled saves' names (the default first).
pub const NAMES: &[&str] = &["benchmark-save-v1.0", "first"];

fn dir(name: &str) -> Option<&'static Dir<'static>> {
    match name {
        "first" => Some(&FIRST),
        "benchmark-save-v1.0" => Some(&V1_0),
        _ => None,
    }
}

fn collect<'a>(d: &'a Dir<'a>, out: &mut Vec<(String, &'a [u8])>) {
    for f in d.files() {
        out.push((f.path().to_string_lossy().replace('\\', "/"), f.contents()));
    }
    for sub in d.dirs() {
        collect(sub, out);
    }
}

/// (relative path with '/', bytes) of every bundled file of the save `name` (empty when unknown).
pub fn files(name: &str) -> Vec<(String, &'static [u8])> {
    let mut out = vec![];
    if let Some(d) = dir(name) {
        collect(d, &mut out);
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

/// Write the bundled save `name` into `dest` (created).
pub fn write_bundled(name: &str, dest: &Path) -> std::io::Result<usize> {
    if dir(name).is_none() {
        return Err(std::io::Error::new(std::io::ErrorKind::NotFound, format!("no bundled save {name:?} (bundled: {})", NAMES.join(", "))));
    }
    let fs = files(name);
    for (rel, data) in &fs {
        let p = dest.join(rel);
        if let Some(parent) = p.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(p, data)?;
    }
    Ok(fs.len())
}

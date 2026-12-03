// SPDX-License-Identifier: GPL-3.0-or-later
//! The benchmark save bundled in the executable (`saves/first`, checked against `saves/first.sha256`).
//! A run copies it into its own run folder; the user's own saves are never touched.

use include_dir::{include_dir, Dir};
use std::path::Path;

static FIRST: Dir = include_dir!("$CARGO_MANIFEST_DIR/../../saves/first");

fn collect<'a>(d: &'a Dir<'a>, out: &mut Vec<(String, &'a [u8])>) {
    for f in d.files() {
        out.push((f.path().to_string_lossy().replace('\\', "/"), f.contents()));
    }
    for sub in d.dirs() {
        collect(sub, out);
    }
}

/// (relative path with '/', bytes) of every bundled file of the save "first".
pub fn files() -> Vec<(String, &'static [u8])> {
    let mut out = vec![];
    collect(&FIRST, &mut out);
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

/// Write the bundled save `name` into `dest` (created). Only "first" is bundled.
pub fn write_bundled(name: &str, dest: &Path) -> std::io::Result<usize> {
    if name != "first" {
        return Err(std::io::Error::new(std::io::ErrorKind::NotFound, format!("no bundled save {name:?}")));
    }
    let fs = files();
    for (rel, data) in &fs {
        let p = dest.join(rel);
        if let Some(parent) = p.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(p, data)?;
    }
    Ok(fs.len())
}

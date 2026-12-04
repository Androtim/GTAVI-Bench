// SPDX-License-Identifier: GPL-3.0-or-later
//! Tailing the layer's logs while the game runs. `Tail` returns the complete new lines of a growing
//! file; `FrameTail` parses a `csv-header` per-frame log into rows and keeps the clock alignment
//! (port of `framewatch.FrameWatch` without the ready detector, which lives in bench-core):
//! each time a row is seen the harness notes `seen_at - elapsed_ms / 1000`, an upper bound of the
//! epoch of `elapsed_ms = 0`; the smallest is kept.

use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Complete new lines of a growing text file (a partial last line is kept for the next call).
#[derive(Debug, Clone)]
pub struct Tail {
    pub path: PathBuf,
    pos: u64,
    rest: String,
}

impl Tail {
    pub fn new(path: &Path) -> Tail {
        Tail { path: path.to_path_buf(), pos: 0, rest: String::new() }
    }

    pub fn lines(&mut self) -> Vec<String> {
        let Ok(mut f) = std::fs::OpenOptions::new().read(true).share_mode_all().open(&self.path) else { return vec![] };
        if f.seek(SeekFrom::Start(self.pos)).is_err() {
            return vec![];
        }
        let mut data = Vec::new();
        if f.read_to_end(&mut data).is_err() || data.is_empty() {
            return vec![];
        }
        self.pos += data.len() as u64;
        let text = std::mem::take(&mut self.rest) + &String::from_utf8_lossy(&data);
        let mut parts: Vec<String> = text.split('\n').map(|s| s.trim_end_matches('\r').to_string()).collect();
        self.rest = parts.pop().unwrap_or_default();
        parts
    }
}

trait ShareAll {
    fn share_mode_all(&mut self) -> &mut Self;
}
impl ShareAll for std::fs::OpenOptions {
    fn share_mode_all(&mut self) -> &mut Self {
        use std::os::windows::fs::OpenOptionsExt;
        self.share_mode(0x7) // read | write | delete: never block the layer's writer
    }
}

/// Column names (the adapter profile's `[frame_log] columns`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FrameColumns {
    pub frame_ms: String,
    pub elapsed_ms: String,
    pub epoch_us: Option<String>,
    pub draws: String,
}

impl Default for FrameColumns {
    fn default() -> Self {
        FrameColumns { frame_ms: "frame_ms".into(), elapsed_ms: "elapsed_ms".into(), epoch_us: None, draws: "draws".into() }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct FrameRow {
    /// Layer clock, ms.
    pub elapsed_ms: f64,
    pub frame_ms: Option<f64>,
    pub draws: Option<f64>,
    /// Pipelines queued and made, from `pipe_queued`/`pipe_made` columns when the log has them (the
    /// warm-up's progress). Darner writes `pipe_queued` as the pipelines waiting and `pipe_made` per
    /// frame; bench-core's `warmprog` tells per-frame counts from running totals.
    pub pipe_queued: Option<f64>,
    pub pipe_made: Option<f64>,
    /// Host epoch of the row when the log has an epoch column, else from the alignment so far.
    pub seen_at: f64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Alignment {
    pub method: String,
    pub frames_epoch_origin_s: Option<f64>,
    pub observations: usize,
    pub bound_s: Option<f64>,
}

pub struct FrameTail {
    pub tail: Tail,
    pub cols: FrameColumns,
    header: Option<Vec<String>>,
    pub rows: usize,
    pub first_seen: Option<f64>,
    pub origin: Option<f64>,
    origins: Vec<f64>,
}

fn split_csv(line: &str) -> Vec<String> {
    line.split(',').map(|s| s.trim().trim_matches('"').to_string()).collect()
}

impl FrameTail {
    pub fn new(path: &Path, cols: FrameColumns) -> FrameTail {
        FrameTail { tail: Tail::new(path), cols, header: None, rows: 0, first_seen: None, origin: None, origins: Vec::new() }
    }

    /// Feed lines seen at host epoch `seen_at`; returns the parsed rows.
    pub fn feed(&mut self, lines: &[String], seen_at: f64) -> Vec<FrameRow> {
        let mut out = Vec::new();
        for line in lines {
            if line.trim().is_empty() {
                continue;
            }
            let Some(h) = &self.header else {
                self.header = Some(split_csv(line));
                continue;
            };
            let vals = split_csv(line);
            if vals.len() != h.len() {
                continue;
            }
            let get = |name: &str| h.iter().position(|c| c == name).map(|i| vals[i].as_str()).filter(|v| !v.is_empty());
            // the layer clock in ms (an `elapsed_s` column is seconds: jaxe-amd)
            let el = get(&self.cols.elapsed_ms).and_then(|v| v.parse::<f64>().ok())
                .map(|v| v * bench_core::framelogs::elapsed_ms_per_unit(&self.cols.elapsed_ms));
            let ep = self.cols.epoch_us.as_deref().and_then(get).and_then(|v| v.parse::<i64>().ok()).map(|u| u as f64 / 1e6);
            self.rows += 1;
            self.first_seen.get_or_insert(seen_at);
            let el = match (el, ep) {
                (None, None) => continue,
                (el, Some(e)) => {
                    let el = el.unwrap_or_else(|| (e - self.origin.unwrap_or(e)) * 1000.0);
                    if self.origin.is_none() {
                        self.origin = Some(e - el / 1000.0);
                    }
                    el
                }
                (Some(el), None) => {
                    let cand = seen_at - el / 1000.0;
                    self.origins.push(cand);
                    if self.origin.map(|o| cand < o).unwrap_or(true) {
                        self.origin = Some(cand);
                    }
                    el
                }
            };
            out.push(FrameRow {
                elapsed_ms: el,
                frame_ms: get(&self.cols.frame_ms).and_then(|v| v.parse().ok()),
                draws: get(&self.cols.draws).and_then(|v| v.parse().ok()),
                pipe_queued: get("pipe_queued").and_then(|v| v.parse().ok()),
                pipe_made: get("pipe_made").and_then(|v| v.parse().ok()),
                seen_at: self.origin.map(|o| o + el / 1000.0).unwrap_or(seen_at),
            });
        }
        out
    }

    pub fn poll(&mut self) -> Vec<FrameRow> {
        let lines = self.tail.lines();
        if lines.is_empty() {
            return vec![];
        }
        self.feed(&lines, crate::util::epoch_s())
    }

    pub fn has_column(&self, name: &str) -> bool {
        self.header.as_ref().map(|h| h.iter().any(|c| c == name)).unwrap_or(false)
    }

    pub fn alignment(&self) -> Alignment {
        let mut best = self.origins.clone();
        best.sort_by(|a, b| a.partial_cmp(b).unwrap());
        best.truncate(5);
        Alignment {
            method: if self.cols.epoch_us.is_some() { "host epoch column" } else { "tail-sampled upper bound" }.into(),
            frames_epoch_origin_s: self.origin,
            observations: self.origins.len(),
            bound_s: (best.len() > 1).then(|| ((best[best.len() - 1] - best[0]) * 1e4).round() / 1e4),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tail_keeps_partial_lines() {
        let p = std::env::temp_dir().join(format!("bench-win-tail-{}.csv", std::process::id()));
        std::fs::write(&p, "frame_ms,elapsed_ms,draws\n16.6,100,5").unwrap();
        let mut ft = FrameTail::new(&p, FrameColumns::default());
        assert!(ft.poll().is_empty());
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new().append(true).open(&p).unwrap();
        f.write_all(b"00\r\n16.7,1016.7,6000\n").unwrap();
        drop(f);
        let lines = ft.tail.lines();
        let rows = ft.feed(&lines, 1000.0);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].draws, Some(500.0));
        assert_eq!(ft.alignment().observations, 2);
        assert!((ft.origin.unwrap() - (1000.0 - 1.0167)).abs() < 1e-9);
        let _ = std::fs::remove_file(&p);
    }

    #[test]
    fn an_elapsed_s_column_is_seconds() {
        // jaxe-amd's JAXE_FRAME_TIMES_FILE: elapsed_s,dt_ms,draws
        let cols = FrameColumns { frame_ms: "dt_ms".into(), elapsed_ms: "elapsed_s".into(), epoch_us: None, draws: "draws".into() };
        let mut ft = FrameTail::new(Path::new("unused.csv"), cols);
        let rows = ft.feed(&["elapsed_s,dt_ms,draws".into(), "1.000,16.667,3000".into(), "1.017,16.700,3100".into()], 1000.0);
        assert_eq!(rows.len(), 2);
        assert!((rows[0].elapsed_ms - 1000.0).abs() < 1e-9 && (rows[1].elapsed_ms - 1017.0).abs() < 1e-9, "{rows:?}");
        assert_eq!((rows[0].frame_ms, rows[1].draws), (Some(16.667), Some(3100.0)));
        assert!((ft.origin.unwrap() - (1000.0 - 1.017)).abs() < 1e-9);
    }
}

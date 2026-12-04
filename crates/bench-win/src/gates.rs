// SPDX-License-Identifier: GPL-3.0-or-later
//! Preflight gates that need Windows: memory headroom, "no other layer process", and the
//! disk/CPU quiet window. Gate values come from bench-core (scenario [gates] merged with config).

use std::path::Path;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::pdh::Pdh;

const GIB: f64 = (1u64 << 30) as f64;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Gates {
    pub min_available_physical_gib: f64,
    pub min_commit_headroom_gib: f64,
    pub disk_quiet_s: f64,
    pub disk_busy_max_pct: f64,
    pub max_host_cpu_pct: f64,
    pub no_other_layer_process: bool,
    pub quiet_timeout_s: f64,
}

impl Default for Gates {
    fn default() -> Self {
        Gates {
            min_available_physical_gib: 0.0,
            min_commit_headroom_gib: 0.0,
            disk_quiet_s: 0.0,
            disk_busy_max_pct: 10.0,
            max_host_cpu_pct: 100.0,
            no_other_layer_process: true,
            // the owner's PC is never fully quiet: wait up to 10 min, then start anyway (HOST_NOT_QUIET)
            quiet_timeout_s: 600.0,
        }
    }
}

/// One gate's result (fields are those of the Python tool's check dicts; absent ones are null).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Check {
    pub gate: String,
    pub ok: bool,
    pub checked: bool,
    pub values: serde_json::Map<String, serde_json::Value>,
    pub note: Option<String>,
}

/// Drive letters ("C:") of the given folders, for the disk-quiet window.
pub fn volumes(paths: &[&Path]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for p in paths {
        let s = std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf()).to_string_lossy().replace("\\\\?\\", "");
        let mut cs = s.chars();
        if let (Some(d), Some(':')) = (cs.next(), cs.next()) {
            if d.is_ascii_alphabetic() {
                let v = format!("{}:", d.to_ascii_uppercase());
                if !out.contains(&v) {
                    out.push(v);
                }
            }
        }
    }
    out
}

pub fn memory_gate(g: &Gates) -> Check {
    let ms = crate::sysinfo::memory_status();
    let avail = ms.map(|m| m.avail_phys as f64 / GIB);
    let commit = ms.map(|m| m.commit_avail as f64 / GIB);
    let ok = avail.map(|a| a >= g.min_available_physical_gib).unwrap_or(true) && commit.map(|c| c >= g.min_commit_headroom_gib).unwrap_or(true);
    let mut v = serde_json::Map::new();
    v.insert("available_physical_gib".into(), serde_json::json!(avail.map(|a| (a * 100.0).round() / 100.0)));
    v.insert("commit_headroom_gib".into(), serde_json::json!(commit.map(|a| (a * 100.0).round() / 100.0)));
    v.insert("min_available_physical_gib".into(), serde_json::json!(g.min_available_physical_gib));
    v.insert("min_commit_headroom_gib".into(), serde_json::json!(g.min_commit_headroom_gib));
    Check { gate: "memory".into(), ok, checked: ms.is_some(), values: v, note: None }
}

pub fn process_gate(g: &Gates, image_names: &[String]) -> Check {
    if !g.no_other_layer_process || image_names.is_empty() {
        return Check { gate: "no_other_layer_process".into(), ok: true, checked: false, ..Default::default() };
    }
    let names: Vec<String> = image_names.iter().map(|n| n.to_lowercase()).collect();
    let mut running: Vec<String> = crate::winproc::processes().into_iter().map(|p| p.1).filter(|n| names.contains(&n.to_lowercase())).collect();
    running.sort();
    running.dedup();
    let mut v = serde_json::Map::new();
    v.insert("running".into(), serde_json::json!(running));
    Check {
        gate: "no_other_layer_process".into(),
        ok: running.is_empty(),
        checked: true,
        values: v,
        note: (!running.is_empty()).then(|| "a layer process is already running: the harness never touches it and does not start a second one".into()),
    }
}

/// One second of the quiet wait, for progress lines (the overlay, the launcher, events).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct QuietTick {
    /// seconds since the wait began
    pub waited_s: f64,
    /// the machine's CPU this second
    pub cpu_pct: Option<f64>,
    /// the busiest watched volume this second
    pub disk_busy_pct: Option<f64>,
    /// quiet seconds so far in the current window, and the window wanted
    pub quiet_s: f64,
    pub need_s: f64,
    /// the wait's limit (then the run starts anyway, flagged HOST_NOT_QUIET)
    pub limit_s: f64,
}

/// Wait for `disk_quiet_s` consecutive seconds in which every volume is under `disk_busy_max_pct`
/// busy and the machine's CPU averages under `max_host_cpu_pct`, for at most `quiet_timeout_s`.
pub fn quiet_gate(g: &Gates, vols: &[String]) -> Check {
    quiet_gate_with(g, vols, &mut |_| true)
}

/// [`quiet_gate`] with a callback each second (progress; return false to stop: the check is then
/// not ok, "cancelled"). When no quiet window comes within `quiet_timeout_s` the check is still ok
/// (the owner's PC is never fully quiet): `values.quiet` is false and the CPU and disk figures
/// over the wait are recorded, for the report's HOST_NOT_QUIET.
pub fn quiet_gate_with(g: &Gates, vols: &[String], tick: &mut dyn FnMut(&QuietTick) -> bool) -> Check {
    let mut v = serde_json::Map::new();
    v.insert("window_s".into(), serde_json::json!(g.disk_quiet_s));
    v.insert("volumes".into(), serde_json::json!(vols));
    if g.disk_quiet_s <= 0.0 {
        return Check { gate: "quiet".into(), ok: true, checked: false, values: v, note: None };
    }
    let paths: Vec<(String, String)> = vols.iter().map(|d| (d.clone(), format!(r"\LogicalDisk({d})\% Idle Time"))).collect();
    let cpu_path = r"\Processor(_Total)\% Processor Time";
    let mut all: Vec<&str> = paths.iter().map(|p| p.1.as_str()).collect();
    all.push(cpu_path);
    let pdh = match Pdh::new(&all) {
        Ok(p) => p,
        Err(e) => return Check { gate: "quiet".into(), ok: true, checked: false, values: v, note: Some(e.0) },
    };
    let r1 = |x: f64| (x * 10.0).round() / 10.0;
    let t0 = Instant::now();
    let mut window: Vec<(Instant, Vec<Option<f64>>, Option<f64>)> = Vec::new();
    // the whole wait's figures, for a run that starts without a quiet window
    let mut cpu_all: Vec<f64> = Vec::new();
    let mut disk_all: Vec<Vec<f64>> = vec![Vec::new(); vols.len()];
    std::thread::sleep(Duration::from_secs(1));
    loop {
        let r = pdh.read();
        let busy: Vec<Option<f64>> = paths.iter().map(|(_, p)| r.get(p).and_then(|x| x.single()).map(|idle| (100.0 - idle).max(0.0))).collect();
        let cpu = r.get(cpu_path).and_then(|x| x.single());
        cpu_all.extend(cpu);
        for (i, b) in busy.iter().enumerate() {
            disk_all[i].extend(*b);
        }
        let now = Instant::now();
        if busy.iter().all(|b| b.map(|b| b < g.disk_busy_max_pct).unwrap_or(true)) {
            window.push((now, busy.clone(), cpu));
        } else {
            window.clear();
        }
        let span = window.first().map(|w| (now - w.0).as_secs_f64() + 1.0).unwrap_or(0.0);
        if span >= g.disk_quiet_s {
            let cpus: Vec<f64> = window.iter().filter_map(|w| w.2).collect();
            let avg = (!cpus.is_empty()).then(|| cpus.iter().sum::<f64>() / cpus.len() as f64);
            if avg.map(|a| a <= g.max_host_cpu_pct).unwrap_or(true) {
                v.insert("quiet".into(), serde_json::json!(true));
                v.insert("cpu_avg_pct".into(), serde_json::json!(avg.map(r1)));
                let seen: serde_json::Map<String, serde_json::Value> = vols
                    .iter()
                    .enumerate()
                    .map(|(i, d)| (d.clone(), serde_json::json!(r1(window.iter().map(|w| w.1[i].unwrap_or(0.0)).fold(0.0, f64::max)))))
                    .collect();
                v.insert("disk_busy_max_pct_seen".into(), serde_json::Value::Object(seen));
                v.insert("waited_s".into(), serde_json::json!(r1(t0.elapsed().as_secs_f64())));
                return Check { gate: "quiet".into(), ok: true, checked: true, values: v, note: None };
            }
            window.remove(0);
        }
        let waited = t0.elapsed().as_secs_f64();
        let go_on = tick(&QuietTick {
            waited_s: r1(waited),
            cpu_pct: cpu.map(r1),
            disk_busy_pct: busy.iter().flatten().copied().reduce(f64::max).map(r1),
            quiet_s: r1(window.first().map(|w| (now - w.0).as_secs_f64() + 1.0).unwrap_or(0.0)),
            need_s: g.disk_quiet_s,
            limit_s: g.quiet_timeout_s,
        });
        if !go_on {
            v.insert("waited_s".into(), serde_json::json!(r1(waited)));
            return Check { gate: "quiet".into(), ok: false, checked: true, values: v, note: Some("cancelled while waiting for a quiet PC".into()) };
        }
        if waited > g.quiet_timeout_s {
            let avg = |x: &[f64]| (!x.is_empty()).then(|| r1(x.iter().sum::<f64>() / x.len() as f64));
            v.insert("quiet".into(), serde_json::json!(false));
            v.insert("waited_s".into(), serde_json::json!(r1(waited)));
            v.insert("last_cpu_pct".into(), serde_json::json!(cpu.map(r1)));
            v.insert("cpu_avg_pct".into(), serde_json::json!(avg(&cpu_all)));
            let davg: serde_json::Map<String, serde_json::Value> = vols.iter().enumerate().map(|(i, d)| (d.clone(), serde_json::json!(avg(&disk_all[i])))).collect();
            v.insert("disk_busy_avg_pct".into(), serde_json::Value::Object(davg));
            let dmax: serde_json::Map<String, serde_json::Value> = vols.iter().enumerate()
                .map(|(i, d)| (d.clone(), serde_json::json!(disk_all[i].iter().copied().reduce(f64::max).map(r1)))).collect();
            v.insert("disk_busy_max_pct_seen".into(), serde_json::Value::Object(dmax));
            return Check {
                gate: "quiet".into(),
                ok: true,
                checked: true,
                values: v,
                note: Some(format!(
                    "started anyway: no {} s window with disks under {} % busy and CPU under {} % within {} s",
                    g.disk_quiet_s, g.disk_busy_max_pct, g.max_host_cpu_pct, g.quiet_timeout_s
                )),
            };
        }
        std::thread::sleep(Duration::from_secs(1));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn simple_gates() {
        let g = Gates::default();
        assert!(memory_gate(&g).ok);
        let impossible = Gates { min_available_physical_gib: 1e9, ..Default::default() };
        assert!(!memory_gate(&impossible).ok);
        assert!(process_gate(&g, &["no-such-layer-xyz.exe".into()]).ok);
        assert!(!quiet_gate(&g, &["C:".into()]).checked);
        assert_eq!(volumes(&[Path::new("C:\\Windows"), Path::new("c:\\")]), vec!["C:".to_string()]);
    }
}

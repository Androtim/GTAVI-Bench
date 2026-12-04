// SPDX-License-Identifier: GPL-3.0-or-later
//! Preflight gates that need Windows: "no other port process". Gate values come from bench-core
//! (scenario [gates] merged with config). The PC's free memory is recorded before the launch
//! ([`host_memory`]) but never refuses a run (owner, 2026-12-04: "remove the gate").

use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

const GIB: f64 = (1u64 << 30) as f64;

/// The preflight gate settings. Old keys (`min_available_physical_gib`, `min_commit_headroom_gib`,
/// `disk_quiet_s`, `disk_busy_max_pct`, `max_host_cpu_pct`, `quiet_timeout_s`) in a scenario or a
/// config are ignored.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Gates {
    pub no_other_layer_process: bool,
}

impl Default for Gates {
    fn default() -> Self {
        Gates { no_other_layer_process: true }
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

/// The PC's free physical memory and commit headroom right now, in GiB (null when unreadable):
/// information for `gate.json`, never a reason to refuse a run.
pub fn host_memory() -> serde_json::Value {
    let ms = crate::sysinfo::memory_status();
    let r2 = |x: f64| (x * 100.0).round() / 100.0;
    serde_json::json!({
        "available_physical_gib": ms.map(|m| r2(m.avail_phys as f64 / GIB)),
        "commit_headroom_gib": ms.map(|m| r2(m.commit_avail as f64 / GIB)),
    })
}

/// A running process the layer-process gate looks at.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Proc {
    pub pid: u32,
    pub name: String,
    pub path: Option<String>,
    pub start_ft: Option<u64>,
    /// local clock time of the start ("14:01")
    pub started: Option<String>,
    /// started by this program itself (its own precompile child, still exiting)
    pub ours: bool,
}

/// How long the gate re-checks before it fails (a process this program started may still be going).
pub const PROCESS_GATE_RECHECK_S: f64 = 5.0;

/// "victory.exe (PID 1234, C:\\...\\victory.exe, started 14:01)".
pub fn describe(p: &Proc) -> String {
    let mut parts = vec![format!("PID {}", p.pid)];
    parts.push(p.path.clone().unwrap_or_else(|| "path unknown".into()));
    if let Some(t) = &p.started {
        parts.push(format!("started {t}"));
    }
    format!("{} ({})", p.name, parts.join(", "))
}

/// The gate from a process list: the port's images, minus the ones this program started.
pub fn process_check(g: &Gates, image_names: &[String], procs: &[Proc]) -> Check {
    if !g.no_other_layer_process || image_names.is_empty() {
        return Check { gate: "no_other_layer_process".into(), ok: true, checked: false, ..Default::default() };
    }
    let names: Vec<String> = image_names.iter().map(|n| n.to_lowercase()).collect();
    let others: Vec<&Proc> = procs.iter().filter(|p| !p.ours && names.contains(&p.name.to_lowercase())).collect();
    let mut running: Vec<String> = others.iter().map(|p| p.name.clone()).collect();
    running.sort();
    running.dedup();
    let details: Vec<String> = others.iter().map(|p| describe(p)).collect();
    let mut v = serde_json::Map::new();
    v.insert("running".into(), serde_json::json!(running));
    v.insert("processes".into(), serde_json::json!(details));
    Check {
        gate: "no_other_layer_process".into(),
        ok: others.is_empty(),
        checked: true,
        values: v,
        note: (!others.is_empty()).then(|| format!("another port is running: {}. The harness never touches it and does not start a second one", details.join("; "))),
    }
}

/// [`process_check`] re-run every `step` for up to `recheck`, so a process that is just exiting
/// does not fail the gate; `list` reads the processes.
pub fn process_gate_with(g: &Gates, image_names: &[String], list: &mut dyn FnMut() -> Vec<Proc>, recheck: Duration, step: Duration) -> Check {
    let t0 = Instant::now();
    loop {
        let c = process_check(g, image_names, &list());
        if c.ok || t0.elapsed() >= recheck {
            return c;
        }
        std::thread::sleep(step);
    }
}

fn list_processes(image_names: &[String]) -> Vec<Proc> {
    let names: Vec<String> = image_names.iter().map(|n| n.to_lowercase()).collect();
    crate::winproc::processes().into_iter().filter(|p| names.contains(&p.1.to_lowercase())).map(|(pid, name)| {
        let d = crate::winproc::process_details(pid).unwrap_or_default();
        Proc { pid, name, ours: crate::winproc::started_by_us(pid, d.start_ft), path: d.path, start_ft: d.start_ft, started: d.started }
    }).collect()
}

pub fn process_gate(g: &Gates, image_names: &[String]) -> Check {
    process_gate_with(g, image_names, &mut || list_processes(image_names), Duration::from_secs_f64(PROCESS_GATE_RECHECK_S), Duration::from_millis(500))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn simple_gates() {
        let g = Gates::default();
        assert!(process_gate(&g, &["no-such-layer-xyz.exe".into()]).ok);
        // free memory is information only: both figures read, no floor anywhere
        let m = host_memory();
        assert!(m["available_physical_gib"].as_f64().is_some_and(|x| x > 0.0), "{m}");
        assert!(m["commit_headroom_gib"].as_f64().is_some_and(|x| x > 0.0), "{m}");
        assert_eq!(m.as_object().unwrap().len(), 2, "{m}");
    }

    fn proc(pid: u32, name: &str, ours: bool) -> Proc {
        Proc { pid, name: name.into(), path: Some(format!(r"C:\layers\{name}")), start_ft: Some(1), started: Some("14:01".into()), ours }
    }

    #[test]
    fn our_own_children_do_not_block_the_gate() {
        let g = Gates::default();
        let names = vec!["victory.exe".to_string()];
        // the precompile child still exiting: ours, so the gate passes
        assert!(process_check(&g, &names, &[proc(10, "victory.exe", true), proc(11, "explorer.exe", false)]).ok);
        // a foreign victory.exe still blocks, whatever the case of the name
        let c = process_check(&g, &names, &[proc(10, "victory.exe", true), proc(20, "Victory.EXE", false)]);
        assert!(!c.ok);
        assert_eq!(c.values["running"], serde_json::json!(["Victory.EXE"]));
    }

    #[test]
    fn the_failure_names_the_process() {
        let g = Gates::default();
        let c = process_check(&g, &["victory.exe".to_string()], &[proc(1234, "victory.exe", false)]);
        let note = c.note.unwrap();
        assert!(note.contains(r"another port is running: victory.exe (PID 1234, C:\layers\victory.exe, started 14:01)"), "{note}");
    }

    #[test]
    fn the_gate_rechecks_before_failing() {
        let g = Gates::default();
        let names = vec!["victory.exe".to_string()];
        let mut calls = 0;
        // blocked twice, then gone: passes
        let c = process_gate_with(&g, &names, &mut || { calls += 1; if calls < 3 { vec![proc(5, "victory.exe", false)] } else { vec![] } },
                                  Duration::from_secs(2), Duration::from_millis(5));
        assert!(c.ok);
        assert_eq!(calls, 3);
        // blocked throughout: fails after the recheck, and says who
        let c = process_gate_with(&g, &names, &mut || vec![proc(5, "victory.exe", false)], Duration::from_millis(30), Duration::from_millis(5));
        assert!(!c.ok);
        assert!(c.note.unwrap().contains("PID 5"));
    }
}

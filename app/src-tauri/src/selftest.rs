// SPDX-License-Identifier: GPL-3.0-or-later
//! Offline self-test of the built executable (no game, no network, no window): the embedded
//! definitions, every preset against every launchable profile, the shot timeline, the frame
//! statistics and the ready detector, and a reference report (validated and summarised byte for
//! byte against the golden summary made by the Python specification).

use crate::dto::*;
use crate::real::RealService;
use bench_core::{defs, layers, ready, report, stats, summarize};
use indexmap::IndexMap;

const GOLDEN_REPORT: &str = include_str!("../../../crates/bench-core/tests/golden/report-synthetic.json");
const GOLDEN_SUMMARY: &str = include_str!("../../../crates/bench-core/tests/golden/summary-synthetic.md");

pub fn run(svc: &RealService) -> ServiceResult<SelftestResult> {
    let mut lines = vec![format!("GTAVI-Bench {} self-test", crate::real::VERSION)];
    let mut ok = true;
    let mut check = |name: &str, r: Result<String, String>| match r {
        Ok(detail) => lines.push(format!("ok    {name}{}", if detail.is_empty() { String::new() } else { format!(": {detail}") })),
        Err(e) => {
            ok = false;
            lines.push(format!("FAIL  {name}: {e}"));
        }
    };
    let src = &svc.src;
    check("definitions", (|| {
        let sc = defs::load_scenario(&svc.scenario_id(), src).map_err(|e| e.to_string())?;
        let path = defs::load_path(sc.data["path"].as_str().unwrap_or("standard"), src).map_err(|e| e.to_string())?;
        let mut problems = defs::check_path_semantics(&path.data);
        problems.extend(defs::check_shots(&path.data));
        let plan = defs::plan(&path.data);
        let end = plan.last().map(|s| s.end).unwrap_or(0.0);
        if end > defs::MAX_FIXED_LENGTH_S {
            problems.push(format!("timeline {end} s is over {} s", defs::MAX_FIXED_LENGTH_S));
        }
        if !problems.is_empty() {
            return Err(problems.join("; "));
        }
        Ok(format!("scenario {}, {} segments, {} shots, {end} s", sc.id, plan.len(), defs::path_shots(&path.data).len()))
    })());
    check("profiles and presets", (|| {
        let profiles = layers::distinct_profiles(src).map_err(|e| e.to_string())?;
        let presets = src.list("presets", ".toml");
        let mut maps = 0;
        for id in &presets {
            let p = defs::load_preset(id, src).map_err(|e| e.to_string())?;
            let problems = defs::check_preset(&p.data);
            if !problems.is_empty() {
                return Err(format!("{id}: {}", problems.join("; ")));
            }
            let r = layers::resolve(&p, &IndexMap::new());
            for prof in profiles.iter().filter(|p| p.launchable()) {
                layers::map_settings(prof, &r.settings);
                maps += 1;
            }
        }
        Ok(format!("{} profiles, {} presets, {maps} mappings", profiles.len(), presets.len()))
    })());
    check("frame statistics", (|| {
        let ms: Vec<f64> = (0..600).map(|i| if i % 100 == 99 { 60.0 } else { 16.0 + (i % 5) as f64 * 0.1 }).collect();
        let s = stats::frame_stats(&ms);
        let fg = stats::framegen_stats(&ms, &[ms.clone(), ms.clone()].concat());
        if fg.generated_frames != Some(600) || fg.ratio != Some(2.0) {
            return Err(format!("framegen counts wrong: {:?} {:?}", fg.generated_frames, fg.ratio));
        }
        Ok(format!("{} frames, median {} ms", s.frames, s.median_ms.map(|v| v.to_string()).unwrap_or_default()))
    })());
    check("ready detector", (|| {
        let mut d = ready::ReadyDetector::new(ready::Criteria { draws_min: 1000.0, stable_s: 2.0, quiet_s: 1.0, ft_tolerance: 0.15, draws_window_s: 1.0, compile_quiet_s: 0.0, max_frame_ms: 0.0, settle_s: 0.0 });
        for i in 0..400 {
            let t = i as f64 * 0.016;
            d.feed(t, if i < 50 { 20.0 } else { 3000.0 }, Some(16.0));
        }
        match (d.world_t, d.ready_t) {
            (Some(w), Some(r)) if r >= w => Ok(format!("first 3D frame at {w:.2} s, ready at {r:.2} s")),
            other => Err(format!("not ready: {other:?}")),
        }
    })());
    check("reference report", (|| {
        let rep: serde_json::Value = serde_json::from_str(GOLDEN_REPORT).map_err(|e| e.to_string())?;
        let errors = report::validate(&rep);
        if !errors.is_empty() {
            return Err(errors.join("; "));
        }
        let md = summarize::summarize(&rep);
        if md.replace("\r\n", "\n") != GOLDEN_SUMMARY.replace("\r\n", "\n") {
            return Err("summary differs from the golden summary".into());
        }
        Ok(format!("{} valid, summary matches", rep["schema"].as_str().unwrap_or("?")))
    })());
    check("bundled save", (|| {
        let mut n = 0;
        for name in crate::saves::NAMES {
            let m = defs::save_manifest(name).ok_or(format!("no manifest for {name}"))?;
            let files = crate::saves::files(name);
            for (sha, rel) in &m {
                let data = files.iter().find(|(r, _)| r == rel).map(|(_, d)| *d).ok_or(format!("{name}: {rel} not bundled"))?;
                if bench_win::clues::sha256_hex(data) != *sha {
                    return Err(format!("{name}: {rel}: SHA-256 differs from the manifest"));
                }
            }
            n += m.len();
        }
        Ok(format!("{} saves, {n} files match their manifests", crate::saves::NAMES.len()))
    })());
    check("present tracker", (|| {
        // made-up DXGI, DxgKrnl and Win32k events of a composed flip at 100 fps, every tenth discarded
        use bench_core::presents::{record_counts, synthetic_composed_flip, EventIn, Tracker};
        let f = 10_000_000;
        let mut t = Tracker::new(100, f);
        for e in synthetic_composed_flip(100, 7, f, f, 100.0, 0, 200, 10) {
            t.feed(&EventIn { provider: e.0, id: e.1, version: e.2, pid: e.3, tid: e.4, qpc: e.5, ptr64: true, data: &e.6 });
        }
        let (recs, _) = t.finish_all();
        let c = record_counts(&recs);
        if (c.presented, c.displayed, c.discarded, c.unknown) != (200, 180, 20, 0) {
            return Err(format!("{} presented, {} displayed, {} discarded, {} unknown (want 200, 180, 20, 0)", c.presented, c.displayed, c.discarded, c.unknown));
        }
        Ok("200 synthetic presents: 180 displayed, 20 discarded".into())
    })());
    // information only: whether this account could start the tool's own present capture
    check("present capture (ETW)", Ok({
        let layouts = bench_win::etw::check_layouts();
        let rights = match bench_win::etw::rights().and_then(|how| bench_win::etw::probe().map(|_| how)) {
            Ok(how) => format!("available ({how})"),
            Err(why) => format!("not available to this account, PresentMon or present_etw would not start: {why}"),
        };
        if layouts.is_empty() { format!("{rights}; event layouts match this Windows") } else { format!("{rights}; event layouts differ, the capture would refuse: {}", layouts.join("; ")) }
    }));
    lines.push(format!("selftest: {}", if ok { "all checks passed" } else { "FAILED" }));
    Ok(SelftestResult { ok, lines })
}

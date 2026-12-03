"""Human-readable Markdown summary of one report."""
from __future__ import annotations


def _f(x, nd=1, unit=""):
    if x is None:
        return "n/a"
    return f"{x:.{nd}f}{unit}"


def _hitch(h: dict) -> str:
    if h["count"] is None:
        return "n/a"
    prefix = {"lower_bound": ">=", "exact_strictly_greater": ""}.get(h["bound"], "")
    return f"{prefix}{h['count']}"


def _stat(s: dict, nd=2) -> str:
    if s["status"] != "measured":
        return "not measured"
    return f"{s['median']:.{nd}f} / {s['peak']:.{nd}f}"


def summarize(r: dict) -> str:
    run, prov = r["run"], r["provenance"]
    eff = prov["effective_settings"]
    v = r["validity"]
    out = [f"# {run['scenario']['id']} - {run['run_id']}", ""]
    out.append(f"- Report `{r['report_id']}` ({r['schema']}), generated {r['generated_utc']} by gtavi-bench "
               f"{r['generator']['version']}")
    out.append(f"- Scenario {run['scenario']['id']} v{run['scenario']['version']}, path {run['path']['id']} "
               f"v{run['path']['version']} ({run['path']['status']}), preset {run['preset']['id']} v{run['preset']['version']}")
    out.append(f"- Settings used: {eff['console_profile']}, {eff['output_width']}x{eff['output_height']}, "
               f"{eff['upscaler']} {eff['upscaler_mode']}, frame generation {eff['frame_generation']}, "
               f"cap {'none' if eff['frame_cap_fps'] == 0 else eff['frame_cap_fps']}, {eff['window_mode']}"
               f" ({'matches the preset' if eff['matches_preset'] else 'DIFFERS: ' + '; '.join(eff['mismatches'])})")
    out.append(f"- Layer {prov['layer']['name']} exe {(prov['layer']['exe_sha256'] or 'n/a')[:12]}, commit "
               f"{prov['layer']['commit'] or 'unknown'}; game build {prov['game']['build']} exe "
               f"{(prov['game']['exe_sha256'] or 'n/a')[:12]}; GPU {prov['machine'].get('gpu') or 'n/a'}")
    tl = run["timeline_s"]
    out.append(f"- Launch to world {_f(tl['launch_to_world_s'])} s; exit "
               f"{'graceful' if run['exit']['graceful'] else 'NOT graceful' if run['exit']['graceful'] is False else 'unknown'}"
               f" ({_f(run['exit']['graceful_s'])} s)")
    src = r["frame_time_source"]
    out.append(f"- Frame times: {src['kind']} ({'exact' if src['exact'] else 'approximate'})")
    out.append(f"- Validity: **{'valid' if v['valid'] else 'INVALID'}**")
    for f in v["flags"]:
        seg = f" [{', '.join(f['segments'])}]" if f.get("segments") else ""
        out.append(f"  - {f['severity']} {f['code']}{seg}: {f['detail']}")
    out += ["", "## Frame times (measured segments)", "",
            "| segment | frames | mean ms | median | p95 | p99 | p99.9 | max | fps | 1% low | 0.1% low | >=50 | >=100 | >=250 | >=1000 | stutter/min |",
            "|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|"]
    rows = [(s["id"], s["frame_time"]) for s in r["segments"] if s["measured"]]
    rows.append(("**run**", r["run_summary"]["frame_time"]))
    for sid, ft in rows:
        h = ft["hitches"]
        out.append(f"| {sid} | {ft['frames']} | {_f(ft['mean_ms'], 2)} | {_f(ft['median_ms'], 2)} | {_f(ft['p95_ms'], 2)} | "
                   f"{_f(ft['p99_ms'], 2)} | {_f(ft['p99_9_ms'], 2)} | {_f(ft['max_ms'], 1)} | {_f(ft['mean_fps'], 2)} | "
                   f"{_f(ft['low_1pct_fps'], 2)} | {_f(ft['low_0_1pct_fps'], 2)} | {_hitch(h['ge_50ms'])} | "
                   f"{_hitch(h['ge_100ms'])} | {_hitch(h['ge_250ms'])} | {_hitch(h['ge_1000ms'])} | "
                   f"{_f(ft['stutter']['per_minute'], 2)} |")
    if not src["exact"]:
        out.append("")
        out.append("Approximate: percentiles and lows are reconstructed from per-second summaries; '>=50' and '>=100' "
                   "count frames strictly over the threshold; '>=' marks a lower bound.")
    sc = r["process_scope"]
    out += ["", f"## Process memory: pid {sc['pid']} {sc['process_name']}, {sc['label']}", "",
            "median / peak over each window, GiB",
            "",
            "| window | private commit | working set | private WS | hard faults (count, /s) | GPU dedicated | GPU shared |",
            "|---|---|---|---|---|---|---|"]
    mrows = [(s["id"], s["memory"]) for s in r["segments"] if s["measured"]]
    mrows.append(("**run**", r["run_summary"]["memory"]))
    for sid, m in mrows:
        hf = m["hard_faults"]
        hft = "not measured" if hf["status"] != "measured" else f"{hf['count']}, {_f(hf['per_s'], 2)}"
        out.append(f"| {sid} | {_stat(m['private_commit_gib'])} | {_stat(m['working_set_gib'])} | "
                   f"{_stat(m['private_working_set_gib'])} | {hft} | {_stat(m['gpu_dedicated_gib'])} | {_stat(m['gpu_shared_gib'])} |")
    out.append("")
    out.append("Paged-out bytes: not measured. Shared GPU memory is system RAM and is not added to the working set.")
    cpu = r["run_summary"]["cpu"]["process_pct_of_all_logical"]
    out.append(f"Process CPU (% of all logical processors, median / peak): {_stat(cpu, 1)}")
    hc = r["host_context"]
    out += ["", "## Host context (secondary: not the game's usage)", ""]
    if "available_physical_mib" in hc:
        out.append(f"- Available physical memory, MiB (median / highest): {_stat(hc['available_physical_mib'], 0)}")
    if "host_cpu_pct" in hc:
        out.append(f"- Whole-machine CPU %: {_stat(hc['host_cpu_pct'], 1)}")
    for k, s in hc.get("disk_busy_pct", {}).items():
        out.append(f"- {k}: {_stat(s, 1)}")
    out.append(f"- Layer memory-pressure events: {hc.get('layer_memory_pressure_events')}")
    vid = r["recording"]["video"]
    out += ["", f"Recording: {vid.get('path') or 'none'}"
                + (f" (sha256 {vid['sha256'][:12]}, {vid['bytes']} bytes)" if vid.get("sha256") else "")
                + ("" if vid.get("present") else f" - {vid.get('note', 'not present')}")]
    return "\n".join(out) + "\n"

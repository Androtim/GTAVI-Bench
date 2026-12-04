# SPDX-License-Identifier: GPL-3.0-or-later
"""Preflight gates: conditions that must hold before the game is started.

Gate values come from the scenario's [gates] table; config.toml [run] may override them. Every
check only reads counters or the process list; no program is ever closed.
"""
from __future__ import annotations

import time
from pathlib import Path

from . import sysinfo, winproc
from .collectors import IS_WINDOWS, Pdh

GIB = float(1 << 30)
DEFAULTS = {"min_available_physical_gib": 0.0, "min_commit_headroom_gib": 0.0, "disk_quiet_s": 0,
            "disk_busy_max_pct": 10.0, "max_host_cpu_pct": 100.0, "no_other_layer_process": True,
            "quiet_timeout_s": 600.0}


def volumes(paths: list[Path]) -> list[str]:
    """Drive letters ("C:") of the given folders, for the disk-quiet window."""
    out = []
    for p in paths:
        d = Path(p).resolve().drive
        if d and len(d) == 2 and d[1] == ":" and d.upper() not in out:
            out.append(d.upper())
    return out


def memory_gate(g: dict) -> dict:
    ms = sysinfo.memory_status() or {}
    avail = ms.get("avail_phys", 0) / GIB if ms else None
    commit = ms.get("commit_avail", 0) / GIB if ms else None
    ok = (avail is None or avail >= g["min_available_physical_gib"]) and (commit is None or commit >= g["min_commit_headroom_gib"])
    return {"gate": "memory", "ok": ok, "available_physical_gib": None if avail is None else round(avail, 2),
            "commit_headroom_gib": None if commit is None else round(commit, 2),
            "min_available_physical_gib": g["min_available_physical_gib"], "min_commit_headroom_gib": g["min_commit_headroom_gib"]}


def process_gate(g: dict, image_names: list[str]) -> dict:
    if not g.get("no_other_layer_process") or not image_names:
        return {"gate": "no_other_layer_process", "ok": True, "checked": False}
    names = {n.lower() for n in image_names}
    running = sorted({n for _, n in winproc.processes() if n.lower() in names})
    return {"gate": "no_other_layer_process", "ok": not running, "checked": True, "running": running,
            "note": "a layer process is already running: the harness never touches it and does not start a second one" if running else None}


def quiet_gate(g: dict, vols: list[str], sleep=time.sleep) -> dict:
    """Wait for `disk_quiet_s` consecutive seconds in which every volume is under `disk_busy_max_pct`
    busy and the machine's CPU averages under `max_host_cpu_pct`. Never refuses (as the Rust gate,
    bench_win::gates::quiet_gate_with): after `quiet_timeout_s` (600 s by default) the test starts
    anyway, `quiet` false, with the CPU and disk averages over the wait (flag HOST_NOT_QUIET)."""
    need = float(g.get("disk_quiet_s") or 0)
    res = {"gate": "quiet", "ok": True, "window_s": need, "volumes": vols, "waited_s": 0.0}
    if need <= 0 or not IS_WINDOWS:
        res["checked"] = False
        return res
    paths = {v: rf"\LogicalDisk({v})\% Idle Time" for v in vols}
    cpu_path = r"\Processor(_Total)\% Processor Time"
    pdh = Pdh([*paths.values(), cpu_path])
    t_start = time.monotonic()
    window: list[tuple[float, dict, float | None]] = []
    cpu_all: list[float] = []
    disk_all: dict[str, list[float]] = {v: [] for v in vols}

    def avg(x):
        return round(sum(x) / len(x), 1) if x else None
    try:
        sleep(1.0)
        while True:
            r = pdh.read()
            busy = {v: (None if r.get(p) is None else max(0.0, 100.0 - r[p])) for v, p in paths.items()}
            cpu = r.get(cpu_path)
            if cpu is not None:
                cpu_all.append(cpu)
            for v, b in busy.items():
                if b is not None:
                    disk_all[v].append(b)
            now = time.monotonic()
            if all(b is None or b < g["disk_busy_max_pct"] for b in busy.values()):
                window.append((now, busy, cpu))
            else:
                window = []
            span = now - window[0][0] + 1.0 if window else 0.0
            cpus = [c for _, _, c in window if c is not None]
            if span >= need:
                avg = sum(cpus) / len(cpus) if cpus else None
                if avg is None or avg <= g["max_host_cpu_pct"]:
                    res.update(ok=True, quiet=True, cpu_avg_pct=None if avg is None else round(avg, 1),
                               disk_busy_max_pct_seen={v: round(max((w[1][v] or 0.0) for w in window), 1) for v in vols},
                               waited_s=round(now - t_start, 1), checked=True)
                    return res
                window = window[1:]
            if now - t_start > g["quiet_timeout_s"]:
                # the owner's PC is never fully quiet: the test starts anyway, the report says how busy it was
                res.update(ok=True, quiet=False, checked=True, waited_s=round(now - t_start, 1),
                           last_busy_pct={v: (None if b is None else round(b, 1)) for v, b in busy.items()},
                           last_cpu_pct=None if cpu is None else round(cpu, 1),
                           cpu_avg_pct=avg(cpu_all),
                           disk_busy_avg_pct={v: avg(disk_all[v]) for v in vols},
                           disk_busy_max_pct_seen={v: (round(max(disk_all[v]), 1) if disk_all[v] else None) for v in vols},
                           note=f"started anyway: no {need:g} s window with disks under {g['disk_busy_max_pct']:g} % busy and CPU under "
                                f"{g['max_host_cpu_pct']:g} % within {g['quiet_timeout_s']:g} s")
                return res
            sleep(1.0)
    finally:
        pdh.close()


def merged(scenario_gates: dict, run_cfg: dict, overrides: dict | None = None, gates_cfg: dict | None = None) -> dict:
    """Defaults, then the scenario's [gates], then config [run] (older place), then config [gates]
    (preferred), then explicit overrides."""
    g = dict(DEFAULTS)
    g.update({k: v for k, v in (scenario_gates or {}).items()})
    for cfg in (run_cfg, gates_cfg):
        for k in DEFAULTS:
            if k in (cfg or {}):
                g[k] = cfg[k]
    g.update(overrides or {})
    return g


def run_gates(g: dict, image_names: list[str], vols: list[str], game_exe: Path | None = None,
              expected_sha256: str = "", sha_of=None) -> dict:
    checks = [memory_gate(g), process_gate(g, image_names)]
    if expected_sha256 and game_exe is not None and sha_of is not None:
        got = sha_of(game_exe)
        checks.append({"gate": "game_build", "ok": got.lower() == expected_sha256.lower(),
                       "note": None if got.lower() == expected_sha256.lower() else "the game executable is not the configured build"})
    if all(c["ok"] for c in checks):
        checks.append(quiet_gate(g, vols))
    return {"ok": all(c["ok"] for c in checks), "gates": g, "checks": checks}

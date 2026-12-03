# SPDX-License-Identifier: GPL-3.0-or-later
"""Collector parsers and summaries on synthetic samples (no counters, no tools, no processes)."""
from gtavi_bench.collectors import REGISTRY, collectors_status, parse_nvidia_smi, summarize_pretest
from gtavi_bench.config import DEFAULTS

MIB = 1 << 20


def sample(i):
    return {"t": 1000.0 + i, "available_physical_mib": 20000 - 100 * i, "commit_headroom_mib": 30000 - 50 * i,
            "cpu_total_pct": 10.0 + i, "cpu_core_pct": {"0,0": 5.0 + i, "0,1": 40.0 + i},
            "gpu_3d_utilisation_pct": 3.0, "gpu_dedicated_in_use_mib": 1500.0,
            "disk_read_bytes_per_s": {"C:": 2 * MIB, "D:": 0}, "disk_write_bytes_per_s": {"C:": MIB, "D:": 0},
            "disk_queue": {"C:": 0.5, "D:": 0.0},
            "top_cpu": [("browser#1", 4.0), ("indexer", 1.0 + i)], "top_private_ws_mib": [("browser", 900.0)]}


def test_pretest_summary():
    s = summarize_pretest([sample(i) for i in range(5)], 5.0)
    assert s["samples"] == 5 and "secondary" in s["label"]
    assert s["available_physical_mib"] == {"status": "measured", "median": 19800, "lowest": 19600, "samples": 5}
    assert s["cpu_total_pct"]["median"] == 12.0 and s["cpu_total_pct"]["peak"] == 14.0
    assert s["cpu_busiest_core_pct"]["peak"] == 44.0
    assert s["disks"]["C:"]["read_mib_per_s"]["median"] == 2.0 and s["disks"]["D:"]["queue"]["peak"] == 0.0
    assert s["top_processes_cpu_pct"][0] == {"name": "browser", "median": 4.0}
    empty = summarize_pretest([], 0)
    assert empty["cpu_total_pct"]["status"] == "not_measured" and empty["samples"] == 0


def test_nvidia_smi_parse():
    rows = parse_nvidia_smi("57, 2520, 10501, 61, 212.40, 9876, 16376\nbad line\n0, [N/A], 0, 30, [N/A], 0, 8192\n")
    assert len(rows) == 2
    assert rows[0]["gpu_util_pct"] == 57.0 and rows[0]["gpu_power_w"] == 212.4 and rows[0]["vram_total_mib"] == 16376.0
    assert rows[1]["gpu_clock_mhz"] is None and rows[1]["gpu_power_w"] is None


def test_collector_registry_and_status():
    st = {c["name"]: c for c in collectors_status(DEFAULTS["collectors"])}
    assert set(st) == set(REGISTRY)
    assert st["process_memory"]["enabled"] and st["host_state"]["implementation"] == "implemented"
    assert not st["nvidia_smi"]["enabled"]                       # optional tool: off unless configured
    assert not st["presentmon"]["enabled"] and st["presentmon"]["implementation"] == "implemented"
    assert collectors_status({"presentmon": True})[[c.name for c in REGISTRY.values()].index("presentmon")]["enabled"]

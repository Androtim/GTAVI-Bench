# SPDX-License-Identifier: GPL-3.0-or-later
"""Validate a report against schema/report.schema.json plus the checks a schema cannot express."""
from __future__ import annotations

import json
from pathlib import Path

from .definitions import validate_against


def semantic_errors(r: dict) -> list[str]:
    out = []
    flags = r.get("validity", {}).get("flags", [])
    invalid = any(f.get("severity") == "invalid" for f in flags)
    if r.get("validity", {}).get("valid") == invalid:
        out.append("validity.valid disagrees with the flags' severities")
    codes = {f.get("code") for f in flags}
    prev_end = None
    for s in r.get("segments", []):
        if s["planned_end_s"] <= s["planned_start_s"]:
            out.append(f"segment {s['id']}: planned end before start")
        if prev_end is not None and abs(s["planned_start_s"] - prev_end) > 1e-6:
            out.append(f"segment {s['id']}: planned start {s['planned_start_s']} does not follow the previous end {prev_end}")
        prev_end = s["planned_end_s"]
        for c in s.get("flags", []):
            if c not in codes:
                out.append(f"segment {s['id']}: flag {c} has no entry in validity.flags")
        ft = s["frame_time"]
        seq = [ft[k] for k in ("p1_ms", "p5_ms", "median_ms", "p95_ms", "p99_ms", "p99_9_ms", "max_ms") if ft[k] is not None]
        if any(b < a - 1e-9 for a, b in zip(seq, seq[1:])):
            out.append(f"segment {s['id']}: percentiles not in increasing order")
        for k in ft["unavailable_fields"]:
            if "." not in k and k in ft and ft[k] is not None and not isinstance(ft[k], dict):
                out.append(f"segment {s['id']}: {k} listed unavailable but has a value")
    fg_of = lambda x: x.get("framegen", x.get("frame_generation"))   # 1.5.0 framegen; 1.2.0 to 1.4.0 frame_generation
    fgs = [(f"segment {s['id']}", fg_of(s)) for s in r.get("segments", [])]
    fgs.append(("run_summary", fg_of(r.get("run_summary", {}))))
    for where, fg in fgs:
        counts = ("rendered_frames", "displayed_frames", "generated_frames", "ratio")
        if fg is not None and any(fg[k] is None for k in counts) and not fg["reason"]:
            out.append(f"{where}: framegen has a missing count and no reason")
    src = r.get("frame_time_source", {})
    if src.get("exact") and "APPROXIMATE_FRAME_TIMES" in codes:
        out.append("exact frame source but APPROXIMATE_FRAME_TIMES flag")
    if r.get("host_context", {}).get("secondary") is not True:
        out.append("host_context must be marked secondary")
    return out


OLD_SCHEMA_IDS = ("gtavi-bench/report/1.1.0", "gtavi-bench/report/1.2.0", "gtavi-bench/report/1.3.0", "gtavi-bench/report/1.4.0")


def schema_file(report: dict) -> str:
    """1.1.0 to 1.4.0 reports are checked against report-1.4.schema.json, 1.5.0 against report.schema.json."""
    return "report-1.4.schema.json" if report.get("schema") in OLD_SCHEMA_IDS else "report.schema.json"


def validate(report: dict) -> list[str]:
    errors = validate_against(report, schema_file(report))
    if not errors:
        errors = semantic_errors(report)
    return errors


def validate_file(path: Path) -> list[str]:
    return validate(json.loads(Path(path).read_text(encoding="utf-8")))

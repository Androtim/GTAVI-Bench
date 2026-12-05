# SPDX-License-Identifier: GPL-3.0-or-later
"""Compare two reports segment by segment, with the noise caveats spelled out.

A single pair of runs is one sample of each side. Differences below the noise floors here are
reported as "within noise"; differences above them are "candidate" changes that still need
repeated runs (alternating A B B A) before they count as established.
"""
from __future__ import annotations

# Noise floors. Frame time: launch-to-launch spread of about 1-2 ms seen in repeated runs of the same
# build and scene. Memory: >= 10% and >= 0.5 GiB, the same rule the earlier automation used to flag
# outliers. Working set is information only (Windows trims it).
FRAME_NOISE_MS = 2.0
FRAME_NOISE_PCT = 3.0
MEM_NOISE_GIB = 0.5
MEM_NOISE_PCT = 10.0

FRAME_METRICS = [("mean_ms", "lower"), ("median_ms", "lower"), ("p95_ms", "lower"), ("p99_ms", "lower"),
                 ("mean_fps", "higher"), ("low_1pct_fps", "higher")]
MEM_METRICS = [("private_commit_gib", "lower"), ("private_working_set_gib", "info"), ("working_set_gib", "info"),
               ("gpu_dedicated_gib", "lower"), ("gpu_shared_gib", "lower")]


def _verdict(a, b, better: str, abs_floor: float, pct_floor: float, fps: bool = False) -> str:
    if a is None or b is None:
        return "n/a"
    d = b - a
    pct = 100.0 * d / a if a else 0.0
    if fps:  # compare frame rates through their frame times
        a_ms, b_ms = 1000.0 / a if a else None, 1000.0 / b if b else None
        if a_ms is None or b_ms is None:
            return "n/a"
        small = abs(b_ms - a_ms) < abs_floor or abs(100.0 * (b_ms - a_ms) / a_ms) < pct_floor
    else:
        small = abs(d) < abs_floor or abs(pct) < pct_floor
    if better == "info":
        return "information only"
    if small:
        return "within noise"
    good = d < 0 if better == "lower" else d > 0
    return "candidate better" if good else "candidate worse"


def _row(name, a, b, verdict, nd=2):
    if a is None or b is None:
        return f"| {name} | {a if a is not None else 'n/a'} | {b if b is not None else 'n/a'} | n/a | n/a | {verdict} |"
    d = b - a
    pct = f"{100.0 * d / a:+.1f}%" if a else "n/a"
    return f"| {name} | {a:.{nd}f} | {b:.{nd}f} | {d:+.{nd}f} | {pct} | {verdict} |"


OLD_KEYS = {"frame_generation": "framegen", "frame_generation_type": "framegen_type"}   # before 1.5.0


def _settings(eff: dict) -> dict:
    return {OLD_KEYS.get(k, k): v for k, v in eff.items()}


def _preset_text(p: dict) -> str:
    kind = p.get("kind", "kind not recorded")
    return f"{kind} {p['id']} {p['version']}" + (f" (settings {p['settings_hash'][:12]})" if "settings_hash" in p else "")


def preset_caveats(ra: dict, rb: dict) -> list[str]:
    """Presets: equal settings hashes are directly comparable (same base preset: like for like); different
    presets or hashes are warned about. Reports before 1.5.0 carry no hash: id, version and file are compared."""
    pa, pb = ra["preset"], rb["preset"]
    if "settings_hash" in pa and "settings_hash" in pb:
        same_name = pa["id"] == pb["id"]
        if pa["settings_hash"] == pb["settings_hash"]:
            if same_name and pa["kind"] == pb["kind"] == "base":
                return [f"same base preset {pa['id']} (settings {pa['settings_hash'][:12]}): directly comparable"]
            if same_name and pa["kind"] == pb["kind"]:
                return [f"same {pa['kind']} preset {pa['id']} and settings (settings {pa['settings_hash'][:12]})"]
            return [f"different presets with the same settings: A {_preset_text(pa)} vs B {_preset_text(pb)}"]
        return [f"different preset settings: A {_preset_text(pa)} vs B {_preset_text(pb)} - not like for like"]
    out = []
    if "settings_hash" in pa or "settings_hash" in pb:
        out.append(f"presets: A {_preset_text(pa)} vs B {_preset_text(pb)}; one report predates preset kinds and hashes (1.5.0)")
    if pa["id"] != pb["id"]:
        out.append(f"different preset: {pa['id']} vs {pb['id']} - not comparable")
    elif pa["version"].split(".")[0] != pb["version"].split(".")[0]:
        out.append(f"preset major versions differ ({pa['version']} vs {pb['version']}) - not comparable")
    elif pa["sha256"] != pb["sha256"]:
        out.append("preset files differ (same id and major version)")
    return out


def caveats(a: dict, b: dict) -> list[str]:
    out = []
    ra, rb = a["run"], b["run"]
    for k in ("scenario", "path"):
        if ra[k]["id"] != rb[k]["id"]:
            out.append(f"different {k}: {ra[k]['id']} vs {rb[k]['id']} - not comparable")
        elif ra[k]["version"].split(".")[0] != rb[k]["version"].split(".")[0]:
            out.append(f"{k} major versions differ ({ra[k]['version']} vs {rb[k]['version']}) - not comparable")
        elif ra[k]["sha256"] != rb[k]["sha256"]:
            out.append(f"{k} files differ (same id and major version)")
    out += preset_caveats(ra, rb)
    ea, eb = _settings(a["provenance"]["effective_settings"]), _settings(b["provenance"]["effective_settings"])
    diff = [k for k in ea if k not in ("matches_preset", "mismatches") and ea[k] != eb.get(k)]
    if diff:
        out.append("effective settings differ: " + ", ".join(f"{k} {ea[k]!r} vs {eb[k]!r}" for k in diff))
    if not a["frame_time_source"]["exact"] or not b["frame_time_source"]["exact"]:
        out.append("at least one side has approximate frame times (per-second summaries): compare medians and means only")
    for side, r in (("A", a), ("B", b)):
        if not r["validity"]["valid"]:
            out.append(f"{side} has warnings an older Bench counted against the run: " + ", ".join(f["code"] for f in r["validity"]["flags"] if f["severity"] == "invalid"))
    out.append("one run per side: a 'candidate' difference needs repeated alternating runs (A B B A) before it is established")
    return out


def compare(a: dict, b: dict) -> str:
    out = [f"# Compare: A {a['run']['run_id']} vs B {b['run']['run_id']}", "", "## Caveats", ""]
    out += [f"- {c}" for c in caveats(a, b)]
    segs_b = {s["id"]: s for s in b["segments"]}
    pairs = [(s["id"], s, segs_b.get(s["id"])) for s in a["segments"] if s["measured"]]
    pairs.append(("run", {"frame_time": a["run_summary"]["frame_time"], "memory": a["run_summary"]["memory"]},
                  {"frame_time": b["run_summary"]["frame_time"], "memory": b["run_summary"]["memory"]}))
    for sid, sa, sb in pairs:
        out += ["", f"## {sid}", ""]
        if sb is None:
            out.append("missing in B")
            continue
        out += ["| metric | A | B | B-A | % | verdict |", "|---|---|---|---|---|---|"]
        for k, better in FRAME_METRICS:
            va, vb = sa["frame_time"][k], sb["frame_time"][k]
            out.append(_row(k, va, vb, _verdict(va, vb, better, FRAME_NOISE_MS, FRAME_NOISE_PCT, fps=k.endswith("fps"))))
        for t in ("ge_50ms", "ge_100ms", "ge_250ms"):
            ha, hb = sa["frame_time"]["hitches"][t], sb["frame_time"]["hitches"][t]
            out.append(f"| hitches {t} | {ha['count']} | {hb['count']} | | | count ({ha['bound']} / {hb['bound']}) |")
        for k, better in MEM_METRICS:
            va, vb = sa["memory"][k]["median"], sb["memory"][k]["median"]
            out.append(_row(f"{k} median", va, vb, _verdict(va, vb, better, MEM_NOISE_GIB, MEM_NOISE_PCT), nd=3))
    return "\n".join(out) + "\n"

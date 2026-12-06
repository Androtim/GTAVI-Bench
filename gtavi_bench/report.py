# SPDX-License-Identifier: GPL-3.0-or-later
"""Build a gtavi-bench/report/1.5.0 document from a recorded run and its definitions.

OUT OF STEP WITH THE SHIPPED TOOL: this Python prototype is not what GTAVI-Bench.exe runs
(`crates/bench-core/src/report.rs` is). Two rules here are older than the tool's:

- 5 s averages (runs without per-frame times): `frame_block` takes only the averages lying
  wholly inside a shot. Since 1.0.17 the tool also counts an average that straddles a shot's edge,
  and since 1.0.20 only when more than half of it lies inside the shot; a shot that no average
  lies mostly inside takes the one that overlaps it most, so every rendered shot gets numbers.
- Severities: flags here can still be "invalid" and make a shot or the run invalid. Since 1.0.11
  the tool only warns (every flag a warning with its reason; only a shot without frames is
  "not measured").

Not brought in line: its tests and golden files are written to these older rules. Do not take
numbers or wording from it as the tool's.
"""
from __future__ import annotations

import hashlib
import json
import math
import subprocess
from datetime import datetime, timezone
from statistics import median

from . import __version__
from .adapter import compare_settings, get as get_adapter
from .collectors import REGISTRY as COLLECTORS
from .definitions import ROOT, Loaded, path_shots, plan
from .runfolder import RunData
from .shadercache import compiles_in
from .settings import preset_block, resolve
from .stats import STATS_DEFINITIONS, empty_stats, frame_stats, mark_averaged, series_stat, summary_stats

SCHEMA_ID = "gtavi-bench/report/1.5.0"
OLD_SCHEMA_IDS = ("gtavi-bench/report/1.1.0", "gtavi-bench/report/1.2.0", "gtavi-bench/report/1.3.0", "gtavi-bench/report/1.4.0")
GIB = float(1 << 30)

# Validity thresholds (docs/DESIGN.md, "Validity flags").
HOST_CPU_WARN_PCT = 90.0          # whole-machine CPU median over a measured segment
DISK_BUSY_WARN_PCT = 50.0         # any volume's busy % median over a measured segment
LOG_GAP_S = 2.0                   # a silence in the layer's per-second records longer than this
SAMPLE_GAP_FACTOR = 3.0           # a memory sample gap longer than 3x the interval counts as dropped
CAMERA_DEV_EPS = 1e-4
TIMING_TOLERANCE_S = 0.05
TAIL_FRAME_MIN_S = 0.1            # a frame in progress at a window's end with this much inside belongs to it (int1)
SHOT_STALL_MS = 2000.0            # a frame this long in a measured window: the shot is not ready (defect 30)
READY_DRAWS = 1000                # a measured window whose stats lines drop below this many draws is not a ready scene


def utc(t: float | None) -> str | None:
    if t is None:
        return None
    return datetime.fromtimestamp(t, timezone.utc).strftime("%Y-%m-%dT%H:%M:%S.%fZ")[:-4] + "Z"


def _git_commit() -> str | None:
    from .appdirs import build_info, frozen
    if frozen():
        return build_info().get("commit")
    try:
        r = subprocess.run(["git", "-C", str(ROOT), "rev-parse", "HEAD"], capture_output=True, text=True, timeout=5)
    except (OSError, subprocess.SubprocessError):
        return None
    if r.returncode != 0:
        return None
    return r.stdout.strip() or None


class Flags:
    def __init__(self):
        self.items: dict[str, dict] = {}

    def add(self, code: str, severity: str, detail: str, segment: str | None = None):
        f = self.items.setdefault(code, {"code": code, "severity": severity, "detail": detail, "segments": []})
        order = {"info": 0, "warn": 1, "invalid": 2}
        if order[severity] > order[f["severity"]]:
            f["severity"], f["detail"] = severity, detail
        if segment and segment not in f["segments"]:
            f["segments"].append(segment)

    def out(self) -> list[dict]:
        res = []
        for f in self.items.values():
            g = dict(f)
            if not g["segments"]:
                g.pop("segments")
            res.append(g)
        return res


def _window(samples, a: float, b: float, key=lambda s: s[0]):
    return [s for s in samples if a <= key(s) < b]


def _interval(times: list[float]) -> float | None:
    if len(times) < 2:
        return None
    return round(median(b - a for a, b in zip(times, times[1:])), 3)


def memory_block(run: RunData, a: float, b: float) -> tuple[dict, list[str]]:
    """Process memory per the project's reporting standard over [a, b)."""
    notes = []
    rows = _window(run.procmem, a, b, key=lambda r: r["t"])
    times = [r["t"] for r in rows]

    def col(name, scale=GIB):
        return [r[name] / scale for r in rows if r.get(name) is not None]

    def faults(name, label_note):
        vals = [r[name] for r in rows if r.get(name) is not None]
        if len(vals) < 2:
            return {"status": "not_measured", "count": None, "per_s": None, "note": label_note}
        span = times[-1] - times[0]
        n = int(vals[-1] - vals[0])
        return {"status": "measured", "count": n, "per_s": round(n / span, 3) if span > 0 else None, "note": label_note}

    gpu = _window(run.gpumem, a, b)
    mem = {
        "interval_s": _interval(times),
        "private_commit_gib": series_stat(col("private_bytes")),
        "working_set_gib": series_stat(col("working_set")),
        "private_working_set_gib": series_stat(col("private_working_set")),
        "shared_commit_gib": series_stat(col("shared_commit")),
        "hard_faults": faults("hard_faults", "process hard faults (pages read from disk or the page file), cumulative counter difference"),
        "page_faults_all": faults("page_faults", "soft and hard faults together: a churn signal, not paging"),
        "paged_out": {"status": "not_measured",
                      "note": "bytes stored in the page file are not measured; never inferred from commit minus working set"},
        "gpu_dedicated_gib": series_stat([g[1] / GIB for g in gpu if g[1] is not None]),
        "gpu_shared_gib": series_stat([g[2] / GIB for g in gpu if g[2] is not None]),
    }
    if times and mem["interval_s"]:
        gaps = [y - x for x, y in zip(times, times[1:]) if y - x > SAMPLE_GAP_FACTOR * mem["interval_s"]]
        if gaps:
            notes.append(f"{len(gaps)} memory sample gaps, longest {max(gaps):.1f} s")
    return mem, notes


def cpu_block(run: RunData, a: float, b: float) -> dict:
    return {"process_pct_of_all_logical": series_stat([v for _, v in _window(run.proc_cpu, a, b)], nd=2),
            "host_busiest_core_pct": series_stat([v for _, v in _window(run.busiest_core, a, b)], nd=1)}


GPU_FIELDS = (("utilisation_pct", "gpu_util_pct"), ("clock_mhz", "gpu_clock_mhz"), ("memory_clock_mhz", "mem_clock_mhz"),
              ("temperature_c", "gpu_temp_c"), ("power_w", "gpu_power_w"))


def gpu_block(run: RunData, a: float, b: float) -> dict:
    rows = [r for r in run.gpu_telemetry if a <= r["t"] < b]
    out = {"source": "nvidia-smi" if rows else None,
           **{name: series_stat([r[k] for r in rows if r.get(k) is not None], nd=1) for name, k in GPU_FIELDS}}
    vram = [r["vram_used_mib"] for r in rows if r.get("vram_used_mib") is not None]
    if vram:  # 1.3.0
        out["memory_used_mib"] = series_stat(vram, nd=1)
    return out


def io_block(run: RunData, a: float, b: float) -> dict:
    rows = [r for r in run.procmem if a <= r["t"] < b]
    out = {}
    for name, k in (("read_mib_per_s", "io_read_bytes"), ("write_mib_per_s", "io_write_bytes")):
        pts = [(r["t"], r[k]) for r in rows if r.get(k) is not None]
        rates = [(y[1] - x[1]) / (y[0] - x[0]) / (1 << 20) for x, y in zip(pts, pts[1:]) if y[0] > x[0]]
        out[name] = series_stat(rates, nd=2)
    return out


def frame_in(t: float, ms: float, a: float, b: float) -> bool:
    """Frame (present time, ms) in [a, b): presented inside it, or in progress at its end with TAIL_FRAME_MIN_S inside."""
    return a <= t < b or (t >= b and b - max(t - ms / 1000.0, a) >= TAIL_FRAME_MIN_S)


def frame_block(run: RunData, a: float, b: float) -> tuple[dict, float | None, float | None, int]:
    """Frame statistics over [a, b): per-frame by present time, or per-second lines fully inside
    (the pre-1.0.17 rule: see the module docstring for the tool's rule since 1.0.20)."""
    if run.frames is not None:
        sel = [(t, ms) for t, ms in run.frames if frame_in(t, ms, a, b)]
        st = frame_stats([ms for _, ms in sel]) if sel else empty_stats("exact_per_frame")
        return st, (sel[0][0] if sel else None), (min(sel[-1][0], b) if sel else None), 0
    lines = run.summary_lines or []
    inside = [l for l in lines if l.t_end - l.span_s >= a and l.t_end <= b]
    straddle = sum(1 for l in lines if l not in inside and l.t_end > a and l.t_end - l.span_s < b)
    st = _averaged_stats(run, inside) if inside else empty_stats("approx_per_second_summary")
    start = (inside[0].t_end - inside[0].span_s) if inside else None
    end = inside[-1].t_end if inside else None
    return st, start, end, straddle


def _longest_frame_in(run: RunData, a: float, b: float) -> float | None:
    """The longest frame in [a, b): per frame, else the longest of the summary lines overlapping it."""
    if run.frames is not None:
        return max((ms for t, ms in run.frames if frame_in(t, ms, a, b)), default=None)
    return max((l.longest_ms for l in (run.summary_lines or []) if l.t_end > a and l.t_end - l.span_s < b), default=None)


FRAME_GEN_SOURCE = "present trace (displayed) + layer per-frame log (rendered)"


def framegen_block(run: RunData, windows: list[tuple[float, float]]) -> dict:
    """Rendered frames (the layer's per-frame log) against displayed frames (its present trace,
    generated frames included) with their present time in any of `windows`."""
    def inside(t):
        return any(a <= t < b for a, b in windows)
    reasons, rendered, displayed = [], None, None
    if run.frames is None:
        reasons.append("no per-frame log, so rendered frames are not counted")
    elif (run.meta.get("frame_log") or {}).get("kind") == "present-trace":
        reasons.append("the frame log is the present trace, so rendered frames are not counted separately")
    else:
        rendered = sum(1 for t, _ in run.frames if inside(t))
    if run.presents is None:
        reasons.append(run.presents_reason or "no present trace recorded")
    else:
        displayed = sum(1 for t, _ in run.presents if inside(t))
    both = rendered is not None and displayed is not None and rendered > 0
    if rendered == 0 and displayed is not None:
        reasons.append("no rendered frames in the window")
    return {"rendered_frames": rendered, "displayed_frames": displayed,
            "generated_frames": max(displayed - rendered, 0) if both else None,
            "ratio": round(displayed / rendered, 3) if both else None,
            "source": FRAME_GEN_SOURCE, "reason": "; ".join(reasons) or None}


def camera_block(run: RunData, a: float, b: float, pinned_expected: bool) -> dict:
    cam = [c for c in run.camera if a <= c["t"] < b]
    if not cam:
        return {"pinned": None, "samples": 0, "max_abs_dev": None, "clock_pinned": None, "clock_hms": None}
    hms = {c["clock_hms"] for c in cam}
    return {"pinned": all(c["identical"] for c in cam), "samples": len(cam),
            "max_abs_dev": max(c["max_abs_dev"] for c in cam),
            # no clock data at all (a map without a clock section): unknown, not "moved"
            "clock_pinned": None if all(c["clock_flag"] is None and not c["clock_hms"] for c in cam)
                            else all(c["clock_flag"] == 1 for c in cam) and len(hms) == 1,
            "clock_hms": next(iter(hms)) if len(hms) == 1 else None}


def time_of_day_request(path: dict) -> tuple[str, str | None] | None:
    """The path's requested time of day ("HH:MM[:SS]") and weather, when it names one."""
    c = path.get("clock") or {}
    t = c.get("time_of_day")
    if not isinstance(t, str) or not t.strip():
        return None
    w = c.get("weather")
    return t.strip(), (w.strip() if isinstance(w, str) and w.strip() else None)


def build(run: RunData, scenario: Loaded, path: Loaded, preset: Loaded, layer: str | None = None,
          t0: float | None = None, game_build: str | None = None, overrides=None, output: dict | None = None) -> dict:
    """overrides: per-setting changes on top of the preset (default: those the run recorded).
    output: {"root_label", "run_folder"} where the run's files live, relative to the output root."""
    flags = Flags()
    notes: list[str] = []
    meta = run.meta or {}
    layer = layer or meta.get("layer", {}).get("profile") or "victory"
    adapter = get_adapter(layer)
    profile = adapter.profile
    resolved = resolve(preset, overrides if overrides is not None else meta.get("overrides"))
    if resolved.custom:
        flags.add("CUSTOM_SETTINGS", "info", "settings changed from the preset: " +
                  ", ".join(f"{o['key']} {o['preset_value']} -> {o['value']}" for o in resolved.overrides))
    if profile.status == "fallback":
        flags.add("LAYER_UNKNOWN", "warn", "no adapter profile recognised the layer: settings and camera were not controlled")
    uncontrolled = [k for k in resolved.settings if not profile.supports_setting(k)]
    if uncontrolled:
        flags.add("SETTINGS_UNCONTROLLED", "warn", "the layer cannot set these, so they ran at its own defaults: "
                  + ", ".join(uncontrolled))
    sc_before = (meta.get("shader_cache") or {}).get("state")
    if sc_before in ("cold", "stale", "unknown") and not meta.get("warmup_before"):
        flags.add("SHADER_CACHE_NOT_WARM", "warn", f"the shader cache was {sc_before} before the run and no warm-up pass ran")
    if meta.get("warmup_pass"):
        flags.add("WARMUP_PASS", "invalid", "this run was a shader warm-up pass: its results are discarded by design")
    tool_player = profile.has("camera_pin") or any(e.get("event") == "camera-path" and e.get("played") is True
                                                   for e in run.events)
    for req in path.data.get("requires", []):
        # the tool's own path player plays the moves through the camera pin: no layer player needed
        if req == "camera_path_player" and tool_player:
            continue
        if req != "camera_pin" and not profile.has(req):
            flags.add("CAPABILITY_MISSING", "warn", f"the path needs {req}, which the {profile.id} adapter does not provide")

    # --- path t0: the camera pin (or a marker), else world entry + the path's pin offset
    t0_source = "camera_pin_event"
    if t0 is None:
        t0 = run.t_pin
        if run.markers:
            m = next((m for m in run.markers if m.get("event") == "t0"), None)
            if m:
                t0, t0_source = m["t"], "markers"
    if t0 is None and run.t_first_3d_frame is not None:
        t0 = run.t_first_3d_frame + path.data["timing"].get("world_entry_to_pin_s", 0.0)
        t0_source = "world_entry_plus_offset"
        flags.add("T0_FALLBACK", "warn", "no camera-pin event: t0 is world entry plus the path's pin offset")
    if t0 is None:
        raise ValueError("cannot place the path: no camera-pin event, marker or world entry in the run")

    shots = path_shots(path.data)
    shot_of = {s["id"]: s for s in shots}
    if path.data["status"] not in ("scouted", "partial"):
        flags.add("PATH_UNSCOUTED", "invalid", f"path {path.id} is {path.data['status']}: its poses are placeholders")

    # --- frame source
    if run.frames is not None:
        source = {"kind": "per_frame_csv",
                  "clock": "layer present timestamps, aligned to the harness clock by the run's recorded origin",
                  "boundary_rule": "a frame belongs to the segment containing its present time", "exact": True}
    elif run.summary_from_stats:
        source = {"kind": "stats_line_average",
                  "clock": "layer stats lines stamped in UTC, one every few seconds; segment boundaries on the same wall clock",
                  "boundary_rule": "a stats line counts when the interval it averages lies wholly inside the segment",
                  "exact": False}
        flags.add("APPROXIMATE_FRAME_TIMES", "info",
                  "frame times come from the layer's stats lines (one average every few seconds; it logs no per-frame or "
                  "per-second times): every frame of an interval counts at the interval's mean, so percentiles, lows, the "
                  "longest frame and hitch counts are estimates")
    else:
        source = {"kind": "per_second_log_summary",
                  "clock": "layer log lines stamped in UTC; segment boundaries on the same wall clock (about 1 s resolution)",
                  "boundary_rule": "a summary line counts when the second it covers lies wholly inside the segment",
                  "exact": False}
        flags.add("APPROXIMATE_FRAME_TIMES", "info",
                  "frame times come from per-second summaries: percentiles and lows are reconstructed, p1/p5, jitter and "
                  "stutter are unavailable, >=250/1000 ms counts are lower bounds")

    # --- segments
    timeline = plan(path.data)
    live_sets = [e for e in run.events if e.get("event") == "live-set"]
    pinned_needed = "camera_pin" in path.data.get("requires", [])
    clock_needed = "clock_pin" in path.data.get("requires", [])
    # 1.3.0: the user's own PresentMon / nvidia-smi, as the runner recorded them (older runs: no flag)
    tools = run.meta.get("external_tools") or {}
    for tool, code, what in (("presentmon", "FG_DISPLAYED_NOT_MEASURED", "displayed frames (and so generated frames) were not measured"),
                             ("nvidia_smi", "GPU_TELEMETRY_NOT_MEASURED", "GPU clocks, power, temperature and memory were not measured")):
        t = tools.get(tool)
        if t is not None:
            measured = t.get("status") == "measured" and (tool != "presentmon" or bool(getattr(run, "presents", None)))
            if not measured:
                flags.add(code, "info", f"{what}: {t.get('reason') or t.get('status', '')}", None)
    # a runtime the layer loads from its home (DLSS) not found for the harness's layer home
    for e in run.events:
        if e.get("event") == "layer-runtime" and e.get("found") is False:
            wanted = e.get("wanted") is True
            what = "the settings ask for DLSS, but its runtime is unavailable" if wanted else "DLSS's runtime is unavailable"
            flags.add(e.get("flag") or "DLSS_UNAVAILABLE", "warn" if wanted else "info",
                      f"{what}: {e.get('reason') or 'no reason recorded'}", None)
    # 1.4.0: the path's fixed time of day (and weather), set straight after the pause, recorded as
    # plain data: no flag (TIME_OF_DAY_NOT_SET was removed, owner 2026-12-04) and no CLOCK_NOT_PINNED
    # when the path names a time.
    tod = time_of_day_request(path.data)
    tod_ev, wx_ev = run.event("time-of-day"), run.event("weather")
    run_tod = None
    if tod:
        req, wreq = tod
        why = lambda e: (e.get("reason") or "no reason recorded") if e else "the run recorded no attempt to set it"
        tset = bool(tod_ev and tod_ev.get("set") is True)
        wset = None if wreq is None else bool(wx_ev and wx_ev.get("set") is True)
        run_tod = {"requested": req, "set": tset, "observed_at_pin": tod_ev.get("observed") if tod_ev else None,
                   "weather_requested": wreq, "weather_set": wset, "weather_at_pin": wx_ev.get("observed") if wx_ev else None,
                   "reason": None if tset else why(tod_ev)}

    if clock_needed and not tod:
        e = next((e for e in run.events if e.get("event") == "clock-pin" and e.get("pinned") is False), None)
        if e is not None:
            flags.add("CLOCK_NOT_PINNED", "warn", f"the game clock was not paused: {e.get('reason') or 'no reason recorded'}", None)
    # A verified camera pin is a precondition of measurement (the owner, 2026-12-04): a pin that
    # failed before t0 means nothing was measured; one lost during the path ends the measurement
    # there (the run stopped). Data after that moment are not counted.
    def _why(e):
        return e.get("reason") or "no reason recorded"
    e_failed = next((e for e in run.events if e.get("event") == "camera-pin" and e.get("pinned") is False), None)
    pin_failed = _why(e_failed) if e_failed is not None else None
    e_lost = run.event("camera-pin-lost")
    pin_lost = (e_lost.get("t", t0), str(e_lost.get("segment")), _why(e_lost)) if e_lost else None
    if pin_failed is not None:
        flags.add("CAMERA_NOT_PINNED", "invalid", f"the camera could not be pinned, so nothing was measured: {pin_failed}", None)
    pin_cut = t0 if pin_failed is not None else (pin_lost[0] if pin_lost else None)
    # no quiet window before the launch: the test started anyway (report.rs HOST_NOT_QUIET)
    e_nq = run.event("host-not-quiet")
    if e_nq:
        def _pct(v):
            return f"{v:.0f} %" if isinstance(v, (int, float)) else "not measured"
        disks = ", ".join(f"{d} {_pct(v)}" for d, v in (e_nq.get("disk_busy_avg_pct") or {}).items()) or "not measured"
        waited = e_nq.get("waited_s")
        flags.add("HOST_NOT_QUIET", "warn",
                  f"no {float(e_nq.get('window_s') or 0):g} s quiet window (disks under {float(e_nq.get('disk_busy_max_pct') or 0):g} % busy, "
                  f"CPU under {float(e_nq.get('max_host_cpu_pct') or 0):g} %) came within "
                  f"{f'{waited:.0f}' if isinstance(waited, (int, float)) else '?'} s, so the test started anyway; "
                  f"over the wait: CPU {_pct(e_nq.get('cpu_avg_pct'))} on average, disks busy {disks} on average", None)
    segments = []
    compile_rows = []
    measured_windows = []
    # the steady-state windows: every measured window but the streaming shots' (fast camera runs measured on their own)
    steady_windows = []
    # 0.6.0: each measured segment's clock (its shot's own time of day, else the path's), by segment id
    seg_clock = {}
    # 0.6.0: the streaming focus (the world streamed around the camera, not the player): set when the run recorded a
    # stream-focus event that set it; else why not
    focus_set = any(e.get("event") == "stream-focus" and e.get("set") is True for e in run.events)
    focus_ev = next((e for e in run.events if e.get("event") == "stream-focus"), None)
    focus_why = (focus_ev or {}).get("reason") or "the run recorded no streaming focus"
    for seg in timeline:
        a, b = t0 + seg["start"], t0 + seg["end"]
        # without a held pin from the cut on, the segment's data stop there
        unpinned = pin_cut if pin_cut is not None and pin_cut < b else None
        if unpinned is not None:
            b = max(unpinned, a)
        sflags = []
        ft, s_start, s_end, straddle = frame_block(run, a, b)
        mem, mem_notes = memory_block(run, a, b)
        cam = camera_block(run, a, b, pinned_needed)
        draws = [h["draws"] for h in run.host_lines if a <= h["t"] < b]
        compiles = (compiles_in(run.host_lines, a, b) if profile.capabilities.get("shader_compile_log") else
                    {"status": "not_measured", "lines": None, "lines_with_compiles": None, "max_being_made": None})
        compile_rows.append({"id": seg["id"], "measured": seg["measured"], **compiles})
        shot = shot_of.get(seg.get("shot") or "")
        streaming = bool(shot) and _is_streaming(shot)
        if seg["measured"]:
            if shot and shot["status"] != "scouted" and not shot.get("implicit"):
                flags.add("SHOT_UNSCOUTED", "invalid", "the shot's poses are placeholders: it ran its time slot unmeasurable",
                          seg["id"])
                sflags.append("SHOT_UNSCOUTED")
            played = any(e.get("event") == "camera-path" and e.get("segment") == seg["id"] and e.get("played") is True
                         for e in run.events)
            if seg["kind"] == "move" and not played and not profile.has("camera_path_player"):
                flags.add("CAMERA_PATH_UNAVAILABLE", "invalid", "no path player in the layer: the moving shot held its "
                          "first keyframe instead of moving", seg["id"])
                sflags.append("CAMERA_PATH_UNAVAILABLE")
            not_ready = []
            if draws and min(draws) < READY_DRAWS:
                not_ready.append(f"down to {min(draws):.0f} draws a frame")
            # defect 30 (Run 13): a multi-second frame is the scene still being prepared
            longest = _longest_frame_in(run, a, b)
            if longest is not None and longest >= SHOT_STALL_MS:
                not_ready.append(f"a frame of {longest / 1000.0:.1f} s" + ("" if run.frames is not None else " (an interval average)"))
            chk = next((e for e in run.events if e.get("event") == "shot-check" and e.get("segment") == seg["id"]
                        and e.get("ok") is False), None)
            if chk is not None:
                not_ready.append(f"at its start: {chk.get('why') or 'not ready'}")
            if not_ready and streaming:
                flags.add("STREAMING_NOT_READY", "warn", f"the world was not ready during the streaming run "
                          f"({'; '.join(not_ready)}): what a streaming shot measures, not a fault", seg["id"])
                sflags.append("STREAMING_NOT_READY")
            elif not_ready:
                flags.add("SHOT_NOT_READY", "invalid", f"the scene was not ready in the measured window "
                          f"({'; '.join(not_ready)}); the harness never extends a shot", seg["id"])
                sflags.append("SHOT_NOT_READY")
            if compiles["status"] == "measured" and compiles["lines_with_compiles"]:
                flags.add("SHADERS_COMPILED_DURING_MEASUREMENT", "warn",
                          f"pipelines were being compiled during measurement ({compiles['lines_with_compiles']} of "
                          f"{compiles['lines']} stats lines, up to {compiles['max_being_made']} at once)", seg["id"])
                sflags.append("SHADERS_COMPILED_DURING_MEASUREMENT")
            # a shot that needs the streaming focus (`requires: ["focus"]`, a far view whose world must stream around
            # the camera) in a run without it measured the player's surroundings: invalid, and left out of the pools
            no_focus = bool(shot) and _needs_focus(shot) and not focus_set
            if no_focus:
                flags.add("FOCUS_UNAVAILABLE", "invalid", "the shot needs the world streamed around the camera and the run "
                          f"had no streaming focus: {focus_why}", seg["id"])
                sflags.append("FOCUS_UNAVAILABLE")
            measured_windows.append((a, b))
            if not streaming and not no_focus:
                steady_windows.append((a, b))
            if ft["frames"] == 0:
                flags.add("SEGMENT_INCOMPLETE", "invalid", "a measured segment has no frame data", seg["id"])
                sflags.append("SEGMENT_INCOMPLETE")
            elif s_end is not None and s_start is not None:
                covered = s_end - s_start
                if covered < (b - a) * 0.9:
                    flags.add("SEGMENT_INCOMPLETE", "warn", "frame data cover less than 90% of a measured segment", seg["id"])
                    sflags.append("SEGMENT_INCOMPLETE")
            if run.markers:
                ms = next((m for m in run.markers if m.get("event") == "segment-start" and m.get("id") == seg["id"]), None)
                if ms and abs(ms["t"] - a) > TIMING_TOLERANCE_S:
                    flags.add("SEGMENT_TIMING_DEVIATION", "warn",
                              f"segment started {ms['t'] - a:+.3f} s off its planned time", seg["id"])
                    sflags.append("SEGMENT_TIMING_DEVIATION")
            if mem["private_commit_gib"]["samples"] == 0:
                flags.add("MEMORY_NOT_SAMPLED", "warn", "no process memory samples in a measured segment", seg["id"])
                sflags.append("MEMORY_NOT_SAMPLED")
            if mem_notes:
                flags.add("SAMPLES_DROPPED", "warn", "; ".join(mem_notes), seg["id"])
                sflags.append("SAMPLES_DROPPED")
            if unpinned is not None:
                if pin_failed is not None:
                    msg = f"the camera could not be pinned: {pin_failed}"
                elif pin_lost and unpinned > a:
                    msg = f"the camera pin was lost {unpinned - a:.1f} s into this segment ({pin_lost[1]}): {pin_lost[2]}"
                elif pin_lost:
                    msg = f"the run stopped before this segment: the camera pin was lost in {pin_lost[1]}: {pin_lost[2]}"
                else:
                    msg = "the camera was not pinned"
                flags.add("CAMERA_NOT_PINNED", "invalid", msg, seg["id"])
                sflags.append("CAMERA_NOT_PINNED")
            elif pinned_needed and not profile.has("camera_pin"):
                flags.add("CAMERA_UNCONTROLLED", "invalid",
                          f"the {profile.id} adapter cannot pin the camera: segments ran with the game's own camera", seg["id"])
                sflags.append("CAMERA_UNCONTROLLED")
            elif pinned_needed:
                if cam["samples"] == 0 and not run.event("camfreeze", action="patch") and not run.event("camera-pinned"):
                    flags.add("CAMERA_NOT_PINNED", "invalid", "the path needs a pinned camera and the run has no pin", seg["id"])
                    sflags.append("CAMERA_NOT_PINNED")
                elif cam["samples"] and (cam["max_abs_dev"] or 0) > CAMERA_DEV_EPS:
                    flags.add("CAMERA_DRIFT", "invalid", f"camera moved {cam['max_abs_dev']} from its pose", seg["id"])
                    sflags.append("CAMERA_DRIFT")
            if clock_needed and not tod and cam["samples"] and cam["clock_pinned"] is False:
                flags.add("CLOCK_NOT_PINNED", "warn", "the game clock moved during a measured segment", seg["id"])
                sflags.append("CLOCK_NOT_PINNED")
            if any(a <= e["t"] < b for e in live_sets):
                flags.add("SETTING_CHANGED_IN_SEGMENT", "invalid", "a layer switch was changed live inside a measured segment", seg["id"])
                sflags.append("SETTING_CHANGED_IN_SEGMENT")
            if run.frames is not None:  # a gap the next frame's own time explains is a hitch, not missing data
                gaps = [y - x for (x, _), (y, ms) in zip(run.frames, run.frames[1:]) if a <= x < b and y - x - ms / 1000.0 > LOG_GAP_S]
            else:
                gaps = [y - x for x, y in zip(run.log_times, run.log_times[1:]) if a <= x < b and y - x > LOG_GAP_S]
            if gaps:
                flags.add("FRAMES_MISSING", "warn", f"layer records stop for up to {max(gaps):.1f} s", seg["id"])
                sflags.append("FRAMES_MISSING")
            cpu_host = [v for t, v in run.host_cpu if a <= t < b]
            if cpu_host and median(cpu_host) > HOST_CPU_WARN_PCT:
                flags.add("HOST_LOAD", "warn", f"whole-machine CPU median {median(cpu_host):.0f}%", seg["id"])
                sflags.append("HOST_LOAD")
            for col, vals in _disk_cols(run, a, b).items():
                if vals and median(vals) > DISK_BUSY_WARN_PCT:
                    flags.add("DISK_ACTIVITY", "warn", f"{col} median {median(vals):.0f}% busy", seg["id"])
                    sflags.append("DISK_ACTIVITY")
            if any(a <= t < b for t in run.pressure_times):
                flags.add("LAYER_MEMORY_PRESSURE", "warn", "the layer reported host memory pressure (it limits prefetch)",
                          seg["id"])
                sflags.append("LAYER_MEMORY_PRESSURE")
            # what the stills checker saw in the shot's pictures (`image-check` events written by the tool after each
            # measured segment), as report.rs (owner, 2026-12-04): the HUD is a warning, the idle camera's letterbox
            # information only; a softened picture is a warning, judged on held shots only
            for ic in (e for e in run.events if e.get("event") == "image-check" and e.get("segment") == seg["id"]):
                why = f" ({ic['detail']})" if isinstance(ic.get("detail"), str) else ""
                for key, code, sev, what in (("hud_visible", "HUD_VISIBLE", "warn", "the HUD shows in the shot's picture"),
                                             ("letterbox", "IDLE_CAMERA_ACTIVE", "info", "letterbox bars in the shot's picture: the title's idle camera"),
                                             ("softened", "IMAGE_SOFTENED", "warn", "the shot's picture is softened (depth of field or blur)")):
                    if ic.get(key) is True and (code != "IMAGE_SOFTENED" or seg["kind"] == "hold"):
                        flags.add(code, sev, f"{what}{why}", seg["id"])
                        sflags.append(code)
            # 0.6.0: the shot's time of day (its own, else the path's): requested, set, read at the start and the end
            # of the window; a time that was set and then drifted is CLOCK_NOT_HELD (a time that could not be set is
            # recorded, not flagged)
            req = _shot_time(shot, tod)
            if req is not None:
                c, drift = _shot_clock(run, timeline, seg["id"], req, tod_ev)
                if drift:
                    flags.add("CLOCK_NOT_HELD", "warn", drift, seg["id"])
                    sflags.append("CLOCK_NOT_HELD")
                seg_clock[seg["id"]] = c
        segments.append({
            "id": seg["id"], "kind": seg["kind"], "measured": seg["measured"], "shot": seg.get("shot"),
            "role": seg.get("role") or ("measure" if seg["measured"] else "settle"),
            "planned_start_s": round(seg["start"], 3), "planned_end_s": round(seg["end"], 3),
            "start_s": None if s_start is None else round(s_start - t0, 3),
            "end_s": None if s_end is None else round(s_end - t0, 3),
            "frame_time": ft, "framegen": framegen_block(run, [(a, b)]), "memory": mem,
            "cpu": cpu_block(run, a, b), "camera": cam,
            "gpu": gpu_block(run, a, b), "process_io": io_block(run, a, b),
            "context": {"draws_per_frame": series_stat(draws, nd=0), "boundary_units_excluded": straddle},
            "flags": sorted(set(sflags)),
        })

    # --- run summary over all measured segments
    if run.frames is not None:
        pooled = [ms for t, ms in run.frames if any(frame_in(t, ms, a, b) for a, b in steady_windows)]
        run_ft = frame_stats(pooled) if pooled else empty_stats("exact_per_frame")
    else:
        pooled_lines = [l for l in (run.summary_lines or [])
                        if any(l.t_end - l.span_s >= a and l.t_end <= b for a, b in steady_windows)]
        run_ft = _averaged_stats(run, pooled_lines) if pooled_lines else empty_stats("approx_per_second_summary")
    wa = min((a for a, _ in measured_windows), default=t0)
    wb = max((b for _, b in measured_windows), default=t0)
    run_mem, _ = memory_block(run, wa, wb)
    # --- shots: settle + measured window each; results are the measured segment's
    run_wide_invalid = any(f["severity"] == "invalid" and not f["segments"] for f in flags.items.values())
    by_id = {s["id"]: s for s in segments}
    shot_rows = []
    for sh in shots:
        mine = [x for x in timeline if x.get("shot") == sh["id"]]
        meas = next((x for x in mine if x["measured"]), None)
        seg_ids = {x["id"] for x in mine}
        codes = sorted({f["code"] for f in flags.items.values() if seg_ids & set(f["segments"])})
        bad = any(f["severity"] == "invalid" and seg_ids & set(f["segments"]) for f in flags.items.values())
        m = by_id.get(meas["id"]) if meas else None
        shot_rows.append({
            "id": sh["id"], "title": sh.get("title"), "area": sh["area"], "camera": sh["camera"],
            "category": _shot_category(sh), "dynamic_content": sh.get("dynamic_content"), "status": sh["status"],
            "planned": {"start_s": round(min(x["start"] for x in mine), 3) if mine else 0.0,
                        "settle_s": round(sum(x["end"] - x["start"] for x in mine if not x["measured"]), 3),
                        "measured_s": round(meas["end"] - meas["start"], 3) if meas else 0.0,
                        "end_s": round(max(x["end"] for x in mine), 3) if mine else 0.0},
            "measured_segment": meas["id"] if meas else None,
            "valid": bool(m) and not bad and not run_wide_invalid, "flags": codes,
            "frame_time": m["frame_time"] if m else empty_stats("exact_per_frame"),
            "framegen": m["framegen"] if m else framegen_block(run, []),
            "memory": m["memory"] if m else memory_block(run, t0, t0)[0],
            "cpu": m["cpu"] if m else cpu_block(run, t0, t0), "gpu": m["gpu"] if m else gpu_block(run, t0, t0),
            "camera_hold": m["camera"] if m else camera_block(run, t0, t0, pinned_needed)})
        if sh.get("hero") is True:
            shot_rows[-1]["hero"] = True
        # 0.6.0: the shot's clock (requested, lighting, set, read at the start and the end of its window)
        req = _shot_time(sh, tod)
        if req is not None:
            shot_rows[-1]["time_of_day"] = (seg_clock.get(meas["id"]) if meas else None) or {
                "requested": req, "lighting": lighting_of(req), "set": False, "reason": "the shot has no measured window",
                "observed_at_start": None, "observed_at_end": None, "weather_at_end": None}
    summary = {"segments_measured": len(measured_windows), "window_s": round(sum(b - a for a, b in measured_windows), 3),
               "shots_total": len(shot_rows), "shots_valid": sum(1 for s in shot_rows if s["valid"]),
               "fixed_length_s": path.data.get("fixed_length_s"),
               "timeline_s": round(max((x["end"] for x in timeline), default=0.0), 3),
               "frame_time": run_ft, "framegen": framegen_block(run, steady_windows),
               "memory": run_mem, "cpu": cpu_block(run, wa, wb),
               "gpu": gpu_block(run, wa, wb), "process_io": io_block(run, wa, wb),
               "categories": _categories(run, shot_rows, timeline, t0, pin_cut)}
    if any("time_of_day" in r for r in shot_rows):
        summary["lighting"] = _lighting(run, shot_rows, timeline, t0, pin_cut)

    # --- host context (secondary)
    host = {"secondary": True,
            "note": "Machine-wide context over the measured window. Not the game's usage; never evidence of a saving.",
            "available_physical_mib": series_stat([r["host_available_mb"] for r in run.procmem
                                                   if wa <= r["t"] < wb and r.get("host_available_mb") is not None], nd=0),
            # the minimum over the window (the stat's "peak" is the largest sample)
            "available_physical_lowest_mib": min((round(r["host_available_mb"]) for r in run.procmem
                                                  if wa <= r["t"] < wb and r.get("host_available_mb") is not None), default=None),
            "host_pages_input_per_s": series_stat([r["host_pages_input_s"] for r in run.procmem
                                                   if wa <= r["t"] < wb and r.get("host_pages_input_s") is not None], nd=1),
            "host_cpu_pct": series_stat([v for t, v in run.host_cpu if wa <= t < wb], nd=1),
            "disk_busy_pct": {k: series_stat(v, nd=1) for k, v in _disk_cols(run, wa, wb).items()},
            "layer_memory_pressure_events": sum(1 for t in run.pressure_times if wa <= t < wb),
            "before_test": run.pretest or {"label": "before test", "status": "not_measured"}}

    # --- provenance and settings
    eff = adapter.effective_settings(run)
    mism = compare_settings(eff, resolved.settings)
    eff.update(matches_requested=(not mism) if any(v is not None for v in eff.values()) else None, mismatches=mism)
    if mism:
        flags.add("PRESET_MISMATCH", "invalid", "; ".join(mism))
    commit = run.provenance.get("layer_commit") or meta.get("layer", {}).get("version", {}).get("commit")
    if not commit:
        flags.add("LAYER_COMMIT_UNKNOWN", "info", "the run folder does not record the layer's source commit")

    # --- launch/exit timeline and window state
    launch, world = run.t_launch, run.t_first_3d_frame
    win = run.event("window")
    menu = run.event("screen", phase="menu") or run.event("menu")
    kill = run.event("kill")
    ready_ev = run.event("ready")
    readiness = meta.get("readiness") or None
    det_rec = (meta.get("layer") or {}).get("detection") or {}
    if det_rec.get("chosen_by_hand"):
        flags.add("PROFILE_FORCED", "warn", f"the layer profile was forced with --force-profile (detected: "
                  f"{det_rec.get('detected_profile') or 'unknown'})")
    ov = meta.get("overlay") or {}
    if ov.get("enabled") and ov.get("visible_during_measurement"):
        flags.add("OVERLAY_VISIBLE_DURING_MEASUREMENT", "info",
                  "the progress overlay was shown on the game during measurement (its effect on frame pacing is not yet validated)")
    if ready_ev and ready_ev.get("method") == "manual":
        flags.add("MANUAL_START", "warn", "the timeline was started by hand (start.now), not by the ready detector")
    elif ready_ev and ready_ev.get("method") == "fixed-wait":
        flags.add("READY_NOT_DETECTED", "warn", "the layer gives no ready signal: the timeline started after a fixed wait")
    info = (win or {}).get("info", {})
    if info.get("minimized"):
        flags.add("WINDOW_MINIMIZED", "invalid", "the game window was minimised (presents may be throttled)")
    if info.get("foreground"):
        flags.add("WINDOW_FOREGROUND", "info", "the game window had focus at launch")
    exit_ = {"graceful": None, "method": None, "graceful_s": None, "forced": None}
    if kill:
        exit_ = {"graceful": kill.get("graceful"), "method": "window close request" if kill.get("close_via") else "forced",
                 "graceful_s": kill.get("graceful_s"), "forced": not kill.get("graceful", False)}
        if not kill.get("graceful", False):
            flags.add("UNGRACEFUL_EXIT", "warn", "the game did not close on request and was stopped")
    else:
        flags.add("UNGRACEFUL_EXIT", "warn", "no record of how the game was closed")
    if not run.video.get("sha256") and not run.video.get("present"):
        flags.add("VIDEO_MISSING", "warn", "no recording of the run")
    collectors = collectors_report(run)
    enabled = meta.get("collectors_enabled") or []      # written by the harness at launch (native runs)
    dropped = [c["name"] for c in collectors if c["name"] in enabled and c["status"] != "measured"]
    if dropped:
        flags.add("COLLECTOR_DROPPED", "warn", f"enabled collectors delivered no data: {', '.join(dropped)}")

    run_wide_invalid = any(f["severity"] == "invalid" and not f["segments"] for f in flags.items.values())
    for row in shot_rows:              # flags raised after the segments (settings read-back, exit) count too
        row["valid"] = row["valid"] and not run_wide_invalid
    summary["shots_valid"] = sum(1 for s in shot_rows if s["valid"])

    inputs = json.dumps([run.run_id, scenario.sha256, path.sha256, preset.sha256, [f["sha256"] for f in run.files]])
    report = {
        "schema": SCHEMA_ID,
        "report_id": f"{run.run_id}/{scenario.id}/{hashlib.sha256(inputs.encode()).hexdigest()[:12]}",
        "generated_utc": utc(datetime.now(timezone.utc).timestamp()),
        "generator": {"name": "gtavi-bench", "version": __version__, "git_commit": _git_commit(),
                      "stats_definitions": STATS_DEFINITIONS},
        "run": {
            "run_id": run.run_id, "source_layout": run.layout, "source_files": run.files,
            "started_utc": utc(launch), "scenario": scenario.ref(), "path": path.ref(), "preset": {**preset.ref(), **preset_block(preset, resolved)},
            "settings": {"base_preset": preset.ref(), "overrides": resolved.overrides, "custom": resolved.custom,
                         "resolved": resolved.settings},
            "output": output or meta.get("output") or {"root_label": None, "run_folder": None},
            "t0_utc": utc(t0), "t0_source": t0_source,
            "timeline_s": {
                "launch_to_window_s": win.get("after_s") if win else None,
                "launch_to_menu_s": round(menu["t"] - launch, 3) if menu and launch else None,
                "launch_to_first_3d_frame_s": round(world - launch, 3) if world and launch else None,
                "first_3d_frame_to_ready_s": round(ready_ev["t"] - world, 3) if ready_ev and world else None,
                "first_3d_frame_to_t0_s": round(t0 - world, 3) if world else None,
                "t0_to_close_s": round(kill["t"] - t0, 3) if kill else None,
            },
            "exit": exit_,
            "readiness": readiness,
            "overlay": meta.get("overlay"),
        },
        "provenance": {
            "save": meta.get("save"),
            "game": {"exe_sha256": run.provenance.get("game_exe_sha256"),
                     "build": game_build or path.data.get("game_build"),
                     "build_label": run.provenance.get("game_build_label"),
                     "build_id": run.provenance.get("game_build_id")},
            "layer": {"name": adapter.name, "exe_sha256": run.provenance.get("layer_exe_sha256"),
                      "commit": commit, "commit_status": "recorded" if commit else "unknown",
                      "profile": {"id": profile.id, "version": profile.version, "status": profile.status},
                      "detection": meta.get("layer", {}).get("detection"),
                      "capabilities": profile.capability_matrix()},
            "effective_settings": eff,
            "env": dict(sorted(run.switches.items())),
            "menu_file": dict(sorted(run.menu.items())),
            "save": {"name": scenario.data.get("save"), "tree_sha256": run.provenance.get("save_tree_sha256")},
            "machine": {"os": run.provenance.get("os"), "cpu": run.provenance.get("cpu"),
                        "logical_processors": run.provenance.get("logical_processors"), "gpu": run.adapter,
                        "gpu_memory_mib": run.provenance.get("gpu_memory_mib"), "ram_gib": run.provenance.get("ram_gib")},
            "harness": {"version": __version__},
        },
        "system": run.system or {"status": "not_measured"},
        "collectors": collectors,
        "shader_cache": shader_cache_block(meta, profile, compile_rows),
        "frame_time_source": source,
        "process_scope": {"pid": run.pid, "process_name": run.process_name,
                          "label": "combined game+layer (the title runs inside the layer's process)",
                          "auxiliary_processes": []},
        "segments": segments,
        "shots": shot_rows,
        "run_summary": summary,
        "host_context": host,
        "validity": {"valid": not any(f["severity"] == "invalid" for f in flags.items.values()), "flags": flags.out()},
        "recording": {"video": run.video},
        "notes": notes,
    }
    if run_tod is not None:
        report["run"]["time_of_day"] = run_tod
    return report


def shader_cache_block(meta: dict, profile, rows: list[dict]) -> dict:
    """State of the shader cache before the run (recorded by the harness at launch), whether a warm-up
    pass ran first, and compile activity per segment from the layer's log."""
    before = meta.get("shader_cache") or {"state": "unknown", "evidence": {"notes": ["not recorded for this run"]}}
    src = profile.capabilities.get("shader_compile_log") or None
    return {
        "before_run": before,
        "warmup_pass_before": meta.get("warmup_before"),           # True / False / None (not recorded)
        "this_run_is_warmup": bool(meta.get("warmup_pass")),
        "compiles": {"source": src, "per_segment": rows,
                     "definition": "lines of the layer's 5 s stats line ending inside the segment; 'being made' is the number "
                                   "of pipelines compiling at that moment (a line covers about the 5 s before its stamp)"},
    }


CATEGORIES = ("indoor-static", "indoor-moving", "outdoor-static", "outdoor-moving")
# 0.6.0 paths: a fast camera run that measures streaming (hitches, disk reads, texture uploads). Its shots are
# summarised in their own category and left out of the run's steady-state frame_time and framegen.
STREAMING = "streaming"


def _is_streaming(shot) -> bool:
    return shot.get("category") == STREAMING


def _shot_category(shot) -> str:
    """A shot's category: the path's `streaming`, else area x camera."""
    return STREAMING if _is_streaming(shot) else f"{shot['area']}-{shot['camera']}"


def _pooled_frame_time(run, windows):
    if run.frames is not None:
        pooled = [ms for t, ms in run.frames if any(a <= t < b for a, b in windows)]
        return frame_stats(pooled) if pooled else empty_stats("exact_per_frame")
    lines = [l for l in (run.summary_lines or []) if any(l.t_end - l.span_s >= a and l.t_end <= b for a, b in windows)]
    return _averaged_stats(run, lines) if lines else empty_stats("approx_per_second_summary")


def _averaged_stats(run, lines):
    """Statistics over summary lines, labelled as stats-line averages when they came from them (defect 31)."""
    st = summary_stats(lines)
    return mark_averaged(st) if run.summary_from_stats else st


def _needs_focus(shot) -> bool:
    """0.6.0: a shot that needs the streaming focus (`requires: ["focus"]`)."""
    return "focus" in (shot.get("requires") or [])


def _no_focus_row(r) -> bool:
    """A shot row flagged FOCUS_UNAVAILABLE: left out of the pooled frames (categories, lighting)."""
    return "FOCUS_UNAVAILABLE" in (r.get("flags") or [])


# 0.6.0: the lighting conditions in run order, and how far (game minutes) a held clock may move before CLOCK_NOT_HELD
LIGHTINGS = ("dawn", "day", "dusk", "night")
CLOCK_HOLD_TOLERANCE_MIN = 5


def _clock_minutes(t):
    """"h:m[:s]" -> minutes of the day (seconds dropped); None when it is not a clock reading."""
    if not isinstance(t, str):
        return None
    try:
        p = [int(x.strip()) for x in t.strip().split(":")]
    except ValueError:
        return None
    if not 2 <= len(p) <= 3 or not 0 <= p[0] < 24 or not 0 <= p[1] < 60:
        return None
    return p[0] * 60 + p[1]


def _clock_gap(a, b):
    d = (a - b) % 1440
    return min(d, 1440 - d)


def lighting_of(t):
    """The lighting a time of day gives: dawn 05:00-07:59, day 08:00-17:59, dusk 18:00-20:59, night otherwise."""
    m = _clock_minutes(t)
    if m is None:
        return None
    h = m // 60
    return "dawn" if 5 <= h <= 7 else "day" if 8 <= h <= 17 else "dusk" if 18 <= h <= 20 else "night"


def _shot_time(shot, tod):
    """A shot's requested time of day: its own, else the path's run clock; None without either."""
    t = shot.get("time_of_day") if shot else None
    if isinstance(t, str) and t.strip():
        return t.strip()
    return tod[0] if tod else None


def _shot_clock(run, timeline, seg_id, req, run_set):
    """A measured segment's clock: the time requested, its lighting, whether it was set (the last clock change at
    or before the segment in the timeline, else the run's own setting), the clock read at the start and at the end
    of the window, and a CLOCK_NOT_HELD message when a time that was set moved more than CLOCK_HOLD_TOLERANCE_MIN
    (start or end against the request, or start against end)."""
    def ev(name):
        return next((e for e in run.events if e.get("event") == name and e.get("segment") == seg_id), None)
    pos = {x["id"]: i for i, x in enumerate(timeline)}
    here = pos.get(seg_id, len(timeline) + 1)
    changes = [e for e in run.events if e.get("event") == "shot-time-of-day" and pos.get(e.get("segment"), here + 1) <= here]
    e = changes[-1] if changes else run_set
    in_force = e.get("requested").strip() if e is not None and isinstance(e.get("requested"), str) else None
    if e is None:
        tset, reason = False, "the run recorded no attempt to set it"
    elif in_force != req:
        tset, reason = False, f"the clock in force was {e.get('requested') if in_force is not None else 'not set'}"
    elif e.get("set") is True:
        tset, reason = True, None
    else:
        tset, reason = False, e.get("reason") or "no reason recorded"
    start, end = ev("time-of-day-start"), ev("time-of-day-check")
    ms = _clock_minutes(start.get("observed")) if start else None
    me = _clock_minutes(end.get("observed")) if end else None
    mr = _clock_minutes(req)
    gaps = [_clock_gap(a, b) for a, b in ((ms, mr), (me, mr), (ms, me)) if a is not None and b is not None]
    drift = None
    if gaps and tset and max(gaps) > CLOCK_HOLD_TOLERANCE_MIN:
        o_s = start.get("observed") if start and isinstance(start.get("observed"), str) else "not read"
        o_e = end.get("observed") if end and isinstance(end.get("observed"), str) else "not read"
        drift = (f"the clock was not held at {req}: {o_s} at the start of the window, {o_e} at the end "
                 f"({max(gaps)} game minutes off; tolerance {CLOCK_HOLD_TOLERANCE_MIN})")
    return ({"requested": req, "lighting": lighting_of(req), "set": tset, "reason": reason,
             "observed_at_start": start.get("observed") if start else None,
             "observed_at_end": end.get("observed") if end else None,
             "weather_at_end": end.get("weather") if end else None}, drift)


def _lighting(run, shot_rows, timeline, t0, cut=None) -> dict:
    """The shots summarised by lighting (from each shot's time of day): ids, counts, the times requested, and the
    steady-state shots' measured time and frames pooled over their windows (streaming shots are listed but not
    pooled, as in the run's frame_time). Only the conditions the path has, in run order."""
    seg = {x["id"]: x for x in timeline}
    out = {}
    for light in LIGHTINGS:
        rows = [r for r in shot_rows if (r.get("time_of_day") or {}).get("lighting") == light]
        if not rows:
            continue
        windows = [(t0 + seg[r["measured_segment"]]["start"],
                    min(t0 + seg[r["measured_segment"]]["end"], max(cut, t0 + seg[r["measured_segment"]]["start"]) if cut is not None else math.inf))
                   for r in rows if r["category"] != STREAMING and not _no_focus_row(r) and r["measured_segment"] in seg]
        out[light] = {"shots": [r["id"] for r in rows], "shots_total": len(rows),
                      "shots_valid": sum(1 for r in rows if r["valid"]),
                      "times": sorted({r["time_of_day"]["requested"] for r in rows if isinstance(r["time_of_day"].get("requested"), str)}),
                      "streaming_shots": [r["id"] for r in rows if r["category"] == STREAMING],
                      "measured_s": round(sum(b - a for a, b in windows), 3),
                      "frame_time": _pooled_frame_time(run, windows)}
    return out


def _categories(run, shot_rows, timeline, t0, cut=None) -> dict:
    """Shots summarised by category (area x camera): counts, measured time and frames pooled over their windows
    (cut where the camera pin failed or was lost: `cut`)."""
    seg = {x["id"]: x for x in timeline}
    out = {}
    streaming = any(r["category"] == STREAMING for r in shot_rows)
    for cat in (*CATEGORIES, *((STREAMING,) if streaming else ())):
        rows = [r for r in shot_rows if r["category"] == cat]
        windows = [(t0 + seg[r["measured_segment"]]["start"],
                    min(t0 + seg[r["measured_segment"]]["end"], max(cut, t0 + seg[r["measured_segment"]]["start"]) if cut is not None else math.inf))
                   for r in rows if not _no_focus_row(r) and r["measured_segment"] in seg]
        out[cat] = {"shots": [r["id"] for r in rows], "shots_total": len(rows),
                    "shots_valid": sum(1 for r in rows if r["valid"]),
                    "measured_s": round(sum(b - a for a, b in windows), 3),
                    "dynamic_content_shots": [r["id"] for r in rows if r.get("dynamic_content")],
                    "frame_time": _pooled_frame_time(run, windows)}
    return out


def _disk_cols(run: RunData, a: float, b: float) -> dict[str, list[float]]:
    out: dict[str, list[float]] = {}
    for r in run.disk:
        t = r.get("epoch")
        if t is None or not a <= t < b:
            continue
        for k, v in r.items():
            if k.endswith("disktime_pct") or k == "disk_busy_pct":
                out.setdefault(k, []).append(v)
    return out


def collectors_report(run: RunData) -> list[dict]:
    """Which collectors delivered data for this run (status per collector)."""
    have = {"host_state": bool(run.host_cpu or run.disk or run.pretest),
            "process_memory": bool(run.procmem), "gpu_process_memory": bool(run.gpumem),
            "layer_frame_log": bool(run.frames is not None or run.summary_lines), "nvidia_smi": bool(run.gpu_telemetry),
            "presentmon": ((run.meta.get("external_tools") or {}).get("presentmon") or {}).get("status") == "measured"
                          and getattr(run, "presents", None) is not None}
    out = []
    for c in COLLECTORS.values():
        out.append({"name": c.name, "implementation": c.status, "status": "measured" if have.get(c.name) else "not_measured",
                    "source": c.source, "interval_s": c.interval_s, "external_tool": c.external_tool})
    return out

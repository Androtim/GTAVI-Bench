# SPDX-License-Identifier: GPL-3.0-or-later
"""Frame-time statistics with fixed, documented definitions.

Every definition here is versioned by ``STATS_DEFINITIONS`` and repeated in docs/DESIGN.md
("Frame-time metrics"). Changing a definition means a new definitions id and a new minor
report schema version.

Two inputs are supported:

* ``frame_stats(frame_ms)``: one interval per presented frame (exact).
* ``summary_stats(lines)``: per-second summary lines (frames, median, p95, p99, longest,
  count over 50 ms, count over 100 ms) as some layer builds log them. Percentiles are then
  reconstructed and marked approximate; fields that cannot be derived are ``None`` and
  listed in ``unavailable_fields``.
"""
from __future__ import annotations

import math
from dataclasses import dataclass
from statistics import median
from typing import Iterable, Sequence

STATS_DEFINITIONS = "gtavi-bench/stats/1"
HITCH_THRESHOLDS_MS = (50, 100, 250, 1000)
STUTTER_WINDOW = 30          # frames before the candidate that form its local median
STUTTER_RATIO = 2.0          # a stutter is at least this many times the local median ...
STUTTER_MIN_EXCESS_MS = 8.0  # ... and at least this many milliseconds above it


def percentile(sorted_values: Sequence[float], q: float) -> float:
    """Linear interpolation between closest ranks (Hyndman and Fan type 7, numpy's default).

    ``q`` is a fraction in [0, 1]; ``sorted_values`` must be sorted ascending and non-empty.
    """
    if not sorted_values:
        raise ValueError("percentile of an empty series")
    if not 0.0 <= q <= 1.0:
        raise ValueError(f"q must be in [0, 1], got {q}")
    h = (len(sorted_values) - 1) * q
    lo = math.floor(h)
    hi = min(lo + 1, len(sorted_values) - 1)
    return sorted_values[lo] + (h - lo) * (sorted_values[hi] - sorted_values[lo])


def low_fps(sorted_values: Sequence[float], share: float) -> float:
    """Average frame rate over the slowest ``share`` of frames.

    k = ceil(n * share) slowest frames (at least one); result = 1000 * k / sum(their ms).
    "1% low" is share 0.01, "0.1% low" is share 0.001.
    """
    k = max(1, math.ceil(len(sorted_values) * share - 1e-9))
    worst = sorted_values[-k:]
    return 1000.0 * k / sum(worst)


def stutter_events(frame_ms: Sequence[float]) -> list[tuple[int, float]]:
    """Indices of stutter frames and their excess over the local median (definition stutter/1).

    Frame i (i >= 1) is a stutter when, with m = median of the up to 30 frames before it,
    frame_ms[i] >= 2.0 * m and frame_ms[i] - m >= 8.0 ms.
    """
    out = []
    for i in range(1, len(frame_ms)):
        m = median(frame_ms[max(0, i - STUTTER_WINDOW):i])
        if frame_ms[i] >= STUTTER_RATIO * m and frame_ms[i] - m >= STUTTER_MIN_EXCESS_MS:
            out.append((i, frame_ms[i] - m))
    return out


def _r(x: float | None, nd: int = 3) -> float | None:
    return None if x is None else round(x, nd)


def frame_stats(frame_ms: Iterable[float]) -> dict:
    """Exact statistics over per-frame intervals (milliseconds)."""
    f = [float(x) for x in frame_ms]
    if not f:
        return empty_stats("exact_per_frame")
    s = sorted(f)
    total = sum(f)
    n = len(f)
    st = stutter_events(f)
    hitches = {}
    for t in HITCH_THRESHOLDS_MS:
        over = [x for x in f if x >= t]
        hitches[f"ge_{t}ms"] = {"count": len(over), "bound": "exact", "time_s": _r(sum(over) / 1000.0)}
    return {
        "definitions": STATS_DEFINITIONS,
        "method": "exact_per_frame",
        "frames": n,
        "duration_s": _r(total / 1000.0),
        "mean_ms": _r(total / n),
        "median_ms": _r(percentile(s, 0.5)),
        "min_ms": _r(s[0]),
        "max_ms": _r(s[-1]),
        "p1_ms": _r(percentile(s, 0.01)),
        "p5_ms": _r(percentile(s, 0.05)),
        "p95_ms": _r(percentile(s, 0.95)),
        "p99_ms": _r(percentile(s, 0.99)),
        "p99_9_ms": _r(percentile(s, 0.999)),
        "mean_fps": _r(1000.0 * n / total),
        "low_1pct_fps": _r(low_fps(s, 0.01)),
        "low_0_1pct_fps": _r(low_fps(s, 0.001)),
        "jitter_ms": _r(sum(abs(b - a) for a, b in zip(f, f[1:])) / (n - 1)) if n > 1 else None,
        "hitches": hitches,
        "stutter": {
            "definition": "stutter/1",
            "count": len(st),
            "per_minute": _r(len(st) / (total / 60000.0)),
            "excess_time_share_pct": _r(100.0 * sum(e for _, e in st) / total),
        },
        "approximate_fields": [],
        "unavailable_fields": [],
    }


def empty_stats(method: str) -> dict:
    fields = ["duration_s", "mean_ms", "median_ms", "min_ms", "max_ms", "p1_ms", "p5_ms", "p95_ms", "p99_ms",
              "p99_9_ms", "mean_fps", "low_1pct_fps", "low_0_1pct_fps", "jitter_ms"]
    out = {"definitions": STATS_DEFINITIONS, "method": method, "frames": 0, **{k: None for k in fields},
           "hitches": {f"ge_{t}ms": {"count": None, "bound": "unavailable", "time_s": None} for t in HITCH_THRESHOLDS_MS},
           "stutter": {"definition": "stutter/1", "count": None, "per_minute": None, "excess_time_share_pct": None},
           "approximate_fields": [], "unavailable_fields": fields + ["hitches", "stutter"]}
    return out


@dataclass(frozen=True)
class SummaryLine:
    """One per-second summary line of the layer's log, plus the span it covers."""
    t_end: float          # epoch seconds when the line was written
    span_s: float         # seconds since the previous line (the interval the frames fall in)
    frames: int
    median_ms: float
    p95_ms: float
    p99_ms: float
    longest_ms: float
    over_50: int          # frames strictly longer than 50 ms
    over_100: int         # frames strictly longer than 100 ms


_KNOTS = ((0.0, "median_ms"), (0.5, "median_ms"), (0.95, "p95_ms"), (0.99, "p99_ms"), (1.0, "longest_ms"))


def _reconstruct(line: SummaryLine) -> list[float]:
    """n pseudo-frames whose quantile function runs linearly through the line's known points.

    The lower half is unknown and set to the median, so lower percentiles are not reported.
    """
    pts = [(q, getattr(line, k)) for q, k in _KNOTS]
    out = []
    for j in range(line.frames):
        q = (j + 0.5) / line.frames
        for (q0, v0), (q1, v1) in zip(pts, pts[1:]):
            if q <= q1:
                out.append(v0 + (v1 - v0) * ((q - q0) / (q1 - q0) if q1 > q0 else 0.0))
                break
    if out:
        out[-1] = line.longest_ms  # the longest frame is known exactly
    return out


def summary_stats(lines: Sequence[SummaryLine]) -> dict:
    """Approximate statistics over per-second summary lines."""
    lines = [l for l in lines if l.frames > 0]
    if not lines:
        return empty_stats("approx_per_second_summary")
    frames = sum(l.frames for l in lines)
    duration = sum(l.span_s for l in lines)
    pseudo = sorted(x for l in lines for x in _reconstruct(l))

    def lower_bound(t: float) -> int:
        n = 0
        for l in lines:
            if l.longest_ms >= t:
                n += 1
                if l.median_ms >= t and l.frames > 1:
                    n += (l.frames + 1) // 2 - 1
        return n

    hitches = {
        "ge_50ms": {"count": sum(l.over_50 for l in lines), "bound": "exact_strictly_greater", "time_s": None},
        "ge_100ms": {"count": sum(l.over_100 for l in lines), "bound": "exact_strictly_greater", "time_s": None},
        "ge_250ms": {"count": lower_bound(250), "bound": "lower_bound", "time_s": None},
        "ge_1000ms": {"count": lower_bound(1000), "bound": "lower_bound", "time_s": None},
    }
    return {
        "definitions": STATS_DEFINITIONS,
        "method": "approx_per_second_summary",
        "frames": frames,
        "duration_s": _r(duration),
        "mean_ms": _r(1000.0 * duration / frames),
        "median_ms": _r(percentile(pseudo, 0.5)),
        "min_ms": None,
        "max_ms": _r(max(l.longest_ms for l in lines)),
        "p1_ms": None,
        "p5_ms": None,
        "p95_ms": _r(percentile(pseudo, 0.95)),
        "p99_ms": _r(percentile(pseudo, 0.99)),
        "p99_9_ms": _r(percentile(pseudo, 0.999)),
        "mean_fps": _r(frames / duration),
        "low_1pct_fps": _r(low_fps(pseudo, 0.01)),
        "low_0_1pct_fps": _r(low_fps(pseudo, 0.001)),
        "jitter_ms": None,
        "hitches": hitches,
        "stutter": {"definition": "stutter/1", "count": None, "per_minute": None, "excess_time_share_pct": None},
        "approximate_fields": ["mean_ms", "median_ms", "p95_ms", "p99_ms", "p99_9_ms", "mean_fps",
                               "low_1pct_fps", "low_0_1pct_fps"],
        "unavailable_fields": ["min_ms", "p1_ms", "p5_ms", "jitter_ms", "stutter",
                               "hitches.ge_50ms.time_s", "hitches.ge_100ms.time_s",
                               "hitches.ge_250ms.time_s", "hitches.ge_1000ms.time_s"],
    }


def summary_from_averages(pts: Sequence[tuple[float, float, float]]) -> list[SummaryLine]:
    """Defect 31: summary lines from a layer's stats lines (t, fps, ms), when it logs no per-second
    ``frame times:`` lines (HITMAN-V7, ReVIctory, Leonida). Each line covers the span since the
    previous one with every frame at the interval's mean (see ``mark_averaged``)."""
    out = []
    for (t0, _, _), (t, fps, ms) in zip(pts, pts[1:]):
        span = t - t0
        if not span > 0 or not ms > 0:
            continue
        n = math.floor(fps * span + 0.5) if fps > 0 else math.floor(span * 1000.0 / ms + 0.5)
        out.append(SummaryLine(t_end=t, span_s=span, frames=max(int(n), 1), median_ms=ms, p95_ms=ms, p99_ms=ms,
                               longest_ms=ms, over_50=int(ms > 50.0), over_100=int(ms > 100.0)))
    return out


AVERAGED_METHOD = "approx_stats_line_average"


def mark_averaged(st: dict) -> dict:
    """Label statistics built from ``summary_from_averages`` lines: every value is an estimate."""
    st["method"] = AVERAGED_METHOD
    for h in st["hitches"].values():
        if h["count"] is not None:
            h["bound"] = "estimate"
    if st["frames"] > 0 and "max_ms" not in st["approximate_fields"]:
        st["approximate_fields"].append("max_ms")
    return st


def series_stat(values: Sequence[float], nd: int = 3) -> dict:
    """median / peak / samples of a sampled series (memory, CPU)."""
    v = [float(x) for x in values]
    if not v:
        return {"status": "not_measured", "median": None, "peak": None, "samples": 0}
    return {"status": "measured", "median": round(median(v), nd), "peak": round(max(v), nd), "samples": len(v)}

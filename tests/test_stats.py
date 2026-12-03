# SPDX-License-Identifier: GPL-3.0-or-later
"""Frame-time metrics on series with hand-computed answers (definitions in docs/DESIGN.md)."""
import math

from gtavi_bench.stats import SummaryLine, frame_stats, low_fps, percentile, summary_stats


def close(a, b, tol=1e-3):
    return a is not None and abs(a - b) <= tol


def test_percentile_type7():
    s = [10.0, 20.0, 30.0, 40.0]
    assert close(percentile(s, 0.5), 25.0)
    assert close(percentile(s, 0.01), 10.3)
    assert close(percentile(s, 0.05), 11.5)
    assert close(percentile(s, 0.95), 38.5)
    assert close(percentile(s, 0.99), 39.7)
    assert close(percentile(s, 0.999), 39.97)
    assert percentile([7.0], 0.99) == 7.0


def test_four_frames():
    st = frame_stats([10, 20, 30, 40])
    assert st["frames"] == 4 and close(st["duration_s"], 0.1)
    assert close(st["mean_ms"], 25.0) and close(st["mean_fps"], 40.0)
    assert close(st["median_ms"], 25.0) and close(st["p95_ms"], 38.5)
    assert close(st["low_1pct_fps"], 25.0) and close(st["low_0_1pct_fps"], 25.0)
    assert close(st["jitter_ms"], 10.0)
    # every frame doubles its local median and exceeds it by >= 8 ms: 3 stutters, excess 10+15+20 ms
    assert st["stutter"]["count"] == 3
    assert close(st["stutter"]["excess_time_share_pct"], 45.0)
    assert close(st["stutter"]["per_minute"], 1800.0)
    assert all(h["count"] == 0 and h["bound"] == "exact" for h in st["hitches"].values())
    assert st["approximate_fields"] == [] and st["unavailable_fields"] == []


def test_one_long_frame_in_a_hundred():
    f = [10.0] * 99 + [1000.0]
    st = frame_stats(f)
    assert close(st["mean_ms"], 19.9) and close(st["mean_fps"], 100000 / 1990)
    assert close(st["median_ms"], 10.0) and close(st["max_ms"], 1000.0)
    assert close(st["p99_ms"], 19.9) and close(st["p99_9_ms"], 901.99)
    # 1% of 100 frames is 1 frame: the 1000 ms one, i.e. 1 fps; 0.1% rounds up to that same frame
    assert close(st["low_1pct_fps"], 1.0) and close(st["low_0_1pct_fps"], 1.0)
    for k in ("ge_50ms", "ge_100ms", "ge_250ms", "ge_1000ms"):
        assert st["hitches"][k]["count"] == 1 and close(st["hitches"][k]["time_s"], 1.0)
    assert st["stutter"]["count"] == 1
    assert close(st["stutter"]["excess_time_share_pct"], 100 * 990 / 1990)


def test_hitch_threshold_is_inclusive():
    st = frame_stats([16.0, 50.0, 49.999, 100.0, 99.9])
    assert st["hitches"]["ge_50ms"]["count"] == 3
    assert st["hitches"]["ge_100ms"]["count"] == 1


def test_low_fps_rounds_k_up():
    s = sorted([10.0] * 150 + [20.0, 40.0])
    # 152 frames: k = ceil(1.52) = 2 slowest frames (20 and 40 ms) -> 1000 * 2 / 60
    assert close(low_fps(s, 0.01), 2000 / 60)
    assert close(low_fps(s, 0.001), 25.0)


def test_steady_series_has_no_stutter():
    st = frame_stats([16.6, 16.8, 16.5, 16.7] * 50)
    assert st["stutter"]["count"] == 0 and close(st["mean_fps"], 1000 / 16.65, 1e-2)


def test_summary_lines():
    lines = [SummaryLine(t_end=1.0, span_s=1.0, frames=20, median_ms=50, p95_ms=60, p99_ms=70, longest_ms=80, over_50=9, over_100=0),
             SummaryLine(t_end=2.0, span_s=1.0, frames=3, median_ms=300, p95_ms=900, p99_ms=1100, longest_ms=1200, over_50=3, over_100=3)]
    st = summary_stats(lines)
    assert st["method"] == "approx_per_second_summary" and st["frames"] == 23
    assert close(st["mean_ms"], 2000 / 23) and close(st["mean_fps"], 11.5)
    assert st["max_ms"] == 1200
    assert st["hitches"]["ge_50ms"] == {"count": 12, "bound": "exact_strictly_greater", "time_s": None}
    # line 2: longest >= 250 (1) plus, with the median >= 250, ceil(3/2) - 1 more = 2; >= 1000: just the longest
    assert st["hitches"]["ge_250ms"]["count"] == 2 and st["hitches"]["ge_250ms"]["bound"] == "lower_bound"
    assert st["hitches"]["ge_1000ms"]["count"] == 1
    assert st["p1_ms"] is None and "p1_ms" in st["unavailable_fields"] and "p95_ms" in st["approximate_fields"]
    assert st["median_ms"] <= st["p95_ms"] <= st["p99_ms"] <= st["p99_9_ms"] <= st["max_ms"]


def test_empty_inputs():
    st = frame_stats([])
    assert st["frames"] == 0 and st["mean_ms"] is None and "mean_ms" in st["unavailable_fields"]
    assert summary_stats([])["frames"] == 0
    assert math.isclose(percentile([1.0, 3.0], 0.5), 2.0)

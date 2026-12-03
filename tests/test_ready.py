# SPDX-License-Identifier: GPL-3.0-or-later
"""The ready detector on synthetic stats-line and per-frame sequences."""
from gtavi_bench.ready import Criteria, ReadyDetector


def stats(det, seq, step=5.0):
    """seq: (draws, ms, making) per 5 s stats line."""
    for i, (d, ms, mk) in enumerate(seq):
        t = i * step
        det.compiling(t, mk)
        det.feed(t, d, ms)


def test_ready_after_world_and_quiet():
    det = ReadyDetector(Criteria())
    menu = [(20, 16.7, 0)] * 4
    loading = [(300, 40.0, 3)] * 2
    world = [(3000, 16.6, 2), (3000, 16.7, 1)] + [(3000, 16.7, 0)] * 6
    stats(det, menu + loading + world)
    assert det.world_t == 30.0                      # first line of the unbroken world stretch
    assert det.ready_t is not None and det.ready_t >= det.world_t + 15
    assert det.checks() == {"draws": "applied", "no_compiles": "applied", "frame_time_stable": "applied"}


def test_flapping_draws_never_settle():
    det = ReadyDetector(Criteria())
    stats(det, [(3000, 16.7, 0), (3000, 16.7, 0), (200, 30.0, 0)] * 10)
    assert det.world_t is None and det.ready_t is None
    assert det.last_wait == "draws below the world threshold"


def test_never_ready_while_compiling():
    det = ReadyDetector(Criteria())
    stats(det, [(3000, 16.7, 4)] * 20)
    assert det.world_t == 0.0 and det.ready_t is None
    assert "pipelines being made" in det.last_wait


def test_unstable_frame_time_holds_ready():
    det = ReadyDetector(Criteria())
    stats(det, [(3000, 16.7, 0)] * 3 + [(3000, 33.0, 0), (3000, 16.7, 0)] * 4)
    assert det.world_t == 0.0 and det.ready_t is None
    assert det.last_wait.startswith("frame time not stable")
    stats_more = ReadyDetector(Criteria())
    stats(stats_more, [(3000, 16.7, 0)] * 3 + [(3000, 33.0, 0), (3000, 16.7, 0)] * 4 + [(3000, 16.7, 0)] * 3)
    assert stats_more.ready_t is not None


def test_per_frame_without_compile_source():
    det = ReadyDetector(Criteria(stable_s=2.0, quiet_s=1.0))
    t = 0.0
    for i in range(600):                 # 10 s at 60 fps, world from 1 s on
        det.feed(t, 20 if t < 1.0 else 3000, 16.7)
        t += 1 / 60
    assert abs(det.world_t - 1.0) < 0.02
    assert det.ready_t is not None and det.ready_t < 4.0
    assert det.checks()["no_compiles"] == "not available"

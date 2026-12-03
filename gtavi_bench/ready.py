# SPDX-License-Identifier: GPL-3.0-or-later
"""When is the game in the world and ready for the fixed timeline to start?

Two stages, both from the layer's own logs (no screen capture, no input):

1. **In the world:** every observation has at least `draws_min` draws a frame, without a break,
   for `stable_s` seconds. `world_t` is the start of that stretch. A drop below `draws_min`
   before the scene is ready starts the search again (loading screens and menus draw little).
2. **Ready (quiet):** after the world is up, at the first time `t` when, over the last `quiet_s`
   seconds:
   - every observation still has at least `draws_min` draws;
   - the latest shader/pipeline compile reading (where the layer reports one) is 0;
   - the median frame time is within `ft_tolerance` (15 %) of the median of the `quiet_s`
     seconds before (where the source gives frame times).

Checks whose data the layer does not provide are listed as `not available` and do not hold the
run back. Times are in whatever clock the caller feeds (the layer's elapsed time or epoch seconds).
"""
from __future__ import annotations

from dataclasses import dataclass, field
from statistics import median


@dataclass
class Criteria:
    draws_min: float = 1000.0
    stable_s: float = 15.0
    quiet_s: float = 5.0
    ft_tolerance: float = 0.15

    def describe(self) -> dict:
        return {"draws_min": self.draws_min, "stable_s": self.stable_s, "quiet_s": self.quiet_s,
                "frame_time_tolerance": self.ft_tolerance}


@dataclass
class ReadyDetector:
    crit: Criteria = field(default_factory=Criteria)
    obs: list = field(default_factory=list)            # (t, draws, frame_ms | None)
    compiles: list = field(default_factory=list)       # (t, pipelines being made)
    run_start: float | None = None
    world_t: float | None = None
    ready_t: float | None = None
    resets: int = 0
    last_wait: str | None = None                       # why the scene is not ready yet
    has_frame_times: bool = False

    def compiling(self, t: float, n: int | None) -> None:
        if n is not None:
            self.compiles.append((t, int(n)))

    def feed(self, t: float, draws: float, frame_ms: float | None = None) -> None:
        if self.ready_t is not None:
            return
        self.obs.append((t, float(draws), frame_ms))
        if frame_ms is not None:
            self.has_frame_times = True
        if draws < self.crit.draws_min:
            if self.world_t is not None:
                self.resets += 1
            self.run_start = self.world_t = None
            self.last_wait = "draws below the world threshold"
            return
        if self.run_start is None:
            self.run_start = t
        if self.world_t is None:
            if t - self.run_start >= self.crit.stable_s:
                self.world_t = self.run_start
            else:
                self.last_wait = "not yet in the world for long enough"
                return
        self._check_ready(t)

    def _window(self, a: float, b: float) -> list:
        return [o for o in self.obs if a < o[0] <= b]

    def _check_ready(self, t: float) -> None:
        q = self.crit.quiet_s
        if t - self.run_start < q:
            self.last_wait = "quiet window not complete"
            return
        if self.compiles:
            latest = [c for c in self.compiles if c[0] <= t]
            if latest and latest[-1][1] > 0:
                self.last_wait = f"{latest[-1][1]} pipelines being made"
                return
        if self.has_frame_times:
            cur = [o[2] for o in self._window(t - q, t) if o[2] is not None]
            prev = [o[2] for o in self._window(t - 2 * q, t - q) if o[2] is not None]
            if not cur or not prev:
                self.last_wait = "not enough frame times for the stability check"
                return
            mc, mp = median(cur), median(prev)
            if mp <= 0 or abs(mc - mp) / mp > self.crit.ft_tolerance:
                self.last_wait = f"frame time not stable ({mp:.1f} -> {mc:.1f} ms)"
                return
        self.ready_t = t
        self.last_wait = None

    def checks(self) -> dict:
        return {"draws": "applied",
                "no_compiles": "applied" if self.compiles else "not available",
                "frame_time_stable": "applied" if self.has_frame_times else "not available"}

# SPDX-License-Identifier: GPL-3.0-or-later
"""What a running benchmark is doing, for the launcher's progress panel and the overlay.

The engine reports phases, the fixed timeline and its watchers here; `snapshot()` turns that into
plain values (phase, shot n of N, time to the end, the latest frame time, the game process's
private commit and working set, warnings). Thread-safe; nothing here touches the game.
"""
from __future__ import annotations

import threading
import time

PHASES = {
    "idle": "Idle",
    "preparing": "Preparing",
    "warmup": "Warm-up pass",
    "starting": "Starting the game",
    "loading": "Loading into the world",
    "settling": "Waiting for the scene to settle",
    "measuring": "Measuring",
    "closing": "Closing the game",
    "report": "Writing the report",
    "done": "Done",
    "failed": "Failed",
}


class LiveStatus:
    def __init__(self) -> None:
        self.lock = threading.Lock()
        self.reset()

    def reset(self) -> None:
        with getattr(self, "lock", threading.Lock()):
            self.phase = "idle"
            self.detail = ""
            self.run_label = ""
            self.started = None          # epoch of the whole Run
            self.phase_started = None
            self.t0 = None               # measurement origin
            self.timeline: list[dict] = []
            self.shots: list[dict] = []  # [{id, area, camera}]
            self.watch = None            # FrameWatch or PlayLogWatch (has last_ms)
            self.sampler = None          # Sampler (has latest_mem)
            self.warnings: list[str] = []
            self.result = None
            self.wait_deadline = None    # epoch the current wait gives up at
            self.run_index = (0, 0)      # (n, of) runs in this Run (a warm-up pass counts)

    def set(self, phase: str | None = None, **kw) -> None:
        with self.lock:
            if phase and phase != self.phase:
                self.phase, self.phase_started = phase, time.time()
                if self.started is None:
                    self.started = self.phase_started
            for k, v in kw.items():
                setattr(self, k, v)

    def warn(self, text: str) -> None:
        with self.lock:
            if text not in self.warnings:
                self.warnings.append(text)

    def snapshot(self, now: float | None = None) -> dict:
        now = time.time() if now is None else now
        with self.lock:
            shot_i, shot, seg_left, ends_in = None, None, None, None
            if self.t0 is not None and self.timeline:
                rel = now - self.t0
                end = self.timeline[-1]["end"]
                ends_in = max(0.0, end - rel)
                ids = [s["id"] for s in self.shots]
                for seg in self.timeline:
                    if seg["start"] <= rel < seg["end"]:
                        if seg.get("shot") in ids:
                            shot_i = ids.index(seg["shot"])
                            shot = self.shots[shot_i]
                        seg_left = seg["end"] - rel
                        break
            ms = getattr(self.watch, "last_ms", None) if self.watch is not None else None
            mem = dict(getattr(self.sampler, "latest_mem", None) or {}) if self.sampler is not None else {}

            def gib(k):
                try:
                    return round(int(float(mem[k])) / 2**30, 2)
                except (KeyError, ValueError, TypeError):
                    return None
            total = self.timeline[-1]["end"] if self.timeline else None
            return {
                "phase": self.phase, "phase_label": PHASES.get(self.phase, self.phase), "detail": self.detail,
                "run_label": self.run_label, "run_index": list(self.run_index),
                "elapsed_s": None if self.started is None else round(now - self.started, 1),
                "phase_elapsed_s": None if self.phase_started is None else round(now - self.phase_started, 1),
                "wait_left_s": None if self.wait_deadline is None else round(max(0.0, self.wait_deadline - now), 1),
                "shot_index": shot_i, "shot_count": len(self.shots), "shot": shot,
                "segment_left_s": None if seg_left is None else round(seg_left, 1),
                "ends_in_s": None if ends_in is None else round(ends_in, 1),
                "progress": None if (ends_in is None or not total) else round(1.0 - ends_in / total, 4),
                "frame_ms": None if ms is None else round(float(ms), 2),
                "private_commit_gib": gib("private_bytes"), "working_set_gib": gib("working_set"),
                "warnings": list(self.warnings), "result": self.result,
            }


LIVE = LiveStatus()

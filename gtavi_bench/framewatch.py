# SPDX-License-Identifier: GPL-3.0-or-later
"""Follow the layer's logs while the game runs: world entry, and the clock alignment of the frame log.

`FrameWatch` tails a per-frame CSV (adapter `[frame_log]` kind `csv-header`). Two results:

- **World entry**: the first frame of an unbroken stretch of at least `stable_s` seconds in which
  every frame has at least `draws_min` draws (a 3D scene rather than menus or loading screens).
- **Alignment** (when the CSV has no host-clock column): each time a new row is seen, the harness
  notes `seen_at - elapsed_ms / 1000`. A row is always seen after its frame was presented, so each
  value is an upper bound of the epoch of `elapsed_ms = 0`; the smallest one is kept. Its error is
  the delay of the quickest observation: about the polling interval (0.05 s) when the layer writes
  each row promptly, more when it buffers. `bound_s` reports the spread of the smallest values.

`PlayLogWatch` does the same world detection from the layer's 5 s stats line, for layers without
a per-frame log.
"""
from __future__ import annotations

import csv
import io
import threading
import time
from pathlib import Path

from .framelogs import parse_stats_line
from .runfolder import _log_ts


class _Tail:
    def __init__(self, path: Path):
        self.path, self.pos, self.rest = Path(path), 0, ""

    def lines(self) -> list[str]:
        try:
            with open(self.path, "rb") as f:
                f.seek(self.pos)
                data = f.read()
        except OSError:
            return []
        if not data:
            return []
        self.pos += len(data)
        text = self.rest + data.decode("utf-8", errors="replace")
        parts = text.split("\n")
        self.rest = parts.pop()
        return [p.rstrip("\r") for p in parts]


class FrameWatch:
    def __init__(self, path: Path, spec: dict, draws_min: float = 1000, stable_s: float = 15.0, poll_s: float = 0.05):
        self.tail = _Tail(path)
        cols = spec.get("columns", {})
        self.c_ms = cols.get("frame_ms", "frame_ms")
        self.c_el = cols.get("elapsed_ms", "elapsed_ms")
        self.c_ep = cols.get("epoch_us")
        self.c_dr = cols.get("draws", "draws")
        self.draws_min, self.stable_s, self.poll_s = draws_min, stable_s, poll_s
        self.header: list[str] | None = None
        self.rows = 0
        self.first_seen: float | None = None
        self.origin: float | None = None          # epoch of elapsed_ms = 0 (smallest upper bound)
        self._origins: list[float] = []
        self.last_el: float | None = None
        self._run_start_el: float | None = None
        self.world_el: float | None = None
        self.has_draws = False
        self._stop = threading.Event()
        self._thread: threading.Thread | None = None
        self.lock = threading.Lock()

    def feed(self, lines: list[str], seen_at: float) -> None:
        for line in lines:
            if not line.strip():
                continue
            if self.header is None:
                self.header = next(csv.reader(io.StringIO(line)))
                self.has_draws = self.c_dr in self.header
                continue
            vals = next(csv.reader(io.StringIO(line)))
            if len(vals) != len(self.header):
                continue
            r = dict(zip(self.header, vals))
            try:
                el = float(r[self.c_el]) if r.get(self.c_el) not in (None, "") else None
                if self.c_ep and r.get(self.c_ep):
                    el_epoch = int(r[self.c_ep]) / 1e6
                else:
                    el_epoch = None
            except ValueError:
                continue
            self.rows += 1
            if self.first_seen is None:
                self.first_seen = seen_at
            if el is None and el_epoch is None:
                continue
            if el_epoch is not None:
                el = (el_epoch - (self.origin or el_epoch)) * 1000.0 if el is None else el
                if self.origin is None:
                    self.origin = el_epoch - el / 1000.0
            else:
                cand = seen_at - el / 1000.0
                self._origins.append(cand)
                if self.origin is None or cand < self.origin:
                    self.origin = cand
            self.last_el = el
            if self.has_draws and self.world_el is None:
                try:
                    d = float(r[self.c_dr])
                except ValueError:
                    continue
                if d >= self.draws_min:
                    if self._run_start_el is None:
                        self._run_start_el = el
                    elif (el - self._run_start_el) / 1000.0 >= self.stable_s:
                        self.world_el = self._run_start_el
                else:
                    self._run_start_el = None

    def poll(self) -> None:
        lines = self.tail.lines()
        if lines:
            with self.lock:
                self.feed(lines, time.time())

    def start(self) -> "FrameWatch":
        def loop():
            while not self._stop.is_set():
                self.poll()
                self._stop.wait(self.poll_s)
        self._thread = threading.Thread(target=loop, name="framewatch", daemon=True)
        self._thread.start()
        return self

    def stop(self) -> None:
        self._stop.set()
        if self._thread:
            self._thread.join(timeout=5)
        self.poll()

    @property
    def world_t(self) -> float | None:
        """Epoch of the first frame of the stable world stretch."""
        with self.lock:
            if self.world_el is None or self.origin is None:
                return None
            return self.origin + self.world_el / 1000.0

    def alignment(self) -> dict:
        with self.lock:
            best = sorted(self._origins)[:5]
            return {"method": "host epoch column" if self.c_ep else "tail-sampled upper bound",
                    "frames_epoch_origin_s": self.origin,
                    "observations": len(self._origins),
                    "bound_s": round(best[-1] - best[0], 4) if len(best) > 1 else None,
                    "poll_s": self.poll_s}


class PlayLogWatch:
    """World entry from the layer's 5 s stats line (`<fps> fps, <ms> ms/frame (...), <n> draws/frame`)."""

    def __init__(self, path: Path, draws_min: float = 1000, windows: int = 3):
        self.tail = _Tail(path)
        self.draws_min, self.windows = draws_min, windows
        self.recent: list[tuple[float, float]] = []
        self.world_t: float | None = None
        self.lines_seen = 0

    def poll(self) -> None:
        for line in self.tail.lines():
            h = parse_stats_line(line) if "draws/frame" in line else None
            if not h:
                continue
            t = _log_ts(line) or time.time()
            self.lines_seen += 1
            self.recent = (self.recent + [(t, float(h["draws"]))])[-self.windows:]
            if self.world_t is None and len(self.recent) == self.windows and all(d >= self.draws_min for _, d in self.recent):
                self.world_t = self.recent[0][0]

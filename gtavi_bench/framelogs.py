# SPDX-License-Identifier: GPL-3.0-or-later
"""Readers for the per-frame logs layers write, chosen by the adapter profile's [frame_log] kind.

Every reader returns [(epoch seconds of the present, frame time ms)] on the harness clock.
Formats (interfaces only, from each layer family's documentation or the interface survey):

- ``csv-header``: a CSV with a header row; `frame_ms` gives the frame time; time from an
  epoch-microseconds column (`epoch_us`, exact) or from `elapsed_ms` plus the run's
  `frames_epoch_origin_s` (estimated alignment).
- ``frame-epoch-us``: lines ``<frame> <microseconds since 1970>``; frame time = difference of
  consecutive stamps (the first line opens the series and yields no frame).
- ``present-trace``: integer columns per present, microseconds since the first; the Present-call
  column (default index 4) is differenced; needs `frames_epoch_origin_s`.
- ``stats-line-5s``: no per-frame data: the play log's average line
  ``<fps> fps, <ms> ms/frame (...), <n> draws/frame`` (see `parse_stats_line`).
"""
from __future__ import annotations

import csv
import re
from pathlib import Path

STATS_LINE = re.compile(r"(?:^|[\s:])([\d.]+) fps, ([\d.]+) ms/frame.*?([\d.]+) draws/frame")
# every wording: "dropped <d> draws or dispatches (<n> being made)" (VIctory, Darner) and
# "dropped <d> without a host pipeline (<n> being made)" (longroad, HITMAN-V7, Leonida), and MiniVI's
# "(<n> being made, <k> repeat-waits skipped)" (714cf5f host.rs), and larp's "dropped per frame: <d> without
# a host pipeline (<n> being made)" (larp 85b5b41 larp-gpu host.rs:12205-12210)
BEING_MADE = re.compile(r"dropped (?:per frame: )?[\d.]+ [^()]*\((\d+) being made[,)]")


def elapsed_ms_per_unit(col: str) -> float:
    """Milliseconds per unit of an elapsed-time column, told by its name: `*_s` (jaxe-amd's
    `elapsed_s`) is seconds, any other (`elapsed_ms`) milliseconds."""
    return 1000.0 if col.endswith("_s") else 1.0


def read_csv_header(path: Path, columns: dict, origin_s: float | None = None) -> list[tuple[float, float]]:
    ms_col = columns.get("frame_ms", "frame_ms")
    epoch_col, elapsed_col = columns.get("epoch_us"), columns.get("elapsed_ms", "elapsed_ms")
    out = []
    with open(path, encoding="utf-8", newline="") as f:
        for r in csv.DictReader(f):
            ms = r.get(ms_col)
            if ms in (None, ""):
                continue
            if epoch_col and r.get(epoch_col):
                t = int(r[epoch_col]) / 1e6
            elif origin_s is not None and r.get(elapsed_col) not in (None, ""):
                t = origin_s + float(r[elapsed_col]) * elapsed_ms_per_unit(elapsed_col) / 1000.0
            else:
                raise ValueError(f"{path.name}: no {epoch_col or 'epoch'} column and no frames_epoch_origin_s to place {elapsed_col}")
            out.append((t, float(ms)))
    return out


def read_frame_epoch_us(path: Path) -> list[tuple[float, float]]:
    out, prev = [], None
    with open(path, encoding="utf-8", errors="replace") as f:
        for line in f:
            parts = line.split()
            if len(parts) != 2 or not parts[0].isdigit() or not parts[1].isdigit():
                continue
            us = int(parts[1])
            if prev is not None and us > prev:
                out.append((us / 1e6, (us - prev) / 1000.0))
            prev = us
    return out


def read_present_trace(path: Path, origin_s: float, column: int = 4) -> list[tuple[float, float]]:
    out, prev = [], None
    with open(path, encoding="utf-8", errors="replace") as f:
        for line in f:
            parts = [p.strip() for p in line.split(",")]
            if len(parts) <= column or not all(p.isdigit() for p in parts):
                continue          # header or partial line
            us = int(parts[column])
            if prev is not None and us > prev:
                out.append((origin_s + us / 1e6, (us - prev) / 1000.0))
            prev = us
    return out


def parse_stats_line(line: str) -> dict | None:
    """The 5 s average line of every VIctory-derived layer: fps, ms/frame, draws/frame and, where
    the layer prints it, the number of pipelines being made at that moment (a compile gauge)."""
    m = STATS_LINE.search(line)
    if not m:
        return None
    out = {"fps": float(m.group(1)), "ms": float(m.group(2)), "draws": float(m.group(3)), "making": None}
    b = BEING_MADE.search(line)
    if b:
        out["making"] = int(b.group(1))
    return out


def read(kind: str, path: Path, spec: dict, origin_s: float | None) -> list[tuple[float, float]]:
    if kind == "csv-header":
        return read_csv_header(path, spec.get("columns", {}), origin_s)
    if kind == "frame-epoch-us":
        return read_frame_epoch_us(path)
    if kind == "present-trace":
        if origin_s is None:
            raise ValueError("present-trace needs frames_epoch_origin_s")
        return read_present_trace(path, origin_s, spec.get("column", 4))
    raise ValueError(f"no per-frame reader for frame log kind {kind!r}")

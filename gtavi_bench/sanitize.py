# SPDX-License-Identifier: GPL-3.0-or-later
"""Copy the parts of a recorded legacy run that reports need, without machine-specific details.

Output keeps the legacy file names, so ``report-from-run`` reads it like the original. What is
removed: absolute paths (reduced to ``<path>/<basename>``), machine names in counter paths,
other processes' names (host CPU top list), launch command lines, camera matrix bytes, and every
play-log line the report does not use. The video is not copied: ``video.ref.json`` records its
name, size and SHA-256 so the report can point to the original.
"""
from __future__ import annotations

import csv
import io
import json
import re
from pathlib import Path

from . import __version__
from .runfolder import _TIMES, _HOST, _WINDOW, _ADAPTER, _PRESSURE, sha256_file
from .scrub import scrub, scrub_obj

KEEP_EVENT_FIELDS = {"t", "event", "pid", "after_s", "info", "phase", "fps", "draws", "seconds", "frames", "reason",
                     "close_via", "graceful", "graceful_s", "stopped", "action", "why", "change", "settings", "key",
                     "hold", "samples", "changed_samples", "max_abs_dev", "freeze_clock", "rc", "log_t"}
DROP_EVENTS = {"log-memory-pressure", "log-window-ready"}   # their lines are kept in the play log instead


def _events(src: Path) -> str:
    out = []
    for line in src.read_text(encoding="utf-8").splitlines():
        if not line.strip():
            continue
        e = json.loads(line)
        if e.get("event") in DROP_EVENTS:
            continue
        e = {k: v for k, v in e.items() if k in KEEP_EVENT_FIELDS}
        if isinstance(e.get("info"), dict):
            e["info"] = {k: v for k, v in e["info"].items() if k in ("minimized", "foreground", "client")}
        out.append(json.dumps(scrub_obj(e)))
    return "\n".join(out) + "\n"


def _play_log(src: Path, t_from: str | None, t_to: str | None) -> str:
    out = []
    with open(src, encoding="utf-8", errors="replace") as f:
        for line in f:
            if line.startswith("# console=") or line.startswith("# version=") and " console=" in line:
                out.append(scrub(line.rstrip("\n")))
                continue
            ts = line[:27]
            if t_from and ts[:26] < t_from or t_to and ts[:26] > t_to:
                continue
            if _TIMES.search(line) or _HOST.search(line) or _WINDOW.search(line):
                out.append(scrub(line.rstrip("\n")))
            elif _PRESSURE in line:
                out.append(scrub(line[:line.index(_PRESSURE) + len(_PRESSURE)]))
            elif _ADAPTER.search(line):
                m = _ADAPTER.search(line)
                out.append(f"{line[:27]}  INFO victory_gpu::host: adapter={m.group(1)} own_memory_mb={m.group(2)}")
            elif "victory_gpu::live: live: stretch" in line:
                out.append(scrub(line.rstrip("\n")))
    return "\n".join(out) + "\n"


def _typeperf(src: Path) -> str:
    text = src.read_text(encoding="utf-8", errors="replace")
    rows = list(csv.reader(io.StringIO(text)))
    if rows:
        head = rows[0]
        head[0] = re.sub(r"\)\s*\(.*?\)\((-?\d+)\)$", r") (TZ)(\1)", head[0])
        rows[0] = [scrub(h) for h in head]
    buf = io.StringIO()
    csv.writer(buf, quoting=csv.QUOTE_ALL, lineterminator="\n").writerows(rows)
    return buf.getvalue()


def _hostcpu(src: Path) -> str:
    rows = list(csv.DictReader(io.StringIO(src.read_text(encoding="utf-8-sig"))))
    buf = io.StringIO()
    w = csv.writer(buf, lineterminator="\n")
    w.writerow(["epoch", "host_cpu_pct", "victory_cpu_pct"])
    for r in rows:
        w.writerow([r.get("epoch"), r.get("host_cpu_pct"), r.get("victory_cpu_pct")])
    return buf.getvalue()


def _camera(src: Path, every: int) -> str:
    lines = src.read_text(encoding="utf-8").splitlines()
    return "\n".join([lines[0]] + lines[1::every]) + "\n"


def sanitize(src: Path, dst: Path, every_camera: int = 4, t_from: str | None = None, t_to: str | None = None) -> list[str]:
    """Write a sanitised copy of ``src`` into ``dst`` (created; must not exist). Returns the files written."""
    src, dst = Path(src), Path(dst)
    if dst.exists():
        raise FileExistsError(f"{dst} exists")
    dst.mkdir(parents=True)
    written = []

    def put(name: str, text: str):
        (dst / name).write_text(text, encoding="utf-8", newline="\n")
        written.append(name)

    put("events.jsonl", _events(src / "events.jsonl"))
    put("play-log.log", _play_log(src / "play-log.log", t_from, t_to))
    if (src / "pidmem.csv").is_file():
        put("pidmem.csv", (src / "pidmem.csv").read_text(encoding="utf-8"))
    if (src / "mem.csv").is_file():
        put("mem.csv", _typeperf(src / "mem.csv"))
    if (src / "hostcpu.csv").is_file():
        put("hostcpu.csv", _hostcpu(src / "hostcpu.csv"))
    if (src / "dsamp.csv").is_file():
        put("dsamp.csv", (src / "dsamp.csv").read_text(encoding="utf-8-sig"))
    if (src / "camera-hold.csv").is_file():
        put("camera-hold.csv", _camera(src / "camera-hold.csv", every_camera))
    if (src / "gate.json").is_file():
        g = json.loads((src / "gate.json").read_text(encoding="utf-8"))
        put("gate.json", json.dumps({"layer_sha256": g.get("layer_sha256"), "game_sha256": g.get("game_sha256")}, indent=1) + "\n")
    if (src / "victory-settings.txt").is_file():
        put("victory-settings.txt", scrub((src / "victory-settings.txt").read_text(encoding="utf-8")))
    if (src / "stdout.txt").is_file():
        with open(src / "stdout.txt", encoding="utf-8", errors="replace") as f:
            head = [l.rstrip("\n") for _, l in zip(range(40), f)]
        keep = [scrub(l) for l in head if re.match(r"^(build|upscaling|display|title patch)\s", l)]
        put("stdout.txt", "\n".join(keep) + "\n")

    put("source.json", json.dumps({"source_run": src.name, "sanitized_by": f"gtavi-bench {__version__}",
                                   "camera_rows_kept": f"1 in {every_camera}"}, indent=1) + "\n")
    video = src / "video.mp4"
    if video.is_file():
        put("video.ref.json", json.dumps({"path": "video.mp4", "bytes": video.stat().st_size,
                                          "sha256": sha256_file(video), "source_run": src.name}, indent=1) + "\n")
    return written

# SPDX-License-Identifier: GPL-3.0-or-later
"""Read a recorded run folder into one structure the report builder uses.

Two layouts are understood:

* ``gtavi-bench/run/1``: what this harness writes (``run.json``, per-frame ``frames.csv``,
  ``markers.jsonl``, ``procmem.csv``, optional ``gpumem.csv``, ``host.csv``, ``events.jsonl``).
* ``legacy-bench``: run folders of the earlier in-house automation (``events.jsonl``,
  ``play-log.log`` with per-second ``frame times:`` lines, ``pidmem.csv``, typeperf ``mem.csv``,
  ``hostcpu.csv``, ``dsamp.csv``, ``camera-hold.csv``, ``gate.json``). Sanitised copies of such
  folders (``gtavi_bench sanitize``) keep the same names.

Nothing here starts, attaches to or reads a game process: it reads files only.
"""
from __future__ import annotations

import csv
import hashlib
import json
import re
from dataclasses import dataclass, field
from datetime import datetime, timedelta, timezone
from pathlib import Path

from . import framelogs
from .framelogs import parse_stats_line
from .scrub import scrub
from .stats import SummaryLine, summary_from_averages

NATIVE_SCHEMA = "gtavi-bench/run/1"

_TS = re.compile(r"^(\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d\.\d+)Z")
_TIMES = re.compile(r"frame times: (\d+) frames, median ([\d.]+) ms, p95 ([\d.]+), p99 ([\d.]+), longest ([\d.]+); "
                    r"(\d+) over 50 ms, (\d+) over 100 ms")
_HOST = re.compile(r"victory_gpu::host: ([\d.]+) fps, ([\d.]+) ms/frame.*?(\d+) draws/frame")
_WINDOW = re.compile(r"presenting to a window width=(\d+) height=(\d+)")
_ADAPTER = re.compile(r"adapter=(.+?) own_memory_mb=(\d+)")
_PRESSURE = "host memory pressure: limiting"
_PDH_BIAS = re.compile(r"\((-?\d+)\)\"?$")
_SWITCH = re.compile(r"(?:^| )(VICTORY_[A-Z0-9_]+)=(.*?)(?= VICTORY_[A-Z0-9_]+=|$)")
WORLD_DRAWS = 1000      # a stats line with at least this many draws a frame counts as in the world


def _log_ts(line: str) -> float | None:
    m = _TS.match(line)
    if not m:
        return None
    return datetime.strptime(m.group(1)[:26], "%Y-%m-%dT%H:%M:%S.%f").replace(tzinfo=timezone.utc).timestamp()


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


@dataclass
class RunData:
    layout: str
    folder: Path
    run_id: str
    process_name: str = "victory.exe"
    pid: int | None = None
    frames: list[tuple[float, float]] | None = None          # (epoch of the present, frame ms)
    presents: list[tuple[float, float]] | None = None        # present-trace.csv (displayed frames), when recorded
    presents_reason: str | None = None                        # why `presents` is None
    summary_lines: list[SummaryLine] | None = None
    summary_from_stats: bool = False   # summary_lines built from the stats lines' averages (defect 31)
    host_lines: list[dict] = field(default_factory=list)      # per-5 s layer stats (fps, draws)
    procmem: list[dict] = field(default_factory=list)         # epoch + byte counters (+ cumulative faults)
    gpumem: list[tuple[float, float | None, float | None]] = field(default_factory=list)  # epoch, dedicated, shared bytes
    proc_cpu: list[tuple[float, float]] = field(default_factory=list)   # epoch, % of all logical processors
    host_cpu: list[tuple[float, float]] = field(default_factory=list)   # epoch, whole-machine CPU %
    disk: list[dict] = field(default_factory=list)
    camera: list[dict] = field(default_factory=list)
    events: list[dict] = field(default_factory=list)
    markers: list[dict] = field(default_factory=list)
    switches: dict[str, str] = field(default_factory=dict)    # effective layer switches (sanitised)
    menu: dict[str, str] = field(default_factory=dict)        # the layer's settings-menu file
    console: str | None = None
    output_size: tuple[int, int] | None = None
    adapter: str | None = None
    log_times: list[float] = field(default_factory=list)      # every play-log timestamp (for gaps)
    pressure_times: list[float] = field(default_factory=list)
    provenance: dict = field(default_factory=dict)
    gpu_telemetry: list[dict] = field(default_factory=list)   # epoch + gpu_util_pct, clocks, temp, power
    busiest_core: list[tuple[float, float]] = field(default_factory=list)
    system: dict | None = None        # system.json (specs), when the run recorded it
    pretest: dict | None = None       # pretest.json (host state before launch)
    meta: dict = field(default_factory=dict)   # run.json (native runs): overrides, layer detection, output, collectors
    video: dict = field(default_factory=dict)
    files: list[dict] = field(default_factory=list)

    def event(self, name: str, **match) -> dict | None:
        for e in self.events:
            if e.get("event") == name and all(e.get(k) == v for k, v in match.items()):
                return e
        return None

    @property
    def t_launch(self) -> float | None:
        e = self.event("launch")
        return e["t"] if e else None

    @property
    def t_first_3d_frame(self) -> float | None:
        e = self.event("nav-done") or self.event("first_3d_frame") or self.event("world")  # "world": run folders before the rename
        if e:
            return e["t"]
        for h in self.host_lines:
            if h["draws"] >= WORLD_DRAWS:
                return h["t"]
        return None

    @property
    def t_pin(self) -> float | None:
        e = self.event("camfreeze", action="patch") or self.event("camera-pinned")
        return e["t"] if e else None


def detect(folder: Path) -> str:
    run_json = folder / "run.json"
    if run_json.is_file():
        schema = json.loads(run_json.read_text(encoding="utf-8")).get("schema")
        if schema == NATIVE_SCHEMA:
            return NATIVE_SCHEMA
        raise ValueError(f"{run_json}: unknown run schema {schema!r}")
    if (folder / "events.jsonl").is_file() and (folder / "play-log.log").is_file():
        return "legacy-bench"
    raise ValueError(f"{folder}: neither a {NATIVE_SCHEMA} run (run.json) nor a legacy bench run "
                     "(events.jsonl + play-log.log)")


def load(folder: Path, hash_video: bool = True) -> RunData:
    folder = Path(folder)
    layout = detect(folder)
    run = _load_native(folder) if layout == NATIVE_SCHEMA else _load_legacy(folder)
    _load_present_trace(run, folder)
    for name, attr in (("system.json", "system"), ("pretest.json", "pretest")):
        f = folder / name
        if f.is_file():
            setattr(run, attr, json.loads(f.read_text(encoding="utf-8")))
    run.files = _file_list(folder)
    run.video = _video(folder, hash_video)
    return run


def _load_present_trace(run: RunData, folder: Path) -> None:
    """The layer's present trace (one row per Present call, generated frames included), for the
    framegen counts. run.json may name it (``present_trace``: file, column, origin_s); the
    default is ``present-trace.csv``, column 4, placed on the clock by ``clock.frames_epoch_origin_s``."""
    spec = run.meta.get("present_trace") or {}
    name = spec.get("file", "present-trace.csv")
    p = folder / name
    if not p.is_file():
        run.presents_reason = "no present trace recorded"
        return
    origin = spec.get("origin_s", run.meta.get("clock", {}).get("frames_epoch_origin_s"))
    if origin is None:
        run.presents_reason = f"{name} has no clock origin (run.json clock.frames_epoch_origin_s)"
        return
    run.presents = framelogs.read_present_trace(p, float(origin), spec.get("column", 4))


def _file_list(folder: Path) -> list[dict]:
    keep = ("run.json", "frames.csv", "markers.jsonl", "procmem.csv", "gpumem.csv", "host.csv", "events.jsonl",
            "play-log.log", "pidmem.csv", "mem.csv", "hostcpu.csv", "dsamp.csv", "camera-hold.csv", "gate.json",
            "victory-settings.txt", "source.json", "system.json", "pretest.json", "gpu.csv",
            "frame-times.txt", "present-trace.csv")
    out = []
    for name in keep:
        p = folder / name
        if p.is_file():
            out.append({"name": name, "bytes": p.stat().st_size, "sha256": sha256_file(p)})
    return out


def _video(folder: Path, hash_video: bool) -> dict:
    p = folder / "video.mp4"
    if p.is_file():
        return {"path": "video.mp4", "present": True, "bytes": p.stat().st_size,
                "sha256": sha256_file(p) if hash_video else None}
    ref = folder / "video.ref.json"   # written by `sanitize`: the original stays with the source run
    if ref.is_file():
        d = json.loads(ref.read_text(encoding="utf-8"))
        return {"path": d.get("path", "video.mp4"), "present": False, "bytes": d.get("bytes"), "sha256": d.get("sha256"),
                "note": "recording kept with the source run, not in this folder"}
    return {"path": None, "present": False, "bytes": None, "sha256": None, "note": "no recording found"}


def _read_events(path: Path) -> list[dict]:
    if not path.is_file():
        return []
    return [json.loads(l) for l in path.read_text(encoding="utf-8").splitlines() if l.strip()]


def _read_pidmem(path: Path) -> list[dict]:
    if not path.is_file():
        return []
    rows = []
    with open(path, encoding="utf-8-sig", newline="") as f:
        for r in csv.DictReader(f):
            try:
                row = {"t": float(r["epoch"]), "working_set": float(r["working_set"]),
                       "private_working_set": float(r["private_working_set"]) if r.get("private_working_set") else None,
                       "private_bytes": float(r["private_bytes"]),
                       "shared_commit": float(r["shared_commit"]) if r.get("shared_commit") else None,
                       "page_faults": float(r["page_faults"]) if r.get("page_faults") else None,
                       "hard_faults": float(r["proc_hard_faults"]) if r.get("proc_hard_faults") not in (None, "", "-1") else None,
                       "host_available_mb": float(r["host_available_mb"]) if r.get("host_available_mb") else None,
                       "host_pages_input_s": float(r["host_pages_input_s"]) if r.get("host_pages_input_s") else None,
                       "io_read_bytes": float(r["io_read_bytes"]) if r.get("io_read_bytes") else None,
                       "io_write_bytes": float(r["io_write_bytes"]) if r.get("io_write_bytes") else None}
            except (KeyError, ValueError):
                continue
            rows.append(row)
    return rows


def _read_typeperf(path: Path) -> tuple[list, list]:
    """GPU dedicated/shared bytes and process CPU (% of one core) from a typeperf CSV.

    Counter names may be localised; GPU Process Memory counters are matched by their English
    names, which Windows does not translate. The first column header holds the time zone bias in
    minutes (UTC = local + bias).
    """
    if not path.is_file():
        return [], []
    with open(path, encoding="utf-8", errors="replace", newline="") as f:
        rows = list(csv.reader(f))
    if not rows:
        return [], []
    head = rows[0]
    m = _PDH_BIAS.search(head[0].strip())
    bias = int(m.group(1)) if m else 0
    ded = next((i for i, h in enumerate(head) if h.endswith("\\Dedicated Usage")), None)
    sha = next((i for i, h in enumerate(head) if h.endswith("\\Shared Usage")), None)
    cpu = next((i for i, h in enumerate(head) if "processor" in h.lower() or "processeur" in h.lower()), None)
    gpu, proc = [], []
    for r in rows[1:]:
        try:
            local = datetime.strptime(r[0], "%m/%d/%Y %H:%M:%S.%f")
        except (ValueError, IndexError):
            continue
        t = (local + timedelta(minutes=bias)).replace(tzinfo=timezone.utc).timestamp()

        def num(i):
            try:
                return float(r[i]) if i is not None and r[i].strip() else None
            except (ValueError, IndexError):
                return None
        if ded is not None or sha is not None:
            gpu.append((t, num(ded), num(sha)))
        c = num(cpu)
        if c is not None:
            proc.append((t, c))
    return gpu, proc


def _read_simple_csv(path: Path) -> list[dict]:
    if not path.is_file():
        return []
    with open(path, encoding="utf-8-sig", newline="") as f:
        return [r for r in csv.DictReader(f)]


def is_switch_line(line: str) -> bool:
    """A `play` switch line: '# console=... switches: ...', or MiniVI's '# version=<v> console=... switches: ...'."""
    return re.match(r"# (?:version=\S+ )?console=", line) is not None and "switches:" in line


def _parse_switch_line(line: str) -> tuple[str | None, dict]:
    """'# console=series-x build=release switches: A=1 B=2' -> ('series-x', {...})."""
    console = None
    m = re.search(r"console=(\S+)", line)
    if m:
        console = m.group(1)
    sw = {}
    if "switches:" in line:
        # Values may hold spaces (VICTORY_MENU_ARGS is a whole command line): a value runs up to the
        # next ' VICTORY_NAME=' at the top level.
        for m in _SWITCH.finditer(line.split("switches:", 1)[1].strip()):
            sw[m.group(1)] = scrub(m.group(2).strip())
    return console, sw


def _parse_play_log(run: RunData, path: Path) -> None:
    prev_t = None
    lines: list[SummaryLine] = []
    with open(path, encoding="utf-8", errors="replace") as f:
        for line in f:
            if is_switch_line(line) and not run.switches:
                run.console, run.switches = _parse_switch_line(line)
                continue
            t = _log_ts(line)
            if t is None:
                continue
            run.log_times.append(t)
            if "frame times:" in line:
                m = _TIMES.search(line)
                if m:
                    span = (t - prev_t) if prev_t is not None else None
                    prev_t = t
                    if span is not None:
                        lines.append(SummaryLine(t_end=t, span_s=span, frames=int(m.group(1)), median_ms=float(m.group(2)),
                                                 p95_ms=float(m.group(3)), p99_ms=float(m.group(4)),
                                                 longest_ms=float(m.group(5)), over_50=int(m.group(6)),
                                                 over_100=int(m.group(7))))
                continue
            h = parse_stats_line(line) if "draws/frame" in line else None
            if h:
                run.host_lines.append({"t": t, **h, "draws": int(h["draws"])})
                continue
            if _PRESSURE in line:
                run.pressure_times.append(t)
                continue
            m = _WINDOW.search(line)
            if m and run.output_size is None:
                run.output_size = (int(m.group(1)), int(m.group(2)))
                continue
            m = _ADAPTER.search(line)
            if m and run.adapter is None:
                run.adapter = m.group(1).strip()
    # defect 31: no per-second ``frame times:`` lines: the stats lines readiness reads, as averages
    if not lines and len(run.host_lines) > 1:
        lines = summary_from_averages([(h["t"], h["fps"], h["ms"]) for h in run.host_lines])
        run.summary_from_stats = bool(lines)
    run.summary_lines = lines


def _load_legacy(folder: Path) -> RunData:
    run_id = folder.name
    src = folder / "source.json"     # a sanitised copy names the run it came from
    if src.is_file():
        run_id = json.loads(src.read_text(encoding="utf-8")).get("source_run") or run_id
    run = RunData(layout="legacy-bench", folder=folder, run_id=run_id)
    run.events = _read_events(folder / "events.jsonl")
    launch = run.event("launch")
    run.pid = launch.get("pid") if launch else None
    _parse_play_log(run, folder / "play-log.log")
    run.procmem = _read_pidmem(folder / "pidmem.csv")
    run.gpumem, _ = _read_typeperf(folder / "mem.csv")
    for r in _read_simple_csv(folder / "hostcpu.csv"):
        try:
            t = float(r["epoch"])
            run.host_cpu.append((t, float(r["host_cpu_pct"])))
            run.proc_cpu.append((t, float(r["victory_cpu_pct"])))
        except (KeyError, ValueError):
            continue
    for r in _read_simple_csv(folder / "dsamp.csv"):
        try:
            run.disk.append({k: float(v) for k, v in r.items() if v not in (None, "")})
        except ValueError:
            continue
    _read_camera_hold(run, folder / "camera-hold.csv")
    menu = folder / "victory-settings.txt"
    if menu.is_file():
        for l in menu.read_text(encoding="utf-8", errors="replace").splitlines():
            if "=" in l and not l.startswith("#"):
                k, v = l.split("=", 1)
                run.menu[k.strip()] = scrub(v.strip())
    gate = folder / "gate.json"
    if gate.is_file():
        g = json.loads(gate.read_text(encoding="utf-8"))
        run.provenance.update(layer_exe_sha256=(g.get("layer_sha256") or "").lower() or None,
                              game_exe_sha256=(g.get("game_sha256") or "").lower() or None)
    stdout = folder / "stdout.txt"
    if stdout.is_file():
        with open(stdout, encoding="utf-8", errors="replace") as f:
            for _, l in zip(range(40), f):
                m = re.match(r"build\s+(.+?)\s+\(([0-9a-f]{64})\)", l.strip())
                if m:
                    run.provenance.update(game_build_label=m.group(1), game_build_id=m.group(2))
    return run


def _read_camera_hold(run: RunData, path: Path) -> None:
    """camera-hold.csv: the 4 Hz readback of the pinned camera frame and the clock (empty clock_flag: no clock pin)."""
    for r in _read_simple_csv(path):
        try:
            run.camera.append({"t": float(r["t"]), "max_abs_dev": float(r["max_abs_dev"]), "identical": r["identical"] == "1",
                               "clock_flag": int(r["clock_flag"]) if r.get("clock_flag") else None,
                               "clock_hms": r.get("clock_hms") or None,
                               "pos": [float(r["x"]), float(r["y"]), float(r["z"])]})
        except (KeyError, ValueError):
            continue


def _load_native(folder: Path) -> RunData:
    meta = json.loads((folder / "run.json").read_text(encoding="utf-8"))
    run = RunData(layout=NATIVE_SCHEMA, folder=folder, run_id=meta.get("run_id", folder.name),
                  process_name=meta.get("process", {}).get("name", "victory.exe"), pid=meta.get("process", {}).get("pid"))
    run.meta = meta
    run.events = _read_events(folder / "events.jsonl")
    run.markers = _read_events(folder / "markers.jsonl")
    run.switches = {k: scrub(str(v)) for k, v in meta.get("switches", {}).items()}
    run.menu = {k: scrub(str(v)) for k, v in meta.get("menu", {}).items()}
    run.console = meta.get("console")
    if meta.get("output_size"):
        run.output_size = tuple(meta["output_size"])
    run.adapter = meta.get("adapter")
    run.provenance.update(meta.get("provenance", {}))
    # frames.csv is the layer's per-frame log (frame,elapsed_ms,frame_ms,draws); elapsed_ms counts
    # from the layer's own start of that log, and run.json gives the epoch of elapsed_ms = 0, which the
    # adapter measures on the same clock as the markers (see docs/DESIGN.md, "Clocks").
    # The reader comes from the adapter profile's [frame_log], copied into run.json at launch.
    origin = meta.get("clock", {}).get("frames_epoch_origin_s")
    spec = meta.get("frame_log") or {"kind": "csv-header", "file": "frames.csv",
                                     "columns": {"frame_ms": "frame_ms", "elapsed_ms": "elapsed_ms"}}
    if (folder / "play-log.log").is_file():
        _parse_play_log(run, folder / "play-log.log")
    flog = folder / spec.get("file", "frames.csv")
    if spec.get("kind") in ("csv-header", "frame-epoch-us", "present-trace") and flog.is_file():
        run.frames = framelogs.read(spec["kind"], flog, spec, None if origin is None else float(origin))
        run.log_times = [t for t, _ in run.frames]
    run.procmem = _read_pidmem(folder / "procmem.csv")
    for r in _read_simple_csv(folder / "gpumem.csv"):
        run.gpumem.append((float(r["epoch"]), float(r["dedicated_bytes"]) if r.get("dedicated_bytes") else None,
                           float(r["shared_bytes"]) if r.get("shared_bytes") else None))
    for r in _read_simple_csv(folder / "host.csv"):
        t = float(r["epoch"])
        if r.get("host_cpu_pct"):
            run.host_cpu.append((t, float(r["host_cpu_pct"])))
        if r.get("process_cpu_pct"):
            run.proc_cpu.append((t, float(r["process_cpu_pct"])))
        if r.get("disk_busy_pct"):
            run.disk.append({"epoch": t, "disk_busy_pct": float(r["disk_busy_pct"])})
        if r.get("busiest_core_pct"):
            run.busiest_core.append((t, float(r["busiest_core_pct"])))
    for r in _read_simple_csv(folder / "gpu.csv"):
        rec = {"t": float(r["epoch"])}
        for k, v in r.items():
            if k != "epoch":
                try:
                    rec[k] = float(v)
                except (TypeError, ValueError):
                    rec[k] = None
        run.gpu_telemetry.append(rec)
    _read_camera_hold(run, folder / "camera-hold.csv")
    return run

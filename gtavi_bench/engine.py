# SPDX-License-Identifier: GPL-3.0-or-later
"""The launch sequence: one benchmark run of one scenario, from preflight to report.

    preflight  close the user-listed apps (config, empty by default), gates (no other layer process,
               quiet disks and CPU; free memory recorded, never a refusal), host state before the test, system specs
    start      the layer with the adapter's command line, environment and settings file, in the
               background: no console, stdin closed, first window shown without activation; muted
    world      the layer's per-frame log (or its stats line) says when a 3D scene is up; boot keys go
               through the layer's key file (no focus, no desktop input)
    path       camera (and clock) pinned through the local camera map, then the path's timeline on the
               harness clock with markers; collectors sample the process and the host throughout
    close      unmute, close request to the game's own window, wait, then stop that PID only
    report     run.json, the report (validated against the schema) and its Markdown summary

The game is started only through run.launch (the Run button, `launch --run`). `Options` carries test seams (a fake game process instead of the layer
executable, a hidden window); the launcher and the CLI never set them.
"""
from __future__ import annotations

import hashlib
import json
import os
import shutil
import threading
import time
from dataclasses import dataclass, field
from datetime import datetime, timezone
from pathlib import Path

from . import __version__, audio, collectors, gates, report as reportmod, runfolder, sysinfo, winproc
from .adapter import ProfileAdapter
from .appdirs import default_cache
from .camera import CameraPin, base_from_log, load_map
from .definitions import ROOT, Loaded, load_path, load_preset, load_scenario, path_shots, plan as path_timeline
from .framewatch import FrameWatch, PlayLogWatch
from .ready import Criteria
from .keyfile import KeyFile
from .layers import expand
from .livestatus import LIVE
from .runfolder import NATIVE_SCHEMA
from .scrub import scrub
from .settings import resolve
from .shadercache import classify, write_stamp
from .summarize import summarize
from .validate import validate as validate_report

NAV_DEFAULTS = {"status": "unverified", "boot_press": [], "boot_press_after_s": 3.0, "world_draws_min": 1000.0,
                "world_stable_s": 15.0, "ready_quiet_s": 5.0, "ready_frame_time_tolerance": 0.15,
                "no_detection_wait_s": 240.0}
TIMEOUT_DEFAULTS = {"window_s": 240.0, "world_entry_s": 600.0, "ready_s": 360.0, "close_graceful_s": 90.0,
                    "play_log_s": 30.0}
START_NOW = "start.now"     # created in the run folder (by the launcher's "Start test now", or by hand): start now
ACTIVE_RUN_DIRS: set[Path] = set()   # run folders waiting for or running their timeline (the launcher's button)


def request_manual_start() -> list[str]:
    """The launcher's "Start test now": create start.now in every active run folder."""
    done = []
    for d in list(ACTIVE_RUN_DIRS):
        try:
            (d / START_NOW).write_text("manual start\n", encoding="utf-8")
            done.append(str(d))
        except OSError:
            pass
    return done


@dataclass
class Options:
    spawn_prefix: list[str] | None = None      # TEST SEAM: replaces the layer executable in the command line
    require_visible_window: bool = True        # TEST SEAM: the fake game's window is never shown
    gate_overrides: dict = field(default_factory=dict)
    collect_system: bool = True
    pretest_seconds: float | None = None       # None: config [collectors] pretest_seconds
    recorder: object | None = None             # factory(run_dir, pid, hwnd, fps) -> object with start()/stop()


class NullRecorder:
    """The video hook. Recording the game window (Windows Graphics Capture, no desktop capture, no focus)
    is not implemented yet: the run records that no video exists, and the report flags VIDEO_MISSING."""

    def __init__(self, run_dir: Path, pid: int, hwnd: int | None, fps: int):
        self.run_dir = run_dir

    def start(self) -> dict:
        return {"status": "not_implemented", "note": "video recording is a stub in this version"}

    def stop(self) -> dict:
        return {"status": "not_implemented"}


class EventLog:
    def __init__(self, run_dir: Path):
        self.events = run_dir / "events.jsonl"
        self.markers = run_dir / "markers.jsonl"
        self.lock = threading.Lock()

    def _w(self, f: Path, rec: dict) -> dict:
        with self.lock, open(f, "a", encoding="utf-8", newline="\n") as fh:
            fh.write(json.dumps(rec, default=str) + "\n")
        return rec

    def __call__(self, **ev) -> dict:
        ev.setdefault("t", time.time())
        return self._w(self.events, {"t": ev.pop("t"), **ev})

    def marker(self, **m) -> dict:
        m.setdefault("t", time.time())
        return self._w(self.markers, {"t": m.pop("t"), **m})


def _utc(t: float) -> str:
    return datetime.fromtimestamp(t, timezone.utc).strftime("%Y-%m-%dT%H:%M:%S.%fZ")


def _sha256(path: Path, cache_file: Path | None = None) -> str:
    """SHA-256 of a file, remembered by (size, mtime) in cache_file (game executables are large)."""
    st = path.stat()
    key = f"{path.resolve()}|{st.st_size}|{st.st_mtime_ns}"
    memo = {}
    if cache_file and cache_file.is_file():
        try:
            memo = json.loads(cache_file.read_text(encoding="utf-8"))
        except (OSError, json.JSONDecodeError):
            memo = {}
    if key in memo:
        return memo[key]
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for b in iter(lambda: f.read(1 << 20), b""):
            h.update(b)
    memo[key] = h.hexdigest()
    if cache_file:
        cache_file.parent.mkdir(parents=True, exist_ok=True)
        cache_file.write_text(json.dumps(memo, indent=0), encoding="utf-8")
    return memo[key]


class Relabel:
    """Replace machine paths in recorded command lines with labels (<run>, <cache>, <layer>, <game>)."""

    def __init__(self, pairs: dict[str, Path]):
        self.pairs = sorted(((str(Path(p)), label) for label, p in pairs.items() if p), key=lambda x: -len(x[0]))

    def __call__(self, s: str) -> str:
        for p, label in self.pairs:
            s = s.replace(p, f"<{label}>").replace(p.replace("\\", "/"), f"<{label}>")
        return scrub(s)


@dataclass
class Context:
    req: object
    cfg: dict
    opts: Options
    scenario: Loaded
    path: Loaded
    preset: Loaded
    resolved: object
    profile: object
    adapter: ProfileAdapter
    layer_exe: Path
    game_exe: Path
    out_root: Path
    out_label: str
    cache_dir: Path
    home: Path
    detection: dict


def context(req, plan: dict, sid: str, cfg: dict, opts: Options) -> Context:
    from .run import _detection, definitions_root, find_game_exe, output_root, saves_root
    root = definitions_root(req)
    det = _detection(req)
    scenario = load_scenario(sid, root)
    path = load_path(scenario.data["path"], root)
    preset = load_preset(req.preset, root)
    out_root, label = output_root(req.output)
    cache_root = Path(req.cache) if req.cache else default_cache(out_root)
    return Context(req=req, cfg=cfg, opts=opts, scenario=scenario, path=path, preset=preset,
                   resolved=resolve(preset, req.overrides), profile=det.profile, adapter=ProfileAdapter(det.profile),
                   layer_exe=det.exe, game_exe=find_game_exe(req.game, req.game_exe_name), out_root=out_root, out_label=label,
                   cache_dir=cache_root / sid, home=cache_root / f"home-{det.profile.id}",
                   detection={**det.record(), "chosen_by_hand": det.override,
                              "exe_sha256": None})


def save_manifest(folder: Path, name: str, bundled: bool) -> dict:
    """SHA-256 of every file of the save copy (relative paths) and one hash over that list."""
    files = []
    for p in sorted(x for x in Path(folder).rglob("*") if x.is_file()):
        files.append({"path": p.relative_to(folder).as_posix(), "bytes": p.stat().st_size,
                      "sha256": hashlib.sha256(p.read_bytes()).hexdigest()})
    whole = hashlib.sha256("".join(f"{f['sha256']}  {f['path']}\n" for f in files).encode()).hexdigest()
    settings = next((f["sha256"] for f in files if f["path"].endswith("storage/settings/settings.xml")), None)
    return {"name": name, "source": "bundled" if bundled else "configured", "sha256": whole,
            "settings_xml_sha256": settings, "files": files}


def _wait(cond, timeout: float, proc, step: float = 0.1):
    """Poll cond() until true, the timeout, or the process exits. Returns cond's value or None."""
    end = time.monotonic() + timeout
    while time.monotonic() < end:
        v = cond()
        if v:
            return v
        if proc.poll() is not None:
            return None
        time.sleep(step)
    return None


def _sleep_until(t_epoch: float, proc) -> bool:
    while True:
        left = t_epoch - time.time()
        if left <= 0:
            return True
        if proc.poll() is not None:
            return False
        time.sleep(min(0.05, left))


def run_once(ctx: Context, folder: str, warmup_pass: bool = False, warmup_before: bool | None = None) -> dict:
    """One launch of one scenario. Returns {"ok", "run_dir", "report", "reason", ...}."""
    prof, sc, path = ctx.profile, ctx.scenario, ctx.path
    caps = prof.capabilities
    LIVE.set("warmup" if warmup_pass else "preparing", run_label=folder, t0=None, timeline=[], watch=None, sampler=None,
             wait_deadline=None, shots=[{k: s.get(k) for k in ("id", "area", "camera")} for s in path_shots(path.data)],
             detail="warm-up pass: its results are discarded" if warmup_pass else "preparing the run folder and the save")
    launch_spec = prof.data.get("launch", {})
    nav = {**NAV_DEFAULTS, **sc.data.get("navigation", {})}
    tmo = {**TIMEOUT_DEFAULTS, **sc.data.get("timeouts", {})}
    if ctx.cfg.get("run", {}).get("ready_timeout_s"):
        tmo["ready_s"] = float(ctx.cfg["run"]["ready_timeout_s"])      # the launcher's advanced setting
    coll_cfg = ctx.cfg.get("collectors", {})
    run_dir = ctx.out_root / folder
    n = 1
    while run_dir.exists():
        n += 1
        run_dir = ctx.out_root / f"{folder}-{n}"
    run_dir.mkdir(parents=True)
    ctx.home.mkdir(parents=True, exist_ok=True)
    ctx.cache_dir.mkdir(parents=True, exist_ok=True)
    ev = EventLog(run_dir)
    rel = Relabel({"run": run_dir, "cache": ctx.cache_dir, "home": ctx.home, "layer": ctx.layer_exe.parent,
                   "game": ctx.game_exe.parent, "output": ctx.out_root})
    result = {"ok": False, "run_dir": str(run_dir), "report": None, "reason": None, "warmup_pass": warmup_pass}

    argv_override = ctx.req.generic_args if (prof.status == "generic" and ctx.req.generic_args) else None
    save_dir = run_dir / "data"
    lp = ctx.adapter.launch_plan(ctx.resolved.settings, ctx.layer_exe, ctx.game_exe, run_dir, ctx.cache_dir, save_dir,
                                 ctx.home, argv_override)
    vals = {"home": ctx.home, "run": run_dir, "cache": ctx.cache_dir}

    # ---- shader cache before the run (the plan's check, repeated: a warm-up pass may have changed it)
    spec = dict(prof.data.get("shader_cache", {}))
    marks = Path(expand(spec["warm_marks"], vals)) if spec.get("warm_marks") else None
    layer_sha = _sha256(ctx.layer_exe)
    cache_state = classify(ctx.cache_dir, spec, ctx.layer_exe, ctx.resolved.settings, label=f"<cache>/{sc.id}",
                           layer_exe_sha256=layer_sha, marks_dir=marks)
    ev(event="prepare", run_folder=run_dir.name, profile=prof.id, scenario=sc.id, warmup_pass=warmup_pass,
       shader_cache=cache_state["state"], harness=__version__)

    # ---- files the layer reads
    for f in launch_spec.get("clear_files", []):
        p = Path(expand(f, vals))
        if p.is_file():
            p.unlink()
            ev(event="cleared", file=rel(str(p)))
    if lp.settings_file:
        sf = Path(lp.settings_file["path"])
        sf.parent.mkdir(parents=True, exist_ok=True)
        sf.write_text("".join(f"{k}={v}\n" for k, v in lp.settings_file["entries"].items()), encoding="utf-8")
    keys_path = next((Path(v) for k, v in lp.files.items() if k.endswith("_keys_file")), None)
    for k, v in lp.files.items():
        if k.endswith(("_keys_file", "_live_file")):
            Path(v).parent.mkdir(parents=True, exist_ok=True)
            Path(v).write_text("", encoding="utf-8")
    save_info = None
    uses_save = any("{save}" in str(v) for v in launch_spec.get("env", {}).values()) or \
        any("{save}" in str(v) for v in launch_spec.get("set", {}).values())
    if uses_save and sc.data.get("save"):
        from .run import saves_root
        src = saves_root(ctx.req) / sc.data["save"]
        if src is None or not src.is_dir():
            result["reason"] = f"frozen save {sc.data['save']!r} not found under the configured saves folder"
            ev(event="refused", reason=result["reason"])
            return result
        shutil.copytree(src, save_dir)
        save_info = save_manifest(save_dir, sc.data["save"], bundled=not ctx.req.saves)
        ev(event="save-copied", save=sc.data["save"], sha256=save_info["sha256"], files=len(save_info["files"]))

    # ---- camera map (before launch: a run that needs it and lacks it is refused, not wasted)
    cmap = None
    needs_pin = "camera_pin" in path.data.get("requires", []) and prof.has("camera_pin")
    if needs_pin:
        try:
            cmap = load_map(Path(ctx.req.camera_map)) if ctx.req.camera_map else None
        except (OSError, ValueError) as e:
            result["reason"] = f"camera map unusable: {e}"
            ev(event="refused", reason=result["reason"])
            return result
        if cmap is None:
            result["reason"] = "the path needs a pinned camera and no camera map is configured ([camera] map)"
            ev(event="refused", reason=result["reason"])
            return result

    # ---- preflight
    g = gates.merged(sc.data.get("gates", {}), ctx.cfg.get("run", {}), ctx.opts.gate_overrides, ctx.cfg.get("gates", {}))
    image_names = list(prof.data.get("detect", {}).get("exe_names", []))
    if ctx.layer_exe.name.lower() not in {n.lower() for n in image_names}:
        image_names.append(ctx.layer_exe.name)   # a renamed release exe (MiniVI.exe) is a layer too
    gate = gates.run_gates(g, image_names, gates.volumes([run_dir, ctx.cache_dir]), ctx.game_exe,
                           ctx.cfg.get("game", {}).get("exe_sha256", ""),
                           lambda p: _sha256(p, ctx.cache_dir.parent / "hash-cache.json"))
    (run_dir / "gate.json").write_text(json.dumps(gate, indent=1), encoding="utf-8")
    q = next((c for c in gate["checks"] if c.get("gate") == "quiet" and c.get("quiet") is False), None)
    if q is not None:
        # no quiet window within the limit: the run goes on, flagged HOST_NOT_QUIET (warn)
        ev(event="host-not-quiet", waited_s=q.get("waited_s"), cpu_avg_pct=q.get("cpu_avg_pct"),
           disk_busy_avg_pct=q.get("disk_busy_avg_pct"), disk_busy_max_pct_seen=q.get("disk_busy_max_pct_seen"),
           window_s=g["disk_quiet_s"], disk_busy_max_pct=g["disk_busy_max_pct"], max_host_cpu_pct=g["max_host_cpu_pct"])
    if not gate["ok"]:
        failed = [c for c in gate["checks"] if not c["ok"]]
        result["reason"] = "preflight gate failed: " + "; ".join(c.get("note") or c["gate"] for c in failed)
        ev(event="refused", reason=result["reason"])
        return result
    pt = ctx.opts.pretest_seconds if ctx.opts.pretest_seconds is not None else float(coll_cfg.get("pretest_seconds", 12))
    (run_dir / "pretest.json").write_text(json.dumps(collectors.pretest(pt, 1.0), indent=1), encoding="utf-8")
    if ctx.opts.collect_system:
        (run_dir / "system.json").write_text(json.dumps(sysinfo.collect(ctx.game_exe.parent, ctx.cache_dir), indent=1),
                                             encoding="utf-8")

    # ---- start
    LIVE.set("starting", detail="starting the game in the background (muted)", wait_deadline=time.time() + tmo["window_s"])
    argv = list(lp.argv)
    if ctx.opts.spawn_prefix:
        argv = [*ctx.opts.spawn_prefix, *argv[1:]]
    env = dict(os.environ)
    env.update(lp.env)
    proc = winproc.start_background(argv, ctx.layer_exe.parent, env, run_dir / "stdout.txt")
    t_launch = time.time()
    ev(event="launch", t=t_launch, pid=proc.pid, argv=[rel(a) for a in lp.argv], env={k: rel(v) for k, v in lp.env.items()},
       settings_file={k: v for k, v in (lp.settings_file or {}).get("entries", {}).items()})

    mute_stop = threading.Event()
    mute_state = {"muted_sessions": 0, "attempts": 0, "error": None}

    def muter():
        while not mute_stop.is_set():
            r = audio.set_process_mute(proc.pid, True)
            mute_state["attempts"] += 1
            mute_state["muted_sessions"] = max(mute_state["muted_sessions"], r["sessions"])
            mute_state["error"] = r["error"]
            mute_stop.wait(2.0)
    mt = threading.Thread(target=muter, name="mute", daemon=True)
    mt.start()

    sampler = watch = plw = pin = recorder = None
    failure = None
    t0 = world_t = ready_t = None
    ready_info: dict = {}
    play_log = None
    try:
        hwnd = _wait(lambda: winproc.game_window(proc.pid, ctx.opts.require_visible_window), tmo["window_s"], proc, 0.25)
        if not hwnd:
            failure = ("the process exited before its window appeared" if proc.poll() is not None
                       else f"no window within {tmo['window_s']:g} s")
            raise RuntimeError(failure)
        info = winproc.window_info(hwnd)
        ev(event="window", hwnd=hwnd, after_s=round(time.time() - t_launch, 3), info=info)
        if info["visible"]:
            winproc.send_to_back(hwnd)
        rec_cfg = ctx.cfg.get("recording", {})
        recorder = (ctx.opts.recorder or NullRecorder)(run_dir, proc.pid, hwnd, int(rec_cfg.get("fps", 10)))
        ev(event="recorder", **(recorder.start() if rec_cfg.get("video", False) else {"status": "off"}))
        enabled = {k: bool(coll_cfg.get(k, c.default_on)) for k, c in collectors.REGISTRY.items() if c.status == "implemented"}
        sampler = runtime_sampler(run_dir, proc.pid, enabled, coll_cfg)
        LIVE.set(sampler=sampler)

        prefix = launch_spec.get("play_log_stdout")
        if prefix:
            def find_log():
                try:
                    for line in (run_dir / "stdout.txt").read_text(encoding="utf-8", errors="replace").splitlines():
                        if prefix in line:       # 'Log: <path>', or MiniVI's 'MiniVI <version> | Log: <path>'
                            return Path(line[line.index(prefix) + len(prefix):].strip())
                except OSError:
                    return None
                return None
            play_log = _wait(find_log, tmo["play_log_s"], proc, 0.2)
            ev(event="play-log", found=bool(play_log))

        fl_spec = dict(prof.data.get("frame_log", {}))
        frames_path = None
        if caps.get("frame_log") == "csv-header" and fl_spec.get("switch"):
            frames_path = lp.files.get(fl_spec["switch"].lower())
        crit = Criteria(float(nav["world_draws_min"]), float(nav["world_stable_s"]), float(nav["ready_quiet_s"]),
                        float(nav["ready_frame_time_tolerance"]))
        if frames_path:
            watch = FrameWatch(Path(frames_path), fl_spec, crit).start()
        if play_log and caps.get("frame_log_summary") in ("stats-line-5s", "victory-play-log"):
            plw = PlayLogWatch(play_log, crit)
        LIVE.set("loading", watch=watch or plw, detail="title screen, intro and loading",
                 wait_deadline=time.time() + tmo["world_entry_s"])

        # ---- into the world
        keys = (KeyFile(keys_path, log=ev, held=str(prof.data.get("launch", {}).get("keys_file_format", "")).strip().lower() == "held")
            if keys_path and caps.get("key_file_input") else None)
        if keys and nav["boot_press"]:
            first = _wait(lambda: watch.first_seen if watch else True, tmo["world_entry_s"], proc, 0.1)
            if first is None:
                failure = "no frame from the layer before the world-entry timeout"
                raise RuntimeError(failure)
            time.sleep(float(nav["boot_press_after_s"]))
            keys.press(*nav["boot_press"], why="boot press")

        # ---- in the world, then ready (quiet); a start.now file in the run folder starts at once
        manual_file = run_dir / START_NOW
        ACTIVE_RUN_DIRS.add(run_dir)

        def source():
            if watch and watch.has_draws:
                return watch, "frame log"
            if plw:
                return plw, "stats line"
            return None, None

        def poll():
            if plw:
                plw.poll()
                if watch:
                    for te, n in plw.take_readings():
                        watch.compiling_at_epoch(te, n)
            return source()[0]

        def manual():
            return time.time() if manual_file.exists() else None

        ready_info = {"criteria": crit.describe()}
        detectable = bool(watch) or bool(plw)
        if detectable:
            progress_note = f"waiting for the world (create {START_NOW} in the run folder to start now)"
            ev(event="waiting", note=progress_note)
            hit = _wait(lambda: manual() or (lambda s: s.world_t if s else None)(poll()), tmo["world_entry_s"], proc, 0.1)
            if hit is None:
                failure = "the world was not reached" + (" (the process exited)" if proc.poll() is not None
                                                         else f" within {tmo['world_entry_s']:g} s")
                raise RuntimeError(failure)
            src, src_name = source()
            if manual_file.exists():
                world_t = ready_t = hit
                ready_info.update(method="manual", source=None)
                ev(event="ready", t=ready_t, method="manual", note=f"{START_NOW} found before world entry was detected")
            else:
                world_t = src.world_t
                ev(event="first_3d_frame", t=world_t, detected_at=time.time(), source=f"{src_name} draws")
                LIVE.set("settling", watch=src, detail="in the world: waiting for shaders and frame times to settle",
                         wait_deadline=time.time() + tmo["ready_s"])
                det = src.det
                ready_t = _wait(lambda: manual() or (lambda s: s.ready_t if s else None)(poll()), tmo["ready_s"], proc, 0.1)
                if ready_t is None:
                    failure = (f"the scene did not settle within {tmo['ready_s']:g} s after world entry"
                               + (f" ({det.last_wait})" if det.last_wait else "")
                               + (" (the process exited)" if proc.poll() is not None else ""))
                    raise RuntimeError(failure)
                method = "manual" if manual_file.exists() and src.ready_t is None else "automatic"
                ready_info.update(method=method, source=src_name, checks=det.checks(), resets=det.resets)
                ev(event="ready", t=ready_t, method=method, source=src_name, checks=det.checks(), criteria=crit.describe())
        else:
            wait = float(nav["no_detection_wait_s"])
            ev(event="waiting", note=f"no ready signal from this layer: fixed wait of {wait:g} s or {START_NOW}")
            hit = _wait(manual, wait, proc, 0.2)
            if proc.poll() is not None:
                failure = "the process exited while waiting for the world"
                raise RuntimeError(failure)
            world_t = ready_t = hit or time.time()
            method = "manual" if manual_file.exists() else "fixed-wait"
            ready_info.update(method=method, source=None)
            ev(event="world-assumed", t=world_t, after_s=round(world_t - t_launch, 3),
               note="no frame log or stats line to see world entry: " + ("started by hand" if method == "manual"
                                                                         else "assumed after a fixed wait"))
            ev(event="ready", t=ready_t, method=method)

        # ---- the path
        t_pin = ready_t + float(path.data["timing"].get("world_entry_to_pin_s", 0.0))
        if not _sleep_until(t_pin, proc):
            failure = "the process exited before the path started"
            raise RuntimeError(failure)
        timeline = path_timeline(path.data)
        LIVE.set(timeline=timeline)
        if cmap is not None:
            base = _wait(lambda: base_from_log(play_log, prof.data.get("camera", {}).get("base_log_regex", "")) if play_log else None,
                         10.0, proc, 0.2)
            if not base:
                failure = "the image base is not in the layer's log: cannot pin the camera"
                raise RuntimeError(failure)
            pin = CameraPin(cmap, proc.pid, base, log=ev)
            freeze = "clock_pin" in path.data.get("requires", []) and bool(path.data.get("clock", {}).get("pin_time_of_day"))
            pin.pin(timeline[0].get("pose"), freeze)
            t0 = time.time()
            LIVE.set("measuring", t0=t0, wait_deadline=None, detail="")
            ev.marker(event="t0", t=t0, source="camera pin")
            pin.start_readback(run_dir / "camera-hold.csv")
        else:
            t0 = time.time()
            LIVE.set("measuring", t0=t0, wait_deadline=None, detail="")
            ev.marker(event="t0", t=t0, source="world entry plus the path's pin offset" if detectable else "fixed wait",
                      fallback=not detectable)
        for seg in timeline:
            if not _sleep_until(t0 + seg["start"], proc):
                failure = f"the process exited before segment {seg['id']}"
                break
            if pin is not None:
                # Each segment holds its pose (a move holds its first keyframe: no path player is driven yet).
                # Writing the pose is part of the fixed timeline: a segment is never extended or delayed.
                pin.set_pose(seg.get("pose"))
            ev.marker(event="segment-start", id=seg["id"], planned=t0 + seg["start"], measured=seg["measured"],
                      shot=seg.get("shot"), role=seg.get("role"))
            if not _sleep_until(t0 + seg["end"], proc):
                failure = f"the process exited during segment {seg['id']}"
                ev.marker(event="segment-end", id=seg["id"], planned=t0 + seg["end"], complete=False)
                break
            ev.marker(event="segment-end", id=seg["id"], planned=t0 + seg["end"], complete=True)
        ev(event="measure-end", failure=failure)
    except RuntimeError as e:
        failure = failure or str(e)
        ev(event="failed", reason=failure)
    except Exception as e:  # noqa: BLE001 - always close the game and keep the evidence
        failure = f"harness error: {e!r}"
        ev(event="failed", reason=failure)
    finally:
        ACTIVE_RUN_DIRS.discard(run_dir)
        if failure:
            LIVE.warn(failure)
        LIVE.set("closing", detail="asking the game to close", t0=None, watch=None, sampler=None, wait_deadline=None)
        if pin is not None:
            ev(event="camera-readback", **pin.stop_readback())
            if proc.poll() is None:
                pin.restore()
        mute_stop.set()
        mt.join(timeout=10)
        unmute = audio.set_process_mute(proc.pid, False) if proc.poll() is None else {"sessions": 0, "error": "process gone"}
        ev(event="mute", muted_sessions=mute_state["muted_sessions"], attempts=mute_state["attempts"],
           unmuted_sessions=unmute["sessions"], error=mute_state["error"] or unmute["error"])
        close = winproc.close_gracefully(proc, float(tmo["close_graceful_s"]))
        ev(event="kill", **close)
        if recorder is not None:
            ev(event="recorder-stopped", **recorder.stop())
        if sampler is not None:
            ev(event="sampler", **sampler.stop())
        if watch is not None:
            watch.stop()

    # ---- collect and record
    LIVE.set("report", detail="")
    if play_log and Path(play_log).is_file():
        shutil.copy2(play_log, run_dir / "play-log.log")
    menu = {}
    if lp.settings_file and Path(lp.settings_file["path"]).is_file():
        for line in Path(lp.settings_file["path"]).read_text(encoding="utf-8", errors="replace").splitlines():
            if "=" in line and not line.startswith("#"):
                k, v = line.split("=", 1)
                menu[k.strip()] = scrub(v.strip())
    fl = None
    if watch is not None:
        fl = {"kind": "csv-header", "file": Path(watch.tail.path).name, "columns": dict(prof.data.get("frame_log", {}).get("columns", {}))}
    enabled_names = [k for k, c in collectors.REGISTRY.items()
                     if c.status == "implemented" and coll_cfg.get(k, c.default_on)
                     and (k != "layer_frame_log" or fl is not None or plw is not None)
                     and (k != "nvidia_smi" or (sampler is not None and sampler.nvsmi))]
    meta = {
        "schema": NATIVE_SCHEMA, "run_id": run_dir.name, "harness": {"version": __version__},
        "process": {"name": ctx.layer_exe.name, "pid": proc.pid},
        "layer": {"profile": prof.id, "detection": ctx.detection, "version": {}},
        "provenance": {"layer_exe_sha256": layer_sha,
                       "game_exe_sha256": _sha256(ctx.game_exe, ctx.cache_dir.parent / "hash-cache.json")},
        "scenario": sc.id, "path": path.id, "preset": ctx.preset.id,
        "overrides": dict(ctx.req.overrides or {}),
        "output": {"root_label": ctx.out_label, "run_folder": run_dir.name},
        "menu": menu,
        "frame_log": fl,
        "clock": {**(watch.alignment() if watch else {}), "t0_s": t0, "first_3d_frame_s": world_t, "ready_s": ready_t},
        "readiness": ready_info or None,
        "overlay": {"enabled": bool(ctx.req.overlay),
                    "visible_during_measurement": bool(ctx.req.overlay) and not ctx.req.overlay_hide_during_measurement},
        "save": save_info,
        "shader_cache": cache_state,
        "warmup_pass": warmup_pass, "warmup_before": warmup_before,
        "collectors_enabled": enabled_names,
        "navigation": {"status": nav["status"], "boot_press": nav["boot_press"]},
        "failure": failure,
    }
    (run_dir / "run.json").write_text(json.dumps(meta, indent=1, default=str), encoding="utf-8")
    graceful = bool(close.get("graceful"))
    if graceful and failure is None:
        write_stamp(ctx.cache_dir, layer_sha, ctx.resolved.settings, prof.id, _utc(time.time()))
    result.update(graceful=graceful, failure=failure, pid=proc.pid)
    if t0 is None:
        result["reason"] = failure or "the path did not start"
        return result
    try:
        rd = runfolder.load(run_dir)
        rep = reportmod.build(rd, sc, path, ctx.preset, layer=prof.id,
                              output={"root_label": ctx.out_label, "run_folder": run_dir.name})
        problems = validate_report(rep)
        (run_dir / "report.json").write_text(json.dumps(rep, indent=1), encoding="utf-8")
        (run_dir / "summary.md").write_text(summarize(rep), encoding="utf-8")
        rs = rep.get("run_summary") or {}
        result.update(report=str(run_dir / "report.json"), schema_problems=problems, valid=rep["validity"]["valid"],
                      flags=[f["code"] for f in rep["validity"]["flags"]],
                      shots_valid=rs.get("shots_valid"), shots_total=rs.get("shots_total"),
                      # shots with frame data (what a person reads: "measured", never "valid")
                      shots_measured=sum(1 for s in rep.get("shots") or [] if (s.get("frame_time") or {}).get("frames")))
        # ok: the run completed with a schema-valid report and at least one valid shot (a warm-up pass
        # only needs to complete: its shots are invalid by design)
        result["ok"] = failure is None and not problems and (warmup_pass or bool(rs.get("shots_valid")))
        result["reason"] = failure or ("; ".join(problems) if problems else None) or             (None if result["ok"] else "every shot has a flag this prototype still counts against it: " + ", ".join(sorted(set(result["flags"]))))
    except Exception as e:  # noqa: BLE001
        result["reason"] = f"report not built: {e!r}"
    return result


def runtime_sampler(run_dir: Path, pid: int, enabled: dict, coll_cfg: dict):
    from .sampler import Sampler
    return Sampler(run_dir, pid, enabled, float(coll_cfg.get("sample_interval_s", 1.0)),
                   str(coll_cfg.get("nvidia_smi_path") or "")).start()


def execute(req, plan: dict, cfg: dict, opts: Options | None = None, progress=print) -> list[dict]:
    """Every scenario of the plan in turn (a warm-up pass first where the plan says so)."""
    opts = opts or Options()
    results = []
    LIVE.reset()
    total = sum(2 if s.get("warmup_first") else 1 for s in plan["scenarios"])
    n = 0
    for s in plan["scenarios"]:
        ctx = context(req, plan, s["id"], cfg, opts)
        warmed = None
        if s.get("warmup_first"):
            progress(f"{s['id']}: warm-up pass (its results are discarded)")
            n += 1
            LIVE.set(run_index=(n, total))
            w = run_once(ctx, s["warmup_run_folder"], warmup_pass=True)
            results.append(w)
            if not w.get("graceful") or w.get("failure"):
                progress(f"{s['id']}: warm-up pass failed ({w.get('reason')}); measured run skipped")
                continue
            warmed = True
        elif plan["warmup"]["requested"] is False and s["shader_cache"]["state"] != "warm":
            warmed = False
        progress(f"{s['id']}: measured run")
        n += 1
        LIVE.set(run_index=(n, total))
        r = run_once(ctx, s["run_folder"], warmup_before=warmed)
        results.append(r)
        progress(f"{s['id']}: {'done' if r['ok'] else 'failed'}: {r.get('report') or r.get('reason')}")
    measured = [r for r in results if not r.get("warmup_pass")]
    ok = bool(measured) and all(r["ok"] for r in measured)
    LIVE.set("done" if ok else "failed", detail="", result={
        "ok": ok, "runs": [{k: r.get(k) for k in ("run_dir", "report", "reason", "ok", "warmup_pass", "shots_valid",
                                                    "shots_total", "flags", "graceful")} for r in results]})
    return results

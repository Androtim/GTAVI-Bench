# SPDX-License-Identifier: GPL-3.0-or-later
"""The launch sequence end to end against tests/fakegame.py, a test-only dummy process: never the real
game and never a real compatibility layer. The fake's window is hidden and never activated; input
goes through the key file; the camera pin writes only into the fake's own memory.

The 4-shot timeline is run at 1/20 of its length (11.75 s instead of 235 s) to keep the self-test
short; set GTAVI_BENCH_SLOW=1 to also run the real `standard` path at full length (about 4.5 minutes),
and GTAVI_BENCH_QUICK=1 to skip these tests.
"""
from __future__ import annotations

import copy
import json
import os
import struct
import sys
import tempfile
import tomllib
from pathlib import Path

from gtavi_bench.config import DEFAULTS
from gtavi_bench.definitions import ROOT, plan as timeline
from gtavi_bench.engine import Options
from gtavi_bench.run import RunRequest, launch, plan_run
from gtavi_bench.validate import validate

from . import fakegame as fg
from .test_launcher import fake_game, fake_victory

HERE = Path(__file__).resolve().parent
FAKE = HERE / "fakegame.py"
SCALE = 0.15
QUICK = os.environ.get("GTAVI_BENCH_QUICK") == "1"


def pose_bytes(x: float) -> str:
    rows = [(1.0, 0.0, 0.0, 0.0), (0.0, 1.0, 0.0, 0.0), (0.0, 0.0, 1.0, 0.0), (x, 2.0, 3.0, 0.0)]
    return struct.pack("<16f", *[v for r in rows for v in r]).hex()


def camera_map(d: Path, poses: list[str]) -> Path:
    va = lambda off: hex(fg.PREFERRED + off)  # noqa: E731
    m = {"schema": "gtavi-bench/camera-map/1", "game_build": "test", "preferred_base": hex(fg.PREFERRED),
         "frame": {"va": va(fg.FRAME), "size": 64},
         "sites": [{"name": "main", "va": va(fg.SITE_MAIN), "original": fg.SITE_MAIN_BYTES.hex(), "patch": fg.NOP5.hex()},
                   {"name": "alt", "va": va(fg.SITE_ALT), "original": fg.SITE_ALT_BYTES.hex(), "patch": fg.NOP5.hex()}],
         "clock": {"paused_flag_va": va(fg.CLOCK_FLAG), "hms_va": va(fg.CLOCK_HMS)},
         "poses": {p: pose_bytes(100.0 + i) for i, p in enumerate(poses)}}
    f = d / "camera-map.json"
    f.write_text(json.dumps(m), encoding="utf-8")
    return f


def definitions(d: Path, scale: float, scouted: bool) -> Path:
    """A test definitions folder: the standard path scaled in time (structure unchanged), and the standard
    scenario with gates and navigation set for the fake game."""
    root = d / "defs"
    (root / "paths").mkdir(parents=True)
    (root / "scenarios").mkdir()
    p = json.loads((ROOT / "paths" / "standard.json").read_text(encoding="utf-8"))
    if scale != 1.0:
        p["id"] = "fake-standard"
        for s in p["segments"]:
            s["duration_s"] = round(s["duration_s"] * scale, 4)
            for k in s.get("keyframes", []):
                k["t_s"] = round(k["t_s"] * scale, 4)
        p["fixed_length_s"] = round(sum(s["duration_s"] for s in p["segments"]), 4)
        p["timing"]["world_entry_to_pin_s"] = 0.3
    if scouted:
        for name, pose in p["poses"].items():
            if pose["position_m"] is None:
                p["poses"][name] = dict(p["poses"]["kitchen"], source="test pose")
        for s in p["shots"]:
            s["status"] = "scouted"
            # the fake game streams no world, so a shot's `requires: ["focus"]` (FOCUS_UNAVAILABLE without the
            # streaming focus) is dropped; the report tests cover the flag
            s.pop("requires", None)
        p["status"] = "scouted"
    (root / "paths" / f"{p['id']}.json").write_text(json.dumps(p, indent=1), encoding="utf-8")
    sc = (ROOT / "scenarios" / "standard.toml").read_text(encoding="utf-8")
    sc = sc.replace('id = "standard"', 'id = "fake-standard"').replace('path = "standard"', f'path = "{p["id"]}"')
    sc = sc.replace('save = "benchmark-save-v1.0"', 'save = "fake-save"')
    assert 'save = "fake-save"' in sc
    head, _, _ = sc.partition("[navigation]")
    sc = head + """[navigation]
boot_press = ["a"]
boot_press_after_s = 0.3
world_draws_min = 1000
world_stable_s = 1.0
ready_quiet_s = 0.5
no_detection_wait_s = 1.0

[timeouts]
window_s = 30
world_entry_s = 30
ready_s = 30
close_graceful_s = 15

[gates]
no_other_layer_process = false   # the user may be running a real layer: the fake never needs this gate
"""
    tomllib.loads(sc)
    (root / "scenarios" / "fake-standard.toml").write_text(sc, encoding="utf-8")
    return root


def config() -> dict:
    cfg = copy.deepcopy(DEFAULTS)
    cfg["recording"]["video"] = True
    return cfg


def options() -> Options:
    return Options(spawn_prefix=[sys.executable, "-I", str(FAKE)], require_visible_window=False, collect_system=False,
                   pretest_seconds=1.0)


def run_fake(d: Path, scale: float = SCALE, scouted: bool = True, profile: str = "", warmup: bool | None = True):
    os.environ.setdefault("FAKEGAME_MAX_S", "600")
    layer = fake_victory(d)
    game = fake_game(d)
    (d / "saves" / "fake-save").mkdir(parents=True)
    (d / "saves" / "fake-save" / "save.bin").write_bytes(b"save")
    defs = definitions(d, scale, scouted)
    path = json.loads(next((defs / "paths").glob("*.json")).read_text(encoding="utf-8"))
    cmap = camera_map(d, list(path["poses"]))
    req = RunRequest(layer=str(layer), game=str(game), scenarios=["fake-standard"], output=str(d / "out"),
                     cache=str(d / "cache"), saves=str(d / "saves"), camera_map=str(cmap), definitions=str(defs),
                     warmup=warmup, profile=profile,
                     generic_args=["{layer_exe}", "run", "{game_exe}", "--execute"] if profile == "generic" else [])
    plan = plan_run(req)
    assert plan["ready"], plan
    log: list[str] = []
    ok, msg = launch(plan, confirmed=True, req=req, cfg=config(), opts=options(), progress=log.append)
    runs = sorted((d / "out").iterdir(), key=lambda p: p.name)
    return ok, msg, plan, runs, path


def _report(run: Path) -> dict:
    return json.loads((run / "report.json").read_text(encoding="utf-8"))


def test_reference_profile_end_to_end_with_warmup():
    if QUICK:
        return
    with tempfile.TemporaryDirectory() as d:
        d = Path(d)
        ok, msg, plan, runs, path = run_fake(d)
        assert plan["warmup"]["needed"] == ["fake-standard"]               # cold cache before the first launch
        names = [r.name for r in runs if r.is_dir()]
        assert len(names) == 2 and sum(n.endswith("-warmup") for n in names) == 1, names
        warm = next(r for r in runs if r.name.endswith("-warmup"))
        meas = next(r for r in runs if r.is_dir() and r.name != warm.name)
        w, r = _report(warm), _report(meas)
        assert validate(w) == [] and validate(r) == [], (validate(w), validate(r))
        assert "WARMUP_PASS" in {f["code"] for f in w["validity"]["flags"]} and w["shader_cache"]["this_run_is_warmup"]
        # the fake saved its "pipeline cache" on the graceful close; the harness stamped it: warm now
        assert r["shader_cache"]["before_run"]["state"] == "warm" and r["shader_cache"]["warmup_pass_before"] is True
        codes = {f["code"]: f for f in r["validity"]["flags"]}
        assert "SHADER_CACHE_NOT_WARM" not in codes and "PRESET_MISMATCH" not in codes, codes
        # the path's shots in order, the static ones valid, the moving ones flagged (this Python engine has
        # no path player and the layer none either)
        shots = {s["id"]: s for s in r["shots"]}
        assert [s["id"] for s in r["shots"]] == [s["id"] for s in path["shots"]]
        static = [s["id"] for s in path["shots"] if s["camera"] == "static"]
        moving = [s["id"] for s in path["shots"] if s["camera"] == "moving"]
        assert all(shots[i]["valid"] for i in static), shots
        assert all(not shots[i]["valid"] and "CAMERA_PATH_UNAVAILABLE" in shots[i]["flags"] for i in moving)
        assert set(codes["CAMERA_PATH_UNAVAILABLE"]["segments"]) == set(moving)
        assert r["run_summary"]["shots_total"] == len(path["shots"]) and r["run_summary"]["shots_valid"] == len(static)
        cats = r["run_summary"]["categories"]
        assert sum(c["shots_total"] for c in cats.values()) == len(path["shots"])
        assert cats["indoor-moving"]["shots_valid"] == 0 and cats["indoor-static"]["shots_valid"] == cats["indoor-static"]["shots_total"]
        assert r["run_summary"]["timeline_s"] == path["fixed_length_s"] == r["run_summary"]["fixed_length_s"]
        for s in r["shots"]:
            ft, cam = s["frame_time"], s["camera_hold"]
            planned = s["planned"]["measured_s"]
            assert ft["frames"] >= planned * 30, (s["id"], ft["frames"])           # about 60 a second
            assert 10.0 < ft["median_ms"] < 40.0, (s["id"], ft["median_ms"])
            assert cam["samples"] >= 2 and cam["pinned"] is True and cam["max_abs_dev"] == 0, (s["id"], cam)
            assert cam["clock_pinned"] is True
            assert s["memory"]["private_commit_gib"]["status"] == "measured"
        # the fixed timeline: every segment started on its planned time; nothing was extended
        marks = [json.loads(l) for l in (meas / "markers.jsonl").read_text().splitlines()]
        t0 = next(m["t"] for m in marks if m["event"] == "t0")
        starts = {m["id"]: m["t"] - t0 for m in marks if m["event"] == "segment-start"}
        for seg in timeline(path):
            assert abs(starts[seg["id"]] - seg["start"]) < 0.25, (seg["id"], starts[seg["id"]], seg["start"])
        ends = [m for m in marks if m["event"] == "segment-end"]
        assert ends[-1]["t"] - t0 < path["fixed_length_s"] + 0.25
        # the pose moved with the shots (map bytes written at each segment start)
        events = [json.loads(l) for l in (meas / "events.jsonl").read_text().splitlines()]
        poses = [e["pose"] for e in events if e["event"] == "camera-pose" and e.get("applied")]
        # the first shot (kitchen-dolly) is where the camera was pinned, so its pose is already in
        # place and no camera-pose event is logged for it; a moving shot's first keyframe is
        assert {"house-yard-wide", "busy-road-overhead", "busy-road-streaming-k0"} <= set(poses), poses
        assert "kitchen-dolly-k0" not in poses, poses
        # input through the key file, graceful close of our own process, mute attempted, alignment recorded
        assert any(e["event"] == "key" and e["key"] == "Enter" for e in events)
        assert r["run"]["exit"]["graceful"] is True and r["run"]["exit"]["forced"] is False
        assert any(e["event"] == "mute" and e["attempts"] >= 1 for e in events)
        meta = json.loads((meas / "run.json").read_text())
        # the timeline started when the ready detector said so (world, then quiet), recorded in the report
        rd = r["run"]["readiness"]
        assert rd["method"] == "automatic" and rd["source"] == "frame log", rd
        assert rd["checks"]["no_compiles"] == "applied" and rd["checks"]["frame_time_stable"] == "applied", rd
        tl = r["run"]["timeline_s"]
        assert tl["launch_to_first_3d_frame_s"] > 0 and tl["first_3d_frame_to_ready_s"] >= 1.0 and tl["first_3d_frame_to_t0_s"] > tl["first_3d_frame_to_ready_s"], tl
        assert "MANUAL_START" not in codes
        assert meta["clock"]["frames_epoch_origin_s"] and meta["clock"]["observations"] > 100
        assert r["frame_time_source"]["kind"] == "per_frame_csv" and r["frame_time_source"]["exact"]
        assert r["recording"]["video"]["present"] is False and "VIDEO_MISSING" in codes      # the video hook is a stub
        assert "<run>" in json.dumps(next(e for e in events if e["event"] == "launch")["argv"])  # paths relabelled
        assert (meas / "summary.md").is_file() and ok, msg


def test_generic_profile_end_to_end():
    if QUICK:
        return
    with tempfile.TemporaryDirectory() as d:
        d = Path(d)
        ok, msg, plan, runs, path = run_fake(d, profile="generic", warmup=False)
        assert plan["layer"]["profile"] == "generic"
        run = next(r for r in runs if r.is_dir())
        r = _report(run)
        assert validate(r) == [], validate(r)
        codes = {f["code"] for f in r["validity"]["flags"]}
        # no frame log, no key file, no camera pin with this profile: measured, but flagged
        assert {"CAMERA_UNCONTROLLED", "SETTINGS_UNCONTROLLED", "SEGMENT_INCOMPLETE"} <= codes, codes
        assert r["run"]["exit"]["graceful"] is True
        assert r["run_summary"]["memory"]["private_commit_gib"]["status"] == "measured"
        assert r["run_summary"]["shots_total"] == len(path["shots"]) and r["run_summary"]["shots_valid"] == 0
        assert r["run"]["readiness"]["method"] == "fixed-wait" and "READY_NOT_DETECTED" in codes
        assert not ok


def test_full_length_standard_timeline():
    """The real 300 s standard path against the fake game (opt-in: GTAVI_BENCH_SLOW=1)."""
    if QUICK or os.environ.get("GTAVI_BENCH_SLOW") != "1":
        return
    with tempfile.TemporaryDirectory() as d:
        d = Path(d)
        ok, msg, plan, runs, path = run_fake(d, scale=1.0, scouted=False, warmup=False)
        run = next(r for r in runs if r.is_dir())
        r = _report(run)
        assert validate(r) == []
        assert r["run_summary"]["timeline_s"] == 300.0 and r["run_summary"]["window_s"] == 206.0
        shots = {s["id"]: s for s in r["shots"]}
        assert shots["house-yard-wide"]["valid"] and "SHOT_UNSCOUTED" not in shots["busy-road-overhead"]["flags"]


def test_gate_overrides_run_and_gates_sections():
    from gtavi_bench import gates
    scen = {"no_other_layer_process": False}
    assert gates.merged(scen, {"no_other_layer_process": True})["no_other_layer_process"] is True
    g = gates.merged(scen, {"no_other_layer_process": True}, None, {"no_other_layer_process": False})
    assert g["no_other_layer_process"] is False


def test_free_memory_never_refuses_a_run():
    from gtavi_bench import gates
    # old memory floors are ignored: the gate result only records the free memory
    g = gates.merged({"min_available_physical_gib": 1e9, "min_commit_headroom_gib": 1e9, "no_other_layer_process": False}, {})
    r = gates.run_gates(g, [], [])
    assert r["ok"] and "memory" not in [c["gate"] for c in r["checks"]]
    assert set(r["host_memory"]) == {"available_physical_gib", "commit_headroom_gib"}

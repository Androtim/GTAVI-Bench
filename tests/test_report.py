# SPDX-License-Identifier: GPL-3.0-or-later
"""Reports rebuilt from recorded runs: the sanitised legacy fixture and a synthetic per-frame run."""
import copy
import json
import tempfile
from pathlib import Path

from gtavi_bench.compare import compare
from gtavi_bench.definitions import load_path, load_preset, load_scenario
from gtavi_bench.report import build
from gtavi_bench.runfolder import load
from gtavi_bench.summarize import summarize
from gtavi_bench.validate import validate

from . import synthetic

HERE = Path(__file__).resolve().parent
LEGACY = HERE / "fixtures" / "legacy-indoor-run"
EXPECTED = HERE / "fixtures" / "report-legacy-indoor.json"
FIX = HERE / "fixtures" / "definitions"     # the legacy kitchen scenario and path (test fixtures only)
VOLATILE = ("generated_utc",)


def report_for(folder: Path) -> dict:
    sc = load_scenario("indoor", FIX)
    return build(load(folder), sc, load_path(sc.data["path"], FIX), load_preset(sc.data["preset"]))


def strip(r: dict) -> dict:
    r = copy.deepcopy(r)
    for k in VOLATILE:
        r.pop(k, None)
    r["generator"].pop("git_commit", None)
    return r


def test_legacy_fixture_report():
    r = report_for(LEGACY)
    assert validate(r) == []
    assert r["run"]["run_id"] == "20261203-063256-s51-integ20-t11"
    assert r["frame_time_source"]["kind"] == "per_second_log_summary" and not r["frame_time_source"]["exact"]
    assert r["validity"]["valid"] is True
    codes = {f["code"] for f in r["validity"]["flags"]}
    assert codes == {"APPROXIMATE_FRAME_TIMES", "LAYER_COMMIT_UNKNOWN"}
    seg = {s["id"]: s for s in r["segments"]}
    assert [s["id"] for s in r["segments"]] == ["settle", "warmup", "kitchen-hold-a", "kitchen-hold-b"]
    a, b = seg["kitchen-hold-a"], seg["kitchen-hold-b"]
    assert a["frame_time"]["frames"] == 920 and b["frame_time"]["frames"] == 917
    assert r["run_summary"]["frame_time"]["frames"] == 1837
    assert a["camera"]["pinned"] is True and a["camera"]["max_abs_dev"] == 0 and a["camera"]["clock_pinned"] is True
    m = r["run_summary"]["memory"]
    assert 20 < m["private_commit_gib"]["median"] < 30 and m["hard_faults"]["status"] == "measured"
    assert m["gpu_dedicated_gib"]["status"] == "measured" and m["paged_out"]["status"] == "not_measured"
    assert r["provenance"]["effective_settings"]["matches_requested"] is True
    assert r["provenance"]["machine"]["gpu"].startswith("NVIDIA")
    assert r["recording"]["video"]["sha256"] == json.loads((LEGACY / "video.ref.json").read_text())["sha256"]
    assert r["run"]["exit"]["graceful"] is True
    assert "<path>/keys.txt" == r["provenance"]["env"]["VICTORY_KEYS_FILE"]


def test_legacy_report_matches_committed_example():
    assert EXPECTED.is_file(), "regenerate with: python -m gtavi_bench report-from-run tests/fixtures/legacy-indoor-run --scenario indoor --definitions tests/fixtures/definitions -o tests/fixtures/report-legacy-indoor.json"
    expected = json.loads(EXPECTED.read_text(encoding="utf-8"))
    assert validate(expected) == []
    assert strip(report_for(LEGACY)) == strip(expected)


def test_synthetic_per_frame_run():
    with tempfile.TemporaryDirectory() as d:
        r = report_for(synthetic.make(Path(d) / "run"))
    assert validate(r) == []
    assert r["frame_time_source"]["exact"] is True and r["run"]["t0_source"] == "markers"
    seg = {s["id"]: s for s in r["segments"]}
    a, b = seg["kitchen-hold-a"]["frame_time"], seg["kitchen-hold-b"]["frame_time"]
    assert a["method"] == "exact_per_frame"
    assert [a["hitches"][k]["count"] for k in ("ge_50ms", "ge_100ms", "ge_250ms", "ge_1000ms")] == [4, 3, 2, 1]
    assert [b["hitches"][k]["count"] for k in ("ge_50ms", "ge_100ms", "ge_250ms", "ge_1000ms")] == [0, 0, 0, 0]
    assert a["stutter"]["count"] == 4 and b["stutter"]["count"] == 0
    assert a["median_ms"] == 16.0 and b["median_ms"] == 16.0 and b["max_ms"] == 16.0
    assert abs(b["frames"] - 45000 / 16) <= 1
    # memory: 10 GiB commit through hold-a, 11 GiB in hold-b; hard faults +10 per 1 s sample
    assert seg["kitchen-hold-a"]["memory"]["private_commit_gib"]["median"] == 10.0
    assert seg["kitchen-hold-b"]["memory"]["private_commit_gib"]["median"] == 11.0
    assert seg["kitchen-hold-b"]["memory"]["hard_faults"]["per_s"] == 10.0
    assert r["provenance"]["layer"]["commit"] == "0123abc"
    assert r["provenance"]["env"]["VICTORY_KEYS_FILE"] == "<path>/keys.txt"
    assert r["validity"]["valid"] is True and r["validity"]["flags"] == []


def test_boundary_frame_goes_to_the_later_segment():
    from gtavi_bench.report import frame_block
    from gtavi_bench.runfolder import RunData
    run = RunData(layout="gtavi-bench/run/1", folder=Path("."), run_id="x",
                  frames=[(100.0 - 0.016, 16.0), (100.0, 17.0), (100.016, 18.0)])
    before, _, _, _ = frame_block(run, 90.0, 100.0)
    after, start, _, _ = frame_block(run, 100.0, 110.0)
    assert before["frames"] == 1 and after["frames"] == 2 and start == 100.0 and after["min_ms"] == 17.0


def test_flags_for_bad_runs():
    with tempfile.TemporaryDirectory() as d:
        folder = synthetic.make(Path(d) / "run", hold_b_marker_offset=0.2)
        events = (folder / "events.jsonl").read_text()
        events = events.replace('"graceful": true', '"graceful": false')
        events += json.dumps({"t": synthetic.T0 + 50, "event": "live-set", "change": "VICTORY_X=1"}) + "\n"
        (folder / "events.jsonl").write_text(events)
        meta = json.loads((folder / "run.json").read_text())
        meta["switches"]["VICTORY_DLSS_MODE"] = "performance"
        (folder / "run.json").write_text(json.dumps(meta))
        r = report_for(folder)
    assert validate(r) == []
    by = {f["code"]: f for f in r["validity"]["flags"]}
    assert by["SEGMENT_TIMING_DEVIATION"]["segments"] == ["kitchen-hold-b"]
    assert by["SETTING_CHANGED_IN_SEGMENT"]["severity"] == "invalid"
    assert by["PRESET_MISMATCH"]["severity"] == "invalid"
    assert by["UNGRACEFUL_EXIT"]["severity"] == "warn"
    assert r["validity"]["valid"] is False


def test_schema_rejects_broken_reports():
    r = json.loads(EXPECTED.read_text(encoding="utf-8"))
    bad = copy.deepcopy(r)
    bad["host_context"]["secondary"] = False
    assert validate(bad)
    bad = copy.deepcopy(r)
    bad["validity"]["valid"] = False   # no invalid flag: disagrees
    assert validate(bad)
    bad = copy.deepcopy(r)
    del bad["segments"][2]["memory"]["private_commit_gib"]
    assert validate(bad)
    bad = copy.deepcopy(r)
    bad["segments"][2]["frame_time"]["hitches"]["ge_50ms"]["bound"] = "roughly"
    assert validate(bad)
    bad = copy.deepcopy(r)
    bad["run_summary"]["framegen"]["reason"] = None    # counts missing without a reason
    assert validate(bad)


def without_framegen(r: dict) -> dict:
    r = copy.deepcopy(r)
    for s in r["segments"] + r["shots"] + [r["run_summary"]]:
        s.pop("framegen")
    return r


def test_framegen_schema_versions():
    r = json.loads(EXPECTED.read_text(encoding="utf-8"))
    assert r["schema"] == "gtavi-bench/report/1.5.0"
    assert validate(without_framegen(r))                      # 1.5.0 requires framegen
    v13 = json.loads((HERE / "fixtures" / "report-legacy-indoor-1.4.0.json").read_text(encoding="utf-8"))
    assert v13["schema"] == "gtavi-bench/report/1.4.0" and validate(v13) == []   # old names, old schema file
    old = copy.deepcopy(v13)
    for s in old["segments"] + old["shots"] + [old["run_summary"]]:
        s.pop("frame_generation")
    assert validate(old)                                      # 1.2.0 to 1.4.0 require frame_generation
    old["schema"] = "gtavi-bench/report/1.1.0"
    assert validate(old) == []                                # 1.1.0 reports still validate
    assert "frame_generation" not in compare(v13, r)          # old setting names are read as framegen
    assert "predates preset kinds" in compare(v13, r)
    assert r["run"]["preset"]["kind"] == "base" and len(r["run"]["preset"]["settings_hash"]) == 64
    with tempfile.TemporaryDirectory() as d:
        r2 = report_for(synthetic.make(Path(d) / "run", present_trace=False))
    fg = r2["run_summary"]["framegen"]
    assert fg["rendered_frames"] > 0 and fg["displayed_frames"] is None and fg["ratio"] is None
    assert fg["reason"] == "no present trace recorded"


def test_summary_and_compare_render():
    r = json.loads(EXPECTED.read_text(encoding="utf-8"))
    text = summarize(r)
    assert "kitchen-hold-a" in text and "Host context (secondary" in text and "private commit" in text
    with tempfile.TemporaryDirectory() as d:
        s = report_for(synthetic.make(Path(d) / "run"))
    c = compare(r, s)
    assert "approximate frame times" in c and "## kitchen-hold-a" in c and "candidate" in c
    same = compare(r, r)
    assert "candidate better" not in same and "candidate worse" not in same


def test_custom_settings_unknown_layer_and_dropped_collector():
    sc = load_scenario("indoor", FIX)
    with tempfile.TemporaryDirectory() as d:
        folder = synthetic.make(Path(d) / "run")
        meta = json.loads((folder / "run.json").read_text())
        meta["collectors_enabled"] = ["process_memory", "nvidia_smi"]
        meta["output"] = {"root_label": "benchmark-output", "run_folder": folder.name}
        (folder / "run.json").write_text(json.dumps(meta))
        run = load(folder)
        r = build(run, sc, load_path(sc.data["path"], FIX), load_preset(sc.data["preset"]), overrides={"frame_cap_fps": 60})
        u = build(run, sc, load_path(sc.data["path"], FIX), load_preset(sc.data["preset"]), layer="unknown")
    assert validate(r) == [] and validate(u) == []
    st = r["run"]["settings"]
    assert st["custom"] is True and st["overrides"] == [{"key": "frame_cap_fps", "preset_value": 0, "value": 60}]
    assert st["base_preset"]["id"] == "series-x-default" and st["resolved"]["frame_cap_fps"] == 60
    codes = {f["code"]: f for f in r["validity"]["flags"]}
    assert codes["CUSTOM_SETTINGS"]["severity"] == "info"
    assert "nvidia_smi" in codes["COLLECTOR_DROPPED"]["detail"] and "process_memory" not in codes["COLLECTOR_DROPPED"]["detail"]
    assert r["run"]["output"] == {"root_label": "benchmark-output", "run_folder": "run"}
    ucodes = {f["code"] for f in u["validity"]["flags"]}
    assert {"LAYER_UNKNOWN", "CAMERA_UNCONTROLLED"} <= ucodes
    assert u["provenance"]["layer"]["profile"]["id"] == "unknown" and u["provenance"]["layer"]["capabilities"]["launch"] is False


def test_shader_cache_section_and_compile_flags():
    from datetime import datetime, timezone
    sc = load_scenario("indoor", FIX)

    def stamp(t):
        return datetime.fromtimestamp(t, timezone.utc).strftime("%Y-%m-%dT%H:%M:%S.%fZ")

    def line(t, making):
        return (f"{stamp(t)}  INFO victory_gpu::host: 60.0 fps, 16.0 ms/frame (0.1 preparing: copies 0.0 ms 0.0 MB), "
                f"5000 draws/frame, dropped 0 draws or dispatches ({making} being made) and 0 indirect")
    with tempfile.TemporaryDirectory() as d:
        folder = synthetic.make(Path(d) / "run")
        T0 = synthetic.T0
        log = [line(T0 + s, m) for s, m in ((5, 9), (35, 0), (40, 3), (45, 0), (80, 0), (85, 0))]
        (folder / "play-log.log").write_text("\n".join(log) + "\n", encoding="utf-8")
        meta = json.loads((folder / "run.json").read_text())
        meta["shader_cache"] = {"state": "cold", "evidence": {"path": "<cache>/indoor", "exists": False, "files": None,
                                "bytes": None, "layer_files": None, "build_match": "unknown", "settings_match": "unknown",
                                "notes": ["the cache folder does not exist yet"]}}
        meta["warmup_before"] = False
        (folder / "run.json").write_text(json.dumps(meta))
        r = build(load(folder), sc, load_path(sc.data["path"], FIX), load_preset(sc.data["preset"]))
        meta["warmup_pass"] = True
        (folder / "run.json").write_text(json.dumps(meta))
        w = build(load(folder), sc, load_path(sc.data["path"], FIX), load_preset(sc.data["preset"]))
    assert validate(r) == [] and validate(w) == []
    flags = {f["code"]: f for f in r["validity"]["flags"]}
    assert flags["SHADERS_COMPILED_DURING_MEASUREMENT"]["segments"] == ["kitchen-hold-a"]
    assert flags["SHADER_CACHE_NOT_WARM"]["severity"] == "warn" and r["validity"]["valid"] is True
    rows = {x["id"]: x for x in r["shader_cache"]["compiles"]["per_segment"]}
    assert rows["kitchen-hold-a"]["lines_with_compiles"] == 1 and rows["kitchen-hold-a"]["max_being_made"] == 3
    assert rows["kitchen-hold-b"]["lines_with_compiles"] == 0 and rows["settle"]["lines_with_compiles"] == 1
    assert r["shader_cache"]["before_run"]["state"] == "cold" and r["shader_cache"]["warmup_pass_before"] is False
    assert w["validity"]["valid"] is False and w["shader_cache"]["this_run_is_warmup"] is True
    text = summarize(r)
    assert "SHADERS COMPILED DURING MEASUREMENT" in text and "Shader cache before the run: cold" in text


def test_host_not_quiet_warns_and_keeps_the_run():
    """The quiet gate never refuses (int1, 2026-12-04): a run started without a quiet window carries
    HOST_NOT_QUIET (warn) with the CPU and disk averages over the wait, its validity unchanged."""
    sc = load_scenario("indoor", FIX)
    path = load_path(sc.data["path"], FIX)
    base = build(load(LEGACY), sc, path, load_preset(sc.data["preset"]))
    run = load(LEGACY)
    run.events.append({"event": "host-not-quiet", "waited_s": 600.4, "cpu_avg_pct": 52.3, "disk_busy_avg_pct": {"C:": 14.2, "D:": 3.0},
                       "disk_busy_max_pct_seen": {"C:": 61.0, "D:": 9.0}, "window_s": 15.0, "disk_busy_max_pct": 10.0, "max_host_cpu_pct": 40.0})
    r = build(run, sc, path, load_preset(sc.data["preset"]))
    assert validate(r) == []
    f = next(f for f in r["validity"]["flags"] if f["code"] == "HOST_NOT_QUIET")
    assert f["severity"] == "warn"
    assert "600 s" in f["detail"] and "CPU 52 %" in f["detail"] and "C: 14 %" in f["detail"], f["detail"]
    assert r["validity"]["valid"] == base["validity"]["valid"]


def test_time_of_day_is_data_without_a_flag():
    """1.4.0: a path naming a time of day gets run/shot time_of_day as plain data: no flag when it
    was not set or drifted (TIME_OF_DAY_NOT_SET was removed, owner 2026-12-04), no CLOCK_NOT_PINNED."""
    from gtavi_bench.definitions import plan
    sc = load_scenario("indoor", FIX)
    path = load_path(sc.data["path"], FIX)
    path.data["clock"]["time_of_day"] = "12:00"
    path.data["requires"] = ["camera_pin", "clock_pin"]
    measured = [s["id"] for s in plan(path.data) if s["measured"]]
    run = load(LEGACY)
    run.events.append({"event": "time-of-day", "requested": "12:00", "set": False, "reason": "no map: no camera map is configured"})
    r = build(run, sc, path, load_preset(sc.data["preset"]))
    assert validate(r) == []
    codes = {f["code"]: f for f in r["validity"]["flags"]}
    assert "TIME_OF_DAY_NOT_SET" not in codes and "CLOCK_NOT_PINNED" not in codes
    assert r["run"]["time_of_day"]["set"] is False and "no map" in r["run"]["time_of_day"]["reason"]
    run = load(LEGACY)
    run.events += [{"event": "time-of-day", "requested": "12:00", "set": True, "observed": "12:0:0"},
                   {"event": "time-of-day-check", "segment": measured[0], "observed": "12:0:0", "weather": None},
                   {"event": "time-of-day-check", "segment": measured[-1], "observed": "12:3:10", "weather": None}]
    r = build(run, sc, path, load_preset(sc.data["preset"]))
    assert validate(r) == []
    assert r["run"]["time_of_day"]["observed_at_pin"] == "12:0:0"
    assert not any(f["code"] == "TIME_OF_DAY_NOT_SET" for f in r["validity"]["flags"])


def test_shot_time_of_day_lighting_and_clock_not_held():
    """0.6.0: a shot's own time of day: requested, lighting, set and the clock at the start and end of its window;
    CLOCK_NOT_HELD when a set time moved more than 5 game minutes; a later shot asking for the run's time while
    another is in force records why; run_summary.lighting splits the shots by lighting."""
    from gtavi_bench.definitions import path_shots, plan
    from gtavi_bench.report import lighting_of
    sc = load_scenario("indoor", FIX)
    path = load_path(sc.data["path"], FIX)
    path.data["clock"]["time_of_day"] = "12:00"
    shots = [dict(s) for s in path_shots(path.data)]
    shots[0]["time_of_day"] = "23:00"
    for seg in path.data["segments"]:
        if seg["measured"]:
            seg["shot"] = seg["id"]
    path.data["shots"] = shots
    measured = [s["id"] for s in plan(path.data) if s["measured"]]
    assert measured == [s["id"] for s in shots]
    run = load(LEGACY)
    run.events += [{"event": "time-of-day", "requested": "12:00", "set": True, "observed": "12:0:0"},
                   {"event": "shot-time-of-day", "segment": "warmup", "shot": None, "requested": "23:00", "set": True, "observed": "23:0:0"},
                   {"event": "time-of-day-start", "segment": measured[0], "requested": "23:00", "observed": "23:0:0", "weather": None},
                   {"event": "time-of-day-check", "segment": measured[0], "requested": "23:00", "observed": "23:9:0", "weather": None},
                   {"event": "time-of-day-start", "segment": measured[1], "requested": "12:00", "observed": "23:9:0", "weather": None},
                   {"event": "time-of-day-check", "segment": measured[1], "requested": "12:00", "observed": "23:9:0", "weather": None}]
    r = build(run, sc, path, load_preset(sc.data["preset"]))
    assert validate(r) == []
    a, b = r["shots"]
    assert (a["time_of_day"]["requested"], a["time_of_day"]["lighting"], a["time_of_day"]["set"]) == ("23:00", "night", True)
    assert (a["time_of_day"]["observed_at_start"], a["time_of_day"]["observed_at_end"]) == ("23:0:0", "23:9:0")
    assert "CLOCK_NOT_HELD" in a["flags"]
    f = next(f for f in r["validity"]["flags"] if f["code"] == "CLOCK_NOT_HELD")
    assert f["severity"] == "warn" and f["segments"] == [measured[0]] and "9 game minutes" in f["detail"]
    assert b["time_of_day"]["set"] is False and "23:00" in b["time_of_day"]["reason"] and "CLOCK_NOT_HELD" not in b["flags"]
    light = r["run_summary"]["lighting"]
    assert list(light) == ["day", "night"] and light["night"]["shots"] == [a["id"]] and light["day"]["times"] == ["12:00"]
    assert light["night"]["measured_s"] > 0 and light["night"]["frame_time"]["mean_fps"] is not None
    assert [lighting_of(t) for t in ("06:15", "12:00", "19:45", "23:00", "4:59:0", "bad")] == ["dawn", "day", "dusk", "night", "night", None]


def test_focus_unavailable_invalidates_and_leaves_the_pools():
    """0.6.0: a shot with requires ["focus"] in a run without the streaming focus is FOCUS_UNAVAILABLE (invalid) and
    left out of the run's and its category's pooled frames; a run that set the focus has no flag."""
    from gtavi_bench.definitions import path_shots
    sc = load_scenario("indoor", FIX)
    path = load_path(sc.data["path"], FIX)
    shots = [dict(s) for s in path_shots(path.data)]
    for seg in path.data["segments"]:
        if seg["measured"]:
            seg["shot"] = seg["id"]
    path.data["shots"] = shots
    base = build(load(LEGACY), sc, path, load_preset(sc.data["preset"]))
    shots[1]["requires"] = ["focus"]
    r = build(load(LEGACY), sc, path, load_preset(sc.data["preset"]))
    assert validate(r) == []
    a, b = r["shots"]
    f = next(f for f in r["validity"]["flags"] if f["code"] == "FOCUS_UNAVAILABLE")
    assert f["severity"] == "invalid" and f["segments"] == [b["measured_segment"]] and "no streaming focus" in f["detail"]
    assert b["valid"] is False and "FOCUS_UNAVAILABLE" in b["flags"] and "FOCUS_UNAVAILABLE" not in a["flags"]
    assert r["run_summary"]["frame_time"]["frames"] < base["run_summary"]["frame_time"]["frames"]
    cat = r["run_summary"]["categories"][b["category"]]
    assert cat["frame_time"]["frames"] < base["run_summary"]["categories"][b["category"]]["frame_time"]["frames"]
    run = load(LEGACY)
    run.events.append({"event": "stream-focus", "set": True, "world": [0.0, 0.0, 0.0]})
    r = build(run, sc, path, load_preset(sc.data["preset"]))
    assert not any(f["code"] == "FOCUS_UNAVAILABLE" for f in r["validity"]["flags"])
    assert r["run_summary"]["frame_time"]["frames"] == base["run_summary"]["frame_time"]["frames"]


def test_dlss_unavailable_flag():
    """A layer runtime (DLSS) the harness could not find: warn when the settings ask for it, else info."""
    sc = load_scenario("indoor", FIX)
    path = load_path(sc.data["path"], FIX)
    for wanted, sev in ((True, "warn"), (False, "info")):
        run = load(LEGACY)
        run.events.append({"event": "layer-runtime", "env": "VICTORY_STREAMLINE_DIR", "found": False, "wanted": wanted,
                           "flag": "DLSS_UNAVAILABLE", "reason": "no sl.interposer.dll found"})
        r = build(run, sc, path, load_preset(sc.data["preset"]))
        assert validate(r) == []
        f = next(f for f in r["validity"]["flags"] if f["code"] == "DLSS_UNAVAILABLE")
        assert f["severity"] == sev and "sl.interposer.dll" in f["detail"]


def test_every_bundled_path_gives_a_valid_report():
    """A report built over each shipped path file validates (a path's `partial` status once failed every real run)."""
    from gtavi_bench.definitions import ROOT
    ids = sorted(p.stem for p in (ROOT / "paths").glob("*.json"))
    assert ids, "no bundled paths"
    sc = load_scenario("indoor", FIX)
    for ident in ids:
        path = load_path(ident, ROOT)
        r = build(load(LEGACY), sc, path, load_preset(sc.data["preset"]))
        assert r["run"]["path"]["status"] == path.data["status"]
        assert validate(r) == [], (ident, validate(r))

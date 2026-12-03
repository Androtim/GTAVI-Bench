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
VOLATILE = ("generated_utc",)


def report_for(folder: Path) -> dict:
    sc = load_scenario("indoor")
    return build(load(folder), sc, load_path(sc.data["path"]), load_preset(sc.data["preset"]))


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
    assert r["provenance"]["effective_settings"]["matches_preset"] is True
    assert r["provenance"]["machine"]["gpu"].startswith("NVIDIA")
    assert r["recording"]["video"]["sha256"] == json.loads((LEGACY / "video.ref.json").read_text())["sha256"]
    assert r["run"]["exit"]["graceful"] is True
    assert "<path>/keys.txt" == r["provenance"]["env"]["VICTORY_KEYS_FILE"]


def test_legacy_report_matches_committed_example():
    assert EXPECTED.is_file(), "regenerate with: python -m gtavi_bench report-from-run tests/fixtures/legacy-indoor-run --scenario indoor -o tests/fixtures/report-legacy-indoor.json"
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

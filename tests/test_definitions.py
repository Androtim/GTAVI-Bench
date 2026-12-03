# SPDX-License-Identifier: GPL-3.0-or-later
"""Presets, camera paths, scenarios and layer profiles load; the reference profile maps presets correctly."""
from pathlib import Path

from gtavi_bench.adapter import ProfileAdapter, get
from gtavi_bench.definitions import (MAX_FIXED_LENGTH_S, ROOT, check_shots, load_path, load_preset, load_scenario, path_shots,
                                     plan, validate_against)

FIX = Path(__file__).resolve().parent / "fixtures" / "definitions"
from gtavi_bench.layers import CAPABILITY_KEYS, get_profile, load_profiles, map_settings
from gtavi_bench.settings import parse_overrides, resolve

# The settings-menu file of the earlier automation's check runs ("B1 F1"), verbatim.
B1_F1 = {"VICTORY_MENU_RES": "1440", "VICTORY_MENU_FG_TYPE": "auto", "VICTORY_MENU_S_RES": "720",
         "VICTORY_MENU_DLSS": "quality", "VICTORY_MENU_FRAMEGEN": "0", "VICTORY_MENU_CONSOLE": "series-x"}


def all_ids(folder, suffix):
    return sorted(p.stem for p in (ROOT / folder).glob(f"*{suffix}"))


def victory_map(preset_id, **overrides):
    return map_settings(get_profile("victory"), resolve(load_preset(preset_id), overrides).settings)


def test_everything_loads():
    for i in all_ids("presets", ".toml"):
        load_preset(i)
    for i in all_ids("paths", ".json"):
        load_path(i)
    for i in all_ids("scenarios", ".toml"):
        s = load_scenario(i)
        load_path(s.data["path"])
        load_preset(s.data["preset"])
    assert all_ids("scenarios", ".toml") == ["standard"] and all_ids("paths", ".json") == ["standard"]   # one scenario
    profiles = load_profiles()
    assert set(profiles) == {"victory", "victory-menu", "victory-env", "victory-base", "darner", "sixmoon", "longroad",
                             "blackbebe", "leonida", "jaxe", "generic", "unknown", "vesper", "leila", "victory-bogdy",
                             "nova", "openscarlett", "fitgirl", "hitman-v7", "revictory", "victory-xmem"}
    assert "_template" not in profiles and "template" not in profiles


def test_default_preset_is_the_check_setting():
    p = load_preset("series-x-default")
    assert p.data["check_settings"] is True
    m = victory_map("series-x-default")
    menu = m.channels["menu"]
    assert {k: menu[k] for k in B1_F1} == B1_F1
    assert menu["VICTORY_MENU_FPS"] == "1000"
    assert m.channels["set"] == {"VICTORY_FULLSCREEN": "0"}
    assert m.unsupported == []
    for i in all_ids("scenarios", ".toml"):
        assert load_scenario(i).data["preset"] == "series-x-default"


def test_every_preset_maps_on_the_reference_layer():
    for i in all_ids("presets", ".toml"):
        m = victory_map(i)
        assert m.unsupported == [], (i, m.unsupported)
        assert set(m.applied) == set(resolve(load_preset(i)).settings), i
    assert victory_map("series-x-4k-dlaa").channels["menu"]["VICTORY_MENU_RES"] == "4k"
    assert victory_map("series-x-fg2x").channels["menu"]["VICTORY_MENU_FRAMEGEN"] == "2"


def test_unsupported_settings_are_reported_not_dropped():
    m = victory_map("series-x-default", frame_cap_fps=45)
    assert any(u.startswith("frame_cap_fps=45") for u in m.unsupported)
    m = victory_map("series-s", output_resolution="2560x1440")
    assert m.unsupported, "Series S at 1440p violates the profile's constraint"
    settings = resolve(load_preset("series-x-default")).settings
    m = map_settings(get_profile("unknown"), settings)
    assert m.unsupported == [] and set(m.uncontrolled) == set(settings)      # degraded, not blocked


def test_capability_matrices_are_complete():
    for p in {p.id: p for p in load_profiles().values()}.values():
        mat = p.capability_matrix()
        assert set(CAPABILITY_KEYS) <= set(mat) and "launch" in mat and "settings" in mat
    v, u = get_profile("victory").capability_matrix(), get_profile("unknown").capability_matrix()
    assert v["camera_pin"] and v["key_file_input"] and v["launch"] is True and not v["camera_path_player"]
    assert not u["camera_pin"] and u["launch"] is False


def test_standard_is_four_fixed_shots():
    p = load_path("standard").data
    assert p["fixed_length_s"] <= MAX_FIXED_LENGTH_S == 240
    shots = path_shots(p)
    assert [(s["id"], s["area"], s["camera"]) for s in shots] == [
        ("indoor-static", "indoor", "static"), ("indoor-moving", "indoor", "moving"),
        ("outdoor-static", "outdoor", "static"), ("outdoor-moving", "outdoor", "moving")]
    t = plan(p)
    assert t[-1]["end"] == p["fixed_length_s"] == 235.0
    assert sum(x["end"] - x["start"] for x in t if x["measured"]) == 180.0
    assert [x["role"] for x in t] == ["settle", "measure", "settle", "measure", "transition", "settle", "measure", "settle", "measure"]
    assert all(x["shot"] for x in t if x["role"] != "transition")
    assert {s["id"]: s["status"] for s in shots}["indoor-static"] == "scouted"
    assert {s["status"] for s in shots[1:]} == {"unscouted"}          # until a game run scouts them
    assert load_scenario("standard").data["path"] == "standard"


def test_shot_rules():
    p = load_path("standard").data
    assert check_shots(p) == []
    longer = dict(p, segments=[dict(p["segments"][0], duration_s=15.0), *p["segments"][1:]])
    assert any("adds up" in x for x in check_shots(longer))
    over = dict(p, fixed_length_s=300.0)
    assert any("over 240" in x for x in check_shots(over)) and validate_against(over, "camera-path.schema.json")
    two = dict(p, segments=[*p["segments"], dict(p["segments"][1], id="indoor-static-2")], fixed_length_s=280.0)
    assert any("exactly one measure" in x for x in check_shots(two))
    measured_transition = dict(p, segments=[dict(s, measured=True) if s["role"] == "transition" else s for s in p["segments"]])
    assert any("transition" in x for x in check_shots(measured_transition))


def test_legacy_plan_timeline():
    t = plan(load_path("indoor-kitchen", FIX).data)
    assert [(s["id"], s["start"], s["end"], s["measured"]) for s in t] == [
        ("settle", 0.0, 10.0, False), ("warmup", 10.0, 30.0, False),
        ("kitchen-hold-a", 30.0, 75.0, True), ("kitchen-hold-b", 75.0, 120.0, True)]


def test_path_schema_rejects_bad_paths():
    d = load_path("indoor-kitchen", FIX).data
    bad = dict(d, segments=[{"id": "x", "kind": "move", "measured": True, "duration_s": 5}])
    assert validate_against(bad, "camera-path.schema.json")
    assert validate_against(dict(d, status="maybe"), "camera-path.schema.json")


def test_launch_plan_is_isolated():
    ad = get("victory")
    assert isinstance(ad, ProfileAdapter)
    settings = resolve(load_preset("series-x-default")).settings
    lp = ad.launch_plan(settings, Path("L/victory.exe"), Path("G/game.exe"), Path("R"), Path("C"), Path("R/data"))
    assert lp.supported and lp.argv[1] == "play" and lp.argv[2].endswith("game.exe")
    assert lp.env["VICTORY_HOME"].endswith("home") and "VICTORY_CACHE_DIR" in lp.env and "VICTORY_DATA_DIR" in lp.env
    assert "VICTORY_BENCH_CSV=R/frames.csv" in [a.replace("\\", "/") for a in lp.argv]
    assert "VICTORY_FULLSCREEN=0" in lp.argv
    assert lp.settings_file["entries"]["VICTORY_MENU_RES"] == "1440"
    assert not get("unknown").launch_plan(settings, Path("x.exe"), Path("g.exe"), Path("R"), Path("C"), None).supported


def test_overrides_resolve_and_mark_custom():
    p = load_preset("series-x-default")
    r = resolve(p, parse_overrides(["frame_generation=2x", "output_resolution=3840x2160", "frame_cap_fps=60"]))
    assert r.custom and r.settings["frame_generation"] == "2x" and r.settings["frame_cap_fps"] == 60
    assert {o["key"]: (o["preset_value"], o["value"]) for o in r.overrides} == {
        "frame_generation": ("off", "2x"), "output_resolution": ("2560x1440", "3840x2160"), "frame_cap_fps": (0, 60)}
    assert not resolve(p, parse_overrides(["frame_generation=off"])).custom   # same as the preset: not a change
    for bad in (["nope=1"], ["frame_generation=9x"], ["frame_cap_fps=fast"], ["no-equals"]):
        try:
            resolve(p, parse_overrides(bad))
        except ValueError:
            continue
        raise AssertionError(f"{bad} was accepted")


def test_profiles_are_data_with_sources():
    import json
    for p in {p.id: p for p in load_profiles().values()}.values():
        text = json.dumps(p.data)
        assert "{P}" not in text and "{p}" not in text, p.id            # every prefix substituted
        if p.status not in ("fallback", "generic"):
            ev = p.data.get("evidence", [])
            assert ev and all(len(e["commit"]) == 40 and "/" in e["repo"] for e in ev), p.id
        assert not any(k in p.data for k in ("code", "script")), p.id


def test_family_profiles_map_the_default_preset():
    s = resolve(load_preset("series-x-default")).settings
    d = map_settings(get_profile("darner"), s)
    assert d.unsupported == [] and d.channels["cli"] == {"--res": "1440", "--dlss": "quality", "--fps": "1000", "--fg-type": "auto"}
    assert d.channels["set"] == {"DARNER_FULLSCREEN": "0"}
    lp = get("darner").launch_plan(s, Path("L/darner.exe"), Path("G/g.exe"), Path("R"), Path("C"), None, Path("H"))
    assert lp.argv[0].endswith("darner.exe") and lp.argv[1] == "play" and lp.argv[2].endswith("g.exe")
    assert "DARNER_BENCH_CSV=" in " ".join(lp.argv) and lp.env["DARNER_HOME"] == "H"
    lr = map_settings(get_profile("leonida"), s)
    assert lr.unsupported == [] and lr.uncontrolled == ["frame_generation_type"]
    assert lr.channels["env"] == {"LEONIDA_OUTPUT": "2560x1440", "LEONIDA_DLSS_QUALITY": "quality", "LEONIDA_FPS_CAP": "0"}
    assert lr.channels["cli"] == {"--console": "series-x"}
    e = map_settings(get_profile("victory-env"), s)
    assert e.unsupported == [] and e.channels["env"] == {"VICTORY_OUTPUT": "2560x1440"}
    assert set(e.uncontrolled) == {"upscaler", "upscaler_mode", "frame_generation", "frame_generation_type",
                                   "frame_cap_fps", "window_mode"}
    up = resolve(load_preset("series-x-default"), {"upscaler_mode": "ultraperformance"}).settings
    assert map_settings(get_profile("longroad"), up).unsupported and not map_settings(get_profile("darner"), up).unsupported
    hw = resolve(load_preset("series-x-default"), {"ray_tracing": "hardware"}).settings
    assert map_settings(get_profile("victory"), hw).channels["set"]["VICTORY_HW_RT"] == "1"
    assert map_settings(get_profile("victory-env"), hw).unsupported


def test_bundled_save_matches_its_hash_list():
    """The benchmark save shipped with the tool (saves/first) is byte-identical to saves/first.sha256."""
    import hashlib
    from gtavi_bench.appdirs import bundled_saves
    root = bundled_saves()
    listed = {}
    for line in (root / "first.sha256").read_text(encoding="utf-8").splitlines():
        h, name = line.split(" ", 1)
        listed[name.lstrip("*")] = h
    found = {p.relative_to(root / "first").as_posix(): hashlib.sha256(p.read_bytes()).hexdigest()
             for p in (root / "first").rglob("*") if p.is_file()}
    assert found == listed
    assert "7952987A/storage/settings/settings.xml" in found

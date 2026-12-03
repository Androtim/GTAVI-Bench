"""Presets, camera paths and scenarios load, and the adapter maps presets as the presets declare."""
from gtavi_bench.adapter import KiloNvidiaAdapter
from gtavi_bench.definitions import ROOT, load_path, load_preset, load_scenario, plan, validate_against
from gtavi_bench.run import blockers

# The settings-menu file of the earlier automation's check runs ("B1 F1"), verbatim.
B1_F1 = {"VICTORY_MENU_RES": "1440", "VICTORY_MENU_FG_TYPE": "auto", "VICTORY_MENU_S_RES": "720",
         "VICTORY_MENU_DLSS": "quality", "VICTORY_MENU_FRAMEGEN": "0", "VICTORY_MENU_CONSOLE": "series-x"}


def all_ids(folder, suffix):
    return sorted(p.stem for p in (ROOT / folder).glob(f"*{suffix}"))


def test_everything_loads():
    for i in all_ids("presets", ".toml"):
        load_preset(i)
    for i in all_ids("paths", ".json"):
        load_path(i)
    for i in all_ids("scenarios", ".toml"):
        s = load_scenario(i)
        load_path(s.data["path"])
        load_preset(s.data["preset"])
    assert set(all_ids("scenarios", ".toml")) >= {"indoor", "outdoor", "busy", "empty"}


def test_default_preset_is_the_check_setting():
    p = load_preset("series-x-default")
    assert p.data["check_settings"] is True
    menu = KiloNvidiaAdapter().menu_file(p.data)
    assert {k: menu[k] for k in B1_F1} == B1_F1
    assert menu["VICTORY_MENU_FPS"] == "1000"
    assert KiloNvidiaAdapter().preset_switches(p.data) == {"VICTORY_FULLSCREEN": "0"}
    for i in all_ids("scenarios", ".toml"):
        assert load_scenario(i).data["preset"] == "series-x-default"


def test_layer_map_agrees_with_adapter():
    ad = KiloNvidiaAdapter()
    for i in all_ids("presets", ".toml"):
        p = load_preset(i).data
        produced = {f"menu:{k}={v}" for k, v in ad.menu_file(p).items()} | {f"set:{k}={v}" for k, v in ad.preset_switches(p).items()}
        for field, how in p["layer_map"]["kilo-nvidia"].items():
            if how.startswith(("menu:", "set:")):
                assert how in produced, f"{i}: {field} declares {how}, adapter gives {sorted(produced)}"


def test_indoor_plan_timeline():
    t = plan(load_path("indoor-kitchen").data)
    assert [(s["id"], s["start"], s["end"], s["measured"]) for s in t] == [
        ("settle", 0.0, 10.0, False), ("warmup", 10.0, 30.0, False),
        ("kitchen-hold-a", 30.0, 75.0, True), ("kitchen-hold-b", 75.0, 120.0, True)]


def test_unscouted_scenarios_are_blocked():
    ad = KiloNvidiaAdapter()
    for i in ("outdoor", "busy", "empty"):
        s = load_scenario(i)
        b = blockers(s, load_path(s.data["path"]), ad)
        assert any("unscouted" in x for x in b) and any("camera_path_player" in x for x in b)
    s = load_scenario("indoor")
    assert blockers(s, load_path("indoor-kitchen"), ad) == []


def test_path_schema_rejects_bad_paths():
    d = load_path("indoor-kitchen").data
    bad = dict(d, segments=[{"id": "x", "kind": "move", "measured": True, "duration_s": 5}])
    assert validate_against(bad, "camera-path.schema.json")
    assert validate_against(dict(d, status="maybe"), "camera-path.schema.json")


def test_launch_plan_is_isolated():
    ad = KiloNvidiaAdapter()
    from pathlib import Path
    lp = ad.launch_plan(Path("L/victory.exe"), Path("G/game.exe"), Path("R"), Path("C"), load_preset("series-x-default").data, Path("R/data"))
    assert lp.env["VICTORY_HOME"].endswith("home") and "VICTORY_CACHE_DIR" in lp.env and "VICTORY_DATA_DIR" in lp.env
    assert "VICTORY_BENCH_CSV=" + str(Path("R") / "frames.csv") in lp.argv
    assert lp.argv[1] == "play"

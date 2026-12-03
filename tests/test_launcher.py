# SPDX-License-Identifier: GPL-3.0-or-later
"""Launcher choices, layer detection, run planning and the refusing Run button. Never opens a window."""
import os
import sys
import tempfile
import types
from pathlib import Path

from gtavi_bench import launcher
from gtavi_bench.layers import detect
from gtavi_bench.run import DEFAULT_OUTPUT, LAUNCH_OFF, RunRequest, launch, output_root, plan_run, run_folder_name

NOW = 1_780_000_000.0


# What a reference build's bytes contain (switch and file names), for static detection. Never executed.
VICTORY_STRINGS = b"\0".join([b"VICTORY_KEYS_FILE", b"VICTORY_MENU_FILE", b"VICTORY_HOME", b"VICTORY_DATA_DIR",
                               b"VICTORY_CACHE_DIR", b"victory-settings.txt", b"Log: ", b"VICTORY_BENCH_CSV",
                               b"VICTORY_LIVE_FILE", b"draws/frame"])


def fake_victory(root: Path, with_exe=True) -> Path:
    """A fake reference-layer source tree; with `with_exe`, a built executable under target/release,
    whose path is returned (pointing at the tree itself is refused as source code)."""
    layer = root / "layer"
    (layer / "crates" / "victory-gpu").mkdir(parents=True)
    (layer / "crates" / "victory-gpu" / "Cargo.toml").write_text('[package]\nname = "victory-gpu"\n', encoding="utf-8")
    (layer / "crates" / "victory-hle").mkdir(parents=True)
    (layer / "crates" / "victory-hle" / "Cargo.toml").write_text('[package]\nname = "victory-hle"\n', encoding="utf-8")
    (layer / "README.md").write_text("Set VICTORY_HOME to ...\n", encoding="utf-8")
    for rel in ("apps/victory/src/play.rs", "crates/victory-gpu/src/host/frame_log.rs"):
        (layer / rel).parent.mkdir(parents=True, exist_ok=True)
        (layer / rel).write_text("", encoding="utf-8")
    (layer / "Cargo.toml").write_text('[workspace.package]\nversion = "0.9.1"\n', encoding="utf-8")
    git = layer / ".git"
    (git / "refs" / "heads").mkdir(parents=True)
    (git / "HEAD").write_text("ref: refs/heads/master\n", encoding="utf-8")
    (git / "refs" / "heads" / "master").write_text("ab" * 20 + "\n", encoding="utf-8")
    if with_exe:
        rel = layer / "target" / "release"
        rel.mkdir(parents=True)
        (rel / "victory.exe").write_bytes(b"MZ" + VICTORY_STRINGS)     # placeholder bytes: never executed
        return rel / "victory.exe"
    return layer


def fake_saves_and_map(root: Path) -> tuple[str, str]:
    """A frozen-save folder holding `first/` and a placeholder camera-map file (planning only checks they exist)."""
    (root / "saves" / "benchmark-save-v1.0").mkdir(parents=True)
    m = root / "camera-map.json"
    m.write_text("{}", encoding="utf-8")
    return str(root / "saves"), str(m)


def fake_game(root: Path) -> Path:
    g = root / "game"
    g.mkdir()
    (g / "game_scarlett_master.exe").write_bytes(b"")
    return g


class Env:
    """Point the launcher's per-user state and config.toml at a temporary folder."""
    def __init__(self, d: Path):
        self.d, self.saved = d, {}

    def __enter__(self):
        for k, v in (("GTAVI_BENCH_CONFIG_DIR", str(self.d / "user")), ("GTAVI_BENCH_CONFIG", str(self.d / "config.toml"))):
            self.saved[k] = os.environ.get(k)
            os.environ[k] = v
        return self

    def __exit__(self, *exc):
        for k, v in self.saved.items():
            if v is None:
                os.environ.pop(k, None)
            else:
                os.environ[k] = v


def test_detects_reference_layer_and_falls_back():
    with tempfile.TemporaryDirectory() as d:
        d = Path(d)
        det = detect(fake_victory(d), use_cache=False)
        assert det.profile.id == "victory" and det.exe.name == "victory.exe" and det.confidence == "high"
        # Git state belongs to the source tree, never to the executable
        assert det.version["source_tree"]["commit"] == "ab" * 20 and det.version["source_tree"]["ref"] == "master"
        assert det.version["package_version"] == "0.9.1" and "commit" not in det.version
        assert any("crate victory-gpu" in e for e in det.evidence)
        src = detect(d / "layer", use_cache=False)               # the source tree: refused, with the build to use
        assert src.kind == "source" and src.suggestion == det.exe
        other = d / "other"
        other.mkdir()
        (other / "some-layer.exe").write_bytes(b"")
        assert detect(other).profile.id == "unknown"


def test_state_round_trip_and_config_defaults():
    with tempfile.TemporaryDirectory() as d, Env(Path(d)):
        d = Path(d)
        (d / "config.toml").write_text('[layer]\npath = "L"\n[game]\npath = "G"\n', encoding="utf-8")
        s = launcher.load_state()
        assert s["layer"] == "L" and s["game"] == "G" and s["preset"] == "series-x-default" and s["output"] == ""
        s.update(preset="series-s", overrides={"frame_cap_fps": "60"}, scenarios=["standard", "retired-one"], output="out")
        f = launcher.save_state(s)
        assert f.parent == d / "user" and f.is_file()
        s2 = launcher.load_state()
        assert (s2["preset"], s2["overrides"], s2["scenarios"], s2["output"]) == ("series-s", {"frame_cap_fps": "60"}, ["standard"], "out")
        f.write_text("{not json", encoding="utf-8")
        assert launcher.load_state()["preset"] == "series-x-default"     # a broken file falls back to defaults


def test_output_folder_default_and_naming():
    root, label = output_root("")
    assert root == DEFAULT_OUTPUT and label == "benchmark-output"
    if not getattr(sys, "frozen", False):       # the packaged exe writes to Documents\GTAVI-Bench instead
        assert DEFAULT_OUTPUT.name == "benchmark-output"
        assert "benchmark-output/" in (DEFAULT_OUTPUT.parent / ".gitignore").read_text(encoding="utf-8")
    with tempfile.TemporaryDirectory() as d:
        assert output_root(d) == (Path(d), "custom")
    n = run_folder_name("indoor", "series-x-default", False, NOW)
    assert n.endswith("-indoor-series-x-default") and len(n.split("-")[0]) == 8
    assert run_folder_name("indoor", "series-x-default", True, NOW).endswith("-custom")


def test_plan_ready_standard_and_refusal():
    with tempfile.TemporaryDirectory() as d:
        d = Path(d)
        saves, cmap = fake_saves_and_map(d)
        req = RunRequest(layer=str(fake_victory(d)), game=str(fake_game(d)), scenarios=["standard"], output=str(d / "out"),
                         overrides={"framegen": "2x"}, saves=saves, camera_map=cmap)
        cold = plan_run(req, now=NOW)
        assert cold["ready"] and cold["warmup"]["needed"] == ["standard"] and cold["shader_cache_warning"].startswith("WARNING")
        sc = cold["scenarios"][0]
        assert sc["fixed_length_s"] == 235.0 and [s["id"] for s in sc["shots"]] == [
            "indoor-static", "indoor-moving", "outdoor-static", "outdoor-moving"]
        assert any("SHOT_UNSCOUTED" in x and "outdoor-static" in x for x in sc["degradations"])
        assert any("CAMERA_PATH_UNAVAILABLE" in x and "indoor-moving" in x for x in sc["degradations"])
        assert cold["scenarios"][0]["shader_cache"]["state"] == "cold"
        ok, why = launch(cold, confirmed=True)
        assert not ok and "--warmup" in why                                     # must choose: warm up, or proceed
        req.warmup = True
        assert plan_run(req, now=NOW)["scenarios"][0]["warmup_run_folder"].endswith("-custom-warmup")
        req.warmup = False
        p = plan_run(req, now=NOW)
        assert p["blockers"] == [] and p["ready"] is True, p
        assert p["layer"]["profile"] == "victory" and p["layer"]["capabilities"]["camera_pin"]
        assert p["settings"]["custom"] and p["settings"]["resolved"]["framegen"] == "2x"
        sc = p["scenarios"][0]
        assert sc["run_folder"].endswith("-standard-series-x-default-custom")
        assert sc["launch"]["settings_file"]["entries"]["VICTORY_MENU_FRAMEGEN"] == "2"
        assert p["output"]["root_label"] == "custom"
        assert launch(p, confirmed=False) == (False, "not confirmed")
        assert launch(p, confirmed=True) == (False, LAUNCH_OFF)               # off unless config says allow_launch
        assert launch(p, confirmed=True, req=req, cfg={"run": {"allow_launch": False}}) == (False, LAUNCH_OFF)
        assert not (d / "out").exists(), "planning must not create folders"


def test_plan_blocks_and_degrades():
    with tempfile.TemporaryDirectory() as d:
        d = Path(d)
        p = plan_run(RunRequest(layer=str(fake_victory(d, with_exe=False)), game=str(d), scenarios=["standard"],
                                saves=str(d / "no-saves")), now=NOW)
        assert not p["ready"]
        assert any("victory.exe" in b for b in p["blockers"]) and any("game executable" in b for b in p["blockers"])
        assert any("frozen save 'benchmark-save-v1.0'" in b for b in p["scenarios"][0]["blockers"])
        assert any("camera map" in b for b in p["scenarios"][0]["blockers"])
        assert any("path player" in x for x in p["scenarios"][0]["degradations"])     # flagged per shot, not blocked
        unk = d / "unk"
        unk.mkdir()
        p = plan_run(RunRequest(layer=str(unk), game=str(fake_game(d)), scenarios=["standard"]), now=NOW)
        assert p["layer"]["profile"] == "unknown" and any("not recognised" in b for b in p["blockers"])
        assert any("camera not controlled" in x for x in p["scenarios"][0]["degradations"])
        ok, why = launch(p, confirmed=True)
        assert not ok and why.startswith("not ready")


def test_cli_launch_remembers_and_refuses():
    with tempfile.TemporaryDirectory() as d, Env(Path(d)):
        d = Path(d)
        args = types.SimpleNamespace(layer=str(fake_victory(d)), game=str(fake_game(d)), preset=None,
                                     set=["frame_cap_fps=60"], clear_settings=False, scenario=["standard"],
                                     output=str(d / "out"), no_save=False, run=True, yes=True, gui=False)
        import contextlib
        import io
        with contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(io.StringIO()) as err:
            assert launcher.cli(args) == 2                     # --set on a base preset is refused
        assert "locked" in err.getvalue() and "custom preset" in err.getvalue()
        launcher.save_state({**launcher.load_state(), "overrides": {"frame_cap_fps": "60"}})   # an older remembered change
        args.set = []
        with contextlib.redirect_stdout(io.StringIO()) as out, contextlib.redirect_stderr(io.StringIO()) as err:
            rc = launcher.cli(args)
        assert "WARNING: shaders may not be preloaded" in err.getvalue()
        assert rc == 2 and "run refused" in out.getvalue()
        assert launcher.load_state()["overrides"] == {"frame_cap_fps": "60"}
        assert not (d / "out").exists()

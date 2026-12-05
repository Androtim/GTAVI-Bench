# SPDX-License-Identifier: GPL-3.0-or-later
"""Per-frame log readers of the layer families, on synthetic files; family detection on fake folders."""
import tempfile
from pathlib import Path

from gtavi_bench.framelogs import parse_stats_line, read
from gtavi_bench.layers import detect
from gtavi_bench.run import RunRequest, plan_run


def test_csv_header_with_epoch_and_with_origin():
    with tempfile.TemporaryDirectory() as d:
        f = Path(d) / "frames.csv"
        f.write_text("present,host_row,unix_us,elapsed_ms,frame_ms\n1,1,1000000000000,0,\n2,2,1000000016000,16.0,16.0\n"
                     "3,3,1000000048000,48.0,32.0\n", encoding="utf-8")
        rows = read("csv-header", f, {"columns": {"frame_ms": "frame_ms", "epoch_us": "unix_us"}}, None)
        assert rows == [(1000000.016, 16.0), (1000000.048, 32.0)]
        f.write_text("frame,elapsed_ms,frame_ms,draws\n1,16.0,16.0,900\n2,40.0,24.0,900\n", encoding="utf-8")
        assert read("csv-header", f, {"columns": {}}, 500.0) == [(500.016, 16.0), (500.04, 24.0)]
        try:
            read("csv-header", f, {"columns": {}}, None)
        except ValueError:
            pass
        else:
            raise AssertionError("elapsed times need an origin")


def test_frame_epoch_us_and_present_trace():
    with tempfile.TemporaryDirectory() as d:
        f = Path(d) / "frame-times.txt"
        f.write_text("1 2000000000000\n2 2000000020000\nnoise\n3 2000000030000\n", encoding="utf-8")
        assert read("frame-epoch-us", f, {}, None) == [(2000000.02, 20.0), (2000000.03, 10.0)]
        t = Path(d) / "present-trace.csv"
        t.write_text("frame,handed,wait,copy,present,ret,count,refresh\n1,0,0,0,100,110,1,1\n2,0,0,0,16766,16800,2,2\n",
                     encoding="utf-8")
        rows = read("present-trace", t, {}, 10.0)
        assert len(rows) == 1 and abs(rows[0][1] - 16.666) < 1e-9 and abs(rows[0][0] - 10.016766) < 1e-9


def test_stats_line():
    line = ("2026-12-03T05:33:08.850641Z  INFO victory_gpu::host: 52.5 fps, 19.0 ms/frame (0.1 preparing: copies 0.0 ms "
            "0.0 MB), 4123 draws/frame, dropped 297 draws or dispatches (2 being made) and 0 indirect")
    assert parse_stats_line(line) == {"fps": 52.5, "ms": 19.0, "draws": 4123.0, "making": 2}
    assert parse_stats_line("darner_gpu::host: 60.0 fps, 16.7 ms/frame (...), 3000 draws/frame")["making"] is None
    assert parse_stats_line("frame times: 60 frames, median 16.6 ms") is None
    # larp 85b5b41 larp-gpu host.rs:12205-12210: "dropped per frame: <d> without a host pipeline (<n> being made)"
    larp = ("2026-12-05T19:00:00.123456Z  INFO larp_gpu::host: 57.9 fps, 17.3 ms/frame (4.1 ms preparing: copies 0.6 ms "
            "1.2 MB; 2.0 ms on the GPU; 0.1 ms copying back 0.0 MB), 5210 draws/frame; dropped per frame: 3 without a "
            "host pipeline (12 being made), 0 indirect executions")
    assert parse_stats_line(larp) == {"fps": 57.9, "ms": 17.3, "draws": 5210.0, "making": 12}


def fake(root: Path, files: dict) -> Path:
    for rel, text in files.items():
        p = root / rel
        p.parent.mkdir(parents=True, exist_ok=True)
        p.write_text(text, encoding="utf-8")
    return root


def test_family_detection_on_fake_folders():
    with tempfile.TemporaryDirectory() as d:
        d = Path(d)
        darner = fake(d / "darner", {"darner.exe": "", "crates/darner-gpu/Cargo.toml": "", "apps/darner/src/play.rs": "",
                                     "README.md": "DARNER_HOME"})
        assert detect(darner).profile.id == "darner"
        mandy = fake(d / "mandy", {"d3d12/target/diag/leonida.exe": "", "d3d12/crates/leonida-gpu/Cargo.toml": ""})
        det = detect(mandy)
        assert det.profile.id == "leonida" and det.exe.name == "leonida.exe"
        env = fake(d / "env", {"victory.exe": "", "crates/victory-loader/src/resolution.rs": "",
                               "crates/victory-gpu/Cargo.toml": ""})
        assert detect(env).profile.id == "victory-env"
        base = fake(d / "base", {"victory.exe": "", "crates/victory-gpu/Cargo.toml": ""})
        assert detect(base).profile.id == "victory-base"
        only = fake(d / "only", {"victory.exe": ""})
        det = detect(only)
        # a bare victory.exe reads as the reference's play front-end (adapters/victory.toml), with the
        # reference itself among the alternatives, as the Rust tool says (`GTAVI-Bench detect`)
        assert det.profile.id == "victory-menu" and set(det.alternatives) >= {"victory"}
        menu = fake(d / "menu", {"victory.exe": "", "apps/victory/src/play.rs": "", "crates/victory-gpu/Cargo.toml": ""})
        assert detect(menu).profile.id == "victory-menu"
        osc = fake(d / "osc", {"openscarlett.exe": "", "CMakeLists.txt": "", "src/shims/x.cpp": ""})
        assert detect(osc).profile.id == "openscarlett"
        game = fake(d / "game", {"game_scarlett_master.exe": ""})
        p = plan_run(RunRequest(layer=str(osc), game=str(game), scenarios=["standard"], output=str(d / "out")))
        assert any("menus and streaming" in b for b in p["blockers"])
        unk = fake(d / "unk", {"mystery.exe": ""})
        p = plan_run(RunRequest(layer=str(unk / "mystery.exe"), game=str(game), scenarios=["standard"], output=str(d / "out"),
                                profile="generic", generic_args=["{layer_exe}", "--game", "{game_exe}"], warmup=False))
        sc = p["scenarios"][0]
        assert p["layer"]["profile"] == "generic" and not p["blockers"] and sc["blockers"] == []
        assert sc["launch"]["argv"][1:3] == ["--game", str(game / "game_scarlett_master.exe")]
        assert any("SETTINGS_UNCONTROLLED" in x for x in sc["degradations"])
        assert any("5 s average" in x for x in sc["degradations"])
        assert p["shader_cache_warning"] and sc["shader_cache"]["state"] == "unknown"
        assert not (d / "out").exists()


def test_an_elapsed_s_column_is_seconds(tmp_path):
    from gtavi_bench.framelogs import elapsed_ms_per_unit, read_csv_header
    assert (elapsed_ms_per_unit("elapsed_s"), elapsed_ms_per_unit("elapsed_ms")) == (1000.0, 1.0)
    p = tmp_path / "frames.csv"
    p.write_text("elapsed_s,dt_ms,draws\n10.000,16.667,3000\n10.017,16.700,3100\n", encoding="utf-8")   # jaxe-amd
    rows = read_csv_header(p, {"frame_ms": "dt_ms", "elapsed_ms": "elapsed_s"}, 1000.0)
    assert [round(t, 6) for t, _ in rows] == [1010.0, 1010.017] and [ms for _, ms in rows] == [16.667, 16.7]

# SPDX-License-Identifier: GPL-3.0-or-later
"""Regenerate the golden outputs the Rust port (crates/bench-core) must reproduce.

Run from the repository root:  python crates/bench-core/tests/golden/gen_golden.py
Uses the Python implementation (gtavi_bench) as the specification. Writes only under this folder.
"""
from __future__ import annotations

import copy
import json
import math
import os
import shutil
import sys
import tempfile
from pathlib import Path

REPO = Path(__file__).resolve().parents[4]
sys.path.insert(0, str(REPO))
OUT = Path(__file__).resolve().parent

from gtavi_bench import exeinfo, layers, stats, framelogs, shadercache, definitions as defs  # noqa: E402
from gtavi_bench import settings as st  # noqa: E402
from gtavi_bench.compare import compare  # noqa: E402
from gtavi_bench.ready import Criteria, ReadyDetector  # noqa: E402
from gtavi_bench.report import build  # noqa: E402
from gtavi_bench.runfolder import load  # noqa: E402
from gtavi_bench.summarize import summarize  # noqa: E402

sys.path.insert(0, str(REPO / "tests"))
import synthetic  # noqa: E402


def dump(name: str, obj) -> None:
    p = OUT / name
    p.parent.mkdir(parents=True, exist_ok=True)
    p.write_text(json.dumps(obj, indent=1) + "\n", encoding="utf-8", newline="\n")


def text(name: str, s: str) -> None:
    p = OUT / name
    p.parent.mkdir(parents=True, exist_ok=True)
    p.write_text(s, encoding="utf-8", newline="\n")


# ---------------------------------------------------------------- stats
def series():
    out = {}
    x = 12345
    vals = []
    for i in range(997):
        x = (x * 1103515245 + 12345) % (1 << 31)
        vals.append(round(14.0 + (x % 4000) / 1000.0, 3))
    vals[100] = 55.0
    vals[400] = 260.0
    vals[700] = 1200.0
    vals[701] = 101.5
    out["lcg"] = vals
    out["flat"] = [16.0] * 50
    out["single"] = [33.3]
    out["two"] = [10.0, 30.0]
    return out


def gen_stats():
    cases = {k: {"input": v, "stats": stats.frame_stats(v)} for k, v in series().items()}
    cases["empty"] = {"input": [], "stats": stats.frame_stats([])}
    lines = []
    for i in range(12):
        lines.append(stats.SummaryLine(t_end=1000.0 + i, span_s=1.0 + (i % 3) * 0.01, frames=55 + i, median_ms=16.0 + i * 0.1,
                                       p95_ms=20.0 + i, p99_ms=25.0 + i, longest_ms=40.0 + i * 30 if i != 7 else 1300.0,
                                       over_50=i % 2, over_100=1 if i in (7, 9) else 0))
    lines.append(stats.SummaryLine(t_end=1013.0, span_s=1.0, frames=0, median_ms=0, p95_ms=0, p99_ms=0, longest_ms=0,
                                   over_50=0, over_100=0))
    lines.append(stats.SummaryLine(t_end=1014.0, span_s=1.0, frames=1, median_ms=300, p95_ms=300, p99_ms=300, longest_ms=300,
                                   over_50=1, over_100=1))
    summ = {"input": [l.__dict__ for l in lines], "stats": stats.summary_stats(lines)}
    ser = {"input": [1.0, 5.5, 2.25, 9.125], "nd": [stats.series_stat([1.0, 5.5, 2.25, 9.125], nd) for nd in (0, 1, 2, 3)],
           "empty": stats.series_stat([])}
    dump("stats.json", {"frame": cases, "summary": summ, "series": ser})


# ---------------------------------------------------------------- definitions, settings, mapping
def gen_definitions():
    out = {"presets": {}, "plans": {}, "shots": {}, "profiles": {}, "mapping": {}, "resolve": {}, "launch": {}}
    for f in sorted((REPO / "presets").glob("*.toml")):
        p = defs.load_preset(f.stem)
        out["presets"][p.id] = {"ref": p.ref(), "resolved": st.from_preset(p.data)}
    for pid in ("standard",):
        p = defs.load_path(pid)
        out["plans"][pid] = {"ref": p.ref(), "plan": defs.plan(p.data), "shots": defs.path_shots(p.data),
                             "check": defs.check_path_semantics(p.data)}
    p = defs.load_path("indoor-kitchen", REPO / "tests/fixtures/definitions")
    out["plans"]["indoor-kitchen"] = {"ref": p.ref(), "plan": defs.plan(p.data), "shots": defs.path_shots(p.data),
                                      "check": defs.check_path_semantics(p.data)}
    sc = defs.load_scenario("standard")
    out["scenario"] = {"ref": sc.ref(), "path": sc.data["path"], "preset": sc.data["preset"], "save": sc.data["save"]}
    profiles = layers.load_profiles()
    seen = {}
    for name, prof in profiles.items():
        seen.setdefault(prof.id, prof)
    out["profile_names"] = sorted(profiles)
    from gtavi_bench.adapter import ProfileAdapter
    for pid, prof in seen.items():
        out["profiles"][pid] = {"version": prof.version, "status": prof.status, "title": prof.title,
                                "file": prof.file.name, "capabilities": prof.capability_matrix(),
                                "capability_lines": layers.capability_lines(prof), "save_env": layers.save_env(prof),
                                "launchable": prof.launchable, "data": prof.data}
    overrides = {"none": None, "s": ["console_profile=series-s", "output_resolution=1920x1080"],
                 "fg": {"framegen": "2x", "frame_cap_fps": "60", "upscaler": "title"},
                 "rt": ["ray_tracing=hardware", "window_mode=borderless", "upscaler_mode=dlaa"]}
    for pr in sorted(out["presets"]):
        preset = defs.load_preset(pr)
        for on, ov in overrides.items():
            r = st.resolve(preset, ov)
            key = f"{pr}+{on}"
            out["resolve"][key] = {"overrides_in": ov, "settings": r.settings, "overrides": r.overrides, "custom": r.custom}
            for pid, prof in seen.items():
                m = layers.map_settings(prof, r.settings)
                out["mapping"][f"{key}@{pid}"] = m.__dict__
                if pid in ("victory", "victory-env", "darner", "leonida", "generic"):
                    lp = ProfileAdapter(prof).launch_plan(r.settings, "L/layer.exe", "G/game.exe", "R", "C", "S", "H")
                    out["launch"][f"{key}@{pid}"] = {"supported": lp.supported, "argv": [str(a) for a in lp.argv],
                                                     "env": lp.env, "settings_file": lp.settings_file, "files": lp.files}
    bad = []
    for v in ["console_profile=xbox", "frame_cap_fps=-1", "nope=1", "frame_cap_fps=abc", "upscaler"]:
        try:
            st.parse_overrides([v])
            bad.append({"in": v, "error": None})
        except ValueError as e:
            bad.append({"in": v, "error": str(e)})
    out["bad_overrides"] = bad
    out["expand"] = layers.expand("{run}/keys.txt {x} {home}", {"run": "R", "home": "H"})
    dump("definitions.json", out)


# ---------------------------------------------------------------- frame logs
def gen_framelogs():
    lines = [
        "2026-12-03T06:33:30.123456Z INFO victory_gpu::host: 59.9 fps, 16.69 ms/frame (cpu 3.2 ms), 7056 draws/frame",
        "2026-12-03T06:33:35Z INFO victory_gpu::host: 22.0 fps, 45.45 ms/frame, dropped 12 draws or dispatches (4 being made), 14774 draws/frame",
        "no stats here",
        "x: 120 fps, 8.3 ms/frame 3 draws/frame",
    ]
    d = tempfile.mkdtemp()
    try:
        csvp = Path(d) / "frames.csv"
        csvp.write_text("frame,elapsed_ms,frame_ms,draws\n1,16.5,16.5,10\n2,33.0,16.5,10\n3,,,\n4,60.0,27.0,10\n", encoding="utf-8")
        ep = Path(d) / "ft.txt"
        ep.write_text("0 1000000\n1 1016000\nbad line\n2 1032500\n3 1032500\n4 1050000\n", encoding="utf-8")
        pt = Path(d) / "pt.csv"
        pt.write_text("a,b,c,d,e,f,g,h\n0,0,0,0,0,0,0,0\n1,1,1,1,16000,1,1,1\n2,2,2,2,33500,2,2\n3,3,3,3,50000,3,3,3\n",
                      encoding="utf-8")
        out = {"stats_lines": [{"line": l, "parsed": framelogs.parse_stats_line(l)} for l in lines],
               "csv": {"text": csvp.read_text(), "origin": 100.0,
                       "rows": framelogs.read_csv_header(csvp, {"frame_ms": "frame_ms", "elapsed_ms": "elapsed_ms"}, 100.0)},
               "epoch_us": {"text": ep.read_text(), "rows": framelogs.read_frame_epoch_us(ep)},
               "present": {"text": pt.read_text(), "origin": 50.0, "rows": framelogs.read_present_trace(pt, 50.0)}}
    finally:
        shutil.rmtree(d)
    dump("framelogs.json", out)


# ---------------------------------------------------------------- ready detector
def gen_ready():
    def run(crit, seq, step=5.0):
        det = ReadyDetector(crit)
        for i, (dr, ms, mk) in enumerate(seq):
            t = i * step
            det.compiling(t, mk)
            det.feed(t, dr, ms)
        return {"world_t": det.world_t, "ready_t": det.ready_t, "resets": det.resets, "last_wait": det.last_wait,
                "checks": det.checks()}
    cases = {
        "normal": [[20, 16.7, 0]] * 4 + [[300, 40.0, 3]] * 2 + [[3000, 16.6, 2], [3000, 16.7, 1]] + [[3000, 16.7, 0]] * 6,
        "flap": [[3000, 16.7, 0], [3000, 16.7, 0], [200, 30.0, 0]] * 10,
        "compiling": [[3000, 16.7, 4]] * 20,
        "unstable": [[3000, 16.7, 0]] * 3 + [[3000, 33.0, 0], [3000, 16.7, 0]] * 4,
        "unstable_then_ok": [[3000, 16.7, 0]] * 3 + [[3000, 33.0, 0], [3000, 16.7, 0]] * 4 + [[3000, 16.7, 0]] * 3,
        "no_ft_no_compiles": [[3000, None, None]] * 6,
        "reset": [[3000, 16.7, 0]] * 4 + [[10, 16.7, 0]] + [[3000, 16.7, 0]] * 8,
    }
    out = {k: {"seq": v, "step": 5.0, "result": run(Criteria(), v)} for k, v in cases.items()}
    det = ReadyDetector(Criteria(stable_s=2.0, quiet_s=1.0))
    t = 0.0
    for i in range(600):
        det.feed(t, 20 if t < 1.0 else 3000, 16.7)
        t += 1 / 60
    out["per_frame"] = {"result": {"world_t": det.world_t, "ready_t": det.ready_t, "resets": det.resets,
                                   "last_wait": det.last_wait, "checks": det.checks()}}
    dump("ready.json", out)


# ---------------------------------------------------------------- shader cache
def listing(root: Path) -> list[dict]:
    out = []
    for p in sorted(root.rglob("*")):
        out.append({"path": p.relative_to(root).as_posix(), "dir": p.is_dir(), "bytes": p.stat().st_size if p.is_file() else 0})
    return out


def gen_shadercache():
    spec = layers.get_profile("victory").data["shader_cache"]
    cases = []
    with tempfile.TemporaryDirectory() as d:
        d = Path(d)

        def case(name, make, spec=spec, settings=None, exe_sha=None, exists=True):
            root = d / name
            if exists:
                root.mkdir()
                make(root)
            r = shadercache.classify(root if (exists or name != "none") else None, spec, settings=settings,
                                     layer_exe_sha256=exe_sha)
            cases.append({"name": name, "exists": root.is_dir(), "configured": True,
                          "listing": listing(root) if root.is_dir() else [],
                          "stamp": json.loads((root / shadercache.STAMP).read_text()) if (root / shadercache.STAMP).is_file() else None,
                          "spec": spec, "settings": settings, "layer_exe_sha256": exe_sha, "result": r})

        def big(root, name, n=2 << 20):
            p = root / name
            p.parent.mkdir(parents=True, exist_ok=True)
            p.write_bytes(b"\0" * n)
        case("missing", lambda r: None, exists=False)
        case("missing-nokind", lambda r: None, spec={}, exists=False)
        case("empty", lambda r: None)
        case("book-only", lambda r: big(r, "pipelines/known-pipelines.bin"))
        case("warm", lambda r: (big(r, "pipelines/known-pipelines.bin"), big(r, "pipelines/adapters/gpu/host-pipelines.bin.1")))
        sett = {"a": 1}

        def stamped(r, sha):
            big(r, "pipelines/known-pipelines.bin")
            big(r, "pipelines/host-pipelines.bin")
            shadercache.write_stamp(r, sha, sett, "victory", "2026-12-03T00:00:00Z")
        case("stamp-match", lambda r: stamped(r, "aa"), settings=sett, exe_sha="aa")
        case("stamp-other-exe", lambda r: stamped(r, "bb"), settings=sett, exe_sha="aa")
        case("stamp-other-settings", lambda r: stamped(r, "aa"), settings={"a": 2}, exe_sha="aa")
        case("nokind-files", lambda r: big(r, "x.bin"), spec={})
        case("small", lambda r: big(r, "pipelines/host-pipelines.bin", 10))
    none = shadercache.classify(None, spec)
    cases.append({"name": "none", "exists": False, "configured": False, "listing": [], "stamp": None, "spec": spec,
                  "settings": None, "layer_exe_sha256": None, "result": none})
    hl = [{"t": 1.0, "making": None}, {"t": 2.0, "making": 0}, {"t": 3.0, "making": 5}, {"t": 4.0, "making": 2}, {"t": 9.0, "making": 1}]
    dump("shadercache.json", {"cases": cases, "settings_key": shadercache.settings_key({"b": [1, 2], "a": "x"}),
                              "compiles": {"lines": hl, "a": [shadercache.compiles_in(hl, 0, 5), shadercache.compiles_in(hl, 0, 2),
                                                              shadercache.compiles_in([], 0, 5)]}})


# ---------------------------------------------------------------- detection (clues as bench-win would extract them)
NEEDLE_PROFILES = None


def walk(root: Path, depth=4) -> list[dict]:
    out = []
    if not root.is_dir():
        return out
    for p in sorted(root.rglob("*")):
        rel = p.relative_to(root)
        if len(rel.parts) > depth:
            continue
        out.append({"rel": rel.as_posix(), "dir": p.is_dir(), "mtime": p.stat().st_mtime})
    return out


def clues_for(path: Path, base: Path) -> dict:
    path = Path(path)
    c = {"exists": path.exists(), "is_file": path.is_file(), "name": path.name, "folder": "", "entries": [],
         "source_up": None, "source_entries": [], "texts": {}, "exes": {}, "git": None, "package_version": None, "beside": []}
    if not path.exists():
        return c
    folder = path.parent if path.is_file() else path
    c["folder"] = folder.relative_to(base).as_posix()
    c["entries"] = walk(folder)
    # as app/src-tauri/src/clues.rs: a parent tree, or the src/ of the folder or of a parent
    src = folder
    if path.is_file() or not layers._is_tree(folder):
        here = layers._src_child(folder)
        if here is not None:
            c["source_up"], c["source_entries"], src = 0, walk(here), here
        else:
            for i, up in enumerate(folder.parents[:3]):
                s = up if layers._is_tree(up) else layers._src_child(up)
                if s is not None:
                    c["source_up"], c["source_entries"], src = i + 1, walk(s), s
                    break
    for name in ("README.md",):
        if (src / name).is_file():
            c["texts"][name] = (src / name).read_text(encoding="utf-8", errors="replace")
        if (folder / name).is_file():
            c["texts"].setdefault(name, (folder / name).read_text(encoding="utf-8", errors="replace"))
    profiles = [p for p in {id(p): p for p in layers.load_profiles().values()}.values() if p.status not in ("fallback", "generic")]
    base_needles = layers._all_needles(list({p.id: p for p in profiles}.values()))
    for e in c["entries"]:
        if e["dir"] or not e["rel"].lower().endswith(".exe"):
            continue
        f = folder / e["rel"]
        data = exeinfo.read(f)
        if data is None:
            c["exes"][e["rel"]] = {"found": None, "env_prefixes": [], "bytes": 0, "pdb": None, "version_resource": None}
            continue
        prefixes = exeinfo.env_prefixes(data)
        needles = set(base_needles)
        for pf in prefixes:
            inf = layers.infer_fork(pf, f.name)
            if inf is not None:
                needles |= layers._all_needles([inf])
        c["exes"][e["rel"]] = {"found": sorted(n for n in needles if n.encode() in data), "env_prefixes": prefixes,
                               "bytes": len(data), "pdb": exeinfo.pdb_name(data), "version_resource": exeinfo.version_info(f) or None}
    if not path.is_file() and layers._is_source_tree(folder):
        names = {n.lower() for p in profiles for n in p.data.get("detect", {}).get("exe_names", [])}
        for f in [b for b in [layers._beside_build(folder, names)] if b is not None]:   # only the chosen one is read
            rel = f"../target/{f.parent.name}/{f.name}"
            c["beside"].append({"rel": rel, "dir": False, "mtime": f.stat().st_mtime})
            data = exeinfo.read(f)
            c["exes"][rel] = {"found": sorted(n for n in base_needles if data and n.encode() in data) if data else None,
                              "env_prefixes": exeinfo.env_prefixes(data) if data else [], "bytes": len(data) if data else 0,
                              "pdb": exeinfo.pdb_name(data) if data else None, "version_resource": None}
    for up in (folder, src, *folder.parents[:3]):
        v = layers._git_version(up)
        if v:
            c["git"] = v
            break
    c["package_version"] = layers._cargo_version(src) or next((cv for up in folder.parents[:3] if (cv := layers._cargo_version(up))), None)
    return c


def gen_detect():
    def exe(path: Path, *strings: str) -> Path:
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(b"MZ\0\0" + b"".join(s.encode() for s in strings) + b"\0tail")
        return path
    cases = []
    with tempfile.TemporaryDirectory() as t:
        t = Path(t)

        def add(name, p):
            d = layers.detect(p, use_cache=False)
            rec = d.record()
            sup = layers.support(d, vendors=["nvidia"], platform="windows", present_capture=True)
            if sup["suggestion"]:
                sup["suggestion"] = Path(sup["suggestion"]).relative_to(t).as_posix()
                sup["reasons"] = [r.replace(str(d.suggestion), Path(d.suggestion).relative_to(t).as_posix()) for r in sup["reasons"]]
            cases.append({"name": name, "clues": clues_for(p, t), "record": rec,
                          "suggestion": Path(d.suggestion).relative_to(t).as_posix() if d.suggestion else None,
                          "support": sup})
        add("ref", exe(t / "ref/victory.exe", "VICTORY_KEYS_FILE", "VICTORY_MENU_FILE", "VICTORY_HOME", "victory-settings.txt",
                       "Log: ", "VICTORY_BENCH_CSV", "VICTORY_LIVE_FILE", "VICTORY_DATA_DIR"))
        add("menu", exe(t / "menu/victory.exe", "VICTORY_KEYS_FILE", "VICTORY_MENU_FILE", "VICTORY_HOME", "victory-settings.txt", "Log: "))
        add("hitman", exe(t / "hit/victory.exe", "VICTORY_DATA_DIR", "VICTORY_CACHE_DIR", "VICTORY_STREAMLINE_DIR", "VICTORY_KEYSG",
                          "VICTORY_FRAMEGEN_SMOOTH_MOTION_CHECK"))
        add("revictory", exe(t / "rev/victory.exe", "VICTORY_DATA_DIR", "VICTORY_CACHE_DIR", "launcher.txt", "Warm Used", "bench_bookmarks"))
        add("xmem", exe(t / "xm/victory.exe", "VICTORY_DATA_DIR", "VICTORY_MENU_FILE", "unified memory is not there: this needs an AMD card"))
        add("darner", exe(t / "d/darner.exe", "DARNER_KEYS_FILE", "DARNER_DATA_DIR", "darner-settings.txt", "DARNER_BENCH_CSV"))
        add("longroad", exe(t / "l/longroad.exe", "LONGROAD_KEYS_FILE", "LONGROAD_DATA_DIR", "longroad-settings.txt"))
        add("leonida", exe(t / "m/leonida.exe", "LEONIDA_KEYS_FILE", "LEONIDA_DATA_DIR", "LEONIDA_TELEPORT"))
        add("name-only", exe(t / "x/victory.exe", "nothing useful"))
        # no clue at all: the generic, best-supported profile (victory-env), never a fork profile by
        # its detect priority alone (revictory, victory-xmem: priority 4)
        add("bare", exe(t / "bare/victory.exe"))
        # a priority counts with a clue of its own: a ReVIctory tree also has fsr_4k.rs and resolution.rs
        rt = t / "revtree"
        for f in ("apps/victory/src/launcher/window.rs", "apps/victory/src/launcher.rs", "apps/victory/src/rpf_scan.rs",
                  "apps/victory/src/fsr_4k.rs", "crates/victory-loader/src/resolution.rs"):
            (rt / f).parent.mkdir(parents=True, exist_ok=True)
            (rt / f).write_text("//", encoding="utf-8")
        (rt / "Cargo.toml").write_text("[workspace]\n", encoding="utf-8")
        add("revictory-tree", rt)
        add("zephyr", exe(t / "z/zephyr.exe", "VICTORY_STREAMLINE_LOG", "ZEPHYR_KEYS_FILE", "ZEPHYR_HOME", "ZEPHYR_CACHE_DIR",
                          "ZEPHYR_DATA_DIR", "zephyr-settings.txt"))
        add("conflicting", exe(t / "c/victory.exe", "VICTORY_KEYS_FILE", "VICTORY_HOME", "launcher.txt", "Warm Used",
                               "VICTORY_DATA_DIR", "VICTORY_CACHE_DIR", "VICTORY_STREAMLINE_DIR"))
        add("notepad", exe(t / "other/notepad.exe", "hello"))
        src = t / "src"
        (src / "crates/victory-gpu").mkdir(parents=True)
        (src / "Cargo.toml").write_text("[workspace]\n", encoding="utf-8")
        add("source", src)
        exe(src / "target/release/victory.exe", "VICTORY_KEYS_FILE", "VICTORY_BENCH_CSV")
        exe(src / "target/release/deps/victory-0123.exe", "VICTORY_KEYS_FILE")
        add("source-built", src)
        add("helper", src / "target/release/deps/victory-0123.exe")
        add("built-in-tree", src / "target/release/victory.exe")
        tree = t / "tree"
        (tree / "crates/victory-gpu").mkdir(parents=True)
        (tree / "crates/victory-gpu/Cargo.toml").write_text("[package]\nname='victory-gpu'\nversion='0.3.1'\n", encoding="utf-8")
        (tree / "crates/victory-hle").mkdir(parents=True)
        (tree / "crates/victory-hle/Cargo.toml").write_text("[package]\n", encoding="utf-8")
        (tree / "apps/victory/src").mkdir(parents=True)
        (tree / "apps/victory/src/play.rs").write_text("//", encoding="utf-8")
        (tree / "apps/victory/Cargo.toml").write_text("[package]\nname='victory'\nversion='1.2.3'\n", encoding="utf-8")
        (tree / "README.md").write_text("set VICTORY_DLSS=1\n", encoding="utf-8")
        (tree / "Cargo.toml").write_text("[workspace]\n", encoding="utf-8")
        add("tree-source", tree)
        add("missing", t / "nowhere")
        e = t / "empty"
        e.mkdir()
        add("no-exe", e)
    dump("detect.json", cases)


# ---------------------------------------------------------------- reports
VOLATILE = ("generated_utc",)


def strip(r: dict) -> dict:
    r = copy.deepcopy(r)
    for k in VOLATILE:
        r.pop(k, None)
    r["generator"].pop("git_commit", None)
    return r


def gen_reports():
    fix = REPO / "tests/fixtures/definitions"
    sc = defs.load_scenario("indoor", fix)
    path = defs.load_path(sc.data["path"], fix)
    preset = defs.load_preset(sc.data["preset"])
    legacy = build(load(REPO / "tests/fixtures/legacy-indoor-run"), sc, path, preset)
    syn_dir = OUT / "synthetic-run"
    if syn_dir.exists():
        shutil.rmtree(syn_dir)
    synthetic.make(syn_dir)
    syn = build(load(syn_dir), sc, path, preset)
    for name, r in (("legacy", legacy), ("synthetic", syn)):
        r["generated_utc"] = "2026-01-01T00:00:00.000Z"
        r["generator"]["git_commit"] = None
        dump(f"report-{name}.json", r)
        text(f"summary-{name}.md", summarize(r))
    text("compare-legacy-synthetic.md", compare(legacy, syn))
    text("compare-synthetic-legacy.md", compare(syn, legacy))
    syn2 = build(load(syn_dir), sc, path, preset, overrides=["framegen=2x", "window_mode=borderless"])
    syn2["generated_utc"] = "2026-01-01T00:00:00.000Z"
    syn2["generator"]["git_commit"] = None
    dump("report-synthetic-custom.json", syn2)
    text("summary-synthetic-custom.md", summarize(syn2))
    # a custom preset (the custom store's file format; based on series-x-default)
    custom = defs.load_preset(str(OUT / "custom-preset-fg-test.toml"))
    syn3 = build(load(syn_dir), sc, path, custom)
    syn3["generated_utc"] = "2026-01-01T00:00:00.000Z"
    syn3["generator"]["git_commit"] = None
    dump("report-synthetic-custompreset.json", syn3)
    text("summary-synthetic-custompreset.md", summarize(syn3))
    text("compare-synthetic-custompreset.md", compare(syn, syn3))


if __name__ == "__main__":
    os.chdir(REPO)
    gen_stats()
    gen_definitions()
    gen_framelogs()
    gen_ready()
    gen_shadercache()
    gen_detect()
    gen_reports()
    print("golden outputs written to", OUT)

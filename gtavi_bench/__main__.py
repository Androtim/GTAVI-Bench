# SPDX-License-Identifier: GPL-3.0-or-later
"""Command line: python -m gtavi_bench <command> ..."""
from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path

from . import __version__


def _write(text: str, out: Path | None) -> None:
    if out:
        Path(out).write_text(text, encoding="utf-8", newline="\n")
        print(f"wrote {out}")
    else:
        sys.stdout.write(text)


def _launch_args(p: argparse.ArgumentParser) -> None:
    p.add_argument("--layer", help="compatibility layer folder or executable")
    p.add_argument("--game", help="game folder or executable")
    p.add_argument("--preset", help="base preset id (resets per-setting changes)")
    p.add_argument("--set", action="append", default=[], metavar="KEY=VALUE",
                   help="change one setting on top of the preset (repeatable); see `settings`")
    p.add_argument("--clear-settings", action="store_true", help="drop remembered per-setting changes")
    p.add_argument("--scenario", action="append", help="scenario id (repeatable); default: the remembered ones")
    p.add_argument("--output", help="output root (default: benchmark-output/ next to the tool)")
    p.add_argument("--no-save", action="store_true", help="do not remember these choices")
    p.add_argument("--force-profile", dest="profile", default=None, help=argparse.SUPPRESS)   # developer flag: PROFILE_FORCED
    o = p.add_mutually_exclusive_group()
    o.add_argument("--overlay", dest="overlay", action="store_true", default=None, help="show the progress overlay on the game (default: on)")
    o.add_argument("--no-overlay", dest="overlay", action="store_false", help="no overlay on the game")
    w = p.add_mutually_exclusive_group()
    w.add_argument("--warmup", dest="warmup", action="store_true", default=None,
                   help="run a warm-up pass first when the shader cache is not warm (its results are discarded)")
    w.add_argument("--no-warmup", dest="warmup", action="store_false", help="proceed with a cold cache (flagged)")
    p.add_argument("--run", action="store_true", help="try to run (refused in this milestone)")
    p.add_argument("--yes", action="store_true", help="confirm the run without asking")
    p.add_argument("--gui", action="store_true", help="open the launcher window instead")


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(prog="gtavi_bench", description="Offline game benchmark harness: launcher, reports, checks, comparisons.")
    ap.add_argument("--version", action="version", version=__version__)
    sub = ap.add_subparsers(dest="cmd", required=True)

    v = sub.add_parser("validate", help="check reports against the schema (exit 1 on any error)")
    v.add_argument("reports", nargs="+", type=Path)

    s = sub.add_parser("summarize", help="Markdown summary of a report")
    s.add_argument("report", type=Path)
    s.add_argument("-o", "--out", type=Path)

    c = sub.add_parser("compare", help="per-segment deltas of two reports, with noise caveats")
    c.add_argument("a", type=Path)
    c.add_argument("b", type=Path)
    c.add_argument("-o", "--out", type=Path)

    r = sub.add_parser("report-from-run", help="build a report from a recorded run folder")
    r.add_argument("run_dir", type=Path)
    r.add_argument("--scenario", required=True)
    r.add_argument("--preset", help="default: the scenario's")
    r.add_argument("--definitions", type=Path, help="folder with scenarios/ and paths/ (default: this repository)")
    r.add_argument("--set", action="append", default=None, metavar="KEY=VALUE", help="per-setting changes the run used")
    r.add_argument("--layer", help="adapter profile id (default: the run's recorded profile, else victory)")
    r.add_argument("--t0", type=float, help="path t0 as epoch seconds (default: the run's camera-pin event)")
    r.add_argument("--no-video-hash", action="store_true")
    r.add_argument("-o", "--out", type=Path)

    z = sub.add_parser("sanitize", help="copy a legacy run folder without machine-specific details")
    z.add_argument("src", type=Path)
    z.add_argument("dst", type=Path)
    z.add_argument("--camera-every", type=int, default=4, help="keep every Nth camera readback row")

    sub.add_parser("check-definitions", help="load and check every preset, path, scenario and layer profile")
    sub.add_parser("settings", help="list the settings --set accepts")

    la = sub.add_parser("launch", help="choose layer, game, preset, settings, scenarios and output; plan (and --run)")
    _launch_args(la)
    sub.add_parser("launcher", help="open the launcher window")
    sub.add_parser("gui-selftest", help="build the launcher window hidden and destroy it (never shown)")

    d = sub.add_parser("detect", help="identify a compatibility layer folder and show its capability matrix")
    d.add_argument("path", type=Path)
    d.add_argument("--json", action="store_true", help="also print the full detection record as JSON")
    sub.add_parser("layers", help="list the adapter profiles")

    si = sub.add_parser("sysinfo", help="system specs as JSON (no names, hostnames or serials)")
    si.add_argument("--game", type=Path)
    si.add_argument("--cache", type=Path)
    si.add_argument("-o", "--out", type=Path)
    pt = sub.add_parser("pretest", help="sample the host's state before a test (secondary context)")
    pt.add_argument("--seconds", type=float, default=12.0)
    pt.add_argument("--interval", type=float, default=1.0)
    pt.add_argument("-o", "--out", type=Path)
    sub.add_parser("collectors", help="list collectors: implemented, stubbed, enabled")

    u = sub.add_parser("update", help="check GitHub Releases for a newer version and install it (asks first)")
    u.add_argument("--check", action="store_true", help="only report whether an update exists")
    u.add_argument("--yes", action="store_true", help="install without asking")
    u.add_argument("--rollback", action="store_true", help="restore the files the last update replaced")
    u.add_argument("--force", action="store_true", help="allow updating a Git checkout")

    sub.add_parser("selftest", help="offline self-test (no game, no network)")

    a = ap.parse_args(argv)
    if a.cmd == "validate":
        from .validate import validate_file
        bad = 0
        for f in a.reports:
            errs = validate_file(f)
            print(f"{f}: {'ok' if not errs else f'{len(errs)} error(s)'}")
            for e in errs[:50]:
                print(f"  {e}")
            bad += bool(errs)
        return 1 if bad else 0
    if a.cmd == "summarize":
        from .summarize import summarize
        _write(summarize(json.loads(a.report.read_text(encoding="utf-8"))), a.out)
        return 0
    if a.cmd == "compare":
        from .compare import compare
        _write(compare(json.loads(a.a.read_text(encoding="utf-8")), json.loads(a.b.read_text(encoding="utf-8"))), a.out)
        return 0
    if a.cmd == "report-from-run":
        from .definitions import ROOT, load_path, load_preset, load_scenario
        from .report import build
        from .runfolder import load
        from .settings import parse_overrides
        from .validate import validate
        droot = a.definitions or ROOT
        scenario = load_scenario(a.scenario, droot)
        rep = build(load(a.run_dir, hash_video=not a.no_video_hash), scenario, load_path(scenario.data["path"], droot),
                    load_preset(a.preset or scenario.data["preset"], droot), layer=a.layer, t0=a.t0,
                    overrides=parse_overrides(a.set) if a.set is not None else None)
        errs = validate(rep)
        _write(json.dumps(rep, indent=1) + "\n", a.out)
        if errs:
            print("the report does not validate:", *errs[:20], sep="\n  ", file=sys.stderr)
            return 1
        return 0
    if a.cmd == "sanitize":
        from .sanitize import sanitize
        for name in sanitize(a.src, a.dst, a.camera_every):
            print(f"wrote {a.dst / name}")
        return 0
    if a.cmd == "check-definitions":
        from .definitions import ROOT, load_path, load_preset, load_scenario
        from .layers import load_profiles
        ok = True
        for kind, loader, folder, suffix in (("preset", load_preset, "presets", ".toml"), ("path", load_path, "paths", ".json"),
                                             ("scenario", load_scenario, "scenarios", ".toml")):
            for f in sorted((ROOT / folder).glob(f"*{suffix}")):
                try:
                    d = loader(f.stem)
                    print(f"{kind} {d.id} {d.version} ok ({d.data.get('status', '')})")
                except (ValueError, FileNotFoundError) as e:
                    ok = False
                    print(f"{kind} {f.name}: {e}")
        try:
            for p in {p.id: p for p in load_profiles().values()}.values():
                print(f"layer-profile {p.id} {p.version} ok ({p.status})")
        except (ValueError, KeyError) as e:
            ok = False
            print(f"layer-profile: {e}")
        return 0 if ok else 1
    if a.cmd == "settings":
        from .settings import SETTINGS
        for k, (allowed, help_) in SETTINGS.items():
            print(f"{k:24} {'|'.join(allowed) if allowed else '<integer>':44} {help_}")
        return 0
    if a.cmd == "launch":
        from . import launcher
        return launcher.gui() if a.gui else launcher.cli(a)
    if a.cmd == "launcher":
        from . import launcher
        return launcher.gui()
    if a.cmd == "gui-selftest":
        from . import launcher
        rc = launcher.gui(headless=True)
        print("gui-selftest: " + ("ok" if rc == 0 else "FAILED"))
        return rc
    if a.cmd == "detect":
        from .layers import detect, support
        det = detect(a.path)
        sup = support(det)
        print(f"[{sup['word']}] {det.profile.id}: {det.profile.title}")
        for r in sup["reasons"]:
            print(f"  - {r}")
        if sup["suggestion"]:
            print(f"  use instead: {sup['suggestion']}")
        print(f"  detection: confidence {det.confidence}, score {det.score} (content {det.content}), kind {det.kind}")
        print("  capabilities:")
        for line in sup["details"]:
            print(f"    {line}")
        if a.json:
            print(json.dumps({**det.record(), "support": sup, "capabilities": det.profile.capability_matrix()}, indent=1,
                             default=str))
        return 0 if sup["level"] != "unsupported" else 1
    if a.cmd == "layers":
        from .layers import load_profiles
        for p in {p.id: p for p in load_profiles().values()}.values():
            print(f"{p.id:12} {p.status:10} {p.title}")
        return 0
    if a.cmd == "sysinfo":
        from .sysinfo import collect
        _write(json.dumps(collect(a.game, a.cache), indent=1) + "\n", a.out)
        return 0
    if a.cmd == "pretest":
        from .collectors import pretest
        _write(json.dumps(pretest(a.seconds, a.interval), indent=1) + "\n", a.out)
        return 0
    if a.cmd == "collectors":
        from .collectors import collectors_status
        from .config import load_config
        for c in collectors_status(load_config()["collectors"]):
            print(f"{c['name']:20} {c['implementation']:12} {'on ' if c['enabled'] else 'off'}  {c['source']}")
        return 0
    if a.cmd == "update":
        from .config import load_config
        from .update import UpdateError, check_for_update, rollback, update
        try:
            if a.rollback:
                r = rollback()
                print(f"rolled back to {r['restored']} (from {r['from']})")
                return 0
            cfg = load_config()["update"]
            if a.check:
                info = check_for_update(cfg)
                print(info["message"])
                return 0 if info["status"] in ("current", "available", "disabled") else 1
            ask = (lambda msg: True) if a.yes else (lambda msg: input(msg + " [y/N] ").strip().lower() in ("y", "yes"))
            print(update(cfg, ask, allow_git_checkout=a.force))
            return 0
        except UpdateError as e:
            print(f"update refused: {e}", file=sys.stderr)
            return 1
    if a.cmd == "selftest":
        from .selftest import main as selftest
        return selftest()
    return 2


if __name__ == "__main__":
    sys.exit(main())

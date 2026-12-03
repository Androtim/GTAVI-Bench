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


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(prog="gtavi_bench", description="Offline game benchmark harness: reports, checks, comparisons.")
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
    r.add_argument("--layer", default="kilo-nvidia")
    r.add_argument("--t0", type=float, help="path t0 as epoch seconds (default: the run's camera-pin event)")
    r.add_argument("--no-video-hash", action="store_true")
    r.add_argument("-o", "--out", type=Path)

    z = sub.add_parser("sanitize", help="copy a legacy run folder without machine-specific details")
    z.add_argument("src", type=Path)
    z.add_argument("dst", type=Path)
    z.add_argument("--camera-every", type=int, default=4, help="keep every Nth camera readback row")

    p = sub.add_parser("check-definitions", help="load and check every preset, path and scenario")

    n = sub.add_parser("run", help="plan a run (prints the launch plan; never launches in this milestone)")
    n.add_argument("scenario")
    n.add_argument("--preset")
    n.add_argument("--config", type=Path)
    n.add_argument("--launch", action="store_true")

    sub.add_parser("selftest", help="offline self-test (no game)")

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
        from .definitions import load_path, load_preset, load_scenario
        from .report import build
        from .runfolder import load
        from .validate import validate
        scenario = load_scenario(a.scenario)
        rep = build(load(a.run_dir, hash_video=not a.no_video_hash), scenario, load_path(scenario.data["path"]),
                    load_preset(a.preset or scenario.data["preset"]), layer=a.layer, t0=a.t0)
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
        return 0 if ok else 1
    if a.cmd == "run":
        from .run import run
        return run(a.scenario, a.preset, a.config, a.launch)
    if a.cmd == "selftest":
        from .selftest import main as selftest
        return selftest()
    return 2


if __name__ == "__main__":
    sys.exit(main())

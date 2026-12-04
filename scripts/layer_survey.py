# SPDX-License-Identifier: GPL-3.0-or-later
"""Coverage survey: which profile does detection pick for each layer folder?

    python -I scripts/layer_survey.py [--json out.json] <folder or exe> [...]

Static only: it calls the Python detection (gtavi_bench.layers.detect), which walks the folder,
reads file names, README text and executable bytes, and never runs anything. Folders of other
projects are untrusted data: run this with `python -I` from outside them and pass their paths as
arguments. Prints one line per folder: name, profile, status, kind, score, confidence,
alternatives, settings the profile can set, and the support colour.
"""
from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path

REPO = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(REPO))

from gtavi_bench import layers  # noqa: E402


def survey(path: Path) -> dict:
    try:
        d = layers.detect(path, use_cache=False)
    except Exception as e:  # noqa: BLE001 - a survey line, not a crash
        return {"folder": path.name, "error": f"{type(e).__name__}: {e}"}
    try:
        sup = layers.support(d, vendors=["nvidia"], platform="windows")
    except Exception as e:  # noqa: BLE001
        sup = {"level": "error", "reasons": [str(e)]}
    return {"folder": path.name, "profile": d.profile.id, "status": d.profile.status, "kind": d.kind,
            "score": d.score, "content": d.content, "confidence": d.confidence, "alternatives": d.alternatives,
            "exe": d.exe.name if d.exe else None, "settings": list(d.profile.capabilities.get("settings", [])),
            "support": sup.get("level"), "reasons": sup.get("reasons", [])[:3], "evidence": d.evidence}


def main(argv=None) -> int:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("paths", nargs="+", type=Path)
    ap.add_argument("--json", type=Path)
    a = ap.parse_args(argv)
    rows = [survey(p) for p in a.paths]
    for r in rows:
        if "error" in r:
            print(f"{r['folder']:<28} ERROR {r['error']}")
            continue
        print(f"{r['folder']:<28} {r['profile']:<16} {r['status']:<11} {r['kind']:<10} s={r['score']:<3} c={r['content']:<3} "
              f"{r['confidence']:<9} alt={','.join(r['alternatives']) or '-'} set={len(r['settings'])} {r['support']}")
    if a.json:
        a.json.write_text(json.dumps(rows, indent=1) + "\n", encoding="utf-8")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

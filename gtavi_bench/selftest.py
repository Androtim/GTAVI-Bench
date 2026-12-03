"""Offline self-test without pytest: runs every test_* function in tests/.

    python -m gtavi_bench.selftest      (or: python -m pytest)
"""
from __future__ import annotations

import importlib
import sys
import time
import traceback

from .definitions import ROOT

MODULES = ("tests.test_stats", "tests.test_definitions", "tests.test_report")


def main() -> int:
    sys.path.insert(0, str(ROOT))
    passed = failed = 0
    t0 = time.perf_counter()
    for name in MODULES:
        mod = importlib.import_module(name)
        for attr in sorted(a for a in dir(mod) if a.startswith("test_")):
            try:
                getattr(mod, attr)()
                passed += 1
                print(f"ok    {name}.{attr}")
            except Exception:  # noqa: BLE001 - report every failure, keep going
                failed += 1
                print(f"FAIL  {name}.{attr}")
                traceback.print_exc()
    print(f"\n{passed} passed, {failed} failed in {time.perf_counter() - t0:.1f} s")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())

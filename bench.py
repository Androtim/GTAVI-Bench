# SPDX-License-Identifier: GPL-3.0-or-later
"""Entry point that also works under `python -I` (isolated mode leaves the script folder off sys.path).

    python -I bench.py <command> ...      same as: python -m gtavi_bench <command> ...
"""
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from gtavi_bench.__main__ import main  # noqa: E402

if __name__ == "__main__":
    sys.exit(main())

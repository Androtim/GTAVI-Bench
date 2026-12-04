# SPDX-License-Identifier: GPL-3.0-or-later
"""The scripted-key file in both formats: the VIctory family's queue and Leonida's held state
(defect 33). No sleeping: the sleep is a recorder that also snapshots the file."""
import tempfile
from pathlib import Path

from gtavi_bench.keyfile import KeyFile


def test_queue_appends_lines():
    with tempfile.TemporaryDirectory() as d:
        p = Path(d) / "keys.txt"
        k = KeyFile(p)
        k.press("a", hold=0.2, gap=0.0, sleep=lambda s: None)
        k.press("rb", hold=0.0, gap=0.0, sleep=lambda s: None)
        assert p.read_text(encoding="utf-8") == "Enter 0.2\nE 0\n"


def test_held_state_names_the_key_then_empties_the_file():
    with tempfile.TemporaryDirectory() as d:
        p = Path(d) / "keys.txt"
        p.write_text("Enter 0.2\n", encoding="utf-8")
        seen = []

        def sleep(s):
            seen.append((s, p.read_text(encoding="utf-8")))

        k = KeyFile(p, held=True)
        assert p.read_text(encoding="utf-8") == ""
        k.press("a", hold=0.2, gap=0.5, sleep=sleep)
        assert seen == [(0.2, "Enter\n"), (0.5, "")]
        seen.clear()
        k.press("b", hold=0.0, gap=0.0, sleep=sleep)
        assert seen[0] == (0.2, "Back\n"), "a short hold is lengthened to a few of the layer's 50 ms reads"
        assert p.read_text(encoding="utf-8") == ""

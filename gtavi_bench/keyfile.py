# SPDX-License-Identifier: GPL-3.0-or-later
"""Input without focus, mouse or desktop input: the layer's scripted-key file.

Layers that offer it (adapter capability `key_file_input`) poll a text file; each appended line
`<key> [<hold s> [<after s>]]` is held for `hold` seconds, with or without focus. Key names are
the layer's: a letter, a digit, Enter, Esc, Tab, Back, Up, Down, Left, Right. Pad button names
map onto them as the layer's stand-in pad does (A=Enter, B=Back, Menu=Esc, View=Tab, D-pad=arrows,
LB=Q, RB=E, LS=F, RS=H, LT=Z, RT=C).

Leonida's file is a held state instead (profile `[launch] keys_file_format = "held"`, defect 33):
the keys named in it are held while named, so a press writes the key, waits the hold and empties
the file.
"""
from __future__ import annotations

import time
from pathlib import Path

PAD = {"a": "Enter", "b": "Back", "x": "X", "y": "Y", "menu": "Esc", "start": "Esc", "view": "Tab", "back": "Tab",
       "up": "Up", "down": "Down", "left": "Left", "right": "Right", "lb": "Q", "rb": "E", "ls": "F", "rs": "H",
       "lt": "Z", "rt": "C"}
LAYER_KEYS = {"Enter", "Esc", "Tab", "Back", "Up", "Down", "Left", "Right"}
MAX_HOLD_S = 60.0
HELD_MIN_S = 0.2  # the layer re-reads a held-state file at most every 50 ms


def key_name(name: str) -> str:
    """A pad button name (a, b, menu, ...) or a layer key name -> the layer's key name."""
    n = name.strip()
    if n.lower() in PAD:
        return PAD[n.lower()]
    for k in LAYER_KEYS:
        if n.lower() == k.lower():
            return k
    if len(n) == 1 and n.isalnum():
        return n.upper()
    raise ValueError(f"not a key the layer's scripted input knows: {name!r}")


class KeyFile:
    """Appends key lines to the run's key file; `log` receives one event per key."""

    def __init__(self, path: Path, log=None, held: bool = False):
        self.path = Path(path)
        self.log = log or (lambda **ev: None)
        self.held = held
        if held:
            self.path.write_text("", encoding="utf-8")
        else:
            self.path.touch(exist_ok=True)

    def _hold_named(self, k: str, seconds: float, sleep) -> None:
        s = min(max(seconds, HELD_MIN_S), MAX_HOLD_S)
        self.path.write_text(k + "\n", encoding="utf-8", newline="\n")
        sleep(s)
        self.path.write_text("", encoding="utf-8")

    def _write(self, line: str) -> None:
        with open(self.path, "a", encoding="utf-8", newline="\n") as f:
            f.write(line + "\n")
            f.flush()

    def press(self, *names: str, hold: float = 0.2, gap: float = 0.5, why: str = "", sleep=time.sleep) -> None:
        for n in names:
            k = key_name(n)
            self.log(event="key", key=k, pad=n, hold=hold, why=why)
            if self.held:
                self._hold_named(k, hold, sleep)
                sleep(gap)
                continue
            self._write(f"{k} {hold:g}")
            sleep(hold + gap)

    def hold(self, name: str, seconds: float, why: str = "", sleep=time.sleep) -> None:
        k = key_name(name)
        s = min(seconds, MAX_HOLD_S)
        self.log(event="key", key=k, pad=name, hold=s, why=why)
        if self.held:
            self._hold_named(k, s, sleep)
            return
        self._write(f"{k} {s:g}")
        sleep(s)

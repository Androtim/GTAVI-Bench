# SPDX-License-Identifier: GPL-3.0-or-later
"""Remove machine-specific details (absolute paths, machine names, user folders) from text."""
from __future__ import annotations

import re

# C:\a\b\c.txt, C:/a/b, \\?\C:\..., D:\\x\\y (JSON-escaped). Stops at whitespace, quotes and separators.
_WIN_PATH = re.compile(r"(?:\\\\\?\\)?\b[A-Za-z]:(?:\\\\|\\|/)[^\s\"'<>|,;=]*")
# \\MACHINE\Counter (PDH counter paths) and \\MACHINE\share
_UNC = re.compile(r"\\\\(?!\?)([A-Za-z0-9_.-]+)\\")
_USERS = re.compile(r"(?i)(users[\\/]+)[^\\/\s\"']+")


def basename(path: str) -> str:
    return re.split(r"[\\/]+", path.rstrip("\\/"))[-1] if path else path


def scrub_path(match: re.Match) -> str:
    return "<path>/" + basename(match.group(0))


def scrub(text: str) -> str:
    """Absolute Windows paths become ``<path>/<basename>``; ``\\\\NAME\\`` becomes ``\\\\HOST\\``."""
    text = _WIN_PATH.sub(scrub_path, text)
    text = _UNC.sub(r"\\\\HOST\\", text)
    return _USERS.sub(r"\1<user>", text)


def scrub_obj(obj):
    """scrub() every string inside a JSON-like object."""
    if isinstance(obj, str):
        return scrub(obj)
    if isinstance(obj, list):
        return [scrub_obj(x) for x in obj]
    if isinstance(obj, dict):
        return {k: scrub_obj(v) for k, v in obj.items()}
    return obj

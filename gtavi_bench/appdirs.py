# SPDX-License-Identifier: GPL-3.0-or-later
"""Where things live.

From a source checkout (python -m gtavi_bench), everything stays where it always was: the
definitions, `config.toml` and `benchmark-output/` beside the code.

The packaged `GTAVI-Bench.exe` is one file. Its definitions (presets, paths, scenarios, adapter
profiles, schemas, the bundled benchmark save) are inside it and read-only. Everything the user
owns is outside it:

| What | Where |
|---|---|
| config (`config.toml`), remembered launcher choices, user-added definitions, caches, logs | `%LOCALAPPDATA%\\GTAVI-Bench\\app\\` |
| results (one folder per run) | `Documents\\GTAVI-Bench\\` (changeable in the launcher and config) |

`$GTAVI_BENCH_HOME` replaces the user folder (tests, portable use).
"""
from __future__ import annotations

import ctypes
import os
import sys
from pathlib import Path

APP = "GTAVI-Bench"


def frozen() -> bool:
    return bool(getattr(sys, "frozen", False))


def bundle_root() -> Path:
    """The read-only definitions: the unpacked bundle when frozen, else the repository."""
    if frozen():
        return Path(getattr(sys, "_MEIPASS", Path(sys.executable).parent))
    return Path(__file__).resolve().parent.parent


def user_dir() -> Path:
    env = os.environ.get("GTAVI_BENCH_HOME")
    if env:
        return Path(env)
    if sys.platform == "win32" and os.environ.get("LOCALAPPDATA"):
        # its own subfolder: folder names ignore case, and the project's tools use %LOCALAPPDATA%/GTAVI-bench
        return Path(os.environ["LOCALAPPDATA"]) / APP / "app"
    return Path(os.environ.get("XDG_DATA_HOME", Path.home() / ".local" / "share")) / APP


def documents_dir() -> Path:
    if sys.platform == "win32":
        try:
            buf = ctypes.c_wchar_p()
            # FOLDERID_Documents {FDD39AD0-238F-46AF-ADB4-6C85480369C7}
            guid = (ctypes.c_byte * 16)(*bytes.fromhex("d09ad3fd8f23af46adb46c85480369c7"))
            if ctypes.windll.shell32.SHGetKnownFolderPath(ctypes.byref(guid), 0, None, ctypes.byref(buf)) == 0:
                p = Path(buf.value)
                ctypes.windll.ole32.CoTaskMemFree(buf)
                return p
        except (OSError, AttributeError):
            pass
    return Path.home() / "Documents"


def default_output() -> Path:
    if frozen() and not os.environ.get("GTAVI_BENCH_HOME"):
        return documents_dir() / APP
    if frozen():
        return user_dir() / "output"
    return bundle_root() / "benchmark-output"


def config_file() -> Path:
    env = os.environ.get("GTAVI_BENCH_CONFIG")
    if env:
        return Path(env)
    return user_dir() / "config.toml" if frozen() else bundle_root() / "config.toml"


def state_dir() -> Path:
    """The launcher's remembered choices."""
    env = os.environ.get("GTAVI_BENCH_CONFIG_DIR")
    if env:
        return Path(env)
    if frozen():
        return user_dir()
    if sys.platform == "win32" and os.environ.get("APPDATA"):
        return Path(os.environ["APPDATA"]) / "gtavi-bench"
    return Path(os.environ.get("XDG_CONFIG_HOME", Path.home() / ".config")) / "gtavi-bench"


def default_cache(output_root: Path) -> Path:
    return user_dir() / "cache" if frozen() else output_root / "cache"


def bundled_saves() -> Path:
    return bundle_root() / "saves"


def build_info() -> dict:
    """Written by scripts/build_exe.ps1 into the bundle: version, source commit, build time."""
    import json
    f = bundle_root() / "build-info.json"
    try:
        return json.loads(f.read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return {}

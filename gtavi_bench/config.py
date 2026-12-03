# SPDX-License-Identifier: GPL-3.0-or-later
"""The tool's configuration: config.toml next to the tool (git-ignored; copy config.example.toml),
or the file named by $GTAVI_BENCH_CONFIG. Missing keys take the defaults below."""
from __future__ import annotations

import copy
import os
import tomllib
from pathlib import Path

from .appdirs import config_file

DEFAULTS = {
    "layer": {"path": "", "profile": "", "generic_args": []},
    "game": {"path": "", "exe_name": "game_scarlett_master.exe", "exe_sha256": ""},
    "output": {"root": ""},                    # empty: <tool>/benchmark-output
    "cache": {"root": ""},                     # empty: <output>/cache; keep it on an SSD
    "saves": {"root": ""},
    "camera": {"map": ""},
    "recording": {"video": True, "fps": 10},
    "run": {"allow_launch": False, "close_apps": []},
    "collectors": {"host_state": True, "process_memory": True, "gpu_process_memory": True, "layer_frame_log": True,
                   "nvidia_smi": False, "nvidia_smi_path": "", "presentmon": False, "presentmon_path": "",
                   "pretest_seconds": 12, "sample_interval_s": 1.0},
    "update": {"repo": "", "channel": "stable", "check_on_startup": False},
}


def config_path() -> Path:
    """config.toml beside the code (source checkout) or in %LOCALAPPDATA%/GTAVI-Bench (the exe)."""
    return config_file()


def load_config(path: Path | None = None) -> dict:
    cfg = copy.deepcopy(DEFAULTS)
    f = Path(path) if path else config_path()
    if f.is_file():
        user = tomllib.loads(f.read_text(encoding="utf-8"))
        for section, values in user.items():
            if isinstance(values, dict) and isinstance(cfg.get(section), dict):
                cfg[section].update(values)
            else:
                cfg[section] = values
    return cfg

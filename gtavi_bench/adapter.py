# SPDX-License-Identifier: GPL-3.0-or-later
"""The layer adapter: everything the harness needs from a compatibility layer, behind one interface.

An adapter is a data profile (adapters/<family>.toml: detection, launch template, settings
mapping, capability matrix) plus, where a family needs it, a small named code hook (for example
reading the effective settings back from that family's log). The harness asks the adapter to

1. turn resolved settings into the layer's launch command, environment and settings file;
2. send input without focus (if the layer has a key file);
3. pin the camera and clock, and later play moving paths (if it can);
4. name the per-frame log it writes;
5. read the effective settings back.

Missing capabilities do not crash a run: the planner and the report record them as validity
flags. Nothing in this module starts, attaches to or writes into a process.
"""
from __future__ import annotations

import os
from dataclasses import dataclass
from pathlib import Path

from .layers import Mapping, Profile, expand, get_profile, map_settings
from .runfolder import RunData
from .settings import SETTINGS


@dataclass(frozen=True)
class LaunchPlan:
    supported: bool
    argv: list[str]
    env: dict[str, str]          # added to a clean environment
    settings_file: dict          # {"path": ..., "entries": {...}} written before launch, or {}
    files: dict[str, str]        # role -> path the layer will read or write
    mapping: Mapping


def _victory_readback(run: RunData) -> dict:
    """Effective settings from the VIctory play log's switch line, menu file and window size."""
    sw, menu = run.switches, run.menu
    if not sw and not menu:
        return {}
    dlss_on = sw.get("VICTORY_DLSS") == "1"
    fg_x = sw.get("VICTORY_FRAMEGEN_X")
    fg_on = (sw.get("VICTORY_FRAMEGEN") == "1" or "VICTORY_FSR_FRAMEGEN" in sw) and fg_x not in (None, "0")
    interval = sw.get("VICTORY_FRAME_INTERVAL_US")
    cap = None
    if interval and interval.isdigit() and int(interval) > 0:
        fps = round(1_000_000 / int(interval))
        cap = 0 if fps >= 1000 else fps
    fs = sw.get("VICTORY_FULLSCREEN")
    return {
        "console_profile": run.console or menu.get("VICTORY_MENU_CONSOLE"),
        "output_resolution": f"{run.output_size[0]}x{run.output_size[1]}" if run.output_size else None,
        "upscaler": "dlss" if dlss_on else "title",
        "upscaler_mode": sw.get("VICTORY_DLSS_MODE") if dlss_on else None,
        "framegen": f"{fg_x}x" if fg_on else "off",
        "framegen_type": menu.get("VICTORY_MENU_FG_TYPE"),
        "ray_tracing": ("hardware" if sw.get("VICTORY_HW_RT") == "1" else "software") if sw.get("VICTORY_BVH_BUILDER") == "1" else "off",
        "frame_cap_fps": cap,
        "window_mode": None if fs is None else ("borderless" if fs == "1" else "windowed"),
    }


READBACKS = {"victory-play-log": _victory_readback}


class ProfileAdapter:
    def __init__(self, profile: Profile):
        self.profile = profile
        self.name = profile.id

    @property
    def capabilities(self) -> dict:
        return self.profile.capability_matrix()

    def launch_plan(self, settings: dict, layer_exe: Path, game_exe: Path, run_dir: Path, cache_dir: Path,
                    save_dir: Path | None, home_dir: Path | None = None, argv_override: list[str] | None = None) -> LaunchPlan:
        """home_dir: the layer's home, kept across runs (the layer keeps its warm-up marks there) but owned
        by the harness, never the user's own. argv_override: the generic profile's argument list."""
        launch = self.profile.data.get("launch", {})
        # {layer}: the port executable's folder, backslashes only on Windows (same as bench_core::layers::layer_dir)
        layer = os.path.dirname(str(layer_exe))
        if os.name == "nt":
            layer = layer.replace("/", "\\")
        vals = {"layer_exe": layer_exe, "layer": layer, "game_exe": game_exe, "run": run_dir, "cache": cache_dir,
                "save": save_dir if save_dir is not None else "",
                "home": home_dir if home_dir is not None else Path(run_dir) / "home"}
        mapping = map_settings(self.profile, settings)
        if not launch.get("supported"):
            return LaunchPlan(False, [], {}, {}, {}, mapping)
        argv = [expand(a, vals) for a in (argv_override or launch.get("argv", []))]
        flag = launch.get("set_flag")
        sets = {k: expand(v, vals) for k, v in launch.get("set", {}).items()} | mapping.channels["set"]
        for k, v in sets.items():
            argv += [flag, f"{k}={v}"] if flag else [f"{k}={v}"]
        for k, v in mapping.channels["cli"].items():
            argv += [k, v] if v != "" else [k]
        if argv_override is None:   # after the mapped switches, last (larp: -- -skipToIIS); never with an override
            argv += [expand(a, vals) for a in launch.get("argv_tail", [])]
        env = {k: expand(v, vals) for k, v in launch.get("env", {}).items() if expand(v, vals)}
        env |= mapping.channels["env"]
        sf = {}
        if launch.get("settings_file"):
            sf = {"path": expand(launch["settings_file"], vals), "format": launch.get("settings_file_format", "name=value"),
                  "entries": dict(mapping.channels["menu"])}
        is_file = lambda k: k.endswith(("_FILE", "_CSV", "_TIMES"))  # noqa: E731
        files = {k.lower(): v for k, v in sets.items() if is_file(k)}
        for k, v in env.items():  # files the layer takes through its environment
            if is_file(k):
                files.setdefault(k.lower(), v)
        return LaunchPlan(True, argv, env, sf, files, mapping)

    def effective_settings(self, run: RunData) -> dict:
        fn = READBACKS.get(self.profile.capabilities.get("effective_settings_readback") or "")
        got = fn(run) if fn else {}
        return {k: got.get(k) for k in SETTINGS}


def get(name: str) -> ProfileAdapter:
    try:
        return ProfileAdapter(get_profile(name))
    except KeyError as e:
        raise SystemExit(str(e)) from None


def compare_settings(effective: dict, wanted: dict) -> list[str]:
    """Fields where the run's effective settings differ from the resolved settings (unknowns skipped)."""
    return [f"{k}: run {effective[k]!r}, wanted {wanted[k]!r}" for k in SETTINGS
            if effective.get(k) is not None and k in wanted and effective[k] != wanted[k]]

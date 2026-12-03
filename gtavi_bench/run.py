"""`run`: plan a benchmark run. Launching is not implemented in this milestone.

The command resolves the scenario, path and preset, checks them, and prints the launch plan the
adapter would use (command line, environment, settings file, files the layer writes). It never
starts a process. A future launch needs all of:

* a config file with ``[run] allow_launch = true`` and the layer, game and save paths;
* ``--launch`` on the command line;
* a scouted path whose ``requires`` the adapter's capabilities cover.

Even then this milestone refuses: see docs/DESIGN.md, "Run sequence", for what the launch will do.
"""
from __future__ import annotations

import json
import tomllib
from pathlib import Path

from .adapter import get as get_adapter
from .definitions import load_path, load_preset, load_scenario

CAPABILITY_OF = {"camera_pin": "camera_pin", "clock_pin": "clock_pin", "weather_pin": "weather_pin",
                 "camera_path_player": "camera_path_player"}


def load_config(path: Path | None) -> dict:
    if path is None:
        return {}
    return tomllib.loads(Path(path).read_text(encoding="utf-8"))


def blockers(scenario, path, adapter) -> list[str]:
    out = []
    if scenario.data["status"] != "ready":
        out.append(f"scenario {scenario.id} is {scenario.data['status']}")
    if path.data["status"] != "scouted":
        out.append(f"path {path.id} is {path.data['status']}")
    for req in path.data.get("requires", []):
        if not getattr(adapter.capabilities, CAPABILITY_OF[req]):
            out.append(f"path needs {req}, which the {adapter.name} adapter does not provide")
    return out


def run(scenario_id: str, preset_id: str | None, config_path: Path | None, launch: bool) -> int:
    cfg = load_config(config_path)
    scenario = load_scenario(scenario_id)
    path = load_path(scenario.data["path"])
    preset = load_preset(preset_id or scenario.data["preset"])
    adapter = get_adapter(cfg.get("layer", {}).get("adapter", "kilo-nvidia"))
    paths = cfg.get("paths", {})
    run_dir = Path(paths.get("runs", "runs")) / f"<stamp>-{scenario.id}-{preset.id}"
    plan = adapter.launch_plan(Path(paths.get("layer_exe", "<layer_exe>")), Path(paths.get("game_exe", "<game_exe>")),
                               run_dir, Path(paths.get("cache", "<cache>")) / scenario.id, preset.data,
                               run_dir / "data")
    problems = blockers(scenario, path, adapter)
    print(json.dumps({"scenario": scenario.ref(), "path": path.ref(), "preset": preset.ref(), "adapter": adapter.name,
                      "argv": plan.argv, "env": plan.env, "menu_file": plan.menu_file, "files": plan.files,
                      "blockers": problems}, indent=1))
    if launch:
        if not cfg.get("run", {}).get("allow_launch"):
            print("refused: the config does not set [run] allow_launch = true")
            return 2
        print("refused: launching is not implemented in this milestone (offline tooling only)")
        return 2
    return 0 if not problems else 1

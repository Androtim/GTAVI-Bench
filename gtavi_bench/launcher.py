# SPDX-License-Identifier: GPL-3.0-or-later
"""The launcher's remembered choices and the `launch` command line. The window itself is in
gtavi_bench/ui (`python -m gtavi_bench launcher`); both share these choices.

The last choices are remembered in launcher.json in the per-user state folder (appdirs.state_dir).
The layer profile is never a choice: it is always the detected one (developers can force one with
the hidden `--force-profile` flag; the report is then flagged PROFILE_FORCED).
Run starts the game only when config.toml says `[run] allow_launch = true` (see run.launch).
"""
from __future__ import annotations

import json
import sys
from pathlib import Path

from .config import load_config
from .definitions import ROOT, load_scenario
from .appdirs import state_dir
from .run import DEFAULT_OUTPUT, RunRequest, launch, plan_run  # noqa: F401 (DEFAULT_OUTPUT re-exported)
from .settings import parse_overrides

STATE_VERSION = 1
DEFAULT_STATE = {"version": STATE_VERSION, "layer": "", "game": "", "preset": "series-x-default", "overrides": {},
                 "scenarios": ["standard"], "output": "", "overlay": True, "advanced": {}}


def config_dir() -> Path:
    return state_dir()


def load_state() -> dict:
    """Remembered choices; empty fields fall back to config.toml ([layer] path, [game] path, [output] root)."""
    f = config_dir() / "launcher.json"
    state = json.loads(json.dumps(DEFAULT_STATE))
    cfg = load_config()
    state.update(layer=cfg["layer"]["path"], game=cfg["game"]["path"], output=cfg["output"]["root"])
    if f.is_file():
        try:
            saved = json.loads(f.read_text(encoding="utf-8"))
        except json.JSONDecodeError:
            return state
        for k in DEFAULT_STATE:
            if k in saved:
                if saved[k] or not state[k]:
                    state[k] = saved[k]
    known = {s for s, _ in scenarios()}
    state["scenarios"] = [s for s in state["scenarios"] if s in known] or list(DEFAULT_STATE["scenarios"])
    return state


def save_state(state: dict) -> Path:
    d = config_dir()
    d.mkdir(parents=True, exist_ok=True)
    f = d / "launcher.json"
    tmp = f.with_suffix(".tmp")
    tmp.write_text(json.dumps({**state, "version": STATE_VERSION}, indent=1), encoding="utf-8")
    tmp.replace(f)
    return f


def presets() -> list[str]:
    return sorted(p.stem for p in (ROOT / "presets").glob("*.toml"))


def scenarios() -> list[tuple[str, str]]:
    return [(p.stem, load_scenario(p.stem).data["status"]) for p in sorted((ROOT / "scenarios").glob("*.toml"))]


def request_from_state(state: dict, cfg: dict | None = None, warmup: bool | None = None, force_profile: str = "") -> RunRequest:
    cfg = cfg or load_config()
    prof = force_profile or ""
    return RunRequest(layer=state["layer"], game=state["game"], preset=state["preset"],
                      overrides=parse_overrides(state.get("overrides") or {}), scenarios=list(state["scenarios"]),
                      output=state.get("output") or "", game_exe_name=cfg["game"]["exe_name"], cache=cfg["cache"]["root"],
                      profile="" if prof == "auto" else prof, generic_args=list(cfg["layer"].get("generic_args") or []),
                      warmup=warmup, saves=cfg["saves"]["root"], camera_map=cfg["camera"]["map"],
                      overlay=bool(state.get("overlay", True)),
                      overlay_hide_during_measurement=bool((state.get("advanced") or {}).get("overlay_hide_during_measurement")))


def cli(args) -> int:
    """`launch`: update the remembered choices from flags, plan, and (with --run) try to run."""
    state = load_state()
    if args.layer is not None:
        state["layer"] = args.layer
    if args.game is not None:
        state["game"] = args.game
    if args.preset is not None:
        state["preset"] = args.preset
        state["overrides"] = {}
    if args.set:
        # Base presets are locked: settings are changed by making a custom preset (the app or
        # `GTAVI-Bench preset create <name> --from <base>`), never per run.
        parse_overrides(args.set)
        preset = state.get("preset") or "series-x-default"
        print(f'The base preset "{preset}" is locked: --set is refused. Create a custom preset from it '
              f'(`GTAVI-Bench preset create <name> --from {preset} --set KEY=VALUE`) and run that.', file=sys.stderr)
        return 2
    if args.clear_settings:
        state["overrides"] = {}
    if args.scenario:
        state["scenarios"] = args.scenario
    if args.output is not None:
        state["output"] = args.output
    if getattr(args, "overlay", None) is not None:
        state["overlay"] = args.overlay
    if not args.no_save:
        save_state(state)
    cfg = load_config()
    req = request_from_state(state, cfg, warmup=getattr(args, "warmup", None), force_profile=getattr(args, "profile", None) or "")
    plan = plan_run(req)
    print(json.dumps(plan, indent=1, default=str))
    for w in plan["warnings"]:
        print("\n" + w if w.startswith("WARNING") else f"note: {w}", file=sys.stderr)
    if args.run:
        ok, why = launch(plan, confirmed=args.yes, req=req, cfg=cfg, progress=lambda m: print(m, file=sys.stderr))
        print(why if ok else f"run refused or failed: {why}")
        return 0 if ok else 2
    return 0 if plan["ready"] else 1


def gui(headless: bool = False) -> int:
    """The launcher window (gtavi_bench/ui). headless: the self-test of its view model and page, with
    no window shown."""
    from .ui.app import main
    return main(headless=headless)

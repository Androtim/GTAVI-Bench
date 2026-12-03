"""The layer adapter: everything the harness needs from a compatibility layer, behind one interface.

The harness never hard-codes a layer build. It asks the adapter to

1. turn a preset into the layer's launch command, environment and settings file;
2. send input without focus (a key file the layer polls);
3. pin the camera and the game clock, and (later) play a moving path;
4. name the per-frame log the layer writes and how its clock is aligned;
5. read the effective settings back from what the layer recorded.

Memory and CPU sampling are layer-independent (Windows process counters on the PID the adapter
reports) and live in the harness, not here.

Only the pure, offline parts are implemented in this milestone. Nothing in this module starts,
attaches to, or writes into a process.
"""
from __future__ import annotations

from dataclasses import dataclass, field
from pathlib import Path
from typing import Protocol

from .runfolder import RunData


@dataclass(frozen=True)
class Capabilities:
    per_frame_log: bool          # one line per present with a timestamp
    key_file_input: bool         # input through a file, no focus needed
    live_settings_file: bool     # switches changed while running (segment markers, A/B)
    camera_pin: bool             # hold the rendered camera at a pose
    clock_pin: bool              # pause the game clock
    weather_pin: bool
    camera_path_player: bool     # frame-synchronous keyframed moves
    notes: dict = field(default_factory=dict)


@dataclass(frozen=True)
class LaunchPlan:
    argv: list[str]
    env: dict[str, str]          # added to a clean environment
    menu_file: dict[str, str]    # written to <run>/home/victory-settings.txt before launch
    files: dict[str, str]        # role -> path the layer will read or write


class LayerAdapter(Protocol):
    name: str
    capabilities: Capabilities

    def launch_plan(self, layer_exe: Path, game_exe: Path, run_dir: Path, cache_dir: Path, preset: dict,
                    save_dir: Path | None) -> LaunchPlan: ...

    def effective_settings(self, run: RunData) -> dict: ...


class KiloNvidiaAdapter:
    """The kilo-nvidia layer (``victory.exe play``), as of game build 1.0.2.1."""

    name = "kilo-nvidia"
    capabilities = Capabilities(
        per_frame_log=True, key_file_input=True, live_settings_file=True, camera_pin=True, clock_pin=True,
        weather_pin=False, camera_path_player=False,
        notes={
            "per_frame_log": "VICTORY_BENCH_CSV=<file>: frame,elapsed_ms,frame_ms,draws; elapsed from the layer's first "
                             "present. It has no host-clock column yet: see docs/DESIGN.md 'Clocks'.",
            "camera_pin": "external: an in-memory patch of the title's two per-frame camera publishes plus a 64-byte "
                          "pose write, with the process suspended for each write. Build-specific addresses come from a "
                          "local camera map file (config [camera].map), not from this repository.",
            "clock_pin": "external: the title's own clock-pause flag, set while the camera is pinned.",
            "camera_path_player": "missing: moves need a frame-synchronous writer inside the layer.",
        })

    # Switches every automated run gets: no self-restart (it would change the PID), the cursor is
    # never captured, the fps line is drawn into the picture (visible in the recording).
    AUTOMATION_SET = {"VICTORY_WARMUP_RESTART": "0", "VICTORY_MOUSE_CAPTURE": "0", "VICTORY_FPS_LINE": "1"}

    RES = {(2560, 1440): "1440", (3840, 2160): "4k"}
    S_RES = {"quality": "720", "balanced": "626", "performance": "540", "ultraperformance": "360"}

    def menu_file(self, preset: dict) -> dict[str, str]:
        """The settings-menu entries for a preset. The layer applies this file over its command
        line, so the run gets its own file (in its own VICTORY_HOME) and the user's is never read."""
        s = preset["settings"]
        series_s = s["console_profile"] == "series-s"
        m = {"VICTORY_MENU_CONSOLE": s["console_profile"]}
        if series_s:
            if (s["output_width"], s["output_height"]) != (1920, 1080):
                raise ValueError("the Series S profile's picture is 1920x1080")
            m["VICTORY_MENU_RES"] = "1440"   # ignored on Series S; kept at the default
            mode = s["upscaler_mode"] if s["upscaler"] == "dlss" else None
            m["VICTORY_MENU_S_RES"] = self.S_RES.get(mode or "", "720")
        else:
            key = (s["output_width"], s["output_height"])
            if key not in self.RES:
                raise ValueError(f"output {key[0]}x{key[1]} is not one the layer offers ({sorted(self.RES)})")
            m["VICTORY_MENU_RES"] = self.RES[key]
            m["VICTORY_MENU_S_RES"] = "720"
        m["VICTORY_MENU_DLSS"] = s["upscaler_mode"] if s["upscaler"] == "dlss" else "off"
        fg = s["frame_generation"]
        m["VICTORY_MENU_FRAMEGEN"] = "0" if fg == "off" else fg.rstrip("x")
        m["VICTORY_MENU_FG_TYPE"] = s.get("frame_generation_type", "auto")
        m["VICTORY_MENU_FPS"] = str(s["frame_cap_fps"] or 1000)
        if s["ray_tracing"] != "off":
            raise ValueError("ray tracing cannot be turned on in this layer")
        return m

    def preset_switches(self, preset: dict) -> dict[str, str]:
        s = preset["settings"]
        return {"VICTORY_FULLSCREEN": "1" if s["window_mode"] == "borderless" else "0"}

    def launch_plan(self, layer_exe: Path, game_exe: Path, run_dir: Path, cache_dir: Path, preset: dict,
                    save_dir: Path | None) -> LaunchPlan:
        files = {"keys": str(run_dir / "keys.txt"), "live": str(run_dir / "live.txt"),
                 "frames": str(run_dir / "frames.csv"), "home": str(run_dir / "home")}
        sets = {**self.AUTOMATION_SET, **self.preset_switches(preset),
                "VICTORY_KEYS_FILE": files["keys"], "VICTORY_LIVE_FILE": files["live"], "VICTORY_BENCH_CSV": files["frames"]}
        argv = [str(layer_exe), "play", str(game_exe)]
        for k, v in sets.items():
            argv += ["--set", f"{k}={v}"]
        # `play` drops inherited VICTORY_* variables except a kept list, which includes these three.
        env = {"VICTORY_HOME": files["home"], "VICTORY_CACHE_DIR": str(cache_dir)}
        if save_dir is not None:
            env["VICTORY_DATA_DIR"] = str(save_dir)
        return LaunchPlan(argv=argv, env=env, menu_file=self.menu_file(preset), files=files)

    def effective_settings(self, run: RunData) -> dict:
        sw, menu = run.switches, run.menu
        dlss_on = sw.get("VICTORY_DLSS") == "1"
        fg_x = sw.get("VICTORY_FRAMEGEN_X")
        fg_on = (sw.get("VICTORY_FRAMEGEN") == "1" or "VICTORY_FSR_FRAMEGEN" in sw) and fg_x not in (None, "0")
        interval = sw.get("VICTORY_FRAME_INTERVAL_US")
        cap = None
        if interval and interval.isdigit() and int(interval) > 0:
            fps = round(1_000_000 / int(interval))
            cap = 0 if fps >= 1000 else fps
        fs = sw.get("VICTORY_FULLSCREEN")
        console = run.console or menu.get("VICTORY_MENU_CONSOLE")
        return {
            "console_profile": console,
            "output_width": run.output_size[0] if run.output_size else None,
            "output_height": run.output_size[1] if run.output_size else None,
            "upscaler": ("dlss" if dlss_on else "title") if sw else None,
            "upscaler_mode": sw.get("VICTORY_DLSS_MODE") if dlss_on else None,
            "frame_generation": (f"{fg_x}x" if fg_on else "off") if sw else None,
            "ray_tracing": "off",
            "frame_cap_fps": cap,
            "window_mode": None if fs is None else ("borderless" if fs == "1" else "windowed"),
        }


ADAPTERS = {KiloNvidiaAdapter.name: KiloNvidiaAdapter}


def get(name: str) -> LayerAdapter:
    try:
        return ADAPTERS[name]()
    except KeyError:
        raise SystemExit(f"unknown layer adapter {name!r} (known: {', '.join(ADAPTERS)})") from None


def compare_settings(effective: dict, preset: dict) -> list[str]:
    """Fields where the run's effective settings differ from the preset (unknowns are skipped)."""
    s = preset["settings"]
    out = []
    for k in ("console_profile", "output_width", "output_height", "upscaler", "upscaler_mode", "frame_generation",
              "ray_tracing", "frame_cap_fps", "window_mode"):
        if effective.get(k) is not None and effective[k] != s[k]:
            out.append(f"{k}: run {effective[k]!r}, preset {s[k]!r}")
    return out

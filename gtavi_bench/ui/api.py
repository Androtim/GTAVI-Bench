# SPDX-License-Identifier: GPL-3.0-or-later
"""The launcher's view model: everything the window shows, computed from the existing modules.

The window (gtavi_bench/ui/app.py, HTML in gtavi_bench/ui/web/) is a thin view: it calls these
methods through pywebview's js_api and renders what they return. Nothing here needs a window, so
the self-test drives it directly. Messages are state-aware: nothing is said about a field until
it is filled in, and the shader-cache check only runs once a usable layer and game are chosen.
"""
from __future__ import annotations

import copy
import os
import sys
import threading
from pathlib import Path

from .. import __version__
from ..config import load_config
from ..definitions import load_preset, load_scenario, path_shots, load_path
from ..launcher import load_state, presets, request_from_state, save_state
from ..livestatus import LIVE
from ..run import DEFAULT_OUTPUT, LAUNCH_OFF, find_game_exe, launch, plan_run
from ..settings import SETTINGS, from_preset, parse_value

LABELS = {
    "console_profile": "Console profile", "output_resolution": "Resolution", "upscaler": "Upscaler",
    "upscaler_mode": "Upscaler mode", "frame_generation": "Frame generation", "frame_generation_type": "Frame generation type",
    "ray_tracing": "Ray tracing", "frame_cap_fps": "Frame cap (fps)", "window_mode": "Window mode",
}
VALUE_LABELS = {"series-x": "Series X", "series-s": "Series S", "dlss": "DLSS", "title": "Game's own", "none": "None",
                "dlaa": "DLAA", "ultraperformance": "Ultra performance", "fsr": "FSR", "fsr4": "FSR 4", "off": "Off",
                "software": "Software", "hardware": "Hardware", "windowed": "Windowed", "borderless": "Borderless",
                "auto": "Auto", "native": "Native"}
ADVANCED_DEFAULTS = {"warmup": "ask", "presentmon_path": "", "overlay_hide_during_measurement": False,
                     "ready_timeout_s": 360, "update_repo": "", "update_channel": "stable", "sound_at_end": False}
PILL = {"ok": ("green", "Supported"), "partial": ("amber", "Partial"), "unsupported": ("red", "Unsupported")}


def value_label(key: str, v) -> str:
    if key == "frame_cap_fps":
        return "Uncapped" if str(v) == "0" else f"{v} fps"
    if key == "frame_generation" and str(v).endswith("x"):
        return f"On ({v})"
    return VALUE_LABELS.get(str(v), str(v).replace("x", " x ") if key == "output_resolution" else str(v).capitalize())


class Api:
    """Called from JavaScript (pywebview js_api). Every method returns plain JSON-able values."""

    def __init__(self, headless: bool = False, persist: bool = True):
        self.headless = headless
        self.persist = persist and not headless
        self.state = load_state()
        self.state.setdefault("overlay", True)
        self.state["advanced"] = {**ADVANCED_DEFAULTS, **(self.state.get("advanced") or {})}
        self.state.pop("profile", None)          # the profile is always the detected one
        self._window = None                       # set by app.py (file dialogs)
        self._det_cache: tuple | None = None
        self._run: threading.Thread | None = None
        self._pending_warmup = None

    # ------------------------------------------------------------ static data
    def init(self) -> dict:
        ps = []
        for pid in presets():
            p = load_preset(pid)
            ps.append({"id": pid, "title": p.data.get("title", pid), "settings": from_preset(p.data)})
        return {"version": __version__, "title": f"GTAVI-Bench {__version__}", "presets": ps,
                "settings": [{"key": k, "label": LABELS.get(k, k), "help": h,
                              "values": None if allowed is None else [{"value": v, "label": value_label(k, v)} for v in allowed]}
                             for k, (allowed, h) in SETTINGS.items()],
                "default_output": str(DEFAULT_OUTPUT), "state": self._public_state(), "view": self.status()}

    def _public_state(self) -> dict:
        s = self.state
        return {"layer": s.get("layer", ""), "game": s.get("game", ""), "preset": s.get("preset", "series-x-default"),
                "overrides": dict(s.get("overrides") or {}), "output": s.get("output", ""), "overlay": bool(s.get("overlay", True)),
                "advanced": dict(s["advanced"])}

    def get_state(self) -> dict:
        return self._public_state()

    # ------------------------------------------------------------ changes
    def set_field(self, key: str, value) -> dict:
        """layer | game | preset | output | overlay | override:<setting> | advanced:<name>. Returns the new view."""
        if key in ("layer", "game", "output"):
            self.state[key] = str(value or "").strip().strip('"')
        elif key == "preset":
            self.state["preset"] = str(value)
        elif key == "overlay":
            self.state["overlay"] = bool(value)
        elif key.startswith("override:"):
            k = key.split(":", 1)[1]
            ov = dict(self.state.get("overrides") or {})
            if value in (None, "", "preset"):
                ov.pop(k, None)
            else:
                try:
                    parse_value(k, value)
                except ValueError as e:
                    return {**self.status(), "field_error": {"key": key, "message": str(e)}}
                ov[k] = str(value)
            self.state["overrides"] = ov
        elif key == "reset_overrides":
            self.state["overrides"] = {}
        elif key.startswith("advanced:"):
            k = key.split(":", 1)[1]
            if k in ADVANCED_DEFAULTS:
                d = ADVANCED_DEFAULTS[k]
                self.state["advanced"][k] = bool(value) if isinstance(d, bool) else (int(value) if isinstance(d, int) else str(value))
        self._save()
        return self.status()

    def _save(self) -> None:
        if self.persist:
            save_state({k: v for k, v in self.state.items()})

    def use_suggestion(self) -> dict:
        lay = self.layer_view()
        if lay.get("suggestion"):
            return self.set_field("layer", lay["suggestion"])
        return self.status()

    # ------------------------------------------------------------ views
    def layer_view(self) -> dict:
        p = (self.state.get("layer") or "").strip()
        if not p:
            return {"state": "empty", "hint": "Pick your compat layer to start"}
        path = Path(p)
        if not path.exists():
            return {"state": "error", "color": "red", "label": "Not found", "message": "This file or folder does not exist."}
        from ..layers import detect, support
        try:
            key = (str(path.resolve()), path.stat().st_mtime)
        except OSError:
            key = None
        if key is None or self._det_cache is None or self._det_cache[0] != key:
            d = detect(path)
            self._det_cache = (key, d, support(d))
        _, d, s = self._det_cache
        color, label = PILL[s["level"]]
        if d.kind == "source":
            label = "Source code, not a build"
        st = d.version.get("source_tree") or {}
        facts = [x for x in [
            f"Executable: {d.exe.name}" if d.exe else None,
            f"Build id: {d.version['build_stamp']}" if d.version.get("build_stamp") else None,
            f"Package version: {d.version['package_version']}" if d.version.get("package_version") else None,
            f"Source tree at: {st['commit'][:10]}" + (f" ({st['ref']})" if st.get("ref") else "")
            + (" - the executable predates it" if st.get("exe_older_than_head") else "") if st.get("commit") else None,
            f"Debug database: {d.exe_info['pdb']}" if d.exe_info.get("pdb") else None,
        ] if x]
        return {"state": s["level"], "color": color, "label": label, "family": d.profile.title, "profile": d.profile.id,
                "status": d.profile.status, "confidence": d.confidence, "kind": d.kind,
                "reasons": s["reasons"], "suggestion": s["suggestion"], "capabilities": s["details"],
                "evidence": d.evidence, "facts": facts}

    def game_view(self) -> dict:
        g = (self.state.get("game") or "").strip()
        if not g:
            return {"state": "empty"}
        name = load_config()["game"]["exe_name"]
        exe = find_game_exe(g, name)
        if exe is None:
            return {"state": "error", "message": f"{name} is not in this folder."}
        return {"state": "ok", "message": f"Found {exe.name}"}

    def settings_view(self) -> dict:
        try:
            p = load_preset(self.state.get("preset") or "series-x-default")
        except (OSError, ValueError, KeyError):
            return {"custom": False, "line": "Unknown preset", "rows": []}
        base = from_preset(p.data)
        ov = self.state.get("overrides") or {}
        rows, changed = [], []
        for k in SETTINGS:
            cur = ov.get(k)
            if cur is not None and str(cur) == str(base.get(k)):
                cur = None
            rows.append({"key": k, "label": LABELS.get(k, k), "preset_value": str(base.get(k)),
                         "preset_label": value_label(k, base.get(k)), "value": None if cur is None else str(cur)})
            if cur is not None:
                changed.append(f"{LABELS.get(k, k)} {value_label(k, cur)}")
        return {"custom": bool(changed), "title": p.data.get("title", p.id),
                "line": ("Custom: " + ", ".join(changed)) if changed else "Preset settings", "rows": rows}

    def _cfg(self) -> dict:
        cfg = copy.deepcopy(load_config())
        a = self.state["advanced"]
        if a.get("presentmon_path"):
            cfg["collectors"]["presentmon_path"] = a["presentmon_path"]
        if a.get("ready_timeout_s"):
            cfg["run"]["ready_timeout_s"] = int(a["ready_timeout_s"])
        if a.get("update_repo"):
            cfg["update"]["repo"] = a["update_repo"]
        cfg["update"]["channel"] = a.get("update_channel") or cfg["update"]["channel"]
        return cfg

    def _request(self, warmup=None):
        req = request_from_state({**self.state, "profile": ""}, self._cfg(), warmup=warmup)
        req.overlay = bool(self.state.get("overlay", True))
        req.overlay_hide_during_measurement = bool(self.state["advanced"].get("overlay_hide_during_measurement"))
        return req

    def status(self) -> dict:
        lay, game = self.layer_view(), self.game_view()
        view = {"layer": lay, "game": game, "settings": self.settings_view(), "cache": None, "missing": [],
                "ready": False, "running": self.running()}
        if lay["state"] == "empty":
            view["missing"].append("Pick your compat layer.")
        elif lay["state"] in ("unsupported", "error"):
            view["missing"].append("The compat layer can't be used: " + (lay.get("reasons") or [lay.get("message", "")])[0])
        if game["state"] == "empty":
            view["missing"].append("Pick the game folder.")
        elif game["state"] == "error":
            view["missing"].append(game["message"])
        if view["missing"]:
            return view
        try:
            plan = plan_run(self._request())
        except (ValueError, KeyError, OSError) as e:
            view["missing"].append(str(e))
            return view
        self._plan = plan
        problems = plan["blockers"] + [b for s in plan["scenarios"] for b in s["blockers"]]
        view["missing"] += [p[:1].upper() + p[1:] for p in problems]
        states = {s["id"]: s["shader_cache"]["state"] for s in plan["scenarios"]}
        if states and any(v != "warm" for v in states.values()):
            st = next(v for v in states.values() if v != "warm")
            view["cache"] = {"state": st, "message": {
                "cold": "Shaders are not warmed up for this layer yet. The first run would compile them while measuring.",
                "stale": "The shader cache was warmed with another build or other settings.",
                "unknown": "This layer's shader cache can't be checked."}.get(st, "Shader cache: " + st),
                "choice": self.state["advanced"]["warmup"]}
        view["notes"] = sorted({d for s in plan["scenarios"] for d in s["degradations"]})
        view["ready"] = plan["ready"]
        return view

    # ------------------------------------------------------------ actions
    def browse(self, kind: str) -> dict:
        """kind: layer-file | layer-folder | game | output | presentmon. Opens a dialog (window only)."""
        if self._window is None:
            return self.status()
        import webview
        start = {"layer-file": self.state.get("layer"), "layer-folder": self.state.get("layer"), "game": self.state.get("game"),
                 "output": self.state.get("output") or str(DEFAULT_OUTPUT)}.get(kind) or ""
        start = str(Path(start).parent if start and Path(start).is_file() else start)
        if kind in ("layer-file", "presentmon"):
            r = self._window.create_file_dialog(webview.FileDialog.OPEN, directory=start if Path(start).is_dir() else "",
                                               file_types=("Programs (*.exe)", "All files (*.*)"))
        else:
            r = self._window.create_file_dialog(webview.FileDialog.FOLDER, directory=start if Path(start).is_dir() else "")
        if not r:
            return self.status()
        chosen = r[0] if isinstance(r, (list, tuple)) else r
        target = {"layer-file": "layer", "layer-folder": "layer", "game": "game", "output": "output",
                  "presentmon": "advanced:presentmon_path"}[kind]
        return self.set_field(target, chosen)

    def running(self) -> bool:
        return self._run is not None and self._run.is_alive()

    def run(self, warmup_choice: str | None = None) -> dict:
        """Start the benchmark. warmup_choice: None (use the setting), 'warm' or 'proceed'."""
        if self.running():
            return {"started": False, "message": "A test is already running."}
        view = self.status()
        if view["missing"]:
            return {"started": False, "missing": view["missing"]}
        choice = warmup_choice or self.state["advanced"]["warmup"]
        plan = self._plan
        warmup = None
        if plan["warmup"]["needed"]:
            if choice == "ask":
                return {"started": False, "ask_warmup": True, "message": view["cache"]["message"] if view["cache"] else ""}
            warmup = choice == "warm"
        cfg = self._cfg()
        req = self._request(warmup)
        plan = plan_run(req)
        if not cfg.get("run", {}).get("allow_launch"):
            return {"started": False, "message": LAUNCH_OFF.replace("config.toml", f"config.toml ({_config_hint()})")}
        LIVE.reset()
        LIVE.set("preparing", detail="checking the computer")

        def work():
            try:
                ok, why = launch(plan, confirmed=True, req=req, cfg=cfg, progress=lambda m: None)
                if LIVE.phase not in ("done", "failed"):
                    LIVE.set("done" if ok else "failed", result={"ok": ok, "message": why, "runs": []})
            except Exception as e:  # noqa: BLE001 - shown in the window, never swallowed
                LIVE.set("failed", result={"ok": False, "message": f"harness error: {e!r}", "runs": []})
        self._run = threading.Thread(target=work, name="benchmark-run", daemon=True)
        self._run.start()
        return {"started": True}

    def poll(self) -> dict:
        snap = LIVE.snapshot()
        snap["running"] = self.running()
        return snap

    def start_now(self) -> dict:
        from ..engine import request_manual_start
        return {"ok": bool(request_manual_start())}

    def open_folder(self, which: str = "output") -> dict:
        p = Path(which) if which not in ("output",) else Path(self.state.get("output") or DEFAULT_OUTPUT)
        if self.headless:
            return {"ok": True, "path": str(p)}
        p.mkdir(parents=True, exist_ok=True)
        if sys.platform == "win32":
            os.startfile(str(p))     # the user's own click: opens Explorer on the folder
        return {"ok": True, "path": str(p)}

    def notify_done(self, ok: bool = True) -> dict:
        """The end of a test: flash the launcher's taskbar button (no focus change) and, if chosen, a sound."""
        if self.headless or sys.platform != "win32":
            return {"ok": True}
        from .app import flash_window
        flash_window(self._window)
        if self.state["advanced"].get("sound_at_end"):
            import ctypes
            ctypes.windll.user32.MessageBeep(0x40 if ok else 0x30)
        return {"ok": True}

    def check_updates(self) -> dict:
        from ..update import check_for_update
        try:
            return check_for_update(self._cfg()["update"])
        except Exception as e:  # noqa: BLE001
            return {"status": "error", "message": f"update check failed: {e}"}

    def shots(self) -> list[dict]:
        sc = load_scenario("standard")
        return [{k: s.get(k) for k in ("id", "area", "camera")} for s in path_shots(load_path(sc.data["path"]).data)]


def _config_hint() -> str:
    from ..config import config_path
    return str(config_path())

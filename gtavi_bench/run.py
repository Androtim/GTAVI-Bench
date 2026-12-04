# SPDX-License-Identifier: GPL-3.0-or-later
"""Plan benchmark runs, and start them (only when config.toml says `[run] allow_launch = true`).

`plan_run` resolves everything a launch needs: the layer (detected from its folder, or a profile
chosen by hand), the game executable, the preset plus per-setting changes, each selected scenario
with its path, the settings mapping, the launch command, the output folder and the state of the
shader cache. It returns hard blockers (the run cannot happen), degradations (the run could
happen, with validity flags) and warnings to show on screen (a cold or unknown shader cache).
`plan_run` never starts a process and creates no folder. `launch` checks the plan, the warm-up
choice, the confirmation and `allow_launch`, then hands over to engine.execute.
"""
from __future__ import annotations

import time
from dataclasses import dataclass, field
from pathlib import Path

from .adapter import ProfileAdapter
from .appdirs import bundled_saves, default_cache, default_output
from .definitions import ROOT, load_path, load_preset, load_scenario, path_shots
from .layers import Detection, detect, expand, get_profile, host_problems, support
from .settings import resolve
from .shadercache import banner, classify

DEFAULT_OUTPUT = default_output()
DEFAULT_GAME_EXE = "game_scarlett_master.exe"
LAUNCH_OFF = "launching is off: set [run] allow_launch = true in config.toml to let the Run button start the game"
CAP_MESSAGES = {
    "camera_pin": "camera not controlled: GTAVI-Bench measures only with a pinned camera, so the run is refused (CAMERA_NOT_PINNED)",
    "clock_pin": "game clock not pinned (flagged CLOCK_NOT_PINNED when it moves)",
    "weather_pin": "weather not pinned",
}


@dataclass
class RunRequest:
    layer: str                       # layer folder or executable
    game: str                        # game folder or executable
    preset: str = "series-x-default"
    overrides: dict = field(default_factory=dict)
    scenarios: list = field(default_factory=lambda: ["standard"])
    output: str = ""                 # empty: DEFAULT_OUTPUT
    game_exe_name: str = DEFAULT_GAME_EXE
    cache: str = ""                  # empty: <output>/cache
    profile: str = ""                # empty: detected; else a profile id chosen by hand (e.g. "generic")
    generic_args: list = field(default_factory=list)   # argument template for the generic profile
    warmup: bool | None = None       # None: not decided; True: warm-up pass first; False: proceed anyway
    saves: str = ""                  # frozen saves root: <saves>/<save name>/ is copied into each run
    camera_map: str = ""             # local camera/clock address map for the game build
    definitions: str = ""            # folder with scenarios/ and paths/ (empty: this repository)
    overlay: bool = False            # the progress overlay on the game window
    overlay_hide_during_measurement: bool = False


def saves_root(req) -> Path:
    """The frozen saves: the configured folder, else the benchmark save bundled with the tool."""
    return Path(req.saves) if req.saves else bundled_saves()


def definitions_root(req: RunRequest) -> Path:
    return Path(req.definitions) if req.definitions else ROOT


def output_root(output: str | Path | None) -> tuple[Path, str]:
    """(absolute root, label for the report). The label never contains a user path."""
    if not output:
        return DEFAULT_OUTPUT, "benchmark-output"
    p = Path(output)
    return (p if p.is_absolute() else ROOT / p), ("benchmark-output" if Path(output).resolve() == DEFAULT_OUTPUT.resolve() else "custom")


def run_folder_name(scenario: str, preset: str, custom: bool, now: float | None = None, warmup: bool = False) -> str:
    stamp = time.strftime("%Y%m%d-%H%M%S", time.localtime(now if now is not None else time.time()))
    return f"{stamp}-{scenario}-{preset}{'-custom' if custom else ''}{'-warmup' if warmup else ''}"


def find_game_exe(game: str, name: str) -> Path | None:
    p = Path(game)
    if p.is_file():
        return p
    if p.is_dir() and (p / name).is_file():
        return p / name
    return None


def _detection(req: RunRequest) -> Detection | None:
    if not req.layer:
        return None
    det = detect(Path(req.layer))
    if req.profile and req.profile not in ("auto", det.profile.id):
        chosen = get_profile(req.profile)
        p = Path(req.layer)
        exe = p if p.is_file() else (det.exe or det.suggestion)
        kind = det.kind if det.kind in ("missing", "source", "helper") else "build"
        det = Detection(chosen, det.score, exe, det.version, [f"profile chosen by hand (detected: {det.profile.id})", *det.evidence],
                        confidence=det.confidence, kind=kind, suggestion=det.suggestion, exe_info=det.exe_info,
                        notes=det.notes, override=True, content=det.content, detected=det.profile.id)
    return det


def plan_run(req: RunRequest, now: float | None = None) -> dict:
    blockers, warnings = [], []
    det = _detection(req)
    if det is None or not Path(req.layer).exists():
        blockers.append("no compatibility layer folder or executable given (or it does not exist)")
    prof = det.profile if det else None
    adapter = ProfileAdapter(prof) if prof else None
    sup = support(det) if det is not None else None
    if det is not None and det.kind in ("source", "helper", "incomplete"):
        blockers += [r for r in sup["reasons"]]
    if prof is not None:
        st = prof.status
        hp = host_problems(prof)
        if hp:
            blockers += [f"{prof.title}: {x}" for x in hp]
        if st == "fallback":
            blockers.append("the layer was not recognised: choose a profile by hand (for example 'generic', "
                            "which launches it with settings uncontrolled)")
        elif st == "unsupported":
            blockers.append(f"{prof.title}: {prof.data.get('reason', 'not supported')}")
        elif not prof.launchable:
            blockers.append(f"the {prof.id} profile is a stub and cannot launch yet: {prof.data.get('todo', '')}".rstrip(": "))
        elif det.exe is None:
            blockers.append(f"no {', '.join(prof.data['detect'].get('exe_names', [])) or 'layer executable'} found "
                            "(point the layer field at the executable)")
        if st in ("unverified", "partial", "generic"):
            warnings.append(f"the {prof.id} profile is {st}: taken from the layer's documented interface, never checked "
                            "against it by this project" if st == "unverified" else
                            f"the {prof.id} profile is {st}: some measurements are reduced (see degradations)")
        if det.alternatives:
            warnings.append(f"other profiles matched this folder equally: {', '.join(det.alternatives)} (choose one by hand if needed)")
    game_exe = find_game_exe(req.game, req.game_exe_name) if req.game else None
    if game_exe is None:
        blockers.append(f"game executable {req.game_exe_name} not found in the game folder")
    droot = definitions_root(req)
    preset = load_preset(req.preset, droot)
    resolved = resolve(preset, req.overrides)
    root, label = output_root(req.output)
    cache_root = Path(req.cache) if req.cache else default_cache(root)
    home = cache_root / f"home-{prof.id}" if prof else None
    run_degr = []
    if prof is not None:
        caps = prof.capabilities
        if not caps.get("frame_log"):
            run_degr.append("frame times: the layer writes no per-frame file; "
                            + ("only its 5 s average line is available (reports from such runs are not implemented yet)"
                               if caps.get("frame_log_summary") == "stats-line-5s" else
                               "its per-second summary is used (APPROXIMATE_FRAME_TIMES)" if caps.get("frame_log_summary") else
                               "none (frame times not measured)"))
        if not caps.get("key_file_input"):
            run_degr.append("no input without focus: the save cannot be loaded automatically")
        if not caps.get("shader_compile_log"):
            run_degr.append("shader compiles during the run cannot be counted (not measured)")
    scenarios, cache_states = [], {}
    for sid in req.scenarios:
        sc = load_scenario(sid, droot)
        path = load_path(sc.data["path"], droot)
        shots = path_shots(path.data)
        s_block, s_degr = [], list(run_degr)
        if sc.data["status"] == "unscouted" or path.data["status"] in ("unscouted", "retired"):
            s_block.append(f"scenario {sid} is not scouted yet")
        unscouted = [s["id"] for s in shots if s["status"] != "scouted"]
        if unscouted and not s_block:
            s_degr.append("shots not scouted yet: they run their fixed time slot and are flagged SHOT_UNSCOUTED: "
                          + ", ".join(unscouted))
        if prof is not None:
            for req_cap in path.data.get("requires", []):
                if not prof.has(req_cap):
                    if req_cap == "camera_path_player":
                        moving = [s["id"] for s in shots if s["camera"] == "moving"]
                        s_degr.append("no path player in the layer: moving shots hold their first keyframe and are "
                                      "flagged CAMERA_PATH_UNAVAILABLE: " + ", ".join(moving))
                    else:
                        s_degr.append(CAP_MESSAGES.get(req_cap, f"{req_cap} unavailable (flagged)"))
            launch_spec = prof.data.get("launch", {})
            uses_save = any("{save}" in str(v) for v in [*launch_spec.get("env", {}).values(), *launch_spec.get("set", {}).values()])
            if uses_save and sc.data.get("save"):
                if not (saves_root(req) / sc.data["save"]).is_dir():
                    s_block.append(f"frozen save {sc.data['save']!r} not found: set [saves] root (a folder holding "
                                   f"{sc.data['save']}/)")
            if "camera_pin" in path.data.get("requires", []) and prof.has("camera_pin"):
                if not req.camera_map or not Path(req.camera_map).is_file():
                    s_block.append("no camera map: set [camera] map to the local camera/clock address map for this game build")
        cache_dir = cache_root / sid
        spec = dict(prof.data.get("shader_cache", {})) if prof else {}
        marks = Path(expand(spec["warm_marks"], {"home": home})) if spec.get("warm_marks") and home else None
        state = classify(cache_dir if prof else None, spec, det.exe if det else None, resolved.settings,
                         label=f"<cache>/{sid}", marks_dir=marks)
        cache_states[sid] = state
        warmup_first = bool(req.warmup) and state["state"] != "warm"
        folder = run_folder_name(sid, preset.id, resolved.custom, now)
        lp = None
        if adapter and det.exe and game_exe and prof.launchable:
            run_dir = root / folder
            argv = req.generic_args if (prof.status == "generic" and req.generic_args) else None
            lp = adapter.launch_plan(resolved.settings, det.exe, game_exe, run_dir, cache_dir, run_dir / "data", home, argv)
            s_block += [f"setting {u}" for u in lp.mapping.unsupported]
            if lp.mapping.uncontrolled:
                s_degr.append("settings the layer cannot set, left at its own defaults (flagged SETTINGS_UNCONTROLLED): "
                              + ", ".join(lp.mapping.uncontrolled))
        scenarios.append({"id": sid, "path": path.id, "status": sc.data["status"], "run_folder": folder,
                          "fixed_length_s": path.data.get("fixed_length_s"),
                          "shots": [{k: s.get(k) for k in ("id", "area", "camera", "status")} for s in shots],
                          "warmup_first": warmup_first,
                          "warmup_run_folder": run_folder_name(sid, preset.id, resolved.custom, now, warmup=True) if warmup_first else None,
                          "shader_cache": state, "blockers": s_block, "degradations": s_degr,
                          "launch": None if lp is None else {"argv": lp.argv, "env": lp.env, "settings_file": lp.settings_file,
                                                             "files": lp.files, "applied": lp.mapping.applied,
                                                             "uncontrolled": lp.mapping.uncontrolled}})
    cache_banner = banner(cache_states)
    if cache_banner:
        warnings.append(cache_banner)
    return {
        "layer": None if det is None else {"profile": prof.id, "profile_status": prof.status, "score": det.score,
                                           "support": sup, "detection": det.record(),
                                           "exe": det.exe.name if det.exe else None, "version": det.version,
                                           "evidence": det.evidence, "alternatives": det.alternatives,
                                           "sources": prof.data.get("evidence", []),
                                           "capabilities": prof.capability_matrix()},
        "game_exe": game_exe.name if game_exe else None,
        "settings": {"base_preset": preset.ref(), "overrides": resolved.overrides, "custom": resolved.custom,
                     "resolved": resolved.settings},
        "output": {"root": str(root), "root_label": label},
        "scenarios": scenarios,
        "shader_cache_warning": cache_banner,
        "warmup": {"requested": req.warmup, "needed": [s for s, v in cache_states.items() if v["state"] != "warm"]},
        "blockers": blockers,
        "warnings": warnings,
        "ready": not blockers and all(not s["blockers"] for s in scenarios),
    }


def launch(plan: dict, confirmed: bool = False, req: RunRequest | None = None, cfg: dict | None = None,
           opts=None, progress=print) -> tuple[bool, str]:
    """The Run button and `launch --run` end here. Starts the game only with `[run] allow_launch = true`."""
    if not plan["ready"]:
        return False, "not ready: " + "; ".join(plan["blockers"] + [b for s in plan["scenarios"] for b in s["blockers"]])
    if plan["warmup"]["needed"] and plan["warmup"]["requested"] is None:
        return False, ("the shader cache is not warm for: " + ", ".join(plan["warmup"]["needed"])
                       + ": choose a warm-up pass first (--warmup) or proceed anyway (--no-warmup)")
    if not confirmed:
        return False, "not confirmed"
    if not (cfg or {}).get("run", {}).get("allow_launch"):
        return False, LAUNCH_OFF
    if req is None:
        return False, "no run request"
    from .engine import execute
    results = execute(req, plan, cfg, opts, progress=progress)
    measured = [r for r in results if not r.get("warmup_pass")]
    ok = bool(measured) and all(r["ok"] for r in measured)
    lines = [f"{Path(r['run_dir']).name}: {'ok' if r['ok'] else 'failed'}"
             + (f", {r['shots_valid']}/{r['shots_total']} shots valid" if r.get("shots_total") and not r.get("warmup_pass") else "")
             + (f" ({r['reason']})" if r.get("reason") else "") for r in results]
    return ok, "\n".join(lines) or "nothing ran"

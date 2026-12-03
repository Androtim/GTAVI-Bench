# SPDX-License-Identifier: GPL-3.0-or-later
"""The small launcher: pick the layer, the game, a preset, individual settings, scenarios and an
output folder; check; run. A tkinter window (`python -m gtavi_bench launcher`) and the same
choices as command-line flags (`python -m gtavi_bench launch ...`).

The last choices are remembered in a per-user file outside the repository:
%APPDATA%/gtavi-bench/launcher.json on Windows, ~/.config/gtavi-bench/launcher.json elsewhere,
or $GTAVI_BENCH_CONFIG_DIR/launcher.json when that variable is set.

In this milestone Run always refuses (see run.launch): nothing is ever started.
"""
from __future__ import annotations

import json
import os
import sys
from pathlib import Path

from .config import load_config
from .definitions import ROOT, load_scenario
from .appdirs import state_dir
from .run import DEFAULT_OUTPUT, RunRequest, launch, plan_run
from .settings import SETTINGS, parse_overrides

STATE_VERSION = 1
DEFAULT_STATE = {"version": STATE_VERSION, "layer": "", "game": "", "preset": "series-x-default", "overrides": {}, "profile": "",
                 "scenarios": ["standard"], "output": ""}


def config_dir() -> Path:
    return state_dir()


def load_state() -> dict:
    """Remembered choices; empty fields fall back to config.toml ([layer] path, [game] path, [output] root)."""
    f = config_dir() / "launcher.json"
    state = json.loads(json.dumps(DEFAULT_STATE))
    cfg = load_config()
    state.update(layer=cfg["layer"]["path"], game=cfg["game"]["path"], output=cfg["output"]["root"],
                 profile=cfg["layer"]["profile"])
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


def profiles() -> list[str]:
    from .layers import load_profiles
    return ["auto", *sorted({p.id for p in load_profiles().values() if p.status not in ("fallback",)})]


def request_from_state(state: dict, cfg: dict | None = None, warmup: bool | None = None) -> RunRequest:
    cfg = cfg or load_config()
    prof = state.get("profile") or ""
    return RunRequest(layer=state["layer"], game=state["game"], preset=state["preset"],
                      overrides=parse_overrides(state.get("overrides") or {}), scenarios=list(state["scenarios"]),
                      output=state.get("output") or "", game_exe_name=cfg["game"]["exe_name"], cache=cfg["cache"]["root"],
                      profile="" if prof == "auto" else prof, generic_args=list(cfg["layer"].get("generic_args") or []),
                      warmup=warmup, saves=cfg["saves"]["root"], camera_map=cfg["camera"]["map"])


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
        state["overrides"] = {**state.get("overrides", {}), **{k: str(v) for k, v in parse_overrides(args.set).items()}}
    if args.clear_settings:
        state["overrides"] = {}
    if args.scenario:
        state["scenarios"] = args.scenario
    if args.output is not None:
        state["output"] = args.output
    if getattr(args, "profile", None) is not None:
        state["profile"] = args.profile
    if not args.no_save:
        save_state(state)
    cfg = load_config()
    req = request_from_state(state, cfg, warmup=getattr(args, "warmup", None))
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
    """The launcher window. headless: build every widget in a withdrawn (never shown) root, then destroy
    it: the packaged exe's GUI smoke test. Nothing is saved and no dialog opens."""
    import tkinter as tk
    from tkinter import filedialog, messagebox, ttk

    state = load_state()
    root = tk.Tk()
    if headless:
        root.withdraw()          # before the first event loop pass: the window is never mapped
    root.title("GTAVI-Bench")
    frm = ttk.Frame(root, padding=10)
    frm.grid(sticky="nsew")
    v_layer, v_game = tk.StringVar(value=state["layer"]), tk.StringVar(value=state["game"])
    v_preset, v_output = tk.StringVar(value=state["preset"]), tk.StringVar(value=state["output"] or str(DEFAULT_OUTPUT))
    v_detected = tk.StringVar(value="")
    v_profile = tk.StringVar(value=state.get("profile") or "auto")
    v_banner = tk.StringVar(value="")
    row = 0

    def path_row(label, var, pick):
        nonlocal row
        ttk.Label(frm, text=label).grid(row=row, column=0, sticky="w")
        ttk.Entry(frm, textvariable=var, width=60).grid(row=row, column=1, sticky="we")
        ttk.Button(frm, text="Browse", command=pick).grid(row=row, column=2)
        row += 1

    def detect_now(*_):
        from .layers import detect
        p = v_layer.get().strip()
        if not p or not Path(p).exists():
            v_detected.set("no layer selected")
            return
        d = detect(Path(p))
        ver = d.version.get("commit", "")[:10] or d.version.get("package_version", "") or "version unknown"
        v_detected.set(f"{d.profile.title} [{d.profile.status}] - {ver} - {'; '.join(d.evidence)}")

    path_row("Compatibility layer", v_layer, lambda: (v_layer.set(filedialog.askdirectory() or v_layer.get()), detect_now()))
    ttk.Label(frm, textvariable=v_detected, foreground="gray").grid(row=row, column=1, sticky="w")
    row += 1
    ttk.Label(frm, text="Layer profile").grid(row=row, column=0, sticky="w")
    ttk.Combobox(frm, textvariable=v_profile, values=profiles(), state="readonly").grid(row=row, column=1, sticky="w")
    row += 1
    path_row("Game folder", v_game, lambda: v_game.set(filedialog.askdirectory() or v_game.get()))
    ttk.Label(frm, text="Preset").grid(row=row, column=0, sticky="w")
    ttk.Combobox(frm, textvariable=v_preset, values=presets(), state="readonly").grid(row=row, column=1, sticky="w")
    row += 1

    box = ttk.LabelFrame(frm, text="Settings (leave at 'preset' to keep the preset's value)", padding=5)
    box.grid(row=row, column=0, columnspan=3, sticky="we")
    row += 1
    setting_vars = {}
    for i, (key, (allowed, help_)) in enumerate(SETTINGS.items()):
        ttk.Label(box, text=key).grid(row=i, column=0, sticky="w")
        var = tk.StringVar(value=str(state["overrides"].get(key, "preset")))
        values = ["preset", *(allowed or ["0", "30", "60", "120"])]
        ttk.Combobox(box, textvariable=var, values=values, width=18).grid(row=i, column=1, sticky="w")
        ttk.Label(box, text=help_, foreground="gray").grid(row=i, column=2, sticky="w")
        setting_vars[key] = var

    sbox = ttk.LabelFrame(frm, text="Scenarios", padding=5)
    sbox.grid(row=row, column=0, columnspan=3, sticky="we")
    row += 1
    scen_vars = {}
    for i, (sid, status) in enumerate(scenarios()):
        var = tk.BooleanVar(value=sid in state["scenarios"])
        ttk.Checkbutton(sbox, text=sid + ("" if status == "ready" else f" ({status})"), variable=var).grid(row=0, column=i, padx=6)
        scen_vars[sid] = var
    path_row("Output folder", v_output, lambda: v_output.set(filedialog.askdirectory() or v_output.get()))

    def collect() -> dict:
        state.update(layer=v_layer.get().strip(), game=v_game.get().strip(), preset=v_preset.get(), profile=v_profile.get(),
                     overrides={k: v.get() for k, v in setting_vars.items() if v.get() not in ("", "preset")},
                     scenarios=[s for s, v in scen_vars.items() if v.get()],
                     output="" if v_output.get().strip() in ("", str(DEFAULT_OUTPUT)) else v_output.get().strip())
        if not headless:
            save_state(state)
        return state

    def check(warmup=None, quiet=False):
        try:
            plan = plan_run(request_from_state(collect(), warmup=warmup))
        except (ValueError, KeyError) as e:
            messagebox.showerror("gtavi-bench", str(e))
            return None
        v_banner.set(plan["shader_cache_warning"] or "")
        if quiet:
            return plan
        problems = plan["blockers"] + [f"{s['id']}: {b}" for s in plan["scenarios"] for b in s["blockers"]]
        notes = [f"{s['id']}: {d}" for s in plan["scenarios"] for d in s["degradations"]]
        messagebox.showinfo("gtavi-bench", ("Ready." if plan["ready"] else "Not ready:\n- " + "\n- ".join(problems))
                            + ("\n\nWill be flagged:\n- " + "\n- ".join(notes) if notes else "")
                            + ("\n\nCustom settings: " + ", ".join(f"{o['key']}={o['value']}" for o in plan["settings"]["overrides"])
                               if plan["settings"]["custom"] else ""))
        return plan

    def run():
        plan = check(quiet=True)
        if plan is None or not plan["ready"]:
            check()
            return
        if plan["warmup"]["needed"]:
            choice = messagebox.askyesnocancel(
                "gtavi-bench: shaders not warmed", plan["shader_cache_warning"]
                + "\n\nYes: run a warm-up pass first (its results are discarded)"
                + "\nNo: proceed anyway (the report is flagged)\nCancel: do not run", icon="warning")
            if choice is None:
                return
            plan = check(warmup=choice, quiet=True)
        if not messagebox.askyesno("gtavi-bench", "Start the benchmark now? The game will run in the background."):
            return
        import queue
        import threading
        cfg = load_config()
        req = request_from_state(collect(), cfg, warmup=plan["warmup"]["requested"])
        msgs: queue.Queue = queue.Queue()

        def work():   # the run takes minutes: off the window's thread; results come back through the queue
            ok, why = launch(plan, confirmed=True, req=req, cfg=cfg, progress=lambda m: msgs.put(("progress", m)))
            msgs.put(("done", why))

        def pump():
            try:
                while True:
                    kind, m = msgs.get_nowait()
                    v_banner.set(m if kind == "progress" else "")
                    if kind == "done":
                        messagebox.showinfo("gtavi-bench", m)
                        return
            except queue.Empty:
                root.after(500, pump)
        threading.Thread(target=work, name="benchmark-run", daemon=True).start()
        root.after(500, pump)

    def start_now():
        from .engine import request_manual_start
        done = request_manual_start()
        v_banner.set("Starting the test now (manual start; the report is flagged MANUAL_START)" if done
                     else "No test is waiting to start.")

    def open_output():
        p = Path(v_output.get().strip() or str(DEFAULT_OUTPUT))
        p.mkdir(parents=True, exist_ok=True)
        if sys.platform == "win32":
            os.startfile(str(p))     # opens Explorer on the results folder (the user's own click)

    def updates():
        from .update import check_for_update
        msg = check_for_update(load_config()["update"])
        hint = "\n\nInstall with: python -m gtavi_bench update" if msg["status"] == "available" else ""
        messagebox.showinfo("gtavi-bench updates", msg["message"] + hint)

    tk.Label(frm, textvariable=v_banner, fg="#a00000", justify="left", anchor="w", wraplength=700,
             font=("TkDefaultFont", 10, "bold")).grid(row=row, column=0, columnspan=3, sticky="we")
    row += 1
    btns = ttk.Frame(frm)
    btns.grid(row=row, column=0, columnspan=3, pady=8)
    ttk.Button(btns, text="Check", command=check).grid(row=0, column=0, padx=4)
    ttk.Button(btns, text="Run", command=run).grid(row=0, column=1, padx=4)
    ttk.Button(btns, text="Start test now", command=start_now).grid(row=0, column=2, padx=4)
    ttk.Button(btns, text="Open results folder", command=open_output).grid(row=0, column=3, padx=4)
    ttk.Button(btns, text="Check for updates", command=updates).grid(row=0, column=4, padx=4)
    detect_now()
    check(quiet=True)
    if headless:
        root.update_idletasks()
        n = len(frm.winfo_children())
        root.destroy()
        return 0 if n > 5 else 1
    if load_config()["update"].get("check_on_startup"):
        root.after(500, updates)
    root.protocol("WM_DELETE_WINDOW", lambda: (collect(), root.destroy()))
    root.mainloop()
    return 0

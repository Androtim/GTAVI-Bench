# SPDX-License-Identifier: GPL-3.0-or-later
"""Load presets, camera paths and scenarios from the repository (or another root)."""
from __future__ import annotations

import hashlib
import json
import tomllib
from dataclasses import dataclass
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SCHEMA_DIR = ROOT / "schema"

PRESET_SCHEMA = "gtavi-bench/preset/1.0.0"
SCENARIO_SCHEMA = "gtavi-bench/scenario/1.0.0"
PATH_SCHEMA = "gtavi-bench/camera-path/1.0.0"

SETTING_FIELDS = ("console_profile", "output_width", "output_height", "upscaler", "upscaler_mode", "framegen",
                  "framegen_type", "ray_tracing", "frame_cap_fps", "window_mode")
ALLOWED = {
    "console_profile": {"series-x", "series-s"},
    "upscaler": {"dlss", "title", "none", "fsr", "xess"},
    "upscaler_mode": {"dlaa", "quality", "balanced", "performance", "ultraperformance", "native", "ultraquality"},
    "framegen": {"off", "2x", "3x", "4x", "5x", "6x"},
    "framegen_type": {"auto", "dlss", "fsr", "fsr4"},
    "ray_tracing": {"off", "software", "hardware"},
    "window_mode": {"windowed", "borderless"},
}


@dataclass(frozen=True)
class Loaded:
    kind: str
    id: str
    version: str
    sha256: str
    file: Path
    data: dict

    def ref(self) -> dict:
        out = {"id": self.id, "version": self.version, "sha256": self.sha256}
        if "status" in self.data:
            out["status"] = self.data["status"]
        return out


def _read(path: Path) -> tuple[bytes, dict]:
    raw = path.read_bytes()
    data = tomllib.loads(raw.decode("utf-8")) if path.suffix == ".toml" else json.loads(raw)
    return raw, data


def _find(root: Path, folder: str, ident: str, suffix: str) -> Path:
    p = Path(ident)
    if p.suffix == suffix and p.is_file():
        return p
    p = root / folder / f"{ident}{suffix}"
    if not p.is_file() and root != ROOT:
        p = ROOT / folder / f"{ident}{suffix}"      # another definitions folder falls back to the repository's
    if not p.is_file():
        raise FileNotFoundError(f"no {folder[:-1]} named {ident!r} ({p})")
    return p


def base_preset_names() -> list[str]:
    """The base presets (the repository's presets/): locked, never shadowed by another folder."""
    return sorted(f.stem for f in (ROOT / "presets").glob("*.toml"))


def shadow_message(name: str, base: str) -> str:
    return (f'the local preset "{name}" has the name of the base preset "{base}"; base presets are locked and '
            f'cannot be replaced. Rename the file, or create a custom preset from "{base}" instead')


def load_preset(ident: str, root: Path = ROOT) -> Loaded:
    if root != ROOT and (root / "presets").is_dir():
        base = next((b for b in base_preset_names() if b.lower() == ident.lower()), None)
        local = next((f.stem for f in (root / "presets").glob("*.toml") if f.stem.lower() == ident.lower()), None)
        if base and local:
            raise ValueError(shadow_message(local, base))
    path = _find(root, "presets", ident, ".toml")
    raw, d = _read(path)
    problems = check_preset(d)
    if problems:
        raise ValueError(f"{path}: " + "; ".join(problems))
    return Loaded("preset", d["id"], d["version"], hashlib.sha256(raw).hexdigest(), path, d)


def check_preset(d: dict) -> list[str]:
    out = []
    if d.get("schema") != PRESET_SCHEMA:
        out.append(f"schema must be {PRESET_SCHEMA}")
    for k in ("id", "version", "title"):
        if not isinstance(d.get(k), str):
            out.append(f"missing {k}")
    s = d.get("settings", {})
    for k in SETTING_FIELDS:
        if k not in s:
            out.append(f"settings.{k} missing")
    for k, allowed in ALLOWED.items():
        if k in s and s[k] not in allowed:
            out.append(f"settings.{k}={s[k]!r} not in {sorted(allowed)}")
    for k in ("output_width", "output_height", "frame_cap_fps"):
        if k in s and (not isinstance(s[k], int) or s[k] < 0):
            out.append(f"settings.{k} must be a non-negative integer")
    return out


def load_path(ident: str, root: Path = ROOT) -> Loaded:
    path = _find(root, "paths", ident, ".json")
    raw, d = _read(path)
    errors = validate_against(d, "camera-path.schema.json")
    errors += check_path_semantics(d)
    if errors:
        raise ValueError(f"{path}: " + "; ".join(errors))
    return Loaded("path", d["id"], d["version"], hashlib.sha256(raw).hexdigest(), path, d)


def check_path_semantics(d: dict) -> list[str]:
    out = []
    poses = d.get("poses", {})
    ids = set()
    for seg in d.get("segments", []):
        if seg["id"] in ids:
            out.append(f"duplicate segment id {seg['id']}")
        ids.add(seg["id"])
        names = [seg["pose"]] if seg["kind"] == "hold" else [k["pose"] for k in seg.get("keyframes", [])]
        for n in names:
            if n not in poses:
                out.append(f"segment {seg['id']}: unknown pose {n!r}")
        if seg["kind"] == "move":
            ts = [k["t_s"] for k in seg["keyframes"]]
            if ts != sorted(ts) or ts[0] != 0 or abs(ts[-1] - seg["duration_s"]) > 1e-9:
                out.append(f"segment {seg['id']}: keyframes must run from 0 to duration_s in order")
    if d.get("status") == "scouted":
        for name, p in poses.items():
            if (p.get("position_m") is None or p.get("forward") is None) and not p.get("derive"):
                out.append(f"scouted path with an empty pose {name!r}")
    if any(s["kind"] == "move" for s in d.get("segments", [])) and "camera_path_player" not in d.get("requires", []):
        out.append("move segments need 'camera_path_player' in requires")
    out += check_shots(d)
    return out


MAX_FIXED_LENGTH_S = 300.0


def segment_poses(seg: dict) -> list[str]:
    return [seg["pose"]] if seg["kind"] == "hold" else [k["pose"] for k in seg.get("keyframes", [])]


def check_shots(d: dict) -> list[str]:
    """Shot paths (1.1.0): a fixed total length within MAX_FIXED_LENGTH_S, one measured window per shot,
    settles and the measure inside their shot, transitions unmeasured, scouted shots with real poses."""
    out = []
    segs, shots = d.get("segments", []), d.get("shots")
    total = sum(s["duration_s"] for s in segs) + d.get("timing", {}).get("settle_s", 0) + d.get("timing", {}).get("warmup_s", 0)
    if "fixed_length_s" in d:
        if abs(total - d["fixed_length_s"]) > 1e-6:
            out.append(f"fixed_length_s is {d['fixed_length_s']:g} but the timeline adds up to {total:g} s")
        if d["fixed_length_s"] > MAX_FIXED_LENGTH_S:
            out.append(f"fixed_length_s over {MAX_FIXED_LENGTH_S:g} s")
    if shots is None:
        return out
    if "fixed_length_s" not in d:
        out.append("a path with shots needs fixed_length_s")
    ids = [s["id"] for s in shots]
    if len(set(ids)) != len(ids):
        out.append("duplicate shot ids")
    # 0.6.0: the hero shot's still is the score card's background; one at most
    if sum(1 for s in shots if s.get("hero") is True) > 1:
        out.append("more than one hero shot")
    poses = d.get("poses", {})
    for shot in shots:
        mine = [s for s in segs if s.get("shot") == shot["id"]]
        measures = [s for s in mine if s.get("role") == "measure"]
        if len(measures) != 1:
            out.append(f"shot {shot['id']}: needs exactly one measure segment (has {len(measures)})")
            continue
        m = measures[0]
        if not m["measured"]:
            out.append(f"shot {shot['id']}: its measure segment is not measured")
        if (shot["camera"] == "static") != (m["kind"] == "hold"):
            out.append(f"shot {shot['id']}: camera {shot['camera']} but its measure segment is a {m['kind']}")
        if shot.get("category") == "streaming":
            # 0.6.0: a streaming shot is a fast camera run, so it moves
            if shot["camera"] != "moving":
                out.append(f"shot {shot['id']}: category streaming but camera {shot['camera']} (a streaming shot moves)")
        elif "category" in shot and shot["category"] != f"{shot['area']}-{shot['camera']}":
            out.append(f"shot {shot['id']}: category {shot['category']} but area {shot['area']} and camera {shot['camera']}")
        if shot["status"] == "scouted":
            for s in mine:
                for n in segment_poses(s):
                    p = poses.get(n, {})
                    if (p.get("position_m") is None or p.get("forward") is None) and not p.get("derive"):
                        out.append(f"scouted shot {shot['id']} uses the empty pose {n!r}")
    for s in segs:
        role = s.get("role")
        if role is None:
            out.append(f"segment {s['id']}: a path with shots needs a role on every segment")
        elif role == "transition":
            if s["measured"] or s.get("shot"):
                out.append(f"segment {s['id']}: a transition is unmeasured and belongs to no shot")
        else:
            if s.get("shot") not in ids:
                out.append(f"segment {s['id']}: unknown shot {s.get('shot')!r}")
            if (role == "measure") != bool(s["measured"]):
                out.append(f"segment {s['id']}: only measure segments are measured")
    return out


def path_shots(d: dict) -> list[dict]:
    """The path's shots; a path without them (1.0.0) has one implicit shot per measured segment."""
    if d.get("shots") is not None:
        return d["shots"]
    return [{"id": s["id"], "area": d.get("area") if d.get("area") in ("indoor", "outdoor") else "indoor",
             "camera": "static" if s["kind"] == "hold" else "moving",
             "status": "scouted" if d.get("status") == "scouted" else "unscouted", "implicit": True}
            for s in d.get("segments", []) if s["measured"]]


def load_scenario(ident: str, root: Path = ROOT) -> Loaded:
    path = _find(root, "scenarios", ident, ".toml")
    raw, d = _read(path)
    out = []
    if d.get("schema") != SCENARIO_SCHEMA:
        out.append(f"schema must be {SCENARIO_SCHEMA}")
    for k in ("id", "version", "title", "save", "path", "preset", "status"):
        if not isinstance(d.get(k), str):
            out.append(f"missing {k}")
    if out:
        raise ValueError(f"{path}: " + "; ".join(out))
    return Loaded("scenario", d["id"], d["version"], hashlib.sha256(raw).hexdigest(), path, d)


def validate_against(doc: dict, schema_name: str) -> list[str]:
    import jsonschema  # pinned in requirements.txt
    schema = json.loads((SCHEMA_DIR / schema_name).read_text(encoding="utf-8"))
    v = jsonschema.Draft202012Validator(schema)
    return [f"{'/'.join(map(str, e.absolute_path)) or '<root>'}: {e.message}"
            for e in sorted(v.iter_errors(doc), key=lambda e: list(map(str, e.absolute_path)))]


def plan(path: dict) -> list[dict]:
    """The path's timeline: settle, warm-up, then its segments, with planned [start, end) from t0."""
    t = 0.0
    out = []
    timing = path["timing"]
    first_pose = path["segments"][0].get("pose") or path["segments"][0]["keyframes"][0]["pose"]
    for sid, kind, dur in (("settle", "settle", timing["settle_s"]), ("warmup", "warmup", timing["warmup_s"])):
        if dur > 0:
            out.append({"id": sid, "kind": kind, "measured": False, "start": t, "end": t + dur, "pose": first_pose,
                        "keyframes": None, "shot": None, "role": "settle"})
            t += dur
    implicit = path.get("shots") is None
    for seg in path["segments"]:
        role = seg.get("role") or ("measure" if seg["measured"] else "settle")
        shot = seg.get("shot") or (seg["id"] if implicit and seg["measured"] else None)
        out.append({"id": seg["id"], "kind": seg["kind"], "measured": seg["measured"], "start": t,
                    "end": t + seg["duration_s"], "pose": seg.get("pose") or seg["keyframes"][0]["pose"],
                    "keyframes": seg.get("keyframes"), "shot": shot, "role": role})
        t += seg["duration_s"]
    return out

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

SETTING_FIELDS = ("console_profile", "output_width", "output_height", "upscaler", "upscaler_mode", "frame_generation",
                  "frame_generation_type", "ray_tracing", "frame_cap_fps", "window_mode")
ALLOWED = {
    "console_profile": {"series-x", "series-s"},
    "upscaler": {"dlss", "title", "none"},
    "upscaler_mode": {"dlaa", "quality", "balanced", "performance", "ultraperformance", "native"},
    "frame_generation": {"off", "2x", "3x", "4x", "5x", "6x"},
    "frame_generation_type": {"auto", "dlss", "fsr", "fsr4"},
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
    if not p.is_file():
        raise FileNotFoundError(f"no {folder[:-1]} named {ident!r} ({p})")
    return p


def load_preset(ident: str, root: Path = ROOT) -> Loaded:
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
            if p.get("position_m") is None or p.get("forward") is None:
                out.append(f"scouted path with an empty pose {name!r}")
        if any(s["kind"] == "move" for s in d.get("segments", [])) and "camera_path_player" not in d.get("requires", []):
            out.append("move segments need 'camera_path_player' in requires")
    return out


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
            out.append({"id": sid, "kind": kind, "measured": False, "start": t, "end": t + dur, "pose": first_pose})
            t += dur
    for seg in path["segments"]:
        out.append({"id": seg["id"], "kind": seg["kind"], "measured": seg["measured"], "start": t,
                    "end": t + seg["duration_s"], "pose": seg.get("pose")})
        t += seg["duration_s"]
    return out

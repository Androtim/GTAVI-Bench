# SPDX-License-Identifier: GPL-3.0-or-later
"""Abstract benchmark settings: a preset plus per-setting overrides.

The launcher and `--set key=value` change individual settings; the report records the base
preset (id, version, hash), every override (old and new value) and marks the run "custom" when
there is at least one.
"""
from __future__ import annotations

import hashlib
import json
from dataclasses import dataclass, field

# key -> (allowed values or None for "integer >= 0", help)
SETTINGS: dict[str, tuple[tuple[str, ...] | None, str]] = {
    "console_profile": (("series-x", "series-s"), "console profile the title runs as"),
    "output_resolution": (("1920x1080", "2560x1440", "3840x2160"), "presented picture, WIDTHxHEIGHT"),
    "upscaler": (("dlss", "title", "none", "fsr", "xess"), "dlss, the title's own path, none, or fsr / xess (a layer must offer them)"),
    "upscaler_mode": (("dlaa", "quality", "balanced", "performance", "ultraperformance", "native", "ultraquality"),
                      "upscaler quality mode (ultraquality: XeSS)"),
    "framegen": (("off", "2x", "3x", "4x", "5x", "6x"), "presented frames per rendered frame"),
    "framegen_type": (("auto", "dlss", "fsr", "fsr4"), "framegen implementation"),
    "ray_tracing": (("off", "software", "hardware"), "the title's ray tracing: off, software BVH builder, or hardware"),
    "frame_cap_fps": (None, "frame-rate cap, 0 = uncapped"),
    "window_mode": (("windowed", "borderless"), "window mode"),
}


@dataclass(frozen=True)
class Resolved:
    preset_id: str
    preset_version: str
    preset_sha256: str
    settings: dict                     # abstract settings in force (output_resolution as WxH)
    overrides: list = field(default_factory=list)   # [{"key", "preset_value", "value"}]

    @property
    def custom(self) -> bool:
        return bool(self.overrides)

    def as_preset_data(self) -> dict:
        """The resolved settings in a preset's shape (output_width/height), for older callers."""
        s = dict(self.settings)
        w, h = s.pop("output_resolution").split("x")
        return {"id": self.preset_id, "settings": {**s, "output_width": int(w), "output_height": int(h)}}


def from_preset(preset: dict) -> dict:
    s = dict(preset["settings"])
    w, h = s.pop("output_width"), s.pop("output_height")
    s["output_resolution"] = f"{w}x{h}"
    return {k: s[k] for k in SETTINGS if k in s}


def parse_value(key: str, raw) -> object:
    if key not in SETTINGS:
        raise ValueError(f"unknown setting {key!r} (known: {', '.join(SETTINGS)})")
    allowed, _ = SETTINGS[key]
    if allowed is None:
        try:
            v = int(raw)
        except (TypeError, ValueError):
            raise ValueError(f"{key} must be an integer >= 0, got {raw!r}") from None
        if v < 0:
            raise ValueError(f"{key} must be >= 0")
        return v
    v = str(raw).strip().lower()
    if v not in allowed:
        raise ValueError(f"{key}={raw!r} not one of {', '.join(allowed)}")
    return v


def parse_overrides(items: list[str] | dict | None) -> dict:
    """['key=value', ...] or {key: value} -> {key: parsed value}."""
    if not items:
        return {}
    pairs = items.items() if isinstance(items, dict) else (i.split("=", 1) if "=" in i else (i, None) for i in items)
    out = {}
    for k, v in pairs:
        k = k.strip()
        if v is None:
            raise ValueError(f"override {k!r} needs key=value")
        out[k] = parse_value(k, v)
    return out


def resolve(preset, overrides: dict | list | None = None) -> Resolved:
    """preset: a definitions.Loaded preset. Overrides equal to the preset's value are dropped."""
    base = from_preset(preset.data)
    eff = dict(base)
    rec = []
    for k, v in parse_overrides(overrides).items():
        if base.get(k) != v:
            rec.append({"key": k, "preset_value": base.get(k), "value": v})
        eff[k] = v
    return Resolved(preset.id, preset.version, preset.sha256, eff, rec)


def canonical_settings(settings: dict) -> str:
    """The canonical text of the effective settings (docs/DESIGN.md, "Presets")."""
    return json.dumps(settings, sort_keys=True, separators=(",", ":"), ensure_ascii=True)


def settings_hash(settings: dict) -> str:
    return hashlib.sha256(canonical_settings(settings).encode("ascii")).hexdigest()


def is_base(preset) -> bool:
    """A built-in base preset, byte for byte (definitions.Loaded)."""
    from . import definitions
    try:
        b = definitions.load_preset(preset.id)
    except (FileNotFoundError, ValueError):
        return False
    return b.sha256 == preset.sha256 and "based_on" not in preset.data


def preset_block(preset, resolved: Resolved) -> dict:
    """The report's run.preset additions: kind, name, settings_hash, and based_on for a custom preset.
    A base preset run with per-setting changes (older run folders) is reported as custom, based on it."""
    base = is_base(preset)
    custom = not base or resolved.custom
    out = {"kind": "custom" if custom else "base", "name": preset.id, "version": preset.version,
           "settings_hash": settings_hash(resolved.settings)}
    if custom:
        if base:
            out["based_on"] = {"name": preset.id, "version": preset.version, "settings_hash": settings_hash(from_preset(preset.data))}
        else:
            b = preset.data.get("based_on")
            out["based_on"] = {"name": b.get("name"), "version": b.get("version"), "settings_hash": b.get("settings_hash")} if b else None
    return out

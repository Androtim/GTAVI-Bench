# SPDX-License-Identifier: GPL-3.0-or-later
"""Compatibility-layer profiles (adapters/*.toml): detection, settings mapping, capabilities.

Detection only reads files in the folder the user points at (names, a few small text files, Git
metadata files). It never executes anything in that folder.
"""
from __future__ import annotations

import re
import tomllib
from dataclasses import dataclass, field
from pathlib import Path

from .definitions import ROOT

PROFILE_SCHEMA = "gtavi-bench/layer-profile/1.0.0"
CAPABILITY_KEYS = ("key_file_input", "live_settings", "camera_pin", "clock_pin", "weather_pin", "time_of_day",
                   "teleport", "camera_path_player", "frame_log", "frame_log_summary", "graceful_close",
                   "effective_settings_readback", "shader_compile_log")
# reference: checked against the layer in use; unverified: taken from the layer's documented interface,
# never run by this project; partial: drivable with gaps; stub: recognised, cannot launch yet;
# unsupported: recognised, cannot reach gameplay; generic: chosen by hand; fallback: nothing matched.
STATUSES = ("reference", "unverified", "partial", "stub", "unsupported", "generic", "fallback")
MIN_SCORE = 3


@dataclass(frozen=True)
class Profile:
    id: str
    version: str
    status: str
    title: str
    data: dict
    file: Path

    @property
    def capabilities(self) -> dict:
        return self.data.get("capabilities", {})

    def has(self, cap: str) -> bool:
        return bool(self.capabilities.get(cap))

    def supports_setting(self, key: str) -> bool:
        return key in self.capabilities.get("settings", [])

    @property
    def launchable(self) -> bool:
        return bool(self.data.get("launch", {}).get("supported"))

    def capability_matrix(self) -> dict:
        caps = self.capabilities
        return {"settings": list(caps.get("settings", [])),
                **{k: (caps.get(k) or None) for k in CAPABILITY_KEYS},
                "launch": self.launchable}


APPENDED = ("map", "constraint", "evidence")   # a variant's lists add to the family's; other values replace


def _merge(base: dict, over: dict) -> dict:
    out = dict(base)
    for k, v in over.items():
        if isinstance(v, dict) and isinstance(out.get(k), dict):
            out[k] = _merge(out[k], v)
        elif k in APPENDED and isinstance(v, list):
            out[k] = [*out.get(k, []), *v]
        else:
            out[k] = v
    return out


def _subst(obj, prefix: str):
    """Replace {P} (upper-case prefix) and {p} (lower-case) in every string of a profile."""
    if isinstance(obj, str):
        return obj.replace("{P}", prefix.upper()).replace("{p}", prefix.lower())
    if isinstance(obj, list):
        return [_subst(x, prefix) for x in obj]
    if isinstance(obj, dict):
        return {_subst(k, prefix): _subst(v, prefix) for k, v in obj.items()}
    return obj


def _expand_variants(d: dict) -> list[dict]:
    """A family file may list [[variant]] tables (renamed forks): each becomes its own profile,
    the family's tables merged with the variant's, and {P}/{p} replaced by the variant's prefix."""
    variants = d.get("variant")
    base = {k: v for k, v in d.items() if k != "variant"}
    if not variants:
        return [_subst(base, d.get("prefix", ""))]
    return [_subst(_merge(base, v), v.get("prefix", d.get("prefix", ""))) for v in variants]


def load_profiles(root: Path = ROOT) -> dict[str, Profile]:
    out = {}
    for f in sorted((root / "adapters").glob("*.toml")):
        raw = tomllib.loads(f.read_text(encoding="utf-8"))
        if raw.get("status") == "template":
            continue
        if raw.get("schema") != PROFILE_SCHEMA:
            raise ValueError(f"{f}: schema must be {PROFILE_SCHEMA}")
        for d in _expand_variants(raw):
            if d.get("status") not in STATUSES:
                raise ValueError(f"{f}: {d.get('id')}: status must be one of {', '.join(STATUSES)}")
            p = Profile(d["id"], d["version"], d["status"], d.get("title", d["id"]), d, f)
            for name in [p.id, *d.get("aliases", [])]:
                if name in out:
                    raise ValueError(f"{f}: profile id {name!r} defined twice")
                out[name] = p
    return out


def get_profile(name: str, root: Path = ROOT) -> Profile:
    profiles = load_profiles(root)
    if name not in profiles:
        raise KeyError(f"no layer profile {name!r} (known: {', '.join(sorted(profiles))})")
    return profiles[name]


# ---------------------------------------------------------------- detection

@dataclass
class Detection:
    profile: Profile
    score: int
    exe: Path | None
    version: dict = field(default_factory=dict)
    evidence: list = field(default_factory=list)
    alternatives: list = field(default_factory=list)   # equally scored profiles (pick one by hand if wrong)


def _find_exe(folder: Path, names: list[str], extra_dirs: list[str] = ()) -> Path | None:
    lower = {n.lower() for n in names}
    candidates = [folder, *(folder / d for d in extra_dirs), *(p for p in sorted(folder.glob("target/*/")) if p.is_dir())]
    candidates += [p for p in sorted(folder.glob("target/*/*/")) if p.is_dir() and p.name in ("release", "debug")]
    for d in candidates:
        try:
            for f in d.iterdir():
                if f.is_file() and f.name.lower() in lower:
                    return f
        except OSError:
            continue
    return None


def _git_version(folder: Path) -> dict:
    """Commit from .git files (HEAD -> ref file or packed-refs); no git process is started."""
    git = folder / ".git"
    if git.is_file():  # worktree: "gitdir: <path>"
        m = re.match(r"gitdir:\s*(.+)", git.read_text(encoding="utf-8", errors="replace").strip())
        git = (folder / m.group(1)).resolve() if m else git
    head = git / "HEAD"
    if not head.is_file():
        return {}
    text = head.read_text(encoding="utf-8", errors="replace").strip()
    if re.fullmatch(r"[0-9a-f]{40}", text):
        return {"commit": text, "ref": None}
    m = re.match(r"ref:\s*(\S+)", text)
    if not m:
        return {}
    ref = m.group(1)
    common = git
    cd = git / "commondir"
    if cd.is_file():
        common = (git / cd.read_text(encoding="utf-8").strip()).resolve()
    for base in (git, common):
        f = base / ref
        if f.is_file():
            return {"commit": f.read_text(encoding="utf-8").strip(), "ref": ref.rsplit("/", 1)[-1]}
    packed = common / "packed-refs"
    if packed.is_file():
        for line in packed.read_text(encoding="utf-8", errors="replace").splitlines():
            if line.endswith(" " + ref):
                return {"commit": line.split()[0], "ref": ref.rsplit("/", 1)[-1]}
    return {"commit": None, "ref": ref.rsplit("/", 1)[-1]}


def _cargo_version(folder: Path) -> str | None:
    for f in (folder / "Cargo.toml", *sorted(folder.glob("apps/*/Cargo.toml"))):
        if f.is_file():
            try:
                d = tomllib.loads(f.read_text(encoding="utf-8"))
            except tomllib.TOMLDecodeError:
                continue
            v = d.get("package", {}).get("version") or d.get("workspace", {}).get("package", {}).get("version")
            if isinstance(v, str):
                return v
    return None


def score(profile: Profile, folder: Path) -> tuple[int, Path | None, list[str]]:
    det = profile.data.get("detect", {})
    pts, ev = 0, []
    exe = _find_exe(folder, det.get("exe_names", []), det.get("exe_dirs", [])) if det.get("exe_names") else None
    if exe:
        pts += 3
        ev.append(f"executable {exe.name}")
    for crate in det.get("cargo_crates", []):
        if (folder / "crates" / crate / "Cargo.toml").is_file():
            pts += 1
            ev.append(f"crate {crate}")
    for rel in det.get("files", []):
        if (folder / rel).exists():
            pts += 1
            ev.append(f"has {rel}")
    for rel in det.get("absent_files", []):
        if (folder / rel).exists():
            pts -= 2
            ev.append(f"has {rel} (another lineage)")
    source_tree = (folder / "Cargo.toml").is_file() or (folder / "crates").is_dir()
    for rel in det.get("lacks", []) if source_tree else []:
        if not (folder / rel).exists():
            pts += 1
            ev.append(f"source tree without {rel}")
    for name, marker in det.get("text_markers", {}).items():
        f = folder / name
        try:
            if f.is_file() and f.stat().st_size < 4 << 20 and marker in f.read_text(encoding="utf-8", errors="replace"):
                pts += 1
                ev.append(f"{name} mentions {marker}")
        except OSError:
            continue
    return pts, exe, ev


def detect(path: Path, root: Path = ROOT) -> Detection:
    """Identify the layer family of a folder (or of an executable's folder)."""
    path = Path(path)
    folder = path.parent if path.is_file() else path
    seen, scored = set(), []
    for p in load_profiles(root).values():
        if p.id in seen or p.status in ("fallback", "generic"):
            continue
        seen.add(p.id)
        pts, exe, ev = score(p, folder)
        if path.is_file():
            exe = path if path.name.lower() in {n.lower() for n in p.data.get("detect", {}).get("exe_names", [])} else exe
        if pts >= MIN_SCORE:
            scored.append((pts, p.data.get("detect", {}).get("priority", 0), Detection(p, pts, exe, evidence=ev)))
    scored.sort(key=lambda x: (x[0], x[1]), reverse=True)
    best = scored[0][2] if scored else None
    if best is not None:
        best.alternatives = [s[2].profile.id for s in scored[1:] if s[0] == scored[0][0]]
    if best is None:
        best = Detection(get_profile("unknown", root), 0, path if path.is_file() else None,
                         evidence=["no profile matched"])
    # version: the folder's own repository, else the one above a build folder (target/<profile>/release)
    for d in (folder, *folder.parents[:3]):
        v = _git_version(d)
        if v:
            best.version = {**v, "source": "git"}
            break
    cv = _cargo_version(folder) or next((cv for d in folder.parents[:3] if (cv := _cargo_version(d))), None)
    if cv:
        best.version["package_version"] = cv
    return best


# ---------------------------------------------------------------- settings mapping

@dataclass
class Mapping:
    channels: dict = field(default_factory=lambda: {"menu": {}, "set": {}, "env": {}, "cli": {}})
    applied: dict = field(default_factory=dict)      # setting -> "channel:KEY=value" (or "none")
    unsupported: list = field(default_factory=list)  # "setting=value: why" (blocks the run)
    uncontrolled: list = field(default_factory=list) # settings the layer cannot set: left at its own default (flagged)


def _matches(when: dict, s: dict) -> bool:
    for k, v in (when or {}).items():
        if isinstance(v, list):
            if s.get(k) not in v:
                return False
        elif s.get(k) != v:
            return False
    return True


def map_settings(profile: Profile, settings: dict) -> Mapping:
    """Translate resolved abstract settings into the profile's channels; collect what it cannot do."""
    m = Mapping()
    for key, value in settings.items():
        if not profile.supports_setting(key):
            m.uncontrolled.append(key)
    for c in profile.data.get("constraint", []):
        if "forbid" in c:
            if _matches(c["forbid"], settings):
                m.unsupported.append(c.get("message", f"not offered: {c['forbid']}"))
        elif _matches(c.get("when"), settings) and not _matches(c.get("require"), settings):
            m.unsupported.append(c.get("message", f"constraint {c}"))
    covered = set()
    for rule in profile.data.get("map", []):
        if not _matches(rule.get("when"), settings):
            continue
        setting = rule["setting"]
        if not profile.supports_setting(setting):
            continue
        src = rule.get("from", setting)
        raw = settings.get(src)
        if "value" in rule:
            out = rule["value"]
        else:
            vals = rule.get("values", {})
            if str(raw) not in vals:
                m.unsupported.append(f"{src}={raw}: not offered by the {profile.id} layer")
                continue
            out = vals[str(raw)]
        covered.add(setting)
        ch = rule.get("channel", "none")
        if ch == "none":
            m.applied.setdefault(setting, "none")
            continue
        m.channels[ch][rule["key"]] = out
        prev = m.applied.get(setting)
        entry = f"{ch}:{rule['key']}={out}"
        m.applied[setting] = entry if prev is None else f"{prev}; {entry}"
    for key in settings:
        if profile.supports_setting(key) and key not in covered and not any(u.startswith(f"{key}=") for u in m.unsupported):
            m.unsupported.append(f"{key}={settings[key]}: no mapping rule matched")
    return m


def expand(template: str, values: dict) -> str:
    return re.sub(r"\{(\w+)\}", lambda mm: str(values.get(mm.group(1), mm.group(0))), template)

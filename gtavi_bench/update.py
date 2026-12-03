# SPDX-License-Identifier: GPL-3.0-or-later
"""Self-update from GitHub Releases. Off unless [update] repo is set in config.toml.

Release format (see docs/DESIGN.md, "Updates"):
  - tag `v<semver>` (for example v0.2.0 or v0.3.0-rc.1);
  - asset `GTAVI-Bench.exe`: the packaged tool (one file), used by the exe;
  - asset `gtavi-bench-<semver>.zip` holding one top folder `gtavi-bench-<semver>/` with the tool,
    used by source copies;
  - asset `SHA256SUMS` with lines `<sha256 hex>  <asset name>` (sha256sum format).

The packaged exe replaces itself: the new exe is downloaded beside it, verified, the running exe
is renamed to `GTAVI-Bench.exe.old` (Windows allows renaming a running program), the new one takes
its name, and the user is asked to restart; the `.old` file is deleted at the next start.

Nothing is installed silently: `check` only reports; `install` shows the version and notes and
needs a yes (`--yes` on the command line). The archive is downloaded to a temporary folder and
must match its SHA256SUMS line; a missing or mismatched checksum refuses the update. Files are
replaced in place; the user's config.toml, benchmark-output/, files the release does not ship
(user-added presets, paths, scenarios, adapters) and any .git folder are never touched. Every
replaced file is first copied to .update-backup/<stamp>-<old version>/; `rollback` restores the
newest backup. Unauthenticated, standard library only, no telemetry: the only requests are the
release query and the two asset downloads, to the configured repository.
"""
from __future__ import annotations

import hashlib
import json
import re
import shutil
import tempfile
import time
import urllib.request
import zipfile
from pathlib import Path, PurePosixPath
from typing import Callable

from . import __version__
from .definitions import ROOT

API = "https://api.github.com"
ASSET = "gtavi-bench-{version}.zip"
EXE_ASSET = "GTAVI-Bench.exe"
SUMS = "SHA256SUMS"
BACKUP_DIR = ".update-backup"
# Never written by an update, whatever the archive holds.
PROTECTED = {"config.toml", "benchmark-output", ".git", BACKUP_DIR, ".venv"}
# Tool-owned folders: replaced as a whole (stale modules removed). Other folders are merged.
OWNED_DIRS = {"gtavi_bench", "schema"}
_SEMVER = re.compile(r"^v?(\d+)\.(\d+)\.(\d+)(?:-([0-9A-Za-z.-]+))?(?:\+[0-9A-Za-z.-]+)?$")

Fetch = Callable[[str], bytes]


class UpdateError(Exception):
    pass


def parse_version(s: str) -> tuple:
    m = _SEMVER.match(s.strip())
    if not m:
        raise UpdateError(f"not a semantic version: {s!r}")
    pre = m.group(4)
    ids = tuple((0, int(p), "") if p.isdigit() else (1, 0, p) for p in pre.split(".")) if pre else ()
    # a release sorts after its prereleases
    return int(m.group(1)), int(m.group(2)), int(m.group(3)), 0 if pre else 1, ids


def is_newer(candidate: str, current: str) -> bool:
    return parse_version(candidate) > parse_version(current)


def http_fetch(url: str) -> bytes:  # pragma: no cover - network
    if not url.startswith("https://"):
        raise UpdateError(f"refusing a non-https URL: {url}")
    req = urllib.request.Request(url, headers={"Accept": "application/vnd.github+json", "User-Agent": "gtavi-bench-updater"})
    with urllib.request.urlopen(req, timeout=30) as r:
        return r.read()


def latest_release(repo: str, channel: str = "stable", fetch: Fetch = http_fetch) -> dict | None:
    if not re.fullmatch(r"[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+", repo or ""):
        raise UpdateError(f"[update] repo must be 'owner/name', got {repo!r}")
    if channel == "stable":
        rel = json.loads(fetch(f"{API}/repos/{repo}/releases/latest"))
        return rel if not rel.get("draft") and not rel.get("prerelease") else None
    if channel != "prerelease":
        raise UpdateError(f"[update] channel must be stable or prerelease, got {channel!r}")
    rels = [r for r in json.loads(fetch(f"{API}/repos/{repo}/releases?per_page=30")) if not r.get("draft")]
    rels = [r for r in rels if _SEMVER.match(r.get("tag_name", ""))]
    return max(rels, key=lambda r: parse_version(r["tag_name"]), default=None)


def check_for_update(cfg: dict, current: str = __version__, fetch: Fetch = http_fetch) -> dict:
    """{"status": disabled|current|available|error, "message", "release"?}. Never installs."""
    repo = (cfg or {}).get("repo", "")
    if not repo:
        return {"status": "disabled", "message": "Updates are off: set [update] repo = \"owner/name\" in config.toml to enable them."}
    try:
        rel = latest_release(repo, cfg.get("channel", "stable"), fetch)
    except (UpdateError, OSError, ValueError) as e:
        return {"status": "error", "message": f"Could not check for updates: {e}"}
    if rel is None:
        return {"status": "current", "message": f"No release found on the {cfg.get('channel', 'stable')} channel; you have {current}."}
    version = rel["tag_name"].lstrip("v")
    if not is_newer(version, current):
        return {"status": "current", "message": f"gtavi-bench {current} is up to date (latest {version})."}
    notes = (rel.get("body") or "").strip()
    return {"status": "available", "release": rel, "version": version,
            "message": f"gtavi-bench {version} is available (you have {current}).\n\n{notes[:2000]}"}


def _asset(rel: dict, name: str) -> dict:
    for a in rel.get("assets", []):
        if a.get("name") == name:
            return a
    raise UpdateError(f"the release has no {name} asset: refusing to update")


def verify(data: bytes, sums_text: str, name: str) -> str:
    want = None
    for line in sums_text.splitlines():
        parts = line.strip().split()
        if len(parts) == 2 and parts[1].lstrip("*") == name:
            want = parts[0].lower()
    if not want or not re.fullmatch(r"[0-9a-f]{64}", want):
        raise UpdateError(f"{SUMS} has no checksum for {name}: refusing to update")
    got = hashlib.sha256(data).hexdigest()
    if got != want:
        raise UpdateError(f"checksum mismatch for {name} (got {got}, expected {want}): refusing to update")
    return got


def _safe_members(z: zipfile.ZipFile, top: str) -> list[tuple[zipfile.ZipInfo, PurePosixPath]]:
    out = []
    for info in z.infolist():
        p = PurePosixPath(info.filename)
        if p.is_absolute() or ".." in p.parts or ":" in info.filename or "\\" in info.filename:
            raise UpdateError(f"unsafe path in the archive: {info.filename}")
        if not p.parts or p.parts[0] != top:
            raise UpdateError(f"archive entry outside {top}/: {info.filename}")
        rel = PurePosixPath(*p.parts[1:])
        if not rel.parts or info.is_dir():
            continue
        if rel.parts[0] in PROTECTED:
            continue  # never overwrite user data, even if a release ships it
        out.append((info, rel))
    return out


def install(zip_bytes: bytes, version: str, root: Path = ROOT, current: str = __version__, now: float | None = None) -> dict:
    """Unpack a verified archive over `root`, backing up every replaced or removed file."""
    root = Path(root)
    top = f"gtavi-bench-{version}"
    with tempfile.TemporaryDirectory(prefix="gtavi-bench-update-") as tmp:
        zpath = Path(tmp) / "release.zip"
        zpath.write_bytes(zip_bytes)
        with zipfile.ZipFile(zpath) as z:
            members = _safe_members(z, top)
            names = {str(rel) for _, rel in members}
            if "gtavi_bench/__init__.py" not in names:
                raise UpdateError("the archive does not contain gtavi_bench/__init__.py: not a gtavi-bench release")
            stage = Path(tmp) / "stage"
            for info, rel in members:
                dest = stage / rel
                dest.parent.mkdir(parents=True, exist_ok=True)
                with z.open(info) as src, open(dest, "wb") as dst:
                    shutil.copyfileobj(src, dst)
        stamp = time.strftime("%Y%m%d-%H%M%S", time.localtime(now if now is not None else time.time()))
        backup = root / BACKUP_DIR / f"{stamp}-{current}"
        replaced, removed, added = [], [], []
        # files to remove: tool-owned folders' files the new release no longer ships
        for d in OWNED_DIRS:
            for f in sorted((root / d).rglob("*")) if (root / d).is_dir() else []:
                rel = f.relative_to(root).as_posix()
                if f.is_file() and "__pycache__" not in f.parts and rel not in names:
                    removed.append(rel)
        for rel in sorted(names):
            (replaced if (root / rel).is_file() else added).append(rel)
        for rel in replaced + removed:
            b = backup / rel
            b.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(root / rel, b)
        (backup.parent).mkdir(parents=True, exist_ok=True)
        backup.mkdir(parents=True, exist_ok=True)
        (backup / "update.json").write_text(json.dumps({"from": current, "to": version, "replaced": replaced,
                                                        "removed": removed, "added": added}, indent=1), encoding="utf-8")
        for rel in sorted(names):
            dest = root / rel
            dest.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(stage / rel, dest)
        for rel in removed:
            (root / rel).unlink()
    return {"backup": backup, "replaced": replaced, "removed": removed, "added": added}


def rollback(root: Path = ROOT) -> dict:
    """Restore the newest backup: put back replaced and removed files, delete files the update added."""
    root = Path(root)
    backups = sorted(p for p in (root / BACKUP_DIR).glob("*") if (p / "update.json").is_file()) if (root / BACKUP_DIR).is_dir() else []
    if not backups:
        raise UpdateError("no update backup to roll back to")
    b = backups[-1]
    rec = json.loads((b / "update.json").read_text(encoding="utf-8"))
    for rel in rec["added"]:
        f = root / rel
        if f.is_file():
            f.unlink()
    for rel in rec["replaced"] + rec["removed"]:
        (root / rel).parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(b / rel, root / rel)
    b.rename(b.with_name(b.name + ".rolled-back"))
    return {"restored": rec["from"], "from": rec["to"], "backup": b}


def swap_exe(data: bytes, exe: Path) -> dict:
    """Put verified exe bytes in place of `exe` (which may be running): write `<exe>.new`, rename the
    current one to `<exe>.old`, rename the new one to `<exe>`. On any failure the current exe is put back."""
    exe = Path(exe)
    new, old = exe.with_name(exe.name + ".new"), exe.with_name(exe.name + ".old")
    new.write_bytes(data)
    if old.exists():
        old.unlink()
    exe.rename(old)
    try:
        new.rename(exe)
    except OSError:
        old.rename(exe)
        new.unlink(missing_ok=True)
        raise
    return {"exe": str(exe), "previous": str(old)}


def cleanup_old_exe(exe: Path) -> None:
    """At start: remove the previous exe left by an update (it was running then)."""
    old = Path(exe).with_name(Path(exe).name + ".old")
    try:
        old.unlink(missing_ok=True)
    except OSError:
        pass


def update_exe(cfg: dict, confirm: Callable[[str], bool], exe: Path, current: str = __version__,
               fetch: Fetch = http_fetch) -> str:
    info = check_for_update(cfg, current, fetch)
    if info["status"] != "available":
        return info["message"]
    if not confirm(info["message"] + "\n\nDownload and install it?"):
        return "Update cancelled; nothing changed."
    rel, version = info["release"], info["version"]
    exe_asset, sums_asset = _asset(rel, EXE_ASSET), _asset(rel, SUMS)
    sums = fetch(sums_asset["browser_download_url"]).decode("utf-8", errors="replace")
    data = fetch(exe_asset["browser_download_url"])
    verify(data, sums, EXE_ASSET)
    swap_exe(data, exe)
    return f"Updated {current} -> {version}. Close and start GTAVI-Bench again to use the new version."


def update(cfg: dict, confirm: Callable[[str], bool], root: Path = ROOT, current: str = __version__,
           fetch: Fetch = http_fetch, allow_git_checkout: bool = False) -> str:
    """Check, ask, download, verify, install. Returns a message; raises UpdateError on refusal."""
    from .appdirs import frozen
    if frozen() and Path(root) == ROOT:
        import sys
        return update_exe(cfg, confirm, Path(sys.executable), current, fetch)
    info = check_for_update(cfg, current, fetch)
    if info["status"] != "available":
        return info["message"]
    if (Path(root) / ".git").exists() and not allow_git_checkout:
        raise UpdateError("this copy is a Git checkout: update it with git instead (or pass --force)")
    if not confirm(info["message"] + "\n\nInstall it?"):
        return "Update cancelled; nothing changed."
    rel, version = info["release"], info["version"]
    name = ASSET.format(version=version)
    zip_asset, sums_asset = _asset(rel, name), _asset(rel, SUMS)
    sums = fetch(sums_asset["browser_download_url"]).decode("utf-8", errors="replace")
    data = fetch(zip_asset["browser_download_url"])
    verify(data, sums, name)
    res = install(data, version, root, current)
    return (f"Updated {current} -> {version}: {len(res['replaced'])} replaced, {len(res['added'])} added, "
            f"{len(res['removed'])} removed. Backup: {Path(res['backup']).relative_to(root).as_posix()} "
            f"(roll back with: python -m gtavi_bench update --rollback).")

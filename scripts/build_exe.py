# SPDX-License-Identifier: GPL-3.0-or-later
"""Build dist/GTAVI-Bench.exe with PyInstaller (run by scripts/build_exe.ps1 inside .venv-build).

One file, windowed; the definitions, schemas, the benchmark save, the self-test and the licence are
bundled inside; build-info.json records the version and the source commit."""
import hashlib
import json
import subprocess
import sys
import tomllib
from datetime import datetime, timezone
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent
DATA = ["presets", "paths", "scenarios", "adapters", "schema", "saves", "tests"]


def git(*args: str) -> str:
    try:
        return subprocess.run(["git", "-C", str(REPO), *args], capture_output=True, text=True, timeout=30).stdout.strip()
    except OSError:
        return ""


def main() -> int:
    build, dist = REPO / "build", REPO / "dist"
    build.mkdir(exist_ok=True)
    version = tomllib.loads((REPO / "pyproject.toml").read_text(encoding="utf-8"))["project"]["version"]
    info = {"version": version, "commit": git("rev-parse", "HEAD") or None, "dirty": bool(git("status", "--porcelain")),
            "built_utc": datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")}
    (build / "build-info.json").write_text(json.dumps(info), encoding="utf-8")
    args = ["--noconfirm", "--clean", "--onefile", "--windowed", "--name", "GTAVI-Bench",
            "--distpath", str(dist), "--workpath", str(build / "pyinstaller"), "--specpath", str(build),
            "--paths", str(REPO), "--collect-submodules", "gtavi_bench", "--collect-data", "jsonschema_specifications",
            "--add-data", f"{build / 'build-info.json'};.", "--add-data", f"{REPO / 'LICENSE'};.",
            "--add-data", f"{REPO / 'gtavi_bench' / 'ui' / 'web'};gtavi_bench/ui/web", "--collect-submodules", "webview",
            "--log-level", "WARN"]
    for d in DATA:
        args += ["--add-data", f"{REPO / d};{d}"]
    args.append(str(REPO / "packaging" / "entry.py"))
    import PyInstaller.__main__
    PyInstaller.__main__.run(args)
    exe = dist / "GTAVI-Bench.exe"
    h = hashlib.sha256(exe.read_bytes()).hexdigest()
    (dist / "SHA256SUMS").write_text(f"{h}  {exe.name}\n", encoding="ascii", newline="\n")
    print(f"built {exe} ({exe.stat().st_size} bytes)\nsha256 {h}\nsource {info['commit']}{' (dirty)' if info['dirty'] else ''}")
    return 0


if __name__ == "__main__":
    sys.exit(main())

# SPDX-License-Identifier: GPL-3.0-or-later
# Build dist\GTAVI-Bench.exe: one file, windowed, definitions and the benchmark save inside.
#   .\scripts\build_exe.ps1                 (Windows PowerShell 5.1 or 7)
# Uses a project-local virtual environment (.venv-build) with the pinned versions in
# requirements-build.txt; installs nothing globally. The build itself is scripts\build_exe.py.
param([string]$Python = "python")
$ErrorActionPreference = "Stop"
$repo = Split-Path -Parent $PSScriptRoot
$venv = Join-Path $repo ".venv-build"
$py = Join-Path $venv "Scripts\python.exe"
if (-not (Test-Path $py)) { & $Python -m venv $venv; if ($LASTEXITCODE) { throw "venv failed" } }
& $py -m pip install --disable-pip-version-check --quiet -r (Join-Path $repo "requirements-build.txt")
if ($LASTEXITCODE) { throw "pip install failed" }
& $py (Join-Path $repo "scripts\build_exe.py")
if ($LASTEXITCODE) { throw "build failed" }

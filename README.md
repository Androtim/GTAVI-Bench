# gtavi-bench

An offline, automated benchmark harness for a console game running on Windows under a
compatibility layer. It starts the game with a settings preset (a locked base preset, or a custom preset made from one),
runs one fixed benchmark of four camera shots (indoor and outdoor, each with a static and a
moving camera; 235 s in all), samples frame times, process memory, CPU, GPU and disk, and writes a
report that follows a versioned JSON schema, per shot and for the run, with a Markdown summary and
comparisons.

**Status:** the whole tool is implemented and tested offline, including the launch sequence,
which is tested end to end against a fake game process. It has not yet been validated against the
real game: only the indoor static shot is scouted, and the moving shots need a camera path player
in the layer. Run is refused until you set `[run] allow_launch = true` in `config.toml`. See
[docs/DESIGN.md](docs/DESIGN.md) and [docs/GAME-RUN-PLAN.md](docs/GAME-RUN-PLAN.md).

Offline use only. This tool has nothing to do with online play.

## For users

1. Download `GTAVI-Bench.exe` from the repository's **Releases** page. It is one file: nothing
   else is needed beside it.
2. Double-click it. The launcher opens.
3. Pick your compatibility layer's folder, your game folder and a preset, then **Run**.
   Base presets are locked so runs stay comparable; to change settings, open **Settings... >
   Presets** and **Create custom preset from ...** (or `GTAVI-Bench.exe preset create <name> --from
   series-x-default --set framegen=2x`). Custom presets are kept in
   `%LOCALAPPDATA%\GTAVI-Bench\app\presets\` and the report names the base preset they came from.
   (Running is off until you set `allow_launch = true` under `[run]` in your
   `%LOCALAPPDATA%\GTAVI-Bench\app\config.toml`; the launcher tells you when it is needed.)
4. Results go to `Documents\GTAVI-Bench\` (changeable in the launcher): one folder per run with
   `report.json` and `summary.md`. **Open results folder** opens it.

The benchmark save is built in; the tool copies it into each run and never touches your own saves.
Your settings, remembered choices and caches live in `%LOCALAPPDATA%\GTAVI-Bench\app\` (moved there from `%LOCALAPPDATA%\GTAVI-Bench\` on first start).

**The exe is not signed.** Windows SmartScreen may say "Windows protected your PC": click
**More info**, then **Run anyway**. To check that your download is the released file, compare its
hash with the release's `SHA256SUMS` asset:

```
Get-FileHash .\GTAVI-Bench.exe -Algorithm SHA256
```

The hash printed must equal the line for `GTAVI-Bench.exe` in `SHA256SUMS`.

The same exe runs the command line: `GTAVI-Bench.exe selftest`, `GTAVI-Bench.exe validate report.json`,
`GTAVI-Bench.exe launch ...` (all commands below, without `python -m gtavi_bench`). It is a windowed
program, so the shell does not wait for it: in PowerShell use
`Start-Process -Wait -NoNewWindow .\GTAVI-Bench.exe selftest`, in cmd `start /wait GTAVI-Bench.exe selftest`.

## From source

### Requirements

- Windows 10/11 (the collectors use Windows APIs; the report tools run anywhere), Python 3.11+
- `pip install -r requirements.txt` (one dependency: `jsonschema`)
- Your own copy of the game and of a compatibility layer. None are included, and none are downloaded.

### Quick start

```
python -m gtavi_bench selftest                 # offline self-test: no game, no network
python -m gtavi_bench launcher                 # the launcher window
python -m gtavi_bench launch --layer <layer folder> --game <game folder> --preset series-x-default \
    --set frame_cap_fps=60 --output <folder>          # the same from the command line
python -m gtavi_bench detect <layer folder>    # which layer family, version, capability matrix
python -m gtavi_bench settings                 # the settings a custom preset can change
python -m gtavi_bench sysinfo                  # system specs (no names, hostnames or serials)
python -m gtavi_bench pretest --seconds 12     # host state before a test
python -m gtavi_bench report-from-run <run folder> --scenario standard -o report.json
python -m gtavi_bench validate report.json
python -m gtavi_bench summarize report.json
python -m gtavi_bench compare base.json candidate.json
python -m gtavi_bench update --check           # GitHub Releases, off until [update] repo is set
```

Copy `config.example.toml` to `config.toml` for machine-specific settings (it is git-ignored).
The launcher remembers its last choices in your user config folder, not in the repository.
Results go to `benchmark-output/` (git-ignored) unless you choose another folder: one timestamped
folder per run.

### Building the exe

`.\scripts\build_exe.ps1` builds `dist\GTAVI-Bench.exe` (PyInstaller, pinned in
`requirements-build.txt`, in a project-local `.venv-build`; nothing installed globally) and
`dist\SHA256SUMS`. A `v*` tag builds the same on GitHub Actions and attaches both to the release
(`.github/workflows/release.yml`).

## Layout

| Path | What |
|---|---|
| `presets/` | settings presets; the default is the Series X profile, 2560x1440, DLSS quality, no framegen |
| `paths/standard.json` | the four shots' camera path and fixed timeline (JSON, `schema/camera-path.schema.json`) |
| `scenarios/standard.toml` | the one scenario: path + preset + save + navigation + gates |
| `adapters/` | layer profiles: detection, launch, settings mapping, capability matrix, per family (data only) |
| `schema/report.schema.json` | the report schema, `gtavi-bench/report/1.5.0` (`report-1.4.schema.json` checks 1.1.0 to 1.4.0 reports) |
| `gtavi_bench/` | the tool |
| `tests/` | tests, a fake game process for the launch tests, a sanitised fixture from an earlier recorded run |

## Layer support

Profiles exist for the VIctory family (the reference) and its forks, renamed forks, the
Leonida/jaxe lineage, a generic profile for anything else, and recognised-but-unsupported layers.
Profiles other than the reference are taken from each layer's documented interface and are
marked `unverified` or `partial`. Profiles contain interface names and formats only, no code from
those projects. See "Layer profiles" in [docs/DESIGN.md](docs/DESIGN.md).

## Licence

GPL-3.0-or-later. This program is free software: you can redistribute it and/or modify it under
the terms of the GNU General Public License as published by the Free Software Foundation, either
version 3 of the License, or (at your option) any later version. It is distributed WITHOUT ANY
WARRANTY; see [LICENSE](LICENSE) for the full text.

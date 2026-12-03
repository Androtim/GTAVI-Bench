# gtavi-bench

An offline, automated benchmark harness for a console game running on Windows under a
compatibility layer. It starts the game with a settings preset (plus any individual changes),
holds or moves the camera along a fixed path for exact durations (indoor, outdoor, busy area,
empty area), samples frame times, process memory, CPU, GPU and disk, and writes a report that
follows a versioned JSON schema, with a Markdown summary and comparisons.

**Status: first milestone, offline tooling only.** Definitions, the report schema and builder,
validation, summaries, comparisons, the launcher (window and command line), layer detection and
profiles, run planning, system specs, host-state sampling, the shader-cache check and the updater
work and are tested. **Launching is not implemented yet**: the Run button and `launch --run`
plan the run and refuse to start anything. See [docs/DESIGN.md](docs/DESIGN.md) and
[docs/GAME-RUN-PLAN.md](docs/GAME-RUN-PLAN.md).

Offline use only. This tool has nothing to do with online play.

## Requirements

- Windows 10/11 (the collectors use Windows APIs; the report tools run anywhere), Python 3.11+
- `pip install -r requirements.txt` (one dependency: `jsonschema`)
- Your own copy of the game and of a compatibility layer. None are included, and none are downloaded.

## Quick start

```
python -m gtavi_bench selftest                 # offline self-test: no game, no network
python -m gtavi_bench launcher                 # the launcher window
python -m gtavi_bench launch --layer <layer folder> --game <game folder> --preset series-x-default \
    --set frame_cap_fps=60 --scenario indoor --output <folder>          # the same from the command line
python -m gtavi_bench detect <layer folder>    # which layer family, version, capability matrix
python -m gtavi_bench settings                 # the settings --set accepts
python -m gtavi_bench sysinfo                  # system specs (no names, hostnames or serials)
python -m gtavi_bench pretest --seconds 12     # host state before a test
python -m gtavi_bench report-from-run <run folder> --scenario indoor -o report.json
python -m gtavi_bench validate report.json
python -m gtavi_bench summarize report.json
python -m gtavi_bench compare base.json candidate.json
python -m gtavi_bench update --check           # GitHub Releases, off until [update] repo is set
```

Copy `config.example.toml` to `config.toml` for machine-specific settings (it is git-ignored).
The launcher remembers its last choices in your user config folder, not in the repository.
Results go to `benchmark-output/` (git-ignored) unless you choose another folder: one timestamped
folder per run.

## Layout

| Path | What |
|---|---|
| `presets/` | settings presets; the default is the Series X profile, 2560x1440, DLSS quality, no frame generation |
| `paths/` | camera paths (JSON, `schema/camera-path.schema.json`); only the indoor path is scouted |
| `scenarios/` | scenario = path + preset + save + gates |
| `adapters/` | layer profiles: detection, launch, settings mapping, capability matrix, per family (data only) |
| `schema/report.schema.json` | the report schema, `gtavi-bench/report/1.0.0` |
| `gtavi_bench/` | the tool |
| `tests/` | tests and a sanitised fixture from an earlier recorded run |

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

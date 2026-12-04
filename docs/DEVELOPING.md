# Developing GTAVI-Bench

The released program is a Rust and Tauri app (`crates/`, `app/`). The Python tool in `gtavi_bench/`
is the original prototype; it still runs, and its tests guard the definitions and the report format.

## Building the exe

Needs stable Rust and a Windows machine.

```
cargo test --workspace --release
.\scripts\build-release.ps1 [-Jobs 4]
```

`build-release.ps1` builds `dist\GTAVI-Bench.exe` and `dist\SHA256SUMS` with the build machine's
paths remapped out of the binary, then fails if any such path is still inside it. It also checks
that the exe reports the version in `Cargo.toml`. A `v*` tag does the same on GitHub Actions and
makes a draft release. See [scripts/release-checklist.md](../scripts/release-checklist.md).

The version lives in one place: `[workspace.package] version` in `Cargo.toml`. Every crate and the
Tauri config read it.

The old PyInstaller build (`scripts/build_exe.ps1`) is kept for the Python prototype only.

## Python prototype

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

### Building the prototype exe

`scripts/build_exe.ps1` builds the Python prototype's `dist\GTAVI-Bench.exe` (PyInstaller, pinned in
`requirements-build.txt`, in a project-local `.venv-build`). It is not the released program.

## Layout

| Path | What |
|---|---|
| `presets/` | settings presets; the default is the Series X profile, 2560x1440, DLSS quality, no framegen |
| `paths/standard.json` | the 10 shots' camera path and fixed 253 s timeline (JSON, `schema/camera-path.schema.json`) |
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
those projects. See "Layer profiles" in [DESIGN.md](DESIGN.md).

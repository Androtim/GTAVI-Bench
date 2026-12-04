<p align="center"><img src="docs/media/darner-run.gif" alt="A full GTAVI-Bench run (16 shots) on the Darner layer, 20x speed" width="560"></p>

# GTAVI-Bench

GTAVI-Bench is an offline benchmark for compatibility layers that run the Xbox Series build of
GTA VI on Windows. It starts the game with a settings preset, films 16 camera shots in the same
house and street every time, and writes a report with frame times, memory use and a video. Two
runs of the same preset can then be compared fairly.

The program contains no game files and does not download any. You bring your own copy of the
game and your own compatibility layer. It has nothing to do with online play.

## What you need

- Windows 10 or 11, 64-bit.
- Microsoft Edge WebView2 Runtime. It is already part of Windows 11 and of current Windows 10.
- Your own copy of the game and a compatibility layer to test.
- A GPU that the layer supports. Optional: `nvidia-smi` (it comes with the NVIDIA driver) for GPU
  counters, and your own PresentMon for frame generation counts.

## Quick start

1. Download `GTAVI-Bench.exe` from the **Releases** page. It is one file. Nothing else is needed.
2. Double-click it. The launcher opens.
3. Set these, top to bottom:
   - **Compat layer**: the layer's folder or its `.exe`. A coloured label tells you whether the
     layer is recognised and supported.
   - **Game folder**: the folder that holds `game_scarlett_master.exe`.
   - **Preset**: the settings the run uses. The built-in presets are locked, so runs stay
     comparable. To change a setting, press **Change...**, then make a custom preset from a locked
     one. Reports name the preset it came from.
   - **Results folder**: where reports go. The default is shown in the box.
   - **Show overlay on the game**: a small panel on the game with the shot, the time left and live
     numbers. It is on by default.
   - **Record a video of the game window**: saves a recording of the game window as `video.mp4` in
     the run's folder, with a still picture of each shot. It is on by default.
4. Press **Run**. Do not touch the keyboard or mouse while it runs. The tool sends the one key press
   the title screen needs, and nothing else.

Starting the game is off until you allow it once. If **Run** says launching is off, open
`%LOCALAPPDATA%\GTAVI-Bench\app\config.toml`, and under `[run]` set `allow_launch = true`.

The benchmark save is built in. The tool copies it into each run. It never touches your own saves.

## What a run does

1. It checks the machine (free memory, other heavy programs) and closes only the programs you
   listed in `close_apps` in the config. The list is empty by default.
2. It starts the game through the layer in the background, muted, and presses the button on the
   title screen once.
3. When the world has loaded, it plays the benchmark: **16 shots**, 226 seconds in all. There are
   indoor and outdoor shots, still and moving ones, with the time of day fixed at noon. Each shot
   is measured for 12 seconds after a short settling time. Loading takes as long as the game takes
   to load. The benchmark itself takes about 4 minutes.
4. It closes the game, builds the report and prints where it is.

The player never moves. Only the camera does.

## Where the results go

Each run gets its own folder under `Documents\GTAVI-Bench` (or the folder you chose). **Open
results folder** in the launcher opens it. A run folder holds:

- `report.json`: every number, in a documented format (`schema/report.schema.json`).
- `summary.md`: the same in plain text. Open it in any editor. It has
  a category table (indoor static, indoor moving, outdoor static, outdoor moving, and the whole
  run) with shots, valid shots, measured seconds, frames, median, p95, p99, fps, 1% low and the
  count of 50 ms and 100 ms hitches, then one row per shot.
- When **Record a video of the game window** was on:
  - `video.mp4`: the game window, H.264.
  - `video-markers.json`: where each shot starts and ends in the video, so you can jump to it.
  - `stills\<shot-id>.jpg`: one picture per shot.
  - `stills\contact.jpg`: all the pictures on one sheet.
- The raw logs the report was built from.

## Reading the report

- **Validity** comes first. A report is valid when nothing invalidated it. A flag such as
  `HOST_LOAD` (the PC was busy) or `SHADER_CACHE_NOT_WARM` explains why a result may be off. An
  invalid shot is marked, and the other shots still count.
- **Frame times** are given per shot and for the whole run: median, 1% and 0.1% lows, percentiles
  and how many frames took 50, 100, 250 and 1000 ms or more. Stutter is counted separately.
- **Memory** is the game's own process (private commit, working set), with the layer counted in it.
  Machine-wide numbers are listed apart as context and never as the game's use.
- **Compare two runs** with `GTAVI-Bench.exe compare base\report.json candidate\report.json`. It
  prints a per-shot table and warns when the difference is within normal noise.

## Windows warns about the exe

The exe is not signed. Windows SmartScreen may say "Windows protected your PC". Click
**More info**, then **Run anyway**.

To check that your download is the released file, compare its hash with the line for
`GTAVI-Bench.exe` in the release's `SHA256SUMS` file:

```
Get-FileHash .\GTAVI-Bench.exe -Algorithm SHA256
```

## Updates

**Check for updates** in the launcher asks GitHub for the newest release. If you say yes, it
downloads `GTAVI-Bench.exe`, checks it against `SHA256SUMS`, starts it once to make sure it runs,
and only then replaces the old file (kept as `GTAVI-Bench.exe.old` until the next start). Nothing
is installed without your answer.

## Privacy

Nothing is uploaded. The tool has no accounts and no telemetry. The only network use is the
update check, and it talks to GitHub only. Reports hold no user name and no computer name. Check a
report before you share it anyway.

## Command line

The same exe runs commands: `GTAVI-Bench.exe selftest`, `validate report.json`,
`summarize report.json`, `compare a.json b.json`, `detect <layer folder>`, and more (`--help`).
It is a windowed program, so a shell does not wait for it. In PowerShell use
`Start-Process -Wait -NoNewWindow .\GTAVI-Bench.exe selftest`. In cmd use
`start /wait GTAVI-Bench.exe selftest`.

## For developers

Building from source, the project layout and the layer profiles are in
[docs/DEVELOPING.md](docs/DEVELOPING.md). The design is in [docs/DESIGN.md](docs/DESIGN.md). To make
a release, follow [scripts/release-checklist.md](scripts/release-checklist.md). Changes are listed
in [CHANGELOG.md](CHANGELOG.md).

## Licence

GPL-3.0-or-later. This program is free software: you can redistribute it and/or modify it under
the terms of the GNU General Public License as published by the Free Software Foundation, either
version 3 of the License, or (at your option) any later version. It is distributed WITHOUT ANY
WARRANTY; see [LICENSE](LICENSE) for the full text.

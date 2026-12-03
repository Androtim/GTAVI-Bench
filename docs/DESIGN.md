# gtavi-bench design

gtavi-bench measures a console game running on Windows under a compatibility layer, offline,
without a person at the keyboard: it starts the game with a named settings preset, loads a frozen
save, holds or moves the camera along a fixed path for exact durations, records frame times,
process memory, CPU and a video, closes the game, and writes a report that follows a versioned
JSON schema.

Status of this milestone: the definitions (presets, paths, scenarios), the report schema, the
report builder, validation, summaries, comparisons and the sanitiser work offline and are
tested. The launch sequence below is designed but **not implemented**: `run` prints the launch
plan and refuses to start anything.

## Pieces

```
config.toml ──┐   (machine-specific: exe paths, saves, run and cache folders; never committed)
presets/*.toml ─┤
paths/*.json ───┼──► run (planned) ──► layer adapter ──► layer process (game inside)
scenarios/*.toml┘        │                 │  launch env + settings file, key-file input,
                         │                 │  camera/clock pin, per-frame log
                         │                 ▼
                         │           run folder: run.json, frames.csv, markers.jsonl, procmem.csv,
                         │           gpumem.csv, host.csv, events.jsonl, video.mp4
                         ▼
               report-from-run ──► report.json (schema/report.schema.json) ──► validate / summarize / compare
```

| Module | Role |
|---|---|
| `gtavi_bench/definitions.py` | load and check presets, camera paths (JSON Schema + semantic checks) and scenarios; build a path's timeline |
| `gtavi_bench/adapter.py` | the layer adapter interface and the kilo-nvidia adapter (preset to settings file and switches, effective settings read back) |
| `gtavi_bench/runfolder.py` | read a recorded run folder (this harness's layout, or the earlier in-house layout) into one structure |
| `gtavi_bench/stats.py` | frame-time metrics with fixed definitions |
| `gtavi_bench/report.py` | segment the run along the path, compute statistics, raise validity flags, assemble the report |
| `gtavi_bench/validate.py` | schema plus semantic validation |
| `gtavi_bench/summarize.py`, `compare.py` | Markdown summary of one report; per-segment comparison of two |
| `gtavi_bench/sanitize.py` | copy a recorded run without paths, machine names or other processes' names |
| `gtavi_bench/run.py` | run planner; launching refused in this milestone |

## Run sequence (planned)

Every step writes an event with a wall-clock (`time.time()`) and a monotonic (`time.perf_counter_ns()`) stamp to `events.jsonl`.

1. **Config and definitions.** Load `config.toml`, the scenario, its path and the preset (or `--preset`). Refuse an unscouted path, a path whose `requires` the adapter does not cover, or a config without `[run] allow_launch = true`.
2. **Preflight gates** (scenario `[gates]`), all recorded in the run folder:
   - no other process of the layer is running (the harness never attaches to or stops a process it did not start);
   - the game exe's SHA-256 matches the config (when set) and the layer exe is hashed into `run.json`;
   - free physical memory and commit headroom above the scenario's floors;
   - disk quiet: the run and cache volumes under 10 % busy for `disk_quiet_s` seconds;
   - host CPU under `max_host_cpu_pct` over the same window;
   - optional: close the processes listed in `[run] close_apps` (gently, then forced), before the gates.
3. **Run folder.** `<runs>/<stamp>-<scenario>-<preset>/` with a copy of the frozen save (`data/`), an empty key file, an empty live-settings file, the preset's settings-menu file in the run's own layer home, and `run.json` with every input's id, version and SHA-256.
4. **Launch** through the adapter: no console window, stdin closed (the layer then skips interactive download questions), first window shown without activation and sent to the bottom of the Z-order, game audio muted for the process. The harness records the PID; that PID is the memory scope.
5. **Load and navigate.** Read the layer's log for the phase (menu, movie, loading, world: at least 1,000 draws a frame for 15 s). One confirm press at the first title screen, then the save loads into the world. Input goes through the key file, which the layer polls with or without focus. Timeouts: window (240 s), world (600 s).
6. **Pin.** After `world_entry_to_pin_s`, the adapter pins the camera at the first segment's pose and pauses the game clock. This instant is **path t0**; a `t0` marker is written.
7. **Settle and warm-up.** `settle_s` then `warmup_s` at the first pose, unmeasured (streaming, shader and pipeline caches).
8. **Segments.** Each segment starts at its planned time from t0 (`segment-start` marker), holds its pose or plays its keyframes, and ends at its planned end. No switch may change inside a measured segment.
9. **Close.** Restore the camera and clock, post a window close request to the game's own window (no input, no focus change), wait up to `close_graceful_s` for the process to exit (the layer saves its pipeline cache on a graceful exit), then stop it forcibly and record `graceful: false`. Unmute.
10. **Report.** `report-from-run` on the run folder; the report is validated before it is written.

## The layer adapter boundary

The harness talks to a compatibility layer only through `LayerAdapter` (`gtavi_bench/adapter.py`):

| Capability | What the harness needs | kilo-nvidia today |
|---|---|---|
| Launch | command line, environment, settings file for a preset | `victory.exe play <game> --set NAME=VALUE ...`; the preset becomes a settings-menu file in a per-run `VICTORY_HOME` (the layer applies that file over its command line, so a private home keeps the user's own menu choices out of the run); `VICTORY_CACHE_DIR` and `VICTORY_DATA_DIR` point at the run's cache and save copy |
| Input without focus | a file the layer polls | `VICTORY_KEYS_FILE`: lines `<key> [<hold s> [<after s>]]`, read every 50 ms, delivered as keyboard keys and as the first pad's buttons |
| Live settings and markers | change a switch while running | `VICTORY_LIVE_FILE`, read every 100 ms; the layer logs a stretch line at each change |
| Camera pin | hold the rendered camera at a pose | external: the title's per-frame camera publish is patched out in memory (process suspended for each write) and the pose written into the camera frame; build-specific addresses come from a local map file, not from this repository |
| Clock pin | pause time of day | external: the title's clock-pause flag, set while pinned |
| Weather pin | fixed weather | not available |
| Camera path player | frame-synchronous keyframed moves | **not available**: an external writer cannot update the pose once per frame; needs a small player inside the layer that reads the path and writes the pose at present time |
| Per-frame log | one line per present | `VICTORY_BENCH_CSV=<file>`: `frame,elapsed_ms,frame_ms,draws` |
| Effective settings | what actually ran | the play log's first line lists every switch; the menu file; the presented window size |

Memory, CPU and recording do not depend on the layer: they read Windows counters for the PID and capture the game window.

### Clocks

- **Harness clock.** `time.perf_counter_ns()` (QueryPerformanceCounter on Windows) for every segment boundary; wall clock alongside it for cross-referencing logs.
- **Frame clock.** Frame times are intervals between consecutive presents, measured by the layer at present time. A frame belongs to the segment that contains its present timestamp (`a <= t < b`; a frame exactly on a boundary opens the later segment).
- **Alignment.** `frames.csv` counts `elapsed_ms` from the layer's own first present; `run.json` carries `clock.frames_epoch_origin_s`, the epoch of `elapsed_ms = 0`. Today the layer does not write a host-clock stamp, so the origin must be estimated (for example by matching per-second frame counts against the layer's UTC-stamped per-second log lines, about one frame of error). **Needed from the layer:** a QPC column in the per-frame CSV, which makes alignment exact. Until then, segment boundaries are good to about one frame.
- **Legacy runs** (earlier in-house layout) have only per-second summary lines stamped in UTC; boundaries are then whole lines (about 1 s) and the report says so (`frame_time_source.exact = false`).

### Determinism

- Frozen save copied into each run; the user's own saves are never read or written.
- Camera pinned at a recorded pose; camera readback at 4 Hz checks that it did not move (`max_abs_dev`).
- Game clock paused for the whole path; the paused time is reported. Weather is not pinned yet (paths that need it are not runnable).
- Settings come only from the preset's settings file and the adapter's switches; the effective settings are read back and compared (`PRESET_MISMATCH`).
- Caches: one cache folder per scenario on an SSD, either warm (reused) or restored from a snapshot; the report records which (planned field in `run.json`).
- Settle and warm-up before any measured segment; two identical holds in the indoor path expose drift within one run.

## Frame-time metrics (definitions `gtavi-bench/stats/1`)

Frame time is the interval between consecutive presents, in milliseconds.

| Field | Definition |
|---|---|
| `mean_ms` | sum of frame times / frames |
| `mean_fps` | 1000 * frames / sum of frame times |
| `median_ms`, `p1_ms` ... `p99_9_ms` | percentiles by linear interpolation between closest ranks (Hyndman and Fan type 7, numpy's default) |
| `low_1pct_fps`, `low_0_1pct_fps` | average frame rate over the slowest 1 % (0.1 %) of frames: k = ceil(n * share), at least 1; 1000 * k / (sum of the k longest frame times) |
| `hitches.ge_Xms` | frames with frame time >= X ms (X = 50, 100, 250, 1000), count and total time |
| `jitter_ms` | mean absolute difference between consecutive frame times |
| `stutter` (`stutter/1`) | a frame is a stutter when it is >= 2.0 times the median of the up to 30 frames before it **and** >= 8 ms above that median. Reported: count, per minute of measured time, and the stutters' summed excess as a share of the window |

From per-second summary lines (legacy runs), percentiles are reconstructed: each line's frames are spread along a piecewise-linear quantile function through its median, p95, p99 and longest frame. `median_ms`, `p95_ms`, `p99_ms`, `p99_9_ms`, `low_*` and `mean_*` are then approximate (`approximate_fields`); `min_ms`, `p1_ms`, `p5_ms`, `jitter_ms` and `stutter` are unavailable; `>= 50` and `>= 100` counts are exact but count frames strictly over the threshold; `>= 250` and `>= 1000` are lower bounds.

## Memory, CPU and host context

Reported per measured segment and for the run, for the exact game process (the game runs inside the layer's process, so it is labelled "combined game+layer"):

- private commit (Private Bytes), working set and private working set: median and peak, GiB;
- shared commit when measured;
- hard faults (count and rate) from the process's own counter, or `not_measured`; all page faults (soft and hard) separately as a churn signal only;
- paged-out bytes: always `not_measured`, never inferred from commit minus working set;
- GPU dedicated and shared usage for the process, separately (shared GPU memory is system RAM and may overlap the working set; never added);
- process CPU as % of all logical processors.

Machine-wide numbers (available memory, host CPU, disk busy, the layer's own memory-pressure messages) go in `host_context`, marked `secondary`: they are context, not the game's usage and never evidence of a saving.

## Validity flags

| Code | Severity | Raised when |
|---|---|---|
| `PATH_UNSCOUTED` | invalid | the path's poses are placeholders |
| `PRESET_MISMATCH` | invalid | effective settings differ from the preset |
| `CAMERA_NOT_PINNED`, `CAMERA_DRIFT` | invalid | the path needs a pin and none happened, or the camera moved |
| `SETTING_CHANGED_IN_SEGMENT` | invalid | a live switch changed inside a measured segment |
| `SEGMENT_INCOMPLETE` | invalid / warn | no frames in a measured segment / under 90 % covered |
| `WINDOW_MINIMIZED` | invalid | presents may be throttled |
| `CLOCK_NOT_PINNED` | warn | the game clock moved during a measured segment |
| `SEGMENT_TIMING_DEVIATION` | warn | a segment marker is more than 50 ms off its planned time |
| `FRAMES_MISSING` | warn | the layer's records stop for over 2 s inside a segment |
| `SAMPLES_DROPPED`, `MEMORY_NOT_SAMPLED` | warn | memory sample gaps over 3 intervals / no samples |
| `HOST_LOAD`, `DISK_ACTIVITY` | warn | host CPU median over 90 %, or a volume's busy median over 50 % in a segment |
| `LAYER_MEMORY_PRESSURE` | warn | the layer reported host memory pressure (it then limits streaming) |
| `UNGRACEFUL_EXIT` | warn | the game did not exit on the close request |
| `VIDEO_MISSING` | warn | no recording |
| `T0_FALLBACK` | warn | no pin event; t0 = world entry + the path's pin offset |
| `APPROXIMATE_FRAME_TIMES`, `LAYER_COMMIT_UNKNOWN`, `WINDOW_FOREGROUND` | info | as named |

A report is `valid` when no flag is `invalid`.

## Mechanisms carried over from the earlier in-house automation

Described, not copied; the earlier tooling stays where it is.

- **Launch:** a hash gate on the game exe, a run folder per launch, `play` started without a console and with stdin closed, window shown without activation and pushed to the back, audio muted per process and unmuted at the end, a refusal when another layer process runs.
- **Frozen saves:** a read-only snapshot of a save copied into each run and passed as the layer's data folder.
- **Input:** the layer's key file; key names limited to what the layer accepts.
- **Navigation:** phase from the layer's 5-second stats lines (draws per frame), one confirm press after the title first renders.
- **Camera and clock pin:** the in-memory patch of the camera publish with readback at 4 Hz into a CSV, restored at the end.
- **Live switches:** a settings file the layer re-reads; one-switch A/B screens in one launch (used here only between runs, never inside a measured segment).
- **Memory sampling:** a 1 Hz sampler with `GetProcessMemoryInfo` (working set, private working set, private commit, shared commit), the process's hard-fault count from the system process list, and host counters; GPU process memory from the "GPU Process Memory" performance counters.
- **Closing:** a window close request to the process's own top-level window, up to 90 s, then a forced stop.
- **Recording:** Windows Graphics Capture of the game window only, with time, phase and key presses burned in.

## Versioning

- Report schema: `gtavi-bench/report/<major.minor.patch>`; a field removal or meaning change is a major bump.
- Presets, paths and scenarios carry their own semantic versions; results are comparable only within the same major version and the report records each file's SHA-256.
- Metric definitions: `gtavi-bench/stats/<n>`.

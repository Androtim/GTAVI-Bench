# Port notes: Python prototype to Rust + Tauri

Handoff for the port of GTAVI-Bench from the Python prototype (`gtavi_bench/`, about 7,000 lines)
to Rust with a Tauri window. Read [DESIGN.md](DESIGN.md) alongside: it is the behavioural
specification. This file maps every Python module to what it does, lists the edge cases the port
must keep, collects every requirement received so far, and names the golden references.

State at handoff: master `e72e34e` plus this file. `python -m pytest -q`: 74 passed.
`python -m gtavi_bench selftest`: 60/60. `gui-selftest`: ok. The game has never been launched by the
tool: the launch sequence has only run against `tests/fakegame.py`.

## 1. Requirements received (all still apply)

Product:
- One scenario, `standard`: four shots (indoor static, indoor moving, outdoor static, outdoor moving), a
  fixed timeline of 235 s (at most 240 s). Camera-only shots: the player is never moved, outdoor shots
  sit near the spawn. No scripted input except **exactly one A press on the title screen**, 3 s after
  the title first renders. Optional bounded fallbacks (from the old in-house navigator): movie stuck
  60 s, then A every 10 s, at most 3; menu stuck 120 s, then A every 10 s, at most 6. Using them flags
  `MENU_RETRY_PRESSES` with the count (flag not implemented yet).
- Precise reports following a structured, versioned schema (`schema/report.schema.json`, 1.5.0: locked base and custom presets in `run.preset`, `framegen` names).
- Licence GPL-3.0-or-later. Unsigned exe: the README explains Get-FileHash and SmartScreen ("More
  info", "Run anyway"); the release workflow only has a commented signing placeholder.
- One self-contained exe, nothing next to it. User data in `%LOCALAPPDATA%\GTAVI-Bench` (config,
  launcher state, caches, logs); results by default in `Documents\GTAVI-Bench` (Known Folder API),
  shown in the window. The CLI is the same exe. `SHA256SUMS` is a release asset only.
- Run starts the game directly; the tool never closes a program it did not start.

Window (owner verdict on the tkinter version: "god ugly and also blurry"; on the profile list:
"layer profile should not be selectable"):
- Flat and clean, light/dark following Windows, Segoe UI Variable, 8 px radius controls, hairline
  borders, one primary button. Per-monitor DPI aware (window and overlay): nothing blurry.
- Main window, compact: Compat layer [path][Browse] with a status pill under it (green "Supported",
  amber "Partial", red "Unsupported" or "Source code, not a build", plus family, confidence and a
  Details link); Game folder [path][Browse]; Preset dropdown; one line summarising non-default settings
  with a "custom" badge; Results folder [path][Browse]; checkbox "Show overlay on the game" (on by
  default, remembered); bottom bar: "Check for updates" (left, quiet), "Settings..." and "Run"
  (primary, right). Title "GTAVI-Bench <version>".
- **No layer-profile dropdown anywhere.** The profile is always the detected one, shown read-only in
  the pill and Details. Developers only: hidden CLI flag `--force-profile` (not in the README's user
  section), report flag `PROFILE_FORCED`.
- Settings in a secondary view (sheet or tab). Presets tab (owner, 2026-12-03: "presets should be
  locked in not changeable, maybe creating a custom preset should be possible but dont allow
  changing base presets"): the preset list with a lock on base presets; a base preset's settings
  are read-only with "Create custom preset from ..."; a custom preset's settings, name and
  existence can be changed (see DESIGN.md, "Presets"). Advanced: warm-up behaviour (ask / warm up first / run anyway), readiness timeout, overlay
  hidden during measurement, sound at the end, PresentMon path, update channel and source.
- State-aware messages: nothing about a field until it is set. Empty form: "Pick your compat layer to
  start". Shader-cache banner only after a usable layer and a valid game folder, and only once the
  check ran. Inline messages next to their field, no wall of red. Run stays clickable and lists what is
  missing.
- Run view: the main area becomes the progress panel (phase, shot n/4 and name, progress bar, "test
  ends in mm:ss", live frame time, game-process private commit and working set, warnings), then the
  result with "Open results folder". At the end: flash the taskbar button (no focus steal), optional
  sound.
- Overlay on the game: click-through, top-most, no-activate layered window in a corner of the game
  window's client area; visible throughout by default (`overlay.hide_during_measurement = false`,
  provisional); report `run.overlay {enabled, visible_during_measurement}` and info flag
  `OVERLAY_VISIBLE_DURING_MEASUREMENT`; a validation mode `launch --overlay-check` (same static shot,
  overlay on vs off, delta with spread) to settle it. Not built yet.
- WebView2 missing: native message box with the runtime link and the CLI alternative (Tauri needs
  WebView2 too).

Layers:
- Robust detection from as many static clues as possible (section 3.4); never green on a file name
  alone; unknown forks inferred; low confidence or conflicting clues are amber; a recorded "verified
  against" list per profile gives "untested build" amber. The known hard cases: VIctory-xmem (red off
  Linux/AMD), ReVIctory and HITMAN-V7 (all three ship `victory.exe`), mandy (`leonida.exe`).
- Pointed at source code instead of a build: red "This is source code, not a build", with "Use <path>
  instead" (one click) when a built exe exists under `target\release`, `target\<profile>\`,
  `target\<triple>\<profile>\` or a CMake `build\`, else "build it first". Red too for helper and test
  binaries (`target\*\deps`, `build\`, examples), incomplete builds (profile `runtime_files` missing)
  and unrelated executables. The tool never builds anything.
- The tool owns per-layer preparation (owner: "the tool should import the save, not you"): save
  placement per family (`{P}_DATA_DIR`, `LEONIDA_DATA_DIR`), an isolated home and cache under the
  tool's data folder (e.g. `DARNER_HOME` must be set; `LOCALAPPDATA` redirected where the layer
  defaults to it), shader warm-up through the layer's headless command where known, shown as steps in
  the progress panel. Known commands (from the layers' own help text): Darner and longroad
  `<exe> preload <game folder>`; VIctory-derived env forks `victory shaders <game folder>` then
  `victory warm --used`; ReVIctory's launcher flow is Translate, then Warm Used (same two commands,
  plus `--progress`); VIctory-xmem `victory shaders <game>\shaders.rpf`, and its `warm` needs
  `<cache>\pipelines` to exist first; HITMAN-V7's own `Play-V7.cmd` deletes `<cache>\pipelines` at
  every start (the tool must never point it at another layer's cache); ReVIctory reads `victory.toml`
  from the current folder (start it in the layer's folder). Not implemented: today only `{save}` env
  placement and the harness home exist.
- Bundled save: the tool ships the benchmark save and the layer loads it (otherwise players land in
  the intro). Per-run copy into the run folder; hashes in the report (`provenance.save`). A family
  whose save switch is unknown is amber "can't place the benchmark save".
- Framegen first-class (owner: "fg frame count should defo be stored"): separate rendered and
  displayed series, each with full stats; counts rendered, generated, displayed; effective FG ratio;
  configured mode; per-frame type when known; the summary leads with rendered stats when FG is on;
  comparisons warn on FG on vs off; flags `FG_DISPLAYED_NOT_MEASURED`, `FG_RENDERED_NOT_MEASURED`,
  `FG_NOT_ACTIVE`; latency where available; tests at 2x, 3x, inactive and mixed; schema minor bump.
  Not implemented.
- Layer-independent camera pin: find the title image in the started process (module list or PE-header
  / byte-signature scan), verify original bytes exactly, suspend only for the write, restore; disable
  and flag when not found; data-driven per game build; profiles say "harness (verified per run)" vs
  "layer-native"; moving shots via a layer-side per-frame hook when available, else "harness-timed
  (approx)"; unit tests on synthetic memory. Not implemented (today: a local map plus the base address
  from the reference layer's log).

Renamed save: **done** (2026-12-03) as `saves/benchmark-save-v1.0`, the default; the original stays
bundled as `first` (not renamed to `first-original`, to keep existing configs working). See DESIGN.md,
"Scenario". Original request (owner: "rename the french save", "add version 1.0 to its title"): write
"GTAVI-Bench save v1.0" over the title in both slot files keeping the field width, recompute any
identified checksum, leave the body untouched; ship it as default `benchmark-save-v1.0` with the
original as fallback `first-original`; the report records which one was used and the hashes. Findings
so far: `SARC0015~.../v9/0` (302,384 bytes) has the title at offset 54, `v9/1` at offset 50, both
UTF-16LE zero-padded "(Auto) Partie de pêche"; the body has entropy 8.0 (encrypted or compressed). No
checksum has been looked for yet (CRC32, joaat and plain sums are the first candidates; compare the
two slots and the `manifest` files). If none is identified, keep the original as default, mark the
renamed save `unverified`, and add a GAME-RUN-PLAN check. The rest of the save holds no personal data
(gamertag "Player" and user id 0009000000000001 are the layer's constants).

## 2. Golden references the port must reproduce

| Reference | What | Tolerance |
|---|---|---|
| `tests/fixtures/report-legacy-indoor.json` | report built from `tests/fixtures/legacy-indoor-run` with `tests/fixtures/definitions` (`report-from-run ... --scenario indoor`) | identical JSON after dropping `generated_utc` and `generator.git_commit` (see `strip()` in `tests/test_report.py`); floats are already rounded by the builder, so compare values exactly |
| `tests/test_stats.py` | percentile type 7, lows with k rounded up, inclusive hitch thresholds, stutter/1, summary-line reconstruction, empty inputs | exact (values rounded to 3 decimals) |
| `tests/synthetic.py` + `tests/test_report.py` | a native run folder with planted hitches (60, 120, 300, 1100 ms) and known memory | exact counts and flags |
| `tests/test_framelogs.py` | csv-header (with and without epoch column), frame-epoch-us, present-trace, the 5 s stats line regex | exact |
| `tests/test_detect.py`, `tests/test_launcher.py` | detection outcomes (profile, confidence, kind, suggestion, colour) on synthetic executables and folders | same profile, kind and colour; scores may differ only if the documented weights change |
| `tests/test_shadercache.py` | warm / cold / stale / unknown on fake caches, stamp, banner text, compile counting | same state and notes |
| `tests/test_update.py` | semver order, channels, SHA256SUMS check, zip install with user files kept, rollback, refusal of bad releases, exe swap | same decisions |
| `tests/test_ready.py`, `tests/test_engine.py` + `tests/fakegame.py` | ready detector timings; the whole launch sequence end to end against the fake game (reference with warm-up; generic) and the full-length timeline | same events, flags and validity; times within 0.05 s (`TIMING_TOLERANCE_S`) |
| `saves/first.sha256` | bundled save bytes | byte-identical |
| `schema/*.json`, `presets/`, `paths/`, `scenarios/`, `adapters/` | data, not code: carry over unchanged | byte-identical |

`fakegame.py` is a test double for "layer + game" (prints `Log: <path>`, writes the play log and
per-frame CSV, honours the key file, has a camera block that the pin can patch, a hidden window that
closes on WM_CLOSE and saves a pipeline cache). Port it as a tiny Rust test binary or keep it as a
Python test fixture driven from Rust integration tests.

## 3. Module map

### 3.1 Definitions and settings
- `definitions.py`: loads presets (TOML), camera paths (JSON, schema `camera-path/1.1.0`) and
  scenarios (TOML) by id from `presets/`, `paths/`, `scenarios/`; each `Loaded` keeps id, version,
  SHA-256 of the file bytes and the parsed data. Checks: preset fields and allowed values; path
  semantics (segment ids unique, poses defined, `fixed_length_s` <= 240, shots). `plan(path)` builds the
  timeline: optional settle and warm-up, then the segments in order with `[start, end)` from t0, each
  with pose, keyframes, shot and role (measure / settle / transition). `path_shots` lists the shots.
  The standard path: 3 s from ready to pin, then per shot 10 s settle + 45 s measure, a 15 s transition
  between indoor and outdoor; 235 s.
- `settings.py`: nine abstract settings with allowed values (`frame_cap_fps` an integer >= 0).
  `resolve(preset, overrides)`: overrides equal to the preset value are dropped; the rest are recorded as
  `{key, preset_value, value}` and make the run "custom" (flag `CUSTOM_SETTINGS`, folder suffix
  `-custom`). Presets store `output_width/height`; settings use `output_resolution` `WxH`.
  Since the locked presets (2026-12-03) new runs never carry overrides: the launcher and CLI refuse
  `--set` and custom presets replace them; `settings.preset_block` and `settings_hash` give the
  report's `run.preset` kind and hash (the Rust app adds the custom-preset store, `bench_core::presets`).

### 3.2 Layer profiles (`layers.py`, `adapters/*.toml`)
- Data-only TOML profiles, schema `gtavi-bench/layer-profile/1.0.0`. A family file can list
  `[[variant]]` tables: each becomes a profile (family tables deep-merged with the variant's; lists in
  `APPENDED` keys are concatenated) and `{P}` / `{p}` are replaced by the variant's prefix (upper and
  lower case) in every string, keys included.
- Statuses: reference, partial, unverified, generic, stub, unsupported, fallback.
- `map_settings`: `[[map]]` rules, applied when every `when` entry matches (a list means any of);
  channels `menu` (settings file), `set` (`--set NAME=VALUE`), `env`, `cli`, `none`. A value missing from
  `values` makes the setting unsupported (blocks); a setting with no rule is uncontrolled (flag
  `SETTINGS_UNCONTROLLED`). `[[constraint]]` forbids combinations.
- `adapter.py` builds the launch plan (argv, env, settings file entries, files such as the key file and
  live file) and reads effective settings back from the reference layer's play log
  (`PRESET_MISMATCH`).

### 3.3 Capabilities and the support indicator
- `support(detection)` returns level ok / partial / unsupported with colour, word (OK, PARTIAL,
  UNSUPPORTED), reasons and the capability lines. Red: missing path, source tree, helper binary,
  incomplete build, no executable, unrelated executable, unsupported or stub profile, host requirements
  not met (`[requires] os`, `gpu_vendor`, `message`). Amber: unverified / partial / generic status,
  forced profile, name-only or low confidence, conflicting clues, inferred fork, exe hash not in
  `verified_sha256`, 5 s stats only, no camera control, no key file ("press A on the title screen
  yourself"), unknown save switch. Disabled capabilities appear in the details.

### 3.4 Detection (`layers.detect`, `exeinfo.py`)
Static only: the folder, the executable's bytes, its PE version resource and debug-directory PDB name,
and Git metadata files. Nothing is executed.
1. Path kinds: a file is the executable (a helper when under `target/<x>/deps|build|examples|incremental|.fingerprint`).
   A folder: a top-level exe named by any profile wins; else a source tree (`Cargo.toml`, `Cargo.lock`,
   `CMakeLists.txt`, `crates/`, `.git`) is kind `source` with the newest built candidate as suggestion
   (`target/release` first, then newest by mtime); else any top-level exe (scored, maybe `unrelated`); else
   `no-exe`, still with a suggestion if a build folder below has one.
2. One scan of the exe bytes for every needle of every profile (`exe_strings` keys and
   `capability_evidence` values); results cached per (path, size, mtime) in
   `%LOCALAPPDATA%\GTAVI-Bench\cache\exe-scan.json`. Files over 512 MiB or empty are not scanned.
3. Score per profile whose `exe_names` include the exe's name (or with no names): +1 for the name;
   content points = sum of `exe_strings` weights found (negative weights point to another lineage), -3
   per missing `exe_strings_required`, +1 per cargo crate, +1 per `files`, -2 per `absent_files` present,
   +1 per `lacks` (source trees only), +1 per `text_markers`. Source clues come from the nearest parent
   holding `Cargo.toml` or `crates/` (up to 3 levels).
4. Ranking by total, then `priority`. Confidence: `high` when content >= 5 (profile may set
   `confident`) and no runner-up within 3 content points and no close total (within 2) and no
   "against" string found; `low` otherwise; `name-only` when content <= 0; unscanned exe: `low` if
   source clues >= 3 else `name-only`.
5. Unknown fork inference: for every `<RUN>_KEYS_FILE` occurrence, the longest tail (3..12 chars,
   starting with a letter) of the upper-case run before it for which `<P>_DATA_DIR` also occurs (strings
   are stored back to back in Rust binaries, so the leading characters may belong to the previous
   string); a prefix no profile owns gives profile `inferred-<p>` from `victory-renamed.toml`, status
   unverified.
6. `capability_evidence`: a capability is disabled when its switch string is absent (e.g. no
   `{P}_KEYS_FILE` means no key file; mandy without `LEONIDA_FRAME_TIMES` means no per-frame file).
7. Version: an exe-embedded build id when the profile has `build_stamp_regex`; `package_version` from
   `Cargo.toml`; the Git commit is recorded as `version.source_tree` only, with
   `exe_older_than_head` when the exe's mtime predates the last reflog entry of HEAD.
8. Static results on the owner's builds (2026-12-03): reference build OK/high; Darner, longroad,
   leonida (mandy), HITMAN-V7, ReVIctory PARTIAL/high; VIctory-xmem UNSUPPORTED/high. Clue weights are
   in `adapters/victory*.toml`, `leonida.toml`.

### 3.5 Frame logs and statistics
- `framelogs.py`: readers by `[frame_log] kind`: `csv-header` (columns named by the profile;
  `unix_us` epoch column gives exact alignment, else the origin is estimated from when rows are seen),
  `frame-epoch-us` (`<frame> <us since 1970>`), `present-trace`, and the 5 s stats line
  `([\d.]+) fps, ([\d.]+) ms/frame.*?([\d.]+) draws/frame` with `(<n> being made)` for pipelines
  compiling.
- `stats.py` (definitions `gtavi-bench/stats/1`, also in DESIGN.md "Frame-time metrics"): percentile
  type 7 (`h=(n-1)q`, linear between floor and ceil); lows `k=max(1, ceil(n*share - 1e-9))` slowest,
  `1000*k/sum`; hitches `>=` 50/100/250/1000 ms with count and time; jitter mean absolute consecutive
  difference; stutter/1: frame i >= 1 with m = median of up to 30 previous frames, stutter when
  `ms >= 2.0*m` and `ms - m >= 8.0`, reported as count, per minute and summed excess share. Every value
  rounded to 3 decimals. Per-second summary lines (`frames, median, p95, p99, longest; >50, >100`):
  pseudo-frames along a piecewise-linear quantile function through (0, median), (0.5, median),
  (0.95, p95), (0.99, p99), (1, longest) at q=(j+0.5)/n, last pseudo-frame = longest; mean from span
  time; min/p1/p5/jitter/stutter unavailable; >50 and >100 exact but strictly greater; >=250 and
  >=1000 lower bounds (a line counts 1 when longest >= t, plus (frames+1)//2-1 when its median >= t).
  Reports from 5 s average lines alone are not implemented (planned: flag `APPROXIMATE_FRAME_TIMES`).
- `compare.py`: A/B text comparison with noise floors (2 ms or 3 % for frame metrics, 0.5 GiB or
  10 % for memory) and caveats (different builds, settings, FG on/off once FG exists).

### 3.6 Run folders and reports
- `runfolder.py`: loads a run folder in two layouts: `legacy-bench` (the earlier automation's files:
  events, play log, pidmem, typeperf, camera CSV) and native `gtavi-bench/run/1` (`run.json`,
  `events.jsonl`, `markers.jsonl`, `frames.csv`, `procmem.csv`, `host.csv`, `gpumem.csv`, `gpu.csv`,
  `camera-hold.csv`, `play-log.log`, `stdout.txt`, `video.mp4`). Parses play-log lines (UTC stamps,
  `frame times:` per-second lines, the stats line, window size, adapter, memory pressure, the switches
  line).
- `report.py`: builds schema 1.1.0: run (timeline_s, exit, settings, readiness, overlay), shots and
  segments (frame stats, memory median/peak with gaps, CPU, GPU, IO, camera deviation), run_summary,
  provenance (layer, exe and game hashes, save hashes, machine, effective settings, env with paths
  scrubbed), shader_cache, collectors, recording, validity (flags with severity info/warn/invalid, scope
  run/segment/shot; valid = no invalid flag). Thresholds: host CPU median 90 %, disk busy 50 %, log gap
  2 s, sample gap 3x interval, camera deviation 1e-4, timing tolerance 0.05 s, ready draws 1,000.
- Flags (schema enum): APPROXIMATE_FRAME_TIMES, LAYER_COMMIT_UNKNOWN, PRESET_MISMATCH,
  PATH_UNSCOUTED, CAMERA_NOT_PINNED, CAMERA_DRIFT, CLOCK_NOT_PINNED, SEGMENT_INCOMPLETE,
  SEGMENT_TIMING_DEVIATION, FRAMES_MISSING, SAMPLES_DROPPED, MEMORY_NOT_SAMPLED, HOST_LOAD,
  DISK_ACTIVITY, LAYER_MEMORY_PRESSURE, SETTING_CHANGED_IN_SEGMENT, WINDOW_MINIMIZED,
  WINDOW_FOREGROUND, UNGRACEFUL_EXIT, VIDEO_MISSING, T0_FALLBACK, CUSTOM_SETTINGS, LAYER_UNKNOWN,
  CAPABILITY_MISSING, CAMERA_UNCONTROLLED, COLLECTOR_DROPPED, SETTINGS_UNCONTROLLED, WARMUP_PASS,
  SHADERS_COMPILED_DURING_MEASUREMENT, SHADER_CACHE_NOT_WARM, SHOT_UNSCOUTED,
  CAMERA_PATH_UNAVAILABLE, SHOT_NOT_READY, MANUAL_START, READY_NOT_DETECTED, PROFILE_FORCED,
  OVERLAY_VISIBLE_DURING_MEASUREMENT. Meanings and severities: DESIGN.md "Validity flags". Planned:
  MENU_RETRY_PRESSES, FRAME_LOG_MISSING, SETTINGS_UNCONFIRMED, FG_*.
- `validate.py` (JSON Schema), `summarize.py` (summary.md), `sanitize.py` (turns a raw run into a
  publishable fixture: keeps listed event fields, trims the play log to a window, thins camera rows),
  `scrub.py` (replaces drive paths, UNC hosts and `Users\<name>` with placeholders in anything recorded).

### 3.7 Host data and collectors (Windows APIs)
- `sysinfo.py`: CPU (registry `HARDWARE\DESCRIPTION\System\CentralProcessor\0`), GPUs and drivers,
  RAM modules (PowerShell CIM, JSON), memory (`GlobalMemoryStatusEx`), display (`EnumDisplaySettingsW`),
  storage for the game and cache folders (volume, media type), OS build, toggles (Game Mode, HAGS, VBS
  and similar, from the registry).
- `collectors.py`: registry of collectors with status; PDH queries (`PdhOpenQuery`,
  `PdhAddEnglishCounterW`, `PdhCollectQueryData`, `PdhGetFormattedCounterArrayW`) for host CPU, per-core
  CPU, disk idle, available MB, pages input and reads; pre-test host sampling (12 s, summary median /
  min); process memory via `GetProcessMemoryInfo` with `PROCESS_MEMORY_COUNTERS_EX2` (working set,
  private working set, private bytes, shared commit), hard faults via `NtQuerySystemInformation`
  per-thread or process counters, IO via `GetProcessIoCounters`; GPU process memory via PDH
  `\GPU Process Memory(pid_<pid>_*)\Dedicated Usage` and `Shared Usage`; `nvidia-smi` CSV (optional).
  PresentMon and video are stubs.
- `sampler.py`: one thread, 1 s interval, writes `procmem.csv`, `host.csv`, `gpumem.csv`, `gpu.csv`.
- Memory reporting order (project rule): process-attributable values first (PID, build, phase,
  interval), working set and private working set in GiB, private commit median/peak, hard faults;
  host values only as context; never infer paged-out bytes from commit minus working set.

### 3.8 Launch sequence (`engine.py`, `winproc.py`, `audio.py`, `keyfile.py`, `gates.py`, `ready.py`, `camera.py`)
Order (DESIGN.md "Run sequence"): run folder; copy the bundled save into `<run>/data`; settings file
and key/live files; camera map check; close listed apps; gates (no other instance of the layer
image, game exe hash if configured; free memory recorded, never a refusal, since 1.0.7; the Python
tool's disk-quiet wait applies only when an old file still sets `disk_quiet_s`); pre-test sample; system specs; start the layer in the background
(`CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP`, stdout to `stdout.txt`, cwd = layer folder); per-PID
mute every 2 s through Core Audio (`IAudioSessionManager2` -> sessions -> `ISimpleAudioVolume`); wait
for the top-level window (ignoring console, IME and the layer's backdrop windows), send it to the back
(`SetWindowPos` `HWND_BOTTOM`, `SWP_NOACTIVATE`); recorder hook (stub); sampler; play log path from the
`Log: ` stdout line; frame watcher (per-frame CSV tail) and play-log watcher (5 s stats line); the
title gate (2026-12-03, after run 2's lost press: bench-core `title.rs`; A presses through the key
file, `<key> [<hold s> [<after s>]]` lines, A = Enter, once the title's draws have settled, retried
after 10 s, at most 3; after run 3, title = 1 s median >= 9, or max >= 20 with median >= 6, since
landing11's title frames cycle 11/22/0; the detectors sit in bench-core `nav.rs`, replayed against
the recorded val2/val3 data in `tests/replay.rs`; `TITLE_NOT_REACHED` after 240 s with no title; a layer without draw counts
keeps the old single press 3 s after the first frame); world entry (deadline from the gate's end);
ready; t0 = ready + 3 s; camera pin; the timeline (never extended or delayed);
graceful close (`PostMessageW(WM_CLOSE)` to the game window, wait, then `taskkill /PID <pid> /T /F`; recorded as graceful or not);
unmute; copy the play log; `run.json`; cache stamp on a graceful run; report and summary.
- Ready detector (`ready.py`): world = draws >= 1,000 a frame continuously for 15 s (any drop resets;
  in the Rust port the per-frame log is judged by a 1 s rolling median of draws, and the frame log
  and stats line are both watched, the first to fire wins: run 2's per-frame log never held 15 s
  because of interleaved low-draw frames while the stats line would have);
  ready = after world, a 5 s quiet window with no pipelines being made at the latest reading and the
  median frame time of the last 5 s within 15 % of the 5 s before. Checks not available on a layer are
  reported as such. Timeouts: window 60 s, world 600 s, ready 360 s (configurable). Without any frame
  signal: fixed wait (`no_detection_wait_s`), flag `READY_NOT_DETECTED`.
- Manual start: a `start.now` file in the active run folder (dev automation; the window no longer has a button for it)
  starts the timeline at once; flag `MANUAL_START`; times recorded.
- Camera pin (`camera.py`): local map (not distributed) with the camera frame address, patch sites with
  original and patch bytes, optional clock flags and pose bytes, all relative to the image's preferred
  base; the running base comes from the layer's log. Before patching, every site must read its original
  bytes exactly (else refuse: wrong build or map). Each write happens with all threads suspended
  (`NtSuspendProcess` / `NtResumeProcess`, access VM_OPERATION|VM_READ|VM_WRITE|QUERY_INFORMATION|
  SUSPEND_RESUME), and the originals are restored at the end. A read-back thread writes
  `camera-hold.csv` (`t,elapsed,x,y,z,fx,fy,fz,fov,clock_flag,clock_hms,max_abs_dev,identical`).
- `livestatus.py`: thread-safe snapshot for the window and overlay (phase, shot index, time left,
  progress, latest frame ms, private commit and working set from the sampler, warnings, result).

### 3.9 Shader cache (`shadercache.py`)
States warm / cold / stale / unknown with evidence. Missing folder: cold when the profile names a
cache kind, else unknown. Under `min_bytes` or empty: cold. Kind `victory-pipelines`: needs compiled
`host-pipelines.bin*` under `pipelines/` (a pipeline book alone means stale: the layer's own sign of a
cache for another version); warm marks per exe in `<home>/warmed` keyed by a BLAKE3 prefix of the exe.
The harness stamp `.gtavi-bench-cache.json` (`cache-stamp/1`: layer exe SHA-256, settings key, profile,
time) gives build and settings match; mismatch means stale. A cold or stale cache asks: warm-up pass
first (unmeasured, flag `WARMUP_PASS` on its report) or run anyway (`SHADER_CACHE_NOT_WARM`); compiles
during measured segments flag `SHADERS_COMPILED_DURING_MEASUREMENT`. Since 1.0.17 nothing translates
the whole game's shaders before the launch (every VIctory-family port translates a shader on its
first use); shaders first used inside a measured segment (the port's "shader translated" log lines)
flag `SHADERS_TRANSLATED_DURING_MEASUREMENT` (warn).

### 3.10 Updates and packaging
- `update.py`: GitHub Releases (`/repos/<repo>/releases`), off until a repo is configured; channel
  stable or prerelease; semver order; assets `gtavi-bench-<version>.zip`, `GTAVI-Bench.exe`, and
  `SHA256SUMS` (sha256sum format) which must list and match the asset. Zip install keeps `config.toml`,
  `benchmark-output`, `.git`, `.venv` and backs up to `.update-backup` with rollback; refuses absolute
  paths, `..`, and files outside the owned folders. Exe swap: write `<exe>.new`, rename the running exe
  to `<exe>.old`, rename the new one into place, restart prompt; the `.old` file is removed at the
  next start.
- `appdirs.py`: frozen vs source locations; `GTAVI_BENCH_HOME` overrides the user folder (tests);
  Documents via `SHGetKnownFolderPath(FOLDERID_Documents)`.
- Packaging (`scripts/build_exe.py`, `.github/workflows/release.yml`): one-file windowed exe that also
  serves the CLI (it attaches to the parent console when started from one, else writes
  `%LOCALAPPDATA%\GTAVI-Bench\logs\last-command.txt`). For Tauri: one exe with the web assets and the
  data folders embedded, the CLI on the same binary (attach to the parent console), WebView2 check.

### 3.11 Window (`gtavi_bench/ui/`)
`api.py` is the view model the page calls (init, set_field, status, browse, use_suggestion, run, poll,
start_now, open_folder, check_updates, notify_done, get_state). `web/index.html`, `app.css`, `app.js`
implement the layout of section 1 and can be reused as the Tauri frontend almost as is: replace
`window.pywebview.api.<name>(...)` with `invoke("<name>", ...)`. `app.py` sets per-monitor DPI
awareness, checks WebView2 and runs the headless self-test (static page checks plus one pass through
the view model, never a window). Owner rule for every test: never show a window on the owner's
desktop; preview with headless Edge screenshots against a mock API instead.

## 4. Not done (open queue, in the coordinator's order)
Per-family preparation (save placement self-test per family, isolated home and `LOCALAPPDATA`, headless
warm-up steps); overlay window and `--overlay-check`; menu retry presses and `MENU_RETRY_PRESSES`;
framegen series; renamed save; layer-independent camera pin; `FRAME_LOG_MISSING` /
`SETTINGS_UNCONFIRMED` after launch; reports from 5 s-average-only layers; video recorder (done
2026-12-03, Rust only, see DESIGN.md "Video"); path player
for moving shots; scouting the four shots in game; the first real game run (docs/GAME-RUN-PLAN.md).

- Release build: `scripts\build-release.ps1` builds with `--remap-path-prefix` for the user profile,
  cargo home, rustup toolchain and repository root (all taken from the environment at build time),
  copies the exe to `dist\GTAVI-Bench.exe`, prints its SHA-256 and fails if the exe still contains
  the user-profile path (UTF-8 or UTF-16, either slash form).

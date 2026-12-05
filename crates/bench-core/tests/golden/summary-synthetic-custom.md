# indoor - synthetic-native

> **Shader cache before the run: unknown** (not recorded for this run); warm-up pass: not recorded.

- Report `synthetic-native/indoor/e2c06278f17a` (gtavi-bench/report/1.6.0), generated 2026-01-01T00:00:00.000Z by gtavi-bench 0.1.0
- Scenario indoor v1.0.0, path indoor-kitchen v1.0.0 (scouted), preset series-x-default v1.1.0 (custom from series-x-default 1.1.0, settings 53dc42f10f9a)
- Settings used: series-x, 2560x1440, dlss quality, framegen off, cap none, windowed (DIFFERS: framegen: run 'off', wanted '2x'; window_mode: run 'windowed', wanted 'borderless') CUSTOM: framegen off -> 2x, window_mode windowed -> borderless
- Port profile victory (reference), exe ff4c043cc3d8, commit 0123abc; game build 1.0.2.1 exe ff4c043cc3d8; GPU Synthetic GPU
- System specs: not recorded for this run
- Launch to first 3D frame 97.0 s; exit graceful (1.5 s)
- Frame times: from the port's log (per_frame_csv, exact)
- Framegen (measured windows): 5530 rendered, 11061 displayed, 5531 generated, ratio 2.000
- Measured: 2 of 2 shots have frame times
- Warnings and notes (3):
  - info CUSTOM_SETTINGS: settings changed from the preset: framegen off -> 2x, window_mode windowed -> borderless
  - warn PRESET_MISMATCH: framegen: run 'off', wanted '2x'; window_mode: run 'windowed', wanted 'borderless'
  - info LOAD_CACHE_NOT_WARM: the shader cache was unknown at launch: this run's load times and loading performance compare only with runs that started with the same cache state

## Loading (load times and loading performance, not the shots' frame times)

| phase | seconds | frames | mean ms | p95 | p99 | >=100 | >=250 | >=1000 | longest ms | commit GiB med / peak | WS GiB med / peak | private WS GiB med / peak | hard faults | process CPU % med / peak | busiest core % med / peak | GPU % med / peak | VRAM GiB dedicated / shared peak | disk read MiB/s med / peak | MiB read | compile lines (with compiles) | max being made |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| Launch to game window | 5.0 | n/m | n/m | n/m | n/m | n/m | n/m | n/m | n/m | n/m | n/m | n/m | n/m | n/m | n/m | n/m | n/m | n/m | n/m | n/m | n/m |
| Game window to title screen shown | n/m | n/m | n/m | n/m | n/m | n/m | n/m | n/m | n/m | n/m | n/m | n/m | n/m | n/m | n/m | n/m | n/m | n/m | n/m | n/m | n/m |
| Title press to first world frame (the world load) | n/m | n/m | n/m | n/m | n/m | n/m | n/m | n/m | n/m | n/m | n/m | n/m | n/m | n/m | n/m | n/m | n/m | n/m | n/m | n/m | n/m |
| First world frame to ready (the scene settling) | n/m | n/m | n/m | n/m | n/m | n/m | n/m | n/m | n/m | n/m | n/m | n/m | n/m | n/m | n/m | n/m | n/m | n/m | n/m | n/m | n/m |

Totals: launch to title screen shown not measured; launch to first world frame 97.0 s; launch to ready not measured; launch to the path's start (t0) 100.0 s.
Shader cache at launch: unknown (load times compare only between equal cache states); title presses: not recorded. n/m = not measured.
Not measured: Game window to title screen shown: no title_detected event (no title gate: the port has no draw counts, or the world came first); Title press to first world frame (the world load): no tool press on the title (the title gate never pressed, or the port pressed by itself); First world frame to ready (the scene settling): no ready event (the run stopped before the scene settled).

## Frame times (measured segments)

| segment | frames | mean ms | median | p95 | p99 | p99.9 | max | fps | 1% low | 0.1% low | >=50 | >=100 | >=250 | >=1000 | stutter/min |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| kitchen-hold-a | 2718 | 16.56 | 16.00 | 16.00 | 16.00 | 76.98 | 1100.0 | 60.40 | 14.26 | 1.97 | 4 | 3 | 2 | 1 | 5.33 |
| kitchen-hold-b | 2812 | 16.00 | 16.00 | 16.00 | 16.00 | 16.00 | 16.0 | 62.50 | 62.50 | 62.50 | 0 | 0 | 0 | 0 | 0.00 |
| **run** | 5530 | 16.27 | 16.00 | 16.00 | 16.00 | 16.00 | 1100.0 | 61.45 | 23.22 | 3.72 | 4 | 3 | 2 | 1 | 2.67 |

## Categories (measured shots, frames pooled per category)

| category | shots | valid | measured s | frames | median ms | p95 | p99 | fps | 1% low | >=50 | >=100 | traffic shots |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| indoor static | 2 | 2 | 90.0 | 5530 | 16.00 | 16.00 | 16.00 | 61.45 | 23.22 | 4 | 3 | - |
| indoor moving | 0 | 0 | 0.0 | 0 | n/a | n/a | n/a | n/a | n/a | n/a | n/a | - |
| outdoor static | 0 | 0 | 0.0 | 0 | n/a | n/a | n/a | n/a | n/a | n/a | n/a | - |
| outdoor moving | 0 | 0 | 0.0 | 0 | n/a | n/a | n/a | n/a | n/a | n/a | n/a | - |
| **run** | 2 | 2 | 90.0 | 5530 | 16.00 | 16.00 | 16.00 | 61.45 | 23.22 | 4 | 3 | - |

## Shots

| # | shot | category | valid | median ms | p95 | p99 | fps | 1% low | flags | note |
|---|---|---|---|---|---|---|---|---|---|---|
| 1 | kitchen-hold-a (`kitchen-hold-a`) | indoor static | yes | 16.00 | 16.00 | 16.00 | 60.40 | 14.26 | - |  |
| 2 | kitchen-hold-b (`kitchen-hold-b`) | indoor static | yes | 16.00 | 16.00 | 16.00 | 62.50 | 62.50 | - |  |

## Process memory: pid 4242 victory.exe, combined game+port (the title runs inside the port's process)

median / peak over each window, GiB

| window | private commit | working set | private WS | hard faults (count, /s) | GPU dedicated | GPU shared |
|---|---|---|---|---|---|---|
| kitchen-hold-a | 10.00 / 10.00 | 8.00 / 8.00 | 6.00 / 6.00 | 440, 10.00 | 9.00 / 9.00 | 0.50 / 0.50 |
| kitchen-hold-b | 11.00 / 11.00 | 8.00 / 8.00 | 6.00 / 6.00 | 440, 10.00 | 9.00 / 9.00 | 0.50 / 0.50 |
| **run** | 10.50 / 11.00 | 8.00 / 8.00 | 6.00 / 6.00 | 890, 10.00 | 9.00 / 9.00 | 0.50 / 0.50 |

Paged-out bytes: not measured. Shared GPU memory is system RAM and is not added to the working set.
Process CPU (% of all logical processors, median / peak): 20.0 / 20.0

## Host context (secondary: not the game's usage)

- Available physical memory, MiB (median / highest): 16000 / 16000
- Whole-machine CPU %: 40.0 / 40.0
- busiest disk % busy over the whole measured run (median / peak; a shot's DISK_ACTIVITY is its own median): 1.0 / 1.0
- Port memory-pressure events: 0
- Before the test: not measured

## Collectors

- host_state: measured (implemented; GlobalMemoryStatusEx + PDH counters)
- process_memory: measured (implemented; GetProcessMemoryInfo + system process list + GetProcessIoCounters)
- gpu_process_memory: measured (implemented; PDH GPU Process Memory)
- layer_frame_log: measured (implemented; port per-frame CSV (adapter profile frame_log))
- nvidia_smi: not_measured (implemented; nvidia-smi --query-gpu)
- presentmon: not_measured (implemented; PresentMon CSV (displayed presents, for framegen))
- shader_compiles: not_measured (stub; port log pattern)
- video: measured (implemented; Windows Graphics Capture of the game window, Media Foundation H.264)
- gpu_engine: not_measured (implemented; PDH GPU Engine utilisation of the game PID)
- present_etw: not_measured (implemented; ETW real-time session: DXGI, DxgKrnl and Win32k present events of the game PID)

Recording: video.mp4 (sha256 0633fae713ca, 16 bytes)

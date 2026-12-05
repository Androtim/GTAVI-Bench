# indoor - 20261203-063256-s51-integ20-t11

> **Shader cache before the run: unknown** (not recorded for this run); warm-up pass: not recorded.

- Report `20261203-063256-s51-integ20-t11/indoor/9744bbf0116f` (gtavi-bench/report/1.6.0), generated 2026-01-01T00:00:00.000Z by gtavi-bench 0.1.0
- Scenario indoor v1.0.0, path indoor-kitchen v1.0.0 (scouted), preset series-x-default v1.1.0 (base, settings 7ce6b8d3c38e)
- Settings used: series-x, 2560x1440, dlss quality, framegen off, cap none, windowed (as requested)
- Port profile victory (reference), exe 130778840dbd, commit unknown; game build 1.0.2.1 exe e95020b2fa4a; GPU NVIDIA GeForce RTX 5070 Ti
- System specs: not recorded for this run
- Launch to first 3D frame 77.8 s; exit graceful (0.5 s)
- Frame times: from the port's log (per-second summaries: approximate) (per_second_log_summary, approximate)
- Measured: 2 of 2 shots have frame times
- Warnings and notes (3):
  - info APPROXIMATE_FRAME_TIMES: frame times come from per-second summaries: percentiles and lows are reconstructed, p1/p5, jitter and stutter are unavailable, >=250/1000 ms counts are lower bounds
  - info LAYER_COMMIT_UNKNOWN: the run folder does not record the port's source commit
  - info LOAD_CACHE_NOT_WARM: the shader cache was unknown at launch: this run's load times and loading performance compare only with runs that started with the same cache state

## Loading (load times and loading performance, not the shots' frame times)

| phase | seconds | frames | mean ms | p95 | p99 | >=100 | >=250 | >=1000 | longest ms | commit GiB med / peak | WS GiB med / peak | private WS GiB med / peak | hard faults | process CPU % med / peak | busiest core % med / peak | GPU % med / peak | VRAM GiB dedicated / shared peak | disk read MiB/s med / peak | MiB read | compile lines (with compiles) | max being made |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| Launch to game window | 6.8 | n/m | n/m | n/m | n/m | n/m | n/m | n/m | n/m | n/m | n/m | n/m | n/m | 1 / 3 | n/m | n/m | n/m | n/m | n/m | n/m | n/m |
| Game window to title screen shown | n/m | n/m | n/m | n/m | n/m | n/m | n/m | n/m | n/m | n/m | n/m | n/m | n/m | n/m | n/m | n/m | n/m | n/m | n/m | n/m | n/m |
| Title press to first world frame (the world load) | 46.7 | n/m | n/m | n/m | n/m | n/m | n/m | n/m | n/m | 14.27 / 23.04 | 11.47 / 18.53 | 6.00 / 9.96 | 1820 | 24 / 62 | n/m | n/m | 10.61 / 4.21 | n/m | n/m | 9 (0) | 0 |
| First world frame to ready (the scene settling) | n/m | n/m | n/m | n/m | n/m | n/m | n/m | n/m | n/m | n/m | n/m | n/m | n/m | n/m | n/m | n/m | n/m | n/m | n/m | n/m | n/m |

Totals: launch to title screen shown not measured; launch to first world frame 77.8 s; launch to ready not measured; launch to the path's start (t0) 81.3 s.
Shader cache at launch: unknown (load times compare only between equal cache states); title presses: 1. n/m = not measured.
Not measured: Game window to title screen shown: no title_detected event (no title gate: the port has no draw counts, or the world came first); First world frame to ready (the scene settling): no ready event (the run stopped before the scene settled).

## Frame times (measured segments)

| segment | frames | mean ms | median | p95 | p99 | p99.9 | max | fps | 1% low | 0.1% low | >=50 | >=100 | >=250 | >=1000 | stutter/min |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| kitchen-hold-a | 920 | 48.14 | 48.47 | 76.96 | 96.51 | 105.64 | 120.9 | 20.77 | 9.76 | 8.27 | 285 | 6 | >=0 | >=0 | n/a |
| kitchen-hold-b | 917 | 48.25 | 47.40 | 78.09 | 98.04 | 112.72 | 117.3 | 20.72 | 9.55 | 8.53 | 258 | 8 | >=0 | >=0 | n/a |
| **run** | 1837 | 48.20 | 47.88 | 77.63 | 96.83 | 113.12 | 120.9 | 20.75 | 9.62 | 8.40 | 543 | 14 | >=0 | >=0 | n/a |

Approximate: percentiles and lows are reconstructed from per-second summaries; '>=50' and '>=100' count frames strictly over the threshold; '>=' marks a lower bound.

## Categories (measured shots, frames pooled per category)

| category | shots | valid | measured s | frames | median ms | p95 | p99 | fps | 1% low | >=50 | >=100 | traffic shots |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| indoor static | 2 | 2 | 90.0 | 1837 | 47.88 | 77.63 | 96.83 | 20.75 | 9.62 | 543 | 14 | - |
| indoor moving | 0 | 0 | 0.0 | 0 | n/a | n/a | n/a | n/a | n/a | n/a | n/a | - |
| outdoor static | 0 | 0 | 0.0 | 0 | n/a | n/a | n/a | n/a | n/a | n/a | n/a | - |
| outdoor moving | 0 | 0 | 0.0 | 0 | n/a | n/a | n/a | n/a | n/a | n/a | n/a | - |
| **run** | 2 | 2 | 90.0 | 1837 | 47.88 | 77.63 | 96.83 | 20.75 | 9.62 | 543 | 14 | - |

## Shots

| # | shot | category | valid | median ms | p95 | p99 | fps | 1% low | flags | note |
|---|---|---|---|---|---|---|---|---|---|---|
| 1 | kitchen-hold-a (`kitchen-hold-a`) | indoor static | yes | 48.47 | 76.96 | 96.51 | 20.77 | 9.76 | - |  |
| 2 | kitchen-hold-b (`kitchen-hold-b`) | indoor static | yes | 47.40 | 78.09 | 98.04 | 20.72 | 9.55 | - |  |

## Process memory: pid 17384 victory.exe, combined game+port (the title runs inside the port's process)

median / peak over each window, GiB

| window | private commit | working set | private WS | hard faults (count, /s) | GPU dedicated | GPU shared |
|---|---|---|---|---|---|---|
| kitchen-hold-a | 23.57 / 23.63 | 19.53 / 19.66 | 8.65 / 8.72 | 195, 4.49 | 11.13 / 11.13 | 2.07 / 2.13 |
| kitchen-hold-b | 23.58 / 23.63 | 19.69 / 19.75 | 8.69 / 8.74 | 174, 4.00 | 11.13 / 11.13 | 2.08 / 2.15 |
| **run** | 23.57 / 23.63 | 19.63 / 19.75 | 8.67 / 8.74 | 373, 4.24 | 11.13 / 11.13 | 2.08 / 2.15 |

Paged-out bytes: not measured. Shared GPU memory is system RAM and is not added to the working set.
Process CPU (% of all logical processors, median / peak): 62.1 / 74.3

## Host context (secondary: not the game's usage)

- Available physical memory, MiB (median / highest): 3062 / 3448
- Whole-machine CPU %: 76.5 / 85.0
- disk d % busy over the whole measured run (median / peak; a shot's DISK_ACTIVITY is its own median): 0.0 / 7.0
- disk c % busy over the whole measured run (median / peak; a shot's DISK_ACTIVITY is its own median): 1.0 / 21.0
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
- video: not_measured (implemented; Windows Graphics Capture of the game window, Media Foundation H.264)
- gpu_engine: not_measured (implemented; PDH GPU Engine utilisation of the game PID)
- present_etw: not_measured (implemented; ETW real-time session: DXGI, DxgKrnl and Win32k present events of the game PID)

Recording: video.mp4 (sha256 b19f439a12ce, 52912877 bytes) - recording kept with the source run, not in this folder

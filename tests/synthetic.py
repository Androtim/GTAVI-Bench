# SPDX-License-Identifier: GPL-3.0-or-later
"""A synthetic gtavi-bench/run/1 folder with known contents (no game data)."""
import hashlib
import json
from pathlib import Path

T0 = 1_000_000.0          # path t0 (camera pinned), epoch seconds
ORIGIN = T0 - 5.0         # epoch of the layer's frames.csv elapsed_ms = 0
FRAME_MS = 16.0
# Planted long frames inside kitchen-hold-a (t0 + 30 .. 75 s), by time after t0.
HITCHES = {40.0: 60.0, 50.0: 120.0, 60.0: 300.0, 70.0: 1100.0}
GIB = 1 << 30


def make(folder: Path, hold_b_marker_offset: float = 0.0, present_trace: bool = True) -> Path:
    """`present_trace`: also write present-trace.csv with two presents per rendered frame (2x frame
    generation working): column 4 is microseconds since the first present, at the frames' origin."""
    folder.mkdir(parents=True, exist_ok=False)
    rows, elapsed, planted = ["frame,elapsed_ms,frame_ms,draws"], 0.0, set()
    presents = ["n,a,b,c,present_us", "0,0,0,0,0"]
    i = 0
    while ORIGIN + elapsed / 1000.0 < T0 + 125.0:
        ms = FRAME_MS
        t = ORIGIN + (elapsed + ms) / 1000.0 - T0
        for at, long in HITCHES.items():
            if at not in planted and t >= at:
                ms, planted = long, planted | {at}
                break
        presents.append(f"{2 * i + 1},0,0,0,{round((elapsed + ms / 2) * 1000)}")
        elapsed += ms
        i += 1
        rows.append(f"{i},{elapsed:.3f},{ms:.3f},5000")
        presents.append(f"{2 * i + 2},0,0,0,{round(elapsed * 1000)}")
    (folder / "frames.csv").write_text("\n".join(rows) + "\n", encoding="utf-8")
    if present_trace:
        (folder / "present-trace.csv").write_text("\n".join(presents) + "\n", encoding="utf-8")
    mem = ["epoch,working_set,private_working_set,private_bytes,shared_commit,page_faults,host_pages_input_s,host_page_reads_s,"
           "host_available_mb,proc_hard_faults"]
    for s in range(-5, 126):
        t = T0 + s + 0.5
        private = 10 * GIB if s < 75 else 11 * GIB
        mem.append(f"{t:.3f},{8 * GIB},{6 * GIB},{private},{GIB},{1000 * (s + 5)},0,0,16000,{10 * (s + 5)}")
    (folder / "procmem.csv").write_text("\n".join(mem) + "\n", encoding="utf-8")
    gpu = ["epoch,dedicated_bytes,shared_bytes"] + [f"{T0 + s:.3f},{9 * GIB},{GIB // 2}" for s in range(-5, 126)]
    (folder / "gpumem.csv").write_text("\n".join(gpu) + "\n", encoding="utf-8")
    host = ["epoch,host_cpu_pct,process_cpu_pct,disk_busy_pct"] + [f"{T0 + s:.3f},40,20,1" for s in range(-5, 126, 5)]
    (folder / "host.csv").write_text("\n".join(host) + "\n", encoding="utf-8")
    events = [{"t": T0 - 100, "event": "launch", "pid": 4242}, {"t": T0 - 95, "event": "window", "after_s": 5.0,
              "info": {"minimized": False, "foreground": False}},
              {"t": T0 - 3, "event": "first_3d_frame"}, {"t": T0, "event": "camera-pinned"},
              {"t": T0 + 126, "event": "kill", "close_via": "game_window", "graceful": True, "graceful_s": 1.5}]
    (folder / "events.jsonl").write_text("".join(json.dumps(e) + "\n" for e in events), encoding="utf-8")
    markers = [{"t": T0, "event": "t0"}, {"t": T0 + 30, "event": "segment-start", "id": "kitchen-hold-a"},
               {"t": T0 + 75 + hold_b_marker_offset, "event": "segment-start", "id": "kitchen-hold-b"}]
    (folder / "markers.jsonl").write_text("".join(json.dumps(m) + "\n" for m in markers), encoding="utf-8")
    (folder / "video.mp4").write_bytes(b"not a real video")
    fake = hashlib.sha256(b"synthetic layer").hexdigest()
    run = {"schema": "gtavi-bench/run/1", "run_id": "synthetic-native", "process": {"pid": 4242, "name": "victory.exe"},
           "clock": {"frames_epoch_origin_s": ORIGIN}, "console": "series-x", "output_size": [2560, 1440],
           "adapter": "Synthetic GPU",
           "switches": {"VICTORY_DLSS": "1", "VICTORY_DLSS_MODE": "quality", "VICTORY_FRAME_INTERVAL_US": "1000",
                        "VICTORY_FULLSCREEN": "0", "VICTORY_KEYS_FILE": "C:\\some\\where\\keys.txt"},
           "provenance": {"layer_commit": "0123abc", "layer_exe_sha256": fake, "game_exe_sha256": fake}}
    (folder / "run.json").write_text(json.dumps(run, indent=1), encoding="utf-8")
    return folder

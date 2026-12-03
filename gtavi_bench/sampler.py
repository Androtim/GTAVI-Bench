# SPDX-License-Identifier: GPL-3.0-or-later
"""Run-time collectors: one background thread sampling the started process and the host.

Files written into the run folder (read back by runfolder.py):

- procmem.csv: the process's memory counters, hard faults and I/O (collectors.PROCMEM_HEADER)
- host.csv: epoch, host_cpu_pct, busiest_core_pct, disk_busy_pct (busiest physical disk), process_cpu_pct
  (% of all logical processors, from the process's CPU times)
- gpumem.csv: epoch, dedicated_bytes, shared_bytes (PDH GPU Process Memory of the PID)
- gpu.csv: nvidia-smi telemetry, only when enabled and configured

Only counters are read; nothing is sent to the process.
"""
from __future__ import annotations

import ctypes
import os
import shutil
import threading
import time
from ctypes import wintypes as wt
from pathlib import Path

from . import collectors as col


class _FILETIME(ctypes.Structure):
    _fields_ = [("lo", wt.DWORD), ("hi", wt.DWORD)]

    @property
    def v(self) -> int:
        return (self.hi << 32) | self.lo


def _cpu_times(handle) -> int | None:
    c, e, k, u = _FILETIME(), _FILETIME(), _FILETIME(), _FILETIME()
    if not ctypes.windll.kernel32.GetProcessTimes(handle, ctypes.byref(c), ctypes.byref(e), ctypes.byref(k), ctypes.byref(u)):
        return None
    return k.v + u.v          # 100 ns units


class Sampler:
    def __init__(self, run_dir: Path, pid: int, enabled: dict, interval: float = 1.0, nvidia_smi: str = ""):
        self.run, self.pid, self.enabled, self.interval = Path(run_dir), pid, enabled, interval
        self.nvsmi = nvidia_smi or (shutil.which("nvidia-smi") or "")
        self._stop = threading.Event()
        self._thread: threading.Thread | None = None
        self.counts = {"procmem": 0, "host": 0, "gpumem": 0, "gpu": 0}
        self.errors: list[str] = []

    latest_mem: dict = {}           # the latest process-memory row (live display only)

    def on(self, name: str) -> bool:
        return bool(self.enabled.get(name, col.REGISTRY[name].default_on))

    def start(self) -> "Sampler":
        self._thread = threading.Thread(target=self._loop, name="sampler", daemon=True)
        self._thread.start()
        return self

    def stop(self) -> dict:
        self._stop.set()
        if self._thread:
            self._thread.join(timeout=10)
        return {"samples": dict(self.counts), "errors": self.errors[:10]}

    def _loop(self) -> None:
        if not col.IS_WINDOWS:
            return
        k32 = ctypes.windll.kernel32
        k32.OpenProcess.restype = wt.HANDLE
        k32.OpenProcess.argtypes = [wt.DWORD, wt.BOOL, wt.DWORD]
        h = k32.OpenProcess(0x1000 | 0x0400, False, self.pid)   # QUERY_LIMITED | QUERY_INFORMATION (memory counters)
        nproc = os.cpu_count() or 1
        host_pdh = gpu_pdh = None
        files = {}
        try:
            if self.on("host_state"):
                host_pdh = col.Pdh([col.HOST_COUNTERS["cpu_total"], col.HOST_COUNTERS["cpu_cores"],
                                    r"\PhysicalDisk(*)\% Idle Time"])
                files["host"] = open(self.run / "host.csv", "w", encoding="utf-8", newline="\n")
                files["host"].write("epoch,host_cpu_pct,busiest_core_pct,disk_busy_pct,process_cpu_pct\n")
            if self.on("process_memory") and h:
                files["procmem"] = open(self.run / "procmem.csv", "w", encoding="utf-8", newline="\n")
                files["procmem"].write(col.PROCMEM_HEADER + "\n")
            if self.on("gpu_process_memory"):
                gpu_paths = (rf"\GPU Process Memory(pid_{self.pid}_*)\Dedicated Usage",
                             rf"\GPU Process Memory(pid_{self.pid}_*)\Shared Usage")
                gpu_pdh = col.Pdh(list(gpu_paths))
                files["gpumem"] = open(self.run / "gpumem.csv", "w", encoding="utf-8", newline="\n")
                files["gpumem"].write("epoch,dedicated_bytes,shared_bytes\n")
            if self.on("nvidia_smi") and self.nvsmi:
                files["gpu"] = open(self.run / "gpu.csv", "w", encoding="utf-8", newline="\n")
                files["gpu"].write("epoch," + ",".join(col.NVSMI_KEYS) + "\n")
            prev_cpu, prev_t = (_cpu_times(h) if h else None), time.monotonic()
            while not self._stop.wait(self.interval):
                now = time.time()
                if "procmem" in files:
                    row = col.process_sample(h, self.pid)
                    if row:
                        files["procmem"].write(row + "\n")
                        self.counts["procmem"] += 1
                if "host" in files:
                    r = host_pdh.read()
                    cores = {k: v for k, v in (r.get(col.HOST_COUNTERS["cpu_cores"]) or {}).items() if k != "_Total"}
                    idle = {k: v for k, v in (r.get(r"\PhysicalDisk(*)\% Idle Time") or {}).items() if k != "_Total"}
                    busy = max((100.0 - v for v in idle.values()), default=None)
                    cur, mt = (_cpu_times(h) if h else None), time.monotonic()
                    pcpu = None
                    if cur is not None and prev_cpu is not None and mt > prev_t:
                        pcpu = (cur - prev_cpu) / 1e7 / (mt - prev_t) / nproc * 100.0
                    prev_cpu, prev_t = cur, mt
                    tot = r.get(col.HOST_COUNTERS["cpu_total"])

                    def f(v, nd=2):
                        return "" if v is None else f"{max(0.0, v):.{nd}f}"
                    files["host"].write(f"{now:.3f},{f(tot)},{f(max(cores.values()) if cores else None)},{f(busy)},{f(pcpu)}\n")
                    self.counts["host"] += 1
                if "gpumem" in files:
                    r = gpu_pdh.read()
                    ded = sum(r[gpu_paths[0]].values()) if r.get(gpu_paths[0]) else None
                    sha = sum(r[gpu_paths[1]].values()) if r.get(gpu_paths[1]) else None
                    if ded is not None or sha is not None:
                        files["gpumem"].write(f"{now:.3f},{'' if ded is None else int(ded)},{'' if sha is None else int(sha)}\n")
                        self.counts["gpumem"] += 1
                if "gpu" in files:
                    try:
                        for rec in col.nvidia_smi_once(self.nvsmi)[:1]:
                            files["gpu"].write(f"{now:.3f}," + ",".join("" if rec[k] is None else f"{rec[k]:g}" for k in col.NVSMI_KEYS) + "\n")
                            self.counts["gpu"] += 1
                    except (OSError, ValueError) as e:
                        self.errors.append(f"nvidia-smi: {e!r}")
                for fh in files.values():
                    fh.flush()
        except Exception as e:  # noqa: BLE001 - a collector failure must not stop the run; it is recorded
            self.errors.append(repr(e))
        finally:
            for fh in files.values():
                fh.close()
            for p in (host_pdh, gpu_pdh):
                if p:
                    p.close()
            if h:
                k32.CloseHandle(h)

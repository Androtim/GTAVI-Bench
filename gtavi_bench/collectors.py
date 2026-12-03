# SPDX-License-Identifier: GPL-3.0-or-later
"""Optional measurement collectors (plugins) and the pre-test host sampler.

Each collector declares its source, default interval and whether it needs an external tool the
user points to (never bundled). Collectors read Windows counters or files; none of them sends
input, takes focus or captures the desktop. Status in this milestone:

| collector | status | source |
|---|---|---|
| host_state | implemented | GlobalMemoryStatusEx; PDH (CPU total and per core, physical disks, GPU engines, GPU adapter memory, processes) |
| process_memory | implemented | GetProcessMemoryInfo (PROCESS_MEMORY_COUNTERS_EX2), hard faults from the system process list, GetProcessIoCounters |
| gpu_process_memory | implemented | PDH "GPU Process Memory(pid_<pid>_*)" dedicated and shared usage |
| layer_frame_log | implemented (reader) | the layer's per-frame CSV, named by the adapter profile |
| nvidia_smi | implemented, optional | nvidia-smi from the user's driver install (utilisation, clocks, temperature, power); off unless configured |
| presentmon | stub | PresentMon CSV (present and display intervals, CPU/GPU busy); user-supplied executable |
| shader_compiles | stub | layer log lines that count pipeline compiles (pattern per adapter profile) |
| video | stub here | Windows Graphics Capture of the game window (run-time only) |
"""
from __future__ import annotations

import csv
import ctypes
import io
import subprocess
import sys
import time
from ctypes import wintypes as w
from dataclasses import dataclass
from statistics import median

from . import sysinfo

IS_WINDOWS = sys.platform == "win32"
MIB = float(1 << 20)


@dataclass(frozen=True)
class CollectorInfo:
    name: str
    status: str            # implemented | stub
    source: str
    interval_s: float | None
    external_tool: str | None = None
    default_on: bool = True


REGISTRY = {c.name: c for c in [
    CollectorInfo("host_state", "implemented", "GlobalMemoryStatusEx + PDH counters", 1.0),
    CollectorInfo("process_memory", "implemented", "GetProcessMemoryInfo + system process list + GetProcessIoCounters", 1.0),
    CollectorInfo("gpu_process_memory", "implemented", "PDH GPU Process Memory", 1.0),
    CollectorInfo("layer_frame_log", "implemented", "layer per-frame CSV (adapter profile frame_log)", None),
    CollectorInfo("nvidia_smi", "implemented", "nvidia-smi --query-gpu", 1.0, external_tool="nvidia-smi", default_on=False),
    CollectorInfo("presentmon", "implemented", "PresentMon CSV (displayed presents, for frame generation)", None, external_tool="PresentMon", default_on=False),
    CollectorInfo("shader_compiles", "stub", "layer log pattern", None),
    CollectorInfo("video", "stub", "Windows Graphics Capture of the game window", None),
]}


# ---------------------------------------------------------------- PDH (performance counters)

class _FMT(ctypes.Structure):
    _fields_ = [("CStatus", w.DWORD), ("pad", w.DWORD), ("doubleValue", ctypes.c_double)]


class _ITEM(ctypes.Structure):
    _fields_ = [("szName", ctypes.c_wchar_p), ("FmtValue", _FMT)]


class Pdh:
    """English counter paths (locale-independent); wildcard instances read as {instance: value}."""
    DOUBLE = 0x200

    def __init__(self, paths: list[str]):
        self.pdh = ctypes.WinDLL("pdh")
        self.q = ctypes.c_void_p()
        if self.pdh.PdhOpenQueryW(None, None, ctypes.byref(self.q)) != 0:
            raise OSError("PdhOpenQuery failed")
        self.counters = {}
        for p in paths:
            h = ctypes.c_void_p()
            if self.pdh.PdhAddEnglishCounterW(self.q, p, None, ctypes.byref(h)) == 0:
                self.counters[p] = h
        self.pdh.PdhCollectQueryData(self.q)

    def read(self) -> dict:
        self.pdh.PdhCollectQueryData(self.q)
        out = {}
        for p, h in self.counters.items():
            if "*" in p:
                size, count = w.DWORD(0), w.DWORD(0)
                self.pdh.PdhGetFormattedCounterArrayW(h, self.DOUBLE, ctypes.byref(size), ctypes.byref(count), None)
                if not size.value:
                    out[p] = {}
                    continue
                buf = ctypes.create_string_buffer(size.value)
                if self.pdh.PdhGetFormattedCounterArrayW(h, self.DOUBLE, ctypes.byref(size), ctypes.byref(count), buf) != 0:
                    out[p] = {}
                    continue
                items = ctypes.cast(buf, ctypes.POINTER(_ITEM))
                vals = {}
                for i in range(count.value):
                    it = items[i]
                    if it.FmtValue.CStatus in (0, 1):
                        vals[it.szName] = vals.get(it.szName, 0.0) + it.FmtValue.doubleValue
                out[p] = vals
            else:
                v = _FMT()
                ok = self.pdh.PdhGetFormattedCounterValue(h, self.DOUBLE, None, ctypes.byref(v)) == 0
                out[p] = v.doubleValue if ok and v.CStatus in (0, 1) else None
        return out

    def close(self):
        self.pdh.PdhCloseQuery(self.q)


HOST_COUNTERS = {
    "cpu_total": r"\Processor(_Total)\% Processor Time",
    "cpu_cores": r"\Processor(*)\% Processor Time",
    "disk_read": r"\PhysicalDisk(*)\Disk Read Bytes/sec",
    "disk_write": r"\PhysicalDisk(*)\Disk Write Bytes/sec",
    "disk_queue": r"\PhysicalDisk(*)\Current Disk Queue Length",
    "gpu_engine": r"\GPU Engine(*)\Utilization Percentage",
    "gpu_dedicated": r"\GPU Adapter Memory(*)\Dedicated Usage",
    "proc_cpu": r"\Process(*)\% Processor Time",
    "proc_private_ws": r"\Process(*)\Working Set - Private",
}


def host_sample(pdh: Pdh) -> dict:
    """One host sample: memory, CPU, disks, GPU (system-wide), processes (names only)."""
    r = {k: v for k, v in zip(HOST_COUNTERS, (pdh.read().get(p) for p in HOST_COUNTERS.values()))}
    ms = sysinfo.memory_status() or {}
    cores = {k: v for k, v in (r.get("cpu_cores") or {}).items() if k != "_Total"}
    engines = r.get("gpu_engine") or {}
    eng3d = sum(v for k, v in engines.items() if k.endswith("engtype_3D"))
    nproc = max(1, len(cores))
    procs = {k: v for k, v in (r.get("proc_cpu") or {}).items() if k not in ("_Total", "Idle")}
    ws = {k: v for k, v in (r.get("proc_private_ws") or {}).items() if k not in ("_Total",)}

    def disks(key):
        return {k: v for k, v in (r.get(key) or {}).items() if k != "_Total"}
    return {
        "t": time.time(),
        "available_physical_mib": ms.get("avail_phys", 0) / MIB if ms else None,
        "commit_headroom_mib": ms.get("commit_avail", 0) / MIB if ms else None,
        "cpu_total_pct": r.get("cpu_total"),
        "cpu_core_pct": cores,
        "gpu_3d_utilisation_pct": min(100.0, eng3d) if engines else None,
        "gpu_dedicated_in_use_mib": sum((r.get("gpu_dedicated") or {}).values()) / MIB if r.get("gpu_dedicated") else None,
        "disk_read_bytes_per_s": disks("disk_read"),
        "disk_write_bytes_per_s": disks("disk_write"),
        "disk_queue": disks("disk_queue"),
        "top_cpu": sorted(((k, v / nproc) for k, v in procs.items()), key=lambda x: -x[1])[:5],
        "top_private_ws_mib": sorted(((k, v / MIB) for k, v in ws.items()), key=lambda x: -x[1])[:5],
    }


def _stat(vals: list[float], nd=1) -> dict:
    vals = [v for v in vals if v is not None]
    if not vals:
        return {"status": "not_measured", "median": None, "peak": None, "samples": 0}
    return {"status": "measured", "median": round(median(vals), nd), "peak": round(max(vals), nd), "samples": len(vals)}


def _min_stat(vals: list[float], nd=0) -> dict:
    vals = [v for v in vals if v is not None]
    if not vals:
        return {"status": "not_measured", "median": None, "lowest": None, "samples": 0}
    return {"status": "measured", "median": round(median(vals), nd), "lowest": round(min(vals), nd), "samples": len(vals)}


def summarize_pretest(samples: list[dict], seconds: float) -> dict:
    """Median/max (or lowest, for headroom) over the pre-test window. Process names only."""
    disks = sorted({d for s in samples for d in s.get("disk_read_bytes_per_s", {})})
    top_cpu, top_ws = {}, {}
    for s in samples:
        for name, v in s.get("top_cpu", []):
            top_cpu.setdefault(name.split("#")[0], []).append(v)
        for name, v in s.get("top_private_ws_mib", []):
            top_ws.setdefault(name.split("#")[0], []).append(v)
    return {
        "label": "before test (secondary: machine-wide, not the game)",
        "window_s": seconds,
        "samples": len(samples),
        "available_physical_mib": _min_stat([s["available_physical_mib"] for s in samples]),
        "commit_headroom_mib": _min_stat([s["commit_headroom_mib"] for s in samples]),
        "cpu_total_pct": _stat([s["cpu_total_pct"] for s in samples]),
        "cpu_busiest_core_pct": _stat([max(s["cpu_core_pct"].values()) if s["cpu_core_pct"] else None for s in samples]),
        "gpu_3d_utilisation_pct": _stat([s["gpu_3d_utilisation_pct"] for s in samples]),
        "gpu_dedicated_in_use_mib": _stat([s["gpu_dedicated_in_use_mib"] for s in samples], nd=0),
        "disks": {d: {"read_mib_per_s": _stat([s["disk_read_bytes_per_s"].get(d, 0) / MIB for s in samples], nd=2),
                      "write_mib_per_s": _stat([s["disk_write_bytes_per_s"].get(d, 0) / MIB for s in samples], nd=2),
                      "queue": _stat([s["disk_queue"].get(d, 0) for s in samples], nd=1)} for d in disks},
        "top_processes_cpu_pct": [{"name": k, "median": round(median(v), 1)} for k, v in
                                  sorted(top_cpu.items(), key=lambda kv: -median(kv[1]))[:5]],
        "top_processes_private_ws_mib": [{"name": k, "median": round(median(v), 0)} for k, v in
                                         sorted(top_ws.items(), key=lambda kv: -median(kv[1]))[:5]],
    }


def pretest(seconds: float = 12.0, interval: float = 1.0) -> dict:
    """Sample the host for `seconds` before a launch (reads counters only)."""
    if not IS_WINDOWS:
        return {"label": "before test", "window_s": 0, "samples": 0, "status": "not_measured"}
    pdh = Pdh(list(HOST_COUNTERS.values()))
    samples = []
    try:
        end = time.monotonic() + seconds
        time.sleep(min(interval, 1.0))
        while time.monotonic() < end:
            samples.append(host_sample(pdh))
            time.sleep(interval)
    finally:
        pdh.close()
    return summarize_pretest(samples, seconds)


# ---------------------------------------------------------------- per-process memory (run time)

class PMC_EX2(ctypes.Structure):
    _fields_ = [("cb", w.DWORD), ("PageFaultCount", w.DWORD), ("PeakWorkingSetSize", ctypes.c_size_t),
                ("WorkingSetSize", ctypes.c_size_t), ("QuotaPeakPagedPoolUsage", ctypes.c_size_t),
                ("QuotaPagedPoolUsage", ctypes.c_size_t), ("QuotaPeakNonPagedPoolUsage", ctypes.c_size_t),
                ("QuotaNonPagedPoolUsage", ctypes.c_size_t), ("PagefileUsage", ctypes.c_size_t),
                ("PeakPagefileUsage", ctypes.c_size_t), ("PrivateUsage", ctypes.c_size_t),
                ("PrivateWorkingSetSize", ctypes.c_size_t), ("SharedCommitUsage", ctypes.c_ulonglong)]


class IO_COUNTERS(ctypes.Structure):
    _fields_ = [(n, ctypes.c_ulonglong) for n in ("ReadOperationCount", "WriteOperationCount", "OtherOperationCount",
                                                  "ReadTransferCount", "WriteTransferCount", "OtherTransferCount")]


PROCMEM_HEADER = ("epoch,working_set,private_working_set,private_bytes,shared_commit,page_faults,host_pages_input_s,"
                  "host_page_reads_s,host_available_mb,proc_hard_faults,io_read_bytes,io_write_bytes")


def hard_faults(pid: int) -> int | None:
    """Cumulative hard faults of `pid` from SYSTEM_PROCESS_INFORMATION (no handle to the process)."""
    ntdll = ctypes.WinDLL("ntdll")
    ntdll.NtQuerySystemInformation.argtypes = [ctypes.c_ulong, ctypes.c_void_p, ctypes.c_ulong, ctypes.POINTER(ctypes.c_ulong)]
    size = 4 << 20
    while True:
        buf, need = ctypes.create_string_buffer(size), ctypes.c_ulong()
        st = ntdll.NtQuerySystemInformation(5, buf, size, ctypes.byref(need))
        if st == -0x3FFFFFFC:          # STATUS_INFO_LENGTH_MISMATCH
            size = max(need.value, size) * 2
            continue
        if st < 0:
            return None
        break
    raw, at = buf.raw, 0
    while True:   # x64 offsets: NextEntryOffset 0, HardFaultCount 16, UniqueProcessId 80
        if int.from_bytes(raw[at + 80:at + 88], "little") == pid:
            return int.from_bytes(raw[at + 16:at + 20], "little")
        nxt = int.from_bytes(raw[at:at + 4], "little")
        if not nxt:
            return None
        at += nxt


def process_sample(handle, pid: int) -> str | None:
    """One procmem.csv row for an open PROCESS_QUERY_LIMITED_INFORMATION handle."""
    k32, psapi = ctypes.windll.kernel32, ctypes.windll.psapi
    m = PMC_EX2()
    m.cb = ctypes.sizeof(m)
    if not psapi.GetProcessMemoryInfo(handle, ctypes.byref(m), m.cb):
        return None
    io_ = IO_COUNTERS()
    has_io = bool(k32.GetProcessIoCounters(handle, ctypes.byref(io_)))
    ms = sysinfo.memory_status() or {}
    hf = hard_faults(pid)
    return (f"{time.time():.3f},{m.WorkingSetSize},{m.PrivateWorkingSetSize},{m.PrivateUsage},{m.SharedCommitUsage},"
            f"{m.PageFaultCount},,,{ms.get('avail_phys', 0) / MIB:.0f},{'' if hf is None else hf},"
            f"{io_.ReadTransferCount if has_io else ''},{io_.WriteTransferCount if has_io else ''}")


# ---------------------------------------------------------------- nvidia-smi (optional external tool)

NVSMI_FIELDS = ("utilization.gpu", "clocks.gr", "clocks.mem", "temperature.gpu", "power.draw", "memory.used", "memory.total")
NVSMI_KEYS = ("gpu_util_pct", "gpu_clock_mhz", "mem_clock_mhz", "gpu_temp_c", "gpu_power_w", "vram_used_mib", "vram_total_mib")


def parse_nvidia_smi(text: str) -> list[dict]:
    """Rows of `nvidia-smi --query-gpu=<NVSMI_FIELDS> --format=csv,noheader,nounits`."""
    out = []
    for row in csv.reader(io.StringIO(text)):
        if len(row) != len(NVSMI_FIELDS):
            continue
        rec = {}
        for k, v in zip(NVSMI_KEYS, row):
            v = v.strip()
            try:
                rec[k] = float(v)
            except ValueError:
                rec[k] = None    # "[N/A]" and similar
        out.append(rec)
    return out


def nvidia_smi_once(exe: str) -> list[dict]:
    r = subprocess.run([exe, f"--query-gpu={','.join(NVSMI_FIELDS)}", "--format=csv,noheader,nounits"],
                       capture_output=True, text=True, timeout=10, creationflags=0x08000000 if IS_WINDOWS else 0)
    return parse_nvidia_smi(r.stdout) if r.returncode == 0 else []


def collectors_status(enabled: dict | None = None) -> list[dict]:
    """The report's `collectors` list before data is attached (status per collector)."""
    enabled = enabled or {}
    out = []
    for c in REGISTRY.values():
        on = enabled.get(c.name, c.default_on)
        out.append({"name": c.name, "implementation": c.status, "enabled": bool(on and c.status == "implemented"),
                    "source": c.source, "interval_s": c.interval_s, "external_tool": c.external_tool})
    return out

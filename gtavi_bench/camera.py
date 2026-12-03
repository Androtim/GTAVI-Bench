# SPDX-License-Identifier: GPL-3.0-or-later
"""Pin the rendered camera (and the game clock) of the started process, in its memory only.

The addresses come from a **local camera map** for one game build (config `[camera] map`), which
is not distributed with this repository. The game file on disk is never changed. The process is
suspended for the microseconds of each write so no thread runs a half-written instruction;
original bytes are verified before patching and restored at the end of the path.

Map file (JSON, schema `gtavi-bench/camera-map/1`), all addresses as hex strings at the image's
preferred base:

    {"schema": "gtavi-bench/camera-map/1", "game_build": "<label>", "game_exe_sha256": "<optional>",
     "preferred_base": "0x...",
     "frame": {"va": "0x...", "size": 64, "position_floats": [12, 13, 14], "forward_floats": [4, 5, 6],
               "compare_skip": [15]},
     "sites": [{"name": "...", "va": "0x...", "original": "<hex>", "patch": "<hex, same length>"}],
     "clock": {"paused_flag_va": "0x...", "hms_va": "0x..."},          (optional)
     "poses": {"<path pose id>": "<hex of the frame bytes>"}}          (optional)

Writing the sites' patch bytes stops the title's per-frame camera writes; the frame bytes are
then set to the pose (or left at the current view when the map has no bytes for that pose).
The image base of the running title is read from the layer's log with the adapter profile's
`[camera] base_log_regex`.
"""
from __future__ import annotations

import ctypes
import json
import re
import struct
import threading
import time
from ctypes import wintypes as wt
from pathlib import Path

MAP_SCHEMA = "gtavi-bench/camera-map/1"
ACCESS = 0x0008 | 0x0010 | 0x0020 | 0x0400 | 0x0800   # VM_OPERATION|VM_READ|VM_WRITE|QUERY_INFORMATION|SUSPEND_RESUME
HOLD_HEADER = "t,elapsed,x,y,z,fx,fy,fz,fov,clock_flag,clock_hms,max_abs_dev,identical,ux,uy,uz"


def _hex(v) -> int:
    return int(v, 16) if isinstance(v, str) else int(v)


def load_map(path: Path) -> dict:
    d = json.loads(Path(path).read_text(encoding="utf-8"))
    problems = []
    if d.get("schema") != MAP_SCHEMA:
        problems.append(f"schema must be {MAP_SCHEMA}")
    if "frame" not in d or "va" not in d.get("frame", {}):
        problems.append("frame.va missing")
    for s in d.get("sites", []):
        if len(bytes.fromhex(s["original"])) != len(bytes.fromhex(s["patch"])):
            problems.append(f"site {s.get('name')}: patch and original differ in length")
    if not d.get("sites"):
        problems.append("no sites")
    if problems:
        raise ValueError(f"camera map {Path(path).name}: " + "; ".join(problems))
    return d


def base_from_log(log: Path, regex: str, max_lines: int = 4000) -> int | None:
    rx = re.compile(regex)
    try:
        with open(log, "rb") as f:
            for _ in range(max_lines):
                line = f.readline()
                if not line:
                    break
                m = rx.search(line.decode("utf-8", errors="replace"))
                if m:
                    return int(m.group(1), 16)
    except OSError:
        return None
    return None


class ProcessMemory:
    """Read/write another process's memory (the one the harness started)."""

    def __init__(self, pid: int):
        self.k32 = ctypes.WinDLL("kernel32", use_last_error=True)
        self.ntdll = ctypes.WinDLL("ntdll")
        k = self.k32
        k.OpenProcess.restype = wt.HANDLE
        k.OpenProcess.argtypes = [wt.DWORD, wt.BOOL, wt.DWORD]
        k.ReadProcessMemory.argtypes = [wt.HANDLE, ctypes.c_void_p, ctypes.c_void_p, ctypes.c_size_t, ctypes.POINTER(ctypes.c_size_t)]
        k.WriteProcessMemory.argtypes = [wt.HANDLE, ctypes.c_void_p, ctypes.c_void_p, ctypes.c_size_t, ctypes.POINTER(ctypes.c_size_t)]
        k.VirtualProtectEx.argtypes = [wt.HANDLE, ctypes.c_void_p, ctypes.c_size_t, wt.DWORD, ctypes.POINTER(wt.DWORD)]
        k.FlushInstructionCache.argtypes = [wt.HANDLE, ctypes.c_void_p, ctypes.c_size_t]
        k.CloseHandle.argtypes = [wt.HANDLE]
        self.ntdll.NtSuspendProcess.argtypes = [wt.HANDLE]
        self.ntdll.NtResumeProcess.argtypes = [wt.HANDLE]
        self.pid = pid
        self.h = k.OpenProcess(ACCESS, False, pid)
        if not self.h:
            raise OSError(f"OpenProcess({pid}) failed: {ctypes.get_last_error()}")
        self.lock = threading.Lock()

    def close(self):
        if self.h:
            self.k32.CloseHandle(self.h)
            self.h = None

    def read(self, addr: int, n: int) -> bytes:
        buf, got = ctypes.create_string_buffer(n), ctypes.c_size_t()
        if not self.k32.ReadProcessMemory(self.h, ctypes.c_void_p(addr), buf, n, ctypes.byref(got)) or got.value != n:
            raise OSError(f"read {n} bytes at {addr:#x} failed: {ctypes.get_last_error()}")
        return buf.raw

    def write(self, addr: int, data: bytes, code: bool) -> None:
        old = wt.DWORD()
        if code and not self.k32.VirtualProtectEx(self.h, ctypes.c_void_p(addr), len(data), 0x40, ctypes.byref(old)):
            raise OSError(f"VirtualProtectEx {addr:#x} failed: {ctypes.get_last_error()}")
        got = ctypes.c_size_t()
        ok = self.k32.WriteProcessMemory(self.h, ctypes.c_void_p(addr), data, len(data), ctypes.byref(got))
        err = ctypes.get_last_error()
        if code:
            self.k32.VirtualProtectEx(self.h, ctypes.c_void_p(addr), len(data), old.value, ctypes.byref(wt.DWORD()))
            self.k32.FlushInstructionCache(self.h, ctypes.c_void_p(addr), len(data))
        if not ok or got.value != len(data):
            raise OSError(f"write {len(data)} bytes at {addr:#x} failed: {err}")

    def suspended(self):
        mem = self

        class _S:
            def __enter__(self):
                mem.ntdll.NtSuspendProcess(mem.h)

            def __exit__(self, *exc):
                mem.ntdll.NtResumeProcess(mem.h)
        return _S()


class CameraPin:
    """Pin, read back (4 Hz into camera-hold.csv) and restore, for one started process."""

    def __init__(self, cmap: dict, pid: int, base: int, log=None):
        self.m = cmap
        self.mem = ProcessMemory(pid)
        self.base = base
        self.pref = _hex(cmap.get("preferred_base", "0x0"))
        self.log = log or (lambda **ev: None)
        fr = cmap["frame"]
        self.frame_va, self.frame_size = _hex(fr["va"]), int(fr.get("size", 64))
        self.pos_idx = fr.get("position_floats", [12, 13, 14])
        self.fwd_idx = fr.get("forward_floats", [4, 5, 6])   # rows right/forward/up, then position
        self.up_idx = fr.get("up_floats", [8, 9, 10])
        self.fov_va = _hex(cmap["fov_va"]) if cmap.get("fov_va") else None   # the FOV is not in the frame
        self.skip = set(fr.get("compare_skip", [15]))
        self.sites = [(s["name"], _hex(s["va"]), bytes.fromhex(s["original"]), bytes.fromhex(s["patch"])) for s in cmap["sites"]]
        ck = cmap.get("clock") or {}
        self.clock_flag_va = _hex(ck["paused_flag_va"]) if ck.get("paused_flag_va") else None
        self.clock_hms_va = _hex(ck["hms_va"]) if ck.get("hms_va") else None
        self.ref: bytes | None = None
        self.clock_before: int | None = None
        self._stop = threading.Event()
        self._thread: threading.Thread | None = None
        self.samples = 0
        self.changed = 0
        self.max_dev = 0.0

    def a(self, va: int) -> int:
        return self.base + (va - self.pref)

    def site_state(self) -> dict:
        out = {}
        for name, va, orig, patch in self.sites:
            cur = self.mem.read(self.a(va), len(orig))
            out[name] = "original" if cur == orig else "patched" if cur == patch else "unknown"
        return out

    def clock(self) -> tuple[int | None, str]:
        flag = self.mem.read(self.a(self.clock_flag_va), 1)[0] if self.clock_flag_va else None
        hms = ":".join(map(str, struct.unpack("<3i", self.mem.read(self.a(self.clock_hms_va), 12)))) if self.clock_hms_va else ""
        return flag, hms

    def pin(self, pose: str | None, freeze_clock: bool) -> dict:
        st = self.site_state()
        bad = [n for n, s in st.items() if s == "unknown"]
        if bad:
            raise RuntimeError(f"unexpected bytes at camera sites {bad}: wrong game build or map; not patching")
        preset = bytes.fromhex(self.m["poses"][pose]) if pose and pose in (self.m.get("poses") or {}) else None
        if preset is not None and len(preset) != self.frame_size:
            raise RuntimeError(f"pose {pose}: {len(preset)} bytes, the frame has {self.frame_size}")
        with self.mem.lock, self.mem.suspended():
            for _, va, orig, patch in self.sites:
                if self.mem.read(self.a(va), len(orig)) == orig:
                    self.mem.write(self.a(va), patch, code=True)
            if preset is not None:
                self.mem.write(self.a(self.frame_va), preset, code=False)
            if freeze_clock and self.clock_flag_va:
                self.clock_before = self.mem.read(self.a(self.clock_flag_va), 1)[0]
                self.mem.write(self.a(self.clock_flag_va), b"\x01", code=False)
            self.ref = self.mem.read(self.a(self.frame_va), self.frame_size)
        ev = {"sites": self.site_state(), "pose": pose, "pose_bytes": "map" if preset is not None else "current view",
              "clock_frozen": bool(freeze_clock and self.clock_flag_va)}
        self.log(event="camera-pinned", **ev)
        return ev

    def set_pose(self, pose: str | None) -> bool:
        """Move the pinned camera to another pose of the map (between segments). A pose the map does not
        have (not scouted yet) leaves the camera where it is; the report flags such shots."""
        if self.ref is None:
            return False
        raw = (self.m.get("poses") or {}).get(pose or "")
        if not raw:
            self.log(event="camera-pose", pose=pose, applied=False, note="no bytes for this pose in the camera map")
            return False
        data = bytes.fromhex(raw)
        if data == self.ref:
            return True
        with self.mem.lock, self.mem.suspended():
            self.mem.write(self.a(self.frame_va), data, code=False)
            self.ref = self.mem.read(self.a(self.frame_va), self.frame_size)
        self.log(event="camera-pose", pose=pose, applied=True)
        return True

    def _floats(self, raw: bytes) -> tuple:
        return struct.unpack(f"<{len(raw) // 4}f", raw)

    def start_readback(self, csv_path: Path, interval: float = 0.25) -> None:
        def loop():
            t0 = time.time()
            with open(csv_path, "w", encoding="utf-8", newline="\n") as f:
                f.write(HOLD_HEADER + "\n")
                while not self._stop.is_set():
                    try:
                        with self.mem.lock:
                            raw = self.mem.read(self.a(self.frame_va), self.frame_size)
                            flag, hms = self.clock()
                            fov = struct.unpack("<f", self.mem.read(self.a(self.fov_va), 4))[0] if self.fov_va else None
                            ref = self.ref
                    except OSError:
                        break
                    fa, fb = self._floats(raw), self._floats(ref)
                    dev = max((abs(x - y) for i, (x, y) in enumerate(zip(fa, fb)) if i not in self.skip), default=0.0)
                    same = raw == ref
                    self.samples += 1
                    self.changed += 0 if same else 1
                    self.max_dev = max(self.max_dev, dev)
                    now = time.time()
                    pos = [fa[i] for i in self.pos_idx]
                    fwd = [fa[i] for i in self.fwd_idx]
                    up = [fa[i] for i in self.up_idx]
                    f.write(f"{now:.3f},{now - t0:.2f},{pos[0]:.4f},{pos[1]:.4f},{pos[2]:.4f},{fwd[0]:.5f},{fwd[1]:.5f},"
                            f"{fwd[2]:.5f},{'' if fov is None else f'{fov:.4f}'},{'' if flag is None else flag},{hms},"
                            f"{dev:.6g},{int(same)},{up[0]:.5f},{up[1]:.5f},{up[2]:.5f}\n")
                    f.flush()
                    self._stop.wait(interval)
        self._thread = threading.Thread(target=loop, name="camera-readback", daemon=True)
        self._thread.start()

    def stop_readback(self) -> dict:
        self._stop.set()
        if self._thread:
            self._thread.join(timeout=5)
        return {"samples": self.samples, "changed_samples": self.changed, "max_abs_dev": self.max_dev}

    def restore(self) -> dict:
        try:
            with self.mem.lock, self.mem.suspended():
                if self.clock_before is not None:
                    self.mem.write(self.a(self.clock_flag_va), bytes([self.clock_before]), code=False)
                for _, va, orig, patch in self.sites:
                    if self.mem.read(self.a(va), len(patch)) == patch:
                        self.mem.write(self.a(va), orig, code=True)
            st = self.site_state()
        except OSError as e:
            st = {"error": repr(e)}
        self.log(event="camera-restored", sites=st)
        self.mem.close()
        return st

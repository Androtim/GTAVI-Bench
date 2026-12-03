# SPDX-License-Identifier: GPL-3.0-or-later
"""TEST-ONLY stand-in for "compatibility layer + game": a tiny process that behaves like one on the
interfaces the harness uses, so the launch sequence can be tested end to end without the real game
or any real layer. It is never part of a benchmark.

    python -I fakegame.py play <game exe> --set NAME=VALUE ...     (reference-profile form)
    python -I fakegame.py run <game exe> --execute                 (generic form)

What it emulates:
- prints `Log: <path>` first, then writes a play log with UTC-stamped lines: the image-base line, the
  effective switches line (derived from the settings file it was given, as the layer reports
  them), the window size, and a stats line every second ('... fps, ... ms/frame (...), <n>
  draws/frame, dropped N draws or dispatches (0 being made)');
- a per-frame CSV `frame,elapsed_ms,frame_ms,draws` at the path of {P}_BENCH_CSV, about 60 rows a
  second, flushed every few rows;
- the scripted-key file ({P}_KEYS_FILE): in the "menu" phase (20 draws a frame) it waits for an
  Enter line, then "loads" for 0.5 s (0 draws) and enters the "world" (3000 draws a frame);
- a camera block in its own memory at known offsets (CAMERA_* below): while the call bytes at
  SITE_MAIN are the original ones it rewrites the frame every frame (the camera moves); patched,
  it stops. A clock advances once a second unless the pause flag is set;
- a hidden top-level window (never shown, never activated) that closes the process on WM_CLOSE;
  on that close it saves a "pipeline cache" into {P}_CACHE_DIR, as the layer does;
- it exits by itself after FAKEGAME_MAX_S seconds (default 300) whatever happens.
"""
from __future__ import annotations

import ctypes
import os
import struct
import sys
import threading
import time
from ctypes import wintypes as wt
from datetime import datetime, timezone
from pathlib import Path

PREFERRED = 0x140000000
SITE_MAIN, SITE_ALT, FRAME, CLOCK_FLAG, CLOCK_HMS, BLOCK = 0x10, 0x20, 0x40, 0x90, 0xA0, 0x100
SITE_MAIN_BYTES = bytes.fromhex("e881d84504")
SITE_ALT_BYTES = bytes.fromhex("e8dd0f3305")
NOP5 = bytes.fromhex("0f1f440000")
MENU_DRAWS, WORLD_DRAWS = 20, 3000
RES = {"1440": (2560, 1440), "4k": (3840, 2160)}


def ts() -> str:
    return datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%S.%f") + "Z"


def parse(argv: list[str]) -> tuple[str, dict]:
    mode, sets, i = argv[0], {}, 2
    while i < len(argv):
        if argv[i] == "--set" and i + 1 < len(argv):
            k, _, v = argv[i + 1].partition("=")
            sets[k] = v
            i += 2
        else:
            i += 1
    return mode, sets


def effective_switches(sets: dict, home: Path) -> tuple[str, dict, tuple[int, int]]:
    menu = {}
    f = home / "victory-settings.txt"
    if f.is_file():
        for line in f.read_text(encoding="utf-8").splitlines():
            if "=" in line and not line.startswith("#"):
                k, v = line.split("=", 1)
                menu[k.strip()] = v.strip()
    sw = {k: v for k, v in sets.items() if k.startswith("VICTORY_") and not k.endswith(("_FILE", "_CSV"))}
    dlss = menu.get("VICTORY_MENU_DLSS", "off")
    if dlss != "off":
        sw["VICTORY_DLSS"], sw["VICTORY_DLSS_MODE"] = "1", dlss
    fps = int(menu.get("VICTORY_MENU_FPS", "60"))
    sw["VICTORY_FRAME_INTERVAL_US"] = str(round(1_000_000 / fps)) if fps < 1000 else "0"
    fg = menu.get("VICTORY_MENU_FRAMEGEN", "0")
    if fg != "0":
        sw["VICTORY_FRAMEGEN"], sw["VICTORY_FRAMEGEN_X"] = "1", fg
    console = menu.get("VICTORY_MENU_CONSOLE", "series-x")
    size = RES.get(menu.get("VICTORY_MENU_RES", "1440"), (2560, 1440)) if console == "series-x" else (1920, 1080)
    return console, sw, size


class Game:
    def __init__(self, mode: str, sets: dict):
        self.mode, self.sets = mode, sets
        self.home = Path(os.environ.get("VICTORY_HOME") or Path.cwd())
        self.cache = os.environ.get("VICTORY_CACHE_DIR")
        self.stop = threading.Event()
        self.block = ctypes.create_string_buffer(BLOCK)
        self.base = ctypes.addressof(self.block) - 0x0   # VA = PREFERRED + offset <-> base + offset
        ctypes.memmove(self.base + SITE_MAIN, SITE_MAIN_BYTES, 5)
        ctypes.memmove(self.base + SITE_ALT, SITE_ALT_BYTES, 5)
        logs = self.home / "logs"
        logs.mkdir(parents=True, exist_ok=True)
        self.log_path = logs / f"play-{os.getpid()}.log"
        self.log = open(self.log_path, "w", encoding="utf-8", newline="\n")

    def line(self, text: str) -> None:
        self.log.write(f"{ts()}  INFO {text}\n")
        self.log.flush()

    def camera_tick(self, t: float) -> None:
        if ctypes.string_at(self.base + SITE_MAIN, 5) == SITE_MAIN_BYTES:
            yaw = t * 0.5
            rows = [(1.0, 0.0, 0.0, 0.0), (0.0, 1.0, 0.0, 0.0), (0.0, 0.0, 1.0, 0.0), (10.0 + yaw, -5.0, 7.5, 0.0)]
            ctypes.memmove(self.base + FRAME, struct.pack("<16f", *[v for r in rows for v in r]), 64)

    def clock_tick(self) -> None:
        if ctypes.string_at(self.base + CLOCK_FLAG, 1) == b"\x00":
            h, m, s = struct.unpack("<3i", ctypes.string_at(self.base + CLOCK_HMS, 12))
            s += 1
            m, s = m + s // 60, s % 60
            ctypes.memmove(self.base + CLOCK_HMS, struct.pack("<3i", (h + m // 60) % 24, m % 60, s), 12)

    def frames(self) -> None:
        csv_path = self.sets.get("VICTORY_BENCH_CSV")
        keys_path = self.sets.get("VICTORY_KEYS_FILE")
        out = open(csv_path, "w", encoding="utf-8", newline="\n") if csv_path else None
        if out:
            out.write("frame,elapsed_ms,frame_ms,draws\n")
            out.flush()
        keys_pos, entered_at, n = 0, None, 0
        t_first = last = time.perf_counter()
        next_stats = next_clock = next_keys = t_first
        while not self.stop.is_set():
            time.sleep(0.016)
            now = time.perf_counter()
            if keys_path and now >= next_keys:
                next_keys = now + 0.05
                try:
                    with open(keys_path, encoding="utf-8") as f:
                        f.seek(keys_pos)
                        new = f.read()
                        keys_pos = f.tell()
                except OSError:
                    new = ""
                if entered_at is None and any(l.split()[:1] == ["Enter"] for l in new.splitlines()):
                    entered_at = now
                    self.line("victory_hle::gameinput: scripted key Enter")
            if self.mode == "run" and entered_at is None:
                entered_at = t_first   # the generic form has no key file: straight into the world
            draws = MENU_DRAWS if entered_at is None else 0 if now - entered_at < 0.5 else WORLD_DRAWS
            frame_ms = (now - last) * 1000.0
            last = now
            n += 1
            if out:
                out.write(f"{n},{(now - t_first) * 1000.0:.3f},{frame_ms:.3f},{draws}\n")
                if n % 5 == 0:
                    out.flush()
            self.camera_tick(now - t_first)
            if now >= next_clock:
                next_clock = now + 1.0
                self.clock_tick()
            if now >= next_stats:
                next_stats = now + 1.0
                # pipelines are still being made during the first 2 s in the world (the ready detector waits)
                making = 2 if entered_at is not None and now - entered_at < 2.5 else 0
                self.line(f"victory_gpu::host: 60.0 fps, {frame_ms:.1f} ms/frame (cpu 1.0 ms), {draws} draws/frame, "
                          f"dropped 300 draws or dispatches ({making} being made)")
        if out:
            out.close()

    def save_cache(self) -> None:
        if not self.cache:
            return
        p = Path(self.cache) / "pipelines"
        p.mkdir(parents=True, exist_ok=True)
        (p / "known-pipelines.bin").write_bytes(b"\x01" * 4096)
        (p / "host-pipelines.bin").write_bytes(b"\x02" * (1 << 20) + b"\x03" * 4096)

    def window_loop(self) -> None:
        user32 = ctypes.WinDLL("user32", use_last_error=True)
        k32 = ctypes.WinDLL("kernel32")
        LRESULT = ctypes.c_ssize_t
        WNDPROC = ctypes.WINFUNCTYPE(LRESULT, wt.HWND, wt.UINT, wt.WPARAM, wt.LPARAM)
        user32.DefWindowProcW.argtypes = [wt.HWND, wt.UINT, wt.WPARAM, wt.LPARAM]
        user32.DefWindowProcW.restype = LRESULT
        user32.DestroyWindow.argtypes = [wt.HWND]
        game = self

        def proc(hwnd, msg, wp, lp):
            if msg == 0x0010:        # WM_CLOSE
                game.line("victory::play: close requested; saving the pipeline cache")
                game.stop.set()
                user32.DestroyWindow(hwnd)
                return 0
            if msg == 0x0002:        # WM_DESTROY
                user32.PostQuitMessage(0)
                return 0
            return user32.DefWindowProcW(hwnd, msg, wp, lp)

        self._wndproc = WNDPROC(proc)

        class WNDCLASSW(ctypes.Structure):
            _fields_ = [("style", wt.UINT), ("lpfnWndProc", WNDPROC), ("cbClsExtra", ctypes.c_int), ("cbWndExtra", ctypes.c_int),
                        ("hInstance", wt.HINSTANCE), ("hIcon", wt.HICON), ("hCursor", wt.HANDLE), ("hbrBackground", wt.HBRUSH),
                        ("lpszMenuName", wt.LPCWSTR), ("lpszClassName", wt.LPCWSTR)]

        k32.GetModuleHandleW.restype = wt.HMODULE
        hinst = k32.GetModuleHandleW(None)
        wc = WNDCLASSW()
        wc.lpfnWndProc = self._wndproc
        wc.hInstance = hinst
        wc.lpszClassName = "GtaviBenchFakeGame"
        user32.RegisterClassW(ctypes.byref(wc))
        user32.CreateWindowExW.restype = wt.HWND
        user32.CreateWindowExW.argtypes = [wt.DWORD, wt.LPCWSTR, wt.LPCWSTR, wt.DWORD, ctypes.c_int, ctypes.c_int, ctypes.c_int,
                                           ctypes.c_int, wt.HWND, wt.HMENU, wt.HINSTANCE, wt.LPVOID]
        WS_POPUP, WS_EX_TOOLWINDOW, WS_EX_NOACTIVATE = 0x80000000, 0x00000080, 0x08000000
        # Never shown (no WS_VISIBLE, no ShowWindow): nothing appears on the desktop or the taskbar.
        hwnd = user32.CreateWindowExW(WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE, "GtaviBenchFakeGame", "fake game", WS_POPUP,
                                      0, 0, 0, 0, None, None, hinst, None)
        self.line(f"victory::play: title window created (hidden test window {bool(hwnd)})")
        msg = wt.MSG()
        user32.GetMessageW.argtypes = [ctypes.POINTER(wt.MSG), wt.HWND, wt.UINT, wt.UINT]
        while not self.stop.is_set() and user32.GetMessageW(ctypes.byref(msg), None, 0, 0) > 0:
            user32.TranslateMessage(ctypes.byref(msg))
            user32.DispatchMessageW(ctypes.byref(msg))

    def run(self) -> int:
        print(f"Log: {self.log_path}", flush=True)
        console, sw, size = effective_switches(self.sets, self.home)
        self.line(f"victory::loader: image mapped base={self.base:#x} preferred={PREFERRED:#x} "
                  f"path=fake\\victory-image-0123456789abcdef.dll")
        self.log.write(f"# console={console} build=release switches: " + " ".join(f"{k}={v}" for k, v in sorted(sw.items())) + "\n")
        self.line(f"victory_gpu::host: presenting to a window width={size[0]} height={size[1]}")
        self.line("victory_gpu::host: adapter=Test Adapter own_memory_mb=1024")
        worker = threading.Thread(target=self.frames, daemon=True)
        worker.start()
        limit = float(os.environ.get("FAKEGAME_MAX_S", "300"))
        threading.Timer(limit, lambda: os._exit(3)).start()
        self.window_loop()
        self.stop.set()
        worker.join(timeout=5)
        self.save_cache()
        self.line("victory::play: the title ended")
        self.log.close()
        os._exit(0)


if __name__ == "__main__":
    mode, sets = parse(sys.argv[1:])
    sys.exit(Game(mode, sets).run())

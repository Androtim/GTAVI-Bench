# SPDX-License-Identifier: GPL-3.0-or-later
"""Windows process and window helpers for the launch sequence.

Rules this module keeps: it never sends mouse or keyboard input, never activates or focuses a
window, never captures the desktop, and only closes or stops the process the harness itself
started (by PID). A window is only moved to the bottom of the Z-order without activation.
"""
from __future__ import annotations

import ctypes
import subprocess
import sys
import time
from ctypes import wintypes as wt
from pathlib import Path

IS_WINDOWS = sys.platform == "win32"
CREATE_NO_WINDOW = 0x08000000
CREATE_NEW_PROCESS_GROUP = 0x00000200
SW_SHOWNOACTIVATE = 4
WM_CLOSE = 0x0010
STILL_ACTIVE = 259
# Top-level windows of a layer process that are not the game's picture.
NOT_THE_PICTURE = {"ConsoleWindowClass", "IME", "MSCTFIME UI", "VictoryBackdrop"}

if IS_WINDOWS:
    user32 = ctypes.WinDLL("user32", use_last_error=True)
    kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
    WNDENUMPROC = ctypes.WINFUNCTYPE(wt.BOOL, wt.HWND, wt.LPARAM)
    user32.EnumWindows.argtypes = [WNDENUMPROC, wt.LPARAM]
    user32.GetWindowThreadProcessId.argtypes = [wt.HWND, ctypes.POINTER(wt.DWORD)]
    user32.GetClassNameW.argtypes = [wt.HWND, wt.LPWSTR, ctypes.c_int]
    user32.IsWindowVisible.argtypes = [wt.HWND]
    user32.IsIconic.argtypes = [wt.HWND]
    user32.GetWindowRect.argtypes = [wt.HWND, ctypes.POINTER(wt.RECT)]
    user32.GetClientRect.argtypes = [wt.HWND, ctypes.POINTER(wt.RECT)]
    user32.GetForegroundWindow.restype = wt.HWND
    user32.SetWindowPos.argtypes = [wt.HWND, wt.HWND, ctypes.c_int, ctypes.c_int, ctypes.c_int, ctypes.c_int, wt.UINT]
    user32.PostMessageW.argtypes = [wt.HWND, wt.UINT, wt.WPARAM, wt.LPARAM]
    kernel32.OpenProcess.restype = wt.HANDLE
    kernel32.OpenProcess.argtypes = [wt.DWORD, wt.BOOL, wt.DWORD]
    kernel32.GetExitCodeProcess.argtypes = [wt.HANDLE, ctypes.POINTER(wt.DWORD)]
    kernel32.CloseHandle.argtypes = [wt.HANDLE]


def alive(pid: int) -> bool:
    if not IS_WINDOWS or not pid:
        return False
    h = kernel32.OpenProcess(0x1000, False, pid)  # PROCESS_QUERY_LIMITED_INFORMATION
    if not h:
        return False
    try:
        code = wt.DWORD()
        return bool(kernel32.GetExitCodeProcess(h, ctypes.byref(code))) and code.value == STILL_ACTIVE
    finally:
        kernel32.CloseHandle(h)


def window_info(hwnd: int) -> dict:
    r, c = wt.RECT(), wt.RECT()
    user32.GetWindowRect(hwnd, ctypes.byref(r))
    user32.GetClientRect(hwnd, ctypes.byref(c))
    return {"rect": [r.left, r.top, r.right, r.bottom], "client": [c.right, c.bottom],
            "visible": bool(user32.IsWindowVisible(hwnd)), "minimized": bool(user32.IsIconic(hwnd)),
            "foreground": user32.GetForegroundWindow() == hwnd}


def windows_of(pid: int) -> list[dict]:
    """Every top-level window of `pid` (visible or not), with its class (read-only)."""
    out = []
    if not IS_WINDOWS:
        return out

    def cb(hwnd, _):
        owner = wt.DWORD()
        user32.GetWindowThreadProcessId(hwnd, ctypes.byref(owner))
        if owner.value == pid:
            cls = ctypes.create_unicode_buffer(256)
            user32.GetClassNameW(hwnd, cls, 256)
            out.append({"hwnd": hwnd, "class": cls.value, **window_info(hwnd)})
        return True

    user32.EnumWindows(WNDENUMPROC(cb), 0)
    return out


def game_window(pid: int, require_visible: bool = True) -> int | None:
    """The game's window: the largest top-level window of the process that is not a console or
    helper window. With require_visible (the default) only visible windows with a client area count."""
    wins = [w for w in windows_of(pid) if w["class"] not in NOT_THE_PICTURE]
    if require_visible:
        wins = [w for w in wins if w["visible"] and w["client"][0] * w["client"][1] > 0]
    if not wins:
        return None
    return max(wins, key=lambda w: (w["visible"], w["client"][0] * w["client"][1]))["hwnd"]


def close_target(pid: int) -> tuple[int | None, str]:
    """The window to send the close request to: the game window, else any top-level window of the
    process other than helpers (visible or not)."""
    h = game_window(pid)
    if h:
        return h, "game window"
    wins = [w for w in windows_of(pid) if w["class"] not in NOT_THE_PICTURE]
    if wins:
        w = sorted(wins, key=lambda w: not w["visible"])[0]
        return w["hwnd"], f"top-level window class={w['class']} visible={w['visible']}"
    return None, "no top-level window"


def send_to_back(hwnd: int) -> None:
    """Bottom of the Z-order without activating it (no focus change)."""
    HWND_BOTTOM, SWP_NOSIZE, SWP_NOMOVE, SWP_NOACTIVATE = 1, 0x0001, 0x0002, 0x0010
    user32.SetWindowPos(hwnd, HWND_BOTTOM, 0, 0, 0, 0, SWP_NOSIZE | SWP_NOMOVE | SWP_NOACTIVATE)


def start_background(argv: list[str], cwd: Path, env: dict, stdout_path: Path) -> subprocess.Popen:
    """Start without a console window, stdin closed, the first window shown without activation."""
    si = subprocess.STARTUPINFO()
    si.dwFlags |= subprocess.STARTF_USESHOWWINDOW
    si.wShowWindow = SW_SHOWNOACTIVATE
    out = open(stdout_path, "w", encoding="utf-8", errors="replace")
    try:
        return subprocess.Popen(argv, cwd=str(cwd), env=env, stdin=subprocess.DEVNULL, stdout=out, stderr=subprocess.STDOUT,
                                startupinfo=si, creationflags=CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP)
    finally:
        out.close()   # the child has its own handle


def close_gracefully(proc: subprocess.Popen, timeout_s: float) -> dict:
    """Ask the started process to close (WM_CLOSE to its own window), wait, then stop that PID and its
    children if it is still running. Never touches any other process."""
    pid = proc.pid
    res: dict = {"pid": pid}
    hwnd, why = close_target(pid) if proc.poll() is None else (None, "already exited")
    if hwnd and user32.PostMessageW(hwnd, WM_CLOSE, 0, 0):
        res["close_via"] = why
        t0 = time.time()
        try:
            proc.wait(timeout=timeout_s)
        except subprocess.TimeoutExpired:
            pass
        res["graceful"] = proc.poll() is not None
        res["graceful_s"] = round(time.time() - t0, 2)
    else:
        res["graceful"] = False
        res["graceful_skipped"] = why if not hwnd else "PostMessageW failed"
    if proc.poll() is None:
        subprocess.run(["taskkill", "/PID", str(pid), "/T", "/F"], capture_output=True, creationflags=CREATE_NO_WINDOW)
        try:
            proc.wait(timeout=15)
        except subprocess.TimeoutExpired:
            pass
    res["stopped"] = proc.poll() is not None
    res["exit_code"] = proc.returncode
    return res


# ---------------------------------------------------------------- process list (names only)

class PROCESSENTRY32W(ctypes.Structure):
    _fields_ = [("dwSize", wt.DWORD), ("cntUsage", wt.DWORD), ("th32ProcessID", wt.DWORD),
                ("th32DefaultHeapID", ctypes.c_size_t), ("th32ModuleID", wt.DWORD), ("cntThreads", wt.DWORD),
                ("th32ParentProcessID", wt.DWORD), ("pcPriClassBase", ctypes.c_long), ("dwFlags", wt.DWORD),
                ("szExeFile", ctypes.c_wchar * 260)]


def processes() -> list[tuple[int, str]]:
    """(pid, image name) of every process (Toolhelp snapshot; names only)."""
    if not IS_WINDOWS:
        return []
    kernel32.CreateToolhelp32Snapshot.restype = wt.HANDLE
    kernel32.CreateToolhelp32Snapshot.argtypes = [wt.DWORD, wt.DWORD]
    kernel32.Process32FirstW.argtypes = [wt.HANDLE, ctypes.POINTER(PROCESSENTRY32W)]
    kernel32.Process32NextW.argtypes = [wt.HANDLE, ctypes.POINTER(PROCESSENTRY32W)]
    snap = kernel32.CreateToolhelp32Snapshot(0x2, 0)
    if not snap or snap == wt.HANDLE(-1).value:
        return []
    out = []
    try:
        e = PROCESSENTRY32W()
        e.dwSize = ctypes.sizeof(e)
        ok = kernel32.Process32FirstW(snap, ctypes.byref(e))
        while ok:
            out.append((e.th32ProcessID, e.szExeFile))
            ok = kernel32.Process32NextW(snap, ctypes.byref(e))
    finally:
        kernel32.CloseHandle(snap)
    return out


def close_apps(names: list[str], wait_s: float = 5.0) -> list[str]:
    """Close the user-listed applications by image name (from config; empty by default): a normal close
    request first, then forced. Returns the names that were running."""
    if not names or not IS_WINDOWS:
        return []
    running = {n.lower() for _, n in processes()}
    found = [n for n in names if n.lower() in running]
    for n in found:
        subprocess.run(["taskkill", "/IM", n, "/T"], capture_output=True, creationflags=CREATE_NO_WINDOW)
    if found:
        time.sleep(wait_s)
        running = {n.lower() for _, n in processes()}
        for n in found:
            if n.lower() in running:
                subprocess.run(["taskkill", "/F", "/IM", n, "/T"], capture_output=True, creationflags=CREATE_NO_WINDOW)
    return found

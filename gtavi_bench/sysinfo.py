# SPDX-License-Identifier: GPL-3.0-or-later
"""System specs for the report: hardware and OS facts, never user names, host names or serial numbers.

Sources, in order of preference: the standard library and Win32 calls through ctypes, the
registry (read-only, winreg), and Windows' own CIM classes through a read-only PowerShell query.
Every field carries its own value or None; `sources` says where each group came from and
`unavailable` lists what could not be read. Nothing here changes the system.
"""
from __future__ import annotations

import ctypes
import json
import os
import platform
import shutil
import subprocess
import sys
from pathlib import Path

IS_WINDOWS = sys.platform == "win32"
GIB = float(1 << 30)


def _winreg_value(root, path: str, name: str):
    try:
        import winreg
        with winreg.OpenKey(root, path) as k:
            return winreg.QueryValueEx(k, name)[0]
    except OSError:
        return None


def _powershell_json(script: str, timeout: float = 20.0):
    """Run a read-only CIM query; returns parsed JSON or None. Hidden window, no input."""
    if not IS_WINDOWS:
        return None
    try:
        r = subprocess.run(["powershell", "-NoProfile", "-NonInteractive", "-Command",
                            script + " | ConvertTo-Json -Depth 4 -Compress"],
                           capture_output=True, text=True, timeout=timeout, creationflags=0x08000000)
    except (OSError, subprocess.SubprocessError):
        return None
    if r.returncode != 0 or not r.stdout.strip():
        return None
    try:
        d = json.loads(r.stdout)
    except json.JSONDecodeError:
        return None
    return d if isinstance(d, list) else [d]


class _MEMSTAT(ctypes.Structure):
    _fields_ = [("dwLength", ctypes.c_ulong), ("dwMemoryLoad", ctypes.c_ulong), ("ullTotalPhys", ctypes.c_ulonglong),
                ("ullAvailPhys", ctypes.c_ulonglong), ("ullTotalPageFile", ctypes.c_ulonglong),
                ("ullAvailPageFile", ctypes.c_ulonglong), ("ullTotalVirtual", ctypes.c_ulonglong),
                ("ullAvailVirtual", ctypes.c_ulonglong), ("ullAvailExtendedVirtual", ctypes.c_ulonglong)]


def memory_status() -> dict | None:
    if not IS_WINDOWS:
        return None
    m = _MEMSTAT()
    m.dwLength = ctypes.sizeof(m)
    if not ctypes.windll.kernel32.GlobalMemoryStatusEx(ctypes.byref(m)):
        return None
    return {"total_phys": m.ullTotalPhys, "avail_phys": m.ullAvailPhys, "commit_limit": m.ullTotalPageFile,
            "commit_avail": m.ullAvailPageFile, "load_pct": m.dwMemoryLoad}


def cpu() -> dict:
    out = {"model": None, "cores": None, "threads": os.cpu_count(), "base_mhz": None, "max_mhz": None}
    if IS_WINDOWS:
        import winreg
        key = r"HARDWARE\DESCRIPTION\System\CentralProcessor\0"
        name = _winreg_value(winreg.HKEY_LOCAL_MACHINE, key, "ProcessorNameString")
        out["model"] = name.strip() if isinstance(name, str) else None
        out["base_mhz"] = _winreg_value(winreg.HKEY_LOCAL_MACHINE, key, "~MHz")
        rows = _powershell_json("Get-CimInstance Win32_Processor | Select-Object NumberOfCores,MaxClockSpeed")
        if rows:
            out["cores"] = sum(int(r.get("NumberOfCores") or 0) for r in rows) or None
            out["max_mhz"] = max(int(r.get("MaxClockSpeed") or 0) for r in rows) or None  # firmware-reported; boost clocks are not exposed
    else:
        out["model"] = platform.processor() or None
    return out


def gpus() -> list[dict]:
    """Display adapters from the registry's display class (model, VRAM, driver version)."""
    if not IS_WINDOWS:
        return []
    import winreg
    base = r"SYSTEM\CurrentControlSet\Control\Class\{4d36e968-e325-11ce-bfc1-08002be10318}"
    out = []
    try:
        with winreg.OpenKey(winreg.HKEY_LOCAL_MACHINE, base) as k:
            i = 0
            while True:
                try:
                    sub = winreg.EnumKey(k, i)
                except OSError:
                    break
                i += 1
                if not sub.isdigit():
                    continue
                path = f"{base}\\{sub}"
                desc = _winreg_value(winreg.HKEY_LOCAL_MACHINE, path, "DriverDesc")
                if not desc:
                    continue
                vram = _winreg_value(winreg.HKEY_LOCAL_MACHINE, path, "HardwareInformation.qwMemorySize")
                if isinstance(vram, bytes):
                    vram = int.from_bytes(vram[:8], "little")
                out.append({"model": desc, "vram_mib": int(vram) // (1 << 20) if isinstance(vram, int) and vram else None,
                            "driver_version": _winreg_value(winreg.HKEY_LOCAL_MACHINE, path, "DriverVersion")})
    except OSError:
        pass
    seen, uniq = set(), []
    for g in out:
        if g["model"] not in seen:
            seen.add(g["model"])
            uniq.append(g)
    return uniq


def ram_modules() -> dict:
    """Total, speed and module count (no serial or part numbers)."""
    ms = memory_status()
    out = {"total_gib": round(ms["total_phys"] / GIB, 2) if ms else None, "modules": None, "speed_mts": None,
           "configured_speed_mts": None}
    rows = _powershell_json("Get-CimInstance Win32_PhysicalMemory | Select-Object Capacity,Speed,ConfiguredClockSpeed")
    if rows:
        out["modules"] = len(rows)
        out["speed_mts"] = max((r.get("Speed") or 0) for r in rows) or None
        out["configured_speed_mts"] = max((r.get("ConfiguredClockSpeed") or 0) for r in rows) or None
    return out


def storage_for(path: Path | None) -> dict:
    """Free space of the volume holding `path`, and the physical disk's model and media type."""
    if path is None:
        return {"status": "not_measured"}
    p = Path(path)
    while not p.exists() and p.parent != p:
        p = p.parent
    out = {"status": "measured", "volume_free_gib": None, "volume_total_gib": None, "model": None, "media": None, "bus": None}
    try:
        du = shutil.disk_usage(p)
        out["volume_free_gib"], out["volume_total_gib"] = round(du.free / GIB, 1), round(du.total / GIB, 1)
    except OSError:
        pass
    drive = p.drive.rstrip(":\\/") if IS_WINDOWS else ""
    if drive and len(drive) == 1 and drive.isalpha():
        rows = _powershell_json(
            f"Get-Partition -DriveLetter {drive} | Get-Disk | ForEach-Object {{ $n=$_.Number; "
            f"Get-PhysicalDisk | Where-Object {{ $_.DeviceId -eq \"$n\" }} }} | Select-Object FriendlyName,MediaType,BusType")
        if rows:
            r = rows[0]
            out["model"] = r.get("FriendlyName")
            media = {0: "unspecified", 3: "HDD", 4: "SSD", 5: "SCM"}
            bus = {17: "NVMe", 11: "SATA", 7: "USB", 8: "RAID", 10: "SAS"}
            out["media"] = media.get(r.get("MediaType"), r.get("MediaType"))
            out["bus"] = bus.get(r.get("BusType"), r.get("BusType"))
    return out


class _DEVMODE(ctypes.Structure):
    _fields_ = [("dmDeviceName", ctypes.c_wchar * 32), ("dmSpecVersion", ctypes.c_ushort), ("dmDriverVersion", ctypes.c_ushort),
                ("dmSize", ctypes.c_ushort), ("dmDriverExtra", ctypes.c_ushort), ("dmFields", ctypes.c_ulong),
                ("dmPositionX", ctypes.c_long), ("dmPositionY", ctypes.c_long), ("dmDisplayOrientation", ctypes.c_ulong),
                ("dmDisplayFixedOutput", ctypes.c_ulong), ("dmColor", ctypes.c_short), ("dmDuplex", ctypes.c_short),
                ("dmYResolution", ctypes.c_short), ("dmTTOption", ctypes.c_short), ("dmCollate", ctypes.c_short),
                ("dmFormName", ctypes.c_wchar * 32), ("dmLogPixels", ctypes.c_ushort), ("dmBitsPerPel", ctypes.c_ulong),
                ("dmPelsWidth", ctypes.c_ulong), ("dmPelsHeight", ctypes.c_ulong), ("dmDisplayFlags", ctypes.c_ulong),
                ("dmDisplayFrequency", ctypes.c_ulong)]


def display() -> dict:
    """Primary display mode (read-only EnumDisplaySettings; no window is created)."""
    if not IS_WINDOWS:
        return {"width": None, "height": None, "refresh_hz": None}
    dm = _DEVMODE()
    dm.dmSize = ctypes.sizeof(dm)
    if ctypes.windll.user32.EnumDisplaySettingsW(None, -1, ctypes.byref(dm)):  # ENUM_CURRENT_SETTINGS
        return {"width": dm.dmPelsWidth, "height": dm.dmPelsHeight, "refresh_hz": dm.dmDisplayFrequency}
    return {"width": None, "height": None, "refresh_hz": None}


def toggles() -> dict:
    out = {"hags": None, "game_mode": None, "vbs_running": None, "hvci_running": None, "power_plan": None,
           "page_file_mib": None, "resizable_bar": None}
    if not IS_WINDOWS:
        return out
    import winreg
    hw = _winreg_value(winreg.HKEY_LOCAL_MACHINE, r"SYSTEM\CurrentControlSet\Control\GraphicsDrivers", "HwSchMode")
    out["hags"] = None if hw is None else hw == 2
    gm = _winreg_value(winreg.HKEY_CURRENT_USER, r"Software\Microsoft\GameBar", "AutoGameModeEnabled")
    out["game_mode"] = True if gm is None else bool(gm)   # absent means the Windows default (on)
    try:
        r = subprocess.run(["powercfg", "/getactivescheme"], capture_output=True, text=True, timeout=10, creationflags=0x08000000)
        if r.returncode == 0 and "(" in r.stdout:
            out["power_plan"] = r.stdout.rsplit("(", 1)[1].split(")")[0].strip()
    except (OSError, subprocess.SubprocessError):
        pass
    ms = memory_status()
    if ms:
        out["page_file_mib"] = max(0, (ms["commit_limit"] - ms["total_phys"]) // (1 << 20))
    dg = _powershell_json("Get-CimInstance -Namespace root/Microsoft/Windows/DeviceGuard -ClassName Win32_DeviceGuard "
                          "| Select-Object SecurityServicesRunning,VirtualizationBasedSecurityStatus")
    if dg:
        running = dg[0].get("SecurityServicesRunning") or []
        out["vbs_running"] = dg[0].get("VirtualizationBasedSecurityStatus") == 2
        out["hvci_running"] = 2 in running
    return out


def os_info() -> dict:
    out = {"name": platform.system(), "release": platform.release(), "build": platform.version()}
    if IS_WINDOWS:
        import winreg
        k = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion"
        out["name"] = _winreg_value(winreg.HKEY_LOCAL_MACHINE, k, "ProductName") or out["name"]
        disp = _winreg_value(winreg.HKEY_LOCAL_MACHINE, k, "DisplayVersion")
        ubr = _winreg_value(winreg.HKEY_LOCAL_MACHINE, k, "UBR")
        build = _winreg_value(winreg.HKEY_LOCAL_MACHINE, k, "CurrentBuildNumber")
        if build:
            out["build"] = f"{build}.{ubr}" if ubr is not None else str(build)
        out["release"] = disp or out["release"]
        if build and int(build) >= 22000 and "Windows 10" in out["name"]:
            out["name"] = out["name"].replace("Windows 10", "Windows 11")  # ProductName was never updated for 11
    return out


def collect(game_dir: Path | None = None, cache_dir: Path | None = None) -> dict:
    """The report's `system` section."""
    unavailable = []
    data = {"status": "measured", "os": os_info(), "cpu": cpu(), "ram": ram_modules(), "gpus": gpus(),
            "display": display(), "toggles": toggles(),
            "storage": {"game": storage_for(game_dir), "cache": storage_for(cache_dir)}}
    for group in ("cpu", "ram", "display", "toggles", "os"):
        unavailable += [f"{group}.{k}" for k, v in data[group].items() if v is None]
    data["unavailable"] = unavailable
    data["sources"] = {"cpu": "registry CentralProcessor", "gpus": "registry display class", "ram": "GlobalMemoryStatusEx; CIM Win32_PhysicalMemory",
                       "storage": "disk_usage; CIM Get-PhysicalDisk", "display": "EnumDisplaySettings",
                       "toggles": "registry GraphicsDrivers/GameBar; powercfg; CIM Win32_DeviceGuard",
                       "resizable_bar": "not readable through standard Windows interfaces"}
    return data

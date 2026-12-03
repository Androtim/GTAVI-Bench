# SPDX-License-Identifier: GPL-3.0-or-later
"""Mute the audio sessions of one process (the one the harness started), through Windows Core Audio.

Only sessions whose process ID matches are changed; every other session is only read (its PID).
The mute is a per-session setting that Windows may remember for the application, so the harness
unmutes the same sessions before it asks the game to close. No external tool is needed.

COM is called through raw vtable slots (ctypes), so no extra package is required:
IMMDeviceEnumerator -> active render endpoints -> IAudioSessionManager2 -> sessions ->
IAudioSessionControl2.GetProcessId -> ISimpleAudioVolume.SetMute.
"""
from __future__ import annotations

import ctypes
import sys
import uuid
from ctypes import wintypes as wt

IS_WINDOWS = sys.platform == "win32"
CLSID_MMDeviceEnumerator = "{BCDE0395-E52F-467C-8E3D-C4579291692E}"
IID_IMMDeviceEnumerator = "{A95664D2-9614-4F35-A746-DE8DB63617E6}"
IID_IAudioSessionManager2 = "{77AA99A0-1BD6-484F-8BC7-2C654C9A9B6F}"
IID_IAudioSessionControl2 = "{BFB7FF88-7239-4FC9-8FA2-07C950BE9C6D}"
IID_ISimpleAudioVolume = "{87CE5498-68D6-44E5-9215-6DA47EF883D8}"
E_RENDER, DEVICE_STATE_ACTIVE, CLSCTX_ALL = 0, 1, 0x17
RPC_E_CHANGED_MODE = -2147417850


class GUID(ctypes.Structure):
    _fields_ = [("data", ctypes.c_ubyte * 16)]

    @classmethod
    def of(cls, text: str) -> "GUID":
        g = cls()
        ctypes.memmove(g.data, uuid.UUID(text).bytes_le, 16)
        return g


def _method(obj: ctypes.c_void_p, index: int, *argtypes):
    vtbl = ctypes.cast(obj, ctypes.POINTER(ctypes.POINTER(ctypes.c_void_p))).contents
    return ctypes.WINFUNCTYPE(ctypes.c_long, ctypes.c_void_p, *argtypes)(vtbl[index])


def _release(obj: ctypes.c_void_p) -> None:
    if obj and obj.value:
        _method(obj, 2)(obj)


def _qi(obj: ctypes.c_void_p, iid: str) -> ctypes.c_void_p | None:
    out = ctypes.c_void_p()
    g = GUID.of(iid)
    hr = _method(obj, 0, ctypes.POINTER(GUID), ctypes.POINTER(ctypes.c_void_p))(obj, ctypes.byref(g), ctypes.byref(out))
    return out if hr == 0 and out.value else None


def set_process_mute(pid: int, mute: bool) -> dict:
    """Mute (or unmute) every audio session of `pid` on every active output device.
    Returns {"sessions": n changed, "devices": n, "error": text or None}."""
    res = {"sessions": 0, "devices": 0, "error": None}
    if not IS_WINDOWS:
        res["error"] = "not Windows"
        return res
    ole32 = ctypes.WinDLL("ole32")
    hr_init = ole32.CoInitializeEx(None, 0)          # COINIT_MULTITHREADED
    owns_com = hr_init in (0, 1)                     # S_OK, S_FALSE
    if hr_init not in (0, 1, RPC_E_CHANGED_MODE):
        res["error"] = f"CoInitializeEx {hr_init:#x}"
        return res
    held: list[ctypes.c_void_p] = []
    try:
        enum = ctypes.c_void_p()
        clsid, iid = GUID.of(CLSID_MMDeviceEnumerator), GUID.of(IID_IMMDeviceEnumerator)
        hr = ole32.CoCreateInstance(ctypes.byref(clsid), None, CLSCTX_ALL, ctypes.byref(iid), ctypes.byref(enum))
        if hr != 0 or not enum.value:
            res["error"] = f"no audio device enumerator ({hr & 0xFFFFFFFF:#x})"
            return res
        held.append(enum)
        coll = ctypes.c_void_p()
        if _method(enum, 3, ctypes.c_int, wt.DWORD, ctypes.POINTER(ctypes.c_void_p))(enum, E_RENDER, DEVICE_STATE_ACTIVE, ctypes.byref(coll)) != 0:
            res["error"] = "EnumAudioEndpoints failed"
            return res
        held.append(coll)
        n_dev = wt.UINT()
        _method(coll, 3, ctypes.POINTER(wt.UINT))(coll, ctypes.byref(n_dev))
        for i in range(n_dev.value):
            dev = ctypes.c_void_p()
            if _method(coll, 4, wt.UINT, ctypes.POINTER(ctypes.c_void_p))(coll, i, ctypes.byref(dev)) != 0 or not dev.value:
                continue
            held.append(dev)
            res["devices"] += 1
            mgr = ctypes.c_void_p()
            g = GUID.of(IID_IAudioSessionManager2)
            if _method(dev, 3, ctypes.POINTER(GUID), wt.DWORD, ctypes.c_void_p, ctypes.POINTER(ctypes.c_void_p))(
                    dev, ctypes.byref(g), CLSCTX_ALL, None, ctypes.byref(mgr)) != 0 or not mgr.value:
                continue
            held.append(mgr)
            senum = ctypes.c_void_p()
            if _method(mgr, 5, ctypes.POINTER(ctypes.c_void_p))(mgr, ctypes.byref(senum)) != 0 or not senum.value:
                continue
            held.append(senum)
            count = ctypes.c_int()
            _method(senum, 3, ctypes.POINTER(ctypes.c_int))(senum, ctypes.byref(count))
            for j in range(count.value):
                ctl = ctypes.c_void_p()
                if _method(senum, 4, ctypes.c_int, ctypes.POINTER(ctypes.c_void_p))(senum, j, ctypes.byref(ctl)) != 0 or not ctl.value:
                    continue
                held.append(ctl)
                ctl2 = _qi(ctl, IID_IAudioSessionControl2)
                if not ctl2:
                    continue
                held.append(ctl2)
                spid = wt.DWORD()
                if _method(ctl2, 14, ctypes.POINTER(wt.DWORD))(ctl2, ctypes.byref(spid)) not in (0, 1) or spid.value != pid:
                    continue
                vol = _qi(ctl, IID_ISimpleAudioVolume)
                if not vol:
                    continue
                held.append(vol)
                if _method(vol, 5, wt.BOOL, ctypes.c_void_p)(vol, 1 if mute else 0, None) == 0:
                    res["sessions"] += 1
        return res
    except OSError as e:          # a COM call that faulted is reported, never raised into the run
        res["error"] = repr(e)
        return res
    finally:
        for obj in reversed(held):
            _release(obj)
        if owns_com:
            ole32.CoUninitialize()

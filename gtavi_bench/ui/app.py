# SPDX-License-Identifier: GPL-3.0-or-later
"""Open the launcher window: pywebview on Microsoft Edge WebView2, per-monitor DPI aware.

Without the WebView2 runtime a native message box says where to get it and how to use the command
line instead. `main(headless=True)` is the self-test: it drives the view model and checks the page's
files without creating any window.
"""
from __future__ import annotations

import ctypes
import re
import sys
from html.parser import HTMLParser
from pathlib import Path

WEB = Path(__file__).with_name("web")
WEBVIEW2_URL = "https://developer.microsoft.com/microsoft-edge/webview2/"
_WV2_CLIENT = r"Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}"


def set_dpi_awareness() -> str:
    """Per-monitor DPI awareness before any window exists, so text is sharp at every scale."""
    if sys.platform != "win32":
        return "n/a"
    try:
        if ctypes.windll.user32.SetProcessDpiAwarenessContext(ctypes.c_void_p(-4)):   # PER_MONITOR_AWARE_V2
            return "per-monitor-v2"
    except (AttributeError, OSError):
        pass
    try:
        ctypes.windll.shcore.SetProcessDpiAwareness(2)                               # PER_MONITOR_AWARE
        return "per-monitor"
    except (AttributeError, OSError):
        return "unknown"


def webview2_version() -> str | None:
    """The installed WebView2 runtime's version (registry), or None."""
    if sys.platform != "win32":
        return None
    import winreg
    for hive, sub in ((winreg.HKEY_LOCAL_MACHINE, "SOFTWARE\\WOW6432Node\\" + _WV2_CLIENT),
                      (winreg.HKEY_LOCAL_MACHINE, "SOFTWARE\\" + _WV2_CLIENT),
                      (winreg.HKEY_CURRENT_USER, "Software\\" + _WV2_CLIENT)):
        try:
            with winreg.OpenKey(hive, sub) as k:
                v, _ = winreg.QueryValueEx(k, "pv")
                if v and v != "0.0.0.0":
                    return str(v)
        except OSError:
            continue
    return None


def _message_box(text: str, title: str = "GTAVI-Bench") -> None:
    if sys.platform == "win32":
        ctypes.windll.user32.MessageBoxW(None, text, title, 0x40)
    else:
        print(text, file=sys.stderr)


def flash_window(window) -> None:
    """Flash the taskbar button until the user looks (FlashWindowEx; never takes focus)."""
    if sys.platform != "win32" or window is None:
        return
    try:
        hwnd = int(window.native.Handle.ToInt64())
    except Exception:  # noqa: BLE001 - no native handle (headless or another backend)
        return

    class FLASHWINFO(ctypes.Structure):
        _fields_ = [("cbSize", ctypes.c_uint), ("hwnd", ctypes.c_void_p), ("dwFlags", ctypes.c_uint),
                    ("uCount", ctypes.c_uint), ("dwTimeout", ctypes.c_uint)]
    fi = FLASHWINFO(ctypes.sizeof(FLASHWINFO), hwnd, 0x2 | 0xC, 0, 0)    # FLASHW_TRAY | FLASHW_TIMERNOFG
    ctypes.windll.user32.FlashWindowEx(ctypes.byref(fi))


class _Ids(HTMLParser):
    def __init__(self):
        super().__init__()
        self.ids: set[str] = set()

    def handle_starttag(self, tag, attrs):
        for k, v in attrs:
            if k == "id" and v:
                self.ids.add(v)


def check_page() -> list[str]:
    """Static checks of the page: every element app.js looks up exists, every API call exists."""
    from .api import Api
    problems = []
    html = (WEB / "index.html").read_text(encoding="utf-8")
    js = (WEB / "app.js").read_text(encoding="utf-8")
    parser = _Ids()
    parser.feed(html)
    for ident in sorted(set(re.findall(r'\$\("([a-z0-9-]+)"\)', js))):
        if ident not in parser.ids:
            problems.append(f"app.js looks up #{ident}, which index.html does not have")
    for name in sorted(set(re.findall(r'call\("([a-z_]+)"', js))):
        if not callable(getattr(Api, name, None)):
            problems.append(f"app.js calls api.{name}, which ui/api.py does not define")
    for f in ("app.css", "app.js"):
        if f not in html:
            problems.append(f"index.html does not load {f}")
    return problems


def selftest() -> list[str]:
    """Headless: the page's static checks and one pass through the view model. No window."""
    from .api import Api
    problems = check_page()
    a = Api(headless=True)
    boot = a.init()
    if not boot["presets"] or not boot["settings"]:
        problems.append("no presets or settings for the page")
    a.state.update(layer="", game="")
    v = a.status()
    if v["layer"]["state"] != "empty" or v["cache"] is not None or v["game"]["state"] != "empty":
        problems.append("an empty form must show no layer, game or shader-cache message")
    snap = a.poll()
    if snap["phase"] not in ("idle", "done", "failed") or snap["running"]:
        problems.append("the run view reports a run while none is going")
    if a.run()["started"]:
        problems.append("Run started with an empty form")
    return problems


def main(headless: bool = False) -> int:
    if headless:
        problems = selftest()
        for p in problems:
            print("gui-selftest:", p, file=sys.stderr)
        return 1 if problems else 0
    set_dpi_awareness()
    if webview2_version() is None:
        _message_box("GTAVI-Bench needs the Microsoft Edge WebView2 Runtime for its window.\n\n"
                     f"Get it from {WEBVIEW2_URL} (the Evergreen runtime), then start GTAVI-Bench again.\n\n"
                     "The command line works without it: GTAVI-Bench.exe launch --help")
        return 1
    import webview
    from .. import __version__
    from ..appdirs import user_dir
    from .api import Api
    api = Api()
    window = webview.create_window(f"GTAVI-Bench {__version__}", url=str(WEB / "index.html"), js_api=api,
                                   width=640, height=720, min_size=(540, 600), background_color="#f7f7f8",
                                   text_select=True)
    api._window = window
    storage = user_dir() / "webview"
    storage.mkdir(parents=True, exist_ok=True)
    webview.start(gui="edgechromium", private_mode=True, storage_path=str(storage), debug=False)
    return 0

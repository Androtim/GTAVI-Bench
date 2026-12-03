# SPDX-License-Identifier: GPL-3.0-or-later
"""GTAVI-Bench.exe: one windowed executable for both the launcher and the command line.

Double-clicked (no arguments): the launcher window, no console. With arguments
(`GTAVI-Bench.exe selftest`, `validate report.json`, `launch ...`): the same commands as
`python -m gtavi_bench`, printed to the console it was started from (attached as the parent's
console). A windowed program does not make cmd.exe wait: use `start /wait GTAVI-Bench.exe ...` in
cmd, or `Start-Process -Wait -NoNewWindow` in PowerShell, when you need the exit code.
"""
import ctypes
import os
import sys


def _attach_console() -> None:
    if sys.platform != "win32" or sys.stdout is not None:   # already redirected to a file or pipe: keep it
        return
    if ctypes.windll.kernel32.AttachConsole(-1):          # ATTACH_PARENT_PROCESS
        out = open("CONOUT$", "w", encoding="utf-8", errors="replace", buffering=1)
        sys.stdout = sys.stderr = out
        print()                                             # start below the prompt the shell already printed
    elif sys.stdout is None:                                # no parent console: keep a log instead
        from gtavi_bench.appdirs import user_dir
        d = user_dir() / "logs"
        d.mkdir(parents=True, exist_ok=True)
        sys.stdout = sys.stderr = open(d / "last-command.txt", "w", encoding="utf-8", buffering=1)


def main() -> int:
    args = sys.argv[1:]
    if args:
        _attach_console()
    else:
        args = ["launcher"]
    os.environ.setdefault("PYTHONIOENCODING", "utf-8")
    if getattr(sys, "frozen", False):
        from gtavi_bench.update import cleanup_old_exe
        cleanup_old_exe(sys.executable)             # the previous exe left by a self-update
    from gtavi_bench.__main__ import main as cli
    return cli(args)


if __name__ == "__main__":
    rc = main()
    try:
        sys.stdout.flush()
    except Exception:  # noqa: BLE001
        pass
    sys.exit(rc)

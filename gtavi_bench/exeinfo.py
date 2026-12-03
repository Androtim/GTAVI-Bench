# SPDX-License-Identifier: GPL-3.0-or-later
"""Static facts about an executable, for layer detection. Nothing here runs the file.

- `scan`: which of a set of byte strings occur in the file (one read; results cached by path,
  size and modification time in the user folder).
- `version_info`: the PE version resource (product, company, file version, original name), read
  with the Windows version API (a resource read, not an execution).
- `pdb_name`: the file name (not the path) of the debug database recorded in the executable.
- `sha256`.
"""
from __future__ import annotations

import ctypes
import hashlib
import json
import re
import sys
from pathlib import Path

_MAX_BYTES = 512 << 20          # larger files are not scanned


def _key(p: Path) -> str:
    st = p.stat()
    return f"{p.resolve()}|{st.st_size}|{int(st.st_mtime)}"


def _cache_file() -> Path:
    from .appdirs import user_dir
    return user_dir() / "cache" / "exe-scan.json"


def _load_cache() -> dict:
    try:
        return json.loads(_cache_file().read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return {}


def _save_cache(c: dict) -> None:
    try:
        f = _cache_file()
        f.parent.mkdir(parents=True, exist_ok=True)
        f.write_text(json.dumps(c), encoding="utf-8")
    except OSError:
        pass


def read(path: Path) -> bytes | None:
    p = Path(path)
    try:
        if not p.is_file() or p.stat().st_size == 0 or p.stat().st_size > _MAX_BYTES:
            return None
        return p.read_bytes()
    except OSError:
        return None


def scan(path: Path, needles: set[str], data: bytes | None = None, use_cache: bool = True) -> set[str] | None:
    """The needles found in the file, or None when it could not be read (missing, empty, too large)."""
    p = Path(path)
    try:
        key = _key(p)
    except OSError:
        return None
    cache = _load_cache() if use_cache else {}
    known = cache.get(key, {})
    todo = [n for n in needles if n not in known]
    if todo:
        data = data if data is not None else read(p)
        if data is None:
            return None
        for n in todo:
            known[n] = n.encode("utf-8") in data
        if use_cache:
            cache = {k: v for k, v in cache.items() if not k.startswith(str(p.resolve()) + "|")}
            cache[key] = known
            _save_cache(cache)
    elif p.stat().st_size == 0:
        return None
    return {n for n in needles if known.get(n)}


def env_prefixes(data: bytes, suffix: str = "_KEYS_FILE", confirm: str = "_DATA_DIR") -> list[str]:
    """Upper-case prefixes P for which both `P<suffix>` and `P<confirm>` occur: an unknown fork's switch
    prefix. Compiled strings are often stored back to back with no separator ("..._LOGDARNER_KEYS_FILE"),
    so every tail of the upper-case run before the suffix is tried and the longest confirmed one kept."""
    out = set()
    for m in re.finditer(rb"([A-Z0-9]{3,24})" + re.escape(suffix.encode()), data):
        run = m.group(1)
        best = None
        for i in range(0, len(run) - 2):
            cand = run[i:]
            if len(cand) > 12 or not cand[:1].isalpha():
                continue
            if cand + confirm.encode() in data:
                best = cand
                break                       # the longest tail first
        if best:
            out.add(best.decode())
    return sorted(out)


def _rsds_name(blob: bytes) -> str | None:
    m = re.match(rb"RSDS.{20}([ -~]{1,260}?)\x00", blob, re.S)
    return re.split(r"[\\/]", m.group(1).decode("ascii", errors="replace"))[-1] if m else None


def pdb_name(data: bytes) -> str | None:
    """The debug database's file name from the executable's own debug directory (embedded DLLs carry
    their own records, so the first 'RSDS' in the file is not necessarily the executable's)."""
    import struct
    try:
        pe = struct.unpack_from("<I", data, 0x3C)[0]
        if data[pe:pe + 4] != b"PE\0\0":
            raise ValueError
        nsec, opt_size = struct.unpack_from("<H", data, pe + 6)[0], struct.unpack_from("<H", data, pe + 20)[0]
        opt = pe + 24
        magic = struct.unpack_from("<H", data, opt)[0]
        dirs = opt + (112 if magic == 0x20B else 96)
        rva, size = struct.unpack_from("<II", data, dirs + 6 * 8)
        sections = [struct.unpack_from("<IIII", data, opt + opt_size + i * 40 + 8) for i in range(nsec)]

        def off(r):
            for vsize, vaddr, rsize, raw in sections:
                if vaddr <= r < vaddr + max(vsize, rsize):
                    return raw + r - vaddr
            return None
        start = off(rva) if rva else None
        for i in range(size // 28 if start is not None else 0):
            typ, _, _, raw = struct.unpack_from("<IIII", data, start + i * 28 + 12)
            if typ == 2:
                name = _rsds_name(data[raw:raw + 300])
                if name:
                    return name
        return None
    except (struct.error, ValueError, IndexError):
        m = re.search(rb"RSDS.{20}[ -~]{1,260}?\.pdb\x00", data, re.S)
        return _rsds_name(data[m.start():m.end()]) if m else None


def version_info(path: Path) -> dict:
    if sys.platform != "win32":
        return {}
    try:
        ver = ctypes.WinDLL("version")
        size = ver.GetFileVersionInfoSizeW(str(path), None)
        if not size:
            return {}
        buf = ctypes.create_string_buffer(size)
        if not ver.GetFileVersionInfoW(str(path), 0, size, buf):
            return {}
        out = {}
        ptr, n = ctypes.c_void_p(), ctypes.c_uint()
        if ver.VerQueryValueW(buf, "\\VarFileInfo\\Translation", ctypes.byref(ptr), ctypes.byref(n)) and n.value >= 4:
            lang, cp = ctypes.cast(ptr, ctypes.POINTER(ctypes.c_ushort * 2)).contents
            pairs = [f"{lang:04x}{cp:04x}"]
        else:
            pairs = ["040904b0", "040904e4"]
        for name in ("ProductName", "CompanyName", "FileVersion", "ProductVersion", "OriginalFilename", "FileDescription"):
            for pair in pairs:
                if ver.VerQueryValueW(buf, f"\\StringFileInfo\\{pair}\\{name}", ctypes.byref(ptr), ctypes.byref(n)) and n.value:
                    out[name] = ctypes.wstring_at(ptr, n.value).rstrip("\x00")
                    break
        return out
    except (OSError, AttributeError, ValueError):
        return {}


def sha256(path: Path) -> str | None:
    try:
        h = hashlib.sha256()
        with open(path, "rb") as f:
            for chunk in iter(lambda: f.read(1 << 20), b""):
                h.update(chunk)
        return h.hexdigest()
    except OSError:
        return None

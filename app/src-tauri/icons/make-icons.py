# SPDX-License-Identifier: GPL-3.0-or-later
"""Draw the app icon (a rounded accent square with three bars) as icon.png and icon.ico.

Standard library only: python -I make-icons.py <output folder>
"""
import struct
import sys
import zlib
from pathlib import Path


def draw(n: int) -> bytes:
    r = n * 0.22
    bg, fg = (0x1F, 0x6F, 0xEB, 255), (255, 255, 255, 255)
    bars = [(0.24, 0.58), (0.44, 0.38), (0.64, 0.22)]   # (left, top) as fractions; width 0.14, bottom 0.78
    rows = []
    for y in range(n):
        row = bytearray([0])
        for x in range(n):
            cx, cy = x + 0.5, y + 0.5
            dx = max(r - cx, 0, cx - (n - r))
            dy = max(r - cy, 0, cy - (n - r))
            inside = dx * dx + dy * dy <= r * r
            px = (0, 0, 0, 0)
            if inside:
                px = bg
                for left, top in bars:
                    if left * n <= cx < (left + 0.14) * n and top * n <= cy < 0.78 * n:
                        px = fg
            row += bytes(px)
        rows.append(bytes(row))
    raw = b"".join(rows)

    def chunk(t, d):
        return struct.pack(">I", len(d)) + t + d + struct.pack(">I", zlib.crc32(t + d) & 0xFFFFFFFF)

    return (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", n, n, 8, 6, 0, 0, 0))
            + chunk(b"IDAT", zlib.compress(raw, 9)) + chunk(b"IEND", b""))


def main(out: Path) -> None:
    out.mkdir(parents=True, exist_ok=True)
    (out / "icon.png").write_bytes(draw(256))
    sizes = [16, 24, 32, 48, 64, 256]
    pngs = [draw(s) for s in sizes]
    head = struct.pack("<HHH", 0, 1, len(sizes))
    off = 6 + 16 * len(sizes)
    dirs = b""
    for s, p in zip(sizes, pngs):
        dirs += struct.pack("<BBBBHHII", s % 256, s % 256, 0, 0, 1, 32, len(p), off)
        off += len(p)
    (out / "icon.ico").write_bytes(head + dirs + b"".join(pngs))


if __name__ == "__main__":
    main(Path(sys.argv[1] if len(sys.argv) > 1 else Path(__file__).parent))

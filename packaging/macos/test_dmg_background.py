#!/usr/bin/env python3
"""Verify DMG background PNGs: size, dpi, opaque white canvas, arrow position.

Usage: test_dmg_background.py BG.png [BG@2x.png] [WIDTH HEIGHT CENTER_X CENTER_Y ARROW_WIDTH]
Coordinates are Finder content points (top-left origin); the 2x image must be exactly
double the 1x pixel size at 144 dpi so Finder draws both at the same point size.
"""

from __future__ import annotations

import struct
import sys
import zlib


def read_png(path: str):
    data = open(path, "rb").read()
    assert data[:8] == b"\x89PNG\r\n\x1a\n", f"{path}: not a PNG"
    pos, idat, dpi = 8, b"", None
    while pos < len(data):
        length, kind = struct.unpack(">I4s", data[pos : pos + 8])
        body = data[pos + 8 : pos + 8 + length]
        pos += 12 + length
        if kind == b"IHDR":
            width, height, depth, color, _, _, interlace = struct.unpack(">IIBBBBB", body)
            assert depth == 8 and color in (2, 6) and interlace == 0, f"{path}: unsupported PNG format"
        elif kind == b"pHYs":
            ppu, _, unit = struct.unpack(">IIB", body)
            dpi = round(ppu * 0.0254) if unit == 1 else None
        elif kind == b"IDAT":
            idat += body
    channels = 4 if color == 6 else 3
    stride = width * channels
    raw = zlib.decompress(idat)
    rows, prev = [], bytearray(stride)
    for y in range(height):
        base = y * (stride + 1)
        ft, line = raw[base], bytearray(raw[base + 1 : base + 1 + stride])
        for i in range(stride):
            a = line[i - channels] if i >= channels else 0
            b = prev[i]
            c = prev[i - channels] if i >= channels else 0
            if ft == 1:
                line[i] = (line[i] + a) & 255
            elif ft == 2:
                line[i] = (line[i] + b) & 255
            elif ft == 3:
                line[i] = (line[i] + (a + b) // 2) & 255
            elif ft == 4:
                p = a + b - c
                pa, pb, pc = abs(p - a), abs(p - b), abs(p - c)
                pred = a if pa <= pb and pa <= pc else b if pb <= pc else c
                line[i] = (line[i] + pred) & 255
        rows.append(line)
        prev = line
    return width, height, channels, dpi, rows


def arrow_box(rows, channels, scale):
    xs, ys = [], []
    for y, row in enumerate(rows):
        for x in range(0, len(row), channels):
            r, g, b = row[x], row[x + 1], row[x + 2]
            if channels == 4:
                assert row[x + 3] == 255, "background must be fully opaque"
            if (r, g, b) != (255, 255, 255) and max(r, g, b) < 235:
                xs.append(x // channels)
                ys.append(y)
    assert xs, "arrow is not visible"
    return min(xs) / scale, max(xs) / scale + 1 / scale, min(ys) / scale, max(ys) / scale + 1 / scale


def check(path, scale, canvas, center, arrow_width):
    width, height, channels, dpi, rows = read_png(path)
    assert (width, height) == (canvas[0] * scale, canvas[1] * scale), f"{path}: wrong pixel size {width}x{height}"
    assert (dpi or 72) == 72 * scale, f"{path}: dpi {dpi}, expected {72 * scale}"
    for x, y in ((0, 0), (width - 1, 0), (0, height - 1), (width - 1, height - 1), (width // 2, height - 1)):
        assert tuple(rows[y][x * channels : x * channels + 3]) == (255, 255, 255), f"{path}: canvas is not white"
    left, right, top, bottom = arrow_box(rows, channels, scale)
    tol = 1.0
    assert abs((left + right) / 2 - center[0]) <= tol, f"{path}: arrow x center {(left + right) / 2}"
    assert abs((top + bottom) / 2 - center[1]) <= tol, f"{path}: arrow y center {(top + bottom) / 2}"
    assert abs((right - left) - arrow_width) <= 2, f"{path}: arrow width {right - left}"
    # Everything visible must sit inside the 520x280 Finder content area, between the icons.
    assert left > 140 + 48 and right < 380 - 48 and 0 < top and bottom < 280, f"{path}: arrow outside gap"
    return f"{path}: {width}x{height}px {dpi}dpi, arrow x {left:.1f}-{right:.1f} y {top:.1f}-{bottom:.1f}"


if __name__ == "__main__":
    a = sys.argv[1:]
    images = [v for v in a if v.endswith(".png")]
    n = [float(v) for v in a if not v.endswith(".png")] or [1200, 800, 260, 130, 76]
    canvas, center, arrow_width = (int(n[0]), int(n[1])), (n[2], n[3]), n[4]
    for scale, image in enumerate(images, start=1):
        print(check(image, scale, canvas, center, arrow_width))

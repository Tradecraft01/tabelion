#!/usr/bin/env python3
"""Draw Tabelion's icons without dependencies: an arched doorway over a threshold.

    python3 make_icons.py            # writes source.png (1024, app) and tray*.png (template)
    cargo tauri icon icons/source.png -o icons   # derives the bundle sizes (.icns, .ico, pngs)
"""
import os, struct, zlib, math

def png(path, w, h, px):
    raw = b"".join(b"\x00" + bytes(px[y * w * 4:(y + 1) * w * 4]) for y in range(h))
    def chunk(t, d):
        c = struct.pack(">I", len(d)) + t + d
        return c + struct.pack(">I", zlib.crc32(t + d) & 0xFFFFFFFF)
    data = b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, 8, 6, 0, 0, 0))
    data += chunk(b"IDAT", zlib.compress(raw, 9)) + chunk(b"IEND", b"")
    open(path, "wb").write(data)

def arch(x, y, cx, top, bottom, r):
    """Inside a doorway: a half-disc of radius r centred (cx, top + r) over a rectangle."""
    cy = top + r
    if y < cy:
        return (x - cx) ** 2 + (y - cy) ** 2 <= r * r
    return abs(x - cx) <= r and y <= bottom

def door(x, y, s, stroke):
    """The glyph in a unit square scaled by s; stroke is the line width in units."""
    u, v = x / s, y / s
    cx, top, bottom, r = 0.5, 0.16, 0.80, 0.25
    outline = arch(u, v, cx, top, bottom, r) and not arch(u, v, cx, top + stroke, bottom + 1, r - stroke)
    threshold = abs(v - (bottom + stroke / 2)) <= stroke / 2 and abs(u - cx) <= r + 0.09
    knob = (u - (cx + r * 0.45)) ** 2 + (v - 0.55) ** 2 <= (stroke * 0.75) ** 2
    return outline or threshold or knob

def render(size, fg, bg=None, stroke=0.075, radius=0.0, ss=4):
    px = bytearray(size * size * 4)
    for j in range(size):
        for i in range(size):
            cov = bgc = 0
            for a in range(ss):
                for b in range(ss):
                    x, y = i + (a + 0.5) / ss, j + (b + 0.5) / ss
                    if bg is not None:
                        # rounded square background
                        m, R = 0.0, radius * size
                        dx = max(abs(x - size / 2) - (size / 2 - R), 0)
                        dy = max(abs(y - size / 2) - (size / 2 - R), 0)
                        bgc += dx * dx + dy * dy <= R * R
                    cov += door(x, y, size, stroke)
            n = ss * ss
            k = (j * size + i) * 4
            if bg is None:
                px[k:k + 4] = bytes(fg) + bytes([round(255 * cov / n)])
            else:
                fa, ba = cov / n, bgc / n
                col = [round(fg[c] * fa + bg[c] * (1 - fa)) for c in range(3)]
                px[k:k + 4] = bytes(col) + bytes([round(255 * max(ba, fa if ba else 0))])
    return px

here = os.path.dirname(os.path.abspath(__file__))
INK, PAPER = (31, 42, 55), (244, 239, 228)
png(os.path.join(here, "source.png"), 1024, 1024, render(1024, PAPER, INK, stroke=0.06, radius=0.225, ss=3))
for size, name in [(22, "tray.png"), (44, "tray@2x.png")]:
    png(os.path.join(here, name), size, size, render(size, (0, 0, 0), stroke=0.095, ss=8))

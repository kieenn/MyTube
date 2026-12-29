"""Generates the YouTube app icon (.ico and .png) for the window, taskbar, tray, and shortcuts.

    python tools/accent_icons.py

Uses pure Python (no third-party dependencies) with 4x supersampled anti-aliasing.
Writes assets/streamtube.ico, assets/logo.png, and assets/accent/<rrggbb>.{ico,png}.
"""
import math
import os
import struct
import zlib

ACCENTS = [0xFF0033, 0xF0307E, 0xAB47BC, 0x3EA6FF, 0x00BFA5, 0x2BA640, 0xFFA000]
ASSETS = os.path.join(os.path.dirname(__file__), "..", "assets")
OUT = os.path.join(ASSETS, "accent")
ICO_SIZES = [16, 20, 24, 32, 40, 48, 64, 128, 256]


def inside_rounded_rect(x, y, x0, y0, x1, y1, r):
    if x < x0 or x > x1 or y < y0 or y > y1:
        return False
    cx = max(x0 + r, min(x, x1 - r))
    cy = max(y0 + r, min(y, y1 - r))
    dx, dy = x - cx, y - cy
    return dx * dx + dy * dy <= r * r


def inside_triangle(x, y, ax, ay, bx, by, cx, cy):
    d1 = (x - bx) * (ay - by) - (ax - bx) * (y - by)
    d2 = (x - cx) * (by - cy) - (bx - cx) * (y - cy)
    d3 = (x - ax) * (cy - ay) - (cx - ax) * (y - ay)
    has_neg = (d1 < 0) or (d2 < 0) or (d3 < 0)
    has_pos = (d1 > 0) or (d2 > 0) or (d3 > 0)
    return not (has_neg and has_pos)


def render_png(size):
    # 4x4 supersampling per pixel in normalized 0..64 space
    ss = 4
    inv_ss = 1.0 / ss
    inv_n = 1.0 / (ss * ss)
    scale = 64.0 / size
    raw = bytearray()
    for py in range(size):
        raw.append(0)  # PNG filter type 0 (None)
        for px in range(size):
            r_sum = g_sum = b_sum = a_sum = 0.0
            for sy in range(ss):
                y = (py + (sy + 0.5) * inv_ss) * scale
                for sx in range(ss):
                    x = (px + (sx + 0.5) * inv_ss) * scale
                    if inside_rounded_rect(x, y, 2.0, 11.0, 62.0, 53.0, 12.5):
                        if inside_triangle(x, y, 26.0, 22.8, 42.5, 32.0, 26.0, 41.2):
                            r_sum += 255.0
                            g_sum += 255.0
                            b_sum += 255.0
                            a_sum += 255.0
                        else:
                            r_sum += 255.0
                            g_sum += 0.0
                            b_sum += 51.0
                            a_sum += 255.0
            a = a_sum * inv_n
            if a > 0.0:
                r = round(r_sum / (a_sum / 255.0))
                g = round(g_sum / (a_sum / 255.0))
                b = round(b_sum / (a_sum / 255.0))
                raw.extend((min(255, r), min(255, g), min(255, b), min(255, round(a))))
            else:
                raw.extend((0, 0, 0, 0))

    def chunk(tag, data):
        return struct.pack(">I", len(data)) + tag + data + struct.pack(">I", zlib.crc32(tag + data) & 0xFFFFFFFF)

    ihdr = struct.pack(">IIBBBBB", size, size, 8, 6, 0, 0, 0)
    idat = zlib.compress(bytes(raw), 9)
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", ihdr) + chunk(b"IDAT", idat) + chunk(b"IEND", b"")


def build_ico(png_map):
    entries = list(png_map.items())
    header = struct.pack("<HHH", 0, 1, len(entries))
    offset = 6 + 16 * len(entries)
    dir_bytes = bytearray()
    img_bytes = bytearray()
    for sz, png in entries:
        w = 0 if sz >= 256 else sz
        h = 0 if sz >= 256 else sz
        dir_bytes.extend(struct.pack("<BBBBHHII", w, h, 0, 0, 1, 32, len(png), offset))
        img_bytes.extend(png)
        offset += len(png)
    return header + bytes(dir_bytes) + bytes(img_bytes)


def main():
    os.makedirs(OUT, exist_ok=True)
    png_map = {sz: render_png(sz) for sz in ICO_SIZES}
    ico_data = build_ico(png_map)
    png_256 = png_map[256]

    with open(os.path.join(ASSETS, "logo.png"), "wb") as f:
        f.write(png_256)
    with open(os.path.join(ASSETS, "streamtube.ico"), "wb") as f:
        f.write(ico_data)
    print("wrote assets/logo.png & assets/streamtube.ico")

    for a in ACCENTS:
        name = f"{a:06x}"
        with open(os.path.join(OUT, name + ".png"), "wb") as f:
            f.write(png_256)
        with open(os.path.join(OUT, name + ".ico"), "wb") as f:
            f.write(ico_data)
        print("wrote", name)


if __name__ == "__main__":
    main()

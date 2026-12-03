"""Generate the DiskScope app icon: a low-poly hard drive on a pastel background.

Usage:  python assets/make_icon.py   (needs Pillow)
Writes assets/diskscope.png (1024 px) and assets/diskscope.ico (16-256 px).
"""

import math
import random
from pathlib import Path

from PIL import Image, ImageDraw, ImageFilter

OUT = Path(__file__).resolve().parent
SS = 4  # supersampling factor
N = 1024 * SS
rng = random.Random(7)


def hexrgb(h):
    h = h.lstrip("#")
    return tuple(int(h[i : i + 2], 16) for i in (0, 2, 4))


def mix(a, b, t):
    return tuple(round(a[i] + (b[i] - a[i]) * t) for i in range(3))


def shade(c, f):
    return tuple(max(0, min(255, round(v * f))) for v in c)


# ---------------------------------------------------------------- background
PEACH, LAVENDER, MINT = hexrgb("#FFD3C4"), hexrgb("#D8CCF6"), hexrgb("#C8EEDF")


def bg_color(x, y):
    """Diagonal pastel gradient: peach (top-left) → lavender → mint (bottom-right)."""
    t = (x + y) / (2 * N)
    return mix(PEACH, LAVENDER, t / 0.6) if t < 0.6 else mix(LAVENDER, MINT, (t - 0.6) / 0.4)


def background():
    img = Image.new("RGB", (N, N))
    d = ImageDraw.Draw(img)
    cells = 7
    step = N / cells
    pts = [
        [
            (
                i * step + (rng.uniform(-0.3, 0.3) * step if 0 < i < cells else 0),
                j * step + (rng.uniform(-0.3, 0.3) * step if 0 < j < cells else 0),
            )
            for i in range(cells + 1)
        ]
        for j in range(cells + 1)
    ]
    for j in range(cells):
        for i in range(cells):
            a, b, c, e = pts[j][i], pts[j][i + 1], pts[j + 1][i + 1], pts[j + 1][i]
            tris = [(a, b, c), (a, c, e)] if (i + j) % 2 else [(a, b, e), (b, c, e)]
            for t in tris:
                cx = sum(p[0] for p in t) / 3
                cy = sum(p[1] for p in t) / 3
                col = shade(bg_color(cx, cy), rng.uniform(0.96, 1.04))
                d.polygon(t, fill=col)
    return img


# ---------------------------------------------------------------- drive model
# 3.5" drive proportions, in model units; x = width, y = depth, z = height.
W, D, H = 100.0, 140.0, 22.0
C30, S30 = math.cos(math.radians(30)), math.sin(math.radians(30))


def _raw(x, y, z):
    return ((x - y) * C30, (x + y) * S30 - z)


# Fit the projected box into the middle of the canvas.
_corners = [_raw(x, y, z) for x in (0, W) for y in (0, D) for z in (0, H)]
_minx, _maxx = min(p[0] for p in _corners), max(p[0] for p in _corners)
_miny, _maxy = min(p[1] for p in _corners), max(p[1] for p in _corners)
FILL = 0.80  # fraction of the canvas width the drive spans
SCALE = N * FILL / (_maxx - _minx)
OX = N / 2 - (_minx + _maxx) / 2 * SCALE
OY = N * 0.47 - (_miny + _maxy) / 2 * SCALE


def iso(x, y, z):
    rx, ry = _raw(x, y, z)
    return (OX + rx * SCALE, OY + ry * SCALE)


BODY_TOP = hexrgb("#6F7FA8")
BODY_RIGHT = hexrgb("#4A5780")
BODY_LEFT = hexrgb("#3A4468")
PLATTER = hexrgb("#E9EDF6")
HUB = hexrgb("#9AA6C2")
ARM = hexrgb("#F2877E")
ARM_DARK = hexrgb("#C9655F")


def facet(d, pts3, color, jitter=0.05):
    d.polygon([iso(*p) for p in pts3], fill=shade(color, rng.uniform(1 - jitter, 1 + jitter)))


def grid_face(d, corner, u, v, nu, nv, color, jitter=0.05):
    """Triangulate a planar face spanned by vectors u, v into a jittered low-poly mesh."""
    pts = []
    for j in range(nv + 1):
        row = []
        for i in range(nu + 1):
            fu, fv = i / nu, j / nv
            if 0 < i < nu:
                fu += rng.uniform(-0.25, 0.25) / nu
            if 0 < j < nv:
                fv += rng.uniform(-0.25, 0.25) / nv
            row.append(tuple(corner[k] + u[k] * fu + v[k] * fv for k in range(3)))
        pts.append(row)
    for j in range(nv):
        for i in range(nu):
            a, b, c, e = pts[j][i], pts[j][i + 1], pts[j + 1][i + 1], pts[j + 1][i]
            for t in ([(a, b, c), (a, c, e)] if (i + j) % 2 else [(a, b, e), (b, c, e)]):
                facet(d, t, color, jitter)


def drive(img):
    # Soft shadow under the drive.
    shadow = Image.new("L", (N, N), 0)
    sd = ImageDraw.Draw(shadow)
    sd.polygon(
        [iso(6, 10, -4), iso(W + 8, 10, -4), iso(W + 8, D + 10, -4), iso(6, D + 10, -4)], fill=90
    )
    shadow = shadow.filter(ImageFilter.GaussianBlur(N * 0.025))
    img.paste(hexrgb("#7A6FA0"), (0, 0), shadow)

    d = ImageDraw.Draw(img)
    # Visible sides: x = W (right) and y = D (left/front).
    grid_face(d, (W, 0, 0), (0, D, 0), (0, 0, H), 5, 1, BODY_RIGHT, 0.04)
    grid_face(d, (0, D, 0), (W, 0, 0), (0, 0, H), 4, 1, BODY_LEFT, 0.04)
    grid_face(d, (0, 0, H), (W, 0, 0), (0, D, 0), 4, 6, BODY_TOP, 0.05)

    # SATA connector notches on the front face.
    for x0, x1 in ((14, 34), (40, 74)):
        facet(d, [(x0, D, 6), (x1, D, 6), (x1, D, 13), (x0, D, 13)], hexrgb("#2A3150"), 0)

    # Platter: a low-poly disc whose facets catch light at different angles.
    z = H + 0.6
    cx, cy, r = W * 0.5, D * 0.40, W * 0.42
    seg = 16
    ring = [
        (cx + r * math.cos(2 * math.pi * k / seg), cy + r * math.sin(2 * math.pi * k / seg), z)
        for k in range(seg)
    ]
    inner = [
        (cx + r * 0.55 * math.cos(2 * math.pi * (k + 0.5) / seg),
         cy + r * 0.55 * math.sin(2 * math.pi * (k + 0.5) / seg), z)
        for k in range(seg)
    ]
    centre = (cx, cy, z)
    for k in range(seg):
        a, b = ring[k], ring[(k + 1) % seg]
        ia, ib = inner[k], inner[(k - 1) % seg]
        ang = 2 * math.pi * (k + 0.5) / seg
        sheen = 0.80 + 0.20 * math.cos(ang - math.radians(225))
        d.polygon([iso(*p) for p in (a, b, ia)], fill=shade(PLATTER, sheen))
        d.polygon([iso(*p) for p in (a, ia, ib)], fill=shade(PLATTER, sheen * 0.93))
        d.polygon([iso(*p) for p in (centre, ia, ib)], fill=shade(PLATTER, 0.86 + 0.1 * math.sin(ang * 2)))

    # Spindle hub.
    hub = [
        (cx + r * 0.16 * math.cos(2 * math.pi * k / 8), cy + r * 0.16 * math.sin(2 * math.pi * k / 8), z + 1)
        for k in range(8)
    ]
    for k in range(8):
        facet(d, [(cx, cy, z + 1), hub[k], hub[(k + 1) % 8]], HUB, 0.08)

    # Actuator arm: pivot near the back-right corner, head resting over the platter.
    px, py = W * 0.84, D * 0.86
    hx, hy = cx + r * 0.42, cy + r * 0.62
    ang = math.atan2(hy - py, hx - px)
    nx, ny = -math.sin(ang), math.cos(ang)
    za = z + 2.5
    wb, wt = 7.5, 2.8  # half-widths at base and tip
    base_l = (px + nx * wb, py + ny * wb, za)
    base_r = (px - nx * wb, py - ny * wb, za)
    tip_l = (hx + nx * wt, hy + ny * wt, za)
    tip_r = (hx - nx * wt, hy - ny * wt, za)
    mid = ((px + hx) / 2, (py + hy) / 2, za)
    facet(d, [base_l, tip_l, mid], ARM, 0)
    facet(d, [base_r, mid, tip_r], ARM_DARK, 0)
    facet(d, [base_l, base_r, mid], shade(ARM, 0.92), 0)
    facet(d, [tip_l, tip_r, mid], shade(ARM, 1.06), 0)
    piv = [
        (px + 11 * math.cos(2 * math.pi * k / 8), py + 11 * math.sin(2 * math.pi * k / 8), za + 0.5)
        for k in range(8)
    ]
    for k in range(8):
        facet(d, [(px, py, za + 0.5), piv[k], piv[(k + 1) % 8]], ARM_DARK if k % 2 else ARM, 0.06)


def rounded_mask(radius):
    m = Image.new("L", (N, N), 0)
    ImageDraw.Draw(m).rounded_rectangle((0, 0, N - 1, N - 1), radius=radius, fill=255)
    return m


def main():
    img = background()
    drive(img)
    out = Image.new("RGBA", (N, N), (0, 0, 0, 0))
    out.paste(img, (0, 0), rounded_mask(int(N * 0.2)))
    big = out.resize((1024, 1024), Image.LANCZOS)
    big.save(OUT / "diskscope.png")
    sizes = [256, 128, 64, 48, 32, 24, 16]
    big.save(OUT / "diskscope.ico", sizes=[(s, s) for s in sizes])
    print("wrote", OUT / "diskscope.png", "and", OUT / "diskscope.ico")


if __name__ == "__main__":
    main()

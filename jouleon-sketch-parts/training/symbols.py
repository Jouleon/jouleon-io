"""Symbols and circuits drawn by a program like a hand with a pen, in the ink domain of `ink.py`.

CGHD has no IGBT, no current source and only few MOSFETs, and its transistors do not say on which
side the drain is; here every kind and direction is known. All drawings are our own.

A symbol is a function without arguments that rolls its own shape. It returns
(strokes, box, x of the drain-source axis for transistors) in a frame of size 1: first pin at the
top (0.5, 0), second at the bottom (0.5, 1), gate on the left. A stroke is (kind, points) with the
kinds "l" line, "f" filled area, "d" dot. The box (x0, y0, x1, y1) is the symbol without its leads.
"""

import math

import cv2
import numpy as np

# The order is that of `PartClass::ALL` in src/lib.rs.
CLASSES = [
    "resistor",
    "capacitor",
    "inductor",
    "diode",
    "voltage_source",
    "current_source",
    "switch",
    "mosfet",
    "igbt",
    "transformer",
    "op_amp",
    "ground",
    "terminal",
    "text",
    "bjt",
    "other",
]
INDEX = {c: i for i, c in enumerate(CLASSES)}
rng = np.random.default_rng()


def seed(s):
    """Same seed, same drawings."""
    global rng
    rng = np.random.default_rng(s)


def uniform(a, b):
    return rng.uniform(a, b)


def chance(p):
    """True with probability p."""
    return rng.random() < p


class Pen:
    """Width, tremor and darkness of one pen; `size` of the symbols in px."""

    def __init__(s, size, w=None):
        s.w = w or max(1.0, size * uniform(0.012, 0.032))
        s.jit = uniform(0.002, 0.012) * size
        s.over = uniform(0, 0.02) * size
        s.dark = uniform(0.75, 1)


def shaken(pts, jit, closed=False):
    """The polyline with more points, moved a little by a slow tremor."""
    p = np.asarray(pts, float)
    if closed:
        p = np.vstack([p, p[:1]])
    d = np.hypot(*np.diff(p, axis=0).T)
    L = d.sum()
    if L < 1e-06:
        return p
    n = int(np.clip(L / 6, 2, 60))
    t = np.concatenate([[0], np.cumsum(d)])
    q = np.linspace(0, L, n)
    q = np.unique(np.concatenate([q, t]))
    r = np.stack([np.interp(q, t, p[:, i]) for i in (0, 1)], 1)
    m = max(2, int(L / 40) + 2)
    z = rng.normal(0, jit, (m, 2))
    x = np.linspace(0, L, m)
    r += np.stack([np.interp(q, x, z[:, i]) for i in (0, 1)], 1)
    return r


def arc(cx, cy, rx, ry, a0, a1, n=18):
    """Points on an ellipse from angle a0 to a1 in degrees, clockwise in the picture."""
    a = np.linspace(math.radians(a0), math.radians(a1), n)
    return np.stack([cx + rx * np.cos(a), cy + ry * np.sin(a)], 1)


def line(*p):
    return ("l", np.array(p, float))


def fill(*p):
    return ("f", np.array(p, float))


def arrow(tip, frm, s=0.09, filled=None):
    """Arrow head at `tip` of a line that comes from `frm`."""
    t = np.array(tip, float)
    d = t - np.array(frm, float)
    d /= np.hypot(*d) + 1e-09
    n = np.array([-d[1], d[0]])
    a = t - d * s + n * s * 0.6
    b = t - d * s - n * s * 0.6
    if filled is None:
        filled = chance(0.6)
    return fill(a, t, b) if filled else line(a, t, b)


def signs(x, y0, y1, s=0.05):
    """A plus at (x, y0) and mostly a minus at (x, y1)."""
    o = [line((x - s, y0), (x + s, y0)), line((x, y0 - s), (x, y0 + s))]
    if chance(0.9):
        o.append(line((x - s, y1), (x + s, y1)))
    return o


def resistor():
    """Box or zigzag."""
    a, b = (uniform(0.14, 0.3), 0)
    b = 1 - a
    w = uniform(0.07, 0.16)
    if chance(0.5):
        s = [line((0.5 - w, a), (0.5 + w, a), (0.5 + w, b), (0.5 - w, b), (0.5 - w, a))]
        if chance(0.05):
            s = [fill((0.5 - w, a), (0.5 + w, a), (0.5 + w, b), (0.5 - w, b))]
    else:
        n = int(rng.integers(5, 10))
        y = np.linspace(a, b, n + 2)
        w = uniform(0.07, 0.13)
        s = [
            line(
                (0.5, a),
                *[(0.5 + (w if i % 2 else -w), (y[i] + y[i + 1]) / 2 + 0.0) for i in range(n + 1)],
                (0.5, b)
            )
        ]
    return (s + [line((0.5, 0), (0.5, a)), line((0.5, b), (0.5, 1))], (0.5 - w, a, 0.5 + w, b))


def capacitor():
    """Two lines, line and arc, or two boxes; sometimes with a plus."""
    g = uniform(0.05, 0.11)
    w = uniform(0.14, 0.3)
    a, b = (0.5 - g / 2 - 0.02, 0.5 + g / 2 + 0.02)
    s = []
    k = rng.integers(0, 5)
    y0, y1 = (a, b)
    if k == 0:
        s += [line((0.5 - w, a), (0.5 + w, a)), line(*arc(0.5, b + 0.12, w, 0.12, 200, 340))]
        y1 = b + 0.08
    elif k == 1:
        h = uniform(0.04, 0.08)
        s += [
            line((0.5 - w, a), (0.5 + w, a), (0.5 + w, a - h), (0.5 - w, a - h), (0.5 - w, a)),
            (fill if chance(0.6) else line)(
                (0.5 - w, b), (0.5 + w, b), (0.5 + w, b + h), (0.5 - w, b + h), (0.5 - w, b)
            ),
        ]
        y0, y1 = (a - h, b + h)
    else:
        s += [line((0.5 - w, a), (0.5 + w, a)), line((0.5 - w, b), (0.5 + w, b))]
    if chance(0.2):
        x = 0.5 + w * 0.8 * (1 if chance(0.5) else -1)
        q = 0.03
        s += [
            line((x - q, y0 - 0.07), (x + q, y0 - 0.07)),
            line((x, y0 - 0.07 - q), (x, y0 - 0.07 + q)),
        ]
    ya = y0 if k == 1 else a
    yb = y1 if k == 1 else b
    return (
        s + [line((0.5, 0), (0.5, ya)), line((0.5, yb if k else b), (0.5, 1))],
        (0.5 - w, y0 - 0.01, 0.5 + w, y1 + 0.01),
    )


def inductor():
    """Arcs, loops, or a (filled) box."""
    a = uniform(0.12, 0.28)
    b = 1 - a
    n = int(rng.integers(3, 7))
    k = chance(0.5)
    sg = 1 if chance(0.5) else -1
    if chance(0.12):
        w = uniform(0.06, 0.11)
        return (
            [
                fill((0.5 - w, a), (0.5 + w, a), (0.5 + w, b), (0.5 - w, b)),
                line((0.5, 0), (0.5, a)),
                line((0.5, b), (0.5, 1)),
            ],
            (0.5 - w, a, 0.5 + w, b),
        )
    h = (b - a) / n
    rx = uniform(0.07, 0.15)
    if k:
        p = np.vstack([arc(0.5, a + h * (i + 0.5), sg * rx, h / 2, -90, 90) for i in range(n)])
        x = (0.5, 0.5 + rx) if sg > 0 else (0.5 - rx, 0.5)
    else:
        t = np.linspace(0, 1, n * 20)
        p = np.stack(
            [
                0.5 + sg * (rx * 0.35 - rx * np.cos(2 * np.pi * n * t) * 0.65),
                a + (b - a) * t - h * 0.42 * np.sin(2 * np.pi * n * t),
            ],
            1,
        )
        p[0] = (0.5, a)
        p[-1] = (0.5, b)
        x = (p[:, 0].min(), p[:, 0].max())
    return (
        [("l", p), line((0.5, 0), (0.5, a)), line((0.5, b), (0.5, 1))],
        (x[0] - 0.01, a, x[1] + 0.01, b),
    )


def diode():
    """Also with the bars of Zener and Schottky and the arrows of light."""
    h = uniform(0.2, 0.36)
    w = h * uniform(0.42, 0.68)
    a, b = (0.5 - h / 2, 0.5 + h / 2)
    f = chance(0.45)
    s = [
        (fill if f else line)((0.5 - w, a), (0.5 + w, a), (0.5, b), (0.5 - w, a)),
        line((0.5 - w, b), (0.5 + w, b)),
    ]
    k = rng.random()
    y1 = b
    x1 = 0.5 + w
    if k < 0.12:
        s += [
            line((0.5 + w, b), (0.5 + w + 0.03, b - 0.05)),
            line((0.5 - w, b), (0.5 - w - 0.03, b + 0.05)),
        ]
    elif k < 0.24:
        s += [
            line((0.5 + w, b), (0.5 + w, b - 0.05), (0.5 + w - 0.04, b - 0.05)),
            line((0.5 - w, b), (0.5 - w, b + 0.05), (0.5 - w + 0.04, b + 0.05)),
        ]
    elif k < 0.32:
        for d in (0, 0.09):
            s += [
                line((0.5 + w * 0.8, 0.48 + d), (0.5 + w + 0.12, 0.42 + d)),
                arrow((0.5 + w + 0.12, 0.42 + d), (0.5 + w * 0.8, 0.48 + d), 0.04),
            ]
        x1 = 0.5 + w + 0.12
    s += [line((0.5, 0), (0.5, a)), line((0.5, b), (0.5, 1))]
    if chance(0.4) and (not f):
        s.append(line((0.5, a), (0.5, b)))
    return (s, (0.5 - w, a, x1, y1 + 0.01))


def voltage_source():
    """Battery of 1 to 3 cells, or a circle with a line, signs or a wave."""
    k = rng.random()
    if k < 0.3:
        n = int(rng.integers(1, 4))
        g = uniform(0.05, 0.09)
        w = uniform(0.15, 0.28)
        w2 = w * uniform(0.4, 0.65)
        y = 0.5 - g * (2 * n - 1) / 2
        s = [line((0.5, 0), (0.5, y))]
        y0 = y
        for i in range(n):
            s += [line((0.5 - w, y), (0.5 + w, y)), line((0.5 - w2, y + g), (0.5 + w2, y + g))]
            y += 2 * g
        y1 = y - g
        s.append(line((0.5, y1), (0.5, 1)))
        if chance(0.4):
            q = 0.03
            x = 0.5 + w * 0.8
            s += [
                line((x - q, y0 - 0.07), (x + q, y0 - 0.07)),
                line((x, y0 - 0.07 - q), (x, y0 - 0.07 + q)),
            ]
        return (s, (0.5 - w, y0 - 0.01, 0.5 + w, y1 + 0.01))
    r = uniform(0.17, 0.3)
    s = [
        line(
            *arc(
                0.5,
                0.5,
                r,
                r * uniform(0.92, 1.08),
                -90 + uniform(-9, 9),
                270 + uniform(-9, 20),
                30,
            )
        ),
        line((0.5, 0), (0.5, 0.5 - r)),
        line((0.5, 0.5 + r), (0.5, 1)),
    ]
    if k < 0.52:
        s.append(line((0.5, 0.5 - r), (0.5, 0.5 + r)))
    elif k < 0.8:
        s += signs(0.5, 0.5 - r * 0.45, 0.5 + r * 0.45, r * 0.24)
    elif k < 0.95:
        t = np.linspace(-1, 1, 16)
        s.append(("l", np.stack([0.5 + t * r * 0.6, 0.5 - np.sin(t * np.pi) * r * 0.28], 1)))
    if k >= 0.95 or (k < 0.52 and chance(0.7)):
        s += signs(
            0.5 + (r + 0.07) * (1 if chance(0.7) else -1), 0.5 - r * 0.9, 0.5 + r * 0.9, 0.04
        )
    return (s, (0.5 - r, 0.5 - r, 0.5 + r, 0.5 + r))


def current_source():
    """Circle with an arrow, IEC circle with an arrow beside, or two circles. First pin: arrow tail."""
    r = uniform(0.17, 0.3)
    s = [
        line(
            *arc(
                0.5,
                0.5,
                r,
                r * uniform(0.92, 1.08),
                -90 + uniform(-9, 9),
                270 + uniform(-9, 20),
                30,
            )
        ),
        line((0.5, 0), (0.5, 0.5 - r)),
        line((0.5, 0.5 + r), (0.5, 1)),
    ]
    k = rng.random()
    if k < 0.6:
        q = r * uniform(0.5, 0.75)
        s += [
            line((0.5, 0.5 - q), (0.5, 0.5 + q)),
            arrow((0.5, 0.5 + q), (0.5, 0.5 - q), r * uniform(0.35, 0.55)),
        ]
    elif k < 0.85:
        s.append(line((0.5 - r, 0.5), (0.5 + r, 0.5)))
        x = 0.5 + (r + uniform(0.06, 0.1)) * (1 if chance(0.6) else -1)
        s += [
            line((x, 0.5 - r * 0.8), (x, 0.5 + r * 0.8)),
            arrow((x, 0.5 + r * 0.8), (x, 0.5 - r * 0.8), 0.07),
        ]
    else:
        r2 = r * 0.72
        o = r - r2
        s = [
            line(*arc(0.5, 0.5 - r2 * 0.45, r2, r2, -90, 275, 26)),
            line(*arc(0.5, 0.5 + r2 * 0.45, r2, r2, -90, 275, 26)),
            line((0.5, 0), (0.5, 0.5 - r2 * 1.45)),
            line((0.5, 0.5 + r2 * 1.45), (0.5, 1)),
        ]
        x = 0.5 + r2 + 0.07
        s += [
            line((x, 0.5 - r * 0.8), (x, 0.5 + r * 0.8)),
            arrow((x, 0.5 + r * 0.8), (x, 0.5 - r * 0.8), 0.07),
        ]
        return (s, (0.5 - r2, 0.5 - r2 * 1.45, 0.5 + r2, 0.5 + r2 * 1.45))
    return (s, (0.5 - r, 0.5 - r, 0.5 + r, 0.5 + r))


def switch():
    """Open lever, with or without contacts and actuator."""
    a = uniform(0.2, 0.32)
    b = 1 - a
    w = uniform(0.1, 0.25) * (1 if chance(0.5) else -1)
    t = uniform(-0.03, 0.06)
    s = [line((0.5, 0), (0.5, a)), line((0.5, b), (0.5, 1))]
    top = chance(0.5)
    s.append(line((0.5, b), (0.5 + w, a + t)) if top else line((0.5, a), (0.5 + w, b - t)))
    if chance(0.4):
        for y in (a, b):
            s.append(
                ("d", np.array([(0.5, y)]))
                if chance(0.4)
                else line(*arc(0.5, y, 0.025, 0.025, 0, 360, 10))
            )
    if chance(0.15):
        s += [line((0.5 + w * 0.5, 0.5), (0.5 + w * 0.5 - 0.3 * np.sign(w), 0.5))]
    x = sorted((0.5, 0.5 + w))
    return (s, (x[0] - 0.02, a - 0.02, x[1] + 0.02, b + 0.02))


def bar(x, y0, y1):
    return line((x, y0), (x, y1))


def mosfet():
    """n-channel with body arrow or the simple form, with or without body diode and circle."""
    c = uniform(0.36, 0.45)
    h = uniform(0.17, 0.28)
    y0, y1 = (0.5 - h, 0.5 + h)
    g = c - uniform(0.05, 0.1)
    s = []
    dx = c + uniform(0.09, 0.2)
    k = rng.random()
    T, B = (y0 - uniform(0, 0.02), y1 + uniform(0, 0.02))
    y0i, y1i = (y0 + 0.03, y1 - 0.03)
    s.append(bar(g, y0i, y1i))
    gy = 0.5 if chance(0.6) else y1i
    s.append(line((g, gy), (0, gy)))
    if k < 0.62:
        if chance(0.7):
            t = (y1 - y0) / 3
            for i in range(3):
                s.append(line((c, y0 + t * i + t * 0.12), (c, y0 + t * (i + 1) - t * 0.12)))
        else:
            s.append(line((c, y0), (c, y1)))
        t = (y1 - y0) / 6
        s += [
            line((c, y0 + t), (dx, y0 + t), (dx, 0)),
            line((c, y1 - t), (dx, y1 - t), (dx, 1)),
            line((c, 0.5), (dx, 0.5), (dx, y1 - t)),
        ]
        s.append(
            arrow((c + 0.01, 0.5), (dx + 0.1, 0.5), 0.07)
            if chance(0.85)
            else arrow((c + 0.09, 0.5), (c, 0.5), 0.07)
        )
        if chance(0.3):
            s.append(("d", np.array([(dx, y1 - t)])))
    else:
        t = 0.03
        s += [
            line((c, y0), (c, y1)),
            line((c, y0 + t), (dx, y0 + t), (dx, 0)),
            line((c, y1 - t), (dx, y1 - t), (dx, 1)),
        ]
        if chance(0.8):
            s.append(arrow((dx, y1 - t), (c, y1 - t), 0.07))
    x1 = dx + 0.02
    if chance(0.35):
        x = dx + uniform(0.12, 0.18)
        d = 0.07
        s += [
            line((dx, y0 - 0.02), (x, y0 - 0.02), (x, 0.5 - d)),
            line((x, 0.5 + d), (x, y1 + 0.02), (dx, y1 + 0.02)),
            (fill if chance(0.5) else line)(
                (x - d * 0.8, 0.5 + d), (x + d * 0.8, 0.5 + d), (x, 0.5 - d), (x - d * 0.8, 0.5 + d)
            ),
            line((x - d * 0.8, 0.5 - d), (x + d * 0.8, 0.5 - d)),
        ]
        x1 = x + d * 0.8
        T, B = (y0 - 0.03, y1 + 0.03)
    bx = [min(g, c) - 0.02, T, x1, B]
    if chance(0.15):
        r = max(bx[2] - bx[0], bx[3] - bx[1]) * 0.62
        m = ((bx[0] + bx[2]) / 2, 0.5)
        s.append(line(*arc(*m, r, r, 0, 365, 30)))
        bx = [m[0] - r, m[1] - r, m[0] + r, m[1] + r]
    return (s, tuple(bx), dx)


def bipolar(double):
    """IGBT (`double`: the gate line is apart from the channel) or bipolar transistor."""
    c = uniform(0.34, 0.46)
    h = uniform(0.14, 0.25)
    e = h + uniform(0.03, 0.12)
    dx = c + uniform(0.13, 0.24)
    s = [line((c, 0.5 - h), (c, 0.5 + h))]
    if double:
        g = c - uniform(0.05, 0.11)
        hh = h * uniform(0.75, 1.05)
        s += [line((g, 0.5 - hh), (g, 0.5 + hh))]
    else:
        g = c
    gy = 0.5 + (uniform(-0.02, 0.02) if chance(0.8) else h * 0.9 if double else 0)
    s.append(line((g, gy), (0, gy)))
    y = h * uniform(0.3, 0.65)
    s += [line((c, 0.5 - y), (dx, 0.5 - e), (dx, 0)), line((c, 0.5 + y), (dx, 0.5 + e), (dx, 1))]
    npn = double or chance(0.7)
    if npn:
        s.append(
            arrow(
                (dx, 0.5 + e) if chance(0.6) else (c + (dx - c) * 0.7, 0.5 + y + (e - y) * 0.7),
                (c, 0.5 + y),
                uniform(0.06, 0.1),
            )
        )
    else:
        s.append(arrow((c, 0.5 - y), (dx, 0.5 - e), uniform(0.06, 0.1)))
    x1 = dx + 0.01
    b = [g - 0.02, 0.5 - e - 0.01, x1, 0.5 + e + 0.01]
    if chance(0.25 if not double else 0.08):
        r = max(b[2] - b[0], b[3] - b[1]) * 0.6
        m = (b[0] + b[2]) / 2
        s.append(line(*arc(m, 0.5, r, r, 0, 365, 30)))
        b = [m - r, 0.5 - r, m + r, 0.5 + r]
    return (s, tuple(b), dx)


def igbt():
    return bipolar(True)


def bjt():
    return bipolar(False)


def ground():
    """Three bars, a triangle, hatching or one thick bar."""
    k = rng.random()
    w = uniform(0.12, 0.25)
    y = uniform(0.3, 0.5)
    s = [line((0.5, 0), (0.5, y))]
    if k < 0.6:
        g = uniform(0.05, 0.1)
        s += [
            line((0.5 - w, y), (0.5 + w, y)),
            line((0.5 - w * 0.62, y + g), (0.5 + w * 0.62, y + g)),
            line((0.5 - w * 0.25, y + 2 * g), (0.5 + w * 0.25, y + 2 * g)),
        ]
        h = 2 * g
    elif k < 0.8:
        h = uniform(0.12, 0.22)
        s += [
            (fill if chance(0.3) else line)((0.5 - w, y), (0.5 + w, y), (0.5, y + h), (0.5 - w, y))
        ]
    elif k < 0.9:
        h = 0.09
        s += [line((0.5 - w, y), (0.5 + w, y))] + [
            line((0.5 - w + w * 2 * i / 4 + 0.05, y), (0.5 - w + w * 2 * i / 4 - 0.03, y + h))
            for i in range(5)
        ]
    else:
        h = 0.03
        s += [line((0.5 - w, y), (0.5 + w, y)), line((0.5 - w, y + 0.015), (0.5 + w, y + 0.015))]
    return (s, (0.5 - w, y - 0.0, 0.5 + w, y + h + 0.01))


def terminal():
    """Small circle or arrow at the end of a wire."""
    r = uniform(0.035, 0.07)
    y = uniform(0.3, 0.45)
    if chance(0.75):
        return (
            [line((0.5, 0), (0.5, y - r)), line(*arc(0.5, y, r, r, 0, 365, 14))],
            (0.5 - r, y - r, 0.5 + r, y + r),
        )
    w = uniform(0.06, 0.1)
    return (
        [line((0.5, 0), (0.5, y + w)), line((0.5 - w, y), (0.5, y + w * 1.3), (0.5 + w, y))],
        (0.5 - w, y - w * 0.3, 0.5 + w, y + w * 1.4),
    )


def coil(x, a, b, n, sg, rx, fl):
    """One winding along x = const; `sg` is the side of the arcs, `fl` a filled box instead."""
    h = (b - a) / n
    if fl:
        return [fill((x - rx * 0.6, a), (x + rx * 0.6, a), (x + rx * 0.6, b), (x - rx * 0.6, b))]
    return [
        ("l", np.vstack([arc(x, a + h * (i + 0.5), sg * rx, h / 2, -90, 90, 9) for i in range(n)]))
    ]


def transformer():
    """Two windings side by side, leads to the left and right."""
    a, b = (uniform(0.1, 0.22), 0)
    b = 1 - a
    rx = uniform(0.05, 0.09)
    g = uniform(0.05, 0.12)
    xl, xr = (0.5 - g - rx, 0.5 + g + rx)
    n = int(rng.integers(3, 7))
    fl = chance(0.1)
    s = []
    s += coil(xl, a, b, n, 1, rx, fl)
    s += coil(xr, a, b, int(np.clip(n + rng.integers(-2, 3), 2, 7)), -1, rx, fl)
    m = int(rng.integers(0, 3))
    for i in range(m):
        x = 0.5 + (i - (m - 1) / 2) * 0.04
        s.append(line((x, a), (x, b)))
    s += [
        line((xl, a), (0, a)),
        line((xl, b), (0, b)),
        line((xr, a), (1, a)),
        line((xr, b), (1, b)),
    ]
    if chance(0.3):
        s.append(line((xr, 0.5), (1, 0.5)))
    x0, x1 = (xl - 0.02, xr + 0.02)
    if chance(0.6):
        q = 0.04
        s += [
            ("d", np.array([(xl - q, a + 0.05)])),
            ("d", np.array([(xr + q, a + 0.05 if chance(0.6) else b - 0.05)])),
        ]
        x0 -= 0.05
        x1 += 0.05
    return (s, (x0, a, x1, b))


def op_amp():
    """Triangle with the output at the top."""
    a, b = (uniform(0.18, 0.28), uniform(0.72, 0.82))
    w = uniform(0.26, 0.38)
    s = [
        line((0.5, a), (0.5 + w, b), (0.5 - w, b), (0.5, a)),
        line((0.5, 0), (0.5, a)),
        line((0.5 - w / 2, b), (0.5 - w / 2, 1)),
        line((0.5 + w / 2, b), (0.5 + w / 2, 1)),
    ]
    q = 0.03
    y = b - 0.09
    if chance(0.85):
        s += [
            line((0.5 - w / 2 - q, y), (0.5 - w / 2 + q, y)),
            line((0.5 + w / 2 - q, y), (0.5 + w / 2 + q, y)),
            line((0.5 + w / 2, y - q), (0.5 + w / 2, y + q)),
        ]
    return (s, (0.5 - w, a, 0.5 + w, b))


def other():
    """Symbols Jouleon has no part for: lamp, adjustable resistor, thyristor, fuse, meter, motor, box."""
    k = int(rng.integers(0, 6))
    r = uniform(0.18, 0.28)
    lead = lambda y0, y1: [line((0.5, 0), (0.5, y0)), line((0.5, y1), (0.5, 1))]
    if k == 0:
        return (
            [
                line(*arc(0.5, 0.5, r, r, -90, 280, 28)),
                line((0.5 - r * 0.7, 0.5 - r * 0.7), (0.5 + r * 0.7, 0.5 + r * 0.7)),
                line((0.5 - r * 0.7, 0.5 + r * 0.7), (0.5 + r * 0.7, 0.5 - r * 0.7)),
            ]
            + lead(0.5 - r, 0.5 + r),
            (0.5 - r, 0.5 - r, 0.5 + r, 0.5 + r),
        )
    if k == 1:
        w, a = (0.1, 0.25)
        return (
            [
                line((0.5 - w, a), (0.5 + w, a), (0.5 + w, 1 - a), (0.5 - w, 1 - a), (0.5 - w, a)),
                line((0.5 - w * 2.2, 0.62), (0.5 + w * 2.2, 0.38)),
                arrow((0.5 + w * 2.2, 0.38), (0.5 - w * 2.2, 0.62), 0.07),
            ]
            + lead(a, 1 - a),
            (0.5 - w * 2.3, a, 0.5 + w * 2.3, 1 - a),
        )
    if k == 2:
        w = 0.15
        return (
            [
                line((0.5 - w, 0.38), (0.5 + w, 0.38), (0.5, 0.62), (0.5 - w, 0.38)),
                line((0.5 - w, 0.62), (0.5 + w, 0.62)),
                line((0.5, 0.62), (0.3, 0.78), (0, 0.78)),
            ]
            + lead(0.38, 0.62),
            (0.3, 0.38, 0.5 + w, 0.78),
        )
    if k == 3:
        w, a = (0.08, 0.28)
        return (
            [
                line((0.5 - w, a), (0.5 + w, a), (0.5 + w, 1 - a), (0.5 - w, 1 - a), (0.5 - w, a)),
                line((0.5, a), (0.5, 1 - a)),
            ]
            + lead(a, 1 - a),
            (0.5 - w, a, 0.5 + w, 1 - a),
        )
    if k == 4:
        s = [line(*arc(0.5, 0.5, r, r, -90, 280, 28))] + lead(0.5 - r, 0.5 + r)
        c = r * 0.5
        s += (
            [
                line((0.5 - c, 0.5 + c), (0.5, 0.5 - c), (0.5 + c, 0.5 + c)),
                line((0.5 - c * 0.5, 0.5), (0.5 + c * 0.5, 0.5)),
            ]
            if chance(0.5)
            else [
                line(
                    (0.5 - c, 0.5 + c),
                    (0.5 - c, 0.5 - c),
                    (0.5, 0.5),
                    (0.5 + c, 0.5 - c),
                    (0.5 + c, 0.5 + c),
                )
            ]
        )
        return (s, (0.5 - r, 0.5 - r, 0.5 + r, 0.5 + r))
    w = uniform(0.2, 0.4)
    h = uniform(0.2, 0.35)
    return (
        [
            line(
                (0.5 - w, 0.5 - h),
                (0.5 + w, 0.5 - h),
                (0.5 + w, 0.5 + h),
                (0.5 - w, 0.5 + h),
                (0.5 - w, 0.5 - h),
            )
        ]
        + lead(0.5 - h, 0.5 + h),
        (0.5 - w, 0.5 - h, 0.5 + w, 0.5 + h),
    )


DRAW = {
    "resistor": resistor,
    "capacitor": capacitor,
    "inductor": inductor,
    "diode": diode,
    "voltage_source": voltage_source,
    "current_source": current_source,
    "switch": switch,
    "mosfet": mosfet,
    "igbt": igbt,
    "transformer": transformer,
    "op_amp": op_amp,
    "ground": ground,
    "terminal": terminal,
    "bjt": bjt,
    "other": other,
}
# Kinds with a first pin that differs from the second.
DIRECTED = {"diode", "voltage_source", "current_source", "mosfet", "igbt", "bjt", "op_amp"}


def stroke(picture, s, pen, shift=4):
    """Draws strokes `s` (points in px) into `picture`."""
    f = 1 << shift
    for kind, p in s:
        if kind == "d":
            cv2.circle(
                picture,
                tuple((int(v * f) for v in p[0])),
                int(pen.w * uniform(1.2, 1.9) * f),
                255 * pen.dark,
                -1,
                cv2.LINE_AA,
                shift,
            )
            continue
        q = shaken(p, pen.jit)
        q = (q * f).round().astype(np.int32)
        if kind == "f":
            if chance(0.8):
                cv2.fillPoly(picture, [q], 255 * pen.dark, cv2.LINE_AA, shift)
        w = max(1, pen.w * uniform(0.85, 1.15))
        w = int(w) + (rng.random() < w % 1)
        cv2.polylines(picture, [q], False, 255 * pen.dark, w, cv2.LINE_AA, shift)


def place(name, cx, cy, size, turn, mirror, jitter=True):
    """Strokes and box of symbol `name` around (cx, cy), `size` px long with its leads. `turn`: quarter
    turns clockwise, so that the first pin is at 0 top, 1 right, 2 bottom, 3 left."""
    r = DRAW[name]()
    s, b = (r[0], r[1])
    dx = r[2] if len(r) > 2 else 0.5
    asp = uniform(0.9, 1.1) if jitter else 1
    rot = uniform(-6, 6) if jitter and chance(0.7) else 0
    A = np.array([[asp * (-1 if mirror else 1), 0], [0, 1]])
    t = math.radians(90 * turn + rot)
    A = np.array([[math.cos(t), -math.sin(t)], [math.sin(t), math.cos(t)]]) @ A * size
    off = np.array([dx if name in ("mosfet", "igbt", "bjt") else 0.5, 0.5])
    f = lambda p: (np.asarray(p, float) - off) @ A.T + (cx, cy)
    s = [(k, f(p)) for k, p in s]
    c = f([(b[0], b[1]), (b[2], b[1]), (b[2], b[3]), (b[0], b[3])])
    box = [*c.min(0), *c.max(0)]
    return (s, box)


# Pieces of real handwriting (ink, uint8) cut from the photos; filled by pool.py.
WRITING = []


def text(picture, x, y, h):
    """Writes something at (x, y) with height h if there is room; returns its box or None."""
    if WRITING and chance(0.75):
        t = WRITING[int(rng.integers(len(WRITING)))]
        z = h / t.shape[0] * uniform(0.8, 1.3)
        w = max(3, int(t.shape[1] * z))
        k = max(3, int(t.shape[0] * z))
        t = cv2.resize(t, (w, k), interpolation=cv2.INTER_AREA)
    else:
        L = (
            "RCLDVQTMU"[int(rng.integers(9))] + str(int(rng.integers(1, 20)))
            if chance(0.4)
            else str(int(rng.integers(1, 999)))
            + [" V", "k", "u", "uF", "mH", " A", "n", "uH", " kHz", "M"][int(rng.integers(10))]
        )
        f = int(rng.integers(0, 8))
        z = h / 22
        th = max(1, int(z * uniform(1.2, 2.6)))
        (w, k), b = cv2.getTextSize(L, f, z, th)
        t = np.zeros((k + b + 4, w + 4), np.uint8)
        cv2.putText(t, L, (2, k + 1), f, z, int(uniform(180, 255)), th, cv2.LINE_AA)
        a = np.array([[1, uniform(-0.25, 0.1), 0], [uniform(-0.05, 0.05), 1, 0]], np.float32)
        a[0, 2] = -min(0, a[0, 1] * t.shape[0])
        t = cv2.warpAffine(t, a, (t.shape[1] + int(abs(a[0, 1]) * t.shape[0]) + 2, t.shape[0] + 3))
    x, y = (int(x), int(y))
    H, W = picture.shape
    k, w = t.shape
    if x < 2 or y < 2 or x + w >= W - 2 or (y + k >= H - 2):
        return None
    v = picture[y : y + k, x : x + w]
    if v.max() > 90:
        return None
    np.maximum(v, t, out=v)
    m = np.argwhere(t > 90)
    if len(m) < 4:
        return None
    (a, b), (c, d) = (m.min(0), m.max(0))
    return [x + b, y + a, x + d + 1, y + c + 1]


EDGE_PARTS = [
    "resistor",
    "capacitor",
    "inductor",
    "diode",
    "voltage_source",
    "current_source",
    "switch",
    "mosfet",
    "igbt",
    "bjt",
    "other",
]
EDGE_SHARES = np.array([1.3, 1.3, 1.3, 1.6, 1.1, 1.5, 0.8, 2.4, 2.6, 0.6, 0.7])
EDGE_SHARES /= EDGE_SHARES.sum()


def circuit(W=960, H=720):
    """A random circuit on a grid: the picture (ink, uint8) and its objects [class, x0, y0, x1, y1, side of
    the first pin or -1]. The connections make no sense, only the symbols count."""
    picture = np.zeros((H, W), np.uint8)
    ob = []
    g = uniform(85, 190)
    nx = int((W - 60) // g)
    ny = int((H - 60) // g)
    pen = Pen(g, None)
    pen.w = uniform(1.6, 5.5) * (0.6 + 0.4 * g / 130)
    X = [30 + (W - 60 - nx * g) / 2 + i * g for i in range(nx + 1)]
    Y = [30 + (H - 60 - ny * g) / 2 + i * g for i in range(ny + 1)]
    N = {
        (i, j): (X[i] + uniform(-0.06, 0.06) * g, Y[j] + uniform(-0.06, 0.06) * g)
        for i in range(nx + 1)
        for j in range(ny + 1)
    }
    deg = {}
    favour = None if chance(0.6) else [int(rng.integers(len(EDGE_PARTS))) for _ in range(3)]
    fills = uniform(0.35, 0.8)
    cells = set()
    for i in range(nx):
        for j in range(ny):
            if chance(0.07) and (i, j) not in cells:
                n = "transformer" if chance(0.6) else "op_amp"
                cells.add((i, j))
                t = int(rng.integers(4)) if chance(0.4) else 0 if n == "transformer" else 1
                s, b = place(
                    n,
                    (X[i] + X[i + 1]) / 2,
                    (Y[j] + Y[j + 1]) / 2,
                    g * uniform(0.8, 1),
                    t,
                    chance(0.5),
                )
                stroke(picture, s, pen)
                ob.append([INDEX[n], *b, t if n == "op_amp" else -1])

    def busy(a, b):
        (i, j), (k, l) = (a, b)
        return any(
            (c in cells for c in ([(i, j), (i - 1, j)] if i == k else [(i, j), (i, j - 1)]))
        ) and chance(0.8)

    E = [((i, j), (i + 1, j)) for i in range(nx) for j in range(ny + 1)] + [
        ((i, j), (i, j + 1)) for i in range(nx + 1) for j in range(ny)
    ]
    for a, b in E:
        if not chance(fills) or busy(a, b):
            continue
        p, q = (np.array(N[a]), np.array(N[b]))
        v = a[0] == b[0]
        if chance(0.45):
            stroke(picture, [("l", np.array([p, q]))], pen)
        else:
            n = (
                EDGE_PARTS[favour[int(rng.integers(3))]]
                if favour and chance(0.75)
                else EDGE_PARTS[int(rng.choice(len(EDGE_PARTS), p=EDGE_SHARES))]
            )
            tr = n in ("mosfet", "igbt", "bjt")
            if tr and (not v) and chance(0.7):
                stroke(picture, [("l", np.array([p, q]))], pen)
                continue
            up = chance(0.6 if not tr else 0.85)
            t = (0 if up else 2) if v else 3 if up else 1
            L = np.hypot(*q - p)
            z = min(L, uniform(70, 170)) if L > 90 else L
            if chance(0.3):
                z = L
            c = (p + q) / 2 + (q - p) / L * uniform(-0.4, 0.4) * (L - z)
            s, bx = place(n, *c, z, t, chance(0.4))
            stroke(picture, s, pen)
            d = (q - p) / L * z / 2
            if z < L * 0.97:
                stroke(picture, [("l", np.array([p, c - d])), ("l", np.array([c + d, q]))], pen)
            ob.append([INDEX[n], *bx, t if n in DIRECTED else -1])
            if chance(0.65):
                h = uniform(12, 26)
                x, y = (
                    (bx[2] + uniform(4, 14), (bx[1] + bx[3]) / 2 - h * uniform(0, 1.2))
                    if v and chance(0.8)
                    else ((bx[0] + bx[2]) / 2 - 20, bx[1] - h - uniform(4, 12))
                )
                r = text(picture, x, y, h)
                if r:
                    ob.append([INDEX["text"], *r, -1])
                if r and chance(0.4):
                    r = text(picture, r[0] + uniform(-4, 4), r[3] + uniform(2, 8), h)
                    if r:
                        ob.append([INDEX["text"], *r, -1])
        for e in (a, b):
            deg[e] = deg.get(e, 0) + 1
    for e, n in deg.items():
        x, y = N[e]
        if n >= 3 and chance(0.6):
            stroke(picture, [("d", np.array([(x, y)]))], pen)
        if chance(0.35 if n == 1 else 0.1):
            n = "ground" if chance(0.6) else "terminal"
            z = uniform(50, 95)
            t = 0 if n == "ground" or chance(0.4) else int(rng.integers(4))
            d = [(0, 1), (-1, 0), (0, -1), (1, 0)][t]
            s, b = place(n, x + d[0] * z / 2, y + d[1] * z / 2, z, t, chance(0.5))
            stroke(picture, s, pen)
            ob.append([INDEX[n], *b, -1])
    ob = [o for o in ob if o[1] >= 0 and o[2] >= 0 and (o[3] < W) and (o[4] < H)]
    return (paper(picture), ob)


def paper(picture):
    """Blur, squared paper, grain and uneven pressure on top of a clean drawing."""
    f = picture.astype(np.float32)
    H, W = f.shape
    f = cv2.GaussianBlur(f, (0, 0), uniform(0.4, 1.3))
    if chance(0.3):
        g = uniform(14, 40)
        a = uniform(15, 80)
        o = uniform(0, g)
        for x in np.arange(o, W, g):
            f[:, int(x)] = np.maximum(f[:, int(x)], a)
        for y in np.arange(o, H, g):
            f[int(y)] = np.maximum(f[int(y)], a)
    n = rng.normal(0, uniform(2, 16), (H // 2 + 1, W // 2 + 1)).astype(np.float32)
    f += cv2.resize(n, (W, H)) + rng.normal(0, uniform(1, 10), (H, W)).astype(np.float32)
    m = cv2.resize(
        rng.normal(1, uniform(0, 0.22), (6, 8)).astype(np.float32),
        (W, H),
        interpolation=cv2.INTER_CUBIC,
    )
    return np.clip(f * m * uniform(0.9, 1.2), 0, 255).astype(np.uint8)


def swap(picture, box, axis_v, gate, names):
    """Replaces the part in `box` of a photo by a drawn one of the kinds `names`, in the darkness of the
    pen around it. `axis_v`: its wires leave at the top and bottom; `gate`: side of the gate of a
    transistor, 0 left, 1 bottom, 2 right, 3 top. Returns the new object or None."""
    x0, y0, x1, y1 = [int(v) for v in box]
    w, h = (x1 - x0, y1 - y0)
    if min(w, h) < 14:
        return None
    n = names[int(rng.integers(len(names)))]
    near = picture[max(0, y0 - 6) : y1 + 6, max(0, x0 - 6) : x1 + 6]
    lev = float(np.percentile(near, 97))
    if lev < 90:
        return None
    tr = n in ("mosfet", "igbt")
    L = h if axis_v else w
    if tr:
        t, m = {
            0: ((0, False), (2, True)),
            2: ((0, True), (2, False)),
            1: ((3, False), (1, True)),
            3: ((1, False), (3, True)),
        }[gate][int(rng.integers(2))]
        c = (
            x1 - 2 if gate == 0 else x0 + 2 if gate == 2 else (x0 + x1) / 2,
            (y0 + y1) / 2 if gate in (0, 2) else y0 + 2 if gate == 1 else y1 - 2,
        )
        z = L * uniform(1.0, 1.5)
    else:
        t = int(rng.choice([0, 2] if axis_v else [1, 3]))
        m = chance(0.5)
        c = ((x0 + x1) / 2, (y0 + y1) / 2)
        z = max(L * uniform(1.05, 1.5), 1.5 * min(w, h) * uniform(0.8, 1.2))
    s, b = place(n, *c, z, t, m)
    p = Pen(z)
    p.w = np.clip(z * uniform(0.014, 0.03), 1.2, 6)
    p.dark = lev / 255 * uniform(0.9, 1.05)
    p.dark = min(1, p.dark)
    H, W = picture.shape
    pad = int(0.12 * max(w, h)) + 2
    X0, Y0, X1, Y1 = (
        int(max(0, min(x0, b[0]) - pad)),
        int(max(0, min(y0, b[1]) - pad)),
        int(min(W, max(x1, b[2]) + pad)),
        int(min(H, max(y1, b[3]) + pad)),
    )
    o = np.zeros((Y1 - Y0, X1 - X0), np.uint8)
    stroke(o, [(k, q - (X0, Y0)) for k, q in s], p)
    o = cv2.GaussianBlur(o, (0, 0), uniform(0.4, 1.1))
    picture[y0:y1, x0:x1] = np.minimum(
        picture[y0:y1, x0:x1], rng.normal(8, 6, (y1 - y0, x1 - x0)).clip(0, 30).astype(np.uint8)
    )
    v = picture[Y0:Y1, X0:X1]
    np.maximum(v, o, out=v)
    return [INDEX[n], *[float(q) for q in b], t if n in DIRECTED else -1]

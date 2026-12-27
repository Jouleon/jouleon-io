"""All training pictures in one file.

    python pool.py WORK

Writes WORK/pool.bin (uint8 pictures one after the other) and WORK/index.json with three sources:
"photo", "swap" (the same photos with some parts replaced by drawn IGBTs, MOSFETs, sources, ...) and
"drawn" (circuits of symbols.py). "use" is "train", "drafter" (every photo of two drafters, never
trained on) or "circuit" (circuits of held_out.txt, never trained on, by drafters who drew others).
"""

import json
import os
import sys
from functools import partial
from multiprocessing import Pool

import cv2
import numpy as np

import symbols
from symbols import INDEX, chance

cv2.setNumThreads(1)

DRAWN = 4500
HELD_OUT_DRAFTERS = {"drafter_12", "drafter_16"}
with open(os.path.join(os.path.dirname(os.path.abspath(__file__)), "held_out.txt")) as _f:
    HELD_OUT_CIRCUITS = set(_f.read().split())
# Notes inside of symbols, not symbols.
PARTS_OF_SYMBOLS = {"magnetic", "optical", "explanatory", "mechanical", "block"}
# Frames whose content is not annotated the same way everywhere: no object, no background.
FRAMES = {
    "optocoupler",
    "relay",
    "integrated_circuit",
    "integrated_circuit.ne555",
    "integrated_circuit.voltage_regulator",
}
TEXT, TRANSFORMER = INDEX["text"], INDEX["transformer"]


def use(row):
    if row[1] in HELD_OUT_DRAFTERS:
        return "drafter"
    return "circuit" if row[0].split("_")[0] in HELD_OUT_CIRCUITS else "train"


def clean(objects):
    """Objects to learn, and boxes where neither object nor background is learned."""
    transformers = [o for o in objects if o[0] == TRANSFORMER]
    frames = [o for o in objects if o[6] in FRAMES]

    def inside(o, others):
        area = (o[3] - o[1]) * (o[4] - o[2]) + 1e-6
        both = lambda q: max(0, min(o[3], q[3]) - max(o[1], q[1])) * max(
            0, min(o[4], q[4]) - max(o[2], q[2])
        )
        return any(q is not o and both(q) > 0.75 * area for q in others)

    keep, ignore = [], []
    for o in objects:
        symbol = o[0] != TEXT
        if o[6].split(".")[0] in PARTS_OF_SYMBOLS or (symbol and inside(o, frames)):
            ignore.append(o[1:5])
        elif symbol and o[0] != TRANSFORMER and inside(o, transformers):
            continue  # its windings
        elif min(o[3] - o[1], o[4] - o[2]) >= 3:
            keep.append(o)
    return keep, ignore


def writing(work, row):
    """Up to six pieces of handwriting of a photo, on empty paper."""
    picture = cv2.imread(f"{work}/ink/{row[0]}.png", cv2.IMREAD_GRAYSCALE)
    out = []
    for o in row[5]:
        x0, y0, x1, y1 = (int(v) for v in o[1:5])
        w, h = x1 - x0, y1 - y0
        if o[0] != TEXT or not (9 <= h <= 70 and 6 <= w <= 260 and w >= 0.4 * h):
            continue
        t = picture[max(0, y0) : y1, max(0, x0) : x1]
        if t.size and np.percentile(t, 30) <= 25:
            out.append(np.where(t < 50, 0, t).astype(np.uint8))
    return out[:6]


def photo(work, row):
    picture = cv2.imread(f"{work}/ink/{row[0]}.png", cv2.IMREAD_GRAYSCALE)
    objects, ignore = clean(row[5])
    return picture, [o[:6] for o in objects], ignore, row[0], use(row)


def swapped(work, job):
    """The photo with some free-standing parts replaced, None if there was none to replace."""
    seed, row = job
    picture = cv2.imread(f"{work}/ink/{row[0]}.png", cv2.IMREAD_GRAYSCALE)
    objects, ignore = clean(row[5])
    symbols.seed(seed)
    touch = lambda p, o: (
        min(p[3], o[3] + 8) > max(p[1], o[1] - 8) and min(p[4], o[4] + 8) > max(p[2], o[2] - 8)
    )
    transistors = (INDEX["bjt"], INDEX["mosfet"])
    out, count = [], 0
    for o in objects:
        new = None
        w, h = o[3] - o[1], o[4] - o[2]
        free = not any(p is not o and p[0] != TEXT and touch(p, o) for p in objects)
        if free and o[7] is not None:
            turns = round(float(o[7]) / 90) % 4
            if o[0] in transistors:
                if chance(0.75):
                    kinds = ["igbt"] * 3 + ["mosfet"] * 2
                    new = symbols.swap(picture, o[1:5], turns % 2 == 0, turns, kinds)
            elif o[0] <= INDEX["switch"] and o[0] != INDEX["current_source"] and max(w, h) > 26:
                kinds = ["current_source"] * 2
                kinds += ["voltage_source", "inductor", "switch", "diode", "other"]
                # Only kinds whose box or rotation tells where the wires leave.
                upright = {"resistor": h > w, "inductor": h > w, "diode": turns % 2 == 1}
                name = symbols.CLASSES[o[0]]
                if chance(0.3) and name in upright:
                    new = symbols.swap(picture, o[1:5], upright[name], 0, kinds)
        count += new is not None
        out.append(new or o[:6])
    return (picture, out, ignore, row[0], use(row)) if count else None


def drawn(writing, seed):
    symbols.seed(seed)
    symbols.WRITING = writing
    w, h = [(1024, 768), (960, 720), (1024, 640), (768, 1024)][seed % 4]
    picture, objects = symbols.circuit(w, h)
    return picture, objects, [], str(seed), "train" if seed >= 60 else "drafter"


def main(work):
    with open(f"{work}/data.json") as f:
        rows = [r for r in json.load(f) if r[4] >= 1.2]
    index, offset = [], 0
    with Pool() as pool, open(f"{work}/pool.bin", "wb") as out:
        source = [r for r in rows if use(r) == "train"][::2]
        pieces = [t for l in pool.imap(partial(writing, work), source, 16) for t in l]
        for kind, make, jobs in (
            ("photo", partial(photo, work), rows),
            ("swap", partial(swapped, work), list(enumerate(rows, 7))),
            ("drawn", partial(drawn, pieces), range(DRAWN)),
        ):
            for row in pool.imap(make, jobs, 16):
                if row is None or not row[1]:
                    continue
                picture, objects, ignore, name, purpose = row
                out.write(picture.tobytes())
                index.append(
                    {
                        "kind": kind,
                        "name": name,
                        "use": purpose,
                        "shape": picture.shape,
                        "offset": offset,
                        "objects": [[round(float(v), 1) for v in o] for o in objects],
                        "ignore": ignore,
                    }
                )
                offset += picture.size
            print(kind, sum(e["kind"] == kind for e in index))
    with open(f"{work}/index.json", "w") as f:
        json.dump(index, f)


if __name__ == "__main__":
    main(sys.argv[1])

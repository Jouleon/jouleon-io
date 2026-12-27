"""Photos and CGHD annotations -> ink pictures and objects of our classes.

    python annotations.py WORK

Writes WORK/ink/*.png and WORK/data.json: [name, drafter, [h, w], quarter turns, fit, objects], an
object being [class, x0, y0, x1, y1, side of the first pin or -1, CGHD class, rotation].
"""

import glob
import json
import os
import sys
import xml.etree.ElementTree as ET
from functools import partial
from multiprocessing import Pool

import cv2
import numpy as np

from ink import SIDE, ink
from symbols import INDEX

cv2.setNumThreads(1)

# By the first part of the CGHD class; everything else is "other".
CLASS = {
    "text": "text",
    "terminal": "terminal",
    "vss": "terminal",
    "gnd": "ground",
    "capacitor": "capacitor",
    "inductor": "inductor",
    "diode": "diode",
    "voltage": "voltage_source",
    "transformer": "transformer",
    "switch": "switch",
    "operational_amplifier": "op_amp",
}


def our_class(name):
    """Our class for a CGHD class; None: no symbol."""
    if name in ("junction", "crossover", "unknown"):
        return None
    if name == "resistor":
        return "resistor"
    if name.startswith("transistor.bjt"):
        return "bjt"
    if name.startswith("transistor.fet"):
        return "mosfet"
    if name.startswith(("diode.thyrector", "capacitor.adj", "resistor.")):
        return "other"
    return CLASS.get(name.split(".")[0], "other")


def first_pin(name, rotation):
    """Side of the first pin, 0 top, 1 right, 2 bottom, 3 left, from the rotation (degrees, counter-
    clockwise); -1 where CGHD does not tell."""
    if rotation is None:
        return -1
    turns = round(float(rotation) / 90) % 4
    if name.startswith("diode") or name == "voltage.battery":
        return (3 - turns) % 4
    if name == "voltage.dc":
        return -turns % 4
    return -1


def fit(picture, boxes):
    """How much darker the picture is inside the boxes than on average. Tells whether the photo lies
    the way the annotation means it."""
    total = cv2.integral(picture)
    h, w = picture.shape
    ratios = []
    for box in boxes:
        x0, y0, x1, y1 = (int(max(0, v)) for v in box)
        x0, x1, y0, y1 = min(x0, w), min(x1, w), min(y0, h), min(y1, h)
        if x1 - x0 < 3 or y1 - y0 < 3:
            ratios.append(0)
            continue
        inside = total[y1, x1] - total[y0, x1] - total[y1, x0] + total[y0, x0]
        ratios.append(min(inside / ((x1 - x0) * (y1 - y0)) / (picture.mean() + 1), 6))
    return float(np.mean(ratios))


def convert(work, name):
    with open(f"{work}/xml/{name}.size") as f:
        drafter = json.load(f)[2]
    root = ET.parse(f"{work}/xml/{name}.xml").getroot()
    wide, high = (int(root.find(f"size/{k}").text) for k in ("width", "height"))
    notes = []
    for o in root.findall("object"):
        box = o.find("bndbox")
        area = [float(box.find(k).text) for k in ("xmin", "ymin", "xmax", "ymax")]
        rotation = box.findtext("rotation") or o.findtext("rotation")
        notes.append((o.find("name").text, area, rotation))
    grey = cv2.imread(f"{work}/img/{name}.jpg", cv2.IMREAD_GRAYSCALE)
    k = SIDE / max(grey.shape)
    how = cv2.INTER_AREA if k < 1 else cv2.INTER_LINEAR
    picture = ink(cv2.resize(grey, None, fx=k, fy=k, interpolation=how))
    best = None
    for turns in range(4):
        p = np.ascontiguousarray(np.rot90(picture, -turns))
        h, w = p.shape
        if not notes or abs(np.log(w / h / (wide / high))) > 0.06:
            continue
        kx, ky = w / wide, h / high
        boxes = [[a[0] * kx, a[1] * ky, a[2] * kx, a[3] * ky] for _, a, _ in notes]
        score = fit(p, boxes)
        if best is None or score > best[0] * 1.15:
            best = (score, turns, p, boxes)
    if best is None:
        return None
    score, turns, p, boxes = best
    objects = [
        [INDEX[our_class(n)], *box, first_pin(n, r), n, r]
        for (n, _, r), box in zip(notes, boxes)
        if our_class(n)
    ]
    cv2.imwrite(f"{work}/ink/{name}.png", p)
    return name, drafter, p.shape, turns, score, objects


def main(work):
    os.makedirs(f"{work}/ink", exist_ok=True)
    names = sorted(os.path.basename(f)[:-5] for f in glob.glob(f"{work}/xml/*.size"))
    with Pool() as pool:
        rows = [r for r in pool.imap(partial(convert, work), names, 8) if r]
    with open(f"{work}/data.json", "w") as f:
        json.dump(rows, f)
    print(f"{len(rows)} of {len(names)} photos fit their annotation")


if __name__ == "__main__":
    main(sys.argv[1])

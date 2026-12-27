"""Training samples: random cuts of the pictures of pool.py with the targets of the network."""

import json
import math

import cv2
import numpy as np
import torch

from symbols import CLASSES, INDEX

CELL = 8  # px per output cell
SHARES = {"photo": 0.5, "swap": 0.25, "drawn": 0.25}
TEXT = INDEX["text"]


class Samples(torch.utils.data.IterableDataset):
    """Endless; every item is (ink, heat, box, weight, side, mask), see `targets`."""

    def __init__(self, work, size=512, seed=0):
        with open(f"{work}/index.json") as f:
            self.index = json.load(f)
        self.work, self.size, self.seed = work, size, seed

    def __iter__(self):
        worker = torch.utils.data.get_worker_info()
        rng = np.random.default_rng([self.seed, worker.id if worker else 0])
        pool = np.memmap(f"{self.work}/pool.bin", np.uint8, "r")
        entries = {
            kind: [e for e in self.index if e["kind"] == kind and e["use"] == "train"]
            for kind in SHARES
        }
        # Photos with rare classes are taken more often.
        classes = [{int(o[0]) for o in e["objects"]} for e in entries["photo"]]
        count = np.bincount([k for c in classes for k in c], minlength=len(CLASSES))
        often = np.array([max([1.0] + [(300 / count[k]) ** 0.5 for k in c]) for c in classes])
        often /= often.sum()
        while True:
            kind = list(SHARES)[rng.choice(len(SHARES), p=list(SHARES.values()))]
            p = often if kind == "photo" else None
            e = entries[kind][rng.choice(len(entries[kind]), p=p)]
            h, w = e["shape"]
            picture = np.asarray(pool[e["offset"] : e["offset"] + h * w]).reshape(h, w)
            yield self.sample(picture, e, rng)

    def sample(self, picture, entry, rng):
        size = self.size
        h, w = picture.shape
        objects = np.array(entry["objects"], float)
        symbols = objects[objects[:, 0] != TEXT]
        sides = np.maximum(symbols[:, 3] - symbols[:, 1], symbols[:, 4] - symbols[:, 2])
        usual = max(np.median(sides), 1) if len(sides) else 40
        # Scale so that the usual symbol keeps 16 to 150 px.
        k = math.exp(rng.uniform(math.log(0.6), math.log(1.6)))
        k = float(np.clip(k, min(16 / usual, 9), 150 / usual))
        turns = int(rng.integers(4)) if rng.random() < 0.6 else 0
        mirror = rng.random() < 0.5
        tilt = math.radians(rng.normal(0, 2.5)) if rng.random() < 0.5 else 0
        # Around a random object, but not beside the picture.
        o = objects[rng.integers(len(objects))]
        half = 0.4 * size / k
        middle = []
        for lo, hi, length in ((o[1], o[3], w), (o[2], o[4], h)):
            m = (lo + hi) / 2 + rng.uniform(-0.4, 0.4) * size / k
            middle.append(length / 2 if length < 2 * half else min(max(m, half), length - half))
        c, s = [(1, 0), (0, 1), (-1, 0), (0, -1)][turns]
        turn = np.array([[c, -s], [s, c]], float)
        lean = np.array([[math.cos(tilt), -math.sin(tilt)], [math.sin(tilt), math.cos(tilt)]])
        stretch = np.diag([(-k if mirror else k) * rng.uniform(0.92, 1.08), k])
        a = lean @ turn @ stretch
        shift = np.array([size / 2, size / 2]) - a @ middle
        if k < 0.75:
            picture = cv2.GaussianBlur(picture, (0, 0), 0.45 / k)
        x = cv2.warpAffine(picture, np.c_[a, shift], (size, size)).astype(np.float32) / 255
        x = worn(x, rng)

        def moved(boxes):
            corners = np.stack([boxes[:, i] for i in ([0, 1], [2, 1], [2, 3], [0, 3])], 1)
            p = corners @ a.T + shift
            return np.c_[p.min(1), p.max(1)]

        side = objects[:, 5].astype(int)
        known = side >= 0
        if mirror:
            side = np.where(side % 2 == 1, 4 - side, side)
        side = np.where(known, (side + turns) % 4, -1)
        ignore = np.array(entry["ignore"], float).reshape(-1, 4)
        kinds = objects[:, 0].astype(int)
        return x[None], *targets(kinds, moved(objects[:, 1:5]), side, moved(ignore), size)


def worn(x, rng):
    """Other pens, papers and cameras."""
    if rng.random() < 0.5:
        x = np.clip(x * rng.uniform(0.7, 1.3) + rng.uniform(-0.06, 0.06), 0, 1)
    if rng.random() < 0.25:
        x = x ** rng.uniform(0.6, 1.6)
    if rng.random() < 0.25:
        x = cv2.GaussianBlur(x, (0, 0), rng.uniform(0.4, 1.2))
    if rng.random() < 0.25:
        x = np.clip(x + rng.normal(0, rng.uniform(0.01, 0.07), x.shape), 0, 1)
    return x.astype(np.float32)


def targets(kinds, boxes, sides, ignore, size):
    """Per cell: class heat (1 at the middle of an object, falling off around it), distances to the
    four edges in cells with their weight, side of the first pin (-1 unknown) and where the heat
    counts."""
    n = size // CELL
    heat = np.zeros((len(CLASSES), n, n), np.float32)
    box = np.zeros((4, n, n), np.float32)
    weight = np.zeros((n, n), np.float32)
    side = np.full((n, n), -1, np.int64)
    mask = np.ones((n, n), np.float32)
    cells = lambda lo, hi: slice(max(0, int(lo)), max(0, int(hi) + 1))
    for x0, y0, x1, y1 in ignore / CELL:
        mask[cells(y0, y1), cells(x0, x1)] = 0
    y, x = np.mgrid[0:n, 0:n] + 0.5
    boxes = boxes / CELL
    area = (boxes[:, 2] - boxes[:, 0]) * (boxes[:, 3] - boxes[:, 1])
    for j in np.argsort(-area):  # small ones last, they win
        x0, y0, x1, y1 = boxes[j]
        w, h = x1 - x0, y1 - y0
        cx, cy = (x0 + x1) / 2, (y0 + y1) / 2
        if not (0 <= cx < n and 0 <= cy < n):
            continue
        ix, iy = int(cx), int(cy)
        sx, sy = max(0.45, 0.12 * w), max(0.45, 0.12 * h)
        g = np.exp(-((x - 0.5 - ix) ** 2 / (2 * sx**2) + (y - 0.5 - iy) ** 2 / (2 * sy**2)))
        g[g < 0.05] = 0
        np.maximum(heat[kinds[j]], g, out=heat[kinds[j]])
        seen = (min(x1, n) - max(x0, 0)) * (min(y1, n) - max(y0, 0)) / (w * h + 1e-6)
        if seen < 0.6:  # cut off: neither an object nor background
            mask[iy, ix] = 0
            continue
        heat[kinds[j], iy, ix] = mask[iy, ix] = 1
        near = g > 0.3
        for target, d in zip(box, (x - x0, y - y0, x1 - x, y1 - y)):
            target[near] = d[near]
        weight[near] = g[near]
        side[near] = sides[j]
    return heat, box, weight, side, mask

"""Measures the Rust recogniser with its built-in weights on photos it was not trained on.

    python evaluate.py WORK

"drafter": photos of two people of whom the training saw nothing. "circuit": circuits the training
did not see, by people who drew others for it. "swap": the first ones with drawn IGBTs, MOSFETs and
current sources in place of other parts. A drawing was photographed several times; every photo
counts. Boxes count from the score from which `jouleon_io::sketch::find_parts` takes them. The parts
inside the frame of an integrated circuit, a relay or an optocoupler and the windings of a
transformer are not counted.
"""

import json
import os
import subprocess
import sys
from collections import Counter
from concurrent.futures import ThreadPoolExecutor

import cv2
import numpy as np

from pool import clean, use
from symbols import CLASSES, DIRECTED, INDEX

HERE = os.path.dirname(os.path.abspath(__file__))
TEXT = INDEX["text"]
TERMINAL = INDEX["terminal"]
LEAST, LEAST_TERMINAL = 0.25, 0.4
SURE_SIDE = 0.8  # share from which find_parts takes a direction
SURE = 0.7  # confidence below which the review asks
CONFIDENCE = 0, 2.5, -0.7  # offset, weights of the score and of the next best one in find_parts
NO_KIND = INDEX["bjt"], INDEX["other"]  # always asked: Jouleon has no part for them


def overlap(a, b):
    """Common area of two boxes divided by the area they cover together."""
    w = min(a[2], b[2]) - max(a[0], b[0])
    h = min(a[3], b[3]) - max(a[1], b[1])
    if w <= 0 or h <= 0:
        return 0
    area = lambda r: (r[2] - r[0]) * (r[3] - r[1])
    return w * h / (area(a) + area(b) - w * h)


def held_out(work):
    """(set, picture, objects, ignored boxes) of every held-out photo and of the swapped ones."""
    with open(f"{work}/data.json") as f:
        rows = [r for r in json.load(f) if r[4] >= 1.2 and use(r) != "train"]
    for row in rows:
        name, _, shape, turns, _, objects = row
        grey = cv2.imread(f"{work}/img/{name}.jpg", cv2.IMREAD_GRAYSCALE)
        grey = np.ascontiguousarray(np.rot90(grey, -turns))
        k = grey.shape[1] / shape[1]
        scaled = lambda box: [v * k for v in box]
        objects, ignore = clean(objects)
        objects = [[o[0], *scaled(o[1:5]), o[5]] for o in objects]
        yield use(row), grey, objects, [scaled(b) for b in ignore]
    pool = np.memmap(f"{work}/pool.bin", np.uint8, "r")
    with open(f"{work}/index.json") as f:
        index = [e for e in json.load(f) if e["kind"] == "swap" and e["use"] == "drafter"]
    for e in index:
        h, w = e["shape"]
        ink = pool[e["offset"] : e["offset"] + h * w].reshape(h, w)
        yield "swap", (225 - 0.7 * ink).astype(np.uint8), e["objects"], e["ignore"]


def compare(photos, found):
    total, right, seen, wrong = Counter(), Counter(), Counter(), Counter()
    directions, right_directions, mixed = Counter(), Counter(), Counter()
    sure, right_sure = 0, 0
    scores = []  # (score, that of the next best kind, right, Jouleon has a part for it)
    for (_, _, objects, ignore), boxes in zip(photos, found):
        boxes = [b for b in boxes if b[0] != TERMINAL or b[5] >= LEAST_TERMINAL]
        used = set()
        for o in objects:
            kind = int(o[0])
            total[kind] += 1
            free = (
                (overlap(o[1:5], b[1:5]), i)
                for i, b in enumerate(boxes)
                if i not in used and (b[0] == TEXT) == (kind == TEXT)
            )
            best, i = max(free, default=(0, 0))
            if best < 0.4:
                continue
            used.add(i)
            b = boxes[i]
            seen[kind] += 1
            if kind != TEXT:
                scores.append((b[5], b[7], b[0] == kind, b[0] not in NO_KIND))
            if b[0] != kind:
                mixed[f"{CLASSES[kind]} as {CLASSES[b[0]]}"] += 1
                continue
            right[kind] += 1
            if o[5] >= 0 and CLASSES[kind] in DIRECTED:
                directions[kind] += 1
                right_directions[kind] += b[8] == o[5]
                if b[9] >= SURE_SIDE:
                    sure += 1
                    right_sure += b[8] == o[5]
        for i, b in enumerate(boxes):
            x, y = (b[1] + b[3]) / 2, (b[2] + b[4]) / 2
            if i not in used and not any(r[0] <= x <= r[2] and r[1] <= y <= r[3] for r in ignore):
                wrong[b[0]] += 1
                if b[0] != TEXT:
                    scores.append((b[5], b[7], False, b[0] not in NO_KIND))
    symbols = [k for k in sorted(total) if k != TEXT]
    n = sum(total[k] for k in symbols)
    share = lambda c: sum(c[k] for k in symbols) / n
    print(f"  {len(photos)} photos, {n} symbols: {share(seen):.1%} found,")
    print(f"  {share(right):.1%} found with the right kind,")
    print(f"  {share(wrong) * n / len(photos):.2f} boxes per photo where no symbol is,")
    print(f"  direction right {sum(right_directions.values())} of {sum(directions.values())},")
    print(f"  of the sure ones {right_sure} of {sure}")
    for k in [*symbols, TEXT]:
        d = f", direction {right_directions[k]} of {directions[k]}" if directions[k] else ""
        print(f"    {CLASSES[k]:15} {right[k]:5} of {total[k]:5}, {wrong[k]:4} false{d}")
    print("  most frequent mix-ups:", mixed.most_common(8))
    scores = np.array(scores, float)
    for lo in np.arange(LEAST, 1, 0.1):
        at = (scores[:, 0] >= lo) & (scores[:, 0] < lo + 0.1)
        if at.any():
            print(f"  score {lo:.2f}: {scores[at, 2].mean():.0%} right of {at.sum()}")
    return scores


def features(scores):
    logit = np.log(scores[:, :2] / (1 - scores[:, :2])).clip(-5, 5)
    return np.c_[np.ones(len(scores)), logit]


def fitted(scores):
    """Logistic fit of "right" to the scores: offset and two weights."""
    x, y, w = features(scores), scores[:, 2], np.zeros(3)
    for _ in range(50):
        p = 1 / (1 + np.exp(-x @ w))
        w += np.linalg.solve((x * (p * (1 - p))[:, None]).T @ x, x.T @ (y - p))
    return w


def questions(scores, weights):
    """How many boxes the review asks about with these weights, and how many mistakes that catches."""
    scores = scores[scores[:, 3] == 1]
    wrong = scores[:, 2] == 0
    asked = 1 / (1 + np.exp(-features(scores) @ weights)) < SURE
    print(f"    {asked.mean():.0%} of the boxes are asked, {asked[wrong].mean():.0%} of the wrong ones,")
    print(f"    {wrong[~asked].mean():.1%} of the others are wrong")


def main(work):
    photos = list(held_out(work))
    os.makedirs(f"{work}/check", exist_ok=True)
    paths = [f"{work}/check/{i}.pgm" for i in range(len(photos))]
    for path, photo in zip(paths, photos):
        cv2.imwrite(path, photo[1])
    build = ["cargo", "build", "--release", "-p", "jouleon-sketch-parts", "--example", "detect"]
    built = subprocess.run(
        [*build, "--message-format=json"], cwd=HERE, stdout=subprocess.PIPE, check=True
    )
    program = [p for line in built.stdout.splitlines() if (p := json.loads(line).get("executable"))]
    n = os.cpu_count()
    part = lambda i: subprocess.run([*program, *paths[i::n]], stdout=subprocess.PIPE, check=True)
    found = [None] * len(photos)
    with ThreadPoolExecutor(n) as pool:
        for i, out in enumerate(pool.map(part, range(n))):
            found[i::n] = [json.loads(line) for line in out.stdout.splitlines()]
    scores = {}
    for kind in ("drafter", "circuit", "swap"):
        at = [i for i, p in enumerate(photos) if p[0] == kind]
        print(kind)
        scores[kind] = compare([photos[i] for i in at], [found[i] for i in at])
    print("questions, with the confidence of find_parts")
    for kind in scores:
        print(f"  {kind}")
        questions(scores[kind], np.array(CONFIDENCE))
    print("  with a confidence fitted to the other set")
    for a, b in (("drafter", "circuit"), ("circuit", "drafter")):
        print(f"  {b}")
        questions(scores[b], fitted(scores[a]))
    both = np.concatenate([scores["drafter"], scores["circuit"]])
    print("fit to both sets, for CONFIDENCE:", fitted(both).round(2))


if __name__ == "__main__":
    main(*sys.argv[1:])

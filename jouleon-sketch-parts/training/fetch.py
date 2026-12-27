"""Downloads photos and annotations of CGHD (licence: README.md) to WORK/img and WORK/xml, about 1 GB.

    python fetch.py WORK

Photos are stored grey with at most 1280 px. Can be started again; it goes on where it stopped.
"""

import json
import os
import sys
import time
import urllib.request
from concurrent.futures import ThreadPoolExecutor

import cv2
import numpy as np

REPO = "https://huggingface.co/api/datasets/lowercaseonly/cghd/tree/main"
FILES = "https://huggingface.co/datasets/lowercaseonly/cghd/resolve/main/"


def get(url):
    for wait in (5, 10, 20, 40, 80, None):
        try:
            return urllib.request.urlopen(url, timeout=60)
        except OSError:
            if wait is None:
                raise
            time.sleep(wait)


def listing():
    """All file names of the repository; the answer comes in pages."""
    url, names = REPO + "?recursive=true", []
    while url:
        answer = get(url)
        names += [e["path"] for e in json.load(answer) if e["type"] == "file"]
        link = answer.headers.get("Link", "")
        url = link.split(";")[0].strip("<> ") if 'rel="next"' in link else None
    return names


def main(work):
    os.makedirs(f"{work}/img", exist_ok=True)
    os.makedirs(f"{work}/xml", exist_ok=True)
    names = listing()
    stem = lambda p: os.path.splitext(os.path.basename(p))[0]
    notes = {stem(p): p for p in names if "/annotations/" in p}
    photos = {stem(p): p for p in names if "/images/" in p}

    def one(name):
        if os.path.exists(f"{work}/xml/{name}.size"):
            return
        note = get(FILES + notes[name]).read()
        data = np.frombuffer(get(FILES + photos[name]).read(), np.uint8)
        # Pixels as stored: annotations.py finds out which way up the annotation means.
        grey = cv2.imdecode(data, cv2.IMREAD_GRAYSCALE | cv2.IMREAD_IGNORE_ORIENTATION)
        h, w = grey.shape
        k = min(1, 1280 / max(h, w))
        if k < 1:
            grey = cv2.resize(grey, (round(w * k), round(h * k)), interpolation=cv2.INTER_AREA)
        cv2.imwrite(f"{work}/img/{name}.jpg", grey, [cv2.IMWRITE_JPEG_QUALITY, 90])
        with open(f"{work}/xml/{name}.xml", "wb") as f:
            f.write(note)
        with open(f"{work}/xml/{name}.size", "w") as f:
            json.dump([w, h, photos[name].split("/")[0]], f)

    both = sorted(set(notes) & set(photos))
    with ThreadPoolExecutor(20) as pool:
        jobs = {name: pool.submit(one, name) for name in both}
    failed = [name for name, job in jobs.items() if job.exception()]
    print(f"{len(both) - len(failed)} of {len(both)} photos; missing: {failed}")


if __name__ == "__main__":
    main(sys.argv[1])

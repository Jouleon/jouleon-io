"""Values for the tests of ../src/net.rs and ../src/ink.rs, computed by PyTorch from the exported
weights and by OpenCV.

    python reference.py ../model/parts.bin ../tests/data
"""

import json
import struct
import sys

import numpy as np
import torch
from torch import nn

from ink import ink as ink_of
from model import Net

WIDTH, HEIGHT = 96, 64


def exported(path):
    """The network with the weights of the file; the batch normalisation does nothing."""
    with open(path, "rb") as f:
        data = f.read()
    at = 8
    net = Net().eval()
    for m in net.modules():
        if isinstance(m, nn.BatchNorm2d):
            m.eps = 0
            nn.init.ones_(m.weight)
    layers = [m for m in net.modules() if isinstance(m, (nn.Conv2d, nn.BatchNorm2d))]
    for conv, norm in zip(layers, layers[1:] + [None]):
        if not isinstance(conv, nn.Conv2d):
            continue
        offsets = conv.bias if conv.bias is not None else norm.bias
        n = conv.weight[0].numel()
        for o in range(len(conv.weight)):
            offset, scale = struct.unpack_from("<ff", data, at)
            w = np.frombuffer(data, np.int8, n, at + 8).astype(np.float32) * scale
            conv.weight.data[o] = torch.from_numpy(w).reshape(conv.weight[o].shape)
            offsets.data[o] = offset
            at += 8 + n
    assert at == len(data)
    return net


def ink_reference(path):
    """Strokes on paper under a shadow, every eighth row and third column of the ink."""
    y, x = np.mgrid[0:160, 0:240]
    grey = 220 - x // 2 - y // 4
    grey = np.where((x + 2 * y) % 61 < 3, grey * 2 // 5, grey).astype(np.uint8)
    rows = ",\n".join("    " + json.dumps(r.tolist()) for r in ink_of(grey)[::8, ::3])
    with open(path, "w") as f:
        f.write('{\n  "input": "220 - x / 2 - y / 4, times 2 / 5 where (x + 2 y) mod 61 < 3",\n')
        f.write(f'  "width": 240,\n  "height": 160,\n  "ink": [\n{rows}\n  ]\n}}\n')


def main(weights, folder):
    ink_reference(f"{folder}/ink.json")
    y, x = np.mgrid[0:HEIGHT, 0:WIDTH]
    ink = ((x * 7 + y * 13 + x * y) % 32 / 32).astype(np.float32)
    with torch.no_grad():
        out = exported(weights)(torch.from_numpy(ink)[None, None])[0]
    assert out.shape == (24, HEIGHT // 8, WIDTH // 8)
    rows = ",\n".join("    " + json.dumps([round(float(v), 4) for v in c.flatten()]) for c in out)
    with open(f"{folder}/network.json", "w") as f:
        f.write(f'{{\n  "input": "(7 x + 13 y + x y) mod 32 / 32",\n  "width": {WIDTH},\n')
        f.write(f'  "height": {HEIGHT},\n  "output": [\n{rows}\n  ]\n}}\n')


if __name__ == "__main__":
    main(*sys.argv[1:])

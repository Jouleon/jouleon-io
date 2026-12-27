"""Weights for the Rust code: python export.py WORK/checkpoint.pt ../model/parts.bin

"JSKPART1", then per convolution and output channel the offset (f32), the scale (f32) and the weights
divided by the scale (i8), little endian. The batch normalisation is folded into both.
"""

import struct
import sys

import numpy as np
import torch
from torch import nn

from model import Net


def folded(net):
    """Weights and offsets of all convolutions in the order of the network."""
    layers = [m for m in net.modules() if isinstance(m, (nn.Conv2d, nn.BatchNorm2d))]
    for conv, norm in zip(layers, layers[1:] + [None]):
        if not isinstance(conv, nn.Conv2d):
            continue
        w = conv.weight.detach()
        if conv.bias is not None:
            offset = conv.bias.detach()
        else:
            scale = (norm.weight / (norm.running_var + norm.eps).sqrt()).detach()
            offset = norm.bias.detach() - norm.running_mean * scale
            w = w * scale[:, None, None, None]
        yield w.numpy(), offset.numpy()


def main(checkpoint, path):
    net = Net()
    net.load_state_dict(torch.load(checkpoint, weights_only=True)["mean"])
    with open(path, "wb") as f:
        f.write(b"JSKPART1")
        for weights, offsets in folded(net):
            for w, offset in zip(weights, offsets):
                scale = max(float(np.abs(w).max()), 1e-12) / 127
                f.write(struct.pack("<ff", offset, scale))
                f.write(np.clip(np.round(w / scale), -127, 127).astype(np.int8).tobytes())


if __name__ == "__main__":
    main(*sys.argv[1:])

"""The network: a small residual network with a decoder, output like CenterNet at 1/8 size."""

import torch.nn.functional as F
from torch import nn

from symbols import CLASSES

WIDTHS = (16, 32, 64, 128, 192)
BLOCKS = (0, 1, 2, 3, 2)
JOINED = 96


def conv(a, b, k=3, step=1):
    return nn.Sequential(
        nn.Conv2d(a, b, k, step, k // 2, bias=False), nn.BatchNorm2d(b), nn.ReLU(inplace=True)
    )


class Block(nn.Module):
    def __init__(self, c):
        super().__init__()
        self.a = conv(c, c)
        self.b = nn.Sequential(nn.Conv2d(c, c, 3, 1, 1, bias=False), nn.BatchNorm2d(c))
        nn.init.zeros_(self.b[1].weight)

    def forward(self, x):
        return F.relu(x + self.b(self.a(x)))


class Net(nn.Module):
    """Ink 0..1 of shape (n, 1, h, w), h and w multiples of 32 -> (n, 24, h/8, w/8): 16 class logits,
    log distance in cells to the left, top, right and bottom edge, 4 logits for the side of the
    first pin. The order of the layers here is the order of the weight file."""

    def __init__(self):
        super().__init__()
        widths = (1, *WIDTHS)
        self.stages = nn.ModuleList(
            nn.Sequential(conv(a, b, 3, 2), *(Block(b) for _ in range(n)))
            for a, b, n in zip(widths, WIDTHS, BLOCKS)
        )
        self.deep = conv(WIDTHS[4], JOINED, 1)
        self.middle = conv(WIDTHS[3], JOINED, 1)
        self.fine = conv(WIDTHS[2], JOINED, 1)
        self.join_middle = conv(JOINED, JOINED)
        self.join_fine = conv(JOINED, JOINED)
        self.head = nn.Sequential(Block(JOINED), Block(JOINED))
        self.out = nn.Conv2d(JOINED, len(CLASSES) + 8, 1)
        nn.init.normal_(self.out.weight, std=0.01)
        nn.init.zeros_(self.out.bias)
        self.out.bias.data[: len(CLASSES)] = -4.5
        self.out.bias.data[len(CLASSES) : len(CLASSES) + 4] = 1.0

    def forward(self, x):
        maps = []
        for stage in self.stages:
            x = stage(x)
            maps.append(x)
        double = lambda m: F.interpolate(m, scale_factor=2, mode="nearest")
        y = self.join_middle(self.middle(maps[3]) + double(self.deep(maps[4])))
        y = self.join_fine(self.fine(maps[2]) + double(y))
        return self.out(self.head(y))

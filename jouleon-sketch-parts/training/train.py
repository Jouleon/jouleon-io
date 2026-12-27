"""Trains the network from scratch on the CPU; bfloat16 makes it fast on processors with AMX.

    python train.py WORK [--steps 20000] [--seconds 6000]

WORK/checkpoint.pt is written every 1000 steps and at the end; started again, it goes on from there.
"""

import argparse
import math
import os
import time

import numpy as np
import torch
import torch.nn.functional as F

from model import Net
from samples import Samples
from symbols import CLASSES

N = len(CLASSES)


def losses(out, heat, box, weight, side, mask):
    """Focal loss of the heat (CenterNet), GIoU loss of the boxes, cross entropy of the side."""
    logits = out[:, :N]
    p = logits.sigmoid()
    middle = heat.eq(1).float()
    focal = middle * (1 - p) ** 2 * F.logsigmoid(logits)
    focal = focal + (1 - middle) * (1 - heat) ** 4 * p**2 * F.logsigmoid(-logits)
    heat_loss = -(focal * mask[:, None]).sum() / middle.sum().clamp(min=1)

    at = weight > 0
    w = weight[at]
    a = out[:, N : N + 4].clamp(-4, 5).exp().permute(0, 2, 3, 1)[at]
    b = box.permute(0, 2, 3, 1)[at]
    area = lambda d: (d[:, 0] + d[:, 2]) * (d[:, 1] + d[:, 3])
    both = torch.minimum(a, b)
    both = (both[:, 0] + both[:, 2]).clamp(min=0) * (both[:, 1] + both[:, 3]).clamp(min=0)
    union = area(a) + area(b) - both
    hull = area(torch.maximum(a, b))
    giou = both / union.clamp(min=1e-3) - (hull - union) / hull.clamp(min=1e-3)
    box_loss = ((1 - giou) * w).sum() / w.sum().clamp(min=1)

    known = side >= 0
    sides = out[:, N + 4 :].permute(0, 2, 3, 1)[known]
    side_loss = F.cross_entropy(sides, side[known]) if len(sides) else out.sum() * 0
    return heat_loss, box_loss, side_loss


def main():
    a = argparse.ArgumentParser()
    a.add_argument("work")
    a.add_argument("--steps", type=int, default=20000)
    a.add_argument("--seconds", type=float, default=1e9, help="stop after this time, go on later")
    a.add_argument("--batch", type=int, default=12)
    a.add_argument("--rate", type=float, default=2e-3)
    a = a.parse_args()
    begin = time.time()
    path = f"{a.work}/checkpoint.pt"
    torch.manual_seed(0)
    net = Net().to(memory_format=torch.channels_last)
    mean = Net().to(memory_format=torch.channels_last)  # running mean of the weights, the result
    mean.load_state_dict(net.state_dict())
    weights = [p for p in net.parameters() if p.ndim > 1]
    others = [p for p in net.parameters() if p.ndim <= 1]
    optimiser = torch.optim.AdamW(
        [{"params": weights, "weight_decay": 0.02}, {"params": others, "weight_decay": 0}]
    )
    step = 0
    if os.path.exists(path):
        c = torch.load(path, weights_only=True)
        net.load_state_dict(c["net"])
        mean.load_state_dict(c["mean"])
        optimiser.load_state_dict(c["optimiser"])
        step = c["step"]

    def save():
        state = {"net": net.state_dict(), "mean": mean.state_dict(), "step": step}
        torch.save({**state, "optimiser": optimiser.state_dict()}, path + ".tmp")
        os.replace(path + ".tmp", path)

    data = Samples(a.work, seed=step + 1)
    batches = iter(torch.utils.data.DataLoader(data, a.batch, num_workers=1, prefetch_factor=4))
    seen = []
    while step < a.steps and time.time() - begin < a.seconds:
        rate = a.rate * min(1, (step + 1) / 500) * (0.5 + 0.5 * math.cos(math.pi * step / a.steps))
        for g in optimiser.param_groups:
            g["lr"] = rate + 1e-5
        x, *target = next(batches)
        with torch.autocast("cpu", torch.bfloat16):
            out = net(x.to(memory_format=torch.channels_last))
        parts = losses(out.float(), *target)
        loss = parts[0] + 2 * parts[1] + 0.5 * parts[2]
        optimiser.zero_grad(set_to_none=True)
        loss.backward()
        if torch.isfinite(torch.nn.utils.clip_grad_norm_(net.parameters(), 10.0)):
            optimiser.step()
        step += 1
        keep = min(0.999, (step + 1) / (step + 20))
        with torch.no_grad():
            for m, v in zip(mean.state_dict().values(), net.state_dict().values()):
                m.lerp_(v, 1 - keep) if m.dtype.is_floating_point else m.copy_(v)
        seen.append([p.item() for p in parts])
        if step % 200 == 0:
            print(step, "heat, box, side:", np.mean(seen, 0).round(3), flush=True)
            seen = []
        if step % 1000 == 0:
            save()
    save()


if __name__ == "__main__":
    main()

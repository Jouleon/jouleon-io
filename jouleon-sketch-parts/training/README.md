# Training of the part recogniser

The weights in `../model/parts.bin` come from these scripts. Nothing here is part of the product;
the product only computes the network (`../src/net.rs`).

```bash
pip install -r requirements.txt      # PyTorch for the CPU is enough
python fetch.py WORK                 # photos and annotations of CGHD, about 1 GB
python annotations.py WORK           # ink pictures and our classes
python pool.py WORK                  # adds swapped and drawn symbols, about 7 GB
python train.py WORK                 # 2 h 40 min on four cores with AMX, no graphics card
python export.py WORK/checkpoint.pt ../model/parts.bin
python evaluate.py WORK              # figures on photos that were held out
```

`WORK` is a folder outside of the repository.

## Data

- [CGHD – Circuit Graph Hand-Drawn](https://huggingface.co/datasets/lowercaseonly/cghd),
  F. Thoma, J. Bayer, Y. Li, A. Dengel, "A Public Ground-Truth Dataset for Handwritten Circuit
  Diagram Images", ICDAR 2021 workshops; licence
  [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/). Changes: grey, reduced, shadows
  removed, classes joined, some symbols replaced by drawn ones.
- Symbols and circuits drawn by `symbols.py`: IGBT, current source, MOSFET with a known direction, and
  the other kinds. No drawings of others.
- No weights of others: the network starts from random numbers.

Held out: all photos of two of the drafters (`HELD_OUT_DRAFTERS` in `pool.py`) and the circuits in
`held_out.txt`, which were used to develop the wire tracing or are test photos of `jouleon-sketch`.

## The network

Input is the ink (`ink.py`, the same steps in `../src/ink.rs`) with a longer side of 1024 px. A
residual network of 3.2 million weights halves the size five times, a decoder brings it back to
1/8. Each cell of the output has a score for 16 classes, the distances to the edges of the box and
the side of the first pin (`model.py`).

20000 steps with twelve cuts of 512 px each, half of them from photos, a quarter from photos with
swapped symbols and a quarter drawn. The result is the running mean of the weights, rounded to 8 bits per
output channel. A second run does not give the same weights bit by bit.

The last run (2026-12-27) used 3275 photos; the 16 photos of the circuits 374 and 375 could not be
downloaded, and 152 did not fit their annotation. `evaluate.py` counts boxes from the scores at which
`find_parts` takes them; these limits and the confidence in `src/sketch/detect.rs` of jouleon-io were
fitted to the held-out photos, so fit them again for new weights.

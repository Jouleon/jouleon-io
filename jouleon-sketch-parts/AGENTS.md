# jouleon-sketch-parts – agent notes

Owner role: `library-io` · Plan: [docs/roadmap/hand-drawn-schematics.md](https://github.com/jouleon/jouleon/blob/main/docs/roadmap/hand-drawn-schematics.md) (H4)

- Part recognition in photos, offline: grey image in, boxes with kind, first pin and score out. No
  wires (`jouleon-sketch`), no reading of writing, no schematic (`jouleon_io::sketch`).
- No I/O, no threads, no printing, no machine learning library: the network is plain convolutions
  in `src/net.rs`. Must build for aarch64-linux-android and wasm32.
- `src/ink.rs` = `training/ink.py`, `src/net.rs` = `training/model.py`. A change on one side needs
  the same change on the other, new weights and new values in `tests/data/network.json`.
- `model/parts.bin` comes from `training/` only. Only weights of our own and data whose licence
  allows commercial use (no Ultralytics YOLO, no data without a licence); name every source in
  `training/README.md`.
- Figures are measured on photos that were held out (`training/evaluate.py`). Never move a held-out
  photo into the training, and never quote figures of training photos.
- Never panic: any picture is valid input (`tests/robust.rs`).

Repository-wide rules: [AGENTS.md](https://github.com/jouleon/jouleon/blob/main/AGENTS.md).

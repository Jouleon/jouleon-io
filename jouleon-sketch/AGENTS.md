# jouleon-sketch – agent notes

Owner role: `library-io` · Plan: [docs/roadmap/hand-drawn-schematics.md](https://github.com/jouleon/jouleon/blob/main/docs/roadmap/hand-drawn-schematics.md)

- Wire tracing in photos: pixels and part boxes in, nets out. No part kinds, no values, no
  schematic (that is `jouleon_io::sketch`), no recognition of parts.
- No I/O, no threads, no global state, no printing, no image library (the caller decodes). Must
  build for aarch64-linux-android and wasm32.
- Never connect silently: a crossing, a gap or a removed paper pattern is reported in `Trace`.
- Never panic: any picture and any boxes are valid input (`tests/robust.rs`).
- Test photos: `tests/data/` from CGHD (source and licence in `tests/data/README.md`); the expected
  nets are written by hand from the photo, never from the output of this crate.

Repository-wide rules: [AGENTS.md](https://github.com/jouleon/jouleon/blob/main/AGENTS.md).

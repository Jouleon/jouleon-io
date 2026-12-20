# jouleon-surrogate – agent notes

Owner role: `core-solver` · Method and defaults: [docs/surrogate.md](https://github.com/jouleon/jouleon/blob/main/docs/surrogate.md)

- Surrogate models of an expensive kernel (RBF interpolation, Burn MLP ensemble) and the
  surrogate-assisted minimisation loop. **No physics**: the kernel is a caller-supplied batch
  oracle (`jouleon-io` runs project evaluations).
- No I/O, no threads, no global state, no printing. Must build for aarch64-linux-android and
  wasm32 (`cargo check --target wasm32-unknown-unknown -p jouleon-surrogate`).
- Surrogate values are estimates, never results: only kernel-evaluated records are reported
  as numbers.
- Burn is pinned (`=0.22.1`, no default features, see the workspace `Cargo.toml`); every use of
  it stays inside `src/mlp.rs` so that an update touches one file.
- Deterministic: fixed seeds, own PRNG; the same data gives bit-identical predictions.
- Every model or loop change is verified against closed-form test functions with known minima
  (`tests/`).

Repository-wide rules: [AGENTS.md](https://github.com/jouleon/jouleon/blob/main/AGENTS.md).

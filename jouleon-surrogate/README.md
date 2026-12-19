# jouleon-surrogate

Surrogate models of Jouleon (radial basis functions, MLP ensemble) and surrogate-assisted optimisation for sweeps and optimisers.

No physics and no I/O: the models only learn from results computed by `jouleon-core`.

## Licence

AGPL-3.0-or-later, with a commercial licence available; see
[LICENSING.md](https://github.com/jouleon/jouleon/blob/main/LICENSING.md).

Part of [Jouleon](https://github.com/jouleon/jouleon), electro-thermal loss simulation for power
electronics. Units are SI throughout (V, A, W, Ω, H, F, J, s, Hz, K/W); temperatures are in °C at
the API, temperature differences in K.

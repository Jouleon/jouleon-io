# jouleon-io

Project file format (`.jouleon`) of Jouleon and its import/export: the project schema with versioned migration, schematics and their netlists, SPICE export, sweeps, optimisation and mission runs of a project.

The format is described in `SCHEMA.md`. With the feature `surrogate`, surrogate-assisted optimisation through `jouleon-surrogate`.

## Licence

AGPL-3.0-or-later, with a commercial licence available; see
[LICENSING.md](https://github.com/jouleon/jouleon/blob/main/LICENSING.md).

Part of [Jouleon](https://github.com/jouleon/jouleon), electro-thermal loss simulation for power
electronics. Units are SI throughout (V, A, W, Ω, H, F, J, s, Hz, K/W); temperatures are in °C at
the API, temperature differences in K.

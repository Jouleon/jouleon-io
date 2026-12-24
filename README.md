# jouleon-io

Project file format (`.jouleon`) of Jouleon and its import/export: the project schema with versioned migration, schematics and their netlists, SPICE export, import of PLECS thermal descriptions (`plecs`), sweeps, optimisation and mission runs of a project.

The format is described in `SCHEMA.md`. With the feature `surrogate`, surrogate-assisted optimisation through `jouleon-surrogate`.

## Use

Jouleon's building blocks are obtained as Git dependencies on the tags of their public
repositories (crates.io follows later):

```toml
[dependencies]
jouleon-io = { git = "https://github.com/jouleon/jouleon-io", tag = "v3.0.0", version = "3.0.0" }
jouleon-surrogate = { git = "https://github.com/jouleon/jouleon-io", tag = "v3.0.0", version = "3.0.0" }
```

Versions follow SemVer; [CHANGELOG.md](CHANGELOG.md) lists the changes, and release-plz sets the
tags. Which crate versions make up a Jouleon release is recorded in the umbrella repo
[jouleon/jouleon](https://github.com/jouleon/jouleon) (`docs/releases/`).

## Development

`scripts/check.sh` runs the same checks as CI. Rules for contributors and coding agents:
[AGENTS.md](AGENTS.md) and the repository-wide
[AGENTS.md](https://github.com/jouleon/jouleon/blob/main/AGENTS.md) of the umbrella repo. To work
across several Jouleon repos at once, use `scripts/workspace.sh` there.

## Licence

AGPL-3.0-or-later, with a commercial licence available; see
[LICENSING.md](LICENSING.md).

Part of [Jouleon](https://github.com/jouleon/jouleon), electro-thermal loss simulation for power
electronics. Units are SI throughout (V, A, W, Ω, H, F, J, s, Hz, K/W); temperatures are in °C at
the API, temperature differences in K.

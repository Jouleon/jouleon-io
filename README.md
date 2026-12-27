# jouleon-io

Project file format (`.jouleon`) of Jouleon and its import/export: the project schema with versioned migration, schematics and their netlists, SPICE export, import of PLECS thermal descriptions (`plecs`), sweeps, optimisation and mission runs of a project.

The format is described in `SCHEMA.md`. With the feature `surrogate`, surrogate-assisted optimisation through `jouleon-surrogate`.

`jouleon_io::sketch` turns the photo of a hand-drawn circuit into a schematic: it takes the parts from a recogniser (its own one, [`jouleon-sketch-parts`](jouleon-sketch-parts/README.md), works offline: `find_parts`) or from the user, traces the wires with the crate [`jouleon-sketch`](jouleon-sketch/README.md) and lists everything that is unclear as a question. `recognise_templates` finds the converter templates (buck, boost, flyback, bridges, ...) in any schematic by its connections, and `template_project` makes a template project of a match.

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

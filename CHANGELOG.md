# Changelog

All notable changes to `jouleon-io` are listed here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the crate follows
[Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [3.2.1] - 2026-12-23

### Fixed

- `template_default_project` of the B6 has a shared heat sink (example values of the stored project
  `v3_b6_shared_heatsink`), so that it calculates in the analytic mode. With one thermal path per
  device it ended in "not supported". The switching modes still need one path per device. Its parts
  are named `igbt_a_upper`, `diode_a_upper`, ... as in all B6 files, not `igbts_a_upper`.
- The default half bridge has 1 K/W from case to ambient, the value the app uses for a new one.

## [3.2.0] - 2026-12-22

### Added

- Module `edit` (jouleon/jouleon#380): `editable_parameters` lists what can be changed in a
  project (value, SI unit, range), `apply_edits` applies `(parameter, value)` pairs all or
  nothing and reports every changed value with old and new value, `new_project` starts from a
  template, `new_circuit_project` from a SPICE netlist, and `find_parameter` /
  `changed_parameters` look up a name and compare two states. Used by the app actions of the
  assistant and by typed commands. Project files stay format 13.
- `schematic::symbol_parameter` and `schematic::symbol_parameter_unit`: read one value of a
  symbol by key, the counterpart of `set_symbol_parameter`.
- `DeviceResult::total`: total loss of a device in W, as `CircuitDeviceResult::total`.

## [3.1.1] - 2026-12-20

### Changed

- Pin jouleon-core 3.1.0, jouleon-fem2d 3.0.1 and jouleon-library 3.1.1, so that every
  repository above links one jouleon-core for release v3.0.0 of Jouleon. No code change.

## [3.1.0] - 2026-12-20

### Added

- Module `workspace` (Git support G1/G2, jouleon/jouleon#352, #353): Git workspace layout,
  manifest `jouleon-workspace.json` with pinned library workspaces, `.gitignore` and
  `.gitattributes` contents, readable diff with units (`diff_files`) and the semantic merge of
  project, library record and manifest files (`merge_file`). Project files stay format 13.

## [3.0.0] - 2026-12-20

### Changed

- Moved out of the Jouleon monorepo into its own repository `jouleon/jouleon-io`, together with
  `jouleon-surrogate` and with the full history (multi-repo split, step R4, jouleon/jouleon#323).
  The code equals `jouleon-io` 2.17.1 of the monorepo (main 3db38d9); the major version marks the
  new way the crate is obtained (Git tag of this repo instead of a path in the monorepo).

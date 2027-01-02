# jouleon-io – agent notes

Owner role: `library-io` · Full instructions: [docs/agents/implementation/library-io.md](https://github.com/jouleon/jouleon/blob/main/docs/agents/implementation/library-io.md)

- Project file `.jouleon` and import/export. No physics.
- Current schema: version 24 (1.x format version 7 and the v8–v24 additions in [docs/project-format.md](https://github.com/jouleon/jouleon/blob/main/docs/project-format.md), history in [SCHEMA.md](SCHEMA.md)); version history and migration rules: [SCHEMA.md](SCHEMA.md). Keep both in sync with the code.
- Schema changes bump the version and add a migration plus a test with a stored old file in `tests/data/`.
- Round trip core struct → file → core struct is lossless. Parsers never panic on bad input.
- Template registry (`src/registry.rs`): one entry per template study; its parameter keys and
  roles must match the `Study` variant (tests in `registry.rs`). A topology task changes only
  its own entry, its operating point in `jouleon-core` and its `schematic/templates/<x>.rs`.
- Git workspace (`src/workspace.rs`, Git support G1/G2 jouleon/jouleon#352, #353): layout
  constants, manifest `jouleon-workspace.json`, `.gitignore`/`.gitattributes`, readable diff
  (`diff_files`, units by key in `unit_of_key`) and semantic merge (`merge_file`, engine in
  `jouleon_library::merge`). Project files hold inputs only, and
  `ProjectDocument::to_json` is canonical (save → load → save identical for every example,
  `tests/workspace.rs` with 20 hand-written merge cases).
- Hand-drawn circuits (`src/sketch/`, jouleon/jouleon#406): draft (JSON from a recogniser or the
  user) + traced wires (`jouleon-sketch/`, own `AGENTS.md`) -> `SketchReview` with questions ->
  schematic. Drawn is drawn: contradictions, gaps and unknown parts become issues, never silent
  corrections, and a starting value is marked `ValueSource::Default`.
- EMC analysis (`src/emc/`, jouleon/jouleon#437): builds the circuit (schematic + parasitics +
  artificial network) and calls `jouleon_core::emc`; parasitics never reach a loss calculation.
  What a result lacks is an `EmissionNote`; no text may say that a limit is met. Check against
  ngspice: `tests/v16.rs`.
- Low repetition frequencies (sine PWM, AC mains, jouleon/jouleon#448): below 20 kHz
  `EmissionAnalysis::receiver` holds the readings of a calculated CISPR 16 receiver; compare a limit
  with `EmissionAnalysis::reading`, never with `disturbance`. `tests/receiver.rs`.
- Mains current (`src/mains.rs`, jouleon/jouleon#449): harmonics, power factor and the limits of
  IEC 61000-3-2/-3-12 for signals of a run. No text may say that a limit is met. `tests/mains.rs`.
- EMC filters (`src/emc/filter.rs`, `assistant.rs`, `trade_off.rs`, `src/passive_loss.rs`,
  jouleon/jouleon#442 to #446): `tests/v17.rs`. The circuit of the EMC analysis contains losses that
  the loss calculation adds outside (`PassiveLoss::in_circuit`); count them once.
- Radiated emission (`src/emc/radiated.rs`, jouleon/jouleon#453): estimate from a given current, no
  schematic needed. Sources stay separate, limits are never converted to another distance, and no
  text may say that a limit is met. `tests/v18.rs`. A current can come from the schematic (real edges only,
  `analyse_radiated_circuit`, `tests/v19.rs`); it is never stored in the project.
- Threads (`src/parallel.rs`, `src/field.rs`): the only place that starts any. Independent field solves go
  through `field::solve_all` (at most 4, each needs up to about 0.6 GB).
- Non-linear L and C (`src/schematic/reactive.rs`, jouleon/jouleon#423, #424), drawn thermal network
  (`src/schematic/thermal.rs`, `src/circuit_thermal.rs`, #422), temperatures over time and the load profile of
  an own circuit (`src/circuit.rs`, `src/circuit_project.rs`, `src/mission.rs`, #421): `tests/v20.rs`. The EMC
  analysis linearises non-linear parts at their steady state and says so in a note.
- Resistor as heat source (jouleon/jouleon#474): `device_heat` of a resistor, `Schematic::heating_resistors`. Its results are
  `CircuitProjectRun::resistors`, apart from the semiconductors. `tests/v24.rs`.
- Controller outputs and comparators (`src/controller.rs`, jouleon/jouleon#425), thyristor with `follows` for one
  firing angle per bridge (`resolved_firing` in `src/schematic/mod.rs`, #426), frequency response (`src/frequency.rs`,
  #427): `tests/v21.rs`. The core wants duty cycles before the other outputs; `ScriptController::place` maps the order
  of the project. A thyristor has no SPICE card: there is no common form, so the export is an error.
- Template recognition (`src/recognise.rs`, jouleon/jouleon#410): rules on the nets, no AI, for
  every schematic. A new template needs its circuit in `PATTERNS`; `tests/recognise.rs` checks
  that every template recognises itself.

Repository-wide rules: [AGENTS.md](https://github.com/jouleon/jouleon/blob/main/AGENTS.md).

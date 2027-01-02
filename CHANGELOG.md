# Changelog

All notable changes to `jouleon-io` are listed here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the crate follows
[Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [15.0.0] - 2027-01-02

### Added

- A resistor heats the thermal network drawn in the schematic (jouleon/jouleon#474): `SymbolData::DeviceHeat` takes
  its name too, its net is the body of the resistor. `CircuitProjectRun::resistors` has its loss, resistance and
  temperature (`CircuitResistorResult`), the plot `P(R1)` and `T(R1)`, a sweep `loss:R1` and `t:R1`, a controller reads
  `t(R1)`. It needs no library part.
- `SymbolData::Resistor` has a temperature coefficient `tc` in 1/K and its reference temperature `t_ref` in °C. Without a
  symbol for the heat of the resistor they have no effect, which the editor says in a warning.
- A load profile of an own circuit runs with a resistor alone. Its lifetime is `None`.
- `simulate_schematic_at` calculates the temperatures if only resistors heat the network, and `heating_end_time` proposes
  an end time for a circuit of resistors and DC sources.
- The frequency response uses R(T) of the operating point.
- Project format 24 (see `SCHEMA.md`).

### Changed

- **Breaking:** the new fields of `SymbolData::Resistor` (use `SymbolData::resistor` for a constant one),
  `CircuitProjectRun::resistors` and `CircuitSweepValues::resistors`.
- A heating resistor has the fixed junction temperature of the study, if there is a semiconductor.
- Pin jouleon-core 6.0.0, jouleon-library 6.0.0 and jouleon-fem2d 3.2.7. The proposed end time of a network whose first
  nodes have no heat capacity is right now (jouleon-core).

## [14.1.0] - 2026-12-31

### Added

- A thermal network without semiconductor gives its temperatures over time, alone or next to a circuit, in the
  project run and in the new `simulate_schematic_at`. A network alone needs no steps of the circuit solver.
- Heat capacity and heat source have a second pin `ref`. A heat source takes its heat from the net at `ref`; that
  of a heat capacity belongs to ambient or a fixed temperature. An open `ref` counts as connected to ambient, as
  before, with a warning. The project format stays 23.
- `heating_end_time`: a proposal for the end time of a thermal network without semiconductor.

### Changed

- A fixed junction temperature does not switch off a thermal network without semiconductor.
- Pin jouleon-core 5.1.0, jouleon-library 5.0.2 and jouleon-fem2d 3.2.6.

## [14.0.1] - 2026-12-30

### Changed

- Pin jouleon-core 5.0.1, jouleon-library 5.0.1 and jouleon-fem2d 3.2.5: faster circuit simulation,
  same results.

## [14.0.0] - 2026-12-29

### Added

- The turn-on energy of a MOSFET fits the freewheeling device of the converter or of the own circuit
  (jouleon/jouleon#466). `DeviceResult::turn_on` and `CircuitDeviceResult::turn_on` say whether it contains a recovery,
  `recovery_free` whether a device has none; an energy that does not fit gives the warning `turn_on_energy_mismatch`.
- `part_recovery_free`, `turn_on_warnings`; `PlecsRecordInput::freewheel`.

### Changed

- **Breaking:** project format 23: embedded components have the optional keys `electrical.freewheel` and
  `diode.recovery_free` of library format 6. New fields in `DeviceResult` and `CircuitDeviceResult`.
- Pin jouleon-core 5.0.0 and jouleon-library 5.0.0.

## [13.0.0] - 2026-12-29

### Added

- `jouleon-surrogate`: `surrogate_minimize_with_cheap_model` learns the ratio or the difference of the kernel to a cheap
  model, per output and only where a leave-one-out test shows that it helps, and needs fewer kernel runs.
  `SurrogateResult::cheap_model_used` tells whether it did (new field, breaking for code that builds the struct).
  `surrogate_optimize` uses it for a simulated full bridge and push-pull with the analytic mode as the cheap model: 22 and 27
  instead of 70 to 120 simulations with two and three parameters, for the same optimum.

### Changed

- The analytic mode of the CLLC and the bidirectional CLL uses the exact steady state of the switched circuit with the
  on-resistances instead of the first-harmonic approximation, also for the efficiency, sweeps and load profiles. Away
  from the resonance the losses were off by up to a factor of three.
- The turn-on energy of the push-pull depends on the leakage inductance in every mode, and the switching and shooting
  modes count it (they had no turn-on energy and no recovery). The analytic mode counts the loss of the drain clamps.
- **Breaking:** project format 22: `operating_point` of `Study::PushPull` is a `PushPullPoint`, the core's operating
  point (`converter`, also by `Deref`) and the optional leakage `l_lk`.
- The switching energies of a MOSFET depend on the junction temperature (`e_on_tc`, `e_off_tc`, project format 22). The
  record of a PLECS model has them as straight lines through 25 °C and the hot temperature; its reference energies
  are now those at 25 °C.
- The flyback counts the turn-on energy and the recovery of the rectifier in continuous conduction with a leakage in
  every mode, and with `c_oss` the capacitive turn-on loss. The simulated modes of the full bridge count the recovery
  of the rectifier diodes.
- Pin jouleon-core 4.0.0 and jouleon-library 4.0.0.

## [12.0.0] - 2026-12-29

### Added

- The controller of an own circuit sets switching frequencies, phase shifts, switch states and thresholds
  (`OutputKind`), and comparators call its script between the samples (`ControllerComparator`), for hysteresis,
  peak current and zero-current control; `t(<device>)` measures a junction temperature. Templates `Hysteresis`,
  `Frequency` and `Phase` (jouleon/jouleon#425).
- Thyristor in the schematic with firing angle, library part and conduction loss; `CircuitRun::thyristors` compares
  the hold-off times with t_q (jouleon/jouleon#426).
- `analyse_frequency`: frequency response, input and output impedance and loop gain with margins of an own circuit,
  with CSV export (`FrequencyAnalysis`, `FrequencyRun`; jouleon/jouleon#427). `new_frequency_analysis` and
  `new_loop_frequencies` propose the settings.

### Changed

- **Breaking:** project format 21 (see SCHEMA.md); new variants and fields for the above in `SymbolData`, `SymbolKind`,
  `PartKind`, `ControllerTemplate`, `CircuitAnalysis`, `CircuitController`, `ControllerOutput`, `ControllerTrace` and
  `CircuitRun`. `ControllerTemplate::tune_key` returns an `Option`.
- Pin jouleon-core 3.15.0, jouleon-library 3.9.0 and jouleon-fem2d 3.2.2.

## [11.1.1] - 2026-12-29

### Changed

- The passes of the electro-thermal iteration and of a load profile at one operating point start the search for the
  periodic steady state from the last one. If that finds no solution, the search starts again from the initial values
  of the elements.
- Pin jouleon-core 3.14.0 (steady states about 10 times faster, transients 1.5 to 2.1 times), library 3.8.4 and
  fem2d 3.2.1.

## [11.1.0] - 2026-12-29

### Added

- `field::solve_all` and `field::rac_sweep`: independent 2D field solves side by side on up to 4 threads
  (`JOULEON_THREADS`), with progress and cancel.
- `parallel::map_observed`: `map_points` for any progress type.

### Changed

- Pin jouleon-core 3.13.1, jouleon-library 3.8.3 and jouleon-fem2d 3.2.0.

## [11.0.0] - 2026-12-28

### Added

- Inductors that saturate and capacitors whose capacitance depends on the voltage in the schematic
  (`Saturation`, `CapacitorBias`, `inductor_from_core`; jouleon/jouleon#423, #424). The core loss and the
  warning near saturation use the flux of the characteristic.
- Thermal network in the schematic: resistance, capacity, heat source, fixed temperature, ambient and the place
  of a semiconductor (jouleon/jouleon#422). `CircuitProjectRun::thermal_nodes` holds its temperatures.
- Junction temperatures over time in a transient of an own circuit (`CircuitAnalysis::junction_over_time`,
  jouleon/jouleon#421), with the signals `T(<device>)` and `P(<device>)` in `CircuitRun::signal`, and the
  temperature ripple in the periodic steady state. `CircuitDeviceResult::t_j_peak`; warnings use the peak.
- Load profile of an own circuit: `ProjectLoadProfile::circuit_channels`, `parse_load_profile_csv_for`,
  `load_profile_csv_for`.
- `apply_edits`: `junction_over_time`, `t_j_start`, `t_j_update_interval`, `c_sink`.

### Changed

- **Breaking:** the new fields and variants above; `SymbolData::Inductor` and `SymbolData::Capacitor` have the
  fields `saturation` and `bias`, and `SymbolKind::ALL` contains the thermal kinds.
- Project file format 20. Older files open unchanged.
- The EMC analysis takes a non-linear inductor or capacitor with its value at the steady state and says so.
- Pin jouleon-core 3.13.0, jouleon-library 3.8.2 and jouleon-fem2d 3.1.4.

## [10.0.2] - 2026-12-28

### Changed

- Pin jouleon-fem2d 3.1.3.

## [10.0.1] - 2026-12-28

### Fixed

- SPICE import: the Greek letter mu (`10μF`, U+03BC) is micro like the micro sign, no longer a factor of 1 (#21).
- Readable diff and conflicts: volumes are shown in m³ (#22), and two values that differ also look different,
  with as many digits as that takes (#23).

## [10.0.0] - 2026-12-28

### Added

- Estimate of the radiated emission with currents from the schematic (jouleon/jouleon#453):
  `RadiatedSource::circuit` takes the common-mode current of the supply cable or the current of a part,
  `analyse_radiated_circuit` and `analyse_project_radiated` calculate it up to 300 MHz with real switching
  edges. `SourceResult` holds the current as `calculated` and the field of its average reading.

### Changed

- **Breaking:** `RadiatedSource` has the new field `circuit`, `SourceResult` the new fields `average_field` and
  `calculated`, `RadiatedAnalysis` the new field `circuit_notes`.
- Project file format 19: `study.analysis.emc.radiated.sources[].circuit`. Older files open unchanged.
- Pin jouleon-core 3.12.0, jouleon-library 3.8.1 and jouleon-fem2d 3.1.2.

## [9.0.0] - 2026-12-28

### Added

- Estimate of the radiated emission from 30 MHz to 300 MHz at 1 m, 3 m and 10 m, module `emc`:
  `analyse_radiated` gives the current that a cable or a loop may carry up to a limit and, for a given current,
  the field strength against the limits of that distance (jouleon/jouleon#453). No schematic is needed.
- `read_current` reads the current of a cable from a CSV file in dBµA or dBmA, or from the voltage of a
  current probe with its transfer impedance. `radiated_limit_from_csv` reads own limits in dBµV/m.

### Changed

- **Breaking:** `EmcSettings` has the new field `radiated`.
- Project file format 18: `study.analysis.emc.radiated`. Older files open unchanged.
- Pin jouleon-core 3.11.0, jouleon-library 3.8.0 and jouleon-fem2d 3.1.1.

## [8.0.0] - 2026-12-28

### Added

- EMC analysis of circuits that repeat with 10 Hz to 20 kHz, such as sine PWM and mains rectifiers:
  `EmissionAnalysis::receiver` holds the readings of a calculated receiver, `EmissionAnalysis::reading`
  the levels of one detector. Limits are compared with their own detector (jouleon/jouleon#448).
- `insert_network` takes sine sources (jouleon/jouleon#448).
- Module `mains`: harmonics, power and power factor of one to three phases of a run, next to the limits
  of IEC 61000-3-2 and IEC 61000-3-12 (jouleon/jouleon#449, #419, #420).
- `CircuitRun::signal`: a computed signal of a run.

### Changed

- **Breaking:** `EmissionNote::NeighbourLines` is gone, because the receiver now takes the neighbouring
  lines into account. `EmissionAnalysis` has a new field. Both types are now `#[non_exhaustive]`.
- The project file format stays 17.
- Pin jouleon-core 3.10.0, jouleon-library 3.7.0 and jouleon-fem2d 3.1.0.

## [7.0.0] - 2026-12-28

### Added

- EMC filters, module `emc`: `analyse_filter` gives insertion loss and output impedance of the drawn
  filter with its parasitics (jouleon/jouleon#442). `propose_filter` designs a filter for the limits,
  draws it into the schematic and calculates the disturbance voltage again with the same edges
  (jouleon/jouleon#444). `trade_off` compares disturbance and losses over gate resistance and
  switching frequency and marks the Pareto front (jouleon/jouleon#446).
- Schematic symbol `SymbolKind::CmChoke`: common-mode choke with a permeability curve and flux density
  (jouleon/jouleon#443).
- `CircuitAnalysis::passives`: losses and temperature of inductors, common-mode chokes and capacitors of
  an own circuit, in `CircuitProjectRun::passives` and `EmissionAnalysis::passives`
  (jouleon/jouleon#445).
- EMC analysis with real edges for IGBTs and transformers, capacitance between the windings
  (`Parasitics::c_winding`), junction temperatures from the calculated losses (jouleon/jouleon#447).
- `Parasitics::r_par`: parallel loss resistance of an inductor.
- `EmissionNote` for a permeability curve that ends below 30 MHz or that the calculation follows
  only roughly, for chokes without core data and for a core near its saturation.
- `EmissionAnalysis::total_loss`, `input_power` and `loss_share`.

### Changed

- **Breaking:** project file format 17. Files of version 1 to 16 open as before.
- **Breaking:** new enum variants `SymbolKind::CmChoke` and `SymbolData::CmChoke`, new fields in
  `Parasitics`, `CircuitAnalysis`, `CircuitProjectRun`, `EmcSettings`, `EmissionEdges` and
  `EmissionAnalysis`; `EmissionEdges::device` is optional; `analyse_emission` takes an
  `EmissionContext`.
- Pin jouleon-core 3.9.0, jouleon-library 3.6.0 and jouleon-fem2d 3.0.10.

### Fixed

- Losses of passive parts of a circuit whose simulation starts after 0 s: the period of the currents
  never begins before the first time.

## [6.0.0] - 2026-12-27

### Added

- EMC analysis (jouleon/jouleon#437), module `emc`: `analyse_emission` and
  `analyse_project_emission` calculate the disturbance voltage of a schematic from 150 kHz to
  30 MHz at an artificial network, compare it with limits and list what the result does not
  contain (`EmissionNote`). `emission_netlist` writes the circuit for SPICE. `read_measurement`
  reads measured curves and `limit_from_csv` own limits from CSV files. `insert_network` puts an
  artificial network between the supply and the rest of a drawn circuit.
- Schematic symbol `SymbolKind::Lisn` (artificial network for both lines).
- `Symbol::parasitics`: ESR and ESL of a capacitor, winding capacitance of an inductor, capacitance
  of a semiconductor to the heat sink. They act in the EMC analysis only and can be edited by key
  (`C1.esl`).

### Changed

- **Breaking:** project file format 16. Files of version 1 to 15 open as before.
- **Breaking:** new enum variants `SymbolKind::Lisn` and `SymbolData::Lisn`, new fields
  `Symbol::parasitics` and `CircuitAnalysis::emc`.
- Pin jouleon-core 3.8.0, jouleon-library 3.5.0 and jouleon-fem2d 3.0.9.

## [5.2.1] - 2026-12-27

### Removed

- The part recognition of 5.2.0 (crate `jouleon-sketch-parts`, `sketch::find_parts` and the questions
  that came with it) is taken back and does not ship for now. The work goes on in the branch
  `agent/409-offline-parts-cghd` (jouleon/jouleon#409). The code is that of 5.1.1. No repository
  pinned 5.2.0, so this is a patch version although the API of 5.2.0 is gone.

## [5.2.0] - 2026-12-27 (withdrawn)

- Offline part recognition for photos of hand-drawn circuits, trained on the CGHD dataset. Taken back
  in 5.2.1; do not pin this version.

## [5.1.1] - 2026-12-27

### Changed

- Pin jouleon-core 3.7.0 (memory limit for circuit transients), jouleon-library 3.4.2 and
  jouleon-fem2d 3.0.8, so that every repository above links one jouleon-core. No code change.

## [5.1.0] - 2026-12-26

### Added

- Import of hand-drawn circuits (jouleon/jouleon#406): new crate `jouleon-sketch` follows the wires
  in a photo between given part boxes, and module `sketch` joins them with the parts of a recogniser
  or of the user (`SketchDraft`, `trace_draft`, `review`, `SketchReview::to_schematic`). Every
  contradiction, gap and unknown part is a `SketchIssue`; values that nobody wrote are marked.
  `parse_hand_value` reads values as written by hand (`4k7`, `2,2mH`).
- `recognise_templates` finds the converter templates in any schematic by rules on its nets, with
  the differences of a near miss; `template_project` makes the template project
  (jouleon/jouleon#410).

The project file format stays 15.

## [5.0.1] - 2026-12-25

### Changed

- Pin jouleon-core 3.6.1, jouleon-library 3.4.1 and jouleon-fem2d 3.0.7: the full bridge calculates with
  a large leakage inductance that it refused before. No code change.

## [5.0.0] - 2026-12-25

### Added

- File format version 15: `study.inductor` for the half bridge, boost, full bridge and push-pull
  (until now only the buck) and `simulation.esr`, the series resistance of the output capacitor
  (jouleon/jouleon#398, jouleon/jouleon#399). Files of version 1 to 14 open unchanged.
- The inductor of these topologies counts in the total loss, the efficiency, the load profile and
  the optimizer, and `magnetics_design_inputs`, `evaluate_magnetics_design` and
  `propose_magnetics_design` accept it. `study_inductor_waveform` returns its inductance and
  current, `Study::inductor` and `Study::inductor_slot` the stored data.
- `ProjectResult::capacitor` (`CapacitorResult`): RMS current, ESR loss and voltage ripple of the
  output capacitor of every topology that has one, in every mode; `study_capacitor_current`.
  Sweep output `loss:capacitor`.
- `apply_edits`: parameter `esr`, and `c_out` also for the full bridge, flyback and push-pull
  (jouleon/jouleon-io#16).

### Changed

- **Breaking:** the study variants `HalfBridge`, `Boost`, `FullBridge` and `PushPull` have the new
  field `inductor`, `Simulation` the field `esr` and `ProjectResult` the field `capacitor`.
- **Breaking:** `SweepPointResult::Template` holds a `Box<ProjectResult>`.
- `Simulation::validate` rejects a negative `esr` before a simulation runs.
- Requires `jouleon-core` 3.6.0.

### Fixed

- The push-pull schematic without `simulation.c_out` shows the capacitance that the simulation
  uses (`PushPullTemplate::nominal_c_out`), not 100 µF (jouleon/jouleon-io#16).
- With `jouleon-core` 3.6.0 the core-loss temperature factor also counts in the switching and
  shooting modes.

## [4.3.2] - 2026-12-25

### Fixed

- The template schematics of boost, full bridge, flyback and push-pull show the output capacitor
  of the project (`simulation.c_out`) and hand it to the own circuit made from the template. They
  drew their own value, whatever the user had entered. Without `simulation.c_out` nothing changes.

## [4.3.1] - 2026-12-24

### Changed

- Requires `jouleon-library` 3.3.0 (MOSFETs G3R40MT12K and G3F25MT06K).
- An embedded component may have the part number of a real built-in part; the project's record
  counts. Without this, a project stored with its own record of such a part could not be opened
  any more. Ids of built-in example parts stay reserved.
- `apply_edits` and `new_project` embed the record of the user's library before they take a
  built-in real part with the same part number. A built-in part that the project already uses
  stays.

## [4.3.0] - 2026-12-24

### Added

- Module `detail`: double-pulse test (`DoublePulseSetup`) and one switching edge of a schematic run
  calculated again with real MOSFETs, started from the state of the run with ideal switches. Notes
  name what a window leaves out and a rating that is exceeded.

### Changed

- Requires `jouleon-core` 3.5.0 and `jouleon-library` 3.2.0.

## [4.2.0] - 2026-12-24

### Added

- Module `plecs`: reads the thermal description of a semiconductor in the PLECS XML format (tables
  of the switching and conduction losses, variables such as the gate resistance, Cauer or Foster
  chain) and makes a library record of a MOSFET at a chosen operating point: E_on, E_off,
  R_DS(on) with its temperature slope, body diode and junction-to-case resistance. Outside its
  tables nothing is extrapolated.

### Changed

- Requires `jouleon-core` 3.4.0.

## [4.1.0] - 2026-12-24

### Added

- `controller_steps`: overshoot, undershoot, settling time, remaining error and ringing of the
  controlled value in a run with a controller, after the start and after every step of a source or
  a slow switch (a load step). The set point is the parameter `<x>_ref` of the script.
- `tunable_controller`, and the values `tune_pi` and `tune_pid` of the editable parameter
  `controller`: a controller for new gains. An existing one that takes them keeps its script,
  connections, timing and other parameters.

### Changed

- Requires `jouleon-core` 3.3.0.

## [4.0.0] - 2026-12-23

### Added

- Controller as a script (project format version 14): `CircuitAnalysis::controller` closes the
  control loop of an own circuit in the transient analysis. The control law is a Rhai script that
  is called once per sampling period with the measured voltages and currents and returns duty
  cycles; it has no access to files, network or clock, and an endless loop is stopped.
  `new_controller` connects a ready-made PI or PID controller to a drawing, `CircuitController::check`
  reports errors with line and column, `CircuitRun::controller` has the samples, duty cycles and
  recorded signals of the run. `simulate_controlled` runs one with
  solver options of the caller. New dependency `rhai` (MIT OR Apache-2.0).
- `apply_edits` for own circuits: the analysis (`mode`, `t_stop`, `h_max`, `period`) and the
  controller (`controller`, `controller.script`, `controller.inputs`, `controller.outputs`,
  `controller.t_sample`, `controller.t_offset`, `controller.t_delay`, `controller.<parameter>`).
  A controller that could not run is refused with the reason and the line of the script.

### Changed

- **Breaking:** the new public fields `CircuitAnalysis::controller` and `CircuitRun::controller`
  and the new variant `CircuitRunError::Controller`.
- `FORMAT_VERSION` is 14. Files of version 1 to 13 open as before.
- A changed text of several lines is shown as its number of lines.
- Requires `jouleon-core` 3.2.0.

## [3.2.2] - 2026-12-23

### Fixed

- A new B6 uses the junction-to-case resistance of its library parts. Before, it stored the values
  0.2 and 0.35 K/W, which stayed when another part was chosen and gave a wrong junction temperature.
- `apply_edits`: another library part removes the junction-to-case model that the project gave for
  the part before, and the changes list it as `r_th_jc` (K/W).
- `apply_edits` refuses a value of an own circuit that the solver would refuse (`R1.r = -5`),
  temperatures above 1000 °C and an air gap above 0.1 m.
- A changed value is shown with all digits when old and new look the same in the short form, and
  small thermal resistances keep four digits (`0.0004 K/W`, not `0 K/W`).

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

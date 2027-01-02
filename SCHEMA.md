# `.jouleon` project file schema

The frozen 1.x format (version 7; version 8 adds optional sections, version 9 the own-circuit study, version 10 its library parts, thermal coupling and sweep, version 11 the v2.3.0 converter templates with a stored schematic, version 12 the v2.10.0 transformer and lifetime keys, version 13 the multi-parameter sweep, version 14 the controller script of an own circuit, version 15 the inductor of every topology with a filter inductor and the ESR of the output capacitor, version 16 the EMC analysis, version 17 the common-mode choke, the losses of passive parts and the EMC filter, version 18 the estimate of the radiated emission, version 19 its currents from the schematic, version 20 non-linear inductors and capacitors, the drawn thermal network and temperatures over time, version 21 further outputs of the controller, the thyristor and the frequency response, version 22 the leakage inductance of the push-pull, the output capacitance of the flyback and switching energies over the temperature, version 23 the freewheeling device of the turn-on energy, and version 24 resistors that heat the drawn thermal network, below), every field with units and the compatibility promise:
[`docs/project-format.md`](https://github.com/jouleon/jouleon/blob/main/docs/project-format.md). This file is the development
history of each version.

A project file is UTF-8 JSON (later: `project.json` inside a ZIP container). The top-level
key `format_version` is an integer. `Project::from_json` opens every version from
`OLDEST_SUPPORTED_VERSION` to `FORMAT_VERSION` and migrates it in memory; `Project::to_json`
always writes the current version. A newer version, version 0 or a missing/non-integer
version is rejected with an error (`IoError::UnsupportedVersion` / `IoError::MissingVersion`)
whose message tells the user to update Jouleon.

Rules for every version:

- **Units:** SI (V, A, W, Ω, J, s, Hz, K/W, J/K). Absolute temperatures in °C.
- **Unknown keys** are ignored (a file with extra keys from a newer minor addition still
  opens). Wrong types, unknown `type` tags and unknown enum values are errors.
- **Numbers** must be finite; NaN/Inf cannot be written.
- **No physics:** the file stores inputs only. Physical validity (e.g. `v_out < v_in`,
  `R > 0`) is checked by `jouleon-core` when it calculates.
- **Part data:** the project references parts by id. Built-in parts live in
  `jouleon-library`; since version 7 a project may embed further component records (with
  their provenance) in `components`.

## Version 24 (current)

Version 24 is version 23 plus the values below. A file of version 1 to 23 that has one of them is `IoError::Invalid`
("… added in version 24; set format_version to 24 to keep it"). Migration of a version-23 file: nothing but the
version.

```jsonc
"symbols": [
  { "name": "R1", "kind": "resistor", "params": {
      "r": 10,                      // Ω, at t_ref
      "tc": 0.0039,                 // 1/K, default 0: R(T) = r·(1 + tc·(T − t_ref)); may be negative
      "t_ref": 25 } },              // °C, default 25
  { "name": "H1", "kind": "device_heat", "params": { "device": "R1" } }   // since version 24 also a resistor
]
```

The net of the `device_heat` of a resistor is its body (`at` has no effect): it takes the loss R(T)·I_rms² of the
resistor, which needs no library part. The result has the resistor in `CircuitProjectRun::resistors`. Without a symbol
for its heat a resistor is constant (`r`). `tc` and `t_ref` at their defaults are not written.

## Version 23

Version 23 is version 22 plus the optional keys below, all in embedded components (library format 6). A file of
version 7 to 22 that has one of them is `IoError::Invalid` ("… added in version 23; set format_version to 23 to keep
them"). Migration of a version-22 file: nothing but the version.

```jsonc
"components": {
  "parts": [ { "electrical": { ..., "freewheel": {
      "e_on_diode": "with_recovery",                   // or "without_recovery": freewheeling device of the E_on test
      "e_on_other": { "e_ref": 2.4e-4, "tc": 0 },      // J at 25 °C and 1/K, E_on measured with the other kind
      "recovery_free": false } } } ],                  // true: conducts in reverse without stored charge (GaN HEMT)
  "igbts": [ { "diode": { ..., "recovery_free": true } } ]   // SiC Schottky diode; then without "recovery"
}
```

A hard turn-on uses the energy that was measured with the kind of freewheeling device of the circuit, in every mode
and in an own circuit. If it is not known, `e_on_ref` counts as before and the result has a `TurnOnEnergyMismatch`
warning with the direction of the error. Without the keys the losses are those of version 22.

## Version 22

Version 22 is version 21 plus the optional keys below. A file of version 1 to 21 that has one of them is
`IoError::Invalid` ("… added in version 22; set format_version to 22 to keep it"). Migration of a version-21 file:
nothing but the version.

```jsonc
"study": { "type": "push_pull",
  "operating_point": { "v_in": 24, "v_out": 12, "i_out": 10, "n": 1.5, "i_ripple": 2, "f_sw": 1e5,
                       "l_lk": 1.7e-8 } }    // H, > 0, total leakage referred to one primary half
```

Without the key both modes assume 10⁻³·n²·L_out, at most 10⁻³·V_in·n/(I_out·f_sw). The leakage lowers the turn-on
energy of the switches and sets the loss of the drain clamps in every mode. The simulated modes count the turn-on
energy and the recovery of the rectifiers since this version, the analytic mode the clamp loss (they had none before).

```jsonc
"study": { "type": "flyback", "operating_point": { ..., "c_oss": 1.2e-10 } }   // F, ≥ 0, energy-equivalent
"components": { "parts": [ { "electrical": { ..., "e_on_tc": 3.6e-3, "e_off_tc": 0 } } ] }   // 1/K, 0 if left out
```

`c_oss` adds the capacitive turn-on loss of the flyback switch. `e_on_tc` and `e_off_tc` are the relative change of the
switching energies of a MOSFET per kelvin above 25 °C, in every mode.

Results that change without a change of the file: the analytic mode of `cllc` and `bidirectional_cll` solves the
switched circuit with the on-resistances instead of the first-harmonic approximation, the losses of the push-pull
as above, the flyback in continuous conduction with a leakage has the turn-on energy and the recovery of the
rectifier that the leakage leaves (they were 0), the simulated modes of the full bridge count the recovery of the
rectifier diodes, and G3R40MT12K and G3F25MT06K have switching energies that grow with the temperature.

## Version 21

Version 21 is version 20 plus outputs of the controller for more than duty cycles, the thyristor and the
frequency response of an own circuit. Everything in it is optional. A file of version 1 to 20 that has one of
these inputs is `IoError::Invalid` ("… added in version 21; set format_version to 21 to keep it"). Migration of
a version-20 file: nothing but the version.

**Controller** (jouleon/jouleon#425): `kind` of an output, `comparators` that call the script between the
samples, their delay, and the signal `t(<symbol>)`.

```jsonc
"controller": {
  "inputs": [ { "name": "t_j", "signal": "t(Q1)" } ],       // °C, needs a library part and junction_over_time
  "outputs": [
    { "name": "duty", "gates": ["Q1", "Q2"] },                // no kind: duty cycle
    { "name": "f", "kind": { "type": "frequency", "min": 1e5, "max": 2.5e5 }, "gates": ["Q1", "Q2"] },  // Hz
    { "name": "ph", "kind": { "type": "phase", "min": 0, "max": 0.25 }, "gates": ["Q3", "Q4"] },  // periods
    { "name": "on", "kind": { "type": "state" }, "gates": ["Q1", "Q2"] },   // 1 on, 0 off
    { "name": "i_max", "kind": { "type": "level" }, "gates": [] } ],        // threshold, unit of the signal
  "comparators": [
    { "name": "upper", "signal": "i(L1)", "level": "i_max",   // name of a level, or a number
      "slope": -1e5,                                          // per s from each sample on; absent: 0
      "edge": "rising" } ],                                   // or "falling", "both"
  "t_comparator": 5e-8 }                                      // s until the result acts; absent: 0
```

A phase shift is added to the drawn phase, at a thyristor to the drawn firing angle: Δα/2π.

**Thyristor** (jouleon/jouleon#426), pins `anode` and `cathode`; library parts: `find_thyristor` of
`jouleon-library`.

```jsonc
{ "kind": "thyristor", "params": {
    "r_on": 0.006, "r_off": 1e6, "v_t0": 0.85,                // Ω, Ω, V
    "t_q": 1.5e-4,                                            // s; 0: no check of the turn-off time
    "firing": { "f_line": 50, "natural": 0,                   // Hz; rad, natural commutation point
                "alpha": 0.785, "width": 2.09,                // rad, firing angle and pulse width
                "follows": "T1" } } }                         // f_line, alpha and width of T1; absent: its own
```

**Frequency response** (jouleon/jouleon#427): `study.analysis.frequency_response`.

```jsonc
"frequency_response": { "f_min": 100, "f_max": 1e5, "points": 100,   // Hz
  "quantity": <one of> }
{ "type": "response", "input": <signal>, "outputs": ["v(out)", "i(L1)"] }
{ "type": "input_impedance", "source": "V1" }
{ "type": "output_impedance", "at": "v(out)" }
{ "type": "loop_gain", "output": "duty", "amplitude": 0.002, "t_settle": 1e-3 } // unit of the output, s
// <signal>
{ "type": "source", "symbol": "V1" }
{ "type": "duty", "gates": ["Q1", "Q2"],                     // also "phase"
  "sampling": "natural" }                                    // absent: "natural"; or "period_start"
{ "type": "frequency", "gates": ["Q1", "Q2"] }
```

## Version 20

Version 20 is version 19 plus non-linear inductors and capacitors, a thermal network in the schematic,
junction temperatures over time and the load profile of an own circuit.
Everything in it is optional. A file of version 1 to 19 that has one of these inputs is `IoError::Invalid`
("… added in version 20; set format_version to 20 to keep it"). Migration of a version-19 file: nothing but
the version.

**Inductor that saturates, capacitor that depends on the voltage** (jouleon/jouleon#423, #424): `saturation` in
the `params` of an inductor symbol, `bias` in those of a capacitor. The drawn `l` or `c` stays the nominal
value; the simulation follows the characteristic.

```jsonc
{ "kind": "inductor", "params": { "l": 1e-5, "i0": 0, "saturation": <one of> } }
{ "type": "soft_knee", "i_sat": 20, "drop": 0.2, "l_min": 2e-6 }   // data sheet: A, 1, H
{ "type": "incremental", "i": [0, 10, 20], "l": [1e-5, 9e-6, 7e-6] } // dψ/di in H over A
{ "type": "apparent", "i": [5, 10, 20], "l": [1e-5, 9.8e-6, 9e-6] }  // ψ/i in H, e.g. of the 2D field
{ "type": "flux", "i": [0, 10, 20], "psi": [0, 1e-4, 1.8e-4] }       // Wb over A
{ "type": "core", "turns": 20, "i_max": 50,                          // core, turns and gap
  "path": { "a_e": 1e-4, "l_e": 0.06, "mu_r": 2000, "l_g": 5e-4, "fringing_window": null }, // m², m, 1, m, m
  "bias": { … } }                                                    // permeability over the field strength

{ "kind": "capacitor", "params": { "c": 2.2e-5, "v0": 0, "bias": <one of> } }
{ "type": "derating", "v": [0, 6, 12, 25], "ratio": [1, 0.8, 0.5, 0.2] } // C(V)/c over V
{ "type": "incremental", "v": [0, 400], "c": [2e-9, 1e-10] }             // dq/dv in F
{ "type": "charge", "v": [0, 10], "q": [0, 1e-4] }                       // C over V
```

**Thermal network in the schematic** (jouleon/jouleon#422): six symbol kinds on nets of their own. A
semiconductor without `device_heat` keeps its entry in `thermal`.

```jsonc
{ "kind": "thermal_resistor",  "params": { "r_th": 0.5 } }     // K/W
{ "kind": "thermal_capacitor", "params": { "c_th": 200 } }     // J/K
{ "kind": "heat_source",       "params": { "p": 5 } }          // W
{ "kind": "fixed_temperature", "params": { "t": 60 } }         // °C
{ "kind": "thermal_ambient" }                                  // thermal.t_ambient
{ "kind": "device_heat", "params": { "device": "Q1", "at": "case" } }  // or "junction"
```

Since v3.17.4 `heat_source` and `thermal_capacitor` have a second pin `ref`, two grid steps below the part
(before rotation), that closes the circuit. The keys are the same: an open `ref` counts as connected to
ambient, so older files give the same result, with a warning, unless a thermal wire or pin already lies on the
place of the new pin. A heat source takes its heat from the net at
`ref`; the `ref` of a heat capacity belongs to ambient or a fixed temperature. A network without
`device_heat` runs alone or next to a circuit; if no part comes from the library, a transient gives its
temperatures over time also without `junction_over_time`, of which only `start` counts then.

**Junction temperatures over time** (jouleon/jouleon#421): `study.analysis.junction_over_time` of a transient.

```jsonc
"junction_over_time": {
  "start": { "type": "ambient" },          // default; or "steady_state"; or "temperature" with "t" in °C
  "update_interval": 1e-4,                 // s; absent: one period of the highest switching frequency
  "c_sink": 200 }                          // J/K, shared heat sink of the thermal setup; absent: 0
```

**Load profile of an own circuit** (jouleon/jouleon#421): `load_profile.circuit_channels`, the parameters of
symbols in the columns after `channels`. Of the project parameters only `ambient_temperature` is allowed.

```jsonc
"load_profile": {
  "channels": ["ambient_temperature"],
  "circuit_channels": [ { "symbol": "Iload", "parameter": "value" } ],
  "time": [0, 10, 20], "values": [[25, 50], [25, 10], [25, 10]] }   // s; °C, A
```

## Version 19

Version 19 is version 18 plus `circuit` at a source of the estimate of the radiated emission, optional: the
calculation takes the current from the schematic instead of `current`. Both together are an error. A file
of version 1 to 18 that has it is `IoError::Invalid` ("… added in version 19; set format_version to 19 to
keep it"). Migration of a version-18 file: nothing but the version. The calculated currents are not stored.

```jsonc
"sources": [
  { "name": "DC input", "type": "cable", "length": 1.5,           // far_end: absent or "low"
    "circuit": { "from": "supply_cable" } },                      // between artificial network and converter
  { "name": "Commutation loop", "type": "loop", "area": 1e-4,
    "circuit": { "from": "element", "element": "C2" } } ]         // current of this part
```

## Version 18

Version 18 is version 17 plus the inputs of the estimate of the radiated emission
([`src/emc/radiated.rs`](src/emc/radiated.rs)), optional. A file of version 1 to 17 that has them is
`IoError::Invalid` ("… added in version 18; set format_version to 18 to keep it"). Migration of a
version-17 file: nothing but the version.

```jsonc
"analysis": {
  "emc": {
    …,
    "radiated": {
      "sources": [                      // cables and loops, each calculated for itself
        { "name": "DC input", "type": "cable", "length": 1.5,         // m
          "height": 0.05,               // optional: m above the floor or the plane
          "route": "horizontal",        // optional: "horizontal" | "down"; absent: both are calculated
          "far_end": "low",             // optional: "low" | "open" | "matched"; absent: all
          "current": {                  // optional: total common-mode current (RMS)
            "detector": "peak",         // "peak" (default) | "quasi_peak" | "average"
            "f": [30e6, 100e6], "level": [30, 20] } },                // Hz, dBµA
        { "name": "Bus bar", "type": "loop", "area": 1e-3 } ],        // m²; optional "height" in m
      "setups": [ { "distance": 1, "site": "bench" },                 // m; default: these three
                  { "distance": 3, "site": "test_site" }, { "distance": 10, "site": "test_site" } ],
      "limits": ["un-r10-component-1m"],                              // ids of jouleon-library
      "own_limits": [ { "id": "own-x", "name": "x", "setup": { … },   // corners in Hz and dBµV/m
                        "quasi_peak": { "points": [ { "f": 30e6, "level": 40 }, … ] } } ] }
  }
}
```

## Version 17

Version 17 is version 16 plus the inputs of the EMC filter design, all optional. A file of version 1 to
16 that has one of them is `IoError::Invalid` ("… added in version 17; set format_version to 17 to keep
it"). Migration of a version-16 file: nothing but the version.

```jsonc
// Schematic: a new symbol kind with the pins a1, b1 (line 1), a2, b2 (line 2); the dots are at a1, a2
{ "name": "L1", "kind": "cm_choke",
  "params": { "l_m": 1.99e-3, "l_leak": 1e-5, "r": 0.005,      // H, H per winding, Ω per winding
              "permeability": [ { "f": 1e4, "mu_re": 5000, "mu_im": 50 }, … ],   // optional: Hz, 1, 1
              "core": { "turns": 10, "a_e": 5e-5, "b_sat": 0.38 } },             // optional: 1, m², T
  "position": { "x": 0, "y": 0 } }
// and two more parasitics, which act in the EMC analysis only
//   inductor: "r_par" (Ω, parallel loss resistance), cm_choke: "c_par" (F, each winding),
//   transformer: "c_winding" (F, winding 1 to every other winding)
"analysis": {
  …,
  "passives": [                         // losses of passive parts, one entry per symbol
    { "symbol": "L1", "type": "choke", "r_th": 10,              // K/W to the ambient
      "winding": { "r_dc_20": 0.005, … } },                     // optional, as in study.inductor
    { "symbol": "L2", "type": "inductor", "v_e": 5e-6, "a_e": 1e-4, "turns": 10, "core": { … },
      "winding": { … }, "thermal": { "r_th": 5 } },             // as study.inductor
    { "symbol": "C1", "type": "capacitor", "esr": 0.01, "r_th": 30 } ],          // Ω, K/W
  "emc": {
    …,
    "edges": { …,                       // "device" may now be absent (a circuit with IGBTs only)
      "igbt": { … }, "igbts": [ { "element": "Q1", "device": { … } } ],   // DetailedIgbt records
      "r_th": 1.5 },                    // K/W, junction to ambient: t_j follows from the losses
    "filter": {
      "converter": ["line_1", "line_2"],        // nets on the converter side
      "parts": [],                              // names; empty: all parts between LISN and converter
      "terminations": { "source_cm": { "r": 50, "l": 0, "c": null }, … },        // default 50 Ω
      "supply": { … } }                         // impedance of the supply, default 0 Ω
  }
}
```

## Version 16

Version 16 is version 15 plus the inputs of the EMC analysis (conducted emission,
[`src/emc/`](src/emc/mod.rs)), all optional. A file of version 1 to 15 that has one of them is
`IoError::Invalid` ("… added in version 16; set format_version to 16 to keep it"). Migration of a
version-15 file: nothing but the version.

```jsonc
// Schematic: a new symbol kind with the pins supply_1, supply_2, out_1, out_2, pe
{ "name": "LISN1", "kind": "lisn",
  "params": { "l": 5e-5, "c_supply": 1e-6, "c_couple": 1e-7,   // H, F, F
              "r_measure": 50, "r_bleed": 1e6 },               // Ω, Ω
  "position": { "x": 0, "y": 0 } }
// and parasitics of a part; they act in the EMC analysis only
{ "name": "C1", "kind": "capacitor", …, "parasitics": { "esr": 0.005, "esl": 2e-8 } }   // Ω, H
//   inductor: "c_par" (F, winding), switch, diode, MOSFET, IGBT: "c_case" (F, to the heat sink)
"analysis": {
  …,
  "emc": {
    "limits": ["cispr11-group1-class-a"],   // ids of jouleon_library::builtin_emission_limits
    "own_limits": [                         // EmissionLimit records, corners in Hz and dBµV
      { "id": "own-x", "name": "X",
        "quasi_peak": { "points": [ { "f": 1.5e5, "level": 66 }, … ] },
        "average": { "points": [ … ] },     // at least one of the two
        "network_l": 5e-6,                  // optional, H; also "note" and "source"
        "note": "" } ],
    "edges": {                              // absent: ideal switches
      "t_dead": 0, "t_j": 25, "l_stray": 1e-8,          // s, °C, H
      "drive": { … }, "device": { … }, "devices": [ … ] // as in the detail window
    },
    "settle_periods": 2                     // count, 1 to 50, default 2
  }
}
```

## Version 15

Version 15 is version 14 plus two optional inputs. A file of version 1 to 14 that has one of them
is `IoError::Invalid` ("… added in version 15; set format_version to 15 to keep it").

```jsonc
"study": {
  "type": "boost",                    // also half_bridge, full_bridge, push_pull (buck: version 5)
  "inductor": { "l": 0.000424, "v_e": 0.00016, "a_e": 0.0008, "turns": 50, … }
},
"simulation": {
  "mode": "analytic",
  "c_out": 7.5e-6,                    // F
  "esr": 0.005                        // Ω, ≥ 0, constant over frequency and temperature
}
```

- `study.inductor` has the keys of the buck inductor (versions 5, 6, 8 and 12), `design`
  included. The losses are those of the operating point's current (analytic) or of the simulated
  current (switching, shooting) and count in the total loss, the efficiency and the load profile.
  The inductance follows from `i_ripple`, so these four topologies need `i_ripple` > 0 with an
  inductor (the buck also takes 0).
- `simulation.esr` is the series resistance of the output capacitor of the buck, half bridge,
  boost, full bridge, flyback and push-pull. Its loss ESR·I_rms² counts in the total loss and the
  efficiency in every mode, its voltage in the output ripple. The simulated circuit and the
  stored template schematic have no ESR, and a load profile does not include the loss.
- **Migration v14 → v15:** nothing but the version.

Example file of version 14: `tests/data/v14_boost.jouleon`.

## Version 14 (Jouleon 3.6)

Version 14 is version 13 plus the optional `controller` object in the `analysis` of an own-circuit
study, `src/controller.rs`. A file of version 1 to 13 that has one is `IoError::Invalid`
("… added in version 14; set format_version to 14 to keep it").

```jsonc
"analysis": {
  "mode": "transient", "t_stop": 0.004, "h_max": 2.5e-7, "dc_start": false,
  "controller": {
    "enabled": true,                  // default true; false: open loop
    "t_sample": 5e-6,                 // s, optional: default the PWM period of the first gate
    "t_offset": 0.0,                  // s, default 0: time of the first sample
    "t_delay": 5e-6,                  // s, optional: default one sampling period
    "inputs":  [ { "name": "v_out", "signal": "v(out)" },     // V; also v(a, b)
                 { "name": "i_l", "signal": "i(L1)" } ],      // A
    "outputs": [ { "name": "duty", "gates": ["S1", "S2"], "initial": 0.0 } ],
    "parameters": [ { "name": "v_ref", "value": 12.0 } ],
    "script": [ "fn control(m, p) {", "    …", "}" ]        // Rhai, one entry per line
  }
}
```

- The script's interface and limits are in the module documentation of `src/controller.rs`; timing
  (sample, delay, duty register) in `jouleon_core::circuit::control`.
- `script` is read as one text too. It is written as lines so that a Git diff shows the changed
  lines; the semantic merge treats the whole array as one value.
- The script is checked when the circuit runs, not when the file opens: a project with an
  unfinished script can be stored.
- **Migration v13 → v14:** nothing but the version.

## Version 13 (Jouleon 2.11)

Version 13 is version 12 plus the optional top-level `sweep` section (milestone v2.11.0, #286),
`src/sweep.rs`. A file of version 1 to 12 that has a top-level `sweep` is `IoError::Invalid`
("… added in version 13; set format_version to 13 to keep it").

```jsonc
"sweep": {
  "axes": [                                   // 1 to 3, row-major grid (last axis fastest)
    { "target": { "project": "load_current" },                  // ProjectParameter, its unit
      "range": { "values": [10.0, 15.0, 20.0] } },              // explicit, run in this order
    { "target": { "circuit": { "symbol": "R1", "parameter": "r" } },  // own circuit, SI unit
      "range": { "grid": { "lower": 1.0, "upper": 10.0, "points": 5, "spacing": "log" } } }
  ],
  "outputs": ["total_loss", "t_j:high_side"]  // optional display selection
}
```

- `sweep_project` evaluates every point (template study as `evaluate_document`, own circuit as
  `simulate_circuit_project`) and records the outputs `total_loss` (W), `efficiency` (1),
  `p_out` (W, templates), `p_sources` (W, own circuit), `t_j_max`, `t_sink` (°C),
  `loss:<device>` (W), `t_j:<device>` (°C) and, with optimizer settings, `objective`,
  `constraint:t_j_max` (K), `constraint:b_peak_max` (T).
- `jouleon_io::sweep` (optimizer grid) and `sweep_circuit_project` are wrappers of it; their
  results are unchanged bit for bit (`tests/sweep.rs`, `tests/v10.rs`).
- **Migration v12 → v13:** an own-circuit `study.sweep` `{symbol, parameter, values}` becomes
  `sweep` with one `values` axis of target `circuit` (`tests/data/v12_circuit_sweep.jouleon`).
  `Study::Circuit` has no `sweep` field any more; `circuit_sweep_of` gives the one-axis view.

## Version 12 (Jouleon 2.10)

Version 12 is version 11 plus magnetics and lifetime keys (milestone v2.10.0, #282–#284). All
new keys are optional; a file of version 1 to 11 that uses one is `IoError::Invalid` ("… added
in version 12; set format_version to 12 to keep it"). Field list:
[`docs/project-format.md`](https://github.com/jouleon/jouleon/blob/main/docs/project-format.md#version-12-additions-jouleon-210).

```jsonc
"transformer": {                  // optional top-level section (src/transformer.rs)
  "core": "example-ee-core", "material": "example-ferrite",
  "gap": 0.0, "fringing": false,  // m
  "windings": [ { "turns": 8, "conductor": { "type": "round", "d": 1e-3 },
                  "rho_20": 1.72e-8, "alpha_t": 0.00393, "current_ratio": 1.0 }, … ],
  "sections": [ { "winding": 0, "turns": 8, "layers": 1, "insulation": 1e-4 }, … ],
  "excitation": { "type": "rectangular", "f": 1e5, "v": 48.0, "i": 5.0, "duty": 0.8 },
  "overrides": { "ac_factor": [null, …], "l_leak": null },
  "t_ambient": 40.0,              // optional, °C (default: thermal.t_ambient)
  "steinmetz_t": { "ct0": 2.0, "ct1": 0.02, "ct2": 1e-4 }   // optional
},
"load_profile": { …, "rainflow_hysteresis": 2.0,            // K, optional
                  "lifetime": { "model": "lesit", "a": 302500.0, "alpha": -5.039, "e_a": 9.89e-20 } },
"study": { "type": "buck", "inductor": {
  "core": { "type": "steinmetz", …, "steinmetz_t": { … } },  // optional
  "design": { …, "mu_bias": { "type": "rolloff", "h_half": 8000.0, "exponent": 2.0 },
              "steinmetz_t": { … } },                      // optional
  "thermal": { …, "c_th": 5.0 } } }                         // J/K, optional
```

- `transformer` maps to `jouleon_core::losses::TransformerDesign`; `evaluate_transformer`
  evaluates it. `example_transformer()` is the app's starting point.
- `load_profile.rainflow_hysteresis` is the rainflow hysteresis gate in K
  (`MissionOptions::rainflow_hysteresis`); `load_profile.lifetime` a
  `jouleon_core::mission::LifetimeModel` (`lesit` or `bayerer`, SI units). `evaluate_mission`
  then fills `MissionEvaluation.lifetime` (one entry per semiconductor).
- With a filter inductor the mission attaches it as an extra device `"inductor"`
  (`INDUCTOR_DEVICE`): a one-node RC model with `thermal.r_th` and `thermal.c_th` (0 or absent:
  quasi-static) referenced to the ambient or the shared heat sink.

Test files: `tests/transformer_project.rs` and the unit tests in `src/transformer.rs`,
`src/mission.rs`; the stored files of versions 1 to 11 are written back as version 12.

### Migration v11 → v12

Nothing but the version.

## Version 11 (Jouleon 2.3)

Version 11 is version 10 plus seven template studies and an optional stored schematic on
every template study (V23-INT-01). Field list and conventions:
[`docs/project-format.md`](https://github.com/jouleon/jouleon/blob/main/docs/project-format.md#version-11-additions-jouleon-23); the
authoritative field set is the template registry (`src/registry.rs`).

```jsonc
"study": {
  "type": "dab",                  // or boost, full_bridge, flyback, push_pull, cllc,
                                  // bidirectional_cll
  "operating_point": {            // jouleon_core::topology::DabOperatingPoint, SI units
    "v_in": 800.0, "v_out": 400.0, "n": 2.0, "l_s": 6e-5,
    "phase_shift": 0.5235987755982989, "f_sw": 100000.0
  },
  "primary": ["primary_a_upper", …],    // part roles: ids of `parts`, registry order
  "secondary": ["secondary_a_upper", …],
  "schematic": { "symbols": [ … ], "wires": [ … ], "junctions": [ … ] }
                                  // optional on every template study (buck, half_bridge
                                  // and b6 too): the stored schematic, data only
}
```

- `validate` checks the new studies through the registry: every required operating-point
  field is a finite number, every role has its number of ids, every id resolves, no id is used
  twice. A stored schematic's symbol `part` must resolve and be used once (as in version 10).
- The stored schematic of every template (buck, half bridge and B6 since V23-IO-01, the new
  ones with their topology) is laid out by `schematic::templates`: fixed hand-placed layouts whose symbol values are those
  of the core's mode-3 template circuit at 25 °C; MOSFET / IGBT symbols reference the study's
  parts in `part`. It is derived data: `Project::refresh_template_schematic` rewrites it when
  the operating point, the parts or `simulation.c_out` / `f_out` change (the FFI creates it with
  a new project, the app calls the refresh after every edit), and `Project::to_circuit_project`
  makes the own-circuit project of "edit as own circuit". The example projects are written in
  version 11 with it.
- `evaluate` calculates every new study in all three simulation modes (the registry has
  `implemented: true` for all ten templates): mode 1 through `jouleon_core::topology::<x>_losses`
  (the resonant studies as first-harmonic approximation), modes 2 and 3 through
  `jouleon_core::circuit::templates::<X>Template`. `simulation.c_out` is required in modes 2/3
  for boost and flyback and optional (nominal value of the core) for the full bridge and
  push-pull; DAB, CLLC and the bidirectional CLL need none. Every new study takes a per-device or a
  shared-heat-sink thermal setup in mode 1; the switching and shooting modes need `per_device` (the core couples each device through its own R_th,ja).
- Operating-point fields beyond the registry table: `full_bridge.operating_point.c_oss` (F,
  optional, default 0, written only when not 0; not a registry parameter, so the generic forms
  do not show it) and `cllc` / `bidirectional_cll` `operating_point.direction` (`"forward"`
  default, omitted when written, or `"reverse"`; an enum parameter of the registry,
  `template_choice` / `set_template_choice`).
- New `ProjectParameter`s: `phase_shift`, `turns_ratio`, `series_inductance`,
  `magnetizing_inductance`, `resonant_capacitance`; `set_parameter` maps them (and the
  existing ones) for the new studies through `TemplateParameter::parameter`.

Test files: `tests/data/v11_dab.jouleon`, `tests/data/v11_buck_schematic.jouleon`
(`tests/v11.rs`: byte-stable round trip, rejection in version 10, validation, parameters);
evaluation and schematics of the templates: `tests/boost.rs`, `dab.rs`, `full_bridge.rs`,
`flyback_push_pull.rs`, `resonant.rs`, `template_schematic.rs`, `transformer.rs`. Example
projects in format 11 with a stored schematic: `examples/projects/` (one per template).

### Migration v10 → v11

Nothing but the version. A file of version 1 to 10 with a new study type or a
`study.schematic` on a template study is `IoError::Invalid` ("… added in version 11; set
format_version to 11 to keep it").

## Version 10 (Jouleon 2.2)

Version 10 is version 9 plus library parts, a thermal model and a sweep for the `circuit`
study. Every addition is optional; a version-9 circuit file means the same in version 10.

```jsonc
"study": {
  "type": "circuit",
  "schematic": {
    "symbols": [
      { "kind": "mosfet", "name": "HS", …,
        "part": "HS" }        // optional: id of an entry of `parts` (a PartRef); the part's
                              // on-state, switching and thermal model replace the symbol's
                              // on-state values. Diode, MOSFET and IGBT symbols only; one
                              // symbol per part.
    ], …
  },
  "analysis": { … },
  "junction_temperature": 100.0,  // optional, °C: every part at this fixed T_j; absent: the
                                  // electro-thermal coupling through `thermal`
  "sweep": {                      // optional
    "symbol": "RL",               // symbol name; "" for a project-level parameter
    "parameter": "r",             // a key of `schematic::symbol_parameters`, or
                                  // "t_ambient" / "t_j" (°C) with symbol ""
    "values": [0.5, 1.0, 2.0]     // SI unit of the parameter, 1 to 200 finite values
  }
}
```

- `parts` and `thermal` are now used by the circuit study: every part referenced by a symbol
  needs a `thermal.devices` entry (R_th case–ambient or case–sink, as for the templates).
  `simulate_circuit_project` runs the circuit at the junction temperatures of the fixed point
  T_j = T_a + Z·P(T_j) (`jouleon_core::circuit::electro_thermal`, tolerance 1 mK, at most 200
  iterations) and returns per device conduction, switching and reverse-recovery loss and T_j.
  An IGBT part adds its antiparallel diode as a second device `<name>.diode` on the same case.
- `sweep_circuit_project` runs the study once per sweep value; a failed point carries its
  error and does not stop the others.
- `validate` checks: `junction_temperature` finite, the sweep's shape, every `part` names an
  existing entry of `parts`, no part used by two symbols.

Test file: `tests/data/v9_circuit_rc.jouleon` still opens (migration test in `tests/v9.rs`);
version-10 cases (library MOSFET against a bisection fixed point, IGBT with its diode, shared
heat sink, sweeps, round trip) are in `tests/v10.rs`.

### Migration v9 → v10

Nothing but the version. A file of version 1 to 9 that uses a version-10 key (`part`,
`junction_temperature`, `sweep`) is `IoError::Invalid` ("… added in version 10; set
format_version to 10 to keep it").

## Version 9 (Jouleon 2.1)

Version 9 is version 8 plus one new study type, `circuit`: an own circuit drawn in the
schematic editor, simulated as drawn (`jouleon_io::Study::Circuit`).

```jsonc
"study": {
  "type": "circuit",
  "schematic": {            // the data of a *.jsch.json file (schematic format version 1)
    "title": "…",           // without its own format_version
    "symbols": [ … ], "wires": [ … ], "junctions": [ … ]
  },
  "analysis": {             // optional, default: transient 1 ms, h_max 1 µs
    "mode": "transient" | "periodic_shooting" | "periodic_brute_force",
    "t_stop": 0.001,        // s, > 0 (transient end time)
    "h_max": 1e-6,          // s, > 0 (largest step)
    "period": 1e-5,         // optional, s, > 0: required by the periodic modes; transient:
                            // the element powers are averaged over the last period
    "dc_start": false       // transient from the DC operating point
  }
}
```

- `parts`, `thermal` and `simulation` stay required keys and are kept, but the circuit study
  does not use them (`parts` is usually empty). The template evaluations (`evaluate*`,
  `evaluate_mission`, `optimize`, `set_parameter`) return `IoError::Unsupported` /
  `IoError::Invalid` for it.
- `simulate_schematic(schematic, analysis, observer)` runs it: `Schematic::to_circuit`, then
  the core's switching transient or periodic steady state, and the average absorbed power per
  element over the window (the core's exact v·i integral). The schematic editor's own run
  (`jouleon-ffi` `schematic_simulate`) uses the same function.
- A change of the schematic format needs a project version bump as well, since the project
  embeds its data without a version of its own.

Test file: `tests/data/v9_circuit_rc.jouleon` (RC step, checked against the closed-form
energies in `tests/v9.rs`).

### Migration v8 → v9

Nothing but the version: a version-8 file is read unchanged and written back differing only in
`format_version`. A `circuit` study in a file of version 1 to 8 is `IoError::Invalid`.

## Version 8 (Jouleon 2.0)

Version 8 is version 7 plus three optional, additive elements (V20-IO-02). Each is written only
when present; the keys come after `simulation` and before `components`.

1. **`load_profile`** (simulation mode 4, `jouleon_io::ProjectLoadProfile`):

   ```jsonc
   "load_profile": {
     "channels": ["load_current", "ambient_temperature"],   // ProjectParameter names
     "time": [0.0, 60.0, 120.0],                              // s, strictly increasing, ≥ 2
     "values": [[20.0, 40.0], [10.0, 40.0], [25.0, 45.0]],    // one row per time, SI units
     "interpolation": "step" | "linear",                      // default step
     "repeat": 1,                                             // ≥ 1, default 1
     "h_max": 0.5,           // optional, s (core default 0.1 s)
     "c_sink": 150.0,        // optional, J/K, shared heat sink capacity (default 0)
     "record_every": 2       // optional, ≥ 1
   }
   ```

   Channels are `ProjectParameter`s (`load_current` A, `switching_frequency` Hz,
   `input_voltage` V, `output_voltage` V, `ripple_current` A, `modulation_index` 1,
   `power_factor` 1, `ambient_temperature` °C, `inductance` H, `sink_resistance` K/W, `turns`
   1, `air_gap` m), each at most once. `ambient_temperature` as a channel makes the ambient
   follow the profile. CSV import/export: `parse_load_profile_csv` / `load_profile_csv`
   (`time [s];load_current [A];…`, `;`-separated, SI unit in brackets required, errors with
   line and column). `evaluate_mission` maps it to `jouleon_core::mission::simulate_mission`
   (loss function = the mode-1 loss formulas at the step's operating point and junction
   temperatures; per-device paths as Cauer ladder + massless case node, a shared heat sink as
   `ThermalTransient::shared_heatsink` with `c_sink`).
2. **`optimizer`** (`jouleon_io::OptimizerSettings`):

   ```jsonc
   "optimizer": {
     "parameters": [ { "parameter": "switching_frequency", "lower": 16000.0, "upper": 200000.0,
                       "initial": 50000.0 /* optional */ } ],
     "objective": "total_loss" | "efficiency" | "max_junction_temperature",
     "constraints": { "t_j_max": 125.0 /* °C */, "b_peak_max": 0.3 /* T */ },  // optional
     "method": "brent" | "golden_section",   // optional
     "x_tol": 1e-6, "max_evaluations": 1000, "penalty_weight": 100.0          // optional
   }
   ```

   `optimize` / `sweep` map it to `jouleon_core::optimize` (`turns` is an integer parameter,
   enumerated). Each point is a copy of the project with the values set by `set_parameter` and
   evaluated like `evaluate_document`. `b_peak_max` needs `study.inductor.design`.
3. **`study.inductor.design`** (`jouleon_io::InductorDesign`): magnetics design inputs —
   `core` (library core id, `jouleon_library::find_magnetic_core`), `gap` (m), `fringing`,
   `conductor` (`jouleon_core::losses::Conductor`: `round` d/d_outer, `foil`
   thickness/width/insulation, `litz` strands/d_strand/d_outer, all m), optional `layers`,
   `porosity`, `rho_20` (Ω·m), `mu_r`, `b_sat` (`[{ "t": °C, "b_sat": T }]`, required for an
   inline Steinmetz material). Turns, material and α_T come from the inductor.
   `evaluate_magnetics_design` / `propose_magnetics_design` call the core designer; the mode-1
   loss balance keeps using the stored `v_e`, `a_e`, `turns` and `winding`.

`set_parameter` / `with_parameter` (`ProjectParameter`) is the single parameter → field
mapping used by the app's sweep (`jouleon-ffi`), the optimizer and the load profiles.

Golden file: `tests/golden/v8.jouleon` (the v7 golden file plus a load profile and optimizer
settings). Examples: `examples/projects/buck-drive-cycle.jouleon` (mode 4, 10-min drive
cycle), `buck-optimizer.jouleon`, `buck-inductor-design.jouleon`.

### Migration v7 → v8

Nothing but the version: a version-7 file is read unchanged and written back differing only in
`format_version`. The three new elements in a file of version 1 to 7 are `IoError::Invalid`
(an older reader ignored them; keeping them would change the file's meaning).

## Version 7 (the 1.x format)

Version 7 is version 6 plus an optional top-level `components` section, written as the last
key and only when it is not empty (V1-IO-01):

```jsonc
"components": {
  "parts": [ { "id": "example-user-si-100v", ..., "source": { "kind": "example", ... } } ],
  "igbts": [ ... ]
}
```

- The section is a `jouleon_library::Library`: the record lists of a library file of
  library format version 2 (`COMPONENTS_LIBRARY_VERSION`), the same records the datasheet
  import stores in `user_library.json`. It is read with `jouleon_library::read_library` at
  that version (provenance rules, IGBT ranges, unique ids) plus two checks of
  `validate_components`: finite MOSFET numbers and **no id of a built-in example part**
  (`IoError::Invalid`). The part number of a real built-in part is allowed (since 4.3.1; no
  change of the format): the library may get a part that a stored project already has as its own
  record. Both lists are optional on read.
- Lookup of `parts[].library_id`: project components first, then the built-in library
  (`resolve_component`). Magnetic materials stay built-in only.
- `ProjectDocument { project, components }` is the whole file (`from_json`, `to_json`,
  `validate`, `resolve_component`, `resolve_parts`); `evaluate_document*` evaluate with the
  components. `Project` keeps its fields (additive API): `Project::from_json` reads a v7 file
  without components and returns `IoError::Unsupported` for one with components (they would
  be lost on save); `Project::to_json` writes v7 without the section.
- A `components` key in a file of version 1 to 6 is `IoError::Invalid` (an old reader ignored
  it, so keeping it would change the file's meaning; dropping it would lose records).
- `IoError::is_newer_version()` tells a file of a newer Jouleon apart from an unsupported old
  one.

Golden files of every version: `tests/golden/v1.jouleon` … `v7.jouleon`, tested in
`tests/golden.rs` (load, migrate, evaluate against the reference case
`topology/buck-48v-12v-20a-si`, byte-stable v7 round trip, embedded part = built-in part).
Example: `examples/projects/user-component.jouleon`.

### Migration v6 → v7

Nothing but the version: the project keys are unchanged and the components are empty. Written
back, a v6 file differs only in the version number.

## Version 6

Version 6 is version 5 with three additive changes (BETA-AI-01):

1. **Ripple from the inductance.** The buck `operating_point` (`jouleon_io::BuckPoint`) takes
   the output inductance `l` in H as an alternative to `i_ripple` in A; at least one is given.
   `BuckPoint::operating_point` maps it with the core's
   `BuckOperatingPoint::from_ripple_or_inductance` (ΔI = (V_in − V_out)·D/(L·f_sw), CCM).
   With both, they must agree within `RIPPLE_INDUCTANCE_REL_TOL` (1e-3 relative), otherwise
   evaluation fails (`IoError::Calculation`). Only the given keys are written.
2. **Steinmetz fit range.** An inline core `{ "type": "steinmetz", k, alpha, beta }` may carry
   `fit_range` (`jouleon_core::losses::SteinmetzFitRange`: `f_min`, `f_max` in Hz,
   `b_peak_min`, `b_peak_max` in T, `t_min`, `t_max` in °C, each optional). A library
   material uses the range stored in `jouleon-library` (`MagneticMaterial::core_fit_range`,
   f and B̂ bounds; the library states one curve temperature, so no temperature bound).
3. **Warnings in the result** (not in the file): `ProjectResult::warnings` and
   `InductorResult::warnings` hold the core's `LossWarning`s (`OutsideSteinmetzFitRange`,
   `BuckDiscontinuousConduction`); display text from `jouleon_io::loss_warning_message`.

```jsonc
"operating_point": { "v_in": 48.0, "v_out": 12.0, "i_out": 20.0, "l": 1.5e-05, "f_sw": 200000.0 },
"inductor": { ..., "core": { "type": "steinmetz", "k": 1.5, "alpha": 1.4, "beta": 2.5,
  "fit_range": { "f_min": 20000.0, "f_max": 500000.0, "b_peak_min": 0.05, "b_peak_max": 0.3 } } }
```

`inductor.l` of version 5 stays informational and is not used; the ripple comes from
`operating_point` (`i_ripple` or `l`).

Evaluation changes with version 6:

- Analytic buck: the total is the core's `BuckLosses::total_with_inductor` (`LossTotal`) with
  the model warnings (`BuckOperatingPoint::model_warnings`) and the inductor's fit-range
  warnings (`BuckOperatingPoint::inductor_fit_warnings` at the winding temperature).
- Switching / shooting buck: the inductor losses come from the **simulated inductor current**
  of the same run, `PeriodicResult::inductor_losses_coupled("L", params, r_th, t_ambient,
  fit_range)` (iGSE of the simulated flux, winding loss of its spectrum), summed with
  `LossTotal::new`. Version 5 used the analytic model of the operating point here; in CCM
  both agree within about 1 %.

Example file: `tests/data/v6_buck_inductance_fit_range.jouleon` (ripple from L, fit-range
warning on B̂).

### Migration v5 → v6

Every v5 key keeps its meaning, so a v5 file is read with the v6 types; the only check is that
a v5 buck point has `i_ripple` and no `l` (`IoError::Invalid` otherwise). Written back, a v5
file differs only in the version number (test `stored_v5_files_open_and_round_trip_losslessly`).

## Version 5

Version 5 is version 4 with two changes:

1. **`simulation` belongs to the project.** The section is unchanged (see version 4) and is
   still written as the last key, but in code it is the field `Project::simulation`:
   `Project::from_json` / `to_json` are the lossless round trip of the whole file and
   `jouleon_io::evaluate(&project)` runs the project's own mode. `ProjectFile { project,
   simulation }` stays as the format-4 split view for older callers (`From` conversions both
   ways; in that view `project.simulation` is ignored, `ProjectFile::to_json` and
   `evaluate_file` use `simulation`).
2. **Optional buck inductor** in `study.inductor` (buck study only, from version 15 on every topology with a filter inductor):

```jsonc
"study": {
  "type": "buck",
  "operating_point": { "v_in": 48.0, "v_out": 12.0, "i_out": 20.0, "i_ripple": 4.0, "f_sw": 200000.0 },
  "high_side": "high_side",
  "low_side": "low_side",
  "inductor": {                        // optional; absent = ideal inductor, not in the loss balance
    "l": 1.125e-05,                    // H, optional, informational (see below)
    "v_e": 3e-06,                      // m³, effective core volume
    "a_e": 5e-05,                      // m², effective core cross-section
    "turns": 10,                       // N ≥ 1
    "core": { "type": "library", "material": "example-ferrite" },
    //   or { "type": "steinmetz", "k": 1.5, "alpha": 1.4, "beta": 2.5 }  (k in W/m³ with f in Hz, B̂ in T)
    "winding": {
      "r_dc_20": 0.003,                // Ω at 20 °C
      "alpha_t": 0.00393,              // 1/K, optional, default copper (core COPPER_TC)
      "ac_factor": { "type": "table", "frequencies": [1e5, 1e6, 1e7], "factors": [1.2, 2.5, 6.0] }
      //   or { "type": "none" }       (default when absent, F_R ≡ 1)
      //   or { "type": "dowell", "layers": 3, "thickness": 1e-4, "porosity": 0.8, "rho_20": 1.724e-8 }  (m, 1, Ω·m)
      //   or { "type": "fem2d", "model": { "type": "foil_winding", "layers": 2, "thickness": 1e-4,
      //        "gap": 2e-5, "width": 1e-2, "sigma": 5.8e7, "mu_r": 1.0, "fineness": 1.0 },
      //        "frequencies": [1e5, 1e6], "refinement": 0 }   (m, S/m; refinement optional, default 0)
    },
    "thermal": { "r_th": 15.0, "reference": "ambient" }  // K/W; reference "ambient" (default) | "heatsink"
  }
}
```

- `core.material` refers to `jouleon_library::find_magnetic_material` (built-in: only the
  generic `example-ferrite`, illustrative values). Part data is not copied into the file.
- `fem2d`: F_R(f) is **re-computed on every evaluation** with
  `jouleon_fem2d::templates::foil_winding` + `eddy::rac_sweep` at the given frequencies and used
  as a table; only the specification is stored, never the result.
- `l` is stored for the app and not used by any calculation: the ripple comes from the
  operating point's `i_ripple`, the flux swing from the voltages, N and A_e, and the
  switching / shooting templates derive L from `i_ripple`. It is not checked against them.
- On load only finiteness (and a non-blank material id) is checked; ranges are checked by
  `jouleon-core` / `jouleon-fem2d` when evaluating (`IoError::Calculation`).
- An `inductor` key in a half-bridge or B6 study is an unknown key and is ignored.

Example files: `tests/data/v5_buck_inductor_table.jouleon` (library ferrite, F_R table,
ambient), `tests/data/v5_buck_inductor_heatsink.jouleon` (inline Steinmetz, Dowell, inductor
referenced to the shared heat sink), `tests/data/v5_buck_inductor_shooting.jouleon` (mode 3).

### Migration v4 → v5 (`src/v4.rs`)

The v4 types are frozen in `src/v4.rs` (study without inductor; v3 reuses them). Every field is
kept, the simulation section moves into the project, a buck study gets no inductor (an
`inductor` key in a v4 study is ignored). Versions 1 to 3 migrate through v4. Written back, a
v4 file differs only in the version number (test `stored_v4_files_open_and_round_trip`).

### Evaluation with an inductor

`ProjectResult` gains `inductor: Option<InductorResult>` (`p_core`, `p_winding`,
`p_winding_extrapolated`, `winding_extrapolated`, `t_winding`, `t_ref` in W / °C,
`iterations`), not serialised when `None`. The mapping `jouleon_io::inductor_params` builds
`jouleon_core::losses::InductorParams`; the losses are
`BuckOperatingPoint::inductor_losses_coupled(params, r_th, t_ref)` with `t_ref` = `t_ambient`
or, for `reference: "heatsink"`, the solved `t_sink` of the shared heat sink (one-way coupling:
the inductor does not heat the sink; analytic mode only, otherwise `IoError::Invalid`). In the
switching / shooting modes the inductor part is the same core model of the operating point
at ambient, added to the simulated device losses. `total_loss` = devices + `p_core` +
`p_winding`; `efficiency` uses that total.

`evaluate_with_waveforms(&project)` (and `evaluate_file_with_waveforms`) returns
`Evaluation { result, periodic }` with the core's `PeriodicResult` of the same switching /
shooting run (`None` in the analytic mode), so callers need not simulate twice.

## Version 4

Version 4 is version 3 plus a top-level `simulation` section, written as the last key. The
project inputs (`name`, `units`, `parts`, `thermal`, `study`) are unchanged from version 3
below. (In version 4 code the section lived next to the project in `ProjectFile`; since
version 5 it is `Project::simulation`.)

```jsonc
"simulation": {
  "mode": "shooting",       // "analytic" (mode 1) | "switching" (mode 2) | "shooting" (mode 3)
  "t_stop": 0.05,           // s, optional, switching only: time budget, at most floor(t_stop/T) periods
  "rel_tol": 1e-4,          // optional, switching + shooting: integration LTE tolerance (core default 1e-4)
  "max_periods": 100000,    // optional, switching only: period limit (core default 100 000)
  "ss_tol": 1e-9,           // optional, switching + shooting: steady-state residual (core default 1e-9)
  "h_max": 2e-7,            // s, optional, switching + shooting: largest step (default 1/(100·f_sw))
  "c_out": 1e-4,            // F, switching + shooting, buck and half bridge: template output capacitor (required)
  "f_out": 50.0             // Hz, switching + shooting, B6: output frequency (required)
}
```

- The section is optional; absent means `{ "mode": "analytic" }`. Inside it `mode` is required.
- Options are optional; an option the mode does not use is kept (round trip) and ignored.
- On load only finiteness is checked (`IoError::Invalid`); ranges are checked when evaluating.
- `c_out` and `f_out` are circuit parameters that the analytic operating point does not
  define; they have no default (no invented values), a missing one is `IoError::Invalid` when
  a switching / shooting evaluation needs it.

Example files: `tests/data/v4_buck_analytic.jouleon`, `tests/data/v4_buck_switching.jouleon`,
`tests/data/v4_half_bridge_shooting.jouleon`.

### Migration v3 → v4 (`src/v3.rs`)

The project inputs are kept unchanged and `simulation` becomes `{ "mode": "analytic" }`, the
only mode of versions 1 to 3. A `simulation` key in a v3 file is an unknown extra key and is
ignored. Versions 1 and 2 migrate through v3 to v4. Written back, a v3 file differs only in the
version number and the appended section (test `stored_v3_files_open_and_write_back_identically`).

### Evaluation by mode (`jouleon_io::evaluate_file` / `evaluate_with`)

- `analytic`: `jouleon_io::evaluate`, unchanged (see version 3 below).
- `switching` / `shooting`: the study becomes the core converter template and
  `jouleon_core::circuit::templates::simulate_periodic` solves it with
  `PeriodicMode::BruteForce` / `PeriodicMode::Shooting` and the coupled junction temperatures:
  buck `BuckTemplate::from_operating_point(op, c_out, hs, ls)`, half bridge
  `BuckTemplate::from_half_bridge_operating_point(op, c_out, hs, ls)`, B6
  `B6Template::from_operating_point(op, f_out, igbt, diode)`. The thermal setup must be
  `per_device` (all 12 devices for the B6), R_th,ja = Z_th,jc(∞) + `r_case_ambient`; a shared
  heat sink is `IoError::Unsupported`. The result keeps the per-device fields and adds `mode`
  and `periodic` (period, Newton iterations, period integrations, thermal iterations,
  steady-state residual, energy-balance residual in W). `efficiency` uses the operating
  point's `p_out()` as in the analytic mode.

## Version 3

Version 3 is version 2 plus two study variants. Everything else (parts, thermal setup,
`junction_case`, validation rules) is unchanged from version 2 below.

```jsonc
"study": {
  "type": "half_bridge",               // synchronous DC-DC half bridge (MOSFET leg)
  "operating_point": { "v_dc": 800.0, "v_out": 400.0, "i_l_avg": 20.0, "i_ripple": 8.0, "f_sw": 50000.0 },
  "high_side": "high_side",            // part ids, kind "mosfet"
  "low_side": "low_side"
}
```

`operating_point` is `jouleon_core::topology::HalfBridgeOperatingPoint` (V, V, A signed, A, Hz).

```jsonc
"study": {
  "type": "b6",                        // three-phase B6 inverter, sine PWM
  "operating_point": { "v_dc": 600.0, "i_peak": 100.0, "m": 0.9, "cos_phi": 0.85, "f_sw": 10000.0 },
  // part ids in position order a upper, a lower, b upper, b lower, c upper, c lower
  "igbts":  [ "igbt_a_upper", "igbt_a_lower", "igbt_b_upper", "igbt_b_lower", "igbt_c_upper", "igbt_c_lower" ],
  "diodes": [ "diode_a_upper", "diode_a_lower", "diode_b_upper", "diode_b_lower", "diode_c_upper", "diode_c_lower" ]
}
```

`operating_point` is `jouleon_core::topology::B6OperatingPoint` (V, A, 1, 1, Hz). Both arrays
have exactly six entries; the 12 ids must be distinct (structural check). IGBT placements have
kind `igbt`, diode placements kind `diode`; a `diode` placement refers to an IGBT library
record (switch position with antiparallel diode) and uses its diode.

Example files: `tests/data/v3_buck.jouleon`, `tests/data/v3_half_bridge.jouleon`,
`tests/data/v3_b6_shared_heatsink.jouleon` (inputs of the reference cases
`tests/reference/topology/{buck-48v-12v-20a-si,half-bridge-dcdc-d05,b6-shared-heatsink}`).

### Migration v2 → v3 (`src/v2.rs`)

Nothing changes but `format_version`: a v2 file is a valid v3 file. A v2 file with a
`half_bridge` or `b6` study is rejected (frozen v2 study enum). Version 1 migrates to v2
(`src/v1.rs`) and then to v3.

### Evaluation (`jouleon_io::evaluate`)

Not part of the file format, documented here because it defines what a stored project means.
Parts are resolved in the built-in `jouleon-library`; `junction_case` overrides the library
Z_th,jc. Supported: buck and half bridge with `per_device` thermal (R_th,ja = R_th,jc +
`r_case_ambient`, core `losses_coupled`) or with a `shared_heatsink` holding exactly their two
switches (core `losses_coupled_shared_heatsink`), B6 with a `shared_heatsink` holding exactly its
12 devices (core `B6OperatingPoint::losses_coupled`). Other combinations give
`IoError::Unsupported`; unknown library ids, kind mismatches (role vs. placement kind, placement
kind vs. library record) and missing thermal entries give `IoError::Invalid`; core errors give
`IoError::Calculation`. `ProjectResult::efficiency` is the core's
`jouleon_core::topology::efficiency` of the topology's `p_out()` and the total loss (`None` where
the core leaves η undefined); `t_sink` is set for every shared heat sink.

## Version 2

```jsonc
{
  "format_version": 2,
  "name": "Buck 48→12 V",
  "units": "si",                       // optional, default "si"; only "si" exists
  "parts": [                           // placements, ids unique and not blank
    { "id": "high_side", "library_id": "example-si-100v", "kind": "mosfet" }, // mosfet | igbt | diode
    { "id": "low_side",  "library_id": "example-si-100v", "kind": "mosfet" }
  ],
  "thermal": {                         // one of the two variants below
    "type": "per_device",              // each device has its own path to ambient
    "t_ambient": 40.0,                 // °C
    "devices": [
      { "part": "high_side", "r_case_ambient": 1.5 },   // K/W
      { "part": "low_side",  "r_case_ambient": 1.5 }
    ]
  },
  "study": {
    "type": "buck",
    "operating_point": { "v_in": 48.0, "v_out": 12.0, "i_out": 20.0, "i_ripple": 4.0, "f_sw": 200000.0 },
    "high_side": "high_side",          // part ids
    "low_side": "low_side"
  }
}
```

Shared heat sink variant (maps to `jouleon_core::thermal::SharedHeatsink`):

```jsonc
"thermal": {
  "type": "shared_heatsink",
  "t_ambient": 40.0,                   // °C
  "r_sink_ambient": 0.5,               // K/W
  "devices": [
    { "part": "high_side", "r_case_sink": 0.2,                       // K/W
      "junction_case": { "type": "foster", "elements": [ { "r": 0.1, "tau": 0.001 } ] } },
    { "part": "low_side", "r_case_sink": 0.2,
      "junction_case": { "type": "cauer",  "elements": [ { "r": 0.05, "c": 0.01 } ] } }
  ]
}
```

`junction_case` is optional on every thermal device: absent means "use the library part's
Z_th,jc"; present overrides it (Foster: R in K/W, tau in s; Cauer: R in K/W, C in J/K, first
stage at the junction). Each part appears at most once in `thermal.devices`; parts that are
not listed there have no thermal model in the project (the consumer decides whether that is an
error for its study).

Structural checks on load and save (`Project::validate`): unique non-blank part ids,
non-blank library ids, every `part` / `high_side` / `low_side` resolves to a placement, no
part twice in the thermal setup, all numbers finite.

Example file: `tests/data/v2_buck_shared_heatsink.jouleon`.

## Version 1 (phase 0)

```jsonc
{
  "format_version": 1,
  "name": "Buck 48→12 V",
  "study": {
    "type": "buck",
    "operating_point": { "v_in": 48.0, "v_out": 12.0, "i_out": 20.0, "i_ripple": 4.0, "f_sw": 200000.0 },
    "high_side": "example-si-100v",    // library id
    "low_side": "example-si-100v",
    "t_ambient": 40.0,                 // °C
    "r_th_case_ambient": 1.5           // K/W, case to ambient of each switch
  }
}
```

Example file: `tests/data/v1_buck.jouleon`.

### Migration v1 → v2 (`src/v1.rs`)

- `study.high_side` / `study.low_side` (library ids) become placements
  `{ "id": "high_side" | "low_side", "library_id": <old value>, "kind": "mosfet" }`
  (MOSFET was the only device class in v1); the study refers to them by these ids.
- `t_ambient` and `r_th_case_ambient` become `thermal: { "type": "per_device", "t_ambient",
  "devices": [ { "part": "high_side", "r_case_ambient": <old> }, { "part": "low_side", ... } ] }`
  without `junction_case`, i.e. R_th,jc still comes from the library part, exactly as in v1.
- `units` becomes `"si"`.

## Adding a version

1. Freeze the current types: copy them into `src/vN.rs` (deserialise-only) and add
   `vN → vN+1` migration there; chain older migrations through it.
2. Bump `FORMAT_VERSION`, add the dispatch arm in `read_document` (`src/lib.rs`).
3. Store a hand-written example file of version N in `tests/data/` and add a test whose
   expected result is written out by hand; add the golden file `tests/golden/vN+1.jouleon`
   to `tests/golden.rs`.
4. Document the new version and the migration in this file and in
   `docs/project-format.md` (a change after 1.0 must keep the compatibility promise there).

Planned candidates for a later version: results section, ZIP container, `c_out` / `f_out`
into the study, embedded magnetic materials.

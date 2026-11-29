# `.jouleon` project file schema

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
- **Part data is not copied:** the project references library parts by id; values and their
  provenance live in `jouleon-library`.

## Version 4 (current)

Version 4 is version 3 plus a top-level `simulation` section, written as the last key. The
project inputs (`name`, `units`, `parts`, `thermal`, `study`) are unchanged from version 3
below. In code, `ProjectFile { project: Project, simulation: Simulation }` is the whole file
(`ProjectFile::from_json` / `to_json`, lossless); `Project::from_json` drops the section and
`Project::to_json` writes the default.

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
2. Bump `FORMAT_VERSION`, add the dispatch arm in `Project::from_json`.
3. Store a hand-written example file of version N in `tests/data/` (one already exists for
   v2) and add a test whose expected result is written out by hand.
4. Document the new version and the migration in this file.

Planned candidates for v5: results section, ZIP container.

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

## Version 2 (current)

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

Planned candidates for v3: `half_bridge` and `b6` study variants once their operating points
exist in `jouleon-core`, results section, ZIP container.

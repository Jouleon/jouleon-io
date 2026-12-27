# jouleon-io – agent notes

Owner role: `library-io` · Full instructions: [docs/agents/implementation/library-io.md](https://github.com/jouleon/jouleon/blob/main/docs/agents/implementation/library-io.md)

- Project file `.jouleon` and import/export. No physics.
- Current schema: version 15 (1.x format version 7 and the v8–v15 additions in [docs/project-format.md](https://github.com/jouleon/jouleon/blob/main/docs/project-format.md), history in [SCHEMA.md](SCHEMA.md)); version history and migration rules: [SCHEMA.md](SCHEMA.md). Keep both in sync with the code.
- Schema changes bump the version and add a migration plus a test with a stored old file in `tests/data/`.
- Round trip core struct → file → core struct is lossless. Parsers never panic on bad input.
- Template registry (`src/registry.rs`): one entry per template study; its parameter keys and
  roles must match the `Study` variant (tests in `registry.rs`). A topology task changes only
  its own entry, its operating point in `jouleon-core` and its `schematic/templates/<x>.rs`.
- Git workspace (`src/workspace.rs`, Git support G1/G2 jouleon/jouleon#352, #353): layout
  constants, manifest `jouleon-workspace.json`, `.gitignore`/`.gitattributes`, readable diff
  (`diff_files`, units by key in `unit_of_key`) and semantic merge (`merge_file`, engine in
  `jouleon_library::merge`). Project files stay format 15: they hold inputs only, and
  `ProjectDocument::to_json` is canonical (save → load → save identical for every example,
  `tests/workspace.rs` with 20 hand-written merge cases).
- Hand-drawn circuits (`src/sketch/`, jouleon/jouleon#406): draft (JSON from a recogniser or the
  user, or `find_parts` with the offline recogniser `jouleon-sketch-parts/`, own `AGENTS.md`,
  jouleon/jouleon#409) + traced wires (`jouleon-sketch/`, own `AGENTS.md`) -> `SketchReview` with questions ->
  schematic. Drawn is drawn: contradictions, gaps and unknown parts become issues, never silent
  corrections, and a starting value is marked `ValueSource::Default`.
- Template recognition (`src/recognise.rs`, jouleon/jouleon#410): rules on the nets, no AI, for
  every schematic. A new template needs its circuit in `PATTERNS`; `tests/recognise.rs` checks
  that every template recognises itself.

Repository-wide rules: [AGENTS.md](https://github.com/jouleon/jouleon/blob/main/AGENTS.md).

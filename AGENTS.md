# jouleon-io – agent notes

Owner role: `library-io` · Full instructions: [docs/agents/implementation/library-io.md](https://github.com/jouleon/jouleon/blob/main/docs/agents/implementation/library-io.md)

- Project file `.jouleon` and import/export. No physics.
- Current schema: version 13 (1.x format version 7 and the v8–v13 additions in [docs/project-format.md](https://github.com/jouleon/jouleon/blob/main/docs/project-format.md), history in [SCHEMA.md](SCHEMA.md)); version history and migration rules: [SCHEMA.md](SCHEMA.md). Keep both in sync with the code.
- Schema changes bump the version and add a migration plus a test with a stored old file in `tests/data/`.
- Round trip core struct → file → core struct is lossless. Parsers never panic on bad input.
- Template registry (`src/registry.rs`): one entry per template study; its parameter keys and
  roles must match the `Study` variant (tests in `registry.rs`). A topology task changes only
  its own entry, its operating point in `jouleon-core` and its `schematic/templates/<x>.rs`.

Repository-wide rules: [AGENTS.md](https://github.com/jouleon/jouleon/blob/main/AGENTS.md).

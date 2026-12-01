# jouleon-io – agent notes

Owner role: `library-io` · Full instructions: [docs/agents/implementation/library-io.md](../../docs/agents/implementation/library-io.md)

- Project file `.jouleon` and import/export. No physics.
- Current schema: version 10 (1.x format version 7 in [docs/project-format.md](../../docs/project-format.md), v8, v9 and v10 additions in [SCHEMA.md](SCHEMA.md)); version history and migration rules: [SCHEMA.md](SCHEMA.md). Keep both in sync with the code.
- Schema changes bump the version and add a migration plus a test with a stored old file in `tests/data/`.
- Round trip core struct → file → core struct is lossless. Parsers never panic on bad input.

Repository-wide rules: [AGENTS.md](../../AGENTS.md).

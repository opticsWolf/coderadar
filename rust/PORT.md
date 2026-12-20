# CodeRadar — Rust port decision record

Current state for `dev_0.18` (v0.17.1). This file records the core-port
decisions and unit outcomes that remain relevant; historical per-release
details live in `CHANGELOG.md` and `docs/okf-migration-plan.md`.

## Layout

The workspace has two crates:

- `core_indexer` — library with all engine logic (extraction, resolution,
  ProjectedGraph, query, mutation, analysis, cache, Git history, OKFgraph
  bridge, vectors). Also builds the PyO3 extension `coderadar._core`.
- `rust/coderadar` — standalone binary `coderadar` plus the PyO3 facade
  `coderadar._native`. The facade calls the shared Rust core directly, so the
  binary and wheel have no runtime Python requirement.

The installed Python wheel packages `rust/coderadar/python/coderadar` (shim,
bundled skills/docs) and `_native`; its console script runs the Rust CLI
in-process. `py_agent/src/coderadar` is the Python reference implementation
kept for differential tests and developer introspection, and is not included
in release wheels.

## Architectural decisions

1. **Library first.** One Rust implementation in `core_indexer`; CLI, MCP,
   PyO3 and Python shim are thin adapters over the same operations. Result
   shapes and error strings are pinned by parity tests.
2. **One name per operation.** Shared graph operations are
   `coderadar_<op>` (MCP), `coderadar <op>` (CLI), `CodeGraph.<op>()`
   (Python), all routed through `ops.OPERATIONS` / `op` contracts. Project
   switching is `coderadar_set_project` on MCP and `-C/--project` on the CLI.
   Local-process commands (`init`, `visualize`, `shell`, `git`, `exclude`,
   `watch`, `mcp`, `docs`, `skills`, `load-snapshot`) and the explicit
   unavailable `migrate-to-commit-time` stay CLI-side.
3. **Git owns history and bytes.** `gix` reads commits, trees, blobs, branches,
   tags, diffs and worktree status. CodeRadar stores no history-ingest ledger,
   blob store or archive database. `as_of`, `changes_between`, `history` and
   byte reads use Git; honest errors distinguish absent-at-T, unavailable
   content and unsupported temporal shapes.
4. **Disposable live graph.** `ProjectedGraph` lives in RAM. The only local
   graph cache is `.coderadar/cache/graph.bin`, serialized with `postcard` and
   guarded by a BLAKE3 `coderadar.cache.v1` config fingerprint and extractor
   version. Missing/corrupt/stale caches are discarded; no user data is stored
   in the cache.
5. **OKFgraph is the durable store for annotations, provenance and optional
   vectors.** `core_indexer/src/okf/` uses the `okfgraph` client crate
   (`=0.19.0`, `default-features = false`, features `["client-blocking"]`).
   Writes go through a single `okf serve` owner over `okf-ops/1` HTTP;
   CodeRadar never opens `okfgraph.db`. Without an owner, annotation/provenance
   operations return `OKF_UNAVAILABLE` naming the remedy while live code
   operations continue working. Search/explore enrichment degrades with a
   warning rather than blocking.
6. **BLAKE3 hash contract.** Domain-separated BLAKE3 is used for file state
   (`coderadar.file.v1`), cache/config fingerprints (`coderadar.cache.v1`) and
   embedding dedup (`coderadar.embed_body.v1`). Git object ids remain opaque
   Git identifiers.
7. **Native ONNX embeddings.** `embroider = "=0.17.1"` and
   `ort = "=2.0.0-rc.13"` run `google/embeddinggemma-2` with 512 dimensions,
   INT8 CPU precision (FP16 CUDA when configured) and preprocessing `pp2`.
   Dedup keys are `{model}#pp2#{BLAKE3(text)}`. Vectors default to OKFgraph
   `code_entities_*` ops; `embedding.store = "local"` uses disposable
   `.coderadar/cache/vectors.bin`. There is no Python ML runtime and no silent
   precision fallback.
8. **Mutations are guarded and synchronous.** Plans are reviewable and dry-run
   by default; apply verifies disk state, preserves backups/recovery paths and
   reports the six public outcomes. When OKFgraph is enabled, each attempt
   records one batched provenance event; recording failure warns without
   reverting a successful apply.
9. **Migration is JSON-only and non-destructive.**
   `coderadar migrate annotations --export annotations.json --okfgraph <db>`
   accepts only pre-exported `coderadar.annotations.v1` JSON (`--store` is a
   deprecated alias), verifies read-back and leaves the source in place
   (`backup: null`). Legacy SQLite stores are refused with export guidance.
   Legacy `[database] path` config is accepted with a deprecation warning and
   mapped to the disposable cache/runtime, never opened.
10. **Removed surfaces stay removed.** `ingest_history`/`ingest-history`,
    `ingest_status`/`ingest-status`, `verify_history`/`verify-history`,
    `backfill_commit_index`, `backfill_commit_messages`, `archive`,
    `store-repair`, and `rebuild-store` are absent from every surface.
    `sync_git` and `migrate_to_commit_time` are retained only to explain the
    unavailable operation explicitly.

## Port units (G1–G9, D1–D6)

- **G1 render:** reference renderers ported into Rust/`core_indexer` and
  dispatched through the facade.
- **G2 CLI:** facade Click command surface extracted from the reference and
  delegated to the Rust binary; help/parity tests cover every command.
- **G3 state:** `blob_stats`, `edge_persist_error`, `Snapshot` exposed and
  backed by Git history/current graph state.
- **G4 coldstart:** cache-aware freshness helpers exposed.
- **G5 ops:** project/git entry points aligned; removed ledger operations
  return explicit unavailable errors.
- **G6 cutover:** wheel/sdist built from `rust/coderadar`; standalone binary
  release artifacts and installer helper; rollback documented.
- **G7 CI:** Ubuntu/Windows Rust + differential Python gates; macOS binary is
  explicitly experimental (cdylib linking unsupported there).
- **G8 embedding contract:** deterministic fixtures and reference env pinned;
  no Python ML stack in runtime.
- **G9 hygiene:** ruff/lint gates, temp fixture isolation, docs/skill drift
  tests.
- **D1–D6:** contract gates passed; D5 flip applied with the Rust facade wired
  as the installed CLI and rollback path preserved.

## Current verification

See `rust/CLOSURE_PLAN.md` §1 and §4 for the exact matrix and expected counts.
`dev_okf` verification uses `cargo fmt`, workspace clippy with `-D warnings`,
workspace tests, `rust/audit.py`, `rust/cutover.py --verify`,
`rust/cli_parity.py`, `rust/mcp_conformance.py`,
`rust/import_surface.py --check`, `rust/smoke.py`, wheel/sdist asset checks,
and the Python pytest suite. Live OKFgraph and real-model tests are opt-in via
`CODERADAR_LIVE_OKF_TESTS=1` / `CODERADAR_REAL_MODEL_TESTS=1`; skipped tests
state their explicit reason.

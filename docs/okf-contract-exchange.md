# OKFgraph ↔ CodeRadar Contract Exchange Checklist

This is the Phase 0 handoff protocol for the OKFgraph `0.19.0` worker and the
CodeRadar `dev_okf` agent. It is intentionally file- and message-based so
neither worker touches the other repository.

## Boundary rules

- Work only in your own checkout. The OKFgraph worker edits the OKFgraph
  repository; the CodeRadar agent edits `D:\User\Documents\Rust\coderadar` on
  `dev_okf`. Never read/write the other repository's working tree, `.git`,
  `.coderadar`, or local databases from a worker step.
- Exchange JSON summaries and fixture results through the coordinator (or a
  path under this repo's own `target/`); record the sender's commit SHA in the
  exchange record. Treat Git SHAs and Git object IDs as opaque identifiers.
- Never copy DB files, model weights/caches, or `.coderadar` stores between
  repositories. Fixtures are plain text/JSON and are reproducible from the
  manifests in this repo.
- Do not commit a cargo `[patch.crates-io]` or a path dependency pointing at
  another checkout. CodeRadar pins `okfgraph = "=0.19.0"` only after the
  OKFgraph worker's final exchange passes.
- `okf-ops/1` remains the contract name (additive ops only).

## Embedding settings ownership

- **CodeRadar — not OKFgraph — sets the embedding model and precision for its
  own OKFgraph database** via CodeRadar configuration when setting up/owning
  that database: `google/embeddinggemma-2`, dimension `512`, `precision =
  "int8"` on CPU (see `tests/fixtures/okf/embeddings/hash_contract.json` and
  `coderadar_okfgraph_config.template.toml`; Phase 0 template only, not wired
  into production yet). Do not encode an assumption that OKFgraph global
  defaults equal CodeRadar's requirements.
- **OKFgraph keeps its existing generic defaults**; unrelated or generic
  consumers can set their own model/dimension/precision defaults. The
  implementation must make these settings consumer-settable/overridable per
  database (owner setup/config), not hardcode CodeRadar's values globally.
- **Mismatches are refused, never silently fallen back:** model,
  preprocess version, dimension, and precision pins are explicit; a consumer
  requesting a different/missing space gets an explicit refusal
  (`BAD_VALUE`/`SEARCH_UNAVAILABLE` or actionable unavailable error), not an
  automatic precision/model fallback or mixed-space search. `code_entities_embedding_pins`
  reports the pinned consumer-set space.

## Exchange record

Use `scripts/okf/contract_exchange.py` to emit a template and validate a
received record:

```sh
# OKFgraph worker (in its own checkout, or coordinator provides this template):
python scripts/okf/contract_exchange.py --template okfgraph \
  --out target/okf-contract-exchange/okfgraph.json

# CodeRadar agent (in this checkout):
python scripts/okf/contract_exchange.py --template coderadar \
  --out target/okf-contract-exchange/coderadar.json

# Either side validates only the JSON file it was given:
python scripts/okf/contract_exchange.py --validate target/okf-contract-exchange/okfgraph.json
python scripts/okf/contract_exchange.py --validate target/okf-contract-exchange/okfgraph.json --final
```

The schema is `coderadar.okf.contract_exchange.v1`. Required fields:
`side`, `phase`, `contract` (`okf-ops/1`), `repo`, `commit_sha` (40 lowercase
hex), `version`, `schema_version`, `overall_status`, `op_results`,
`embedding_pins` (owner `coderadar`, consumer-settable explicit
model/dimension/precision pins and mismatch policy), `verification`,
`artifacts`, `blockers`, `handoff_notes`.

An OKFgraph record must list every §5.3 op with its read/write kind and
non-empty evidence for every `pass`:

```
provenance_record_commit   write
provenance_record_edit     write
provenance_verify_chain    read
provenance_edit_history    read
provenance_agent_blame     read
annotations_create         write
annotations_revise         write
annotations_retire         write
annotations_on             read
annotations_comments_on    read
annotations_open_items     read
annotations_versions       read
annotations_export         read
annotations_import         write
annotations_enrich         read
code_entities_upsert_embeddings  write
code_entities_search             read
code_entities_embedding_pins     read
```

## OKFgraph worker handoff checklist

Before reporting `overall_status: pass`, record in the exchange JSON (and
report in the worker message):

- [ ] Exact commit SHA, crate/package version `0.19.0`, `SCHEMA_VERSION = 11`,
      `CONTRACT = "okf-ops/1"`.
- [ ] `OP_NAMES` / `READ_OPS` / `WRITE_OPS` include all 18 ops above; Python
      `python/okfgraph/client.py` `OPS` tuple matches; `/health` advertises
      the updated list.
- [ ] Request/response examples (or test names) per op matching the §5.3
      parameter shapes, including errors (`BAD_VALUE`, unavailable/missing
      owner/unpinned space behavior).
- [ ] Schema v10 → v11 fixture DB test: read-only open refuses with the
      `okf serve` remedy; owner migrates; reopen read-only succeeds; repeated
      open is a no-op; interrupted migration re-runs cleanly; table counts
      updated.
- [ ] Canonicalization helper tests (Windows/POSIX separators, `./`, `..`
      refusal, drive prefixes, Unicode, idempotence).
- [ ] EditEvent chain tests (genesis, append, supersede, commit closure,
      lazy HEAD close, external edit, tamper/verify errors) and one-HTTP-call
      batched `provenance_record_edit` behavior.
- [ ] Annotation parity vectors ported from CodeRadar's
      `tests/fixtures/okf/annotations/lint_cases.json` and `corpus.json`
      (prefix scopes, task lists, repairs, retired rows, sequence reuse,
      `coderadar.annotations.v1` export/import round-trip; export of CodeRadar's
      `export_v1.json` fixture re-imports and re-exports cleanly).
- [ ] `annotations_enrich` batched query work/value tests.
- [ ] Embedding CodeEntity columns/index, consumer-settable pins/precision
      (CodeRadar sets `google/embeddinggemma-2`, 512d, `int8` CPU for its own
      database via CodeRadar config; OKFgraph generic defaults stay unchanged
      for other consumers), dedup skip (`{model}#pp2#{blake3_hex}` for
      `coderadar.embed_body.v1`), width/pin/precision mismatch refusals with no
      silent fallback (`BAD_VALUE`/`SEARCH_UNAVAILABLE`), stub deterministic
      vectors, CPU INT8 precision guard; real-model tests remain opt-in.
      Compare domain/dedup fixtures against CodeRadar's
      `tests/fixtures/okf/embeddings/hash_contract.json` and report how
      `code_entities_embedding_pins` exposes the consumer-set space.
- [ ] `client-blocking` feature builds without `store`/`lbug`/`ort` linkage;
      `cargo fmt --all -- --check`, workspace clippy, workspace tests, Python
      binding smoke results with exit codes.
- [ ] Deviations/blockers listed in `handoff_notes` / `blockers`.

## CodeRadar agent Phase 0 handoff checklist

- [ ] Baseline record in `docs/okf-phase0-baseline.md` for
      `python rust/audit.py --quick --skip gate` and
      `python rust/cutover.py --verify` at `dev_okf` `bc1f489` (code identical
      to `621ea6b`).
- [ ] History fixture manifest/build/verify commands reproduce branches, tags,
      merges, renames, added/deleted/modified files, old/new symbols, CRLF
      bytes, unborn-HEAD repo, and non-Git directory.
- [ ] Annotation lint/corpus/export fixtures verify against the Rust boundary;
      `export_v1.json` imports with read-back verification and re-exports its
      exact rows.
- [ ] BLAKE3/domain/file/cache/embedding dedup fixtures verify without network
      or model binaries; model/dimension/precision are explicit CodeRadar config
      values for its own OKFgraph DB (not OKFgraph global defaults, other
      consumers retain defaults); Gemma-2 capture manifest stays
      `pending-capture` with no checked-in vectors/model files.
- [ ] `python scripts/okf/verify_okf_fixtures.py`,
      `python -m pytest tests/test_okf_phase0_fixtures.py ...`, and
      `cargo fmt --all -- --check` exit 0.
- [ ] `git diff --stat` shows no production source/dependency changes and no
      `.coderadar` stores/model binaries/large generated artifacts committed.
- [ ] Commit SHA and changed-file list reported to the coordinator; no push.

## Receiving an OKFgraph handoff in CodeRadar

1. Coordinator delivers the OKFgraph exchange JSON (or its text). Save it under
   this checkout's ignored `target/okf-contract-exchange/` (never in the
   OKFgraph repository).
2. Run `python scripts/okf/contract_exchange.py --validate FILE --final`.
3. Cross-check the reported op evidence against `docs/okf-migration-plan.md`
   §5.3/§5.7 and the checked-in CodeRadar fixtures; verify `embedding_pins`
   names CodeRadar config ownership and consumer-settable pins; report
   mismatches as blockers rather than editing the OKFgraph repository.
4. Only after the final exchange passes: Phase 1 may add
   `okfgraph = "=0.19.0"` with `default-features = false,
   features = ["client-blocking"]` (now published on crates.io and resolved
   from the registry in `Cargo.lock`; no local patch is committed). Phase 0
   itself stays dependency-free.

## Optional Gemma-2 INT8 CPU vector capture

Phase 0 checks in no vectors because no `google/embeddinggemma-2` runtime/model
cache is available here. Later capture is opt-in and writes candidates under
gitignored `target/`:

```sh
python scripts/okf/capture_gemma2_vectors.py --verify-fixture
python scripts/okf/capture_gemma2_vectors.py --encoder-cmd "<local INT8 CPU encoder>"
python scripts/okf/capture_gemma2_vectors.py --verify target/okf-fixtures/embeddings/gemma2_int8_cpu.vectors.json
```

The encoder protocol and explicit CodeRadar config pins (`512d`, `int8`,
`cpu`, preprocess version `2`) are in
`tests/fixtures/okf/embeddings/gemma2_int8_cpu.manifest.json`; these are
CodeRadar requirements for its own database, not OKFgraph global defaults.
Only a reviewed deterministic capture may later be committed explicitly; never
commit model binaries, caches, or unverified vectors.

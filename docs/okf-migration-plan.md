# CodeRadar → OKFgraph Migration Plan (v0.17+)

**Status:** Phases 0–4 implemented on `dev_okf`; OKFgraph 0.19.0 is published on crates.io and the committed `Cargo.lock` resolves it from the registry
**Baseline:** CodeRadar `621ea6b` (`dev_okf`, v0.16.0) and OKFgraph **0.18.3** (Rust core, schema v10)  
**Target:** CodeRadar **v0.17.0**, OKFgraph **0.19.0** (schema v11), `okf-ops/1` additive ops  
**Companions:** [`ARCHITECTURE.md`](ARCHITECTURE.md), [`mutation-rollback-design.md`](mutation-rollback-design.md),
[`store-and-retention.md`](store-and-retention.md), [`temporal-code-architecture-implementation.md`](temporal-code-architecture-implementation.md)  
**Supersedes:** the high-level draft “CodeRadar v0.17+ (Git + Ephemeral Graph + OKFgraph)” wherever it differs

---

## 1. Locked decisions

| # | Decision | Consequence |
|---|---|---|
| 1 | **OKFgraph is the only durable database** | CodeRadar keeps no SQLite/Macrame store, no blob directory, no archive DB. It runs from an in-memory `ProjectedGraph` plus a disposable cache. |
| 2 | **OKFgraph version floor:** prepare on **0.18.3** (`SCHEMA_VERSION = 10`), release the changes as **0.19.0** (`SCHEMA_VERSION = 11`) | CodeRadar pins `okfgraph = "=0.19.0"` with `default-features = false, features = ["client-blocking"]`; 0.19.0 is published on crates.io and the committed `Cargo.lock` resolves the registry package (a local `[patch.crates-io]` during integration was never committed). |
| 3 | **One Git stack: `gix`** | Migrate all of `core_indexer/src/fs/git.rs` from `git2` to `gix`, and build `git_history.rs` on `gix`. Remove `git2` from `Cargo.toml`/`Cargo.lock`. Do not ship both. |
| 4 | **Git owns history and bytes** | Committed trees, blobs, branches, tags, diffs and path history come from `.git` through `gix`. Delete the CodeRadar blob store, archive and history-ingest ledger. |
| 5 | **Graph cache is a disposable file** | `.coderadar/cache/graph.bin` (`postcard`), never nodes/rows in OKFgraph and never a backup target. Missing, corrupt, or stale cache rebuilds cleanly. |
| 6 | **BLAKE3 everywhere in the new contract** | BLAKE3 is used for file staleness, cache fingerprints, `EditEvent.pre_hash`/`post_hash`, chain `prev_hash`/`entry_hash`, embedding dedup, and config fingerprints. Git object IDs stay opaque Git identifiers. Existing OKFgraph v10 SHA-256 fields remain internal legacy and are never compared with BLAKE3 values. See §4.3. |
| 7 | **Embeddings: ONNX `embroider` only** | Replace `fastembed` with `embroider = "=0.17.1"` in CodeRadar; OKFgraph 0.18.3 already pins it. Model `google/embeddinggemma-2`, `MRL 512d`, **INT8 ONNX on CPU** (FP16 on CUDA when configured). Never PyTorch/FP32. Align `ort` to `=2.0.0-rc.13` (the version `embroider 0.17.1` pins). |
| 8 | **Embedding dedup key:** `{model}#pp{EMBED_PREPROCESS_VERSION}#{blake3_hex}` | Bump `EMBED_PREPROCESS_VERSION` to `2` for the Gemma-2 prompt/pooling/hash change. Old keys miss and are retired by re-embed, never silently reused. |
| 9 | **Single writer for OKFgraph** | All writes go through one `okf serve` owner (`POST /ops/{op}` / `OkfClient`). CodeRadar never opens `okfgraph.db` or enables OKFgraph’s `store` feature. |
| 10 | **EditEvent closure: explicit + lazy** | `provenance.record_commit` is the primary closure path (harness or post-commit hook). `provenance.record_edit` also accepts a `head` snapshot and lazily closes prior intervals when HEAD moved out of band. |
| 11 | **Annotation surface stays stable** | `annotations_on`, `comments_on`, and `open_items` (plus annotate/comment/revise/retire/history/export/import) remain on CodeRadar’s CLI/MCP as thin OKFgraph proxies. The 342-name surface gate and bundled skills stay green. Deprecation is a later release decision. |
| 12 | **Thin anchors, no AST mirror** | OKFgraph stores only `CodeEntity` (`repo` + canonical ID + kind), `Commit`, `EditEvent`, `Annotation`, and their edges. AST nodes, spans, call edges, smells, clones, and dead-code stay in CodeRadar RAM/cache. |
| 13 | **Fallback rules** | Live code operations (`explore`, `node`, `search`, `affected`, `callers`, `update_file`, …) work without OKFgraph. Provenance writes, annotation operations, and shared semantic search require OKFgraph after Phase 3; before Phase 3 they fall back to Macrame only inside the migration gate. |

---

## 2. Target architecture

```
Surfaces: MCP · CLI (Rust) · Python shim (coderadar._native / CodeGraph) · agent skills
        │
        ▼
CodeRadar Rust (standalone binary + PyO3 facade)
  Live graph:  tree-sitter extraction → ProjectedGraph in RAM
               + disposable .coderadar/cache/graph.bin (postcard)
               + in-memory lexical index (BM25-style, replaces SQLite FTS5)
  History:     gix → .git trees, blobs, diffs, path history
  Mutations:   guarded disk apply + tree-sitter verification; emit events
  Embeddings:  embroider 0.17.1 · google/embeddinggemma-2 · 512d · INT8 CPU
        │                                      │
        │ blocks/commits                        │ okf-ops/1 (HTTP via okf serve)
        ▼                                      ▼
      .git                               OKFgraph 0.19.0 (Rust core, schema v11)
  commits, branches, blobs               Tasks/Decisions (Concept) · provenance (EditEvent)
  zero-copy reads through gix            Annotations/Comments (versioned) · CodeEntity anchors
                                         optional CodeEntity embeddings (HNSW)
```

**Ownership matrix**

| Data | Owner | Lifetime |
|---|---|---|
| Source bytes (committed) | `.git` via `gix` | durable, Git-managed |
| Working-tree bytes | filesystem | live |
| AST entities, edges, indices, smells, clones | CodeRadar RAM | rebuilt on start/watcher update |
| Extraction/ProjectedGraph cache | `.coderadar/cache/graph.bin` | disposable |
| Embedding vectors for code entities (default mode) | OKFgraph `CodeEntity` (`FLOAT[512]`, HNSW) | durable, OKFgraph-managed |
| Optional local embedding fallback | `.coderadar/cache/vectors.bin` | disposable |
| Tasks, decisions, reasoning trails | OKFgraph `Concept` graph | durable |
| Annotations/comments + version chains | OKFgraph `Annotation` nodes | durable |
| Edit rationale/provenance chain | OKFgraph `EditEvent` nodes + BLAKE3 chain | durable |
| Git commits referenced by provenance | OKFgraph `Commit` anchors + `.git` | durable |
| Raw chat transcripts/threads | harness-owned; **not stored in OKFgraph v11** | out of scope |

---

## 3. Cross-repo contract and versions

| Component | Version / pin | Notes |
|---|---|---|
| CodeRadar | `0.17.0` | `dev_okf` branch; bump workspace Cargo + `pyproject.toml` consistently |
| OKFgraph client | `okfgraph = "=0.19.0"`, `default-features = false`, `features = ["client-blocking"]` | No `store`/`lbug`/`embed` features in CodeRadar; publishes `OkfClient`/`OpHttpClient` and `is_op` vocabulary |
| OKFgraph server | `0.19.0` | `okf serve` owns DB; ops exposed via `POST /ops/{op}`; `okf-ops/1` contract unchanged (additive ops) |
| OKFgraph schema | `v10 → v11` | `src/lib.rs` `SCHEMA_VERSION`, `src/store/mod.rs` DDL + migration |
| Embeddings | `embroider = "=0.17.1"` in both | `google/embeddinggemma-2`, dimension `512`, `precision = "int8"` on CPU (`fp16` allowed on CUDA), no `fastembed`, no PyTorch |
| ONNX Runtime | `ort = "=2.0.0-rc.13"` | Required by `embroider 0.17.1`; replace CodeRadar’s `rc.15` pin and verify `dynamic-ort` feature |
| Hashing | `blake3 = "1"` direct dependency in both | Domain-separated 32-byte digests; lowercase hex only in JSON/keys |
| Git | `gix` (pin latest workspace-compatible 0.91.x after MSRV check) | Remove `git2 = "0.21"` completely |
| Cache codec | `postcard = "1"` (already a CodeRadar dependency) | No new serialization crate |

**OKFgraph availability policy**

- After Phase 3, provenance/annotation operations return `OKF_UNAVAILABLE` (with remedy naming `okf serve` and the configured DB path) when no live owner is discovered.
- Live code operations never block on OKFgraph; enrichment is skipped with a warning field when OKFgraph is unreachable, unless the caller asked for an annotation-specific op.
- During migration Phases 1–2, Macrame remains the fallback store; dual-read compares results before Phase 3 removes it.

---

## 4. Identifiers, hashes and canonical forms

### 4.1 Repository identity

- Every project has an explicit `repo_id` string stored in `.coderadar.toml` under `[okfgraph] repo_id`.
- `coderadar init` defaults it to the canonical project root path with forward slashes (for example `C:/Users/Main/projects/app` or `/home/main/app`), persisted so moves remain explicit. Users may set a shorter stable ID.
- Every OKFgraph node key is scoped by `repo_id` so two repositories with the same relative path never collide.

### 4.2 Canonical entity ID

Format: `<relative-path>::<Qualified.name>` (file-only anchors may use `<relative-path>`).

- Normalize at both write boundaries: convert `\` → `/`, strip leading `./`, collapse duplicate `/`, reject absolute paths, drive prefixes, `..` escapes, empty paths, and newlines.
- Preserve case and Unicode exactly; do not lowercase.
- OKFgraph’s helper is idempotent: applying it to an already canonical ID returns the same string. Windows and POSIX callers mint identical `CodeEntity` keys.

### 4.3 Hash contract

BLAKE3 replaces application hashing in the new/migrated paths:

| Role | Construction |
|---|---|
| File state (`pre_hash`, `post_hash`, cache content key for non-Git) | `BLAKE3(derive_key("coderadar.file.v1"), raw_file_bytes)` |
| Cache header/config fingerprint | `BLAKE3(derive_key("coderadar.cache.v1"), canonical_config_bytes)` |
| Embedding body dedup | `BLAKE3(derive_key("coderadar.embed_body.v1"), embed_text.as_bytes())`, lowercase hex in `{model}#pp{V}#{hex}` |
| EditEvent chain `entry_hash` | `BLAKE3(derive_key("okfgraph.edit_event.v1"), canonical_event_bytes)` (see §5.5) |
| EditEvent `prev_hash` | raw previous `entry_hash`; 32 zero bytes for genesis |

Rules:

- BLAKE3 outputs are 32 bytes. In OKFgraph they are stored in `BLOB` columns; in JSON/API they are lowercase 64-char hex strings. Never accept uppercase or truncated digests.
- Git object IDs (`blob_oid`, commit SHA) are **opaque Git identifiers**; do not hash them with BLAKE3 or parse them as fixed-width beyond the repository’s object format.
- Existing OKFgraph v10 SHA-256 content addresses (`FileHash`, `DirHash`, `ImageAsset.content_hash`, converter caches, external-engine identity) stay legacy-internal and are not compared against BLAKE3 values. CodeRadar never reads them.
- CodeRadar persisted/cross-component hashes switch to BLAKE3: watcher/file stamps, mutation stale-write hashes, extraction/content hashes, embedding keys, cache stamps. Internal in-RAM clone LSH tokens may remain `xxh3` (never persisted or compared across the boundary); all gate outputs that change are re-recorded deliberately.
- `sha2` remains in OKFgraph only for its existing legacy paths; `xxhash-rust` may remain only for in-RAM clone fingerprints with no serialized/cross-component use.

---

## 5. OKFgraph 0.19.0 worker brief

**Base:** tag `v0.18.3` (not the stale local `dev_rust` checkout, which is at v0.15.0). Create a worktree/branch from the tag. Work entirely inside the OKFgraph repository; do not touch CodeRadar. Use the published crate name/version `0.19.0`.

### 5.1 Schema v11 (`src/lib.rs`, `src/store/mod.rs`)

OKFgraph 0.18.3 currently refuses any schema version other than 10 (`Store::validate_schema`); there is no migration runner yet. Add one:

- Bump `SCHEMA_VERSION` from 10 to 11.
- Add a `migrate_v10_to_v11()` path invoked by the writable owner (`open_or_create`/`open_writable` before `validate_schema`), wrapped in one transaction; it creates the new tables/indexes and updates `Meta.schema_version = 11`.
- Migration safety rules:
  - Run only while holding the process file lock (`fd_lock`) and the router write lock; refuse if another owner is live.
  - Do not rely on DDL rollback: every `CREATE ... IF NOT EXISTS` must be idempotent, and `Meta.schema_version` is updated only after every table/index statement succeeds. A crash before the version bump leaves a safely re-runnable v10→v11 migration; a crash after it leaves a complete v11.
  - Record `provenance.migrated_at`/`provenance.migrated_from` in `MetaText` for `doctor` reporting; `okf doctor` names schema version and migration state.
  - Add a v10 fixture DB test: read-only open refuses with the remedy; owner open migrates; reopen read-only succeeds; repeated owner open is a no-op; interrupted migration (simulated failure before version bump) re-runs cleanly.
- Read-only `Store::open` on a v10 database returns a clear error naming the remedy: start `okf serve` (writable owner) once to migrate. Preserve refusal of unknown/newer versions.
- Add tables to `NODE_TABLES`/`REL_TABLES` and `schema_ddl(dim)`; update the table-count test.

DDL (Ladybug/Kùzu dialect; `dim` is the configured embedding width):

```cypher
CREATE NODE TABLE IF NOT EXISTS CodeEntity (
    key STRING PRIMARY KEY,          -- <repo_id>|<canonical_id>
    repo STRING,
    canonical_id STRING,
    kind STRING,
    embedding FLOAT[dim],            -- optional; only when shared vectors enabled
    embedding_key STRING             -- {model}#pp{V}#{blake3}; NULL if unembedded
);

CREATE NODE TABLE IF NOT EXISTS Commit (
    key STRING PRIMARY KEY,          -- <repo_id>@<sha>
    repo STRING,
    sha STRING,
    committed_at INT64,              -- Unix seconds or micros, fixed once and documented
    message STRING
);

CREATE NODE TABLE IF NOT EXISTS EditEvent (
    event_id STRING PRIMARY KEY,     -- UUIDv7
    repo STRING,
    seq INT64,                       -- per-repo chain position, starts at 1
    session_id STRING,
    based_on STRING,                 -- "git:<sha>" | "event:<event_id>"
    op_kind STRING,                  -- replace_body | rename | update_signature |
                                     -- create_entity | update_file | external_edit | ...
    status STRING,                   -- Applied | RolledBack | RejectedStale | RejectedPolicy
    rationale STRING,
    file_path STRING,                -- repo-relative, forward slashes
    pre_hash BLOB,                   -- 32-byte BLAKE3
    post_hash BLOB,                  -- 32-byte BLAKE3; NULL on reject/rollback
    diff_patch STRING,
    recorded_at INT64,               -- server-stamped system time, immutable
    valid_from INT64,
    valid_to INT64,                  -- NULL while active
    prev_event_id STRING,            -- NULL for genesis
    prev_hash BLOB,                  -- 32 bytes, zeroes for genesis
    entry_hash BLOB                  -- 32-byte BLAKE3 chain digest
);

CREATE NODE TABLE IF NOT EXISTS Annotation (
    key STRING PRIMARY KEY,          -- <repo_id>|<annotation_id>|<version>
    repo STRING,
    annotation_id STRING,            -- annotation:<about>:<n> | comment:<about>:<n>
    kind STRING,                     -- annotation | comment
    about STRING,                    -- verbatim target/anchor string
    n INT64,                         -- minted sequence for (kind, about)
    branch STRING,                   -- legacy export field, default ""
    version INT64,                   -- 1-based revision ordinal
    body STRING,                     -- verbatim text for this revision
    valid_from STRING,
    valid_to STRING,
    retired BOOLEAN,
    recorded_at INT64
);

CREATE REL TABLE IF NOT EXISTS TRIGGERED (
    FROM Concept TO EditEvent
);
CREATE REL TABLE IF NOT EXISTS TARGETS (
    FROM EditEvent TO CodeEntity
);
CREATE REL TABLE IF NOT EXISTS SUPERSEDES (
    FROM EditEvent TO EditEvent,
    FROM Annotation TO Annotation
);
CREATE REL TABLE IF NOT EXISTS ANCHORED_IN (
    FROM EditEvent TO Commit
);
CREATE REL TABLE IF NOT EXISTS ABOUT (
    FROM Annotation TO CodeEntity
);
```

Notes:

- `TRIGGERED` originates from `Concept` (tasks/decisions are `Concept {type: "task" | "decision" | ...}` in 0.18.3; there is no `Task` node table).
- `CodeEntity` is merged lazily by `(repo, canonical_id)` with `kind`; `ABOUT` is created only when `about` resolves to a valid canonical entity id. The `Annotation.about` string always preserves legacy arbitrary targets (paths, `commit:…`, branch-scoped strings).
- Add the vector index for `CodeEntity.embedding` alongside existing indexes in the vector-extension setup (`code_entity_embedding`, cosine, same parameters as `Concept`).
- Add a batched chain-head lookup via `MetaText` key `provenance.head/<repo>` holding JSON `{seq, event_id, entry_hash_hex}`, or compute the head transactionally from `MAX(seq)`; pick one implementation and use it for both write and verify.

### 5.2 Canonicalization helper

Implement `normalize_canonical_id(&str) -> Result<String>` and `normalize_file_path(&str)` in the OKFgraph crate, with the §4.2 rules and unit tests for Windows/POSIX separators, `./`, `..` refusals, drive prefixes, Unicode, and idempotence. All provenance/annotation writes pass through it before node creation.

### 5.3 Single-writer, ops and client

OKFgraph already serializes writes through `Router::with_write_lock` (`src/ops/mod.rs`) and serves HTTP in `src/server/mod.rs`. New write ops must:

1. Be added to `OP_NAMES` and `WRITE_OPS` in `src/meta/ops.rs` (reads to `READ_OPS`); update `src/meta/ops.rs` consistency tests and the `OP_NAMES.len()` assertion in `src/ops/mod.rs`.
2. Be dispatched in `Router::call_inner` in `src/ops/mod.rs`; place implementation in a new `src/provenance.rs` (plus annotation logic) and use `Store::with_write_tx` for multi-row atomicity.
3. Keep `CONTRACT = "okf-ops/1"` (additive ops); `/health` automatically advertises the updated `OP_NAMES`.
4. Update the Python client `python/okfgraph/client.py` `OPS` tuple and any generated stubs/tests so the Python `OKFClient.call` whitelist accepts the new names. Do not add new Python-side logic.
5. Keep `okfgraph` crate’s `client-blocking` feature free of `store`/`lbug`, so CodeRadar can depend on the updated `0.19.0` client crate without linking Ladybug.

Op vocabulary (names use flat snake_case to match existing `OP_NAMES`; the `provenance_*` / `annotations_*` prefixes are the logical namespaces):

| Op | Kind | Params → result |
|---|---|---|
| `provenance_record_commit` | write | `{repo, sha, committed_at, message, paths?}` → `{commit_key, closed_event_ids}`; idempotent on `(repo, sha)`. If `paths` supplied, close only live events for those paths; otherwise close all live events for the repo. Sets `valid_to` and creates `ANCHORED_IN` edges to the commit. |
| `provenance_record_edit` | write | `{repo, head?: {sha, committed_at, message}, events: [event…]}` → `{event_ids, entry_hashes, closed_event_ids, commit_closed, head_seq}`. Appends one or more events atomically in chain order. If `head.sha` differs from the latest `Commit` for `repo`, performs the `record_commit` closure first (lazy HEAD check). Each event closes the previous active event for its target entity (`SUPERSEDES`) and sets `valid_to`. |
| `provenance_verify_chain` | read | `{repo}` → `{ok, length, head_event_id, head_entry_hash, errors:[{seq,event_id,reason}]}` |
| `provenance_edit_history` | read | `{repo, canonical_ids?, limit?, since?}` → events newest-first with target ids and rationale |
| `provenance_agent_blame` | read | `{repo, canonical_id}` → latest event per target/file plus full chain summary |
| `annotations_create` | write | `{repo, kind: "annotation"\|"comment", about, body}` → `{id, kind, about, n, body, open, repaired}`; mints `{kind}:{about}:{n}` with `n = max(existing n for kind+about)+1` including retired revisions |
| `annotations_revise` | write | `{repo, id, body}` → new revision node, closes prior `valid_to`, `SUPERSEDES` edge, returns `{id, version, body, open, repaired}` |
| `annotations_retire` | write | `{repo, id}` → `{id, retired, existed}`; closes live revision |
| `annotations_on` | read | `{repo, about, include_retired?}` → live annotation rows newest-first |
| `annotations_comments_on` | read | `{repo, about}` → live comment rows newest-first |
| `annotations_open_items` | read | `{repo, scope?}` → aggregated open task-list items with exact prefix semantics |
| `annotations_versions` | read | `{repo, id}` → full revision chain in chain order |
| `annotations_export` | read | `{repo}` → exact `coderadar.annotations.v1` document (`format`, `exported_at`, `rows[]`) |
| `annotations_import` | write | `{repo, document, on_conflict: "skip"\|"replace"}` → `{rows, versions, imported, skipped, verified}`; validate-before-write, read-back verify |
| `annotations_enrich` | read | `{repo, canonical_ids: [..]}` → `{by_id: {id: {annotations, comments, open_items, recent_edits}}}` in one batched op |
| `code_entities_upsert_embeddings` | write | `{repo, model, preprocess_version, items: [{canonical_id, kind, embedding_key, vector}]}` → `{upserted, skipped}`; validates dimension/key; lazy `CodeEntity` creation |
| `code_entities_search` | read | `{repo, vector, k, filter?}` → `{hits: [{canonical_id, score}]}` using HNSW |
| `code_entities_embedding_pins` | read | `{repo}` → `{model, preprocess_version, dimension, precision}` pins for the shared vector space |

### 5.4 EditEvent chain rules

- **Canonical serialization:** use `blake3::Hasher::new_derive_key("okfgraph.edit_event.v1")` and feed each field in this exact order, length-prefixed:
  `event_id`, `repo`, `seq` (i64 LE), `session_id`, `based_on`, `op_kind`, `status`, `rationale`, `file_path`, `pre_hash` (fixed 32 bytes), optional `post_hash` (1-byte presence flag + bytes), `diff_patch`, `recorded_at` (i64 LE), `valid_from` (i64 LE), optional `valid_to` (flag + i64 LE), `prev_event_id`, `prev_hash` (fixed 32 bytes). Strings are `u32 LE length || UTF-8 bytes`; null strings are `length = u32::MAX`. `entry_hash` itself is excluded.
- **Genesis:** `seq = 1`, `prev_event_id = ""`, `prev_hash = [0u8; 32]`.
- **Append:** under the single write lock/transaction, load head; verify caller `based_on` (`git:<sha>` well-formed or `event:<id>` points at an event in this repo); compute `prev_hash` from previous `entry_hash`; assign `seq = prev.seq + 1`; server-stamp `recorded_at`/`valid_from`; reject invalid enums or duplicate `event_id`.
- **Active interval:** for each targeted `CodeEntity`, close the prior active `EditEvent` (`valid_to = new.recorded_at`) and add `SUPERSEDES (new → old)`. `post_hash` may be NULL for `RejectedStale`/`RejectedPolicy`/`RolledBack`; `external_edit` carries the observed `pre_hash`/`post_hash` and is recorded before the next intended edit when CodeRadar detects a mismatch.
- **Commit closure:** `record_commit` is idempotent per `(repo, sha)`. Lazy head check in `provenance_record_edit` runs before appending when `head.sha` differs from the latest `Commit` node for that repo. `recorded_at` is immutable; `valid_to` closures are recorded in the event/commit transaction. `valid_to` is cleared only never (append-only history).
- **Verify:** walk events for `repo` ordered by `seq`; check contiguous seq, linkage (`prev_event_id`, `prev_hash`), recomputed `entry_hash`, head match, status/enums, and digest width. Return every failure, never stop at the first.
- **Tamper resistance:** no raw-Cypher write op exposes these tables; only the wrappers above create/close rows. Document that production stores `okfgraph.db` outside agent-writable sandboxes and rely on `okf serve` tokens.
- **Latency and batching:** CodeRadar wraps writes in a per-session `ProvenanceWriter` that coalesces every event produced by one logical operation/tool invocation (`batch_update`, validation failure + applied edit, `external_edit` + intended edit) into **one** `provenance_record_edit` HTTP call carrying an ordered `events` array. All mutating commands flush synchronously before returning so an agent never receives success for an unrecorded event. `provenance_record_edit` processes the whole array inside one `Store::with_write_tx` and one write-lock acquisition. If measured p95 HTTP+lock latency exceeds the agreed budget, add a bounded per-session queue/outbox as a separate change; do not make provenance best-effort by default.
- **Raw chat transcripts are a non-goal for v11:** the schema stores distilled agent memory (`Concept` tasks/decisions/thoughts), bounded `EditEvent.rationale`, and `Annotation` notes—not raw conversation messages/threads. A harness that wants transcript storage owns a separate future schema/migration; keeping bulk transcripts out preserves `Annotation`/`Concept` scan speed and `okfgraph.db` backup size.

### 5.5 Annotation parity and importer

Port the existing CodeRadar contracts into `okfgraph` write boundary, using the Rust implementation in `core_indexer/src/annotations.rs` as the oracle:

- ID grammar `annotation:<about>:<n>` / `comment:<about>:<n>`; `about` non-empty, no newline, not starting with `annotation:`/`comment:`. Sequence `n` is never reused, including retired rows.
- Annotation write-boundary linter (INV-14): task-list grammar validation with repair-or-refuse semantics; comments are free-form. Return `body`, `open` count, and `repaired` exactly as CodeRadar does. Port the existing test vectors (canonical forms, invalid shapes, repair cases) before switching CodeRadar.
- Each revision is one `Annotation` node; `versions` returns chain order; `annotations_on`/`comments_on` return live rows newest-first, excluding retired; `open_items(scope)` includes live annotations only and preserves the exact prefix rules (`a.py` matches `a.py` and `a.py::C`; `a.pyx` is separate; `a.py/` does not match).
- `annotations_import` accepts only `format == "coderadar.annotations.v1"`, validates every row/version before writing anything, preserves bodies verbatim, timestamps, `retired`, `branch`, `n`, and order, supports `skip` conflict behavior, and verifies read-back counts and sample/whole digests. Export must reproduce a document that re-imports cleanly.
- One-time migration helper may be exposed as a CLI/admin tool but the op is the contract.

### 5.6 Batched enrichment

`annotations_enrich` must not issue one query per entity. Use list parameters (`UNWIND $ids AS id`) across at most three batched queries (live annotation revisions, open task-list items, recent `EditEvent`s), returning a map keyed by `canonical_id` with empty lists for unknown IDs. Add a test asserting a 100-id batch produces bounded query work and exact results.

**Query plan (bounded round-trips, one op):**

1. **Resolve anchors.** Resolve `canonical_ids` through the canonicalizer and map them to `CodeEntity.key` values in `$keys`; a missing `CodeEntity` simply contributes empty lists (no lazy creation on reads).
2. **Live annotations/comments** (one query): match `Annotation` rows for `repo` whose `about` is in `$canonical_ids` and which are the latest non-retired revision; each row carries `about`, `kind`, `body`, `version`, `valid_from`. Group in Rust by `about`.
3. **Open task-list items** (one query/scan over the same matched live annotation rows, or a Rust pass over the step-2 bodies): extract `- [ ]` lines with line numbers using the same linter parser as `annotations_create`; never re-parse with a second grammar.
4. **Recent EditEvents** (one query): match `(e:EditEvent)-[:TARGETS]->(c:CodeEntity)` with `c.key IN $keys`, order per entity by `e.seq DESC`, keep the newest `N` (default 5) per canonical ID. Use one `UNWIND` batch, not one request per entity.
5. Shape `{by_id: {<canonical_id>: {annotations, comments, open_items, recent_edits}}}` in Rust; sorting is newest-first per list. Exact-match `about = canonical_id` is the default for symbol enrichment (preserve the existing `notes_for` contract); path/file scopes are not expanded implicitly.

### 5.7 Embedding contract and precision guard

- OKFgraph 0.18.3 already pins `embroider = "=0.17.1"`, `ort = "=2.0.0-rc.13"`, default model `google/embeddinggemma-2`, default dimension `512`.
- **Ownership:** CodeRadar — not OKFgraph — sets the required model and precision for its own OKFgraph database via CodeRadar configuration (`google/embeddinggemma-2`, dimension `512`, `precision = "int8"` on CPU). OKFgraph keeps its existing generic defaults (including generic `precision=auto`) and must make model/precision consumer-settable per database so other consumers can set their own defaults; do not hardcode CodeRadar's choices as OKFgraph global/CLI defaults.
- Ensure the `google/embeddinggemma-2` INT8 artifact resolves from `embroider 0.17.1` and that an explicit `precision = "int8"` pin is honored on CPU (CUDA may use `fp16`). Do not silently fall back to FP32 or another model/precision; when an explicit pin is unavailable, return an actionable error. Document that generic OKFgraph `precision=auto` stays unchanged for unrelated users; CodeRadar's configuration and integration fixtures set `int8` explicitly for CodeRadar's DB.
- Add `CodeEntity` embedding columns/index and the three `code_entities_*` ops from §5.3. `embedding_key` must match `{model}#pp{version}#{64 lowercase hex BLAKE3}`; upsert skips rows whose key is unchanged and refuses width mismatches against the stored schema dimension (`adopt_settings`/`schema_embedding_dim`). Store/read model+preprocess pins in `MetaText` and expose them via `code_entities_embedding_pins`.
- A vector search against a repo whose pins differ from the query model/version/dimension returns `BAD_VALUE`/`SEARCH_UNAVAILABLE`, never a silent mixed-space search.
- Add tests with a stub embedder / deterministic vectors for dedup skip, dimension mismatch, pin mismatch, and CPU precision selection; real-model tests stay opt-in like existing OKFgraph embedding tests.
- **Dimension-change policy:** `CodeEntity.embedding FLOAT[dim]` intentionally matches the existing `Concept`/`Chunk` schema coupling. A future model or MRL-dimension change requires an explicit schema migration (`v12`) that copies `CodeEntity` anchors and their edges into the new-width table and re-embeds; it is never implicit. `code_entities_embedding_pins` must report the pinned graph space, and readers refuse mismatches until that migration runs. If multi-model or mixed-dimension embeddings become a requirement, introduce a separate `CodeEntityEmbedding` node table keyed by `(model, preprocess_version)` in that later schema rather than widening this one.

### 5.8 Worker deliverables and gates

- Branch from `v0.18.3`; keep changes in OKFgraph repo only. Bump crate/package version to `0.19.0` (Rust workspace + Python binding metadata), update CHANGELOG.
- Tests: schema v10 fixture migrates to v11 and reopens; new table counts; canonicalization table tests; chain genesis/append/supersede/commit/lazy-close/tamper/verify tests; annotation parity vectors and v1 export/import round-trip; op HTTP round-trip through `okf serve` (`/ops/<op>`); Python `OPS` whitelist sync; batched enrichment; CodeEntity embedding dedup/dim/pin/precision; client-only feature build has no `lbug`/`ort` linked.
- Commands: `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace` (or repo’s documented gate), Python binding smoke tests per OKFgraph README, release/wheel build checks if touched.
- Handoff record: exact commit SHA, schema version, op list/param schemas, migration notes, any deviations from this brief.

---

## 6. CodeRadar implementation phases

### Phase 0 — Baseline and fixtures

**Work**

- Record gate baseline on `dev_okf` at `621ea6b`: `python rust/audit.py --quick --skip gate`, `python rust/cutover.py --verify`, and capture fixtures for history/annotations/search/embeddings.
- Add fixture repositories under `rust/golden/` (or `tests/fixtures/`):
  - history repo with branches, tags, merges, renames, added/deleted/modified files, old/new symbol names, CRLF files, an unborn-HEAD repo, and a non-Git directory;
  - annotation corpus covering annotations/comments, task lists, repair cases, retired rows, prefix scopes, export v1;
  - embedding golden vectors from `google/embeddinggemma-2` 512d INT8 on CPU (generated once by the integration harness when model cache is available; deterministic fixture hash/config tests do not require network).
- Add a small script/checklist so the OKFgraph worker and CodeRadar agent exchange op contract results without touching each other’s repositories.

**Exit gate:** baseline audit/parity outputs recorded; fixtures checked in without `.coderadar` stores or model binaries; no production code changed.

### Phase 1 — OKFgraph bridge, provenance and annotation migration

**Work**

- Add dependency `okfgraph = { version = "=0.19.0", default-features = false, features = ["client-blocking"] }` (now published on crates.io; the committed lock resolves the registry package and no `[patch.crates-io]` is committed). Wrap it in a small module `core_indexer/src/okf/` exposing:
  - discovery from `[okfgraph]` config (`db_path`/`url`, optional token file via OKFgraph client);
  - methods for every §5.3 op; typed error mapping (`OKF_UNAVAILABLE`, `BAD_VALUE`, …);
  - never opens/links the OKFgraph store.
- Add config `[okfgraph]` in `.coderadar.toml` and `init` template: `repo_id`, `db_path` (default `okfgraph.db` beside project), optional `url`.
- Implement provenance event construction in Rust:
  - BLAKE3 file hashes (`coderadar.file.v1`) for `pre_hash`/`post_hash`;
  - event IDs UUIDv7, `session_id` from env/config (`CODERADAR_SESSION_ID` or generated per process), `based_on` (`git:<sha>` from `gix` HEAD when clean/base known, else `event:<previous_event_id>`);
  - unified diff generation for `diff_patch`;
  - mutation path wrapper: after every `apply_plan`/`replace_body`/`update_signature`/`rename`/`create_entity`/`update_file` attempt, append the event with status (`Applied`, `RejectedStale`, `RejectedPolicy`, `RolledBack`);
  - stale-file detection: compare current file BLAKE3 with latest active `EditEvent.post_hash` fetched via `provenance_agent_blame`/local state; on mismatch append `external_edit` first (as part of the same `provenance_record_edit` batch), then the intended event;
  - lazy HEAD: read HEAD with `gix` before writes and pass `head` snapshot; explicit post-commit hook/command calls `provenance_record_commit` with changed paths.
  - `ProvenanceWriter` batching: collect all events for one logical operation/tool call and submit one `provenance_record_edit` request; flush synchronously before the command/tool returns. Record HTTP/lock latency in tests/fixture runs so a regression is visible before adding any async outbox.
- Annotation migration:
  - Add an adapter that keeps CodeRadar CLI/MCP surface (`annotations_on`, `comments_on`, `open_items`, annotate/comment/revise/retire/history, export/import) and delegates to OKFgraph ops; response shapes/rendering unchanged.
  - One-time migration command `coderadar migrate annotations --export annotations.json --okfgraph <db>` (`--store PATH` is a deprecated alias for `--export PATH`): accepts **only** a pre-exported `coderadar.annotations.v1` JSON document produced by the previous v0.16 install via `coderadar export-annotations --out annotations.json`, calls `annotations_import`, and verifies read-back counts, bodies, intervals and identities. It never reads SQLite, never renames/moves/deletes the JSON source, and reports `backup: null`; the user makes any legacy store backup manually before upgrading. Legacy SQLite input is refused with guidance.
  - During migration there is no dual-read or write fallback; annotation reads and writes go only through the OKFgraph owner (or return `OKF_UNAVAILABLE`).
  - Enrichment integration: `search`/`explore` call `annotations_enrich` in one batch for returned symbols; attach annotations/open items/recent edits; skip with warning when OKFgraph unavailable.
- Update `docs/INSTALL.md` and config docs for OKFgraph setup and ops.

**Exit gate (after OKFgraph 0.19.0 is available):** annotation parity suite against the exported corpus passes; edit chain E2E tests pass (`provenance_verify_chain` ok after mutations, rollbacks, external edits, lazy HEAD commit); CodeRadar 342-name surface unchanged; tests pass with OKFgraph unreachable for live code ops and with explicit errors for provenance ops.

### Phase 2 — `git_history.rs`, `gix` migration and disposable cache

**Work**

- Add `gix` dependency; migrate all `core_indexer/src/fs/git.rs` functions used by CLI (`git`, `git_blame`, `git_diff`, `git_is_clean`, branch/rev resolution, commit planning) from `git2` to `gix`; remove `git2` from `core_indexer/Cargo.toml`. Preserve error semantics (unknown revision/branch refusal, unborn HEAD behavior, ignored-file status semantics, CRLF raw bytes).
- Add `core_indexer/src/git_history.rs`:

```rust
pub struct GitHistory { /* gix::Repository + worktree root */ }

pub struct CommitInfo {
    pub sha: String,
    pub parents: Vec<String>,
    pub author_ts: String,
    pub committer_ts: String,
    pub message: String,
}

pub struct BlobRef {
    pub oid: gix::ObjectId,          // opaque; SHA-1 or SHA-256 per repo format
    pub mode: gix::object::tree::EntryKind,
    pub size: u64,
}

pub enum PathChange {
    Added { path: PathBuf, new: BlobRef },
    Deleted { path: PathBuf, old: BlobRef },
    Modified { path: PathBuf, old: BlobRef, new: BlobRef },
    Renamed { old: PathBuf, new: PathBuf, old: BlobRef, new: BlobRef, similarity: Option<u16> },
}

impl GitHistory {
    pub fn open(worktree: &Path) -> Result<Self, GitHistoryError>;
    pub fn head(&self) -> Result<Option<gix::ObjectId>, GitHistoryError>;
    pub fn commit(&self, rev: &str) -> Result<CommitInfo, GitHistoryError>;
    pub fn tree(&self, commit: gix::ObjectId) -> Result<BTreeMap<PathBuf, BlobRef>, GitHistoryError>;
    pub fn blob(&self, oid: gix::ObjectId) -> Result<Vec<u8>, GitHistoryError>; // raw bytes, CRLF preserved
    pub fn changed_paths(&self, old: Option<gix::ObjectId>, new: gix::ObjectId, renames: RenameMode)
        -> Result<Vec<PathChange>, GitHistoryError>;
    pub fn path_history(&self, path: &Path, follow_renames: bool)
        -> Result<Vec<PathCommit>, GitHistoryError>;
}
```

- Add `core_indexer/src/cache.rs` for extraction/ProjectedGraph caching:
  - File: `.coderadar/cache/graph.bin`, mode `0600`-equivalent, atomic temp-file write + rename, advisory lock to avoid concurrent writers; never backed up or migrated.
  - Format: magic `b"CRGRAPH\0"`, `cache_format_version: u16`, `extractor_version: u32`, `config_fingerprint: [u8; 32]` (BLAKE3 `coderadar.cache.v1` over canonical roots/exclude/resolution/framework config affecting output), then `postcard`-serialized payload and checksum/integrity trailer.
  - Key per file: `(blob_oid, relative_path, extractor_version)` inside Git repositories; working-tree files in a Git repo are hashed to their Git blob object ID with `gix`, so dirty files share the same key space as commits. Non-Git projects use `(blake3_hex(file bytes), relative_path, extractor_version)` in an explicitly tagged key variant (`ContentKey`).
  - Payload contains per-file extracted modules/stamps and serialized `ProjectedGraph` state needed to rebuild runtime indexes. Add `Serialize`/`Deserialize` derives (or a versioned cache DTO) to `ProjectedGraph` and entity structs in `types.rs`/`path_maps.rs`; rebuild transient reverse indexes on load if omitted.
  - On header mismatch, decode failure, checksum failure, or missing file: ignore/delete cache and rebuild from disk/Git. Never fail project open because of cache.
- Rewire history/snapshot reads off Macrame:
  - `as_of(at=...)` / `lookup_at`: resolve rev via `gix`, build full `ProjectedGraph` from tree + cache, run existing resolution cascade. `callers`/`upstream` at T work because it is a full graph; remove `TemporalUnsupported` for these paths.
  - `changes_between(t1, t2)`: diff Git trees via `gix`, extract only changed blobs (reusing cache), compute added/removed/modified/moved symbols with existing output/render shape. Rename detection uses gix rewrite tracking; `similarity` remains `Option<u16>` when not exposed.
  - `history_of(file)`: walk Git path history via `gix`; preserve current result shape.
  - `Snapshot.read_bytes`/`read_source`: committed snapshots read blob bytes directly via `gix` (raw bytes preserved); working-tree snapshot reads disk as today; historical bytes never require Macrame.
- Cold start/startup:
  - On startup, use `graph.bin` if header/fingerprint match; diff per-file stamps against disk (worktree) or tree (for `as_of`), re-extract only changed files.
  - For small repos, allow direct walk when cache is absent; keep behavior below ~550 ms target.
- Tests:
  - gix migration parity tests for every `fs/git.rs` function and CLI git command against fixture repos.
  - history tests: `as_of` old/new names and bytes, CRLF round-trip, branch/tag reads, `changes_between` added/removed/modified/renamed symbols, callers/upstream at T, unborn HEAD, non-Git directory, Windows/POSIX paths.
  - cache tests: reuse and invalidation per key; corrupt/truncated/version-mismatch rebuild; atomic write; non-Git fallback; cache never causes wrong graph.

**Exit gate:** all release-gate history proofs pass against `.git` with zero Macrame calls (verify via test instrumentation/feature flag or dependency audit); `gix` is the only Git dependency (`cargo tree -i git2` empty); cache tests green; existing gate outputs for non-history behavior unchanged.

### Phase 3 — Detach `macrame-db`, `libsql`, `fastembed`

**Work**

- Port remaining persistence consumers off Macrame/libsql:
  - `core_indexer/src/annotations.rs` (remove `open_diagnostic_conn`/`libsql::params!` raw queries; persistence goes through OKFgraph bridge; parsing/lint helpers remain or delegate to OKFgraph);
  - `core_indexer/src/storage.rs` (delete Macrame graph/blob/FTS/temporal glue; retain only what live runtime needs or move to cache/runtime modules);
  - `core_indexer/src/graph/cold_start.rs`, `indexing.rs`, `ingest.rs`, `persistence.rs`, `projection_ops.rs` (live updates mutate runtime graph + cache; no ledger writes);
  - embedding persistence: remove Macrame vector/archive calls; write code vectors to OKFgraph `code_entities_upsert_embeddings` (default `embedding.store = "okfgraph"`); optional `embedding.store = "local"` writes `.coderadar/cache/vectors.bin` (BLAKE3-keyed, disposable). Update `search_similar`/`search_hybrid` to query OKFgraph HNSW (or local cache mode) and refuse mismatched pins.
- Replace FTS5 keyword search (`concepts_fts`, `store-repair`, `rebuild_fts`, `rebuild-store`) with an in-memory lexical index built from `ProjectedGraph` on load/update (BM25-style scoring; preserve search JSON/text shapes and ranking parity where gated). No persisted lexical index.
- Switch embeddings:
  - Remove `fastembed` from `core_indexer/Cargo.toml`; add `embroider = "=0.17.1"` and align `ort = "=2.0.0-rc.13"`; adapt `embedding_model_variant`/`fastembed_model`/`embed_texts*` in `core_indexer/src/api.rs` to embroider with model `google/embeddinggemma-2`, `dimension = 512`, CPU `precision = "int8"` (CUDA `fp16` when configured), same query/document prompts/pooling as OKFgraph. Remove `fastembed`/`xxhash` from Python reference embedding path or delegate to native; update `pyproject.toml`/lock extraneous deps accordingly.
  - Bump `EMBED_PREPROCESS_VERSION` to `2`; change `embed_cache_key` to `{model}#pp{V}#{blake3_hex}` (`coderadar.embed_body.v1`); update `rust/coderadar/src/cli.rs` init template and `rust/coderadar/python/coderadar/config.py` defaults; update `rust/coderadar/src/port.rs`, `core_indexer/src/config_activation.rs`, and `rust/coderadar/python/coderadar/embedding/dedup.py`.
  - Update `rust/embedding_parity.py`/audit embedding check to Gemma 2 INT8 512d or replace with deterministic contract tests; never load PyTorch.
- Remove dependencies: `macrame-db`, `libsql` from `core_indexer/Cargo.toml`; drop `git2`; drop `fastembed`; remove direct `bincode` if it only came from Macrame. Verify `cargo tree` contains none of `macrame`, `libsql`, `git2`, `fastembed`, `torch`.
- Remove persisted CodeRadar database artifacts: `coderadar.db.blobs/`, `coderadar_archive.db` handling, and the legacy runtime SQLite store. `[database] path` is still accepted with a deprecation warning and mapped to the disposable cache/runtime; it is never opened as a database. An old `.coderadar/store/coderadar.db` is never opened by the runtime or by the migration command (which reads pre-exported JSON only).
- Update tests/gate for removed Macrame assumptions; ensure Python shim/CLI (`_native`, console entry) works without Python runtime deps.

**Exit gate:** `cargo tree` clean of removed deps; `python rust/audit.py` all checks green (with updated embedding/gate fixtures); `cargo test --workspace` / targeted Python suites pass; release wheel + sdist build and pass `scripts/verify_bundled_assets.py`; binary runs a fresh fixture end-to-end without Macrame/libsql and talks to OKFgraph 0.19.0 for annotations/provenance/embeddings.

### Phase 4 — Surface cleanup, docs, release

**Work**

- Remove obsolete CLI/MCP operations and their commands/skills/tests: `ingest_history`, `ingest_status`, `verify_history`, `backfill_commit_index`, `backfill_commit_messages`, `archive`, `store-repair`, `rebuild-store`. Keep annotation ops as proxies per decision 11.
- Update `tests/test_surface_parity.py`, `tests/test_mcp.py`, `tests/test_skill_drift.py`, `rust/coderadar/python/coderadar/skills/`, bundled docs, `docs/ARCHITECTURE.md`, `docs/QUICKREF.md`, `docs/INSTALL.md`, `README.md`, `CHANGELOG.md`, `rust/CLOSURE_PLAN.md`/`PORT.md` as appropriate.
- Add/record decision-register entry in OKFgraph for: Git+gix history, ephemeral graph cache, OKFgraph provenance/annotations, BLAKE3 contract, Embroider/Gemma 2 INT8.
- Release packaging/version: bump workspace CodeRadar version to `0.17.0`; run `scripts/check_tag_version.py`; ensure release workflow still builds wheel/sdist and checks bundled assets; update CI matrix (Ubuntu/Windows/macOS) for removed deps, gix, embroider/ort, and OKFgraph client crate.

**Exit gate:** full audit `python rust/audit.py` green; `python rust/cutover.py --verify` 4/4; release wheel/sdist build on all three OS (or CI); docs/skills drift tests green; surface counts updated only for intentionally removed ops.

---

## 7. Verification matrix

| Check | When | Command / gate |
|---|---|---|
| Formatting | every phase | `cargo fmt --all -- --check` |
| Clippy | every phase | workspace clippy (see `rust/audit.py`) |
| Rust tests | every phase | `cargo test --workspace` (or `python rust/audit.py` test check) |
| Port gate | Phase 2/3/4 | `python rust/audit.py` (4205 recorded cases; regenerate only for intentional hash/model/surface changes) |
| CLI parity | Phase 1/2/4 | `python rust/cli_parity.py` / `python rust/audit.py` |
| MCP conformance | Phase 4 | `python rust/mcp_conformance.py` |
| Python surface | Phase 1/4 | `python rust/import_surface.py --check` (324/324 names unless deliberate removal) |
| Cutover fixture | every release | `python rust/cutover.py --verify` (4/4) |
| Packaging | Phase 3/4 | `maturin build`/`maturin sdist` + `scripts/verify_bundled_assets.py` + wheel install smoke |
| Clean-machine smoke | Phase 3/4 | `python rust/smoke.py` |
| OKFgraph tests | worker | OKFgraph workspace fmt/clippy/test + Python binding smoke |
| Migration | Phase 1/3 | v10→v11 fixture open/migrate/reopen; annotations v1 export/import read-back |
| Dependency audit | Phase 2/3 | `cargo tree -e normal \| grep -E 'macrame-db\|libsql\|git2\|fastembed'` returns no lines |

Targeted Python tests during migration: `PYTHONUTF8=1 PYTHONPATH="D:/User/Documents/Rust/coderadar/py_agent/src;D:/User/Documents/Rust/coderadar/.testdeps" python -m pytest tests/... -q --no-header` (environment-specific; CI uses its own install).

---

## 8. Migration, rollout and rollback

1. **Pre-flight:** run OKFgraph 0.19.0 `okf serve` for the project DB (schema migrates v10→v11 on first writable open); back up `okfgraph.db` by stopping the owner and copying the file.
2. **Annotations:** in the previous v0.16 install run `coderadar export-annotations --out annotations.json` (optionally copying `.coderadar/store/coderadar.db` plus `-wal`/`-shm` as a manual backup). In v0.17 run `coderadar migrate annotations --export annotations.json --okfgraph okfgraph.db`; it imports via `annotations_import` and verifies read-back counts, bodies, intervals and identities. The JSON source is read in place and is never renamed, moved or deleted; legacy SQLite stores are refused unless pre-exported to JSON.
3. **Graph/history:** CodeRadar starts with empty/rebuildable `.coderadar/cache/graph.bin`; history is read directly from `.git`. No prior Macrame history state is migrated (old ledger is not authoritative once Git owns history).
4. **Provenance:** enable mutation event recording after OKFgraph bridge health check; verify `provenance_verify_chain` returns `ok` on a fixture and on a real mutation; if OKFgraph is unavailable, mutations still apply but the CLI/MCP reports a warning/error record per policy.
5. **Rollback:** after Phase 3 there is no dual-read or fallback store. Rollback means reinstalling the last v0.16 wheel/binary and restoring your own backups of `.coderadar/store` and the pre-migration `okfgraph.db` taken while its owner was stopped. Do not attempt dual-write back from OKFgraph to the old store.
6. **Artifacts:** docs updated in Phase 4; no new generated binary/model files committed; cache/backup/DB files remain gitignored.

---

## 9. Risks and mitigations

| Risk | Mitigation |
|---|---|
| OKFgraph 0.19.0 unavailable while CodeRadar PR waits | Resolved: OKFgraph 0.19.0 is published on crates.io and the committed `Cargo.lock` resolves the registry package; no local `[patch.crates-io]` is committed. |
| OKFgraph schema migration breaks existing v10 DBs | Transactional `migrate_v10_to_v11`, read-only refusal with remedy, fixture v10 DB test, backup instruction. |
| `gix` feature/behavior gaps vs `git2` (blame, status, renames, unborn HEAD, SHA-256 repos) | Fixture parity tests before removing `git2`; keep explicit error mapping; remove `git2` only in final commit of Phase 2. |
| Embedding runtime mismatch (`ort` rc.13 vs rc.15, tokenizers/C++ CRT, model download/offline) | Align versions with `embroider 0.17.1`; lockfile check; opt-in model test plus deterministic stub tests; CI cache/prefetch policy; CPU INT8 verified in tests. |
| Semantic/ranking drift from model switch + BLAKE3 keys | Bump preprocess version; update dedup keys; re-record embedding parity/gate fixtures intentionally; never reuse old vectors under new model. |
| Annotation semantic drift during migration | Port test vectors into OKFgraph first; dual-read/export/import verification; keep proxy shapes; don’t persist until write boundary parity gate passes. |
| Provenance chain tampering/concurrency | Single `okf serve` writer + write lock + one transaction per append; server-stamped timestamps; `verify_chain` checks every link; store outside agent sandbox. |
| Out-of-band `git commit`/external editor changes | Explicit `record_commit` hook + lazy HEAD check in `record_edit`; file-hash mismatch emits `external_edit` before next event. |
| Rapid mutation bursts serialize on OKFgraph write lock/HTTP | One HTTP `provenance_record_edit` call with batched events per logical operation; one transaction; measure p95 latency; optional outbox only if budget is exceeded. |
| Large transcripts would bloat `Annotation`/`Concept` scans | Explicit non-goal: compress agent intent into `EditEvent.rationale` or a `Concept`; no raw chat tables in v11. |
| Model/MRL change invalidates `FLOAT[dim]` columns | Loud pin mismatch via `code_entities_embedding_pins`; explicit v12 migration copies anchors/edges and re-embeds; never silently mix spaces. |
| Windows path/CRLF issues | Canonical ID normalizer tests; raw blob bytes via gix; PowerShell/bash CI matrix. |
| Macrame removal breaks obscure runtime paths | Phase 3 dependency/feature flag; grep every `macrame`/`libsql`/`diagnostic_conn`/`concepts_fts`; full audit/gate before deleting store. |
| Cache corrupt/wrong after binary upgrade | Versioned header (cache/extractor/config), atomic writes, checksum, fallback rebuild; cache never durable. |

---

## 10. Execution order

1. **Worker (OKFgraph):** branch from `v0.18.3` → implement §5 (schema v11, canonicalization, single-writer ops, EditEvent chain, annotation parity/importer, enrichment, embedding guard) → deliver OKFgraph 0.19.0 + handoff SHA.
2. **CodeRadar Phase 0:** freeze baseline and fixtures (can run in parallel with worker).
3. **CodeRadar Phase 1:** bridge + provenance wiring + annotation proxy/migration against OKFgraph 0.19.0.
4. **CodeRadar Phase 2:** gix migration of `fs/git.rs` + `git_history.rs` + `postcard` cache; switch history reads off Macrame.
5. **CodeRadar Phase 3:** port annotations/storage/graph persistence off `libsql`/`macrame-db`; switch embeddings to `embroider`/Gemma 2 INT8/512d/BLAKE3; delete removed deps.
6. **CodeRadar Phase 4:** surface cleanup, docs, release/version bump, full gates and packaging.
7. **Release:** OKFgraph 0.19.0 published first (done); CodeRadar v0.17.0 pins it exactly with a registry-sourced lock; verify `okf serve` + installed CodeRadar binary end-to-end on a fresh fixture and on this repository.

---

### Appendix A — CodeRadar file-level change map

| Area | Files |
|---|---|
| Git history/cache | `core_indexer/src/git_history.rs` (new), `core_indexer/src/cache.rs` (new), `core_indexer/src/fs/git.rs`, `core_indexer/src/types.rs`, `core_indexer/src/graph/path_maps.rs`, `core_indexer/src/lib.rs`, `core_indexer/src/api.rs` |
| Provenance/annotations bridge | `core_indexer/src/okf/` (new), `core_indexer/src/annotations.rs`, `core_indexer/src/mutation/`, `core_indexer/src/lib.rs`, `rust/coderadar/src/cli.rs`, `rust/coderadar/src/port.rs` |
| Detach Macrame/libSQL | `core_indexer/src/storage.rs`, `core_indexer/src/graph/{cold_start,indexing,ingest,persistence,projection_ops}.rs`, `core_indexer/src/annotations.rs`, `core_indexer/Cargo.toml` |
| Embeddings | `core_indexer/src/api.rs`, `core_indexer/src/config_activation.rs`, `core_indexer/src/graph/config.rs`, `rust/coderadar/src/cli.rs`, `rust/coderadar/python/coderadar/config.py`, `rust/coderadar/python/coderadar/embedding/dedup.py`, `rust/embedding_parity.py` |
| Docs/skills/release | `docs/ARCHITECTURE.md`, `docs/INSTALL.md`, `docs/QUICKREF.md`, `README.md`, `CHANGELOG.md`, `tests/test_*`, `rust/audit.py`, `rust/coderadar/python/coderadar/skills/`, `.github/workflows/` |

### Appendix B — OKFgraph 0.19.0 worker file map

| Area | Files (tag `v0.18.3` layout) |
|---|---|
| Schema v11 | `src/lib.rs`, `src/store/mod.rs` |
| Ops registration/dispatch | `src/meta/ops.rs`, `src/ops/mod.rs`, `src/provenance.rs` (new), `src/server/mod.rs` (verify no change needed / route generic) |
| Client/Python sync | `python/okfgraph/client.py`, `python/okfgraph/router.py` (if needed), Python tests |
| Model/embedding pins | `src/embed/mod.rs`, `src/settings/table.rs` (tests/docs), `Cargo.toml` (already `embroider = \"=0.17.1\"`, `ort = \"=2.0.0-rc.13\"`) |
| Tests/release | OKFgraph workspace tests, Python binding tests, `Cargo.toml`/lock version `0.19.0`, `CHANGELOG.md` |

### Appendix C — Canonical `EditEvent` byte encoder (reference)

The worker must implement one encoder shared by write and verify; tests pin golden digests.

```text
hash = blake3::Hasher::new_derive_key("okfgraph.edit_event.v1")

write_str(s):            u32_le(len(s.utf8)) || s.utf8
                         (absent string: u32_le(0xFFFF_FFFF))
write_opt_bytes(opt):    u8(0) for None; u8(1) || bytes for Some
write_i64(n):            i64_le(n)
write_opt_i64(opt):      u8(0) for None; u8(1) || i64_le(v) for Some

write_str(event_id)
write_str(repo)
write_i64(seq)
write_str(session_id)
write_str(based_on)
write_str(op_kind)
write_str(status)
write_str(rationale)
write_str(file_path)
write_fixed_bytes(pre_hash, 32)
write_opt_bytes(post_hash)        // Some is exactly 32 bytes
write_str(diff_patch)
write_i64(recorded_at)
write_i64(valid_from)
write_opt_i64(valid_to)
write_str(prev_event_id)          // "" for genesis
write_fixed_bytes(prev_hash, 32)  // zero-filled for genesis

entry_hash = hash.finalize().as_bytes()   // 32 bytes, stored as BLOB
```

Validation on append/verify: `pre_hash` is always 32 bytes; `post_hash` is either absent or 32 bytes; `prev_hash`/`entry_hash` are 32 bytes; `seq` is contiguous per repo; `prev_event_id`/`prev_hash` equal the previous event (or genesis values); `entry_hash` recomputes exactly. Hex form is lowercase; imports/JSON reject uppercase or truncated digests.

### Appendix D — Batching/queue behaviour summary for CodeRadar

- `ProvenanceWriter` owns the ordered event buffer for one command/tool call and the per-session ID.
- Mutating commands call `record(...)` for every attempted/applied/external event, then `flush()` once before returning; `batch_update` emits one flush for the whole batch.
- On HTTP/lock failure: the command returns the mutation outcome plus an explicit provenance failure/warning; the event buffer is not silently dropped. Reliable background retry/outbox is a separate follow-up gated on measured latency/availability needs.
- No raw transcript is sent to OKFgraph; only the bounded fields in the `EditEvent` record and `Concept`/`Annotation` payloads.

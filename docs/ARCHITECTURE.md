# CodeRadar Architecture

> **Living document.** Baseline: v0.16.0 (`dev`), `macrame-db` 0.22.0,
> store schema v29. Update with feature commits the way `CHANGELOG.md` is
> updated — a section that describes behavior the code no longer has is a bug.
> Design *history* (why things are the way they are) lives in the
> [decision register](#16-decision-index) and the OKFgraph knowledge base
> (§15); this file describes the system as it is.

CodeRadar is a **code graph with a temporal ledger**: it indexes a source tree
into entities and relations, serves them to agents and humans over three
surfaces (MCP, CLI, Python), rewrites code through guarded mutations, and
keeps full source history as content-addressed blobs so any past state can be
read back byte-for-byte.

Five ideas explain most of the design:

1. **AST-only resolution works.** No Stack Graphs, no LSP in the hot path
   (DR-1, DR-2). Tree-sitter grammars + a language-aware resolve cascade
   reach 100/100 precision/recall on the benchmark corpus.
2. **Honesty over coverage.** A missing capability raises a named error; it
   never returns plausible fiction. The error taxonomy (§8) is part of the
   architecture, not an afterthought.
3. **One name per operation.** Every graph operation is `coderadar_<op>`
   (MCP), `coderadar <op>` (CLI), `CodeGraph.<op>()` (Python) — pinned by
   parity tests, so one fix in `ops` reaches all three surfaces (DR-17).
4. **Macrame owns time; CodeRadar owns code.** The `macrame-db` ledger is the
   temporal engine (bitemporal assertions, state folds, blobs). CodeRadar
   never re-implements folding, scanning, or hashing around it.
5. **History is bytes, facts are rows.** Full file generations live as
   SHA-256 blobs; the ledger holds facts + digests. Diffs compute on read.

---

## 1. System map

```
┌─ Surfaces ──────────────────────────────────────────────┐
│  MCP server (27 coderadar_* tools)  ·  CLI (click)       │
│  Python: CodeGraph facade  ·  coderadar/skills (bundled) │
└───────────────────────┬─────────────────────────────────┘
                        │  one shared op layer
┌─ Python agent ────────▼─────────────────────────────────┐
│  ops.py (OPERATIONS, validated args, errors)            │
│  coldstart · resolvers · framework · query · embedding  │
│  mutation guard · render · visualizers · config          │
└───────────────────────┬─────────────────────────────────┘
                        │  PyO3 (dicts across the boundary, DR-4)
┌─ Rust core (_core) ───▼─────────────────────────────────┐
│  extract (single-pass, 41 grammars) → resolve → graph   │
│  smells · clones · deadcode · cfg · centrality          │
│  query engine · mutation plans · snapshots              │
└───────────────────────┬─────────────────────────────────┘
                        │
┌─ Stores ──────────────▼─────────────────────────────────┐
│  Macrame ledger (bitemporal facts)  ·  SQLite hot store │
│  blob files (sha256)  ·  archive file (cold)            │
│  concepts_fts (FTS5)  ·  embedding table (Phase 1: key) │
└─────────────────────────────────────────────────────────┘
```

Process model: indexing and serving are **library calls in one process**.
The CLI builds (or cold-loads) the graph per invocation; the MCP server holds
it warm and refreshes incrementally. There is no daemon, no second server —
multi-project work is one server + `coderadar_set_project`, never two servers
(BUGS_QUIRKS #7).

---

## 2. Repository layout

```
CodeRadar/
  core_indexer/                 # Rust crate (PyO3 module `coderadar._core`)
    src/
      lib.rs                    # _core module root: analyze/traverse/blob/…
      ffi_convert.rs            # PyO3 dict converters (boundary types)
      ffi_config.rs             # set_config from Python-side TOML
      ffi_git.rs                # worktree_clean / blame / changed_files
      ffi_watcher.rs            # file-watcher start/next/stop batches
      ffi_synthetic.rs          # synthetic edges/routes/embeddings/modules
      types.rs                  # entity/edge/import-kind enums, ByteSpan
      storage.rs                # ledger access, blobs, FTS, archive, repair
      extract/                  # single-pass cursor: walker, tagger,
                                # single_pass, spans, decorators, docstring
      graph/                    # call_graph, import_graph, inheritance, mro,
                                # receiver_types, module_resolution,
                                # resolve_calls, cfg, centrality, embeddings,
                                # config, indexing, persistence, cold_start,
                                # projection_ops, deadcode/, tests/
      resolve/                  # orchestrator, import_graph, cache, signature
      query/                    # grammar.pest + grammar.rs + exec + schema
      mutation/                 # plan/apply: edit, indent, write_guard
      smells/                   # engine + rules/ (12 rules)
      clones/                   # tokens, minhash, lsh_index, apted
      scaffold/                 # scaffolding detector + secrets
      scoring/  fs/             # scoring helpers; git + watcher backends
      update/                   # wal.rs (tombstoned; see DR-6)
    queries/*.scm               # 41 tree-sitter query files
  rust/coderadar/src/         # standalone binary + PyO3 `_native` facade/CLI/MCP
  rust/coderadar/python/      # installed wheel shim package (only shipped Python)
  py_agent/src/coderadar/     # reference Python implementation (tests/diff only, not shipped)
    __init__.py                 # CodeGraph facade, Snapshot, errors
    ops.py                      # OPERATIONS: validated shared op layer
    cli.py                      # click CLI (graph ops + local-only cmds)
    mcp/server.py               # 35 tools, thin over ops
    coldstart.py                # ledger load + changed-files refresh
    config.py                   # .coderadar.toml (pydantic, §12)
    resolvers/ framework.py     # L2–L4 cascade + framework routes (DR-10)
    query/                      # query-language client
    embedding/                  # dedup keys, model agreement, bulk set
    mutation/                   # apply pipeline, tool_router (named seam)
    render.py  visualizers/     # human + JSON output, graph diagrams
    excludes.py markers.py      # ignore rules, entity markers
    project_state.py            # cwd-rooted serving state, reindex-on-demand
    agent/graphrag.py           # named seam → P2 context work
    lsp/pool.py                 # named seam → L4 override (DR-2/DR-16)
    skills/coderadar-{mcp,cli}/  # bundled agent skill truth (P2, wheel)
  tests/                        # 1157 Python tests + Rust 503 (lib + integ)
  docs/                         # live set only (see §15)
```

`lib.rs` was split per DR-28 (4,750 → ~3,700 lines): bindings stay,
converters/git/watcher/config/synthetics live in `ffi_*`.

---

## 3. The Rust core (`coderadar._core`)

PyO3 functions, grouped by job. Dicts cross the boundary (DR-4); the Python
side never touches ledger handles.

- **Index:** `analyze` (full walk), `update_file` / `remove_file`
  (incremental), `default_excludes`, `indexed_root_py`, `is_path_excluded`.
- **Traverse/lookup:** `traverse`, `traverse_unresolved`,
  `unresolved_targets`, `callers_of`, `callees_of`, `call_sites`,
  `lookup_entity`, `lookup_entity_at(s)`, `normalize_timestamp`,
  `graph_stats`, `index_edge_stats`, `module_children`.
- **History/blobs:** `blob_get`, `blob_stats`, `entity_source_ref_at`,
  `archive`.
- **Search:** `search_entities`, `search_symbols` (FTS5), `search_similar`
  (vectors), `query_graph` (query language).
- **Analysis:** `get_smells`, `find_dead_code`, `rank_by_centrality`,
  `find_clones`, `find_scaffolding`.
- **Mutations:** `plan_body_replacement`, `plan_signature_update`,
  `plan_rename`, `plan_create_entity`, `apply_mutation`.
- **Snapshots/ops:** `load_snapshot`, `store_repair`, `set_config`.
- **Local-only:** `git_*` (3), watcher (3), synthetic registration (edges,
  routes, embeddings, star exports) — test and route scaffolding.

---

## 4. The Python layer

- **`CodeGraph`** (`__init__.py`) — the facade. Owns the serving state:
  already-serving means cwd-rooted; `reindex` on demand; `ensure_ready`
  bounded wait with warming-vs-hung log signal. `Snapshot` objects serve
  history: `read_bytes` (exact bytes-at-T) vs `read_source` (display form).
- **`ops`** — `OPERATIONS` (27 names) with validated arguments and the
  shared error taxonomy. One fix here reaches MCP + CLI + Python.
- **`coldstart`** — `build_graph`: load the ledger, then refresh only
  changed files. Stale load + changed-files-only is the pinned discipline
  (§3.2); `full` or config mismatch forces a re-walk.
- **`resolvers` + `framework`** — the L2–L4 cascade (imports → framework
  routes → signatures) over the Rust-resolved base. Routes are canonical
  `route` concepts with persisted route→handler edges (DR-10).
- **`query/`** — client for the query language (the bundled
  `coderadar/docs/query-language.md` is generated from the grammar; drift is
  a test failure. Read it with `coderadar docs query-language` or the MCP
  resource `docs://query-language`).
- **`embedding/`** — Phase 1 contract (DR-11): dedup key
  `{model}#pp{PREPROCESS_VERSION}#{xxh3}`, write/query dimension gates,
  embed-what = signature + docstring, `recompute` flag on every surface.
  Default model `BAAI/bge-small-en-v1.5`, dim 384, single process-wide
  agreement, per-model tables (`embeddings_<model>`, DiskANN) + ledger
  hashes + cold-start rehydrate + RRF hybrid, all landed on dev_0.13
  (DR-11 slices 1–4).
- **`mutation/`** — guarded disk attempts with post-write verification,
  installed-only compensation, and facade-verified synchronization (public
  `Applied`/`RolledBack`/`RejectedStale`/`RejectedPolicy`/
  `ApplyIncomplete`/`RollbackIncomplete`; BUGS_QUIRKS #1, DR-35).
  `tool_router.py` is a named seam for P2 routing (DR-16).
- **`render` / `visualizers`** — human and JSON output; diagrams fail loudly
  instead of drawing fiction (open-items §3.2 lineage).
- **`excludes`, `markers`, `project_state`** — ignore rules, entity markers,
  cwd-rooted serving state.
- **`agent/graphrag.py`, `lsp/pool.py`** — kept as named seams with wiring
  triggers in their headers (DR-16); neither is on any hot path.
- **`mcp/server.py`** — 35 tools, thin over `ops`, plus server instructions
  (language count, staleness guidance — README-tested).
- **`cli.py`** — graph ops plus local-only commands (`init`, `visualize`,
  `shell`, `git`, `exclude`, `watch`, `load-snapshot`, `store-repair`,
  `--delete`); CLI text never names `coderadar_*` tools (surface verdict).

---

## 5. Data model

**Concepts** (ledger facts, forward-slash canonical ids — DR-19): `module`
(whole file), `function`, `class`, `constant`, `import`, `field`, `route`
(Django/Flask/FastAPI/Express/Rails route → handler), `type_alias`.
Internal: `EmbeddingVec`, `ProjectedGraph`.

**Edges** — all nine kinds are populated (`contains` structurally, the other eight asserted):

| Kind | Populated? | Notes |
|---|---|---|
| `contains` | yes (structural) | module → members |
| `calls` | yes | asserted + external + unresolved + route shares (DR-32) |
| `imports` | yes | incl. `FromImport` / `ModuleImport` / `StarImport` / `RelativeImport` |
| `extends` | yes | classes only (since dev: interfaces split to IMPLEMENTS, §2.6) |
| `overrides` | yes | |
| `implements` | yes (dev) | partitioned by target declaration; TS/Java/C#/PHP |
| `decorates` | yes (dev) | unique tier hits over classes+fns; builtins/ambiguous none |
| `instantiates` | yes (dev) | Constructor targets; overlaps CALLS, does not partition |
| `references` | yes (dev) | resolved_refs (callbacks/values); never CALLS — kind list complete |

`graph_stats` breaks out asserted / external / unresolved / route shares —
the outer number and the ledger rows disagree by category, never by loss
(DR-32: "which count is truth" was a category error).

**Identity & spans.** Ids are canonical forward-slash paths + symbol scope;
legacy spellings resolve via fallbacks. Spans are tree-sitter extents
(`ByteSpan`); byte offsets are the merge key for mutation verification.

**`extra.coderadar.source_blob`.** The file module concept carries
`{digest (sha256 hex), format: 1}` — digest ONLY, never bytes. Put-then-assert
ordering: bytes land before the digest fact (DR-25). Cumulative `BLOB_STATS`
reset on analyze/load.

---

## 6. Indexing pipeline

1. **Walk** the tree minus excludes (default belt + TOML + secret patterns).
   Steady state performs **zero walks** — routes and config are loaded, not
   scanned (§1.3).
2. **Single-pass extraction** (DR-8): one `QueryCursor` pass per file emits
   entities, spans, docstrings, decorators, and raw call/import events.
   41 tree-sitter grammars; Tier-1 (12: Python, PHP, JS, TS, Kotlin, Go, Rust,
   Ruby, Java, C++, C, C# — signature-tested) vs Tier-2 (29, best-effort).
3. **Module resolution**: dotted-name lookup with suffix-winner ranking
   (same-language → smallest id, DR-14); conventional `@/~/` → `src/`
   aliases (custom tsconfig/pyproject maps are 0.13: §2.5); Rust `use`
   parsing with groups/globs/aliases and `crate`/`super`/`self` roots,
   `a::b::c` dual edges, `Self::assoc` and `Enum::Variant` (DR-13).
   Python method dispatch stays unresolved without trait-impl attribution
   (documented, out of scope).
4. **Call resolution cascade**: L1 AST facts → L2 imports → L3 framework
   routes → L4 signatures (L5 LSP planned, pool kept as seam). Star imports
   bind top-level functions; glob `use` binds modules.
5. **Assert** entities + edges to the ledger with `valid_from = now`
   (index time ≈ world time, pragmatic and documented), and put source
   generations as blobs when `store_source_blobs` (default on, DR-30).
6. **Incremental**: `update_file` re-extracts one file and retracts its
   facts; `reindex` re-reads `.coderadar.toml` (exclude changes force a
   full walk via `indexed_config.json`, DR-31) and retracts on probe.

---

## 7. Storage & history

One store directory, four artifacts:

```
.coderadar/store/
  coderadar.db            # Macrame ledger (facts) + SQLite hot tables
  coderadar.db.blobs/     # content-addressed generations (sha256 filenames)
  coderadar_archive.db    # cold generations + archivable ledger rows
  indexed_config.json     # honored excludes (DR-31 staleness tripwire)
```

- **One engine per store path, per process.** Every `CodeGraphStore::open`
  of a path already open in this process joins the live handle instead of
  opening a second `Database`. Two reasons, both measured: libSQL refuses a
  second open on a live path on POSIX (`SqliteFailure(5, "database is
  locked")`, silent on Windows), and an engine shutdown is a process-final
  act — closing one of two engines leaves the other answering current reads
  but losing the rows the close folded into its snapshot (and the same for a
  later-open store, even on another path). So the registry hands out shared
  handles and nothing closes a store mid-process; the engine's write actor
  keeps the file open until the process ends, which is why `ops.rebuild`
  moves the file before opening anything and refuses a loaded graph.
- **The ledger is bitemporal.** `valid_from/valid_to` = world time,
  `recorded_at` = learned time. Code history means **recorded time**:
  `reconstruct(T)` folds facts with `recorded_at <= T` (`bfs_over_state`).
  Production never walks the ledger temporally without the fold (DR-9) —
  the rename-fixture reproducer proves why: live projection wears current
  names, `as_of_recorded` alone misses retired edges.
- **Reads at T.** `Snapshot.find` folds once per call (empty-symbols skips
  the fold; non-empty storeless raises). Topology AND bodies come from the
  one reconstruct — no loader temporal reads (fixture `repro_walk_retired`
  pins this; rename the fixture and re-prove).
- **Blobs.** Full file bytes per generation, sha256-addressed, xxh3 for
  staleness. `read_bytes` = exact bytes-at-T (CRLF on Windows preserved);
  `read_source` = display form. Missing blob → `ContentUnavailable`
  (names the digest); absent-at-T → `None`. Never confused (§3.0).
- **Retention.** `archive_after_days` = days-hot cutoff, or an explicit
  `cutoff` stamp; only `CodeGraph.archive()` / `ops.archive()` moves bytes
  (analyze never auto-archives). Cold blobs land in `cold.blobs` inside the
  `<store-stem>_archive.db` sibling, alongside archivable ledger rows. Cold
  stays readable via hot+cold union (hot entries naming cold-only blobs copy
  them back); lost cold file → `ContentUnavailable`. Backup = quiesce →
  `wal_checkpoint(TRUNCATE)` → copy hot + cold.
- **FTS5.** Trigger-maintained `concepts_fts` over concept text (bodies
  unindexed by decision). Escaped-by-default, `raw=True` opt-in,
  `top_k` in [1, 50], empty → `[]`, storeless → `InvalidRequest`
  ("stored graph"), missing table → `Engine(Misuse)` naming
  `concepts_fts` + `rebuild_fts`. 1s latency gate; single-digit ms live
  (DR-34).
- **Vectors (Phase 1 → persisted dev_0.13).** Keyed dedup, dim gates, exact-count enumeration,
  zero storage over the FTS table. Per-model tables + rehydrate + hybrid landed (DR-11).
- **Macrame 0.22.0 (baseline since v0.15.0; 0.19.1's repairs included).**
  `hydrate_historical` + `AttributeMode::{Current, AtTime, Omit}` repaired
  the historical loader (upstream #3); production stays on the state fold by
  decision. The 0.22.0 uptakes: the `concept_versions` overlay plus
  post-merge adoption (D-315), one-start supersession (D-303), and
  retire-is-an-act (D-312), all recorded in the M6-g and D-316 entries. `load_subgraph_with(traversal, ts,
  byte_budget)` unchanged; unstated `attribute_mode` with instants is a
  hard error. `libsql` co-pinned at 0.9.30, one copy in `cargo tree`.

---

## 8. Read paths & the honesty model

Every read goes through the §3.2 discipline: serve served state, refresh
changed files, never a surprise full analyze. Failures use the shared
taxonomy — each is a behavior contract, not a string:

| Error | Meaning |
|---|---|
| `NoIndex` | no graph (nothing served here yet) |
| `NotFound` | unknown entity / absent-at-T |
| `InvalidRequest` | bad args; also storeless FTS, temporal-unsupported topology |
| `TemporalUnsupported` | honest refusal: callers-at-T, upstream-at-T (§3.3 NO-GO) |
| `ContentUnavailable` | fact exists, bytes missing (names the digest) |
| `EngineError` | ledger/FTS misuse (names the fix, e.g. `rebuild_fts`) |

Release-gate proofs (§0.1(b), P2): `as_of` returns old/new names **and**
bytes; 0 retirements on unchanged trees; blob bytes round-trip; parity
across MCP/CLI/Python (8 tests); latency gates history-aware
(1.5s + 20µs/log-row on a warmed second run, 60s hang guard, DR-33).

---

## 9. Mutations

`plan_*` (pure, reviewable) → `apply_mutation` (guarded disk attempt) →
facade-verified synchronization:

- Disk attempt: unique attempt id, full-file pre-hashes, verified backups,
  late full-hash stale checks, per-file atomic temp+rename visibility, and
  post-write tree-sitter verification. Compensation restores only files
  this attempt installed, only while current bytes still match the installed
  hash, through atomic restore plus read-back verification; backups survive
  every incomplete recovery (DR-35).
- Public statuses: `Applied` needs installed bytes, clean verification, and
  synchronized graph/persistence/derived-data state; `RolledBack` needs
  complete verified restoration plus restored-state sync (or zero installs);
  stale/policy refusals stay distinct; incomplete verification or sync is
  `ApplyIncomplete` or `RollbackIncomplete`, with named recovery actions
  and retained recovery paths.
- Synchronization is the facade's synchronous `update_file` pass over the
  disk attempt's exact expected bytes (with the multi-file second pass for
  cross-file convergence), not a watcher event. No mutation rows are added
  to the Macrame ledger; a restored resync is a new old-bytes generation.
- Byte-span verification: edits apply at tree-sitter spans, with
  first-line indent re-basing (`normalize_body_for_splice`).
- `update_signature` rewrites the definition plus call sites with recorded
  arg spans — explicit `call_site_values` verbatim, `inject_defaults`
  synthesized for pure-addition Python signatures; anything else stays in
  `unverified_sites` for review (§2.3 landed on dev_0.13).
- Self-hosting: `[mutation] allow` is root-anchored and pinned, deny-wins,
  `default_dry_run = true` until the D18 fix (DR-27).

---

## 10. Analysis engines

- **Smells** (12 rules, one finding per rule×entity): god-class,
  long-method, data-class, dead-code/branch, RTA layering, and seven more —
  see `smell-rules-reference.md`. Metric approximations (substring
  CBO/CYC) are golden-pinned, not drifting (§2.4).
- **Clones**: token → MinHash (fixed seeds) → LSH → APTED/TED verify.
  Deterministic by construction: canonical member order + total group order
  before the cut, byte-identical across fresh processes (DR-12).
- **Dead code**: entry points × reachability over asserted edges; self-corpus
  100 → 57 findings across v0.12 as resolution improved (fewer false
  `external::`).
- **CFG / centrality / scaffolding**: per-function control-flow graphs,
  PageRank-style ranking, scaffold detector with secret patterns.
- **Call/import/inheritance graphs + MRO + receiver types**: the substrate
  `explore`, `affected`, and `diagnose` read.

---

## 11. Surfaces & parity

`ops.OPERATIONS` = 27 names. By group: **read** (explore, node, search,
affected, resolve, query, search_similar, search_hybrid, module_children, callers, callees,
diagnose, as_of, traverse); **analysis** (get_smells, dead_code, find_clones,
find_scaffolding, compute_embeddings); **write** (replace_body,
update_signature, rename, create_entity, reindex, update_file); **project**
(status, set_project).

By design, not by omission: `search_symbols` + `archive` are Python-API-only
(DR-34 spec, §3.4); `visualize`, `shell`, `git`, `exclude`, `watch`, `init`,
`load-snapshot`, `store-repair`, `--delete` are CLI-only (local-process
concerns); `set_project` is `-C/--project` on the CLI with no Python form
(it works on the cwd). Proven by `test_surface_parity.py` + `test_mcp.py` +
`test_skill_drift.py` (skills are package data, so the wheel ships what
the tests read; CLI and Python deprecated spellings removed in 0.13, DR-22).

---

## 12. Configuration (`.coderadar.toml`)

One file, every key read by something, `reindex` names keys it could not
use. Sections: `project`, `import_graph`, `signature`, `resolution`
(incl. `lsp` pending its consumer), `embedding` (one model + dimension,
process-wide agreement), `database` (path, `store_source_blobs` default
true, `blob_exclude` secret belt), `retention` (`archive_after_days`,
unset = no default), `mutation` (allow-list, deny-wins, dry-run),
`query`, `watch`. ~100 inert knobs were cut in v0.7 (DR-15); two survive
with documented pending consumers.

---

## 13. Quality gates & release policy

- **Tests:** 1742 (518 Rust incl. 5 integration + 1224 Python, 1 skipped). Gate bundle:
  release-gate history, read-path discipline, call-edge accounting, snapshot
  honesty, surface parity, skill drift, Rust cross-module, blob reads +
  2 latency gates, temporal reconstruction (`verify_history`,
  `changes_between`, content spine, branch reads).
- **Lint:** clippy 0 (`--all-targets -D warnings`), `cargo fmt` clean,
  `ruff check` clean (format not adopted), CI lint blocking (P4).
- **Version policy (DR-26, process-open):** `pyproject.toml` + workspace
  `Cargo.toml` together, +0.0.1 per implemented feature, one bump commit
  named in the feature's DR row. Spec/test/verification-only and dep
  patches: no bump. Minor cut accumulates (0.16.0).
- **Register currency is a release-gate input:** DR rows update the same
  session as the code.
- **Platforms:** the Python suite runs on ubuntu, windows and macOS (macOS
  ships a wheel, and the store contract is about POSIX locking); the Rust
  suite runs on ubuntu and windows only, because `cargo test` on macOS
  cannot link pyo3's `extension-module`. `release.yml` gates on
  `scripts/check_tag_version.py` before it builds anything: the tag must
  match `pyproject.toml`, since a PyPI publish cannot be taken back.

---

## 14. Temporal model (the §3.3 decision)

Upstream-at-T and query-at-T raise `TemporalUnsupported` — a NO-GO for
0.12, not a gap in the fence (DR-9, open-items §2.2). Macrame 0.19 has no
reverse-edge ledger; zero agent traces needed callers-at-T. Re-check on:
first blocked trace, or Macrame reverse-edge support. A future GO needs no
ledger change (reverse-BFS over reconstructed state is available).

### 14.1 Reconstruction (v0.14, P0–P4)

What a store answers as of 0.14.0, all of it read-only over the existing
ledger — no new schema, no stored diffs, no second fold implementation:

- **`source_refs_at`** (DR-36) — one fold serves N entity refs. Every
  per-entity historical read goes through it; folding per call was H-4.
- **`verify_history`** (DR-36) — per-generation byte coverage. The first
  surface that measures whether history holds bytes at all, and the only
  detector for the H-13 class of silence. Bounded defaults on MCP
  (sampling on, scan capped) because its cost scales with generation count.
- **`changes_between`** (DR-37) — added/removed/modified/moved per entity
  from recorded content hashes, no byte reads. Canonical grouping joins
  away H-11's mid-history id respelling.
- **`content_version` spine** (DR-38) — timeless `{path}@{digest}`
  concepts, deliberately **no edges**: a `HAD_CONTENT` edge's terminal link
  rows would pin blobs hot against the archive scan. Parent and intervals
  are derived from chain order; payloads name no digest, so retention
  stays clean. Read through `history_of` / CLI `history`.
- **Branch-aware reads** (DR-40) — `reconstruct_on` resolves a digest
  through the reader's lineage, then reads branch-global bytes.
  `branch=` is on every temporal read; pointer concepts
  (`branch:{branch}:content:{path}`) turn over under the same id so
  superseded bytes archive. Unknown lineages refuse, never return trunk
  data.

**The honest limit.** Bytes exist only for generations written with blobs
on. A store indexed before this release has concepts for its history and no
content behind them: the self-host store measured 0.01% coverage, and 3.19%
after a full re-analyze, because a re-analyze fixes the present and never
the past. Filling it needs commit-driven ingestion from git (P5, DR-41) —
a semantic change to valid time, adopted on dev (Q-6 yes; the store of
record is not migrated yet) (P5a: walker, stamped
writes, `ingest_history`, branch ingestion, `migrate-to-commit-time`;
P6c slice: message bodies on `commit:{sha}` rows plus the ops-only
`backfill_commit_messages` healer for pre-body rows, documented in
QUICKREF, deliberately not a CLI/MCP surface).

P6a (DR-44) puts user metadata on the same ledger: `annotation` +
`comment` concepts (`{kind}:{about}:{n}`, per-target sequences that never
reuse retired ids), a parser-based linter at the one write boundary
(INV-14: repair-or-refuse, list grammar for annotations, commit
messages pass through neither gate), present-tense trunk-global stamps,
reads newest-first (`annotations_on` / `comments_on` + per-row
histories, Q-B decided: versions stored, current reads first), and
INV-13 exclusion pins (verify verdict, diff universe, and embedding
counts identical with both kinds present). Writes are ops + CLI;
reads add four MCP tools.

### 14.2 Commit-time history and branch reads (v0.15–0.16, P5a–P5b, P5d, P9)

A store has a **stamping mode**. A commit-time store writes a commit's own
committer time as `valid_from` (`nudge_valid_from` keeps a same-second tie
strictly increasing) and refuses index-now writes by name; an index-now
trunk store refuses the history walk. `ingest_history` walks a lineage and
writes per commit; `sync_git` does the same from a watcher (ingest → branch
tips → addresses → sweep → marks), and `watch --git` runs it.

- **Horizon.** Each lineage records the newest completed commit
  (`coderadar.horizon.{lineage}`) plus per-commit completion instants
  (`coderadar.commit_done.{lineage}.{sha}`), so a recorded fold at an
  instant sees exactly that commit's state. `backfill_commit_index`
  rebuilds both from the ledger for stores written before this phase.
- **Branches.** `as_of`/`lookup` take an address (`at=`) that names a
  branch, a `{branch}#{n}` generation (a rewrite bumps the generation;
  merges and trunk rewrites do not), or a commit (sha) — on either axis
  (P5b.4): the address resolves to the instant that axis folds at, the
  recorded one folding at the commit's completion and the valid one at
  the commit's own stamp. A name resolves to the tip its own key records
  (a rewritten name keeps its new generation's), else its lineage's, else
  the lineage's ingest cursor — a generation has no tip key of its own.
  Nothing rounds; an unknown name or sha refuses by name. Every answer names the
  basis it came from — `recorded`, `git-history` (a pre-horizon commit read
  from git), or `valid` — and a refusal is a reason, never a blank.
- **Valid axis.** On the trunk, `valid=True` reads the belief axis
  (`reconstruct_valid`); a branch's valid read is refused until the
  engine can cut a fork's belief axis (Macrame U-2/D-317) — the read names
  that, and the recorded axis keeps working.
- **Backfill windows (P5b.5).** `ingest_history(..., to=<belief start>)`
  walks a prefix window: every commit after `from` and strictly before
  `to`, written as closed intervals that abut the belief starting there
  (the window's first commit writes its tree; each file's version closes
  at its next belief — the next change inside the window, else the
  store's own next start, else it stays open). A window moves no cursor,
  stamp, tip or horizon, writes no edges and runs no sweep, and writes
  each commit's `commit_done` mark at the instant the ledger learned it —
  the recorded-axis difference that makes Doctrine VIII's pair testable:
  a history ingested as newest-first chunks answers every commit's valid
  axis identically to one in-order ingest.
- **The store's own report (P9).** `ingest_status` (`coderadar
  ingest-status`, MCP `coderadar_ingest_status`) states what the store
  records about its own ingest — per name and per lineage the cursor,
  stamp, horizon, tip, generation, and how many commit concepts and
  completion marks it holds; `completions < commits` names
  `backfill_commit_index` as the repair. Read-only by contract (Q-10: the
  report, never the write), and it does not create a store: a missing
  path refuses by name. Ghost commits stay out (a fact about one run, not
  the store) and coverage stays `verify_history`'s question.
- **Observations (P5d).** Rows carry `observed_at`/`source`
  (`ingest`, `sync`, `watch`); an observation lands on the lineage whose
  tree it saw, and `test_retention`-style sweeps retire per lineage.
- **Renames are links (A-11).** `renamed:{old}` / `became:{new}` plus
  `via_rename` on diffs; nothing is re-keyed, so an old id keeps its own
  history and its annotations.
- **Notes (P6b).** `open_items(scope)` aggregates the live task lists of
  every annotation under a scope (`a.py`, `a.py::C`, `pkg/`), and search
  hits carry `notes` (annotations + comments, newest first, retired rows
  withdrawn). Comments never contribute items — only lists aggregate.
- **Export and rebuild (P8).** `coderadar.annotations.v1` is the store's
  own data leaving and coming back (`export_annotations` /
  `import_annotations`, verbatim bodies, validate-before-write, read-back
  verification); `rebuild-store` is history-from-git plus that import, with
  the old store kept as `coderadar.db.pre-rebuild-<stamp>`.

---

## 15. Knowledge & docs

- **OKFgraph `okfgraph.db`** at the repo root is the project memory: the
  decision register (concept `coderadar-decision-register`, all DR rows +
  statuses), the architecture review + v0.12 plan trio (frozen research
  corpus), the per-landing reasoning trails
  (`thoughts/coderadar-v0.12-impl/`, `…-v0.13-impl/`,
  `…-coderadar-temporal/`), and the temporal findings note. GPU-indexed
  (`cuda`, fp16 — the graph pins the precision, so every write needs
  `--precision fp16`); register rows update same-session, and each release
  adds its own record (`coderadar/release-0.14.0`, `…-0.15.0`, `…-0.16.0`). Consolidated here from
  the shared `OKFgraph/kb.db` on 2026-10-28, so the project's memory sits
  beside its code instead of in a store shared with other projects. It is
  **not** in git — `.gitignore` excludes `*.db` — so a fresh clone has no
  memory, and the file is kept by backing up the working directory, not by
  pushing.
- **This directory holds the live set only** (`v0.12-architecture-implementation.md` =
  architecture baseline + plan + deviations diary, store-and-retention +
  smell reference + open-items + BUGS_QUIRKS + CHANGELOG). The generated
  query-language reference ships inside the package
  (`py_agent/src/coderadar/docs/`, `coderadar docs query-language`). Removed
  content lives in OKFgraph — never deleted, only moved.
- **`v0.12-architecture-implementation.md` Part III** is the step-4 surface verdict and the
  implementation diary: one name/behavior per op, CLI-only/API-only calls.
- **Release process:** feature → bump → register → thought → dogfood
  self-host → gate → merge. `main` + tag push only on explicit release.

---

## 16. Decision index

Full rationale per row lives in the register (`coderadar-decision-register`
in `okfgraph.db` at the repo root). Statuses at v0.16.0 (2026-11-14).
0.16.0 added no decision of its own: it implements A-3 (addresses, P5b.4),
the P5b.5 write shape and Q-10 (the report, never the write), and finishes
DR-41's ingest face:

| ID | Decision | Status |
|---|---|---|
| DR-1 | Stack Graphs L1 deferred, then deleted | closed |
| DR-2 | LSP L5 never wired; pool kept as seam | carried (seam) |
| DR-3 | LadybugDB+Cypher → Macrame + direct ops | closed |
| DR-4 | Flat-buffer FFI → PyO3 dicts | closed |
| DR-5 | MVCC/ArcSwap → epoch + locks | closed |
| DR-6 | WAL → assertions + pipeline rollback | closed |
| DR-7 | MutationLog never built; `mutations` CLI removed | closed |
| DR-8 | Two-pass → single-pass extraction | closed |
| DR-9 | Snapshot honesty: fold-at-T + `bfs_over_state` + raisers; §3.3 NO-GO | closed |
| DR-10 | Framework routes as canonical concepts | closed (v0.11.9) |
| DR-11 | Embeddings Phase 1 (keyed, gated); persistence landed dev_0.13 (slices 1–4) | closed |
| DR-12 | Clone determinism (canonical order) | closed (v0.11.6) |
| DR-13 | Rust cross-module resolution | closed (v0.11.15) |
| DR-14 | Same-language smallest-id suffix winner | closed (v0.11.2) |
| DR-15 | ~100 inert knobs cut; 2 carried | carried |
| DR-16 | Test-only packages kept as named seams | closed |
| DR-17 | One-name surface + ops layer | closed |
| DR-18 | Ledger cold start; `_ensure_graph` retired | closed |
| DR-19 | Canonical ids + store migration | closed |
| DR-20 | fossil-mcp detector port (TED, tiers) | closed |
| DR-21 | Precision over coverage (v0.10) | closed |
| DR-22 | Deprecations removed in 0.13 (CLI `6d88cb4`, Python `aa90f92`) | closed |
| DR-23 | TS throughput gap accepted | carried |
| DR-24 | IMPLEMENTS folded into extends — unfolded on dev (§2.6 slice A) | closed |
| DR-25 | Source history in blobs (§0.6/§1.9/§3.0/§3.4) | closed |
| DR-26 | Version policy +0.0.1/feature | open (process) |
| DR-27 | Self-host allow-list, deny-wins, dry-run | closed |
| DR-28 | `lib.rs` split, clippy/ruff/CI gates | closed |
| DR-29 | Header + `.pyc` residue | closed (v0.11.1) |
| DR-30 | Blobs default-on-with-notice | closed |
| DR-31 | Config-change forces re-walk | closed (v0.11.3) |
| DR-32 | Call-edge accounting (category error) | closed (v0.11.13) |
| DR-33 | History-aware load gate | re-baselined |
| DR-34 | FTS5 keyword search | closed (v0.11.10) |
| DR-35 | Guarded mutation compensation + explicit sync outcomes (BUGS_QUIRKS #1) | closed (dev; implemented `4d5cb1c`, bumped `8fa427b`) |
| DR-36 | Batched `source_refs_at` (P0) + `verify_history` (P1) | closed (v0.14.0; `ff5fb96`, `b964f1b`) |
| DR-37 | `changes_between`: entity diff from recorded hashes, no byte reads (P2) | closed (v0.14.0; `92aafcb`) |
| DR-38 | `content_version` spine: concepts-only, digest-free payloads (P3) | closed (v0.14.0; `f3625c6`) |
| DR-39 | Duplicate `content.source` beside the blob | withdrawn (2026-10-28) |
| DR-40 | Branch-aware reads: `reconstruct_on` + pointer concepts (P4) | closed (v0.14.0; `a4ac405`) |
| DR-41 | Commit-driven ingestion (P5) | closed (0.15.0; P5a–P5d, `8cf8cbc`..`ac03dcb`); a pre-0.15 store migrates with `migrate-to-commit-time`, the owner's run. 0.16.0 completed the ingest face: P5b.4 addresses on both axes, P5b.5 prefix windows, P9's read surface and report (`9a53867`..`7706f24`) |
| DR-42 | `open_synthetic_triples` is an inclusion list (H-3) | closed (v0.14.0; `600d689`) |
| DR-43 | Valid-axis state fold lives upstream in Macrame (F-6/INV-6) | adopted (0.15.0; pin 0.22.0): Macrame 0.20.0 built the fold (D-291..D-294), 0.21.0 the backfill fix (D-303); P5b.2 took both after P5b.1 (`temporal-p5b-and-beyond.md`) |
| DR-44 | `annotation` + `comment` concepts with write-boundary lint (P6a) | implemented (0.15.0; `b4eeb2c`, edge annotation rejected `21e6082`) |
| DR-45 | Commit message bodies + ops-only `backfill_commit_messages` (P6c slice) | implemented (0.15.0; `fa4104e`) |

---

## 17. Open items & non-goals

Live list: `open-items.md` (§2.3 landed on dev_0.13 — extraction, ledger
`call_sites`, cascade edits, inject synthesis; §2.10 landed on dev_0.13 —
model tables, rehydrate, hybrid RRF; §2.6 slice A landed on dev —
IMPLEMENTS split from EXTENDS (TS/Java/C#/PHP), traverse both directions;
all §1 + §2.1 + §3.1 resolved
in v0.12; §2.4 landed on dev — field-type-aware CBO (cyclomatic already
AST-based); §2.5 path maps, §2.6 done on dev (8 walkable/assertable kinds in
`ALL_EDGE_KINDS`; `CONTAINS` is stored vocabulary only; detection gaps
closed: Go/Kotlin/Protocol/Swift interfaces, Java annotations descended
+ `@interface` tagged, C# attributes, PHP `attribute_group` attributes;
Go struct embedding is a deliberate non-goal — promotion, not inheritance,
pinned by `test_go_embedded_interface_implements`), §2.8 TS throughput
(cliffs fixed; throughput parity unimplemented/post-v1), §2.9 SQLite
internals (post-v1 deferred; only Macrame-internal `analysis_limit`)
still deferred; §2.2/§2.7 decided). Bugs/quirks:
`CODERADAR_BUGS_QUIRKS.md` (9 fixed, #10 harness-side carried,
#1 apply-semantics implemented on dev: guarded compensation + explicit
synchronization outcomes, DR-35).

---

## 18. Glossary

- **Ledger** — the Macrame store of bitemporal facts. **State fold** —
  facts reduced to the live projection. **Reconstruct(T)** — the projection
  as of recorded-time T. **Generation** — one file's bytes at one index run.
- **Asserted / external / unresolved / route** — call-edge shares: both
  halves in-repo / target outside / target unknown / via route concept.
- **Fold-at-T** — Snapshot reads materialize at-T state before answering.
- **Cheap path** — serve + refresh-changed, never an unasked full walk.
- **Named seam** — kept code with a documented wiring trigger (DR-16).
- **Default-on-with-notice** — blobs ship on; the counts on every report
  are the notice; the kill-switch is documented (DR-30).

# CodeRadar Architecture

> **Living document.** Baseline: v0.20.6, OKFgraph 0.21.5
> (`okf-ops/1`, schema v12), Rust workspace `core_indexer` + `coderadar`.
> Update with feature commits the way `CHANGELOG.md` is updated — a section
> that describes behavior the code no longer has is a bug. Historical
> decisions and release notes live in `CHANGELOG.md` and
> `docs/okf-migration-plan.md`; this file describes the system as it is.

CodeRadar is a **live semantic code graph with Git-native history and an
optional OKFgraph knowledge bridge**: it indexes a source tree into entities
and relations, serves them over MCP, CLI and Python, rewrites code through
guarded mutations, reads history and bytes directly from Git, and stores
durable annotations, comments, provenance and optional entity vectors in
OKFgraph.

Six ideas explain the design:

1. **AST-only resolution works.** No Stack Graphs, no LSP in the hot path.
   Tree-sitter grammars plus a language-aware resolve cascade (import →
   signature → framework → embedding) reach the pinned precision/recall
   corpus.
2. **Honesty over coverage.** Missing capabilities raise named errors
   (`OKF_UNAVAILABLE`, `ContentUnavailable`, `TemporalUnsupported`,
   `InvalidRequest`, `NoIndex`, `NotFound`) instead of plausible fiction.
3. **One name per operation.** Shared graph operations are `coderadar_<op>`
   (MCP), `coderadar <op>` (CLI), `CodeGraph.<op>()` (Python) over one `ops`
   contract and one Rust engine.
4. **Git owns history and bytes.** Commits, trees, blobs, branches, diffs,
   renames and path history come from `.git` through `gix`. CodeRadar keeps no
   history ledger, blob store, or archive database.
5. **The live graph is disposable.** Extraction and resolution build an
   in-memory `ProjectedGraph`; `.coderadar/cache/graph.bin` is a postcard cache
   with a BLAKE3 config fingerprint. Missing, corrupt, stale or mismatched
   caches are discarded and rebuilt from source.
6. **OKFgraph owns durable knowledge.** Annotations, comments, open items,
   edit-event provenance and optional code-entity vectors live in an OKFgraph
   0.21.5 database (schema v12) owned by one `okf serve` process. CodeRadar
   talks HTTP (`okf-ops/1`) only; it never opens or links the OKFgraph store.

---

## 1. System map

```
┌─ Surfaces ──────────────────────────────────────────────────────┐
│  Rust library: `coderadar::api::Project` (typed params/rows)      │
│  Standalone Rust binary: CLI (`coderadar`) + MCP stdio (85 tools)│
│  Python wheel shim: `coderadar` console script + CodeGraph API   │
│  Bundled resources: coderadar-{cli,mcp} skills, query-language   │
└───────────────────────────────┬─────────────────────────────────┘
                                │ one shared op contract
┌─ Rust workspace ───────────────▼─────────────────────────────────┐
│  rust/coderadar   library API, facade, CLI parser, MCP server,    │
│                   PyO3 `_native`                                  │
│  core_indexer     extraction, resolution, live graph, mutations,  │
│                   analysis, query engine, cache, Git history,     │
│                   OKFgraph client, vector store, HTTP embeddings, │
│                   PyO3 `_core`                                    │
└───────────────────────────────┬─────────────────────────────────┘
                                │
      ┌─────────────────────────┼──────────────────────────────┐
      ▼                         ▼                              ▼
  Working tree + Git      .coderadar/cache/               OKFgraph 0.21.5
  via gix                 graph.bin (disposable)          `okf serve` owner
  history/bytes           + vectors.bin (optional local)  HTTP okf-ops/1
```

The standalone binary is the primary product. The Python wheel packages the
Rust shim (`rust/coderadar/python/coderadar` + `_native`) so `import coderadar`
and the `coderadar` console script run the same Rust implementation in-process.
The Python reference package under `py_agent/src/coderadar` is kept in the
repository for differential tests and harnesses; it is not shipped in wheels.

Process model: indexing and serving are library calls in one process. The CLI
builds or refresh-loads the graph per invocation; the MCP server holds it warm
and refreshes incrementally. There is no daemon; multi-project work is one
server plus `coderadar_set_project` (CLI: `-C/--project`), never two writers on
one OKFgraph database.

### Engine and generation model (0.19)

- **One engine per root/config.** `core_indexer::engine::Engine` owns a
  canonical root, its effective config and cache fingerprint, a published
  `Generation` behind a short publication lock, a writer-owned `CodeGraph` and
  a root-keyed write permit. Same-root opens with matching effective config
  reuse the resident engine through a weak registry; different configs get
  separate engines sharing that root's permit.
- **Readers capture a generation.** A read takes one `Arc<Generation>` and runs
  without holding a long-lived lock. Reindex builds privately and publishes
  once; failed opens/rebuilds preserve the prior generation, and old readers
  keep the old generation until they finish. A long read on one root never
  blocks reads on another root or reads during a same-root reindex.
- **Writers serialize per root.** Reindex, `update_file`, mutations,
  embeddings and attached front-end writes take the root write permit. Typed
  `Project::set_project` swaps the handle target atomically; in-flight
  operations keep their original target and generation.
- **Service lifecycle seam.** `coderadar::lifecycle::ProjectLifecycle`
  (`attach`, `probe_writer`, `quiesce`, `close`) is the narrow service-facing
  handle outside `coderadar::api`. Managed watchers, provenance retry
  ownership and leased transports are deferred to Weave milestone M4.
- **Semantic-search exclusion.** A shared local embedding model still
  serializes inference behind its mutex; graph reads remain independent. Use
  the HTTP embedding lane for concurrent semantic reads across roots.

---

## 2. Repository layout

```
core_indexer/                  Rust library crate (`coderadar._core` + rlib)
  queries/*.scm                41 tree-sitter query files
  src/
    lib.rs                     pure engine root; feature-gated PyO3 re-exports
    python.rs                  PyO3 bindings + high-level entry points (feature `python`)
    api.rs                     Pure-Rust operations façade
    engine.rs                  per-root Engine, published Generation, write permits
    http_embed.rs              OpenAI-compatible `/v1/embeddings` HTTP lane
    extract/                   single-pass walker/tagger/spans/docstrings/decorators
    resolve/                   import, signature, framework and embedding cascade
    graph/                     ProjectedGraph, indexing, resolution, persistence,
                               projection ops, config, caller/callee indexes,
                               dead code, CFG, centrality
    smells/ clones/ scaffold/  analysis engines
    query/                     Pest grammar, executor, schema
    mutation/                  plans, apply, edit/indent, write guard, rollback
    cache.rs                   disposable `.coderadar/cache/graph.bin` (postcard)
    workflow/                  offline PR brief/check, issue draft/from-diff; `gh` filing
    git_history.rs             gix commits/trees/blobs/diffs/path history
    git_graph.rs               historical projections (`as_of`/`changes_between`)
    lexical.rs                 in-memory lexical index
    okf/                       OKFgraph bridge: client/transport/error/annotations/
                               enrich/provenance/hash/runtime
    vector_store.rs            OKFgraph entity vectors or local vectors.bin
    annotations.rs             deterministic markdown lint/repair boundary
    fs/                        gix reads/writes/state + watcher backends
                               (`git.rs`, `git_write.rs`, `git_state.rs`)
    ffi_*.rs                   PyO3 boundary modules (config, git, watcher, synthetic)
rust/coderadar/                standalone binary + Rust library API + PyO3 `_native` facade
  src/{api,lifecycle,python,cli,mcp,port,render*,assets,usage,state,visualize}.rs
  python/coderadar/            wheel shim package + bundled skills/docs
py_agent/src/coderadar/        reference Python package (tests/diff only)
tests/                         Python test suite + checked-in fixtures
scripts/                       release/version/asset/fixture helpers
docs/                          architecture, install, quickref, migration plan, specs
```

---

## 3. Extraction, resolution and the live graph

1. **Walk** the project root minus default excludes, `.gitignore`,
   `[project] exclude` and secret patterns. `roots` confines the walk when set.
2. **Single-pass extraction** per file: one tree-sitter query cursor pass emits
   entities (module, class, function/method, constant, import, type alias,
   route), byte spans, signatures, docstrings, decorators, raw call/import
   events. Tier-1 languages have signature tests; Tier-2 are best-effort; Tier-3
   are signature-match indexable.
3. **Resolution cascade**:
   - L1 import + scope bindings (including relative imports, aliases,
     function-local imports, re-export chains, Rust `use` groups/globs/aliases,
     `crate`/`super`/`self` roots, `Self::assoc` and enum variants).
   - L2 signature matching across files.
   - L3 framework route/relationship resolvers (Django, Flask, FastAPI, Go,
     Actix, Express, Spring Boot, Laravel, ASP.NET, Rails, NestJS, Vue Router,
     React Router).
   - L4 embedding fallback (Python) when configured.
   - L5 optional LSP override on low-confidence call edges when
     `[resolution.lsp] enabled = true`; definitions are cached and failures
     keep the original edge.
4. **ProjectedGraph** lives in memory with reverse call/import/inheritance
   indexes, MRO/subclass/override maps, CFG and centrality data. Reads query
   this graph directly.
5. **Cache**: `.coderadar/cache/graph.bin` is postcard-serialized
   `CachePayload` plus a header with extractor version, format version,
   checksum and `BLAKE3(derive_key("coderadar.cache.v1"), canonical_config)`
   fingerprint. A cache mismatch, corruption, truncation, lock timeout or
   missing file falls back to a fresh build; cache files are never backed up or
   migrated. Writes use an atomic temp-file + rename with an advisory lock.

### Entity IDs and spans

Stored ids are canonical root-relative form `<relative-path>::<Qualified.name>`
with forward slashes and no `./`. Methods use `File::Class.member`; modules use
`File::module`. Pasted variants (absolute path, backslashes, leading `./`) are
accepted at tool boundaries and normalized. Spans are tree-sitter byte extents;
mutation verification uses byte spans and file hashes.

---

## 4. Git history, bytes and repository management

All Git integration is **100% pure `gix`** in Rust: production code never
shells out to the `git` CLI and never links `libgit2`/`git2`. Git object IDs
(SHA-1 or SHA-256 depending on repository format) are opaque identifiers and
are never compared with BLAKE3 values.

Module split:

- **`git_history.rs`** (`gix`) owns commits, trees, blobs, tree diffs with
  rename/similarity handling, and per-file first-parent path history.
- **`git_graph.rs`** projects historical entity/call graphs from a commit tree
  or the worktree (`as_of`, `changes_between`, `history_of`), backed by the
  disposable graph cache.
- **`fs/git.rs`** owns live repository reads: HEAD/branch/OID (including
  detached and unborn), worktree cleanliness and dirty paths (ignored files
  excluded), blame, diffs, local + remote-tracking branch planning (ahead /
  behind / merged / fork point / parent drift) and branch-switch detection.
- **`fs/git_write.rs`** owns gated local writes, history/recovery operations,
  Git-native marks, shadow checkpoints and stashes.
- **`fs/git_state.rs`** owns the persisted HEAD observation snapshot.

Read behavior:

- **`as_of`** answers names/entities at a timestamp or `at=` commit address
  (sha, branch, tag, `{branch}#{n}` generation, or mark/checkpoint name). It
  reports the answer's basis (`recorded`/`valid`/`git-history`) and
  distinguishes "not in graph at T" (`None`) from "content unavailable" and
  "before history".
- **`changes_between`** computes entity diffs between two instants from
  recorded content hashes (no byte reads) or repository states with
  `valid=true`; `branch="refs/coderadar/checkpoints/<id>"` (or a mark's full
  ref) reads shadow commits.
- **`history` / `history_of`** returns every content version of a file from
  the Git-backed history.
- **Blob/source reads** fetch committed bytes through `gix` with raw bytes
  preserved (CRLF included); missing/outside-history content maps to
  `ContentUnavailable` rather than fabricated data.
- **Worktree** reads and mutations operate on the filesystem; staleness checks
  use BLAKE3 file hashes.
- **Read parity** is uniform across fronts: typed Rust `Project` (`head`,
  `is_clean`, `blame`, `diff`, `branches`, `history_of`), CLI `coderadar git
  head|status|is-clean|blame|diff|branches`, MCP `coderadar_git_head` /
  `coderadar_git_status` / `coderadar_git_is_clean` / `coderadar_git_blame` /
  `coderadar_git_diff` / `coderadar_git_branches` plus live
  `coderadar_branches`, and Python `ops.*` / `CodeGraph.*`.

Local state and sync:

- **`branches`** is live `gix` data (no ledger): local and remote-tracking
  rows carry tip, merged, ahead, behind, fork point, parent drift and remote
  flags.
- **`sync_git`** (and `watch --git`) observes the repository against
  `.coderadar/git_state.json` (`head_ref`, `head_oid`, `branch`,
  `observed_unix`). When HEAD moves or the branch switches, it emits structured
  `head-moved` / `branch-switched` events and clears the disposable graph
  cache; unchanged HEAD only refreshes the snapshot. It performs no ledger
  ingestion.
- **`migrate_to_commit_time`** remains a compatibility entry point that returns
  an explicit unavailable refusal (the commit-time ledger is gone).
- The legacy ledger endpoints **`ingest_history`**, **`reingest_merged_commits`**
  / `coderadar_reingest_merged_commits`, **`record_branch_addresses`** and
  **`record_git_marks`** were removed or replaced (marks are now Git-native).

Writes and safety:

- **Opt-in gate.** `[git].allow_write` defaults to `false`. Every write accepts
  `dry_run`; dry-run plans work while writes are disabled, while real writes
  return `GitWriteDisabled:`. Structured refusals are `GitWriteDisabled:`,
  `DirtyWorktree:`, `MergeConflict:`, `MergeInProgress:`, `RebaseInProgress:`,
  `CherryPickInProgress:`, `RevertInProgress:`, `ProtectedRef:`,
  `InvalidRequest:`; `_core` maps the structured prefixes to `ValueError` and
  other failures to `RuntimeError`.
- **Refs and objects (zero worktree risk):** `gix::init` repo bootstrap;
  branch CRUD on `refs/heads/*` (checked-out branch, branches checked out in
  another worktree and unmerged branches are protected unless forced; branch
  names starting with `-` are refused); tag CRUD on `refs/tags/*` (lightweight or
  annotated); marks under `refs/coderadar/marks/<name>` with optional message
  metadata in `.coderadar/git_marks.json`; shadow checkpoints under
  `refs/coderadar/checkpoints/<id>` (default `cp-<millis>`) that snapshot the
  workspace into blobs → tree → commit without touching HEAD, the index or
  worktree files. Checkpoints include every tracked dirty file even when
  matched by `.gitignore` / `[project] exclude`, while untracked ignored files
  stay excluded. Checkpoint lists sort newest first; prune keeps the newest N.
- **Guarded mutations:** `commit` builds a tree from explicit paths or the
  current index and advances HEAD; `switch` is strict on dirty worktrees by
  default and `keep_dirty` preserves non-overlapping edits plus index state
  (refusing overlaps, including untracked files in the way). A switch between
  equal trees only moves `HEAD` (the index file and file timestamps stay
  untouched); between different trees it removes, adds or overwrites only the
  paths that differ and updates only their index entries, preserving staged
  changes elsewhere. `create` with an optional `start_point` creates and
  switches in one step, with every refusal checked before the first write.
  Writes are refused while a merge, rebase, cherry-pick or revert is unfinished.
  `merge` handles up-to-date, fast-forward and clean in-memory three-way
  merges; `reset --soft` moves HEAD only; `reset --hard` writes a mandatory
  pre-reset recovery checkpoint first, then updates worktree, index and HEAD;
  `clean` previews by default, deletes only with `force=true`, supports
  `include_ignored`, and refuses nested repositories; `cherry-pick`, `revert`
  and linear first-parent `rebase` (merge commits refused unless `flatten=true`)
  preflight in an in-memory object overlay and abort conflicts with
  `MergeConflict:` (rebase names the offending commit OID and paths) before
  writing objects, index, worktree or HEAD. `checkpoint restore` auto-creates a
  pre-restore recovery checkpoint, restores worktree and index to the checkpoint
  tree, leaves HEAD untouched, and returns the recovery checkpoint ref. Before
  any write that moves HEAD other than a switch, a safety ref
  `refs/coderadar/backup/<millis>` records the previous commit; the newest 50
  backup refs are kept and older ones pruned (clean-up failure never fails the
  write). Switches write no backup ref. Pure-`gix` commits do not run
  `.git/hooks/*` or GPG/SSH signing and report `hooks_run: false`,
  `signed: false` in their result rows.
- **Stashes:** `stash push/list/apply/pop/drop` store commits under
  `refs/coderadar/stashes/<id>` with metadata in
  `.coderadar/git_stashes.json`. Push snapshots the dirty workspace and returns
  captured files to HEAD. Apply/pop require a clean worktree, preflight in
  memory (leaving the stash intact on conflict), and pop drops the stash only
  after the worktree update succeeds.
- **Diagnostics:** `coderadar git status` (`coderadar_git_status`,
  `ops.git_status`, `Project::git_status`) reports branch/OID, detached/unborn
  state, dirty paths/count, active mark and checkpoint counts/lists, and the
  effective `allow_write` gate.
- **`refs/coderadar/*` namespace:** marks, checkpoints, stashes and backups are
  standard Git refs/objects (inspectable with
  `git for-each-ref refs/coderadar`) but sit outside `refs/heads` and
  `refs/tags`, so normal `git branch`/`git tag` listings stay clean.

Deferred explicitly (not implemented by this surface): Phase 6 feature-gated
native `clone`/`fetch`/`pull` (behind the default-on `git-network` feature,
pure `gix`), read-only submodule inspection, and built-in `gix-filter` EOL
handling. Permanently out of the default product: `push`, interactive
conflict-resolution porcelain/sequencer state, `.git/hooks/*`, commit signing,
Git LFS, custom external clean/smudge filters, and recursive submodule
updates.

### Issue & PR intelligence (offline)

`core_indexer/src/workflow/{pr_brief,pr_check,issue_draft}.rs` composes the
existing graph diff, `gix` history/blame and resolution confidence into four
deterministic contracts (`schema_version = 1`) exposed identically by
`Project`, CLI, MCP and Python:

- **`pr brief`** (`pr_brief.rs`) diffs graph states from the base merge-base to
  `HEAD` or the dirty worktree, classifies entity and public-surface changes,
  ranks blast radius by incoming callers (LSP `1.0` / heuristic `0.5`), reports
  new cross-module edges, new file cycles, confidence drops and unresolved
  calls, and suggests reviewers from entity-span blame + rename-aware
  `path_history_at`. Reviewer emails and bots are opt-in (`include_emails`,
  `include_bots`); every sorted collection supports `max_items` with explicit
  `truncated`/`truncation` metadata.
- **`pr check`** (`pr_check.rs`) applies `[pr.check]` from `.coderadar.toml`:
  `max_new_unresolved`, `allow_public_breaks`,
  `blast_radius_warn_threshold`, `forbid_new_cycles` and
  `mode = "warn" | "fail"`. Findings carry exact `file:line:col`, entity and
  related ids; `--strict`/`mode="fail"` yields status `fail` and CLI exit 1.
  Test-path changes (`tests/`, `*_test.*`, `*.spec.*`, etc.) suppress the
  blast-radius rule.
- **`issue draft`** (`issue_draft.rs`) resolves entity ids, unique names,
  `file:line[:col]`, path top-level entities and multi-language stack traces
  into canonical ids (never fabricating missing symbols), then attaches a
  depth-bounded call-graph neighborhood, rename-aware churn, exact-span
  ownership, a pure environment/LSP-config snapshot, related files and
  optional `policy_finding`. It offers full and compact Markdown.
- **`issue from-diff`** runs `pr check` and emits one `IssueDraft` per finding
  with `policy_finding`, bounded by `max_drafts` (`drafts_total`,
  `truncated`). Removed/deleted entities fall back to an empty-target draft
  with related files rather than inventing an entity.

These four are read-only, offline and forge-agnostic: no OAuth, token or
GitHub client code exists in `core_indexer`.

**Filing** (`github.rs`: `pr create`, `issue create`; Rust, CLI and MCP) is the
one exception to "offline". It starts the user's `gh`, which signs in and sends
the request:

- Dry run by default, and a dry run never starts `gh`. Real filing needs
  `[github].allow_create`, read from the project's own settings. The section is
  left out of the config fingerprint, so toggling it keeps the cache.
- Text goes to `gh` as arguments and stdin, never through a shell. The target
  repository is always passed with its host.
- Each `gh` call is stopped after `[github].timeout_secs`. Rust callers can also
  cancel one (`core_indexer::workflow::create_issue_cancellable` /
  `create_pr_cancellable`). If `gh` was creating the issue or pull request when
  it was stopped, the error is `FilingUnconfirmed`, because GitHub may have it.
- `pr create` compares the branch with its remote-tracking ref and refuses an
  unpushed one; it never pushes. `issue create` looks for an open issue with
  the same title first.
- Generated text has its `@mentions` muted. The caller's own text is untouched.

Other forges stay an external `glab`-style step (see `docs/CI.md`).

## 5. Hashing contract (BLAKE3)

`core_indexer/src/okf/hash.rs` implements the domain-separated contract:

| Domain | Use |
|---|---|
| `coderadar.file.v1` | file staleness, `EditEvent` pre/post hashes, mutation identity |
| `coderadar.cache.v1` | cache header/config fingerprint |
| `coderadar.embed_body.v1` | embedding body dedup hash |

All digests are lowercase hex in JSON/keys. The contract vectors are pinned in
`tests/fixtures/okf/embeddings/hash_contract.json`.

---

## 6. Embeddings and vectors

- **Runtime:** `embroider = "=0.17.2"` + `ort = "=2.0.0-rc.13"` (ONNX), no
  Python ML runtime. Model `google/embeddinggemma-2`, dimension `512`, CPU
  precision `int8`, CUDA `fp16` when explicitly configured; preprocessing
  version `2` (`pp2`). `precision = "auto"`/`fp32` mismatches are refused.
  Alternatively `[embedding] endpoint_url` (with optional `api_key_env` and
  `timeout_ms`) uses an OpenAI-compatible `POST /v1/embeddings` host and works
  without the `embed` feature or local ONNX Runtime.
- **Embed-what:** functions, classes and modules embed `signature + docstring`
  (or signature/name fallback); other entity kinds embed `signature or name`;
  routes carry no vectors.
- **Dedup key:** `{model}#pp2#{BLAKE3("coderadar.embed_body.v1", text)}`.
- **Persistence:**
  - `embedding.store = "okfgraph"` (default): upsert to OKFgraph via
    `code_entities_upsert_embeddings` and query via `code_entities_search` /
    pin management using CodeRadar's explicit model/dimension/precision pins.
  - `embedding.store = "local"`: disposable `.coderadar/cache/vectors.bin`,
    keyed by the same dedup key, with checksum and pin header. Corrupt or
    pin-mismatched caches are never silently reused.
- **Offline tests:** `CODERADAR_DETERMINISTIC_EMBEDDINGS=1` swaps in
  deterministic hashing vectors; real model artifact tests are opt-in
  (`CODERADAR_REAL_MODEL_TESTS=1`). There is no silent fallback between modes.

---

## 7. OKFgraph bridge

`core_indexer/src/okf/` wraps the `okfgraph` client crate (version pinned to
0.21.5, `default-features = false`, feature `client-blocking` only — no store,
database or embed features). It discovers a running `okf serve` owner from
`[okfgraph]` (`db_path`/`url`, optional `token_file`) and sends `okf-ops/1`
HTTP operations. CodeRadar never opens `okfgraph.db` and never modifies
OKFgraph sources. OKFgraph 0.21.5 uses schema v12; CodeRadar uses its
annotation, provenance and code-entity vector tables/ops, not the agent-session
tables.

Configuration `[okfgraph]` generated by `coderadar init`:
`enabled = false`, `repo_id` (canonical project root with forward slashes, or
user override), `db_path` (relative to project root unless absolute),
optional `url` and `token_file`.

### Behavior and fallback rules

- **Live code operations never block on OKFgraph.** `explore`, `node`,
  `search`, `affected`, `callers`, `update_file`, mutations, analysis, history
  and embeddings generation from source work without an owner.
- **Annotation/comment/open-items operations are proxies** to OKFgraph
  (`annotations_create/revise/retire/on/history`, `comments_create/revise/retire/
  on/history`, `open_items`, `annotations_export/import`). With the bridge
  disabled or unreachable, they return `OKF_UNAVAILABLE` naming `okf serve`
  and the configured DB. CLI errors exit 1; MCP read helpers return the same
  guidance text. There is no local fallback store.
- **Enrichment:** `search` and `explore` attach batched annotation notes via
  `annotations_enrich` when the bridge is reachable; when unavailable, rows
  remain intact and carry `annotation_warning` on the Rust port path.
- **Canonicalization:** annotation `about` targets are canonical entity ids
  when they resolve; arbitrary legacy targets remain legal as strings.
  Deterministic markdown list linting/repair runs in `annotations.rs` before
  storage; grammar violations refuse with line numbers.

### Provenance

Every mutation attempt (applied, rejected stale/policy, rolled back) records a
batch event through `provenance_record_edit`; explicit commits use
`provenance_record_commit`. Events carry UUIDv7 ids, session ids
(`CODERADAR_SESSION_ID` or per-process generated), `based_on`
(`git:<HEAD>`, `event:<id>`, or `git:unborn`), BLAKE3 pre/post file hashes,
unified diffs, status, op kind and rationale. When a stale file hash is
detected, an `external_edit` event is prepended in the same batch. If recording
fails while enabled, the applied mutation result carries
`provenance_warning`/`provenance_error`; the mutation outcome itself is
preserved. `provenance_verify_chain` walks the hash chain; `provenance_agent_blame`
reports file/entity ownership from the chain.

### Migration and legacy configuration

- `coderadar migrate annotations --export annotations.json --okfgraph <db>`
  accepts only a pre-exported `coderadar.annotations.v1` JSON document
  (`--export` required; `--store` is a deprecated alias). It imports through
  OKFgraph, verifies read-back counts, bodies, intervals, retired flags and
  identities, never renames/moves/deletes the source JSON, and reports
  `backup: null`. Binary SQLite input is refused with guidance to export from
  the previous v0.16 install.
- Legacy `[database] path` in `.coderadar.toml` is accepted with a deprecation
  warning and mapped to the disposable cache/runtime; it is never opened as a
  database. Old `.coderadar/store/coderadar.db` files are not read by the
  runtime or migration command; users keep their own backups.

---

## 8. Mutations

Six public statuses: `Applied`, `RolledBack`, `RejectedStale`,
`RejectedPolicy`, `ApplyIncomplete`, `RollbackIncomplete`.

- `plan_*` functions are pure and reviewable; mutations default to dry-run and
  return a diff preview.
- Apply performs guarded disk attempts: unique attempt id, full-file pre-hash,
  verified backup, late stale checks, atomic temp+rename writes and post-write
  parse verification. Compensation restores only files this attempt installed
  while current bytes still match, and retains recovery paths when incomplete.
- Synchronization updates the in-memory graph and cache for the exact expected
  bytes (including multi-file convergence). There are no mutation rows in a
  ledger; provenance events live only in OKFgraph when enabled.
- `update_signature` rewrites the definition and call sites with recorded arg
  spans; explicit values or `inject_defaults` are applied and anything
  unresolved is returned as `unverified_sites`.
- `[mutation] allow` is root-anchored, deny wins, and `default_dry_run = true`.

---

## 9. Analysis engines

- **Smells:** 12 rules (god-class, long-method, long-parameter-list,
  deep-nesting, data-class, high-cyclomatic-complexity, brain-method,
  excessive-returns, too-many-fields, dead-code, dead-branch,
  intra-dead-statements) with strictness profiles.
- **Clones:** normalized tokens → MinHash fixed seeds → banded LSH → APTED/TED
  verification; canonical ordering makes results deterministic across
  processes.
- **Dead code:** entry-point ladder (framework decorators, protocol members,
  public API, `pyproject` scripts, `__all__`) + reachability over asserted
  edges, with evidence and confidence.
- **CFG / centrality / scaffolding:** per-function CFG metrics, harmonic
  centrality ranking, scaffolding/secrets detector.

---

## 10. Read paths and error taxonomy

Every read serves the current graph, refreshes or plans staleness honestly, and
never returns present-tense data for a failed historical lookup.

| Error | Meaning |
|---|---|
| `NoIndex` | no project graph is available; run `coderadar init` |
| `NotFound` | unknown entity/name |
| `InvalidRequest` | bad arguments, malformed query, invalid timestamp/address, non-Git history request, invalid migration source |
| `TemporalUnsupported` | honestly unsupported historical operation shape |
| `ContentUnavailable` | fact exists but bytes are not available (names context) |
| `EngineError` / `OKF_UNAVAILABLE` | engine/bridge failure; `OKF_UNAVAILABLE` names the OKFgraph remedy |
| `GitWriteDisabled` | real Git write attempted while `[git].allow_write = false` (dry-run plans still allowed) |
| `GitHubWriteDisabled` | real filing attempted while `[github].allow_create = false` (dry runs still allowed) |
| `BranchNotPushed` | `pr create` for a branch that is not on the remote, or differs from it |
| `AlreadyExists` | `issue create` found an open issue with the same title |
| `GitHubUnavailable` / `GitHubError` | `gh` is missing or could not start / `gh` refused the request (its message follows) |
| `GitHubTimeout` / `Cancelled` | `gh` was stopped at `[github].timeout_secs` / by the caller, before anything was posted |
| `FilingUnconfirmed` | `gh` was stopped while it created the issue or pull request: GitHub may have it, so check before trying again |
| `DirtyWorktree` | clean-worktree operation (`switch`/`merge`/history/stash apply) saw modified/untracked files, or `switch` with `keep_dirty` saw a changed path with local changes |
| `MergeConflict` | merge/cherry-pick/revert/rebase/stash apply aborted with conflicting paths (rebase names the offending commit); ODB/index/worktree/HEAD untouched |
| `MergeInProgress` / `RebaseInProgress` / `CherryPickInProgress` / `RevertInProgress` | write refused because that operation is unfinished in this worktree (also detected in a linked worktree) |
| `ProtectedRef` | refusing to delete the checked-out/unmerged branch, switch to or rename a branch checked out in another worktree, overwrite an existing tag/mark/checkpoint, or clean nested repositories/metadata (a branch name starting with `-` is refused as `InvalidRequest`) |
| `OpError` subclasses | mutation and surface-specific refusals (stale, policy, missing extension/embedding) |

---

## 11. Surfaces and parity

- **Shared operations:** 33 names in `ops.OPERATIONS`: `explore`, `node`,
  `search`, `affected`, `resolve`, `query`, `search_similar`, `search_hybrid`,
  `compute_embeddings`, `module_children`, `as_of`, `changes_between`,
  `annotations_on`, `comments_on`, `annotation_history`, `comment_history`,
  `open_items`, `traverse`, `get_smells`, `dead_code`, `find_clones`,
  `find_scaffolding`, `replace_body`, `update_signature`, `rename`,
  `create_entity`, `reindex`, `update_file`, `status`, `set_project`,
  `callers`, `callees`, `diagnose`.
- **MCP:** Rust server exposes the 33 shared tools plus 52 Rust-only helpers
  = 85 tools: `blob_get`, `stale_files`, `read_source`, `history_of`,
  `branches`, `context`, `lsp_status`, `lsp_definition`, `lsp_override`,
  `cycles`, `coupling`, `pr_brief`, `pr_check`, `issue_draft`,
  `pr_create`, `issue_create`, plus 36 Git
  extras (`coderadar_git_head`, `status`,
  `is_clean`, `blame`, `diff`, `branches`, `tags`, `tag_create`, `tag_delete`,
  `branch_create`, `branch_rename`, `branch_delete`, `marks`, `mark_create`,
  `mark_resolve`, `mark_delete`, `checkpoints`, `checkpoint_create`,
  `checkpoint_delete`, `checkpoint_prune`, `checkpoint_restore`, `commit`,
  `switch`, `merge`, `reset_soft`, `reset_hard`, `clean`, `cherry_pick`,
  `revert`, `rebase`, `stashes`, `stash_push`, `stash_apply`, `stash_pop`,
  `stash_drop`, `init`). Git extras serve the active project root; all writes
  obey `[git].allow_write`, and `coderadar_git_is_clean` returns a JSON
  boolean. `coderadar_reingest_merged_commits` is removed.
  `coderadar_set_project` has no separate CLI command; the CLI uses
  `-C/--project`.
- **CLI:** generated Click facade commands delegate to the Rust binary; hidden
  pre-0.13 aliases are gone. Local-process commands include `init`,
  `visualize`, `shell`, `git`, `exclude`, `watch`, `mcp`, `docs`, `skills`,
  `load-snapshot` (legacy cache load path) and the explicit-unavailable
  `migrate-to-commit-time`. `migrate annotations` is handled by the Rust CLI
  parser.
- **Bundled assets:** `coderadar-{cli,mcp}/SKILL.md` and
  `docs/query-language.md` are packaged in the wheel and embedded in the Rust
  binary; drift tests require byte parity and complete command/tool coverage.
- **JSON schema versioning:** report commands (`callers`, `callees`, `query`,
  `get-smells`, `dead-code`, `find-clones`, `find-scaffolding`, `cycles`,
  `coupling`) and the workflow contracts (`pr brief`, `pr check`, `issue
  draft`, `issue from-diff`) stamp `"schema_version": 1`; `diagnose` carries it
  on its result object. Row-level stamping preserves the 0.17.0 array shape;
  see [`json-schemas.md`](json-schemas.md).
- **Removed in 0.17:** `ingest_history`, `ingest_status`, `verify_history`,
  `backfill_commit_index`, `backfill_commit_messages`, `archive`,
  `store-repair`, `rebuild-store` (surface, bindings, docs, assets, tests).
- **Pure-`gix` Git cleanup:** removed `reingest_merged_commits` /
  `coderadar_reingest_merged_commits`, `record_branch_addresses` and
  `record_git_marks`; `branches` is live `gix` data, marks live under
  `refs/coderadar/marks/*`, and `sync_git` is HEAD observation + cache
  invalidation.
- **Rust/Python parity gates:** `rust/cli_parity.py`,
  `rust/mcp_conformance.py`, `rust/import_surface.py`,
  `rust/cutover.py --verify`, `rust/audit.py` and the pytest suite pin the
  interfaces and error contracts.

---

## 12. Configuration reference

`.coderadar.toml` at the project root is the single config file; `coderadar
init` writes a disabled template. `reindex` reports keys it could not use.

- `[project]` — `roots`, `exclude`, path settings.
- `[database]` — legacy `path`/blob settings accepted with deprecation and
  mapped to the cache/runtime; never opens a database.
- `[git]` — `allow_write` (default `false`): opts into real pure-`gix` writes;
  dry-run plans and all reads work while disabled.
- `[github]` — `allow_create` (default `false`): opts into filing issues and
  pull requests through `gh`; `repo` (default: the Git remote) names the target
  as `owner/name` or `host/owner/name`; `timeout_secs` (default `60`, `0` for
  no limit) stops a `gh` call that takes longer.
- `[pr.check]` — offline pre-PR policy gate: `max_new_unresolved` (default
  `0`), `allow_public_breaks` (`false`), `blast_radius_warn_threshold`
  (`5.0`; `0` disables), `forbid_new_cycles` (`true`), `mode`
  (`"warn"` default, or `"fail"` to gate CI without `--strict`).
- `[embedding]` — explicit CodeRadar pins (`google/embeddinggemma-2`, 512,
  `int8`, CPU, `preprocess_version = 2`, `store = "okfgraph" | "local"`).
  Legacy `[okfgraph.embedding]` merges field by field with `[embedding]`
  winning conflicts; removed Phase 2 fallback flags are accepted as no-ops
  only for old config files.
- `[okfgraph]` — `enabled`, `repo_id`, `db_path`, optional `url`,
  `token_file`. Disabled by default.
- `[languages.*]`, `[resolution]`, `[resolution.lsp]`, `[smells]`,
  `[excludes]`, `[mutation]`, `[watch]`, `[query]`, `[retention]` — retained
  configuration sections as described in `docs/INSTALL.md`. `[resolution.lsp]`
  is read by the optional LSP override pass and its status/doctor/definition
  helpers; an open document is only resent with `textDocument/didChange` when
  its text changed, so repeated lookups do not force reparses; its declarative
  `plugins` table (plus `lsp.d/*.toml` sidecars) feeds
  one registry shared with built-in server specs, including OS-keyed
  `install_hint`, per-plugin `timeout_ms` and workspace-root/cache command
  placeholders. `retention` archive actions
  no longer have a runtime effect after the 0.17 store removal.

Environment knobs and install/build matrix are documented in
[`docs/INSTALL.md`](INSTALL.md); day-to-day command syntax is in
[`docs/QUICKREF.md`](QUICKREF.md) and the bundled skills.

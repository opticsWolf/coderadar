# CodeRadar Changelog

Patch releases accumulate toward the next minor (+0.0.1 per implemented feature,
bump commit named in the feature's DR row). The v0.12 plan history lives
in `docs/` (v1 frozen, consolidated trio authoritative).

## 0.20.6 (2027-01-01) — Git switch touches only what differs

No `schema_version` change; the MCP `coderadar_git_switch` tool schema gained
optional `create` and `start_point`.

- **Switch only touches differing paths (S1).** Switching to a branch with the
  same tree moves `HEAD` only, leaving file timestamps and the index file
  unchanged. Between different trees, only added, changed and deleted paths
  are written and only their index entries are updated; unchanged files keep
  their timestamps and staged changes on other paths stay staged.
- **Safer branch names and worktrees (S2, S4).** Branch names starting with
  `-` are refused with `InvalidRequest:`. Switching to, deleting or renaming a
  branch checked out in another worktree is refused with `ProtectedRef:`
  naming that worktree's folder (including a registered worktree whose folder
  is missing).
- **Unfinished operations refuse writes (S3).** Merge, rebase, cherry-pick
  and revert states now fail with `MergeInProgress:`, `RebaseInProgress:`,
  `CherryPickInProgress:` and `RevertInProgress:`. Switch, commit, merge,
  cherry-pick, revert, rebase, reset, stash push/apply, checkpoint restore and
  branch rename use the same check, and it sees the state of a linked
  worktree.
- **Create and switch in one step (S5).** `switch` / `git_switch` /
  `_native.switch` accept `create` and `start_point`; all checks run before
  the first write, so a refusal leaves no branch behind.
- **Bounded backups, none for switch (S6).** Switches write no
  `refs/coderadar/backup/*` ref. Other HEAD-moving writes keep only the newest
  50 backup refs and ignore clean-up failures.
- **Docs and tests.** README, architecture, quick reference, library docs and
  the phase plan describe the behavior. 12 new Git write tests (one Unix-only)
  cover unchanged timestamps, staged files, file/folder changes, executable
  bits and symlinks, dirty overlaps, unfinished operations in main and linked
  worktrees, protected worktree branches, dash names, create/start-point, dry
  runs and backup pruning.

## 0.20.5 (2026-12-27) — LSP document sync skips unchanged text

No JSON schema changes (`schema_version` remains `1`).

- **LSP sync skips unchanged documents.** Repeated `lsp_definition` lookups
  on the same file no longer send a redundant `textDocument/didChange`, so
  servers such as clangd are not forced to reparse while their background
  index is building. A `didChange` is still sent, with a monotonic version and
  the new full text, whenever the file content actually changes. This
  stabilizes Windows live LSP header-to-definition resolution.
- **Docs and verification.** README, architecture, quick reference, install
  and library docs describe the sync behavior. `cargo fmt`, clippy, workspace
  tests, pure-gix tests, live LSP fixtures on Windows and Linux, and CI on
  `main` pass.

## 0.20.4 (2026-12-27) — OKFgraph 0.21.5 and embroider 0.17.2

Dependency update (PR #9), no code changes. No JSON schema changes
(`schema_version` remains `1`).

- **OKFgraph 0.21.5 and embroider 0.17.2.** `core_indexer` now pins
  `okfgraph = "=0.21.5"` (was `=0.20.0`) and `embroider = "=0.17.2"` (was
  `=0.17.1`). OKFgraph 0.20.0 pinned `embroider =0.17.1` exactly, blocking
  workspaces that need embroider 0.17.2 / OKFgraph 0.21.5 (including
  `weave-plugins`). CodeRadar still uses OKFgraph with `client-blocking` only,
  so it links no graph database or ONNX Runtime from OKFgraph.
- **ONNX Runtime check.** `embroider 0.17.2` validates that ONNX Runtime is
  present and at least 1.27 before loading for `embed` builds, returning an
  error instead of a possible panic. Models, dimensions and vector spaces are
  unchanged. `Cargo.lock` moves only `okfgraph`, `embroider` and `mordant`
  (0.12.0 → 0.13.0).
- **Docs and verification.** README, architecture, quick reference, install
  and library docs record the new pins; `cargo fmt`, clippy, workspace tests,
  pure-gix tests, Python suite, CLI parity, MCP conformance, import surface
  and cutover verification pass.

## 0.20.3 (2026-12-25) — Bounded and cancellable GitHub filing

Fixes #7. No JSON schema changes (`schema_version` remains `1`).

- **Time limit on every `gh` call.** `[github] timeout_secs` stops a filing
  call after 60 seconds by default (`0` disables the limit), covering CLI,
  MCP, Python and Rust `Project` callers without API changes.
- **Rust cancellation.** `core_indexer::workflow::create_issue_cancellable`
  and `create_pr_cancellable` take a check consulted before and during each
  `gh` call. Stopping `gh` also works when stdin is larger than a pipe buffer
  or a child holds stdout/stderr open, because both are serviced on threads.
- **Honest errors.** `GitHubTimeout:` and `Cancelled:` mean nothing was posted;
  `FilingUnconfirmed:` means `gh` was stopped while creating the issue or pull
  request, so GitHub may already have it. A `gh` that completes successfully
  just as it is stopped counts as filed.
- **Docs and verification.** README, architecture, quick reference, library
  docs, changelog and bundled CLI/MCP skills document the timeout, cancel API
  and error contract. Tests run real hanging, failing and 1 MB-echoing child
  processes; `cargo fmt`, clippy, workspace tests, pure-gix tests, Python
  suite, CLI parity, MCP conformance, import surface and cutover verification
  pass.

## 0.20.2 (2026-12-24) — Per-project settings and opt-in GitHub filing

Fixes #3 and #5. No JSON schema changes (`schema_version` remains `1`).

- **File issues and pull requests on GitHub.** `coderadar issue create` and
  `coderadar pr create` (MCP `coderadar_issue_create` / `coderadar_pr_create`,
  Rust `Project::issue_create` / `pr_create`) post an issue draft or PR brief
  through the user's `gh` CLI; CodeRadar still holds no token and has no
  GitHub client. Off by default: the project opts in with
  `[github] allow_create = true`, and every call is a dry run unless it passes
  `--apply` / `dry_run=false`. Branches are never pushed, an unpushed branch
  is refused, an issue whose title is already open is not filed twice, and
  `@names` in generated text do not notify anyone. MCP serves 85 tools.
- **Projects keep their own settings.** `Project`'s PR brief, PR check, issue
  draft, findings export and Git status/write methods read the process-wide
  configuration, which belongs to whichever project was opened last. A strict
  `[pr.check]` could pass, and `[git].allow_write = true` in one project could
  allow writes in another. Each handle now uses the settings it was opened
  with, including after `set_project` and when two projects share an engine.
  CLI, MCP and Python behaviour is unchanged.
- **Docs, contracts and verification.** README, architecture, quick reference,
  install, library, CI, JSON schema and bundled CLI/MCP skills document the
  new filing surface and `[github]` config; CLI/MCP goldens cover 85 tools and
  72 Rust / 62 Python parity commands. `cargo fmt`, clippy, workspace tests,
  pure-gix tests, ruff, pytest (1240 passed, 58 skipped), CLI parity, MCP
  conformance, import surface and cutover verification pass.

## 0.20.1 (2026-12-23) — Windows LSP path fixes and CI stabilization

Patch release fixing Windows LSP resolution when workspace paths use short
8.3 aliases and stabilizing the CI/live-LSP test matrix. No schema or API
surface changes.

- **Canonical LSP workspace roots.** `LspContext` and the shared LSP pools
  now canonicalize the workspace root before spawning servers, sending
  `rootUri`, resolving compile databases and closing documents. On Windows
  this keeps server roots and file URIs on the same long-path spelling
  instead of pairing a `RUNNER~1`-style short root with a long-path
  document, which made `rust-analyzer` treat open files as outside the
  workspace and return no definitions.
- **TypeScript provisional-definition matching.** `same_source_path` now
  canonicalizes both sides before comparing, so provisional import locations
  are detected reliably when paths arrive in short/long or aliased forms.
- **Test and CI hardening.** Workflow golden comparisons normalize the host
  OS/architecture at comparison time; live LSP tests allow slower cold
  starts (30s request timeout, 60s clangd declaration retry) and match
  canonical workspaces for clangd cleanup; the Live LSP workflow installs
  `rust-src` explicitly. Rust API LSP tests allow 15s for fake-server
  initialization on slow CI runners.
- **Verification.** `cargo fmt --all -- --check`,
  `cargo clippy --workspace --all-targets -- -D warnings`,
  `cargo test --workspace --locked`; CI Rust tests pass on Ubuntu and
  Windows; Live LSP passes on Ubuntu and Windows
  (Rust/C/C++/Go/Python/TypeScript).

## 0.20.0 (2026-12-21) — Issue & PR Intelligence: offline PR briefs, policy gates and issue drafts

Adds offline, forge-agnostic PR and issue workflows built from the code graph
and pure-`gix` history. No GitHub/GitLab tokens or network clients live in
CodeRadar; `gh`/`glab` posting stays an outer pipe.

- **Semantic PR brief (`pr brief` / `coderadar_pr_brief`).** Diffs graph
  states from the merge-base to `HEAD` or the dirty worktree (`--worktree`).
  Classifies added/modified/renamed/deleted entities, flags public-surface
  signature/removal changes, ranks blast radius by fan-in (LSP `1.0` vs
  heuristic `0.5`), and reports new cross-module edges, new file cycles,
  confidence drops and newly unresolved calls. Reviewer suggestions combine
  entity-span blame with rename-aware path history (30-day half-life, bots
  excluded unless requested, emails only with `--include-emails`).
- **Pre-PR policy gate (`pr check` / `coderadar_pr_check`).** Evaluates
  `[pr.check]` from `.coderadar.toml`: `max_new_unresolved` (default `0`),
  `allow_public_breaks` (`false`), `blast_radius_warn_threshold` (`5.0`; `0`
  disables), `forbid_new_cycles` (`true`), and `mode = "warn" | "fail"`
  (default `"warn"`). Findings carry rule, severity, `file:line:col`, entity
  id and related ids; `--strict` or `mode = "fail"` exits `1` in the CLI.
- **Symbol-anchored issue drafts (`issue draft` / `coderadar_issue_draft`).**
  Anchors to canonical ids, unique names, `file:line[:col]`, paths or
  Python/JS/TS/Rust/Go/C/C++/Java stack frames (`--trace`, file or `-` stdin).
  Returns depth-bounded callers/callees with provenance, rename-aware churn,
  exact entity-span ownership, a pure environment/LSP-config snapshot,
  related files, optional policy finding and compact Markdown. Missing
  targets raise `NotFound`; no symbol is fabricated.
- **Findings-to-issue export (`issue from-diff`).** Converts each `pr check`
  finding into an `IssueDraft` with `policy_finding`, explicit
  `drafts_total`/`truncated` metadata (`--max-drafts`), and honest empty-target
  drafts for removed/deleted entities.
- **Uniform surfaces and contracts.** All four results share
  `schema_version = 1`, deterministic ordering and explicit truncation
  counters, rendered consistently by typed Rust `Project`, CLI, MCP and
  Python (`ops`, `CodeGraph` and the Rust facade). MCP gains
  `coderadar_pr_brief`, `coderadar_pr_check` and `coderadar_issue_draft`
  (83 tools total: 33 shared + 50 Rust-only helpers).
- **Docs and CI.** New `docs/CI.md` with a reusable GitHub Actions gate +
  sticky PR brief comment recipe and a GitLab example; updated README,
  architecture, quick reference, install, library, JSON schema and bundled
  CLI/MCP skills.
- **Verification.** Golden fixtures for all four contracts; core workflow
  tests, `rust/coderadar/tests/workflow_api.rs`, and
  `tests/test_workflow_intelligence.py` covering Python ops/facade, Rust CLI,
  reference Click CLI, MCP tools, truncation/compact mode, config modes and
  exit codes. Full workspace tests, clippy, ruff, CLI parity, MCP conformance,
  import surface, cutover verify and the full pytest suite pass.

## 0.19.0 (2026-12-21) — One engine per Project: per-root instances, generation publication, typed cutover

Closes the multi-project gap planned in `docs/plan-multi-project-engine.md`
(steps 1–4): one engine per `Project`, no reload when alternating roots, and a
long read on one root never blocks a read on another root or a read during a
same-root reindex. Public `coderadar::api` signatures, serde payloads and
CLI/MCP/Python output are unchanged.

- **Config and paths (step 1).** `config_activation` gains a pure
  `LoadedConfig` / `load_file_config` / `load_root_config` /
  `json_for_config` path and the cache exposes explicit-fingerprint load/write.
  Owned handles honor `ProjectConfig::config_file` consistently for graph
  build, cache fingerprint and mutation policy.
- **Per-root engines and explicit read inputs (step 2).** New
  `core_indexer::engine::{Engine, Generation}` owns a canonical root, effective
  config/fingerprint, one published generation, a private writer graph and a
  root-keyed write permit. Same-root opens with matching effective config
  reuse the resident engine through a weak registry; different configs get
  separate engines that share the root permit (Windows `\\?\`/case aliases are
  normalized). Graph, mutation, smells, clones, scaffolding, dead-code, OKF
  and vector/HTTP embedding paths take explicit root/config/fingerprint inputs
  so rows, sources, edges and cache files stay local; legacy process-global
  wrappers remain for the default adapter.
- **Writer serialization and generation publication (step 3).** Reindex builds
  a private graph under the root permit and publishes once; readers captured
  earlier keep the old generation, and failed opens/rebuilds preserve it.
  Mutations, embeddings, synthetic routes and attached front-end writes use
  the same permit; mutation plans are per engine.
- **Typed cutover, default sessions and lifecycle seam (step 4).**
  `Project::open` owns an engine and typed reads capture one generation plus an
  explicit port context; attached CLI/MCP/Python handles read the default
  adapter. `set_project` swaps the handle target atomically without disturbing
  in-flight reads. New `coderadar::lifecycle::ProjectLifecycle` exposes
  `probe_writer`, `quiesce` and `close` outside `coderadar::api`.
  `coderadar` gains a `watcher` feature forwarding `core_indexer/watcher`;
  `--no-default-features --features embed` and `embed,watcher` remain
  pyo3-free. Managed per-engine watchers, provenance retry ownership and the
  leased transport/registry (steps 5–6) remain deferred to Weave milestone M4.
- **Memory measurements.** Isolated-process measurements for this repo and
  Weave are recorded in `docs/plan-multi-project-engine.md`: graph cache is
  12.1 MB / 11,023 entities (coderadar) and 15.5 MB / 10,519 entities
  (Weave), working private bytes about 114 MB and 112 MB per root after open
  (~10.5–11 KiB/entity including indexes), and local 512-d vectors add
  ~3.3 KiB/row (~24 MB per repo). The 10-minute idle eviction stays; no byte
  budget is justified yet.
- **Verification.** `rust/coderadar/tests/api.rs` race/barrier tests pass 8/8
  (warm alternating roots without reload, cross-root and same-root read
  progress during parked reads/reindex, old/new generation boundaries, atomic
  switch, same-root reuse and shared write permit, Windows alias, alternate
  config invalidation, root-local IDs/sources/edges). Targeted Rust/Python
  tests, CLI parity, MCP conformance, import surface and cutover verify pass;
  `cargo fmt --check` and clippy are clean.

## 0.18.0 (2026-12-20) — Rust library API, feature flags, per-project concurrency, HTTP embeddings

Makes CodeRadar usable as a plain Rust library (for Craie and other Rust
consumers) while keeping today's default product unchanged.

- **Feature flags.** `coderadar` now has `python`, `embed`, `cli` and `mcp`
  features, all on by default. `core_indexer` gains `python`, `watcher`,
  `embed` and `dynamic-ort`. PyO3 bindings moved out of `lib.rs` into
  `python.rs` behind `python`; `--no-default-features --features embed`
  builds without pyo3.
- **Library API.** New `coderadar::api` module with
  `Project::open(root, ProjectConfig)` and typed methods for the 33 shared
  operations plus `cycles` and `coupling`. Every parameter and `Row` type
  derives `Serialize`/`Deserialize`; rows carry the same JSON shape as the
  existing front ends (including `schema_version`). CLI, MCP and Python
  bindings now route shared operations through the API.
- **Session id and dry run.** Mutations accept typed `session_id` and
  `dry_run`; `session_id` flows into `provenance_record_edit` events
  (`MutationOutcome` carries the caller's id; `None` keeps the process
  default).
- **Concurrency.** `Project` is `Send + Sync`. Reads share the engine gate
  and run concurrently; mutations and reindexes serialize per canonical
  project root.
- **External embeddings.** `[embedding]` accepts `endpoint_url`,
  `api_key_env` and `timeout_ms`. Vectors can be requested from an
  OpenAI-compatible `POST /v1/embeddings` host (for example
  `silk-onnx-serve`) without loading the local ONNX model; works with or
  without the `embed` feature.
- **OKFgraph 0.20.0.** The bridge dependency is bumped to `=0.20.0`.
- **Docs.** New [`docs/library.md`](docs/library.md) covers features, the API
  and HTTP embedding configuration. `Project`/API/CLI/MCP/Python parity
  suites remain unchanged.

## 0.17.1 (2026-12-20) — Rust dead-code fixes, type aggregation, schema v1, cycles/coupling

Addresses GitHub issue #2 with the Weave `spaghetti.py` audit as the spec for
the cross-file reports. The Rust surface is additive; the 33 shared operations
keep their names and payload shapes.

- **Rust dead-code false positives.** Rust field receivers now resolve through
  struct field types and chains (`self.style.inner.apply()`,
  `self.state.snapshot()`), including references and smart pointers (`&T`,
  `&mut T`, `Box<T>`, `Arc<Mutex<T>>`, `Option<T>`, ...). Calls inside closures
  and `async` blocks attribute to the enclosing function; `let` bindings and
  `Type::new()` constructors contribute receiver types. Trait impls record
  their trait: standard/runtime traits (`Drop`, `Display`, `Iterator`,
  `Future`, `From`, `Default`, ...) are production roots, while other trait
  impl methods are capped at the weak-surface tier (≤0.45) instead of High.
  Function-valued references (fn-pointer tables) stay on the weak-surface path.
- **Cross-file type aggregation.** Rust `impl Type` blocks resolve to the
  defining `struct`/`enum` across modules and `use` imports, so `god-class` and
  `brain-method` aggregate methods/WMC/files per type. Findings gain
  `type_methods` / `type_files` signals and a message note when methods span
  files; unresolved impls keep their file-local identity instead of merging
  same-named types.
- **`else if` nesting depth.** Flat `if / else if / ...` chains count as one
  nesting level (Rust and Python); genuine nesting inside `if`/`else` blocks
  still increments. Cyclomatic complexity still counts every condition.
- **JSON schema versioning.** Report rows (`callers`, `callees`, `query`,
  `get-smells`, `dead-code`, `find-clones`, `find-scaffolding`, `cycles`,
  `coupling`) carry `"schema_version": 1`; `diagnose` carries it on its result
  object. Row-level stamping preserves the 0.17.0 JSON array shape. New
  [`docs/json-schemas.md`](docs/json-schemas.md) documents every field, the
  smell rule/signal vocabulary (uppercase `WMC`/`CBO`), and the compatibility
  contract.
- **Native `cycles` and `coupling` reports (Rust CLI + Rust MCP only).**
  `coderadar cycles [--level file|function|type] [--min-size 2]` reports
  call-edge SCCs (iterative Kosaraju, widest first); `coderadar coupling
  [--min-fanout 12] [--min-complexity 8] [--types A,B]` reports function hubs
  and per-type method/WMC/file/fan metrics. Both accept `--format text|json`
  and are exposed as MCP tools `coderadar_cycles` / `coderadar_coupling`. They
  are deliberately not added to the Python `ops.OPERATIONS` shared surface in
  0.17.1; the MCP tool count is 45 (33 shared + 12 Rust-only helpers).
- **Verification.** New Rust tests cover field/closures/trait impls, cross-file
  god-class aggregation, `else if` nesting, and SCC/coupling; Python contract
  tests port the `spaghetti.py` smell samples/drift cases. CLI parity, MCP
  conformance, import surface and the full Rust/Python suites pass.

## 0.17.0 (2026-12-19) — Rust switchover and OKFgraph migration

The 0.17.0 release completes the OKFgraph migration and the Rust surface
switchover. The live code graph is in memory with a disposable postcard cache,
history and bytes are read from Git through `gix`, and durable annotations,
comments, provenance and optional entity vectors live in OKFgraph 0.19.0 over
`okf serve` (`okf-ops/1` HTTP). No runtime SQLite database is opened and no
legacy store must be loaded.

- **Full Rust cutover.** The `coderadar-rs` wheel packages the Rust shim
  (`rust/coderadar/python` + `_native`) and its `coderadar` console script runs
  the Rust CLI in-process (`_native.cli_run`). The standalone binary remains
  the primary product install and reports the product name in `--help`.
- **Git owns history and bytes.** `gix` replaces the old Git backend for
  commits, trees, blobs, branches, diffs, renames and worktree status.
  `as_of`, `changes_between`, `history` and byte reads use Git directly; the
  history-ingest ledger, blob store and archive database are deleted.
- **Disposable graph cache.** `.coderadar/cache/graph.bin` is a postcard
  projection cache with a BLAKE3 `coderadar.cache.v1` config fingerprint and
  extractor version. Missing, corrupt, stale or mismatched caches rebuild
  cleanly and are never backed up.
- **OKFgraph annotations/provenance.** Annotation, comment and open-items
  operations are thin proxies over OKFgraph 0.19.0, with deterministic
  markdown lint/repair in Rust. Mutations record batched provenance events
  (`provenance_record_edit` / `provenance_record_commit`) with BLAKE3
  `coderadar.file.v1` pre/post hashes, unified diffs, unified session ids and
  HEAD-aware `based_on`; chain verification and agent blame are available.
  Without a live owner annotation/provenance operations return explicit
  `OKF_UNAVAILABLE` naming `okf serve`; live code operations work without it.
- **Embeddings: ONNX `embroider`.** `embroider = "=0.17.1"` with
  `ort = "=2.0.0-rc.13"` runs `google/embeddinggemma-2`, 512d INT8 CPU
  (FP16 CUDA when configured), preprocessing `pp2`. Dedup keys are
  `{model}#pp2#{BLAKE3("coderadar.embed_body.v1", text)}`. Vectors persist to
  OKFgraph `code_entities_*` ops by default, or disposable
  `.coderadar/cache/vectors.bin` with `embedding.store = "local"`.
- **BLAKE3 hash contract.** Domain-separated BLAKE3 replaces application
  hashing for file state, cache fingerprints, provenance chain/hashes and
  embedding dedup; fixture vectors pin `coderadar.file.v1`,
  `coderadar.cache.v1` and `coderadar.embed_body.v1`.
- **Removed obsolete operations.** `ingest_history` / `ingest-history`,
  `ingest_status` / `ingest-status`, `verify_history` / `verify-history`,
  `backfill_commit_index`, `backfill_commit_messages`, `archive`,
  `store-repair`, and `rebuild-store` are removed from Rust CLI/PyO3/Python
  reference/MCP/assets/tests. `sync_git` and `migrate_to_commit_time` remain
  public entry points with explicit unavailable refusals explaining the
  ledger removal.
- **Annotation migration.** `coderadar migrate annotations` now requires a
  pre-exported `coderadar.annotations.v1` JSON document via `--export PATH`
  (`--store PATH` is a deprecated alias). It accepts only JSON, refuses
  legacy SQLite with guidance to export from v0.16, never renames, moves or
  deletes the source, and reports `backup: null`. Export from the previous
  v0.16 install with `coderadar export-annotations --out annotations.json`.
- **Legacy `[database] path`.** Accepted with a deprecation warning and mapped
  to the disposable cache/runtime; it never opens a database.
- **Packaging/CI/release.** Wheel and sdist build from `rust/coderadar`; the
  bundled skills and query reference live in the shim package and are checked
  in release artifacts. CI builds the reference `_core` extension beside
  `py_agent/src` for differential tests; release version checks cover the
  Cargo workspace too. `scripts/verify_bundled_assets.py` verifies wheel and
  sdist payloads.
- **Cutover helper.** `rust/cutover.py` verifies against a fresh fixture,
  supports `--release`/`--bin`, can install the real binary with
  `--install-binary DIR`, detects Windows `.exe` launcher shadowing, backs up
  and restores foreign installs on `--force`/`--uninstall`, and refuses
  foreign files without `--force`.
- **Release note.** The workspace pins `okfgraph = "=0.19.0"` with only the
  `client-blocking` feature. OKFgraph 0.19.0 is published on crates.io, and
  the committed `Cargo.lock` resolves the registry package (source +
  checksum) with no local path patch or `[patch.crates-io]` override.

## 0.16.0 (2026-11-14)

Two axes you can address, a prefix you can backfill, and a store that says whether
it is whole. A caller may name a commit — sha, branch or `{branch}#{n}` generation —
instead of an instant, on either axis; a store that starts at a later commit may be
given the history before it, in newest-first chunks that answer the same valid axis
as one in-order ingest; and both the read surfaces and the store's own ingest report
say which fact an answer rests on. Four entries below, newest first; P5b.5 and P9
close, P5b.4 opens commit addressing.

- **The store's own ingest state (P9, slice 2).** `coderadar_ingest_status`
  (`coderadar ingest-status`, `ops.ingest_status`) reports what the store
  records about its own history: per name and per lineage the cursor, stamp,
  horizon, tip, generation, recorded commits and completion marks, and the
  declared format. It is Q-10's answer — the ingest *report*, never the
  write — with `completions < commits` naming `backfill_commit_index` as
  the repair. An address-only name reports its owner lineage and no cursor;
  ghost commits stay out because they describe one run rather than the
  store, and coverage remains `verify_history`'s question. Reads never
  create a store: a missing path refuses by name. (35 MCP tools.)

- **The temporal read surface (P9, slice 1).** `coderadar_as_of` takes `at`
  (a sha, a branch, or a `{branch}#{n}` generation), `branch`, `valid` and
  `strict`; `coderadar_changes_between` takes `valid`. `coderadar as-of`
  gained `--at/--branch/--valid/--strict`, `changes-between` gained
  `--valid`, and QUICKREF, the MCP skill and the server instructions name
  them in the same commit. The answers already named their axis; the
  surface's job was passing the arguments through.

- **Commits as addresses (P5b.4).** `at=` now takes a sha or a name the store
  knows — a branch, a `{branch}#{n}` generation, an address-only name — on
  either axis, and resolves it to the instant that axis folds at: the
  recorded axis at the commit's completion (when the ledger learned it), the
  valid axis at the commit's own stamp (what its rows carry, nudge included).
  The two instants are the point of the feature; folding the valid axis at a
  completion instant would answer the present for a commit from last year.
  An unknown sha or name refuses by name and never rounds to a neighbour; an
  address that resolves into a branch lineage still refuses with
  `ValidBranchNeedsU2` on the valid axis.

- **Backfill windows (P5b.5, the ingest half).** `ingest_history` takes
  `to=<sha>`: every commit after `from` and strictly before the lineage's
  belief start, walked forward and written as closed intervals that abut
  the belief they precede, so a store that starts at a later commit can be
  given its prefix. `from=None` reaches the root; `to` must be the belief
  start (`report["belief_start"]`), which the report states so callers
  chain chunks newest-first instead of guessing. A window's first commit
  writes its whole tree (it is the store's new root), each file closes
  where its next belief begins, no sweep/edges/cursor/stamp/tip/horizon
  moves, and a closed id's life ends with the tombstone the forward run
  would have written — otherwise the live projection would keep listing a
  deleted entity. The proof is Doctrine VIII's pair: a history ingested as
  contiguous chunks newest-first answers every commit's valid axis
  identically to one in-order ingest (six tests, incl. a deletion and a
  never-touched file). Two engine-side arms were the price: a closed
  version may backfill before a settled (closed) incumbent, not only an
  open one, and the unchanged-content gate keeps a byte-identical row
  whose start precedes the resolved one.

## 0.15.0 (2026-11-13)

Temporal P5: history as it was lived. A store can now be filled from git
one commit at a time — every fact stamped with the commit that produced it —
and then read at a time, on a branch, or on the belief axis, with each
answer naming the basis it came from and each refusal naming its reason.
Annotations, comments and the users' task lists live on the same ledger and
leave it as a document (`coderadar.annotations.v1`), so the store's own data
survives a rebuild. Nineteen entries below, P5a through P8, newest first;
the top one is the store contract all of them stand on — one engine per path, per process.

- The store is opened once per path, per process. A second open of a store this process already
  holds now joins the live handle instead of constructing a second engine. Two measured reasons:
  libSQL refuses a second `Database` on a live path on POSIX (`SqliteFailure(5, "database is
  locked")` — the ubuntu runner failed every op that opened a store beside a loaded graph, a
  second `ingest_history`, or a backfill; Windows tolerated it, so the bug was invisible off CI),
  and closing either of two engines is not safe — the survivor keeps answering current reads but
  loses the rows the close folded into its snapshot. Engines therefore live until the process
  does, which is what the design already assumed; the sharing is new, and `ops.rebuild`'s
  move-before-open order (P8) is unchanged and still required.
  The registration is one critical section — lookup, open and insert under one lock —
  because releasing it in between let two threads open twice and each keep its own engine
  (silent on Windows, `database is locked` on POSIX); and the registry key is the path the
  filesystem reports for an existing file, so letter case and symlinks fold where the
  platform folds them and nowhere else. `forget_store` accepts both spellings, which is
  what `ops.rebuild` needs after it moves the file.
- P5b.5, slice 1 — the backfill write shape. The store's bulk concept write accepts a closed,
  non-retirement version starting before the live open one, provided its `valid_to` is at or
  before the live belief's start: the past gains an abutting interval, the open belief keeps its
  end, and nothing is superseded. The engine already had the machinery (the projection's write
  declines the update, the row is logged and marked for the next read's correction); the refusal
  was ours, a forward-only fallback in `upsert_concepts_bulk`. Open-in-the-past, a span inside the
  live belief, and a backfilled retirement still refuse before anything is written, and a chained
  backfill now reads correctly on the valid axis with invariants clean. The ingest window that
  uses this is the next slice.
- P6b, aggregation and the "why" join — the checklists get a reader and every search hit
  can say why. New op `open_items` (CLI `open-items`, MCP `coderadar_open_items`) lists the
  unchecked task items of every live annotation under a scope: the scope names an id or an
  ancestor of one (`a.py` is the file, `a.py::C` reaches `a.py::C.m`, `pkg/` the directory),
  only current versions count (a superseded body's items are gone), a retired row
  contributes nothing, and comments never appear — only lists can be aggregated. `search`,
  `search_similar` and `search_hybrid` now attach `notes` to a hit: the live annotations
  and comments anchored to the entity, to an enclosing id or to its file, newest first and
  named by kind, so a result answers "why next to what". A hit with no notes carries no key,
  so existing shapes are unchanged. The note-as-embed-target half of P6b is deliberately
  deferred with its reason recorded (concepts are not projection entities; the vector table
  would score notes and then drop them, and a notes map would cross INV-13's count line).
  Gates: 598 lib; pytest 1390 passed / 1 skipped / 1 xfailed.
- P8, the data boundary — the store's own rows leave and come back (A-9/INV-18):
  `export_annotations` writes every annotation/comment chain as one `coderadar.annotations.v1`
  document (id, kind, about, n, mint lineage, and each version's body, start, close and retire);
  `import_annotations` validates every row before its first write, replays each chain
  oldest-first through the write path's own upsert, and reads every row back and compares it to
  the file before reporting success. Bodies import verbatim — a newer linter must never rewrite
  stored history — and an existing id refuses unless `on_conflict="skip"` reports it. New ops
  `ops.rebuild` and CLI `rebuild-store` turn Q-9's remedy into a command: the old store moves to
  `coderadar.db.pre-rebuild-<stamp>` (never deleted), the export comes off the backup, the history
  re-ingests with the migration's D-6 c selection (both ops now share `_lineage_plan`), and the
  chains come back verified. A rebuild is one-shot per process — the engine locks a store file
  for the life of the process that opened it — so it refuses a loaded graph and runs as a fresh
  CLI invocation. New: `coderadar export-annotations`, `import-annotations`, `rebuild-store`;
  `CodeGraph.export_annotations`/`import_annotations`. INV-18 is tested end to end.
  Gates: 596 lib; pytest 1377 passed / 1 skipped / 1 xfailed.
- Temporal P5d, commit-driven half — git drives the sync (A-8/D-4 a1): `ops.sync_git` brings a
  commit-time store up to date in four acts. It ingests the trunk and every branch whose tip has
  commits of its own (D-6 c), records merged names as commit addresses, sweeps observations, and
  writes the marks the next call reads (`coderadar.git.checkout`, `.head`, `.dirty` as
  `{path: sha256}`). The sweep is the plan's D-4 a1: a checkout returns the left lineage's
  recorded dirty files to *its* head (`source: "checkout"`) and records the carried edits on the
  new lineage; a same-lineage sync records edits made while CodeRadar was off
  (`source: "startup"`) and reverts, and re-recording unchanged bytes does nothing. A detached
  HEAD's sweep is skipped with that reason, per-branch refusals ride the report, and `GitWatcher`
  polls HEAD and calls the op (`coderadar watch --git` starts one; `poll_once()` is public so a
  daemon can drive it). The sweep writes the store; reloading the in-memory graph after a
  checkout is the caller's step. Gates: 596 lib; pytest 1370 passed / 1 skipped / 1 xfailed.
- Temporal P5d, second slice — an observation names its lineage (A-8/D-4/INV-17): a bare
  `update_file` or `remove_file` now lands on the branch the working tree is checked out on,
  recorded in `coderadar.git.checkout`, instead of assuming the trunk. A branch-owned file
  updates its own mint row; an inherited id writes the branch's overlay version (Macrame W2) and
  the trunk's row stands untouched; removals retire through the branch's own act; a branch
  observation persists no edges (P5a.4's rule) and seeds only its own nudge mark
  (`coderadar.observed.{lineage}`). The update report names the lineage. An index-now store keeps
  its one lineage and ignores the record, and `analyze` refuses a branch checkout by name rather
  than asserting branch content on the trunk — its sweep and edge pass are trunk-shaped until the
  checkout sweep lands. Gates: 595 lib; pytest 1365 passed / 1 skipped / 1 xfailed.
- Temporal P5d, first slice — observation writes (§3.1.3/A-7/INV-17): an index-now write on a
  git-filled store is no longer refused. `update_file`, `remove_file` and `analyze` record what
  they saw, stamped at the instant they saw it on both axes, with the previous interval closing
  where the new one opens — and every row says where it came from (`extra.coderadar.source`,
  plus `tool`/`plan_id`/`attempt_id` for a mutation). A synchronized mutation is `Applied` again
  and its sync summary reports `observations: [{file, observed_at, source}]`; INV-12 narrows to
  "every row's axes mean what its source says", and provenance is blind to the unchanged-filter,
  so a no-op reindex asserts nothing instead of churning `valid_from`. H-26 lands with it: the
  store marks the latest observation (`coderadar.observed.main`) and both ingest arms seed the
  nudge chain with it, so a commit discovered afterwards that would open a start behind a
  recorded belief is nudged past it and counted in `stamps_nudged`. F5 flips. Gates: 595 lib;
  pytest 1359 passed / 1 skipped / 1 xfailed.
- Temporal P5b.3 — the valid axis on the trunk (A-2/D-3/INV-16): `as_of` and `changes_between` take
  `valid=True`, `CodeGraph.as_of` / `Snapshot` pass it through, and the `_core` reads carry it as a
  flag, so MCP/CLI/Python share one lowering — Macrame's `reconstruct_as_of(AsOf::valid_at(..))`.
  A valid read names the instant itself as its fold instant and reports `basis: "valid"`: no
  horizon, no commit index, and the rendered answer says so. Branch reads refuse with
  `ValidBranchNeedsU2` (Macrame's lineage-resolved valid fold, 0.23.0) rather than folding the trunk
  for a branch, and `at=` refuses with `ValidAtNeedsP5b4` — an axis is never crossed by guessing.
  `history_of` needs no flag (its spine is the valid axis) and `verify_history` stays a
  recorded-generation audit. Gates: 592 lib; pytest 1353 passed / 1 skipped / 2 xfailed.
- Temporal P5b.7 — rename links (A-11, F6 flipped): `plan_ingest` turns on git's rename detection at
  its default 50 %, and the ingest writes one ordinary ledger row per renamed id under
  `renamed:{old_id}` (the new id, the commit, both paths and the score), plus the same payload under
  `became:{new_id}` so reads can walk backwards by id lookup. Kind `rename` joins the INV-13
  exclusions. `annotations_on` and `comments_on` follow the chain in both directions and mark rows
  reached through a link with `via_rename`; `history_of` continues across a chain of renames
  (newest-first, older files' versions tagged with `file` + `via_rename`); `find_entity` resolves a
  retired id forward. An annotation is never moved. The similarity is `100` only for a byte-identical
  pair and `null` otherwise — git2 exposes no score, so nothing is guessed. Gates: 592 lib; pytest
  1346 passed / 1 skipped / 2 xfailed.
- Temporal P5b.6 slice B — branch generations (D-5): a branch whose cursor left its history (a
  rebase, or a rewrite that keeps the base) takes a new lineage generation `{branch}#{n+1}` instead
  of refusing — the trunk is synced first so the new generation forks at today's tip, the name
  resolves to the newest generation through `kv coderadar.branch.lineage.{branch}`, and every sha
  of the older generation still resolves through the commit index. A rewritten trunk refuses with
  `TrunkRewritten`, and a branch whose tip moved onto the trunk's own chain refuses with
  `BranchNowMerged` (that name is an address per D-6 c; an empty generation would answer nothing).
  Generation lineage names carry `#`, outside Macrame's kv charset (D-280), so keys hex-encode an
  unsafe name behind a `:` marker while plain names keep their old spelling — a pre-phase store
  keeps its cursors. Gates: 591 lib; pytest 1338 passed / 1 skipped / 3 xfailed.
- Temporal P5b.6 slice A — branch selection, commit addresses, `parent_drift` (D-6 c): the
  migration's default branch set is now one lineage per distinct tip the trunk does not already
  hold; every other name (a merged branch, a remote-tracking name sharing a tip) is an **address**,
  recorded once at migration and resolved through the commit index — no fork, no
  `cross-lineage-id`. `branch_plan`/`record_branch_addresses` (internal ops) do the git side; each
  commit records its owning lineage (`kv coderadar.commit_lineage.{sha}`) and each name its tip
  (`kv coderadar.branch.tip.{name}`). Reads fold on the address's *owner* lineage and report
  `address`, `parent_drift` (recomputed at every ingest: the parent commits after the fork the
  branch can still see) beside the P5b.3a labels; unknown names refuse with `UnknownBranch` on a
  commit-time store and are untouched on an analyze-only one. Gates: 591 lib; pytest 1334 passed /
  1 skipped / 3 xfailed.
- Temporal P5b.3a — horizon and commit index (`f44ea65`, `81dc8c3`): every lineage gets a horizon
  (`kv coderadar.horizon.{lineage}`, written once, never moved) and every commit a completion
  instant (`kv coderadar.commit_done.{lineage}.{sha}`, recorded by the loop after its last
  sub-generation and before the next commit's first write, D-7's format flag = 1). The default
  temporal read grows a git-history arm: a read before the horizon resolves to the last commit at
  or before the instant and folds at its completion, and every result names `basis`
  (`recorded`/`git-history`), the commit sha, the horizon and `dirty_at_commit`; `BeforeHistory`
  and `BeforeHorizon` are reasons, not blanks, and `at=<sha>` addresses a commit directly (A-3).
  F1 flipped. A pre-phase store rebuilds its index from the `commit:{sha}` rows once
  (`ops.backfill_commit_index`, auditable, collisions reported). Two bugs the tests caught, both
  about what a completion instant must cover: the first import's tail backfill replaced the
  completion the loop had just written with its derived (earlier) one — it fills only now — and
  the derivation ignored `concept_cuts`, so a branch's sweep landed after the instant the arm
  folds. Gates: 589 lib; pytest 1324 passed / 1 skipped / 3 xfailed.
- Temporal M6-g — macrame-db `0.22.0` uptake (P5b.1's mechanism delivered: `622bde4`,
  `af64b61`, review `a879070`): the stashed close-then-open draft (written against 0.19.1)
  is replaced by D-312's one-write supersession — the close of the prior open belief and
  the new row land in one call, one transaction, one stamp; a branch writer's takeover
  writes the cut and its own version on its own lineage. Slice 2 resolves each branch
  write through Macrame's own walk at the write's own stamp and compares every act
  against that same read (trunk rows against the trunk projection, branch rows against
  their resolved overlay/ancestor state); the sweep reclaims its own deletes. Review:
  retire is a forward tombstone on every path (trunk and the branch concepts arm);
  annotations keep the D-2a chain. Pin rides crates.io `0.22.0` (registry switch closed P5b.2 2026-11-11; engine identical to the rev pin).
  P5b.1 closed 2026-11-11: INV-15 proved on the migration fixture and a scratch self-host run (disorder 0 both); F2's sentinel fixed to both spellings (§7 order item 2 done).
- Temporal D-316 uptake (`29118b2`, amended pin `c84d9cd`, docs `4c9be77`): the trunk walk
  pastes the log's past below a cut or supersede through the walk, capped at the ancestry
  cutoff — the same past instant reads the same whatever the branch spelling; the
  annotations carve-out is written down. Amended D-316 caps the paste at the ancestor's
  fork cutoff, so a branch read of an inherited id no longer surfaces the ancestor's
  post-fork backfill. Gates at the pin: 582 lib green; pytest 1298 passed / 1 skipped /
  4 xfailed.
- Temporal K8 — post-merge heal for hollow stores (spec `7b66fb8`, built `51d8300`,
  review `b831d7e`, trunk-retire `f4663e5`): `reingest_merged_commits` (Rust op beside
  `ingest_history`, py `ops.reingest_merged_commits`, no MCP tool) re-walks the trunk's
  first-parent chain by named commit — never a cursor rewind — and heals only files still
  present in HEAD's tree whose module ids are hollow on the main lineage (foreign mint →
  adoption at the commit's own nudged stamp; trunk-claimed → named already-adopted;
  nothing minted → `no-mint`; absent → `gone-by-head`). `migrate_to_commit_time` runs it
  once after the branch ingests and reports it as `merge_heal`, counts kept out of the
  migration totals. Review: the whole chain walks (a healed id's later edit re-asserts at
  its own commit), the trunk arm reads Macrame's per-branch resolution for `main` (with
  the upstream slot-swap fix pinned), dry run and real run share verdicts, counters move
  only on a settled flush; a trunk retire speaks only for main (adopted ids retire as a
  trunk act, the mint lineage untouched). 8 Rust heal tests; py 4 (adopt, idempotent
  re-run, dry run, refusals). Gates at the review: 588 lib green; pytest 1302 / 1 / 4 xfailed.
- Temporal P5b.0: truth tests (`tests/test_p5b_truth.py`), one per finding F1–F6 of
  `docs/temporal-p5b-and-beyond.md`, each `xfail(strict=True)` with the phase that flips it.
  **Fix (P6a):** the cold loader classed annotation and comment rows as v1 leftovers, so a
  store holding one refused to load; on an index-now store the `build_graph` fallback then ran
  `analyze`, whose v1 sweep retired every annotation, and a commit-time store stopped loading.
  They now classify as `V2ConceptClass::Note` and are skipped.
- Temporal P5a (DR-41, **accepted — Q-6 yes (`bf618e0`); released in 0.15.0 with P5b.1,
  P5b.3a and P5b.6, at store format 1 — D-7 d in `docs/temporal-p5b-and-beyond.md`;
  Q-7, Q-8 answered, Q-9, Q-10 open; migrating a pre-0.15 store is the store owner's
  `migrate-to-commit-time` run, not a release step**; Q-9 closed later in
  this release by P8 `rebuild-store`, Q-10 by P9 `ingest_status` in 0.16.0):
  commit-driven ingestion writes history at commit time. `plan_ingest` walker (P5a.1),
  stamped valid_from threading with the INV-11 nudge and Zulu boundary (P5a.2),
  `ingest_history` op + CLI `ingest-history` with per-commit stamped flushes, commit
  concepts and `kv` cursors (P5a.3), branch ingestion with fork discipline, pointers,
  tombstones and lineage-scoped sweeps (P5a.4), and `migrate-to-commit-time` op + CLI
  (P5a.5): a new store, trunk first then each branch, one `compute_embeddings` pass
  over the final state, per-branch coverage in the report. Fixed along the way:
  a strict-descendant fork-scan bug, flush-failure now halts (both lineages),
  sweep/retire/embedding-hash writers carry the mint lineage, `list_branches` FFI.
  No MCP tools (H-13). The pre-migration store stays the only record of prior belief.
- Temporal P6c slice, ahead of P6a (DR-45 filed as implemented): commit
  message bodies. `CommitMeta.body` rides `commit_concept`'s payload for new
  ingests; `backfill_commit_messages` ops-only healer (no CLI/MCP/SKILL surface) heals pre-body rows from
  `git log` on each row's own mint lineage, idempotently; unknown shas and
  body-less commits skip auditable. Proven on the scratch migration (259
  healed, re-run zero). No MCP tool.
- Temporal P6a (DR-44 filed as implemented): annotation + comment
  concepts. Parser-based lint at the write boundary (repair-or-refuse,
  list grammar for annotations); present-tense trunk stamps; newest-first
  reads (ops + CLI + 4 MCP read tools, 33 total); retire-first deletion;
  INV-13 exclusion pins. 25 Rust + 19 Python tests.

## 0.14.0 (2026-10-28)

Temporal code reconstruction, phases P0–P4: the store can now be read at a
time, on a branch, and — for the first time — asked whether that history
holds the bytes it claims to.

- Temporal P0 (DR-36): `source_refs_at` — one fold serves N entity refs,
  absent-at-T omitted, corrupt concept fails the batch (`ff5fb96`).
- Temporal P1 (DR-36): `verify_history` — per-generation byte coverage
  over `recorded_generations` + `module_concept_ids`, report shape as
  contract, CLI `verify-history`, MCP `coderadar_verify_history`
  (28 tools) (`b964f1b`).
- Temporal P2 (DR-37): `changes_between` — added/removed/modified/moved
  per entity from recorded hashes over `all_concept_ids`, no byte reads;
  H-11 joined away by canonical grouping; CLI `changes-between`, MCP
  `coderadar_changes_between` (29 tools) (`92aafcb`).
- Temporal DR-42 (Q-2/H-3): `open_synthetic_triples` is an inclusion
  list — the hook sweeps exactly the `synthetic:` namespace it mints,
  not every future edge type (`600d689`).
- Temporal P3 (DR-38): `content_version` spine — timeless
  `{path}@{digest}` concepts, no edges (a `HAD_CONTENT` edge would pin
  blobs hot against the archive scan); digest-free payloads, parent and
  intervals derived from chain order; one flush one commit; `history_of`
  read + CLI `history` (MCP surface stays 29 tools) (`f3625c6`).
- Temporal P4 (DR-40): branch-aware reads — lineage-resolved folds
  (`reconstruct_on`) with `branch=` on every temporal read,
  branch-minted pointer concepts (`branch:{branch}:content:{path}`,
  same-id turnover so superseded bytes archive), ancestry-union sweep
  universes, `ops.branches()` (MCP surface stays 29 tools) (`a4ac405`).
- Fixed (H-12): `persist_edges` wrote edge batches non-atomically and
  failed silently. `INSTANTIATES` was derived from a `Vec` with no dedup,
  so a function constructing the same class twice emitted two identical
  assertions sharing one `valid_from` — a UNIQUE violation that aborted
  the run *after* earlier batches had committed, reported only as
  `[diag]` with a zero exit. Measured before the fix: 53 affected
  functions, 2,619 edges of a generation missing. Now deduped at the
  flush boundary, and a failure reaches the caller as
  `edge_persist_error` on the reindex report (`53cac4d`).
- Known (H-13): the DR-30 blob notice counts *this run's* puts, not the
  store's coverage — `verify_history` is the only surface that measures
  coverage. On a store indexed before this release, expect a low number:
  the self-host store read 0.01% before a re-analyze and 3.19% after,
  because historical generations hold no bytes. Only commit-driven
  ingestion (P5, DR-41, deferred) can fill them.

## 0.13.0 (2026-10-26)

- Removed the deprecated Python spellings alongside the CLI aliases:
  `CodeGraph.find`, `CodeGraph.callers_of`/`callees_of`,
  `CodeGraph.plan_body_replacement`/`plan_signature_update`, the legacy
  `explore(start_id=…)` walk and `traverse(start_id=…)`/`edge_types=`
  keywords, and `Snapshot.callers_of`/`callees_of`/`explore`. Canonical
  names only: `node`, `callers`/`callees`, `plan_replace_body`/
  `plan_update_signature`, `explore(query=…)`/`traverse(entity_id=…)`.
- Removed the deprecated pre-0.13 CLI spellings: `analyze`, `rebuild`,
  `update`, `stats`, bare `blame`, `git-clean`, and `git-diff`, plus the
  `traverse` aliases `--edges`/`--depth` and direction aliases `in`/`out`.
  Use `reindex`, `update-file`, `status`, `git blame`/`git is-clean`/`git diff`,
  and the canonical traverse flags/directions.
- Skills ship in the wheel: `skills/` moved to
  `py_agent/src/coderadar/skills/` (package data, read through
  `importlib.resources`), so `pip install coderadar-rs` delivers the same
  `SKILL.md` files the drift tests read. `coderadar skills list|show|install`
  copies both packs into `~/.claude/skills` and `~/.config/opencode/skills`
  (`--project`, `--dest`, `--force`).
- The query-language reference moved inside the package
  (`py_agent/src/coderadar/docs/query-language.md`): `coderadar docs
  query-language` prints it, and MCP hosts can read `docs://query-language`.
  Both skill packs are MCP resources too (`skills://coderadar-mcp`,
  `skills://coderadar-cli`), so an MCP-only client can discover them without
  a repo checkout. CLI/MCP help now spell out the one surface exception:
  `coderadar_set_project` is `-C/--project` on the CLI. Release artifacts
  are gated on all bundled assets (`scripts/verify_bundled_assets.py`), and
  the Rust doc generator writes the packaged copy. Both packs now carry a
  per-command/per-tool reference (arguments, flags, defaults, edge-kind and
  rule-id lists) next to the task guidance, and drift tests fail when a
  command ships undocumented or a tool ships without a call signature.
- Call-site cascade for `update_signature` (§2.3): call argument spans
  are indexed at extraction, persisted as function-concept `call_sites`
  (parallel to `resolved_calls`, cold-start rehydrated), and consumed by
  `plan_signature_update` two ways — explicit `call_site_values` become
  real edits after on-disk verification, and `inject_defaults` synthesizes
  `name=default` keywords for pure-addition Python signatures. Removals,
  reorderings, required params, non-Python callers, and stale spans keep
  manual review.
- Vector persistence and hybrid search (DR-11, §2.10): embedding vectors
  persist to per-model `embeddings_<model>` tables (dedup hash rides the
  concept JSON; rehydrate on cold load, hash flush at persist), and
  `search_hybrid` fuses keyword + vector arms through Macrame's
  `HybridSearch` (RRF, `RRF_K=60`), surfaced as `ops.search_hybrid`
  (auto-compute retry mirroring `search_similar`), MCP
  `coderadar_search_hybrid`, and CLI `search-hybrid`. Epilogue:
  `search_similar` now reads the persisted table too (single registered
  model at the query width; ambiguous widths error naming the tables; no
  table falls back to the memory scan), so a fresh analyze answers
  without a recompute.
- All nine edge kinds populated (§2.6): `resolve_class_hierarchy` splits
  IMPLEMENTS from EXTENDS by target declaration; new `resolve_decorators`
  (DECORATES, unique-hits-only), `resolve_instantiations` (INSTANTIATES,
  overlapping constructor CALLS), and `resolve_references` (REFERENCES,
  overlap-free value references) run at all four cascade sites; `traverse`
  serves every kind downstream/upstream on the CLI, `ops`, and MCP.
- Field-type-aware CBO (§2.4): `coupling_between_objects` unions
  field-annotation type names resolved through the base tiers
  (same-module, import-aware, global-unique); stdlib names are skipped as
  external, ambiguous/self annotations couple to nothing. Golden pins
  hold (god-class fixture CBO stays 5.0).
- Config-file path maps (§2.5): `tsconfig.json` (`baseUrl` + `paths`,
  `extends` chains) and `pyproject.toml` (setuptools/poetry/hatch
  src-layouts) are discovered per directory — root plus every nested
  monorepo config, each anchored to its own dir — and the importer's
  nearest scope wins at resolution, ahead of the old convention/suffix
  fallbacks. Aliases match raw text before the `@/`→`src/` convention,
  and configured candidates get an exact-path tier so nested same-tail
  files can't steal the resolution.
- Cross-platform path normalization fix for Ubuntu CI.
- Guarded mutation compensation and explicit synchronization outcomes (DR-35,
  BUGS_QUIRKS #1): disk attempts use unique artifacts, verified backups,
  late stale checks, per-file atomic installs, installed-only/hash-guarded
  compensation, and tri-state post-write verification; the FFI reports an
  internal `disk_status`, and `CodeGraph.apply` assigns
  `Applied`/`RolledBack`/`RejectedStale`/`RejectedPolicy`/
  `ApplyIncomplete`/`RollbackIncomplete` only after synchronous graph,
  persistence, and derived-data synchronization. Renderers, MCP text, CLI
  JSON/exit codes, and `ToolRouter` propagate the same failure, per-file,
  sync, and recovery-path facts.

## 0.12.0 (2026-10-07)

- P2 agent enablement: `skills/coderadar-mcp` + `skills/coderadar-cli`
  (repo source of truth, installed to `~/.pi/agent/skills`),
  drift-tested against the tool registry (`test_skill_drift.py`);
  `codegraph-init` retired aside. Serving install verified current
  (version now resolves from pyproject.toml: 0.11.14 in both venvs).
  Old CLI spellings carry the 0.13-removal notice (pinned).
- Release-gate history proof: `as_of(before/after)` → old/new names AND
  bytes in one flow (`test_release_gate_history.py`).
- BUGS_QUIRKS triage: 9/10 fixed-with-evidence (#1 root-caused: re-base
  from lines[1..] + regression test; #10 carried, harness-side).
- §0.3 Rust cross-module resolution (DR-13): `use` parsing + `::` chains +
  `crate`/`super`/`self` roots + `Self::`/`Enum::Variant` + glob binding;
  fixture 1/6 → 6/6 in-repo, self corpus asserted 999 → 1320,
  dead-code 100 → 57 (`tests/test_rust_cross_module.py`). Trait-impl
  method attribution explicitly out of scope (stays external).
- macrame-db 0.19.1 uptake (no bump: dep patch, no user-facing change):
  `hydrate_historical` + `AttributeMode` fix upstream #3 through the
  bitemporal composition; `repro_walk_retired.rs` re-proven on a rename
  probe and un-ignored as regression pins; production stays on
  `bfs_over_state` by decision. libsql single 0.9.30, clippy 0, fmt clean.
- §3.2 read-path discipline pinned E2E (unchanged-tree reindex: revision
  stable, `indexed_at` never advances, 0 new blob bytes); §3.3 upstream
  traversal NO-GO for 0.12 with evidence (no ledger in-edges in Macrame
  0.19, no agent-trace need; re-check triggers defined). No bump.
- P4 hygiene: clippy 0 (`--all-targets`, `-D warnings`), rustfmt clean,
  `ruff check` clean, lint leg blocking in CI. Dead code deleted
  (`subgraph_bfs`, `is_ws_gap`, `resolve_method_call`).
- DR-33 latency gate re-baselined history-aware (1.5s + 20µs/log-row;
  wall printed for trends). No bump (test-only).
- DR-27: self-host `[mutation] allow` fixed to own dirs, deny-wins
  stated, `default_dry_run=true` kept explicit until D18.
- DR-29: `resolve/mod.rs` header aligned with the orchestrator cascade;
  no tracked `.pyc`, no flatbuffer sources (no-action half verified).
- Wire-or-cut: `agent/graphrag`, `lsp/pool`, `mutation/tool_router` KEPT
  as named P2/L4 seams with wiring triggers (cutting = churn).
- C + C# signature cases added to the Tier-1 table.
- Effective-excludes header states the matcher boundary (baseline+config
  counted, `.gitignore` walk-level listed-not-counted).

## v0.11.14 — §3.1 embeddings Phase 1 (DR-11)

- Dedup keys: `{model}#pp{version}#{xxh3}` — model id + preprocessing IN
  the key (switches retire by missing, never silent reuse); legacy bare
  hashes miss-and-heal once; format blob-ready for 0.13.
- One dimension per projection: Rust write gate (derives expected from
  stored) + query gate, explicit errors naming `recompute=True`.
- Embed-what decided: `signature + docstring` (function/class/module),
  `signature or name` (rest); routes carry no vectors.
- Silent 10k-per-kind cap replaced by exact-count enumeration.
- Model switches need `recompute=True` (clear-all + regenerate),
  threaded ops/API/MCP/CLI; configured dimension checked pre-store.
- Removed dead `truncated_dimension` (config + dedup).

## v0.11.13 — DR-32 call-edge accounting split

- `graph_stats` breaks out asserted/external/unresolved/route shares:
  `call_edges == asserted + external + unresolved + route_edges`, with
  asserted equal to live ledger CALLS (invariant pinned E2E).

## v0.11.12 — §3.4 retention + backup (DR-25)

- `ops.archive` / `CodeGraph.archive` over Macrame archive sessions;
  days-hot cutoff (`[retention] archive_after_days`, never auto).
- Cold-yet-readable; hot+cold backup pair with restore test (incl.
  pre-0.19 cold files). Operator doc `docs/store-and-retention.md`.

## v0.11.11 — §3.0 blob read path (DR-25)

- `Snapshot.read_bytes` (raw, byte-exact) + `read_source` (display) over
  reconstructed state; new `ops.ContentUnavailable` distinct from `None`
  (absent at T). Modules read whole-file; CRLF+CJK exactness proven.

## v0.11.10 — §1.10 FTS5 keyword search (DR-34)

- `search_symbols(query, top_k, raw)` over trigger-maintained
  `concepts_fts`: live-only, escaped-by-default, `[1,50]` clamp, 1s gate.
  MCP/CLI binding deferred to the surface pass.

## v0.11.9 — §1.3 framework extraction (DR-10)

- Routes are canonical `route` concepts (additive 7th kind) with
  persisted route→handler edges; `resolve` follows them; `_extract_star_exports`
  deleted. Steady state: zero tree walks via cached detection.

## v0.11.8 — step-4 surface rework (DR-17 follow-on)

- One name per operation across `CodeGraph`, `ops`, CLI, MCP
  (`callers`/`callees`, `diagnose`, `store-repair`, `open_project`;
  `reindex(full)`, `compute_embeddings(model_name)`).

## v0.11.7 — DR-25 §1.9 put-on-index

- Blob write path with DR-30 policy: content-addressed puts, digest in
  `extra.coderadar.source_blob`, cumulative `BLOB_STATS`, secret belt
  (`blob_exclude`), kill-switch `[database] store_source_blobs`.

## v0.11.6 — DR-12 clone determinism

- Canonical fps + members + total group order pre-cut; MinHash seeds
  fixed. Fresh-process byte-identical clone output pinned.

## v0.11.5 — DR-9 snapshot structural honesty

- `normalize_timestamp`, `lookup_entity_at(s)` over one reconstruct
  fold; downstream traverse walks at-T state; the rest raise
  `TemporalUnsupported`. Temporal topology reads `reconstruct` state
  (`bfs_over_state`), never loader walks.

## v0.11.4 — DR-25 macrame-db 0.18 → 0.19

- Registry bump with co-aligned libsql; blob put/get round-trip proven
  (64 lowercase hex, absent-not-error). DR-30 decided
  (default-on-with-notice + kill-switch).

## v0.11.3 — DR-31 staleness by content

- `.coderadar/indexed_config.json` sidecar; config changes force full
  reindex by content comparison (mtime defeated by store touches).

## v0.11.2 — DR-14 suffix winners

- Same-language-first smallest-id via `pick_suffix_winner`; stable-wrong
  possible and logged.

## v0.11.1 — DR-29 residue

- One-liner corrections (resolve header, stale artifacts).

## v0.11.0 — shared ops layer

- One name per operation on MCP, CLI, and the Python API behind the
  shared `ops` seam; v0.12 improvement plan published.
- CLI commands for every operation (`--format json`, stderr + exit 2/1,
  dry-run-unless-`--apply`); `-C/--project` with marker walk-up;
  `status` reports project, config, store, freshness.
- Renamed spellings warn (removal in 0.13): `analyze`/`rebuild` →
  `reindex`, `codegraph_*` tools → `coderadar_*`, `find` → `node`,
  `callers_of`/`callees_of` → `callers`/`callees`.

## v0.10.0 — precision

- Findings you can act on: dead-code 269 → 121 on the self corpus,
  extraction recall ~85 % → 99.97 %, resolution 100/100 held.
- `self`/typed-local/ctor calls resolve; relative imports, aliases,
  local imports, initializers produce edges.
- Dead code: external-base overrides and `Protocol` members are entry
  points; framework packs table-driven opt-in; findings carry evidence.
- Query language: `methods`/`constants`/`entities`, starts/ends-with,
  "did you mean" on unknown fields; reference generated from schema.
- Rename rewrites attribute call sites; unresolvable sites reported as
  `unverified_sites`. Canonical ids + `store-repair` migration path.

## v0.9.1–v0.9.2 — platform + lint

- Windows 8.3 short-path aliasing fixed (`canonical_file_form`);
  ruff backlog to zero (pinned, blocking); 41 query files, one per
  Tier-1/2 language.

## v0.8.15–v0.9.0 — dogfood round 2

- All CLI commands + MCP tools green (104/118 → 121/121), each red a
  tracked finding with a battery anchor.
- External callees visible; transitive re-export chains; rename heals
  the whole chain; synthetic edges never persist as CALLS.
- Strict surfaces: stderr logging, machine-readable stdout, `json`
  formats, validated env knobs. macrame-db 0.15 → 0.17.

## v0.8.1–v0.8.14 — dogfood batch

- Mutation-engine P0s fixed at root (clone panic, allow-list anchoring,
  brace-language splices, stale-plan healing, friendly errors).
- One canonical id form; one shared exclude matcher; star-export pass
  stops rglobbing `.venv` (17.6 s → 0.16 s).
- `store-repair`, `init --force` ledger rebuild, single version source.

## v0.8.0 — ledger cold start + agent UX

- `load_snapshot` replays the ledger (sub-second vs 10–15 s analyze);
  `build_graph` loads + refreshes stale files only; last project
  persists across `mcp serve` restarts.
- Multi-token search with OR semantics; `create_entity` full signatures;
  textual call-site backstop for rename/signature plans; OS-native id
  storage with forgiving display forms. macrame-db 0.18 (schema v21).

## v0.7.3–v0.7.18 — fossil-mcp detector port

- Re-derived detector suite: write-path integrity, confidence tiers +
  strictness profiles, dead code, MinHash/LSH/TED clones, scaffolding +
  secrets, CFG metrics, harmonic centrality, RTA-lite dispatch.
- Smell engine 9 → 12 rules; golden tests per stage.

## v0.7.2 — runtime project switching

- `set_project` re-runs startup against a new root mid-connection;
  `project_path` accepts files/subdirs via marker walk-up; refusals
  name the way out; mutation confinement follows the switched root.

## v0.7.0 — correctness pass

- Write path that works (span-verified rename, reachable class rename,
  FFI-boundary policy); unified-diff previews; ledger retirement +
  scoped persists; bulk writes; GIL released in analyze/update_file.
- Visualizers read real indexes (empty graph errors); exit codes fixed;
  all Tier-1 languages get real signatures and keywords; ~100 inert
  config knobs removed; ~4,300 dead lines retired.

## v0.6.6 — base resolution + honesty

- Language-family base filtering, import-aware bases, `@/`→`src/`
  aliases; `traverse_unresolved` + `unverified_sites` warnings;
  valid_from sentinel fix; smell golden snapshots.

## v0.6.5 — native smell engine

- 9 structural smells with severity tiers; AST metrics pass (no
  re-parse); class fields populated; native 4-kind `traverse`;
  subclasses/importers/overrides backfill; cross-file MRO.

## v0.6.4 — query engine fixed

- WHERE clauses match; `and`/`or` folds rewritten; `imports` by
  `target_kind`; traverse edge filter; anonymous functions skipped.

## v0.6.3 — mutation safety hardened

- Stale-write content hashes (`RejectedStale`); rollback on tainted
  updates; process-wide write guard; language-aware `create_entity`.

## v0.6.0 — full MCP surface

- 17 MCP tools; embeddings pipeline (compute/store/search_similar,
  BGE-small, xxHash dedup); plan-review-apply mutations; 13 framework
  resolvers; 41 languages across 3 tiers.

## v0.5.6–v0.5.7 — resolvers + languages

- Framework resolvers 9 → 13 (Rails, NestJS, Vue/ React Router);
  +10 languages (28 total); natural-language QueryPlanner.

## v0.5.4 — single-pass extraction

- QueryCursor-driven single pass (37 % faster on TS); parallel
  pipeline; per-language `.scm` with compile validation; query
  caching; live file watcher; Graphviz renderer; docstring + `__all__`
  + annotation capture.

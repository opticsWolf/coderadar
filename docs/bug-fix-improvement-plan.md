# Bug-fix / improvement plan (from `docs/open-items.md` audit)

Status: implemented and committed at `314179e`; the D5 cutover flip is now
applied on `dev_okf`.

Scope: the six older open/deferred items in `docs/open-items.md` (§2.3, §2.6,
§2.7, §2.8, §2.9, plus §3.2 test debt) were verified against `dev_0.17`
(`9ecf33e`). This plan fixes the real gaps and stale documentation while
keeping genuinely deferred work out of scope.

Ordering:

1. **PR A** — remove unused `stack-graphs` crate (low risk).
2. **PR B** — PHP attribute extraction fix (behavioral bug).
3. **PR C** — documentation accuracy sweep, including §2.8/§2.9 deferral
   wording and the Go struct-embedding non-goal decision. (Former "PR E" is
   merged here because both touch `docs/open-items.md`.)
4. **PR D** — test-debt fixes: MCP content assertions and self-contained
   batteries.

## PR A — Remove unused `stack-graphs` dependency

**Finding:** `core_indexer/Cargo.toml:19` declares `stack-graphs = "0.14"`
and `Cargo.lock` contains it, but no code uses `stack_graphs::*`.
`README.md:288` states there is no Stack Graphs dependency. The persisted
enum variants (`EdgeProvenance::StackGraph`, `ResolutionMethod::StackGraph`)
are stored vocabulary and must stay.

**Changes**

- Remove `stack-graphs = "0.14"` from `core_indexer/Cargo.toml`.
- Check workspace scope before rebuilding: workspace members are
  `["core_indexer", "rust/coderadar"]`; grep all workspace `Cargo.toml` files
  including `[dependencies]`, `[dev-dependencies]`, and `[build-dependencies]`
  for `stack-graphs`. Confirm no other member references it.
- Refresh `Cargo.lock` through the normal cargo flow so the crate and its
  transitive-only dependencies are dropped.
- Do **not** remove `ResolutionMethod::StackGraph` or
  `EdgeProvenance::StackGraph` from `core_indexer/src/types.rs`.
- Confirm compatibility coverage for legacy records:
  - Current references: `ResolutionMethod::StackGraph` in
    `core_indexer/src/graph/tests/mod.rs:40` and orchestrator tests
    (`core_indexer/src/resolve/orchestrator.rs:784`, `:807`, `:850`), plus a
    string fixture `("resolution_method", "stack_graph")` in
    `core_indexer/src/storage.rs:6595`.
  - Audit the actual persistence/serialization path for edge resolution
    method strings. Add an explicit round-trip/parse test for `"stack_graph"`
    → `ResolutionMethod::StackGraph` (and back, if serialized) if none exists,
    so legacy store records stay covered.

**Acceptance**

- `cargo tree --workspace -i stack-graphs` reports nothing.
- `cargo check --locked` and `cargo test --workspace` pass.
- `rg "stack_graphs::" core_indexer/src` has no live uses.
- Explicit test pins the `StackGraph` variant's stored-string round-trip.

## PR B — Fix PHP attribute extraction (`attribute_group`)

**Finding:** Tree-sitter PHP nests attributes as
`attribute_list → attribute_group → attribute`.
`extract_decorators` (`core_indexer/src/extract/walker.rs:1236-1250`)
recurses into `attribute_list` but does not recurse into `attribute_group`,
so PHP attributes are dropped. The current open-items rationale ("grammar
parses file as text") is inaccurate.

**Changes**

- Add `"attribute_group"` to the recursive wrapper match arm in
  `extract_decorators` alongside `"attribute_list"` and `"modifiers"`, and
  update the comment to describe the PHP hierarchy.
- Ensure multi-attribute groups work: `#[AttrA, AttrB]` is one
  `attribute_group` containing multiple `attribute` children. The recursion
  must visit every child and yield **both** decorator texts, not stop at the
  first.
- Verify attachment positions for all PHP declaration forms:
  - classes
  - methods
  - standalone functions
  Confirm from the parsed tree whether attributes are children of the
  declaration node or preceding siblings; if preceding siblings, extend the
  sibling-scan logic (similar to the existing Rust `attribute_item` scan) or
  handle the actual grammar shape explicitly.
- Add tests in `core_indexer/src/graph/tests/inheritance_tests.rs` near the
  C#/Java decorator tests:
  - single PHP attribute on a class resolves `DECORATES` and fills
    `decorated_by`;
  - multi-attribute group (`#[AttrA, AttrB]`) yields both decorators;
  - method and standalone-function attribute coverage where the grammar
    attaches them.
- Extend `decorator_name_tests` in `core_indexer/src/graph/inheritance.rs`
  with PHP spellings if normalization differs (e.g. `#[Route("/x")]`,
  namespaced `#[\App\Route]`).
- Update `docs/open-items.md` §2.6 and `docs/ARCHITECTURE.md:670-673` to drop
  PHP attributes from the remaining micro-gaps.

**Acceptance**

- New PHP tests pass for single, multi-attribute, class, method, and function
  cases.
- Existing C#/Java/Kotlin decorator tests remain green.
- Docs no longer list PHP attributes as an open gap.

## PR C — Documentation accuracy sweep + explicit non-goals

Pure docs; merges the former PR E so `docs/open-items.md` is edited once.

### Go struct embedding — deliberate non-goal

- Keep the current behavior: Go interface embedding resolves `IMPLEMENTS`;
  Go struct embedding is excluded because it is method promotion, not
  inheritance (reusing `EXTENDS` would corrupt MRO/dead-code analysis).
- Document this explicitly in `docs/open-items.md` §2.6 and
  `docs/ARCHITECTURE.md` §17 as a deliberate non-goal, pinned by
  `test_go_embedded_interface_implements`
  (`core_indexer/src/graph/tests/inheritance_tests.rs:459-478`).
- Remove “Go struct embedding” from any “remaining micro-gap” phrasing.

### Stale/contradictory text fixes

- **§2.3 (`docs/open-items.md:179-188`)**: the status says removals,
  reorderings, and required params “keep manual review.” Clarify that
  explicit `call_site_values` can rewrite those cases too when the value and
  byte span verify (`core_indexer/src/mutation/mod.rs:1192-1236`); only
  missing values, stale spans, or unverified cases fall back to
  `unverified`/manual review. Separate historical pre-implementation text
  from current status.
- **§2.6 edge-kind wording (`docs/open-items.md:337`,
  `docs/ARCHITECTURE.md`)**: replace ambiguous “8 of 9” wording. State that
  `ALL_EDGE_KINDS` has 8 walkable/assertable kinds; `CONTAINS`
  (`core_indexer/src/storage.rs:41`) is declared stored vocabulary but is
  not walkable.
- **§2.7 (`docs/open-items.md:345-351`)**: after PR A, note the crate is
  removed while the stored enum variants remain for old records.
- **§2.8 (`docs/open-items.md:353-384`)**: remove the dead
  `performance-roadmap.md` reference (also note `README.md:43` says the old
  roadmap was retired into the knowledge graph). State plainly: crash cliffs
  are fixed; throughput parity with CodeGraph remains unimplemented and
  post-v1; `test_real_repo_traversal_latency` skips when `codegraph-main` is
  absent, so it is not a CI gate.
- **§2.9 (`docs/open-items.md:386-390`)**: expand the stub with current
  evidence and deferral scope: only Macrame-internal
  `PRAGMA analysis_limit` via `core_indexer/src/storage.rs:1453-1462`; there
  are no CodeRadar PRAGMAs, no string interner, and no columnar extraction.
  Mark explicitly post-v1.
- **Other stale docs found earlier**:
  - `CHANGELOG.md` 0.15.0 says Q-9/Q-10 are open while newer p5b records show
    them handled — update or add a correcting note.
  - `rust/CLOSURE_PLAN.md` header still says “in progress” although only the
    D5 cutover flip remains — update status.

**Acceptance**

- `rg "performance-roadmap"` has no live open-items reference.
- Every open-items statement matches current code paths and line refs.
- Go embedding, §2.8, and §2.9 are stated as explicit non-goals/deferred work.

## PR D — Test debt

### 1. MCP `module_children` content assertion

**Finding:** `tests/test_mcp.py:841-850` only asserts `"## Module"` and wraps
all assertions in `if entries:`, allowing a vacuous pass.

**Changes**

- Remove the `if entries:` guard; assert the fixture search returned entries.
- Assert actual child symbol names for a known entity in
  `fixtures/python/e2e_project` appear in rendered output (not only the
  heading).
- Add/strengthen a renderer content test in `tests/test_render.py` beyond the
  synthetic-shape test (`78-85`), pinning child names and the empty-module
  output.
- Check `tests/test_ops_api.py:98-106` structured output assertions and
  tighten if shape-only.

### 2. `as_of` test status

**Finding:** `tests/test_mcp.py:1384-1390` only checks the empty timestamp
through the MCP wrapper, but content coverage exists in
`tests/mcp/test_temporal_args.py:103-120` and
`tests/test_p5b3_valid.py:250-253`.

**Changes**

- Keep the empty-input case as a unit check; add a fixture-backed MCP-text
  `_as_of` assertion covering recorded-axis default, `valid=True`, and
  unknown-commit reason (or point clearly to the existing fixture tests).
- Correct `docs/open-items.md` §3.2 wording so it says only the MCP-wrapper
  text check is thin.

### 3. Batteries: self-contained mutation + documented coverage

**Findings**

- `battery_round2.py` is already wired into CI (`dogfood` job,
  `.github/workflows/ci.yml:186-218`).
- `battery_readonly.py` hardcodes `.coderadar/store/coderadar.db` and repo
  paths.
- `battery_mutation.py` hardcodes `demo_*` paths and mutates/restores the
  working tree via git checkout — a footgun.
- `battery_slop.py` creates runtime files in the repo and is referenced
  nowhere in CI or README.
- All `battery_*.py` are excluded from pytest collection
  (`pyproject.toml:80`) by design.

**Changes**

- **`battery_mutation.py` (highest value):** copy `demo_*` into a temporary
  git repo/working directory, run `dry_run=False`, assert the applied edit
  and rollback/restore behavior, then delete the temp tree. Never touch the
  checkout.
- **`battery_readonly.py`:** parameterize repo/store paths via args/env and
  build a small temporary fixture + store at runtime, or document explicitly
  that it requires a self-indexed repo store if kept manual. Prefer a small
  self-contained fixture so it can run in CI.
- **`battery_slop.py`:** move runtime demo files into a temp directory, add a
  short README entry and runtime measurement, and either wire a small
  representative case into pytest/CI or declare the full matrix a local tool.
- Add/update `tests/cr_edit_tests/README.md` with a table: script, purpose,
  self-contained?, command, CI coverage.
- **CI latency:** if `battery_readonly` and `battery_mutation` are added to
  CI, use a tiny fixture (a few files; reuse the spirit of `r2proj` rather
  than indexing a large project) and keep them scoped so the `dogfood` job
  does not bloat. Measure the added runtime before merging.

**Acceptance**

- Running each battery leaves `git status --porcelain` clean.
- CI `dogfood` runs `battery_round2.py` plus whichever batteries are now
  self-contained; added runtime stays small.
- No battery script is undocumented or orphaned.

## Explicitly deferred (documented only, no implementation now)

### §2.8 TypeScript throughput

- Already landed: type-argument subtree exclusion in base unfolding
  (`core_indexer/src/extract/walker.rs:675-677`) and C3 MRO cycle guard
  (`core_indexer/src/graph/mro.rs:71,80`), with regression tests.
- Remaining: closing the throughput gap to CodeGraph. When prioritized:
  define corpus + measurements, add a real benchmark baseline (existing
  latency test skips without `codegraph-main`), profile, then optimize.
- For now, PR C updates open-items to state this clearly.

### §2.9 SQLite PRAGMAs, string interning, columnar extraction

- Still post-v1 deferred. Current state is only Macrame's internal
  `analysis_limit` PRAGMA; no CodeRadar PRAGMAs, interner, or columnar code.
- When prioritized: benchmark first; evaluate PRAGMAs against
  durability/sync semantics; design interning with store migration and
  equivalence tests; gate columnar changes on benchmarks.
- For now, PR C records scope and deferral explicitly.

## Sequencing and verification

1. PR A (dependency removal + variant round-trip test).
2. PR B (PHP fix + tests + §2.6 doc touch-up).
3. PR C (docs sweep + Go non-goal + §2.8/§2.9 clarity).
4. PR D (MCP tests + battery fixture-ization + CI wiring if cheap).

Verification commands:

```bash
cargo check --locked
cargo test --workspace
pytest tests/test_mcp.py tests/test_render.py tests/test_ops_api.py \
       tests/mcp/test_temporal_args.py tests/test_p5b3_valid.py
uv run python tests/cr_edit_tests/battery_round2.py
# plus any newly self-contained batteries
git status --porcelain   # must be empty after battery runs
```

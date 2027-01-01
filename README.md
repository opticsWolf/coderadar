# CodeRadar v0.20.6

[![CI](https://github.com/opticsWolf/coderadar/actions/workflows/ci.yml/badge.svg)](https://github.com/opticsWolf/coderadar/actions/workflows/ci.yml)
[![PyPI](https://img.shields.io/pypi/v/coderadar-rs?label=pypi)](https://pypi.org/project/coderadar-rs/)
[![Python](https://img.shields.io/pypi/pyversions/coderadar-rs)](https://pypi.org/project/coderadar-rs/)
[![Rust](https://img.shields.io/badge/rust-1.97%2B-orange)](https://www.rust-lang.org)
[![License](https://img.shields.io/badge/license-MIT-blue)](LICENSE)
[![Languages](https://img.shields.io/badge/languages-41-brightgreen)]()
[![Website](https://img.shields.io/badge/website-coderadar-blue)](https://opticswolf.github.io/coderadar/)

[Homepage](https://github.com/opticsWolf/coderadar) · [Repository](https://github.com/opticsWolf/coderadar)

**Live semantic graph of your codebase — incremental, queryable, LLM-writable.**

CodeRadar maintains an incrementally updatable graph of your code's logical
structure, enabling LLMs and developer tools to both **query** and **safely
rewrite** code through a unified pipeline.

## Why CodeRadar

CodeGraph pioneered the semantic code graph for agents — CodeRadar builds on
that foundation with capabilities CodeGraph doesn't have:

| Capability | CodeGraph | CodeRadar |
|-----------|-----------|-----------|
| **Mutate code** | ❌ Read-only | ✅ AST-aware body replacement, indent preservation, WriteGuard safety |
| **Static analysis suite** | ❌ | ✅ Dead-code detection with confidence tiers, Type-1–3 clone detection with TED verification, scaffolding/secrets scan, CFG metrics, harmonic centrality |
| **History & Git management** | ❌ | ✅ 100% pure-`gix` Git in Rust: history/bytes (`as-of`, `changes-between`, `history`), blame/diff/branches, marks, shadow checkpoints, stashes, safe history/recovery writes and opt-in local writes |
| **PR & issue intelligence** | ❌ | ✅ Offline, forge-agnostic semantic PR briefs, pre-PR policy gates, symbol/stack-trace issue drafts and findings-to-issue export (`gh`/`glab` piping, opt-in GitHub filing) |
| **Durable annotations & provenance** | ❌ | ✅ OKFgraph 0.21 annotations/comments, open items, edit-event provenance chains, optional entity vectors |
| **Rewrite safety** | ❌ | ✅ Dry-run mutation plans, stale-write rejection, verified rollback and recovery paths |
| **Native embeddings** | ❌ | ✅ ONNX `embroider` runtime — `google/embeddinggemma-2`, 512d INT8 on CPU, no Python ML runtime |
| **Zero runtime boot** | 1.4s Node.js startup | ✅ <50ms — standalone Rust binary |
| **LLM-driven refactoring** | ❌ | ✅ `replace_body()` — LLM proposes, CodeRadar validates, applies, and rolls back on error |

**The key insight:** CodeGraph answers "what is this codebase?" — CodeRadar
answers that **and** "what was it last week?" **and** "what would it look like
if I changed X?" **and** "apply that change safely."

## Library use (0.20.6)

`coderadar` can be linked as a plain Rust library without Python or ONNX
Runtime: `Project::open(root, ProjectConfig::default())` returns a
thread-safe handle with typed, serde-serializable parameters and rows for the
33 shared operations plus `cycles`, `coupling`, and Git reads/writes
(`head`, `is_clean`, `blame`, `diff`, `branches`, `history_of`, `git_status`,
`git_init`, branch/tag/mark/checkpoint management, `git_commit`, `git_switch`,
`git_merge`, `git_reset_soft`, `git_cherry_pick`, `git_revert`, `git_rebase`,
`git_reset_hard`, `git_clean`, `git_checkpoint_restore`, and
`git_stash_push/list/apply/pop/drop`) plus the typed workflow methods
`pr_brief`, `pr_check`, `issue_draft`, `issue_from_diff` (JSON rows and
Markdown/text renderers). Each `Project` owns a
per-root engine with one published graph generation; matching same-root opens
reuse the resident engine, alternating roots do not reload, and writers
serialize per canonical root without blocking reads on other roots. Mutations
accept typed `session_id` and `dry_run` parameters. `coderadar::lifecycle::ProjectLifecycle`
exposes the service-facing probe/quiesce/close seam. Build with
`--no-default-features --features embed` (or `--no-default-features`) for a
non-Python library; `--features embed,watcher` opts into notify primitives
without pyo3. See [`docs/library.md`](docs/library.md) for the feature
matrix, API guide and the external HTTP embedding configuration.

## Architecture

> Full system design: [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md) ·
> Rust library API: [`docs/library.md`](docs/library.md) ·
> Operator cheat sheet: [`docs/QUICKREF.md`](docs/QUICKREF.md) ·
> Migration plan: [`docs/okf-migration-plan.md`](docs/okf-migration-plan.md).

```
Surfaces (Rust library: `Project` API; standalone binary: CLI + MCP; Python shim: CodeGraph)
        │
Rust workspace: rust/coderadar (facade/CLI/MCP/library API/tests) + core_indexer
        │
core_indexer
  Engine:   per-root Engine, published Generation, shared root write permit
  Extract:  single-pass tree-sitter, 41 grammars
  Resolve:  import → signature → framework → embedding cascade
  Live:     in-memory ProjectedGraph, sub-ms queries, mutations, smells/clones
  Cache:    disposable .coderadar/cache/graph.bin (postcard, BLAKE3 fingerprint)
  History:  .git via pure gix — trees/blobs/diffs/path history, reads,
            refs/coderadar/* marks/checkpoints, opt-in safe local writes
  Embed:    embroider 0.17.2 + ort 2.0.0-rc.13, Gemma-2 512d INT8 CPU,
            or OpenAI-compatible HTTP /v1/embeddings
        │
        │ okf-ops/1 HTTP via `okf serve` (OKFgraph 0.21.5, schema v12)
        ▼
OKFgraph: annotations/comments, open items, EditEvent provenance chains,
Commit anchors, optional CodeEntity vectors (HNSW)
```

CodeRadar keeps **no runtime SQLite database**. The live graph is an
in-memory `ProjectedGraph` backed by a disposable `.coderadar/cache/graph.bin`
that is rebuilt when missing, corrupt, or stale. Durable user data
(annotations, comments, provenance events, optional code-entity vectors) lives
only in OKFgraph and is reached through a single-writer `okf serve` owner over
HTTP; CodeRadar never opens `okfgraph.db` and never links OKFgraph's store
features. The client crate is pinned to `okfgraph = "=0.21.5"` with
`default-features = false, features = ["client-blocking"]`. Git history and
committed bytes come from `.git` through `gix`.

| Metric | Value |
|--------|-------|
| **Languages indexed** | 41 (12 Tier 1, 29 Tier 2, 330+ Tier 3) |
| **Operations** | 33 shared operations with one name on every surface: MCP `coderadar_<op>`, CLI `coderadar <op>`, Python `CodeGraph.<op>()` (project switching is `coderadar_set_project` on MCP and `-C/--project` on the CLI) |
| **Surfaces** | Rust library `Project` API · CLI · MCP 85 tools (33 shared + 52 Rust-only helpers) · Python shim `coderadar` |
| **Query surface** | Pest structural queries + in-memory lexical search + embedding similarity/hybrid search |
| **Frameworks** | Django, Flask, FastAPI, Go, Actix, Express, Spring Boot, Laravel, ASP.NET, Rails, NestJS, Vue Router, React Router |
| **Hashing** | BLAKE3 domain-separated contract (`coderadar.file.v1`, `coderadar.cache.v1`, `coderadar.embed_body.v1`) |
| **Embeddings** | `google/embeddinggemma-2`, 512d, INT8 CPU (FP16 CUDA when configured), preprocessing `pp2` |
| **Durable store** | OKFgraph 0.21.5 (`okf serve`, HTTP `okf-ops/1`, schema v12) for annotations/comments/provenance/entity vectors |

## Quick Start

```bash
pip install coderadar-rs   # Rust-backed wheel shim (console CLI runs Rust in-process)
# or install the standalone native binary:
cargo install --path rust/coderadar

# Write .coderadar.toml, create the disposable cache, run the first analysis
coderadar init

# Optional durable annotations/provenance/vectors: start the single writer and enable [okfgraph]
# okf --db-path okfgraph.db serve
# set `[okfgraph] enabled = true` in .coderadar.toml, then:
coderadar status --format json

# Every MCP tool `coderadar_<op>` is the command `coderadar <op>`
# (underscores become hyphens), with the same arguments and the same text.
# Run from anywhere inside the project, or name it with -C.
coderadar explore UserService.create          # source + call paths
coderadar resolve "/users/:id"                # route → handler (any framework spelling)
coderadar query "functions where is_async == true"
coderadar affected "src/services.py::UserService.create"
coderadar traverse "src/auth.py::validate_user" --direction upstream
coderadar get-smells --rule-id god-class
coderadar cycles --level file            # file/function/type call-graph SCCs
coderadar coupling --min-fanout 12      # function hubs + per-type metrics
coderadar -C ../other-project status

# Git history and bytes (no runtime database)
coderadar as-of "2025-01-15T10:00:00Z" --valid
coderadar as-of --at HEAD~5 --valid
coderadar changes-between --t1 T1 --t2 T2 --valid
coderadar history src/auth.py

# PR intelligence and policy gate (offline; pipe Markdown to gh/glab)
coderadar pr brief --base origin/main --format md | gh pr create --fill-first --body-file -
coderadar pr check --base origin/main --strict
coderadar issue draft --at src/auth.py:42 --format md | gh issue create --title "Bad token check" --body-file -
coderadar issue from-diff --base origin/main --format json
coderadar pr create --title "Rework auth"        # GitHub dry run; --apply files it

# Annotations, comments and open items (requires live OKFgraph owner)
coderadar annotate "src/auth.py::validate_user" "- [ ] validate email domain"
coderadar comment "src/auth.py::validate_user" "Called from every request path."
coderadar annotations-on "src/auth.py::validate_user"
coderadar open-items

# Edits print a diff; --apply writes it
coderadar rename "src/auth.py::validate_user" is_valid_user
coderadar rename "src/auth.py::validate_user" is_valid_user --apply

# Scripts: --format json prints the data instead of the text
coderadar dead-code --min-confidence 0.8 --format json

# Keep the cache current
coderadar update-file src/auth.py     # one file (a deleted file is dropped)
coderadar reindex                     # changed files; --full for everything
coderadar watch src/ --debounce 50

# Visualize (hierarchy, dependencies, call-graph)
coderadar visualize call-graph --format graphviz -o calls.dot

# Serve the graph to an MCP client (Claude Code, Cursor, ...)
coderadar mcp serve

# Install the bundled agent skill packs (Claude Code, OpenCode, ...)
coderadar skills install

# Read a bundled reference (query language + every selectable field)
coderadar docs query-language
```

> **0.13 removal.** The old CLI spellings (`analyze`, `rebuild`, `update`,
> `stats`, `blame`, `git-clean`, `git-diff`) no longer exist. Use `reindex`,
> `update-file`, `status`, and `git blame` / `git is-clean` / `git diff`.

> **0.17 switchover.** Removed operations from the old ledger/store era:
> `ingest_history` / `ingest-history`, `ingest_status` / `ingest-status`,
> `verify_history` / `verify-history`, `backfill_commit_index`,
> `backfill_commit_messages`, `archive`, `store-repair`, and `rebuild-store`.
> `migrate_to_commit_time` remains a public entry point that returns an
> explicit unavailable refusal naming the ledger removal. Annotation operations
> remain proxies over OKFgraph; without a live owner they return
> `OKF_UNAVAILABLE` naming `okf serve`.
>
> **Pure-`gix` Git expansion.** `reingest_merged_commits` /
> `coderadar_reingest_merged_commits`, `record_branch_addresses`, and
> `record_git_marks` are gone; branches are live `gix` data, marks are real refs
> under `refs/coderadar/marks/*`, and `sync_git` only observes `HEAD` state and
> invalidates the disposable cache. See **Git history and safe repository
> management** below.

## Git history and safe repository management

All Git integration is **100% pure `gix`** in the Rust engine: production
never shells out to the `git` CLI and never links `libgit2`/`git2`.

**Reads (always available, read-only):**

- History and bytes: `coderadar as-of`, `changes-between`, `history`,
  `history_of`, `blob-get` (`graph.as_of()`, `graph.history_of()`, …).
- Repository state: `coderadar git head`, `git status`, `git is-clean`,
  `git blame FILE`, `git diff [--old OID] [--new OID]`, `git branches`
  (local + remote-tracking, with tip, ahead/behind, merge/fork-point and
  parent-drift planning data).
- Platform parity: typed Rust `Project` (`head`, `is_clean`, `blame`, `diff`,
  `branches`, `history_of`), Python `ops.*` / `CodeGraph.*`, CLI `git …`, and
  MCP `coderadar_git_head|status|is_clean|blame|diff|branches` plus
  `coderadar_branches`.

**Safe local writes (opt-in):**

Every mutating operation supports `dry_run` (CLI `--dry-run`, MCP/Rust/Python
`dry_run=true`) and is **refused by default**. Enable writes in
`.coderadar.toml`:

```toml
[git]
allow_write = false   # safe default; set true to allow real writes
```

Dry-run plans still work while writes are disabled. Real writes return
structured refusals: `GitWriteDisabled:`, `DirtyWorktree:`, `MergeConflict:`,
`MergeInProgress:`, `RebaseInProgress:`, `CherryPickInProgress:`,
`RevertInProgress:`, `ProtectedRef:`, `InvalidRequest:`. CLI:
`coderadar git … --format json`; MCP: `coderadar_git_*`; Python: `ops.*` /
`CodeGraph.*`; Rust: `Project::git_*`. Supported operations:

- `init` — `gix::init` repo bootstrap (optional initial branch).
- Branches `refs/heads/*`: create, rename, delete (`create/rename/delete`
  subcommands); names starting with `-` are refused; deleting the checked-out
  or an unmerged branch is protected unless `force=true`, and a branch checked
  out in another worktree is protected with `ProtectedRef:` naming its folder.
- Tags `refs/tags/*`: list, create (lightweight or annotated), delete.
- Git-native marks: list/create/resolve/delete under
  `refs/coderadar/marks/<name>`, with optional message metadata in
  `.coderadar/git_marks.json`. Marks resolve in `as_of("", at="<name>")`; their
  full ref is also accepted as `changes_between(branch="refs/coderadar/marks/<name>")`.
- Shadow checkpoints: create/list/delete/prune/restore (`cp-<millis>`
  default id) hash the current workspace into blobs → tree → commit under
  `refs/coderadar/checkpoints/<id>`. Creation includes every tracked dirty
  file even when matched by `.gitignore` / `[project] exclude`; untracked
  ignored files stay excluded. Checkpoints never touch `HEAD`, the index or
  worktree files, and are queryable with `as_of("", at="<id>")` or
  `changes_between(..., branch="refs/coderadar/checkpoints/<id>")`.
  `checkpoint restore ID` first auto-creates a pre-restore recovery checkpoint,
  then restores worktree and index to the checkpoint tree, leaves `HEAD`
  untouched, and returns the recovery checkpoint ref.
- Guarded local mutations: `commit` (from explicit `--path` list or current
  index), `switch` (strict on dirty worktrees by default; opt-in `keep_dirty` /
  `--keep-dirty` preserves non-overlapping dirty edits and index state and
  refuses overlaps or untracked files in the way; a same-tree switch only moves
  `HEAD` and leaves files, timestamps and the index file untouched, while a
  different-tree switch touches only paths that differ and their index entries;
  `create` with an optional `start_point` creates and switches in one step, and
  dry runs write nothing), `merge` (fast-forward or clean three-way),
  `reset-soft` (moves `HEAD` only), `reset-hard` (creates a mandatory pre-reset
  recovery checkpoint including tracked ignored files, then resets worktree,
  index and `HEAD`), `clean` (dry-run preview by default; deletion requires
  `force=true`; `include_ignored` opts into ignored untracked files; refuses
  nested repositories), `cherry-pick`, `revert`, and linear first-parent
  `rebase` (refuses merge commits unless `flatten=true`). Conflict-capable
  operations preflight in an in-memory object overlay and abort with
  `MergeConflict:` (rebase also names the offending commit OID and paths)
  without writing objects, index, worktree or `HEAD`. Writes that would disturb
  an unfinished merge, rebase, cherry-pick or revert are refused with
  `MergeInProgress:`, `RebaseInProgress:`, `CherryPickInProgress:` or
  `RevertInProgress:`, including in a linked worktree. Cherry-pick preserves
  the source message and author; revert writes `Revert "<subject>"` with
  `This reverts commit <oid>.`
- Stashes: `stash push/list/apply/pop/drop` under
  `refs/coderadar/stashes/<id>` with metadata in
  `.coderadar/git_stashes.json`. Push snapshots the dirty workspace into a
  stash and returns captured files to `HEAD`; apply/pop require a clean
  worktree, preflight conflicts in memory (leaving the stash intact on
  refusal), and pop drops the stash only after the worktree update succeeds.
- Before moving `HEAD` for writes other than `switch`, a safety ref
  `refs/coderadar/backup/<millis>` records the previous commit; the newest 50
  backup refs are kept and older ones removed (a failed clean-up never fails
  the write). A switch writes no backup ref. Pure-`gix` commits do **not** run
  `.git/hooks/*` or GPG/SSH signing; write results report `hooks_run: false` and
  `signed: false`.

The `refs/coderadar/*` namespace holds standard Git objects/refs, so
`git for-each-ref refs/coderadar` can inspect it, while ordinary
`git branch`/`git tag` stay clean. `coderadar git status` reports branch/OID,
dirty paths, active mark/checkpoint counts and whether writes are enabled.
`sync_git` / `watch --git` persist the last observed `(HEAD ref, OID)` in
`.coderadar/git_state.json`, emit `head-moved` / `branch-switched` events, and
invalidate the disposable graph cache when `HEAD` moves.

**Deferred or out of scope:** Phase 6 adds feature-gated native
`clone`/`fetch`/`pull` (behind the default-on `git-network` feature, using
pure `gix`), read-only submodule inspection, and built-in `gix-filter` EOL
handling. Permanently out of the default product: `push`, interactive
conflict-resolution porcelain or sequencer state, hooks, GPG/SSH signing, Git
LFS, custom external clean/smudge filters, and recursive submodule updates.
The old Macrame ledger stubs `ingest_history`, `reingest_merged_commits`,
`record_branch_addresses`, and `record_git_marks` were removed or replaced as
described above.

## PR briefs, policy checks and issue drafts

Issue & PR Intelligence is **offline-first and forge-agnostic**: CodeRadar
reads `.git` through pure `gix` and the code graph, never embeds GitHub/GitLab
tokens or network clients, and emits deterministic `schema_version = 1` JSON
plus Markdown for `gh`/`glab` or agent tools. These capabilities are available
across typed Rust `Project`, CLI, MCP and Python; filing on GitHub is a
separate opt-in step, [below](#filing-on-github):

| Capability | CLI | MCP | Python |
| :--- | :--- | :--- | :--- |
| **Semantic PR brief** | `coderadar pr brief [--base REV] [--head REV \| --worktree] [--format md\|json]` | `coderadar_pr_brief` | `ops.pr_brief` / `CodeGraph.pr_brief` |
| **Pre-PR policy gate** | `coderadar pr check [--base REV] [--strict] [--format text\|json]` | `coderadar_pr_check` | `ops.pr_check` / `CodeGraph.pr_check` |
| **Issue draft** | `coderadar issue draft --symbol ID \| --at FILE:LINE \| --path FILE \| --trace FILE\|- [--compact]` | `coderadar_issue_draft` | `ops.issue_draft` / `CodeGraph.issue_draft` |
| **Findings-to-issue** | `coderadar issue from-diff --base REV [--max-drafts N]` | via `pr_check` + `issue_draft` | `ops.issue_from_diff` / `CodeGraph.issue_from_diff` |

- **`pr brief`** diffs the graph between base (default: `main`/`master`, then
  checked-out branch, then first local branch; starts at merge-base) and head
  (default `HEAD`, or `--worktree` for dirty edits). Reports added/modified/
  renamed/deleted entities by module, public-surface signature/removal changes,
  fan-in blast radius (LSP `1.0` vs heuristic `0.5`), new cross-module edges,
  new file cycles, confidence drops, new unresolved calls, and top reviewers
  from entity-span blame plus rename-aware path history. Reviewer and owner
  emails are omitted unless `--include-emails`; bot-looking authors are omitted
  unless `--include-bots`; `--max-items` trims every sorted collection with
  explicit `truncated` + `truncation` counters.
- **`pr check`** evaluates `[pr.check]` rules: `max_new_unresolved` (default
  `0`), `allow_public_breaks` (default `false`), `blast_radius_warn_threshold`
  (default `5.0`; `0` disables; edits without test-path changes that exceed
  the fan-in threshold warn), `forbid_new_cycles` (default `true`), and
  `mode = "warn" | "fail"` (default `"warn"`). Findings carry `rule`,
  `severity`, `file:line:col`, `entity_id` and `related_ids`. Warn mode exits
  `0`; `--strict` or `mode = "fail"` exits `1` when triggered.
- **`issue draft`** anchors to canonical entity ids, `file:line[:col]`,
  file paths (top-level entities), or pasted stack traces from
  Python/JS/TS/Rust/Go/C/C++/Java frames (`--trace -` reads stdin). It returns
  callers/callees by depth (default 2; 1-10) with confidence/provenance,
  rename-aware churn, exact entity-span ownership, a pure environment snapshot
  (branch, HEAD, cleanliness, OS, configured LSP summary), related files and
  optional policy finding. Missing symbols raise `NotFound`; replacements are
  never fabricated. `--compact` produces smaller Markdown for agents.
- **`issue from-diff`** turns each `pr check` finding into an
  `IssueDraft` carrying `policy_finding`; `max_drafts` returns explicit
  `drafts_total`/`truncated`, and removed or deleted targets keep an honest
  empty-target draft with related files instead of inventing an entity.

```toml
[pr.check]
max_new_unresolved = 0
allow_public_breaks = false
blast_radius_warn_threshold = 5.0
forbid_new_cycles = true
mode = "warn"   # "fail" gates CI without --strict
```

### Filing on GitHub

`coderadar issue create` and `coderadar pr create` post the draft or brief for
you. They run the [GitHub CLI](https://cli.github.com) (`gh auth login` once),
so CodeRadar holds no token. Filing is off until the project opts in:

```toml
[github]
allow_create = true
# repo = "owner/name"   # default: the Git remote; host/owner/name for Enterprise
timeout_secs = 60       # stop a `gh` call after this long; 0 = no limit
```

```bash
coderadar issue create --at src/lsp.rs:214 --title "LSP timeout"   # dry run
coderadar issue create --at src/lsp.rs:214 --title "LSP timeout" --label bug --apply
git push -u origin my-branch
coderadar pr create --title "Fix LSP timeout" --body-file notes.md --draft --apply
```

- Without `--apply` nothing is sent: the command prints the title, body and
  target. MCP (`coderadar_issue_create`, `coderadar_pr_create`) and Rust
  (`Project::issue_create`, `Project::pr_create`) likewise default to
  `dry_run = true`. Python scripts can pipe the `ops.*_markdown` output to `gh`.
- `--body` / `--body-file` is your own text, placed above the generated part.
- `pr create` never pushes. A branch that is missing on the remote, or differs
  from its last fetched or pushed state, is refused with `BranchNotPushed:`.
- `issue create` refuses with `AlreadyExists:` when an open issue has the same
  title, unless `--allow-duplicate` is given.
- `@names` in generated text do not notify anyone; those in your text do.
- Each `gh` call is stopped after `[github].timeout_secs` (default `60`; `0`
  disables the limit). `GitHubTimeout:` and `Cancelled:` mean nothing was
  posted; `FilingUnconfirmed:` means `gh` was stopped while creating the issue
  or PR, so check GitHub before trying again. Rust callers can cancel a filing
  through `create_issue_cancellable` / `create_pr_cancellable`.

### Piping to other tools

The Markdown also pipes into any forge CLI, with no opt-in needed:

```bash
# PR body from the semantic brief
coderadar pr brief --base origin/main --format md | gh pr create --fill-first --body-file -

# File a symbol-anchored bug report
coderadar issue draft --at src/lsp.rs:214 --format md | gh issue create \
  --title "LSP timeout on cold start" --body-file -

# GitLab
coderadar pr brief --base origin/main --format md | glab mr create --description "$(cat -)"
```

See [`docs/CI.md`](docs/CI.md) for a reusable GitHub Actions workflow with
`pr check` gating and sticky PR brief comments.

## Python API

```python
import coderadar

# Index into memory. `coderadar init` is what creates the disposable cache —
# analyze only writes to one that already exists, so a wrong path cannot
# leave a `.coderadar/` behind for the next root lookup to find.
graph = coderadar.analyze("src/")

# The same operations as methods. They return data (dicts, lists,
# dataclasses); the MCP tools and CLI commands render the same data as text.
# Failures raise coderadar.ops.OpError subclasses (NotFound, InvalidRequest, …).

# Source plus call paths for named symbols
result = graph.explore(symbols=["UserService.create"])

# Query
for row in graph.query("functions where caller_count == 0"):
    print(row["id"])

# One entity, its direct neighbours, the blast radius
entity = graph.node("src/services.py::UserService.create", include_neighbors=True)
callers = graph.callers("views.py::user_detail")  # includes framework edges
impact = graph.affected("src/auth.py::validate_user", max_depth=3)

# Walk all eight assertable edge kinds (edge_kinds=None walks all eight);
# full entity rows, the start node at depth 0
rows = graph.traverse("src/auth.py::validate_user", direction="upstream", max_depth=3)

# Edits are dry runs unless dry_run=False: {"plan", "result", "note"}
outcome = graph.replace_body(
    "src/auth.py::validate_user",
    "    return bool(re.match(r'^[^@]+@[^@]+$', email))",
)
print(outcome["plan"].diff_preview)
graph.rename("src/auth.py::validate_user", "is_valid_user", dry_run=False)

# Sync a changed (or deleted) file
report = graph.update_file("src/core/engine.py")

# Analyses and housekeeping
smells = graph.get_smells(rule_id="god-class")
dead = graph.dead_code(min_confidence=0.8)
print(graph.status())

# History reads from Git through gix
past = graph.as_of("2026-08-01T00:00:00Z", valid=True)
history = graph.history_of("src/auth.py")

# Git reads: HEAD, status, cleanliness, blame, diff, live branches
print(graph.head(), graph.is_clean(), graph.branches())
graph.git_status()
graph.blame("src/auth.py")
graph.diff(old="HEAD~1", new="HEAD")

# Git writes honor [git].allow_write (default false); plans work either way
graph.checkpoint_create(id="before-refactor", dry_run=False)
graph.checkpoint_restore("before-refactor")
graph.stash_push(message="wip")
graph.switch("feature", keep_dirty=True)
graph.mark_create("baseline", dry_run=False)

# PR/issue intelligence (offline, deterministic; also top-level coderadar.* / coderadar.ops.*)
brief = graph.pr_brief(base="origin/main")            # dict, schema_version = 1
check = graph.pr_check(base="origin/main", strict=True)  # status: "pass" | "warn" | "fail"
draft = graph.issue_draft(symbol="src/auth.py::validate_user", compact=True)
issues = graph.issue_from_diff(base="origin/main", max_drafts=10)
print(graph.pr_brief_markdown(base="origin/main"))

# Annotations/comments/open items are OKFgraph proxies (need [okfgraph] enabled + okf serve)
note = graph.annotate("src/auth.py::validate_user", "- [ ] check domain rule\n")
versions = graph.annotations_on("src/auth.py::validate_user")
items = graph.open_items("src/auth.py")
exported = graph.export_annotations("annotations.json")
```

### Entity IDs

Stored ids are canonical root-relative form: `<relative-path>::<Qualified.name>`
with forward slashes and no `./` prefix
(`src/auth.py::validate_user`) — one spelling on every platform, so ids saved
in a test, baseline or CI artefact on one OS resolve on another. The form is
minted at write time by every path (`analyze`, `update_file`), so
`analyze(".")` and `analyze(<abs-root>)` produce identical keys. Pasted
variants (absolute paths, backslashes, a leading `./`) still resolve at every
tool boundary, but prefer the canonical form in scripts. No legacy runtime
database is opened; entity ids are always rebuilt from current files and Git.

## MCP Server

```bash
coderadar mcp serve            # walks up from the cwd looking for the project
coderadar mcp serve --path .   # or say where it is
```

```json
{
  "mcpServers": {
    "coderadar": {
      "command": "uv",
      "args": ["run", "coderadar", "mcp", "serve"]
    }
  }
}
```

The server key is yours: `"cr"` works identically and keeps client configs
short. Tool names keep the full `coderadar_` prefix either way — the key names
the server, the prefix names the tools.

The Rust MCP server exposes 85 tools: the 33 shared `coderadar_*` tools plus
52 Rust-only helpers:

- Existing helpers: `blob_get`, `stale_files`, `read_source`, `history_of`,
  `branches`, `context`, `lsp_status`, `lsp_definition`, `lsp_override`,
  `cycles`, `coupling`.
- Workflow extras: `coderadar_pr_brief`, `coderadar_pr_check`,
  `coderadar_issue_draft` (offline PR brief, policy gate, and anchored issue
  draft; findings-to-issue export is the CLI/Python `issue from-diff`), and
  `coderadar_pr_create` / `coderadar_issue_create` (GitHub filing through
  `gh`; dry run by default, real filing needs `[github].allow_create`).
- Git extras: `coderadar_git_head`, `coderadar_git_status`,
  `coderadar_git_is_clean`, `coderadar_git_blame`, `coderadar_git_diff`,
  `coderadar_git_branches`, `coderadar_git_tags`, `coderadar_git_tag_create`,
  `coderadar_git_tag_delete`, `coderadar_git_branch_create`,
  `coderadar_git_branch_rename`, `coderadar_git_branch_delete`,
  `coderadar_git_marks`, `coderadar_git_mark_create`,
  `coderadar_git_mark_resolve`, `coderadar_git_mark_delete`,
  `coderadar_git_checkpoints`, `coderadar_git_checkpoint_create`,
  `coderadar_git_checkpoint_delete`, `coderadar_git_checkpoint_prune`,
  `coderadar_git_checkpoint_restore`, `coderadar_git_commit`,
  `coderadar_git_switch`, `coderadar_git_merge`, `coderadar_git_reset_soft`,
  `coderadar_git_reset_hard`, `coderadar_git_clean`,
  `coderadar_git_cherry_pick`, `coderadar_git_revert`, `coderadar_git_rebase`,
  `coderadar_git_stashes`, `coderadar_git_stash_push`,
  `coderadar_git_stash_apply`, `coderadar_git_stash_pop`,
  `coderadar_git_stash_drop`, `coderadar_git_init`.

The Git extras are served against the active project root; `coderadar_git_is_clean`
returns a JSON boolean. All writes obey `[git].allow_write`; dry-runs and read
tools remain available while writes are disabled. The removed
`coderadar_reingest_merged_commits` is no longer a tool. Bundled resources `skills://coderadar-mcp`,
`skills://coderadar-cli` and `docs://query-language` ship in the wheel and the
binary.

MCP clients launch servers from wherever they happen to be, so the server does
not assume the cwd is the project:

- **Finding the project.** `rootUri` and `workspaceFolders` are LSP concepts
  and do not exist in MCP, so the ladder is what MCP actually offers — the
  client's `roots/list`, then `--path`, then the cwd. Each candidate is walked
  *up* looking for a `.coderadar/` or `.coderadar.toml` marker, stopping before
  the home directory. A confirmed root on a lower rung beats an unconfirmed one
  higher up: a marker on disk says where the project is, while a client root
  says where the client is.
- **Asking the client.** `roots/list` is a server-to-client request and
  awaiting one during `initialize` deadlocks, so it is asked lazily on the
  first tool call — once, and only if nothing on disk confirmed the root.
- **Entity-id grammar.** Every tool speaks one id shape:
  `<relative-path>::<Qualified.name>` — project-root-relative, forward
  slashes, no dot prefix (`app/helpers.py::combine`; methods as
  `File::Class.member`, modules as `File::module`). Read paths also accept
  absolute paths, backslashes, and a leading `./`, and a dotted qualified
  name (`app.helpers.combine`) resolves when a module prefix matches;
  `external::name` marks a callee outside the index (it resolves nothing
  further). Search `kind` is one of `function | class | type_alias |
  constant | module | import`; smell `strictness` is `strict | normal |
  loose` — anything else errors instead of returning empty.
- **Same directory as the index.** The process moves onto the resolved root
  before indexing, because entity ids are canonical root-relative form
  (`src/auth.py::validate_user`) and every read helper resolves them against
  the recorded indexed root, never the cwd.
- **Fast handshake.** Indexing runs on a background thread; a tool call that
  arrives early waits, then reports elapsed seconds rather than answering from
  a half-built graph. While waiting, heartbeats (`[coderadar] indexing … Ns
  elapsed`) go to stderr every few seconds (`CODERADAR_INDEX_HEARTBEAT`) —
  never silent, never an answer from a half-built graph.
- **Saying where it looked.** A "no index" reply names the directory being
  served and how that directory was chosen, so an agent pointed at the wrong
  project can say so.
- **One project at a time.** Every tool takes an optional `project_path`; a path
  inside the served project (a file, a subdirectory, or the root itself) is
  accepted via nearest-marker resolution; another project is refused with the
  reason, not quietly answered from the wrong codebase.
- **Switching projects without restarting.** `coderadar_set_project` re-runs
  startup against a new root from inside a tool call: that project's config
  and mutation policy take effect, indexing restarts in the background, and an
  explicit switch outranks the client's declared workspace for the rest of the
  connection.
- **Not outliving the client.** Handshake timeout, parent-process watchdog, and
  teardown when stdin closes.
- **Tool names are prefixed by the client.** Clients usually namespace tools
  as `<server>_<tool>`, so a server registered as `coderadar` shows them as
  `coderadar_coderadar_explore` and so on (or as `coderadar_explore` under a
  gateway that merges servers). Call tools by the name the client advertises,
  not the bare names used in this README.
- **Default excludes.** The file walk skips a build-output baseline (`.venv/`,
  `node_modules/`, `target/`, `dist/`, `build/`, `__pycache__/`, `.git/`, …) on
  top of `.gitignore` and `[project] exclude`, and one shared matcher enforces
  it in every pass — walker, star exports, framework extraction, watcher, and
  staleness — so generated artifacts never pollute counts or smells.
  `coderadar exclude list|add|remove` edits the config; `--exclude` narrows a
  single `reindex`; `coderadar status` prints the effective stack.

## Language Support

| Tier | Languages | Resolution | Mutation |
|------|-----------|------------|----------|
| **Tier 1** | Python, TypeScript, JavaScript, Rust, Go, Java, C, C++, Ruby, PHP, C#, Kotlin | Import → Signature → Framework | Full tool suite |
| **Tier 2** | Swift, Scala, Lua, Elixir, Zig, R, Bash, Dart, Protobuf, Dockerfile, SQL, HCL, CMake, GraphQL, Erlang, Haskell, **Nix, Shell, Groovy, Perl, SystemVerilog, OCaml, Clojure, F#, Verilog, Julia, PowerShell, Emacs Lisp, Objective-C** | Import → Signature | replace_body, create_entity |
| **Tier 3** | HTML, CSS, YAML, TOML, JSON, Markdown + 280 more | Signature Match only | replace_body, create_entity |

## Resolution Cascade

| Layer | Method | Confidence | Languages |
|-------|--------|------------|-----------|
| L1 | Import + Scope | 0.80–0.89 | All |
| L2 | Signature Match | 0.40–0.79 | All |
| L3 | Framework Resolvers | 0.80–1.00 | Python, Go, Rust |
| L4 | Embedding (Python) | 0.20–0.39 | Python |
| L5 | LSP Override | 1.00 | Python, TypeScript/JS, Rust, C/C++ (optional, post-pass) |

> **L5 (LSP Override) is optional and off by default.** With
> `[resolution.lsp] enabled = true`, low-confidence call edges are rechecked
> after the L1–L4 cascade; a definition hit overwrites the edge with LSP
> provenance/confidence, while a missing server or failed lookup keeps the
> original edge. Helper surfaces (`lsp status`, `lsp doctor`, `lsp definition`,
> `lsp override`) share the same registry-driven routing table; `lsp status`
> reports `available` and missing-only `install_hint` (OS-specific hints for
> built-ins) and human CLI output prints them under missing servers. Extra
> languages can be added declaratively under
> `[resolution.lsp.plugins.<id>]` or `lsp.d/<id>.toml` (TOML data only — no
> dynamic libraries or code loading; built-in defaults stay preloaded specs),
> with per-plugin `timeout_ms`, `install_hint`, and `{workspace_root}` /
> `{workspace_cache_dir}` command placeholders.

> **Stack Graphs (L1 in the v3.3 spec) was deferred to post-v1.** Compiler-grade
> scope disambiguation is not required for MCP agent use cases.
> `EdgeProvenance::StackGraph` and `ResolutionMethod::StackGraph` remain as
> stored vocabulary for legacy records.

## Framework Resolvers

CodeRadar detects and extracts framework-specific patterns that tree-sitter
can't see:

| Framework | Language | Detection | Extracted Patterns |
|-----------|----------|-----------|-------------------|
| **Django** | Python | `manage.py` | `path()` routes, DRF `router.register()`, admin registrations, `.as_view()` handlers |
| **Flask** | Python | `@app.route` | Route decorators, Flask-RESTful `add_resource()`, Blueprint registration |
| **FastAPI** | Python | `APIRouter` | `@app.get()`/`@router.post()` routes, `Depends()` injection chains, `include_router()` |
| **Go** | Go | `go.mod` | `gin.GET()`, `mux.HandleFunc()`, Chi/Echo/Fiber route patterns |
| **Actix** | Rust | `Cargo.toml` | `App::new().route()`, `web::resource()`, `#[get]`/`#[post]` attribute macros |
| **Express** | JS/TS | `package.json` | `app.get()`, `router.post()`, chained `.route()` builder, `app.use()` middleware |
| **Spring Boot** | Java | `pom.xml`/`build.gradle` | `@GetMapping`, `@PostMapping`, `@RequestMapping(method=...)`, class-level `@RequestMapping` prefix, `[controller]` token replacement |
| **Laravel** | PHP | `composer.json` | `Route::get()`, `Route::resource()`, `Route::group()` prefix propagation, `[Controller::class, 'method']` array + `'Controller@method'` string syntax |
| **ASP.NET** | C# | `.csproj`/`.sln` | `[HttpGet]`, `[HttpPost]`, `[Route("api/[controller]")]` token replacement, Minimal API `app.MapGet()` |
| **Rails** | Ruby | `Gemfile` | `has_many`/`belongs_to`/`has_one` associations, `before_action`/`after_action` callbacks |
| **NestJS** | TS | `package.json` | `@Controller` route prefix, `@Get`/`@Post` routes, `@Module` dependency edges |
| **Vue Router** | JS/TS | `package.json` | `createRouter` route objects, lazy `import()` component resolution, `addRoute` dynamic routes |
| **React Router** | JSX/TSX | `package.json` | JSX `<Route>` declarations, v6 data router objects, `<Link>`/`<NavLink>` navigation tracking |

Framework edges are registered in the Rust graph — agents can trace from URL
patterns to handler functions via `callers()` / `callees()`.

## Current capabilities

- **Extraction and live graph.** Single-pass tree-sitter extraction over 41
  grammars feeds an in-memory `ProjectedGraph` with reverse call/import/
  inheritance indexes. The disposable `.coderadar/cache/graph.bin` holds the
  postcard-serialized extraction cache with a BLAKE3 `coderadar.cache.v1`
  config fingerprint; missing, corrupt, stale, or mismatched caches are
  discarded and rebuilt from source.
- **History and bytes from Git.** `gix` reads commits, trees, blobs, branches,
  tags, diffs, renames, path history and worktree status directly from `.git`.
  `as_of`, `changes_between`, `history` and byte reads are honest about
  before-history and unavailable-content cases; no history ledger is
  persisted outside Git.
- **Annotations, comments and open items.** All annotation operations are
  proxies over OKFgraph 0.21.5 `okf-ops/1` (`annotations_*`, `comments_*`,
  `open_items`). The deterministic markdown lint/repair boundary stays in
  Rust. Without `[okfgraph] enabled = true` and a live `okf serve` owner they
  fail with `OKF_UNAVAILABLE` naming the remedy.
- **Provenance.** Successful and refused mutation attempts record `EditEvent`
  batches in OKFgraph (`provenance_record_edit`, `provenance_record_commit`)
  using BLAKE3 `coderadar.file.v1` pre/post hashes, unified diffs, session ids,
  HEAD-aware `based_on`, and lazy `external_edit` detection. Chains verify via
  `provenance_verify_chain` and `provenance_agent_blame`.
- **Embeddings and vectors.** `embroider 0.17.2` with `ort 2.0.0-rc.13` runs
  `google/embeddinggemma-2` at 512 dimensions, INT8 precision on CPU (FP16 on
  CUDA when explicitly configured), preprocessing `pp2`. Dedup keys use
  `{model}#pp2#{BLAKE3("coderadar.embed_body.v1", text)}`. The default
  `embedding.store = "okfgraph"` persists vectors in CodeRadar's OKFgraph DB
  via `code_entities_upsert_embeddings` / `code_entities_search`;
  `embedding.store = "local"` writes a disposable BLAKE3-keyed
  `.coderadar/cache/vectors.bin`. Mismatched model/dimension/precision pins are
  refused; deterministic test vectors are opt-in. Set `[embedding] endpoint_url`
  to use an OpenAI-compatible `POST /v1/embeddings` host instead; that lane
  works even in a build without the `embed` feature (see
  [`docs/library.md`](docs/library.md)).
- **Analysis.** Smell rules with confidence tiers and strictness profiles;
  cross-file type aggregation for class-scope smells; deterministic token →
  MinHash → LSH → TED clone detection; entry-point-aware dead code (including
  Rust field receivers, closures/async blocks and trait impls); CFG metrics;
  harmonic centrality; native `cycles`/`coupling` reports; scaffolding/secrets
  scan.
- **Mutations.** Plan-then-apply with byte-span verification, stale-write
  rejection, parse verification, atomic write/restore, and six public outcomes
  (`Applied`, `RolledBack`, `RejectedStale`, `RejectedPolicy`,
  `ApplyIncomplete`, `RollbackIncomplete`).
- **Surfaces.** 33 shared operations on MCP, CLI and Python, plus Rust-only
  helper tools (`cycles`, `coupling`, ...) and local-process commands. Bundled
  skills and query reference are drift-tested and packaged in both wheel and
  sdist. Report JSON rows carry `"schema_version": 1`; see
  [`docs/json-schemas.md`](docs/json-schemas.md).

## Migration from v0.16

CodeRadar 0.17 stores no runtime SQLite database and no longer reads the old
`coderadar.db` store. To carry annotations and comments forward:

```bash
# 1. In the previous v0.16 install, export annotations/comments to JSON:
coderadar export-annotations --out annotations.json
# (Optionally copy .coderadar/store/coderadar.db plus -wal/-shm sidecars
#  yourself before upgrading; the new runtime never opens them.)

# 2. In v0.18, with an OKFgraph 0.21.5 owner serving the project DB:
coderadar migrate annotations --export annotations.json --okfgraph okfgraph.db
```

`migrate annotations` accepts only a pre-exported `coderadar.annotations.v1`
JSON document. `--export PATH` is required (`--store PATH` is a deprecated
alias); the JSON source is read in place and is never renamed, moved, or
deleted, and the report's `backup` field is always `null`. Passing a legacy
SQLite database is refused with guidance to export it from v0.16 first. The
new install starts from an empty/rebuildable `.coderadar/cache/graph.bin` and
reads history directly from `.git`; no old history state is migrated. See
[`docs/INSTALL.md`](docs/INSTALL.md) for migration details.

## Project Structure

```
core_indexer/               # Rust core library (PyO3 `coderadar._core` + rlib)
  queries/                  # 41 tree-sitter .scm query files
  src/
    extract/                # tree-sitter tagger/walker/docstrings/decorators
    resolve/                # import graph, signature, framework, embedding cascade
    graph/                  # ProjectedGraph, resolution, traversal, dead code, CFG, centrality
    mutation/               # AST-aware plans, rope/spans, indent, verification, rollback
    smells/ clones/ scaffold/
    query/                  # Pest grammar, execution, schema
    cache.rs                # disposable graph.bin (postcard + BLAKE3 fingerprint)
    engine.rs               # per-root Engine, published Generation, write permits
    git_history.rs          # gix commits/trees/blobs/path history
    git_graph.rs            # historical projections (as_of/changes_between)
    fs/git.rs               # gix reads: head/status/blame/diff/branches
    fs/git_write.rs         # gated pure-gix writes, history, recovery, stashes
    fs/git_state.rs         # HEAD state + cache invalidation for sync_git
    okf/                    # OKFgraph HTTP bridge: annotations, enrich, provenance, hash, runtime
    vector_store.rs         # OKFgraph vectors or disposable local vectors.bin
    lexical.rs              # in-memory lexical index
    http_embed.rs           # OpenAI-compatible /v1/embeddings HTTP lane
    fs/                     # gix + watcher backends
    lib.rs                  # pure engine root; feature-gated PyO3 re-exports
    python.rs               # PyO3 bindings + high-level `_core` functions (feature `python`)

rust/coderadar/
  src/
    api.rs                  # typed Rust library API (`Project`, params, rows)
    lifecycle.rs            # ProjectLifecycle probe/quiesce/close seam
    python.rs               # PyO3 facade bindings (feature `python`)
    cli.rs mcp.rs ...       # standalone binary front ends
  python/coderadar/         # installed wheel shim package, bundled skills/docs

py_agent/src/coderadar/     # Python reference implementation (tests/diff only; not shipped)
  resolvers/                # 13 framework resolvers
  embedding/                # dedup keys and embedding helpers
  query/                    # query planner/client
  mutation/                 # guarded mutation routing
  mcp/server.py             # reference MCP server (33 shared tools)
  skills/ docs/             # bundled agent skills + query reference

tests/                      # Python pytest suite (reference + facade + fixtures)
scripts/                    # release/version/asset/fixture helpers
docs/                       # live docs: ARCHITECTURE, INSTALL, QUICKREF, migration plan, specs
```

## Configuration

`.coderadar.toml` at the project root is the only configuration file;
`coderadar init` writes a starter one. Every key is read by something, and
`coderadar reindex` prints a line naming any key it could not use, so a stale
or misspelled setting says so instead of sitting silent.

```toml
# .coderadar.toml
[project]
# Omitted, the whole project root is walked. Set it and the walk is confined
# to these subdirectories — an empty index is the usual sign of a typo here.
# roots = ["src/", "tests/"]
exclude = ["**/__pycache__/**", "**/.venv/**"]

# Legacy `[database] path` is accepted with a deprecation warning and mapped
# to the disposable cache/runtime; it is never opened as a database.

[git]
# Pure-gix writes are opt-in. Dry-run plans work with writes disabled.
allow_write = false

[github]
# Filing issues and PRs through `gh` is opt-in. Dry runs always work.
allow_create = false
# repo = "owner/name"       # default: the Git remote
timeout_secs = 60           # stop a `gh` call after this long; 0 = no limit

[embedding]
# CodeRadar's explicit pins for its own OKFgraph DB. Mismatched spaces are
# refused rather than silently falling back.
model = "google/embeddinggemma-2"
dimension = 512
precision = "int8"
device = "cpu"
preprocess_version = 2
store = "okfgraph"          # or "local" for disposable .coderadar/cache/vectors.bin
# endpoint_url = "http://127.0.0.1:8080"   # or use an OpenAI-compatible /v1/embeddings host
# api_key_env = "SILK_ONNX_TOKEN"        # optional bearer token env var
# timeout_ms = 120000

[okfgraph]
# Start the owner with `okf --db-path okfgraph.db serve`, then set enabled = true.
enabled = false
repo_id = "/absolute/project/root"   # canonical root with forward slashes
db_path = "okfgraph.db"              # relative to project root unless absolute
# url = "http://127.0.0.1:8765"      # optional explicit owner URL
# token_file = "okfgraph.db.serve.token"

[watch]
debounce_ms = 100
max_file_size_bytes = 1048576

[mutation]
enabled = true
default_dry_run = true
allow = ["src/", "lib/", "tests/", "scripts/"]
deny = [".git/", ".coderadar/", "/migrations/", "/*.lock", "/generated/"]

[resolution]
min_confidence = 0.3
```

`[resolution.signature]` and `[query]` are accepted and stored but not yet read
on any live path. `[resolution.lsp]` configures the optional LSP override pass
and its helpers; it is deliberately absent from the starter file. Built-in
server defaults cover Python, TypeScript/JS, Rust, Go, C and C++. Repeated
definition lookups reuse the open document and only send
`textDocument/didChange` when the file text actually changed, so servers such
as clangd are not forced to reparse while their background index is building.

## License

MIT — incorporates techniques from [CodeGraph](https://github.com/opticsWolf/codegraph) (MIT License).

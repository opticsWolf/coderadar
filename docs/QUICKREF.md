# CodeRadar Quick Reference

> v0.20.6 · Full design: `ARCHITECTURE.md` · Agent skills:
> `coderadar/skills/coderadar-{mcp,cli}/SKILL.md` (bundled; install with
> `coderadar skills install`) · Query language:
> `coderadar docs query-language` (generated — read it, don't guess fields).

## Setup

```powershell
cargo install --path rust/coderadar      # standalone binary (or use the wheel)
coderadar init                           # write starter .coderadar.toml + cache
coderadar reindex                        # index / refresh (incremental by default)
coderadar status                         # graph + cache freshness
coderadar skills install                 # copy bundled skills into agent dirs

# Optional durable OKFgraph features (annotations, comments, provenance, vectors):
okf --db-path okfgraph.db serve          # single-writer owner (OKFgraph 0.21.5)
# set [okfgraph] enabled = true in .coderadar.toml
coderadar status --format json
```

Multi-project: **one server + `coderadar_set_project`** (or `coderadar -C DIR …`).
The live graph is in-memory with a disposable `.coderadar/cache/graph.bin`;
history and bytes are read from `.git` through `gix`. There is no runtime
SQLite database.

Library callers get one per-root `Engine` per `Project` with published
`Generation` snapshots: alternating roots reuse resident engines, a same-root
reindex publishes a new generation without blocking old readers, and writers
serialize per canonical root. `coderadar::lifecycle::ProjectLifecycle` is the
service-facing probe/quiesce/close seam.

## Everyday operations (CLI · MCP · Python)

| Task | CLI | MCP | Python |
|---|---|---|---|
| Explore / source | `coderadar explore SYMBOL` | `coderadar_explore` | `g.explore(symbols=[...])` |
| Find symbol | `coderadar search foo` | `coderadar_search` | `g.search("foo")` |
| Keyword search | — (API-only) | — | `g.search_symbols("token", top_k=10)` |
| One entity | `coderadar node ID --neighbors` | `coderadar_node` | `g.node(id, include_neighbors=True)` |
| Who calls X | `coderadar callers ID` | `coderadar_callers` | `g.callers(id)` |
| Callees of X | `coderadar callees ID` | `coderadar_callees` | `g.callees(id)` |
| Walk graph | `coderadar traverse ID --max-depth 3` | `coderadar_traverse` | `g.traverse(id, …)` |
| Impact of change | `coderadar affected ID` | `coderadar_affected` | `g.affected(id)` |
| Resolve import/route | `coderadar resolve "a.b.c"` | `coderadar_resolve` | `g.resolve("…")` |
| Structured query | `coderadar query "functions where …"` | `coderadar_query` | `g.query("…")` |
| LSP status / definition / override | `coderadar lsp status`, `doctor`, `definition LANG FILE LINE COL`, `override LANG FILE LINE COL CONF` | `coderadar_lsp_status`, `coderadar_lsp_definition`, `coderadar_lsp_override` | `coderadar.lsp_status()`, `lsp_definition(…)`, `lsp_override_edges(…)` |
| Smells / dead code | `coderadar get-smells`, `dead-code` | `coderadar_get_smells`, `…_dead_code` | `g.get_smells()`, `g.dead_code()` |
| Cycles / coupling | `coderadar cycles [--level file]`, `coupling` | `coderadar_cycles`, `coderadar_coupling` | — (Rust CLI/MCP) |
| Clones / scaffolding | `coderadar find-clones`, `find-scaffolding` | `coderadar_find_clones`, `…_find_scaffolding` | `g.find_clones()`, `g.find_scaffolding()` |
| Semantic / hybrid search | `coderadar search-similar`, `search-hybrid` | `coderadar_search_similar`, `…_search_hybrid` | `g.search_similar()`, `g.search_hybrid()` |
| Build embeddings | `coderadar compute-embeddings` | `coderadar_compute_embeddings` | `g.compute_embeddings()` / `ops.compute_embeddings()` |
| History at T / commit | `coderadar as-of T [--valid]`, `--at SHA\|TAG\|MARK\|CHECKPOINT` | `coderadar_as_of` | `g.as_of(t, valid=True)` / `g.as_of("", at=sha)` |
| What changed T1→T2 | `coderadar changes-between --t1 T1 --t2 T2 [--valid]` | `coderadar_changes_between` | `ops.changes_between(t1, t2, valid=True)` |
| Versions of a file | `coderadar history FILE` | `coderadar_history_of` (Rust helper) | `g.history_of("…")` |
| Git head / status / clean | `coderadar git head`, `git status`, `git is-clean` | `coderadar_git_head`, `coderadar_git_status`, `coderadar_git_is_clean` | `ops.head()`, `ops.git_status()`, `ops.is_clean()` |
| Blame / diff | `coderadar git blame FILE`, `git diff [--old O] [--new N]` | `coderadar_git_blame`, `coderadar_git_diff` | `ops.blame(file)`, `ops.diff(old, new)` |
| Branches (live) | `coderadar git branches [--parent-ref R]` | `coderadar_git_branches`, `coderadar_branches` | `ops.branches(repo, parent_ref)` |
| Branch CRUD | `coderadar git branch create/rename/delete` | `coderadar_git_branch_create/rename/delete` | `ops.branch_create/rename/delete` |
| Tag CRUD | `coderadar git tag list/create/delete` | `coderadar_git_tags`, `…_tag_create`, `…_tag_delete` | `ops.tag_list/create/delete` |
| Git-native marks | `coderadar git mark list/create/resolve/delete` | `coderadar_git_marks`, `…_mark_create/resolve/delete` | `ops.mark_list/create/resolve/delete` |
| Shadow checkpoints | `coderadar git checkpoint create/list/delete/prune/restore` | `coderadar_git_checkpoints`, `…_checkpoint_create/delete/prune/restore` | `ops.checkpoint_create/list/delete/prune/restore` |
| Init / commit / switch / merge / reset --soft | `coderadar git init`, `commit MSG [--path P]`, `switch B [--create] [--start-point R] [--keep-dirty]`, `merge T`, `reset-soft T` | `coderadar_git_init/commit/switch/merge/reset_soft` | `ops.git_init/commit/switch/merge/reset_soft` |
| Semantic PR brief | `coderadar pr brief [--base R] [--head R \| --worktree] [--format md\|json]` | `coderadar_pr_brief` | `ops.pr_brief(repo, "…")` / `g.pr_brief(...)` |
| Pre-PR policy gate | `coderadar pr check [--base R] [--strict] [--format text\|json]` | `coderadar_pr_check` | `ops.pr_check(repo, "…")` / `g.pr_check(...)` |
| Issue draft | `coderadar issue draft [--symbol ID] [--at FILE:LINE] [--path F] [--trace T\|FILE\|-] [--compact]` | `coderadar_issue_draft` | `ops.issue_draft(repo, ...)` / `g.issue_draft(...)` |
| File a pull request | `coderadar pr create [--title T] [--body-file F\|-] [--label L] [--draft] [--apply]` | `coderadar_pr_create` | — |
| File an issue | `coderadar issue create [issue draft options] [--title T] [--label L] [--apply]` | `coderadar_issue_create` | — |
| Findings-to-issue | `coderadar issue from-diff --base R [--max-drafts N]` | via `pr_check` + `issue_draft` | `ops.issue_from_diff(repo, "…")` / `g.issue_from_diff(...)` |
| History / recovery | `coderadar git cherry-pick REV`, `revert REV`, `rebase ONTO [--flatten]`, `reset-hard TARGET`, `clean [--force] [--include-ignored]` | `coderadar_git_cherry_pick/revert/rebase/reset_hard/clean` | `ops.cherry_pick/revert/rebase/reset_hard/clean` |
| Stashes | `coderadar git stash push/list/apply/pop/drop` | `coderadar_git_stashes`, `…_stash_push/apply/pop/drop` | `ops.stash_push/list/apply/pop/drop` |
| Blob bytes | `coderadar blob-get DIGEST`* | `coderadar_blob_get` | `ops.blob_get("…")` |
| Annotate / comment | `coderadar annotate ABOUT BODY` / `comment ABOUT BODY` | — (write proxy) | `g.annotate(…)` / `g.comment(…)` |
| Revise / retire | `coderadar revise-annotation ID BODY` / `retire-annotation ID` | — (write proxy) | `g.revise_annotation(…)` / `g.retire_annotation(…)` |
| Annotation versions | `coderadar annotations-on T` / `comments-on T` | `coderadar_annotations_on` / `…_comments_on` | `g.annotations_on(…)` / `g.comments_on(…)` |
| History of a row | `coderadar annotation-history ID` / `comment-history ID` | `coderadar_annotation_history` / `…_comment_history` | `g.annotation_history(…)` |
| Open task items | `coderadar open-items [--scope P]` | `coderadar_open_items` | `g.open_items(scope)` |
| Notes on a hit | — (rides search results as `notes`) | — (rides search results) | `ops.search(…)` |
| Export user data | `coderadar export-annotations [--out F]` | — | `g.export_annotations(path)` / `ops.export_annotations(...)` |
| Import user data | `coderadar import-annotations F [--on-conflict …]` | — | `g.import_annotations(src, on_conflict=…)` |
| Migrate v0.16 notes | `coderadar migrate annotations --export a.json --okfgraph DB` | — | — |
| Edit code | `coderadar replace-body … [--apply]` | `coderadar_replace_body` | plan → apply |
| Refresh one file | `coderadar update-file F` | `coderadar_update_file` | `g.update_file("…")` |

`cycles` and `coupling` are Rust CLI/MCP reports in 0.17.1 (not in the shared
Python `ops.OPERATIONS` surface). `*` `blob-get` is a Rust-only helper spelling where exposed; the common
shared surface uses `ops.blob_get` and MCP `coderadar_blob_get`. Mutations are
**dry-run unless applied**; the written file must parse or the run fails
loudly. Legacy CLI/Python spellings were removed in 0.13; the old store-era
operations (`ingest-history`, `ingest-status`, `verify-history`, `archive`,
`store-repair`, `rebuild-store`, `backfill-*`) were removed in 0.17. The
Macrame Git stubs (`reingest-merged-commits` / `coderadar_reingest_merged_commits`,
`record_branch_addresses`, `record_git_marks`) are also gone; `sync-git` only
observes HEAD state into `.coderadar/git_state.json` and invalidates the
disposable cache on moves/switches.

## Git (pure `gix`)

All Git reads and writes use pure `gix` in Rust — no `git` CLI shell-outs and
no `libgit2`. Reads (`head`, `status`, `is-clean`, `blame`, `diff`, `branches`,
`as-of`, `history`, `changes-between`) are always available. Writes require
opting in with `[git] allow_write = true` in `.coderadar.toml` (default
`false`); every write command accepts `--dry-run` (and Rust/Python/MCP
`dry_run=true`) and works as a plan while writes are disabled. Real writes
refuse with structured prefixes: `GitWriteDisabled:`, `DirtyWorktree:`,
`MergeConflict:`, `MergeInProgress:`, `RebaseInProgress:`,
`CherryPickInProgress:`, `RevertInProgress:`, `ProtectedRef:`,
`InvalidRequest:`.

```bash
coderadar git status --format json          # branch/OID, dirty, marks/checkpoints, gate
coderadar git branch create feature --start-point main
coderadar git tag create v1 --message "release one"
coderadar git mark create baseline --message "pre-refactor"
coderadar git checkpoint create --id before-refactor
coderadar git checkpoint restore before-refactor  # auto-checkpoints first
coderadar git commit "add module" --path src/module.py
coderadar git switch feature                # clean by default; touches only differing paths (same tree moves HEAD only)
coderadar git switch feature --create --start-point main  # create and switch in one step; no backup ref for a switch
coderadar git merge feature                 # FF or clean 3-way; conflicts abort untouched
coderadar git cherry-pick REV               # conflicts abort untouched
coderadar git revert REV
coderadar git rebase main                   # linear replay; --flatten skips merge commits
coderadar git reset-soft HEAD~1             # moves HEAD only
coderadar git reset-hard HEAD~1             # mandatory pre-reset checkpoint first
coderadar git clean                         # preview; add --force to delete
coderadar git stash push --message "wip"    # snapshot + clean; apply/pop need clean worktree
coderadar git stash list
coderadar git stash pop
python -c "from coderadar import ops; print(ops.checkpoint_list())"
```

Storage conventions:

- Marks: `refs/coderadar/marks/<name>` (+ optional message in
  `.coderadar/git_marks.json`). Resolve with `as_of("", at="<name>")`.
- Shadow checkpoints: `refs/coderadar/checkpoints/<id>` (`cp-<millis>`
  default), commit chain queryable with `as_of("", at="<id>")` and
  `changes_between(..., branch="refs/coderadar/checkpoints/<id>")`; creation
  never touches `HEAD`, index or worktree files and includes tracked dirty
  files even when matched by `.gitignore`. `checkpoint restore` auto-creates a
  pre-restore recovery checkpoint, restores worktree+index, leaves `HEAD`
  untouched, and returns the recovery ref.
- Stashes: `refs/coderadar/stashes/<id>` with metadata in
  `.coderadar/git_stashes.json`; apply/pop preflight in memory and leave the
  stash intact on conflict.
- Safety backups: moving `HEAD` records `refs/coderadar/backup/<millis>` first.
- `refs/coderadar/*` holds standard Git objects/refs, invisible to ordinary
  `git branch`/`git tag`; inspect with `git for-each-ref refs/coderadar`.
- Pure-`gix` commits do not run `.git/hooks/*` or GPG/SSH signing
  (`hooks_run: false`, `signed: false`).

Deferred: Phase 6 feature-gated native `clone`/`fetch`/`pull` (default-on
`git-network` feature, pure `gix`), read-only submodule inspection, and
built-in `gix-filter` EOL handling. Out of the default product: `push`,
interactive conflict-resolution porcelain/sequencer state, hooks, signing,
LFS, custom external clean/smudge filters and recursive submodule updates.

## Issue & PR intelligence (offline)

`core_indexer/src/workflow/` composes the graph diff, `gix` history/blame and
LSP confidence into four deterministic, forge-agnostic contracts:

- **`pr brief`** (`PrBriefOptions` → `PrBrief`): base defaults to
  `main`/`master`, then the checked-out branch, then the first local branch,
  and the diff starts at the merge-base with `head` (default `HEAD`, or
  `--worktree` for dirty edits). It classifies added/modified/renamed/deleted
  entities, public-surface signature/removal changes (language visibility and
  naming patterns plus routes), fan-in blast radius (LSP `1.0`, heuristic
  `0.5`), graph deltas (new cross-module edges, new file cycles, confidence
  drops, new unresolved calls), and reviewers scored from entity-span blame
  plus rename-aware path history (recency half-life 30 days, bots excluded
  unless requested, emails only with `include_emails`). `max_items`,
  `reviewer_limit` and `history_limit` truncate with explicit counters.
- **`pr check`** (`PrCheckOptions` → `PrCheckReport`): evaluates
  `[pr.check]` (`max_new_unresolved=0`, `allow_public_breaks=false`,
  `blast_radius_warn_threshold=5.0`, `forbid_new_cycles=true`,
  `mode="warn"|"fail"`). Rules cover new unresolved calls, public API
  removals/signature changes, high-fan-in edits without test-path changes,
  and new cross-module cycles. Every finding carries rule, severity,
  `file:line[:col]`, entity id and related ids; strict/fail mode returns
  status `fail` and the CLI exits 1.
- **`issue draft`** (`IssueDraftOptions` → `IssueDraft`): resolves targets by
  entity id/unique name, `file:line[:col]`, path top-level entities, or
  Python/JS/TS/Rust/Go/C/C++/Java stack frames; assembles callers/callees to
  depth 1-10 (default 2) with provenance, rename-aware churn, exact
  entity-span ownership, a pure environment/LSP-config snapshot, related
  files, optional `policy_finding`, and compact Markdown. Missing targets are
  `NotFound`; nothing is fabricated.
- **`issue from-diff`** (`IssueFromDiffOptions` → `IssueFromDiffReport`):
  emits one draft per `pr check` finding with its `policy_finding`,
  `drafts_total` + `truncated` under `max_drafts`, and an honest empty-target
  draft with related files when a removed/deleted entity can no longer anchor.

All workflow results share `schema_version = 1` and are rendered as JSON (or
Markdown/text) identically by `Project`, CLI, MCP and Python. Forge posting
(`gh`/`glab`) stays outside CodeRadar; see `docs/CI.md` for a reusable GitHub
Actions gate and sticky PR comment recipe. `[pr.check]` lives in
`.coderadar.toml` and is parsed by `config_activation.rs`.

## Optional LSP

`coderadar lsp status` never spawns a server: it probes binaries on `PATH` and
prints human-readable availability with install hints under missing servers
(`--format json` for the full payload), `active_servers`, `last_error`, and
for clangd the resolved `compile_database` path/source or warning plus the
CMake/Meson hint. `coderadar lsp doctor` also probes versions. `lsp definition`
and `lsp override` accept config keys, aliases (`py`, `rs`, `ts`, `tsx`, `js`,
`jsx`, `c++`, `cxx`) or infer the language from the file extension when the
language is blank; override rows use the row's `file` extension when
`language` is omitted. An open document is only sent a
`textDocument/didChange` when its text actually changes, so repeated lookups
do not force the server to reparse while it indexes. Built-in server defaults cover Python, TypeScript/JS,
Rust, Go, C and C++; see `INSTALL.md` for prerequisites and verified versions.
Extra languages are declarative TOML plugins under
`[resolution.lsp.plugins.<id>]` or `lsp.d/<id>.toml` (command, extensions,
language ID(s), aliases, root markers, initialization options/settings,
`install_hint`, per-plugin `timeout_ms`, and `{workspace_root}` /
`{workspace_cache_dir}` command placeholders); `lsp status` reports plugin
origins and duplicate extension/alias diagnostics.

## Query language (essentials)

```
functions where name contains "embed" select name, file_path order by name limit 20
classes select name, count(functions) as n group by file_path order by n desc
```

Entities: `modules classes functions methods constants entities`.
Ops: `== != < <= > >= contains matches starts_with ends_with in`, `and/or/not`.
Unknown fields are rejected — the reference lists every field. JSON rows
carry `"schema_version": 1` alongside the identity fields (see `docs/json-schemas.md`).

## Config (`.coderadar.toml`)

```toml
[project]
exclude = ["**/__pycache__/**", "**/.venv/**"]

[embedding]
model = "google/embeddinggemma-2"   # CodeRadar's explicit pins for its OKFgraph DB
dimension = 512
precision = "int8"                  # "auto"/"fp32" refused on CPU
device = "cpu"
preprocess_version = 2
store = "okfgraph"                  # "local" -> disposable .coderadar/cache/vectors.bin

[okfgraph]
enabled = false                     # true requires a live `okf serve` owner
repo_id = "/absolute/project/root"
db_path = "okfgraph.db"
# url = "http://127.0.0.1:8765"
# token_file = "okfgraph.db.serve.token"

[git]
allow_write = false                 # opt in to real pure-gix writes; dry-runs always work

[github]
allow_create = false                # opt in to filing issues/PRs through gh; dry runs always work
# repo = "owner/name"               # default: the Git remote
timeout_secs = 60                   # stop a gh call after this long; 0 = no limit

[mutation]
default_dry_run = true
```

Legacy `[database] path` is accepted with a deprecation warning and mapped to
the disposable cache/runtime; it is never opened as a database. Setting
`CODERADAR_DETERMINISTIC_EMBEDDINGS=1` uses deterministic hashing vectors for
tests/offline indexing (not model-compatible). `reindex` names any key it
could not use — a silent setting is a bug, report it.

## Troubleshooting

| Symptom | Cause → fix |
|---|---|
| `OKF_UNAVAILABLE` naming `okf serve` | `[okfgraph] enabled = true` but no live owner → start `okf --db-path <db> serve` (or disable the bridge for live-code-only use) |
| `NoIndex` | no project cache → run `coderadar init` (or `reindex`) in the project root |
| Stale results after config edit | config fingerprint mismatch discards cache → `reindex` rebuilds it |
| `InvalidRequest` on history | not a Git repository or commit/timestamp is before available history → use a valid commit/timestamp |
| `InvalidRequest` on `migrate annotations` | source is not a pre-exported `coderadar.annotations.v1` JSON document, or is a legacy SQLite file → export JSON in the previous v0.16 install |
| Embedding pin mismatch | model/dimension/precision differ from persisted vectors → align `[embedding]` or pass `recompute=true` only where supported |
| `ContentUnavailable` | fact exists but bytes are unavailable (e.g. outside Git history) — distinct from "not in graph" |
| `GitWriteDisabled` | real Git write attempted while `[git] allow_write = false` — use `--dry-run` or set `allow_write = true` |
| `GitHubWriteDisabled` | `--apply` while `[github] allow_create = false` — drop `--apply` for a dry run or opt in |
| `GitHubUnavailable` | `gh` was not found → install it from https://cli.github.com and run `gh auth login` |
| `GitHubTimeout` | `gh` took longer than `[github] timeout_secs`; nothing was posted → check the connection, or raise the limit |
| `FilingUnconfirmed` | `gh` was stopped while creating the issue or PR → look on GitHub before trying again |
| `BranchNotPushed` | `pr create` never pushes → `git push -u origin BRANCH` first |
| `DirtyWorktree` | `git switch` / history / stash operations refused because tracked or untracked changes exist (or a `keep_dirty` switch has local changes or an untracked file in a changed path) |
| `MergeConflict` | merge/cherry-pick/revert/rebase/stash apply aborted with conflicting paths; ODB/index/worktree/HEAD untouched |
| `MergeInProgress` / `RebaseInProgress` / `CherryPickInProgress` / `RevertInProgress` | write refused because that operation is unfinished in this worktree (also detected in a linked worktree) |
| `ProtectedRef` | refusing to delete checked-out/unmerged branch, switch to or rename a branch checked out in another worktree (message names its folder), overwrite existing tag/mark/checkpoint, or clean nested repositories/metadata |
| AttributeError / unknown command for old names | removed in 0.13 (CLI aliases) or 0.17 (store-era operations) — use `reindex`, `update-file`, `status`, `as-of`, `history` |

## Version notes

+0.0.1 per feature (`pyproject` + workspace `Cargo.toml`, one bump commit).
Specs, tests, dep patches: no bump. Current: **0.20.6**. OKFgraph bridge target:
**0.21.5** (schema v12). Embedding runtime: `embroider 0.17.2` +
`ort 2.0.0-rc.13`. Git backend: `gix`. Cache codec: `postcard` + BLAKE3
fingerprint. `../CHANGELOG.md` is the per-version record.

The Git surface is 100% pure `gix`: read parity on `Project`/CLI/MCP/Python,
live branch planning, HEAD observation state in `.coderadar/git_state.json`,
and `[git] allow_write`-gated writes (branches, tags, marks, shadow
checkpoints/restore, commit, strict/keep-dirty switch, merge, cherry-pick,
revert, linear rebase, reset-soft/hard, clean, stash lifecycle; 85 MCP tools =
33 shared + 52 helpers). Issue & PR intelligence (`pr brief`, `pr check`,
`issue draft`, `issue from-diff`) is available offline on every surface with
deterministic `schema_version = 1` JSON and Markdown; see `docs/CI.md` for the
GitHub Actions gate + sticky brief recipe. `pr create` and `issue create`
file them on GitHub through `gh`, once `[github] allow_create` is on.

0.20.6 makes a branch switch touch only the files that differ: unchanged files
keep their time stamp and staged changes stay staged. It can create and switch
in one step (`create`, `start_point`), refuses during an unfinished merge,
rebase, cherry-pick or revert, and refuses a branch that another worktree has
checked out. No schema changes except the two new switch options.

0.20.5 skips redundant `textDocument/didChange` messages for unchanged
documents in the LSP client (including `lsp definition` and override lookups).
Repeated lookups no longer force servers such as clangd to reparse while
their background index is building, stabilizing Windows header-to-definition
resolution. No schema changes.

0.20.4 moves to OKFgraph 0.21.5 and embroider 0.17.2 (dependency update,
no code changes): OKFgraph 0.20.0 pinned embroider 0.17.1 exactly, blocking
workspaces that need embroider 0.17.2 / OKFgraph 0.21.5 (including
`weave-plugins`). `embed` builds now get an ONNX Runtime presence/version
check (≥ 1.27) instead of a possible panic. Schema and vector spaces are
unchanged.

0.20.3 bounds GitHub filing: each `gh` call stops after `[github] timeout_secs`
(60s default, `0` disables), Rust callers can cancel through
`create_issue_cancellable` / `create_pr_cancellable`, and errors distinguish
nothing posted (`GitHubTimeout`, `Cancelled`) from possibly posted
(`FilingUnconfirmed`). No schema changes.

0.20.2 keeps each open `Project` handle on its own settings (`[pr.check]`,
Git write/exclude policy and cache fingerprint, including after `set_project`)
and adds opt-in GitHub filing through the user's `gh` CLI (`pr create`,
`issue create`, MCP and Rust `Project` methods; dry run by default,
`[github] allow_create` required, no token or push). No schema changes.

0.20.1 fixes Windows LSP workspace-root canonicalization for short 8.3 path
aliases (rust-analyzer definitions and TypeScript provisional retries) and
stabilizes CI/live-LSP test timeouts; no schema changes.

0.20.0 adds offline, forge-agnostic Issue & PR Intelligence: semantic PR briefs
(`pr brief` / `coderadar_pr_brief`), the `[pr.check]` policy gate
(`pr check` / `coderadar_pr_check`), symbol/file/stack-trace issue drafts
(`issue draft` / `coderadar_issue_draft`) and findings-to-issue export
(`issue from-diff`), all with deterministic `schema_version = 1` JSON,
Markdown/text renderers and explicit truncation metadata. See `docs/CI.md`
for the GitHub Actions gate + sticky brief recipe.

0.19.0 adds per-root `Engine` instances with published `Generation` snapshots
and per-canonical-root write permits (typed `Project` cutover), plus the
`watcher` feature route and `ProjectLifecycle` probe/quiesce/close seam;
managed watchers, provenance retry ownership and leased transports remain M4.

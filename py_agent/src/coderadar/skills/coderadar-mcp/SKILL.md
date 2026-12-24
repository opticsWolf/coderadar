---
name: coderadar-mcp
description: "Use CodeRadar's MCP tools (coderadar_*) for codebase intelligence on an indexed project: structural search, call graphs, blast radius, history-as-of, semantic search, smells, dead code, clones, and dry-run-first mutations. Use when the task needs graph/structural answers instead of grep loops, on any repo with a .coderadar/ cache. Install the CLI/index first via the coderadar-cli skill when no store exists."
---

# CodeRadar MCP

CodeRadar is a local-first semantic code graph (tree-sitter + in-memory
BM25 lexical search + ONNX Gemma-2 embeddings via embroider + OKFgraph
annotations/provenance). Eighty-three `coderadar_*` tools answer structural
and PR/issue workflow questions in one round-trip: what calls this, what
breaks if this changes, what did this look like at a past commit or time T,
where are the smells, what should a PR brief or pre-PR gate say, and what
context belongs in a symbol-anchored issue draft.

## When to trigger

- "How does X work", "what calls X", "what breaks if I change Y"
- Blast-radius / impact questions before editing
- "What did this look like on <date>" (history questions)
- Finding dead code, clones, smells, scaffolding
- Semantic ("find code like ...") questions
- Mutations (rename, signature change, body replace) — dry-run first

## Setup

1. The project needs a `.coderadar/cache/graph.bin` disposable cache/projection. Check with
   `coderadar_status` (or `coderadar_set_project` with a `project_path`
   to point at the repo — the server follows its working directory
   otherwise, so prefer passing `project_path` explicitly).
2. No cache: use the `coderadar-cli` skill (`coderadar init`) first,
   then come back here. Annotation and open-items tools need `[okfgraph]
   enabled = true` plus a live `okf --db-path <db> serve` owner; otherwise they
   return `OKF_UNAVAILABLE` naming that remedy, while live code tools keep
   working (search attaches notes when OKFgraph is reachable).
3. The agent-facing docs ship in the wheel as MCP resources:
   `skills://coderadar-mcp`, `skills://coderadar-cli` and
   `docs://query-language`. On the shell the same text is
   `coderadar skills show <name>`, `coderadar skills install` and
   `coderadar docs query-language` (`--project`, `--dest` for other
   harnesses).

## Tools (all take an optional `project_path`)

| Tool | Ask it |
|---|---|
| `coderadar_explore` | "how does X work" — guided structural tour |
| `coderadar_search` / `coderadar_node` | symbol search / one node's facts |
| `coderadar_query` | Pest structural queries (reference: `docs://query-language`) |
| `coderadar_callers` / `coderadar_callees` | upstream / downstream edges |
| `coderadar_traverse` | bounded walk from an id |
| `coderadar_resolve` | name → bound entity (incl. `/route` paths) |
| `coderadar_affected` | blast radius of a change |
| `ops.search_symbols` (API-only) | keyword search over symbol text — MCP/CLI binding deferred, use the Python API |
| `coderadar_search_similar` | semantic search (needs embeddings first) |
| `coderadar_search_hybrid` | RRF-fused keyword + semantic (needs embeddings first) |
| `coderadar_compute_embeddings` | build vectors; `recompute=true` on model switch |
| `coderadar_diagnose` | unresolved refs, ambiguous edges |
| `coderadar_get_smells` / `coderadar_dead_code` | smells / entry-point-aware dead code |
| `coderadar_find_clones` / `coderadar_find_scaffolding` | clones / scaffolding |
| `coderadar_cycles` / `coderadar_coupling` | Rust-only: call-graph SCCs; function hubs + per-type metrics |
| `coderadar_pr_brief` | offline PR brief: entity/public-surface delta, blast radius, graph delta, reviewers |
| `coderadar_pr_check` | offline pre-PR gate: new unresolved calls, public API breaks, blast radius, new cycles |
| `coderadar_issue_draft` | symbol/file/stack-trace anchored issue draft with call graph, churn, ownership, environment |
| `coderadar_pr_create` / `coderadar_issue_create` | file that brief or draft on GitHub through `gh`; dry run by default |
| `coderadar_as_of` | names+entities at timestamp T, on either axis (`valid`); `at=` takes a sha, branch or `{branch}#n` |
| `coderadar_changes_between` | entity diff between two instants from hashes (works at 0% coverage); `valid` diffs the repository's states |
| `coderadar_annotations_on` / `coderadar_comments_on` | annotation/comment versions on a concept, newest first (the why) |
| `coderadar_annotation_history` / `coderadar_comment_history` | version chain of one annotation/comment row |
| `coderadar_open_items` | every unchecked task item under a scope (annotations only) |
| `coderadar_module_children` | a module's contents |
| `coderadar_reindex` (`full`) / `coderadar_update_file` | refresh; full walk only on demand |
| `coderadar_status` / `coderadar_set_project` | freshness + root switching |
| `coderadar_replace_body` / `coderadar_update_signature` / `coderadar_rename` / `coderadar_create_entity` | mutations — `dry_run=true` default, review, then apply |

## Call signatures

Every tool takes `project_path` to name the repo (default: the project the
server serves); `coderadar_set_project` is the only one where it is
required. Defaults shown.

Entity ids: `path/to/file.py::Qualified.name`, methods as
`File::Class.member`, modules as `File::module`. Root-relative, forward
slashes, no `./`. `external::name` marks a callee outside the index.

### Read

```python
coderadar_explore(query="", symbols=[], direction="both", max_files=8)
coderadar_search(query, kind=None, top_k=10)      # kind: function|class|type_alias|constant|module|import
coderadar_node(entity_id, include_neighbors=False)
coderadar_query(query)                            # <entity> [select] [where] [group by] [order by] [limit]
coderadar_traverse(entity_id, direction="both", edge_kinds=None, max_depth=3)
coderadar_callers(entity_id)                      # 1 hop upstream
coderadar_callees(entity_id)                      # 1 hop downstream
coderadar_affected(entity_id, max_depth=5)        # transitive blast radius
coderadar_resolve(name, limit=5)                  # '/users/:id', '*Model', '*View'
coderadar_as_of(timestamp, query="", symbols=[],          # names at T, not bytes at T
               at=None, branch="main", valid=False,       # at=: sha/branch/{branch}#n
               strict=False)
coderadar_changes_between(t1, t2, scope=None, valid=False)  # what changed, hash-based
coderadar_annotations_on(target)                # the why: lists on a concept
coderadar_comments_on(target)                   # the why: prose on a concept
coderadar_annotation_history(id)                # one annotation's versions
coderadar_comment_history(id)                   # one comment's versions
coderadar_open_items(scope=None)                # unchecked task items, annotations only
coderadar_module_children(module_id)              # '{file_path}::module'
coderadar_diagnose(unresolved=True, low_confidence=True)
coderadar_status()
```

`traverse` directions are `downstream` / `upstream` / `both`; edge kinds
are `calls`, `imports`, `extends` (alias `inherits`), `implements`,
`decorates`, `instantiates`, `references`, `overrides` — all
when omitted. `max_depth` defaults to 3.

### Quality and search

```python
coderadar_get_smells(entity_id=None, rule_id=None, strictness="normal")
coderadar_dead_code(min_confidence=0.6, include_test_reachable=False, max_findings=100)
coderadar_find_clones(min_lines=10, min_similarity=0.8, max_groups=100)
coderadar_find_scaffolding(include_secrets=False, max_findings=100)
coderadar_cycles(level="file", min_size=2)            # Rust-only; level file|function|type
coderadar_coupling(min_fanout=12, min_complexity=8, types=None)  # Rust-only; hubs + per-type
coderadar_search_similar(query, top_k=10)
coderadar_search_hybrid(query, top_k=10)
coderadar_compute_embeddings(model_name=None, recompute=False)
```

Smell rule ids: `god-class`, `long-method`, `long-parameter-list`,
`deep-nesting`, `data-class`, `high-cyclomatic-complexity`,
`brain-method`, `excessive-returns`, `too-many-fields`, `dead-code`,
`dead-branch`, `intra-dead-statements`. Strictness is `strict` |
`normal` | `loose`. Report JSON rows carry `"schema_version": 1`; smell
signals use uppercase `WMC`/`CBO` and class-scope findings aggregate by type
across files (`type_methods`, `type_files`).

### PR and issue intelligence

```python
coderadar_pr_brief(base=None, head=None, worktree=False, max_items=200,
                   reviewer_limit=3, history_limit=10, include_emails=False,
                   exclude_authors=[], include_bots=False)
coderadar_pr_check(base=None, head=None, worktree=False, max_items=200,
                   strict=False)
coderadar_issue_draft(symbols=[], at=[], paths=[], trace=None, depth=2,
                      history_limit=10, owner_limit=3, max_callers=50,
                      max_callees=50, max_targets=50, include_emails=False,
                      exclude_authors=[], include_bots=False, compact=False)
# plus every argument of pr_brief (except worktree) / issue_draft:
coderadar_pr_create(title=None, body=None, labels=[], repo=None,
                    draft=False, dry_run=True)
coderadar_issue_create(title=None, body=None, labels=[], repo=None,
                       allow_duplicate=False, dry_run=True)
```

The first three are offline and forge-agnostic: they never call GitHub/GitLab
or read tokens. The two `create` tools file on GitHub. Every result is a
`schema_version = 1` JSON object with deterministic ordering and explicit
`truncated` / `truncation` metadata. `head`/`base` default to `HEAD` and the
repo default branch; `worktree=True` diffs uncommitted edits against the base
merge-base (do not combine with an explicit `head`). `base` and `head` take
same-revision/range as supported by the local gix reader; prefer explicit refs
or SHAs in CI.

- `coderadar_pr_brief` ranks modified symbols by fan-in, flags public API
  signature/removal changes, lists new cross-module edges, confidence drops,
  unresolved calls and cycles, and names committed/suggested reviewers (names
  only unless `include_emails=True`).
- `coderadar_pr_check` evaluates `[pr.check]` policy:
  `max_new_unresolved` (default 0), `allow_public_breaks` (default false),
  `blast_radius_warn_threshold` (default 5.0, `0` disables),
  `forbid_new_cycles` (default true), `mode="warn"|"fail"` (default warn).
  The returned `status` is `pass`, `warn` or `fail`; `strict=True` promotes
  warnings to failures. Findings carry `rule`, `severity`, `file`, `line`,
  `col`, `entity_id` and `related_ids`. The CLI exits 1 on `fail`.
- `coderadar_issue_draft` anchors to canonical entity ids (`symbols`),
  `file:line[:col]` (`at`), top-level file entities (`paths`), or a pasted
  stack trace (`trace`: Python/JS/TS/Rust/Go/C/C++/Java frames). `--depth`
  is 1-10 (default 2); results include callers/callees with provenance,
  rename-aware churn, exact-span ownership, environment (branch, HEAD,
  cleanliness, OS, pure LSP config summary), related files, and explicit
  truncation. Unknown targets return `NotFound`; `compact` shrinks Markdown.
- `coderadar_pr_create` / `coderadar_issue_create` publish under the user's
  name through their `gh` CLI. Call them with the default `dry_run=True`, show
  the user the title, body and repo, and pass `dry_run=False` only when they
  asked you to file it. `body` is your own text; the brief or draft follows it.
  - `GitHubWriteDisabled`: the project has not set `[github] allow_create =
    true`. That is the user's choice; do not edit the config unasked.
  - `BranchNotPushed`: the tool never pushes; the user or your own Git step
    has to.
  - `AlreadyExists`: an open issue has this title; read it before filing with
    `allow_duplicate=True`.
  - `GitHubTimeout`: `gh` took too long; nothing was posted.
  - `FilingUnconfirmed`: `gh` was stopped while posting. Look on GitHub before
    trying again.
- Findings-to-issue export (`coderadar issue from-diff` on the CLI/Python) is
  built from the same `pr_check` report and attaches each finding as
  `policy_finding` to one draft, with honest empty targets for removed or
  deleted entities.

### Index and project

```python
coderadar_reindex(with_embeddings=False, full=False)
coderadar_update_file(file_path, content=None)    # content omitted -> read from disk
coderadar_set_project(project_path, confirm=False)  # confirm only for markerless dirs
```

### Mutations (`dry_run=True` default)

```python
coderadar_replace_body(entity_id, new_body, expected_hash=None, dry_run=True)
coderadar_update_signature(entity_id, new_signature, inject_defaults=False, dry_run=True)
coderadar_rename(entity_id, new_name, dry_run=True)
coderadar_create_entity(file_path, language, kind, name, body,
                        decorators=None, anchor="end", signature=None, dry_run=True)
```

`replace_body` takes the body only (no `def` line, no decorators) and
re-bases indentation; `expected_hash` refuses a stale edit. `update_signature`
edits the definition and returns call sites as `unverified_sites` — it
cannot rewrite argument spans. `create_entity` renders the header from
`signature` when given, otherwise from `name`; `anchor` is `end`, `top`,
or an entity id to insert after.

### Mutation outcomes

A mutation result is one public status, not a header plus an unrelated
`Applied`. `syntax_errors` carries syntax diagnostics only; operational
failures use `failure`, per-file outcomes, and `sync`.

- `Applied`: every edit is on disk, verified, and synchronized.
- `RolledBack`: no plan bytes remain; verification plus restored-state
synchronization completed.
- `RejectedStale`: disk changed since planning; re-plan from current bytes.
- `RejectedPolicy`: change the target/configuration; do not retry unchanged.
- `ApplyIncomplete`: valid source stayed on disk, but graph, persistence,
or derived-data synchronization did not complete. Repair the named sync
problem with `coderadar_update_file`/`coderadar_reindex`; do not blindly
re-apply the old plan.
- `RollbackIncomplete`: stop automatic retries, inspect per-file states and
retained `recovery_path` values, recover manually, then resync.

"Graph updated: yes" appears only when `sync.state` is `Synchronized`.

## Honesty contracts (do not work around these)

- `ContentUnavailable` ("content unavailable for T") ≠ "not in graph at
  T" (`None`) ≠ "unsupported" (`TemporalUnsupported`). Never present a
  present-tense answer for a historical question.
- Pre-blob generations have graph but no bytes — that is the honest
  answer, not a failure to retry.
- History questions: `coderadar_as_of` for names, then byte reads at T.
  History and bytes come from Git through gix; there is no temporal query
  execution. `coderadar_changes_between` says what changed between two
  instants from hashes.
- Mutations are dry-run by default: review the diff, then apply with
  `dry_run=false`. `recompute=true` on `coderadar_compute_embeddings`
  clears and regenerates (required for a model switch).
- PR/issue workflow outputs are deterministic, read-only and offline. Do not
  expect forge links, network enrichment or emails by default; reviewers and
  owners expose names only until `include_emails=true` is explicitly set.

## Names

Tools are `coderadar_*` on this surface only. The CLI spells the same
operations differently (`reindex`, `update-file`, `status`, `git blame`); the
pre-0.13 CLI aliases are gone. See the `coderadar-cli` skill for terminal use.

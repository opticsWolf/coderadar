---
name: coderadar-cli
description: "Use the CodeRadar CLI in a terminal for codebase intelligence: init, status, reindex, query, traverse, callers/callees, PR briefs and checks, issue drafts from symbols/files/stack traces, and mutations on an indexed project. Use when MCP is unavailable, for scripting, CI gates, or forge piping (`gh`/`glab`), or to create/refresh the .coderadar/ cache the coderadar-mcp skill queries. Teaches current command names (pre-0.13 aliases removed) and installs the bundled MCP + CLI skill packs (`coderadar skills install`)."
---

# CodeRadar CLI

Same graph as the MCP surface, terminal spelling. One name per
operation: the commands below are current — the pre-0.13 aliases
are gone in 0.13.

## When to trigger

- No MCP access to the project, or scripting/batch work
- Creating the store (`init`) or refreshing it (`reindex`, `update-file`)
- Quick structural answers without leaving the terminal

## Setup

```bash
cd <repo>
coderadar init            # one-shot: walks, indexes, creates .coderadar/ cache
coderadar status          # what is indexed, how stale
```

`status` reports `store_fresh`: `false` means reindex (cheap path loads
the disposable cache/projection and updates changed files only).

## Skills

The CLI ships its own agent skill packs. `coderadar skills list` names them,
`coderadar skills show <name>` prints one, and `coderadar skills install`
copies both into `~/.claude/skills` and `~/.config/opencode/skills`
(`--project` for repo-local, `--dest` for another harness).

## Command reference

Form: `coderadar [-C DIR] <command> [ARGS] [OPTIONS]`. `-C/--project`
picks the root (nearest `.coderadar` marker otherwise). Most graph
commands and all mutations take `--format json` for scripts; `query` also
takes `table`. Report JSON rows carry `"schema_version": 1` (smells, dead
code, clones, scaffolding, callers/callees, query, cycles, coupling).

Entity ids are root-relative: `path/to/file.py::Class.method`,
`path/to/file.py::module`. Absolute paths, backslashes and a leading `./`
are accepted too.

### Read the graph

```bash
coderadar explore [SYMBOL]... [-q TEXT] [--direction both|upstream|downstream] [--max-files 8]
coderadar search QUERY [--kind function|class|type_alias|constant|module|import] [--top-k 10]
coderadar node ENTITY_ID [--neighbors]
coderadar query 'functions where caller_count == 0' [--format text|table|json]
coderadar traverse ENTITY_ID [--direction both|upstream|downstream] \
                    [--edge-kinds calls,imports,extends,implements,decorates,instantiates,references,overrides] [--max-depth 3]
coderadar callers ENTITY_ID                  # one hop up; transitive = affected
coderadar callees ENTITY_ID                  # one hop down
coderadar affected ENTITY_ID [--max-depth 5] # transitive callers, the blast radius
coderadar resolve '/users/:id' [--limit 5]   # routes, *Model / *View names
coderadar as-of [TIMESTAMP] [SYMBOL]... [-q TEXT] [--at SHA|BRANCH|BRANCH#N] [--branch NAME] [--valid] [--strict]  # names at T or at an address (then TIMESTAMP is omitted), either axis
coderadar changes-between --t1 TS --t2 TS [--scope FILE|PREFIX] [--valid]  # what changed, hash-based
coderadar history FILE                   # every content FILE ever had, newest first
coderadar migrate-to-commit-time --repo PATH --store NEW [--branches a,b] [--parent-ref main] [--no-embed] [--no-verify]  # unavailable: commit-time ledger removed; Git history is read directly
coderadar annotate ABOUT BODY  # mint an enforced-list annotation on a concept (BODY '-' reads stdin; P6a)
coderadar comment ABOUT BODY   # mint a freeform comment on a concept (P6a)
coderadar revise-annotation ID BODY  # supersede a row (toggle = one item flipped; BODY '-' reads stdin)
coderadar retire-annotation ID  # soft-retire a row, audit trail kept
coderadar annotations-on TARGET   # every annotation version on a concept, newest first
coderadar comments-on TARGET      # every comment version on a concept, newest first
coderadar annotation-history ID   # every version of one annotation row
coderadar comment-history ID      # every version of one comment row
coderadar open-items [--scope PREFIX]   # every unchecked task item; PREFIX covers `a.py::f` and `a.py::C.m` (P6b)
coderadar export-annotations [--out FILE] [--store PATH]  # every annotation/comment chain from OKFgraph as one JSON document (P8, A-9)
coderadar import-annotations FILE [--on-conflict error|skip] [--store PATH]  # import coderadar.annotations.v1 JSON, replay and read back chains
coderadar module-children MODULE_ID          # e.g. 'pkg/app.py::module'
coderadar diagnose [--unresolved] [--low-confidence]
```

`traverse` caps `--max-depth` at 10; `--edge-kinds` is comma-separated and
accepts `inherits` for `extends`.

`search`, `search-similar` and `search-hybrid` hits may carry `notes` — the
annotations and comments anchored to the entity, to an enclosing id
(`a.py::C` for a method) or to its file — so a result says why the code is
the way it is, not just that it exists. `open-items` is the same data
aggregated: every item still unchecked, annotations only.

`export-annotations` without `--out` prints the document and nothing else, so
`coderadar export-annotations > a.json` is the plain form.

### Quality and search

```bash
coderadar get-smells [--entity-id ID] [--rule-id RULE] [--strictness strict|normal|loose]
coderadar dead-code [--min-confidence 0.6] [--include-test-reachable] [--max-findings 100]
coderadar find-clones [--min-lines 10] [--min-similarity 0.8] [--max-groups 100]
coderadar find-scaffolding [--include-secrets] [--max-findings 100]
coderadar cycles [--level file|function|type] [--min-size 2] [--format text|json]   # Rust CLI/MCP
coderadar coupling [--min-fanout 12] [--min-complexity 8] [--types A,B] [--format text|json]   # Rust CLI/MCP
coderadar search-similar 'error handling' [--top-k 10]   # needs embeddings
coderadar search-hybrid 'error handling' [--top-k 10]    # RRF keyword+semantic, needs embeddings
coderadar compute-embeddings [--model NAME] [--batch-size 32] [--recompute]
coderadar status [--format json]
```

Rule ids for `--rule-id`: `god-class`, `long-method`,
`long-parameter-list`, `deep-nesting`, `data-class`,
`high-cyclomatic-complexity`, `brain-method`, `excessive-returns`,
`too-many-fields`, `dead-code`, `dead-branch`, `intra-dead-statements`.
`--recompute` is required when switching embedding models. Keyword search
over symbol text is API-only (`ops.search_symbols`); this surface has
`search` (name/description) and `search-similar` (semantic).

### Index and store

```bash
coderadar init [PATH] [--force]
coderadar reindex [--full] [--exclude PATTERN]... [--with-embeddings]
coderadar update-file FILE [--content TEXT|-]     # deleted file: dropped from graph
coderadar exclude add|remove PATTERN              # writes [project] exclude
coderadar exclude list                            # user patterns + baseline
coderadar load-snapshot SNAPSHOT [--root PATH]  # legacy cache load path
coderadar watch [PATH]... [--debounce 100]
```

`--exclude` is one-shot and implies `--full`. `--with-embeddings` also
builds vectors for `search-similar`. `init` is the only command that
creates the store; everything else assumes it exists.

### Mutations

```bash
coderadar replace-body ID BODY|'-' [--expected-hash H] [--apply]
coderadar update-signature ID 'def f(x, y=1)' [--inject-defaults] [--apply]
coderadar rename ID NEW_NAME [--apply]
coderadar create-entity FILE LANGUAGE KIND NAME BODY|'-' [--decorator D]... \
                         [--anchor end|top|ENTITY_ID] [--signature 'def f(x)'] [--apply]
```

Without `--apply` each mutation prints the diff and writes nothing;
`--expected-hash` refuses the edit if the entity changed since you read
it. `replace-body` replaces the body only (no `def` line, no decorators)
and re-bases indentation. `update-signature` edits the definition and
lists call sites as unverified — it cannot rewrite argument spans.
`create-entity` renders the header from `--signature` when given,
otherwise from `name`.

Mutation results use the same six public statuses as the Python/MCP
surfaces (`Applied`, `RolledBack`, `RejectedStale`, `RejectedPolicy`,
`ApplyIncomplete`, `RollbackIncomplete`). `--format json` preserves the
complete `failure`, per-file, `sync`, and recovery-path structure. Exit
codes are 0 for `Applied`/dry-run, 2 for stale/policy refusals, and 1 for
rollback and incomplete outcomes.

### PR and issue intelligence (offline, forge-agnostic)

```bash
coderadar pr brief [--base REV] [--head REV | --worktree] \
                   [--max-items 200] [--reviewer-limit 3] [--history-limit 10] \
                   [--include-emails] [--exclude-author NAME]... [--include-bots] \
                   [--format md|markdown|json]
coderadar pr check [--base REV] [--head REV | --worktree] [--max-items 200] \
                   [--strict] [--format text|json]
coderadar issue draft [--symbol ID]... [--at FILE:LINE[:COL]]... [--path PATH]... \
                      [--trace TEXT|FILE|-] [--depth 2] [--history-limit 10] \
                      [--owner-limit 3] [--max-callers 50] [--max-callees 50] \
                      [--max-targets 50] [--include-emails] \
                      [--exclude-author NAME]... [--include-bots] [--compact] \
                      [--format md|markdown|json]
coderadar issue from-diff [--base REV] [--head REV | --worktree] [--strict] \
                          [--max-drafts 50] [--max-items 200] [--compact] \
                          [--format md|markdown|json]
```

`pr brief` summarizes the semantic entity and public-surface delta, ranked
blast radius, graph delta (new cross-module edges, confidence drops, new
cycles, unresolved calls) and committed/suggested reviewers. Markdown is the
default for people and forge bodies; `--format json` emits the stable
`schema_version = 1` contract with explicit `truncated` / `truncation`
counters. Reviewer and owner emails are omitted unless `--include-emails`.
`--worktree` diffs uncommitted edits against the base merge-base and cannot be
combined with `--head`.

`pr check` evaluates `[pr.check]` policy rules over the same diff:
`max_new_unresolved` (default 0), `allow_public_breaks` (default false),
`blast_radius_warn_threshold` (default 5.0, `0` disables),
`forbid_new_cycles` (default true), and `mode = "warn" | "fail"` (default
warn). It prints findings with `file:line:col` and entity ids; `--strict`
(or `mode = "fail"`) turns triggered warnings into failures. Warn mode exits
0, fail mode exits 1; usage/input errors exit 2.

`issue draft` anchors to canonical entity ids, `file:line[:col]`, paths
(top-level entities), or a pasted stack trace (Python/JS/TS/Rust/Go/C/C++/
Java-style frames; `--trace` accepts literal text, a file path, or `-` for
stdin). It returns the call-graph neighborhood, rename-aware recent churn,
exact-span ownership, a pure environment snapshot, and optional policy
finding. `--depth` is 1-10 (default 2); `--compact` trims Markdown tables for
tight agent context windows. Unknown targets return `NotFound` — no symbol is
invented.

`issue from-diff` converts each `pr check` finding into a draft carrying the
`policy_finding`. Truncation via `--max-drafts` is reported with
`drafts_total` and `truncated`; removed/deleted targets keep an honest
empty-target draft with related files.

`pr create` and `issue create` file the brief or draft on GitHub through the
user's `gh` CLI. They take the options of `pr brief` (except `--worktree`) and
`issue draft`, plus:

```bash
coderadar pr create    [--title T] [--body T | --body-file FILE|-] [--label L]... \
                       [--repo OWNER/NAME] [--draft] [--apply] [--format text|json]
coderadar issue create [--title T] [--body T | --body-file FILE|-] [--label L]... \
                       [--repo OWNER/NAME] [--allow-duplicate] [--apply] [--format text|json]
```

Without `--apply` they print what would be filed and send nothing. `--apply`
publishes under the user's name, so use it only when they asked for that. It
needs `[github] allow_create = true` in `.coderadar.toml` (the user's choice:
do not add it unasked) and, for a pull request, a branch that is already
pushed. Refusals: `GitHubWriteDisabled`, `BranchNotPushed`, `AlreadyExists` (an
open issue has this title), `GitHubUnavailable` (no `gh`), `GitHubError`,
`GitHubTimeout` (nothing was posted). After `FilingUnconfirmed` it may have
been posted: look on GitHub before trying again.

The Markdown also pipes into any forge CLI:

```bash
# PR body from the semantic brief, then local policy gate before push
coderadar pr brief --base origin/main --format md | gh pr create --fill-first --body-file -
coderadar pr check --base origin/main --strict

# File a symbol-anchored bug report
coderadar issue draft --at src/lsp.rs:214 --format md | gh issue create --title "LSP timeout on cold start" --body-file -

# GitLab equivalents
coderadar pr brief --base origin/main --format md | glab mr create --description "$(cat -)"
```

### Local process

```bash
coderadar shell
coderadar visualize hierarchy|dependencies|call-graph [ARGS]... [-o FILE] \
                    [--format mermaid|graphviz|dot]   # default: mermaid
coderadar mcp serve [--path DIR]
coderadar git blame FILE [--repo DIR]
coderadar git is-clean [REPO]
coderadar git diff [REPO] [--old OID] [--new OID]
coderadar docs [NAME]
coderadar skills list|show NAME|install [--dest DIR]... [--project] [--skill NAME]... [--force]
```

`coderadar --help` lists the full surface; `coderadar <command> --help`
gives the exact flags for one command. `coderadar docs query-language`
prints the full query language and every selectable field (also the MCP
resource `docs://query-language`).

## Removed in 0.13 (do not use)

The pre-0.13 aliases `analyze`, `rebuild`, `update`, `stats`, bare `blame`,
`git-clean`, and `git-diff` no longer exist, along with the traverse flag
aliases `--edges`/`--depth` and direction aliases `in`/`out`. Use the
canonical commands and flags above.

## Notes

- Entity ids are root-relative (`a.py::alpha`); the walk root sets the prefix.
- MCP `coderadar_set_project` has no separate CLI command: use `-C/--project`
  (`coderadar -C ../other status`). One process serves one root.
- Keep using normal file tools for raw reads; use the graph for structure.
- Runtime state lives in the disposable `.coderadar/cache/graph.bin` projection
  cache; history and bytes are read from `.git` through gix. Annotation commands
  and `open-items` require `[okfgraph] enabled = true` and a live
  `okf --db-path <db> serve` owner; without one they return `OKF_UNAVAILABLE`.
- Migrate annotations from a previous v0.16 install with
  `coderadar migrate annotations --export annotations.json --okfgraph <db>`
  after exporting JSON in the old install; legacy SQLite stores are never opened.
- `migrate-to-commit-time` is retained as an explicit unavailable refusal: the
  commit-time ledger was removed and Git owns history now.
- History reads are CLI-first-class: `as-of` for names at T and
  `changes-between` for what changed between two instants.

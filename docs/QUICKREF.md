# CodeRadar Quick Reference

> v0.19.0 · Full design: `ARCHITECTURE.md` · Agent skills:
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
okf --db-path okfgraph.db serve          # single-writer owner (OKFgraph 0.20.0)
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
| History at T / commit | `coderadar as-of T [--valid]`, `--at SHA` | `coderadar_as_of` | `g.as_of(t, valid=True)` / `g.as_of("", at=sha)` |
| What changed T1→T2 | `coderadar changes-between --t1 T1 --t2 T2 [--valid]` | `coderadar_changes_between` | `ops.changes_between(t1, t2, valid=True)` |
| Versions of a file | `coderadar history FILE` | `coderadar_history_of` (Rust helper) | `g.history_of("…")` |
| Branches | — (MCP helper) | `coderadar_branches` | `ops.branches()` |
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
`store-repair`, `rebuild-store`, `backfill-*`) were removed in 0.17.

## Optional LSP

`coderadar lsp status` never spawns a server: it probes binaries on `PATH` and
prints human-readable availability with install hints under missing servers
(`--format json` for the full payload), `active_servers`, `last_error`, and
for clangd the resolved `compile_database` path/source or warning plus the
CMake/Meson hint. `coderadar lsp doctor` also probes versions. `lsp definition`
and `lsp override` accept config keys, aliases (`py`, `rs`, `ts`, `tsx`, `js`,
`jsx`, `c++`, `cxx`) or infer the language from the file extension when the
language is blank; override rows use the row's `file` extension when
`language` is omitted. Built-in server defaults cover Python, TypeScript/JS,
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
| AttributeError / unknown command for old names | removed in 0.13 (CLI aliases) or 0.17 (store-era operations) — use `reindex`, `update-file`, `status`, `as-of`, `history` |

## Version notes

+0.0.1 per feature (`pyproject` + workspace `Cargo.toml`, one bump commit).
Specs, tests, dep patches: no bump. Current: **0.19.0**. OKFgraph bridge target:
**0.20.0** (schema v12). Embedding runtime: `embroider 0.17.1` +
`ort 2.0.0-rc.13`. Git backend: `gix`. Cache codec: `postcard` + BLAKE3
fingerprint. `../CHANGELOG.md` is the per-version record.

0.19.0 adds per-root `Engine` instances with published `Generation` snapshots
and per-canonical-root write permits (typed `Project` cutover), plus the
`watcher` feature route and `ProjectLifecycle` probe/quiesce/close seam;
managed watchers, provenance retry ownership and leased transports remain M4.

# CodeRadar Quick Reference

> v0.16.0 · Full design: `ARCHITECTURE.md` · Agent skills:
> `coderadar/skills/coderadar-{mcp,cli}/SKILL.md` (bundled; install with
> `coderadar skills install`) · Query language:
> `coderadar docs query-language` (generated — read it, don't guess fields).

## Setup

```powershell
uv sync --extra gpu          # full dev env (CPU-only: plain `uv sync`)
uv run maturin develop       # rebuild the installed Rust facade (coderadar._native)
coderadar init               # write starter .coderadar.toml
coderadar reindex            # index / refresh (incremental by default)
coderadar status             # graph + store health
coderadar skills install     # copy bundled skills into agent dirs
```

Multi-project: **one server + `coderadar_set_project`** (or `coderadar -C DIR …`).
Never run two servers on one store — the second gets `DB_LOCKED`.

## Everyday operations (CLI · MCP · Python)

| Task | CLI | MCP | Python |
|---|---|---|---|
| Build history | `coderadar ingest-history --repo R --store S` | — (write) | `ops.ingest_history(R, store_path=S)` |
| Backfill a prefix | `coderadar ingest-history … --from A --to B` | — (write) | `ops.ingest_history(…, to_sha=B)` |
| Is the store whole? | `coderadar ingest-status` | `coderadar_ingest_status` | `ops.ingest_status()` |
| Find symbol | `coderadar search foo` | `coderadar_search` | `g.search("foo")` |
| Keyword search | — (API-only) | — | `g.search_symbols("token", top_k=10)` |
| Who calls X | `coderadar callers pkg.mod.fn` | `coderadar_callers` | `g.callers("…")` |
| Callees of X | `coderadar callees …` | `coderadar_callees` | `g.callees("…")` |
| Walk graph | `coderadar traverse ID --max-depth 3` | `coderadar_traverse` | `g.traverse(…)` |
| Impact of change | `coderadar affected FILE` | `coderadar_affected` | `g.affected("…")` |
| Resolve import/route | `coderadar resolve "a.b.c"` | `coderadar_resolve` | `g.resolve("…")` |
| Structured query | `coderadar query "functions where …"` | `coderadar_query` | `g.query("…")` |
| Smells / dead code | `coderadar get-smells`, `dead-code` | `coderadar_get_smells`, `…_dead_code` | `g.get_smells()` |
| History read | `coderadar as-of T --valid` | `coderadar_as_of` | `snap = g.as_of(t, branch="main"); snap.read_bytes(id)` |
| Read at a commit | `coderadar as-of --at SHA` | `coderadar_as_of(at=…)` | `ops.as_of("", at=sha, valid=True)` |
| Trust that history | `coderadar verify-history` | `coderadar_verify_history` | `ops.verify_history()` |
| What changed T1→T2 | `coderadar changes-between --t1 T1 --t2 T2 --valid` | `coderadar_changes_between` | `ops.changes_between(t1, t2, valid=True)` |
| Versions of a file | `coderadar history FILE` | — | `g.history_of("…")` |
| Heal commit bodies | — (ops-only) | — | `ops.backfill_commit_messages(repo, store)` |
| Annotate / comment | `coderadar annotate ABOUT BODY` / `comment ABOUT BODY` | — | `g.annotate(…)` / `g.comment(…)` |
| Annotation versions | `coderadar annotations-on T` / `comments-on T` | `coderadar_annotations_on` / `…_comments_on` | `g.annotations_on(…)` / `g.comments_on(…)` |
| Open task items | `coderadar open-items [--scope P]` | `coderadar_open_items` | `g.open_items(scope)` |
| Notes on a hit | — (rides search results as `notes`) | — (rides search results) | `ops.search(…)` hits carry `notes` |
| Export user data | `coderadar export-annotations [--out F]` | — | `g.export_annotations(path)` / `ops.export_annotations(store_path=…)` |
| Import user data | `coderadar import-annotations F` | — | `g.import_annotations(src, on_conflict=…)` |
| Rebuild store | `coderadar rebuild-store` | — | `ops.rebuild(repo, store_path=…)` (fresh process) |
| List branches | — (API-only) | — | `ops.branches()` |
| Edit code | `coderadar replace-body … [--apply]` | `coderadar_replace_body` | plan → apply |
| Archive old blobs | — (API-only) | — | `g.archive() # cutoff or archive_after_days` |
| Refresh one file | `coderadar update-file F` | `coderadar_update_file` | `g.update_file("…")` |

Mutations are **dry-run unless applied**; the written file must parse or the
run fails loudly. Old CLI and Python spellings were removed in 0.13.

## Query language (essentials)

```
functions where name contains "embed" select name, file_path order by name limit 20
classes select name, count(functions) as n group by file_path order by n desc
```

Entities: `modules classes functions methods constants entities`.
Ops: `== != < <= > >= contains matches starts_with ends_with in`, `and/or/not`.
Unknown fields are rejected — the reference lists every field.

## Config (`.coderadar.toml`)

```toml
[database]
path = ".coderadar/store/coderadar.db"
store_source_blobs = true     # kill-switch: false (DR-30)
# blob_exclude = ["**/secrets/**"]

[retention]
# archive_after_days = 30     # unset = keep hot; archive() only, never auto

[embedding]
model = "BAAI/bge-small-en-v1.5"   # whole process must agree; dimension = 384

[mutation]
default_dry_run = true
```

`reindex` names any key it could not use — a silent setting is a bug, report it.

## Troubleshooting

| Symptom | Cause → fix |
|---|---|
| `DB_LOCKED` | two holders on one store → kill the other `okf-mcp`/`coderadar` process |
| Stale results after config edit | excludes changed → `reindex` forces a full walk (by design, DR-31) |
| `ContentUnavailable` naming a digest | fact kept, blob file lost → restore from backup (hot+cold) |
| `… concepts_fts … rebuild_fts` | FTS table missing/tampered → `store-repair`, then reindex |
| `TemporalUnsupported` on callers-at-T | decided NO-GO (§3.3) — restructure the question to live graph + `as_of` names/bytes |
| `InvalidRequest: stored graph` | keyword search needs a served (stored) graph → `reindex` first |
| AttributeError on a removed name | use the canonical op; CLI + Python removals landed in 0.13 |
| `[diag] v2 concept flush failed: OverlappingConcept … AlreadyRecorded` | the store's open rows use the pre-0.22 sentinel (`9999-12-31T00:00:00.000000Z`); reads work, writes refuse → rebuild or migrate the store (`docs/store-and-retention.md`) |

## Version notes

+0.0.1 per feature (`pyproject` + workspace `Cargo.toml`, one bump commit).
Specs, tests, dep patches: no bump. Current: **0.16.0**, `macrame-db` 0.22.0,
store schema v29. `../CHANGELOG.md` is the per-version record.

`verify-history` reports coverage for the generations a store actually wrote
bytes for. On a store indexed before 0.14 that number is low and correct —
historical generations hold concepts, not content. See ARCHITECTURE §14.1.

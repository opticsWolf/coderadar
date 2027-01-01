# CodeRadar as a Rust library (0.20.6)

`coderadar` is usable as a plain Rust crate (`coderadar::api`) without pyo3 or
ONNX Runtime in the dependency tree.

## Feature flags

| Feature (crate `coderadar`) | Enables | Default |
|---|---|---|
| `python` | pyo3 extension module (`_native`) and the Python-facing bindings; depends on `core_indexer/python` | yes |
| `embed` | in-process ONNX embeddings via `embroider` / `ort` | yes |
| `cli` | the `coderadar` CLI binary (`clap`) | yes |
| `mcp` | the MCP stdio server (`coderadar mcp serve`) | yes |
| `watcher` | forwards `core_indexer/watcher` (notify primitives); managed per-engine watchers arrive in Weave milestone M4 | no |

The default build keeps today's product: the four original features on. A
plugin such as Craie builds the library without Python or the CLI:

```bash
cargo build -p coderadar --no-default-features --features embed
```

The `watcher` route lets a service build opt into the notify primitives while
staying pyo3-free:

```bash
cargo build -p coderadar --no-default-features --features embed,watcher
```

Neither build links pyo3. Managed watcher ownership, provenance retry
destinations and leased transports are deferred to milestone M4; 0.19 exposes
the `watcher` feature and lifecycle seam they will bind to.

`core_indexer` exposes the lower-level engine features:
`default = ["watcher", "python"]`, `python`, `watcher`, `embed`,
`dynamic-ort` (`embed` plus dynamic ONNX Runtime loading).

When `embed` is off, pyo3 is not linked and in-process model loading returns
`MissingDependency`; the HTTP embedding lane below still works.

## Library API

```rust
use coderadar::api::{Project, ProjectConfig, SearchParams, UpdateFileParams};

let project = Project::open("/path/to/repo", ProjectConfig::default())?;
let hits = project.search(SearchParams {
    query: "authenticate".into(),
    ..Default::default()
})?;
let report = project.update_file(UpdateFileParams {
    file_path: "src/auth.py".into(),
    content: Some(new_source),
    session_id: Some("silk-conversation-id".into()),
})?;
# Ok::<(), String>(())
```

`ProjectConfig` has:

- `config_file: Option<PathBuf>` — activate this TOML instead of
  `<root>/.coderadar.toml` (relative paths resolve against the root). Owned
  engines honor the override consistently for graph build, cache fingerprint
  and mutations; changing it invalidates that root's cache.
- `ensure_index: bool` — build or refresh the disposable index during open
  (default `true`).

Every parameter and row type derives `serde::Serialize` and
`serde::Deserialize`. Rows (`coderadar::api::Row`) wrap the same JSON values
the CLI, MCP and Python front ends emit, preserving key order and
`schema_version`.

### Operations

The 33 shared operations are methods on `Project` (with typed parameter
structs, defaults matching the MCP catalogue):

`explore`, `node`, `search`, `affected`, `resolve`, `query`,
`search_similar`, `search_hybrid`, `compute_embeddings`, `module_children`,
`callers`, `callees`, `diagnose`, `as_of`, `changes_between`, `annotations_on`,
`comments_on`, `annotation_history`, `comment_history`, `open_items`,
`traverse`, `get_smells`, `dead_code`, `find_clones`, `find_scaffolding`,
`replace_body`, `update_signature`, `rename`, `create_entity`, `reindex`,
`update_file`, `set_project`, `status`.

Plus the two Rust structural reports: `cycles` and `coupling`.

Git reads and writes are also typed `Project` methods (all 100% pure `gix`):

- Reads: `head`, `is_clean`, `blame`, `diff`, `branches`, `history_of`.
- Diagnostics and state: `git_status` (branch/OID, dirty paths, marks/checkpoint
  counts, `allow_write`), `git_sync_state` (HEAD observation + cache
  invalidation, persisted in `.coderadar/git_state.json`).
- Writes: `git_init`, `git_branch_create`/`git_branch_rename`/`git_branch_delete`,
  `git_tags`/`git_tag_create`/`git_tag_delete`,
  `git_marks`/`git_mark_create`/`git_mark_resolve`/`git_mark_delete`,
  `git_checkpoints`/`git_checkpoint_create`/`git_checkpoint_delete`/`git_checkpoint_prune`/`git_checkpoint_restore`,
  `git_commit`, `git_switch` (strict by default, optional `keep_dirty`,
  `create` and `start_point`),
  `git_merge`, `git_reset_soft`, `git_reset_hard`, `git_clean`,
  `git_cherry_pick`, `git_revert`, `git_rebase` (with optional `flatten`),
  `git_stashes`/`git_stash_push`/`git_stash_apply`/`git_stash_pop`/`git_stash_drop`.

Writes honor `[git].allow_write` (default `false`) from the `.coderadar.toml` or
`config_file` this handle was opened with. Every write parameter
struct has `dry_run: bool`; plans work while writes are disabled, and refusals
start with `GitWriteDisabled:`, `DirtyWorktree:`, `MergeConflict:`,
`MergeInProgress:`, `RebaseInProgress:`, `CherryPickInProgress:`,
`RevertInProgress:`, `ProtectedRef:` or `InvalidRequest:`. `git_switch` moves
`HEAD` only for equal trees (leaving files, timestamps and the index file
alone), otherwise touches only paths that differ and their index entries,
preserves staged changes elsewhere with `keep_dirty`, and writes no backup ref.
Other HEAD-moving writes record a `refs/coderadar/backup/<millis>` safety ref
and keep the newest 50. Checkpoints are shadow commits under
`refs/coderadar/checkpoints/<id>` and marks are refs under
`refs/coderadar/marks/<name>`, so neither is visible to ordinary `git branch`
or `git tag`. Branch names starting with `-` are refused, a branch checked out
in another worktree is refused with `ProtectedRef:` naming that worktree's
folder, and unfinished merge/rebase/cherry-pick/revert states are refused by
writes that would disturb them. `git_checkpoint_restore` auto-creates a recovery checkpoint,
restores worktree and index without moving `HEAD`, and returns that recovery
ref. `git_reset_hard` also creates a mandatory pre-reset checkpoint including
tracked ignored files. Stashes live under `refs/coderadar/stashes/<id>` with
metadata in `.coderadar/git_stashes.json`. Conflict-capable operations
(`cherry-pick`, `revert`, `rebase`, stash `apply`/`pop`) preflight in an
in-memory object overlay and abort with `MergeConflict:` (rebase names the
offending commit OID) without writing objects, index, worktree or `HEAD`.

### Issue & PR intelligence (offline)

Workflow methods on `Project` return typed structs or JSON rows with
`schema_version = 1` and deterministic ordering. They are read-only, offline
and forge-agnostic — no GitHub/GitLab tokens or network clients. Filing on
GitHub is separate, [below](#filing-on-github).

| Typed arguments | Typed result | Row / render methods |
|---|---|---|
| `PrBriefParams` (`PrBriefOptions`) | `pr_brief_typed(...)` → `PrBrief` | `pr_brief(params)` → `Row`; `pr_brief_markdown(params)` → `String` |
| `PrCheckParams` (`PrCheckOptions`) | `pr_check_typed(params)` → `PrCheckReport` | `pr_check(params)` → `Row`; `pr_check_text(params)` → `String` |
| `IssueDraftParams` (`IssueDraftOptions`) | `issue_draft_typed(params)` → `IssueDraft` | `issue_draft(params)` → `Row`; `issue_draft_markdown(params)` → `String` |
| `IssueFromDiffParams` (`IssueFromDiffOptions`) | `issue_from_diff_typed(params)` → `IssueFromDiffReport` | `issue_from_diff(params)` → `Row`; `issue_from_diff_markdown(params)` → `String` |

Options default to `base = main/master` (or the checked-out/first branch),
`head = HEAD`, `worktree = false`; `pr brief` caps sorted collections with
`max_items = 200`, `reviewer_limit = 3`, `history_limit = 10`. `issue draft`
accepts `symbols`, `at` (`file:line[:col]`), `paths`, `trace` or `compact`
and defaults to `depth = 2`, `history_limit = 10`, `owner_limit = 3`,
`max_callers = max_callees = max_targets = 50`. `pr check` reads `[pr.check]`
from the activated config (`max_new_unresolved = 0`,
`allow_public_breaks = false`, `blast_radius_warn_threshold = 5.0`,
`forbid_new_cycles = true`, `mode = "warn" | "fail"`); `strict = true` makes
warnings fail. `issue from-diff` defaults to `max_drafts = 50` and includes the
full `check` report plus one draft per finding.

```rust
use coderadar::api::{
    Project, ProjectConfig, PrBriefParams, PrCheckParams, IssueDraftParams,
};

let project = Project::open("/path/to/repo", ProjectConfig::default())?;
let brief = project.pr_brief_typed(PrBriefParams {
    base: Some("origin/main".into()),
    ..Default::default()
})?;
let row = project.pr_brief(PrBriefParams {
    base: Some("origin/main".into()),
    ..Default::default()
})?;
let markdown = project.pr_brief_markdown(PrBriefParams::default())?;

let check = project.pr_check_typed(PrCheckParams::default())?;
assert!(matches!(check.status.as_str(), "pass" | "warn" | "fail"));
let strict = project.pr_check(PrCheckParams { strict: true, ..Default::default() })?;

let draft = project.issue_draft_typed(IssueDraftParams {
    symbols: vec!["src/auth.py::validate_user".into()],
    compact: true,
    ..Default::default()
})?;
let _ = (brief.schema_version, row, markdown, strict, draft.title);
# Ok::<(), String>(())
```

#### Filing on GitHub

`issue_create` and `pr_create` file those outputs through the user's `gh` CLI
and return a `FilingReport` (`repo`, `title`, `body`, `created`, `url`,
`warnings`, …). `dry_run` defaults to `true` and never contacts GitHub; real
filing needs `[github].allow_create` in the project's settings and, for a pull
request, a branch that is already pushed. Refusals start with
`GitHubWriteDisabled:`, `BranchNotPushed:`, `AlreadyExists:`,
`GitHubUnavailable:` or `GitHubError:`.

A `gh` call that takes longer than `[github].timeout_secs` (60 by default) is
stopped. The error is `GitHubTimeout:` when nothing was posted, and
`FilingUnconfirmed:` when `gh` was already creating the issue or pull request:
GitHub may have it, so check before trying again. To cancel a filing yourself,
use `create_issue_cancellable` or `create_pr_cancellable` in
`core_indexer::workflow`; they take a check that `gh` is stopped by, and add
the error `Cancelled:`.

```rust
use coderadar::api::{IssueCreateParams, IssueDraftParams, Project, ProjectConfig};

let project = Project::open("/path/to/repo", ProjectConfig::default())?;
let report = project.issue_create_typed(IssueCreateParams {
    draft: IssueDraftParams {
        symbols: vec!["src/auth.py::validate_user".into()],
        ..Default::default()
    },
    title: Some("Expired tokens pass validation".into()),
    labels: vec!["bug".into()],
    dry_run: false,
    ..Default::default()
})?;
println!("{:?}", report.url);
# Ok::<(), String>(())
```

#### Results

`pr_check` findings carry `file`, `line`, `col`, `entity_id`, `rule`, `severity`
and `related_ids`; `issue_draft` never fabricates missing symbols (`NotFound:`)
and reports explicit `truncated` / `truncation` metadata. `core_indexer::api`
exposes the same workflow functions for callers that do not use `Project`.
See `docs/CI.md` for gate/sticky-comment recipes and `docs/QUICKREF.md` for
CLI syntax.

`Project::open` returns a handle that owns a per-project engine. Opening the
same canonical root again with a matching effective configuration reuses the
resident engine (including Windows `\\?\` and case aliases); a different
effective configuration gets its own engine while still sharing that root's
write permit. Git writes and the PR/issue workflows use the settings the handle
was opened with, so opening another project never changes them; reopen the
project to pick up an edited config. `set_project` swaps this handle's target atomically: in-flight
operations keep their original target and generation, and a failed switch
leaves the current target untouched. The CLI, MCP server and Python bindings
are thin layers over this API and use an attached handle bound to the process
default adapter.

### Mutations, session id and dry run

Mutation parameter structs carry `dry_run` (where the operation supports a
plan) and `session_id: Option<String>`. A supplied `session_id` is written to
every provenance event in the OKFgraph `provenance_record_edit` batch (Silk
passes its conversation id); `None` keeps the process/session default.

### Concurrency

`Project` is `Send + Sync`. It can be shared across threads (for example in an
`Arc`). Each read captures one published generation under a short publication
lock and then runs without holding it, so reads on different roots run
concurrently and a read on a root being reindexed keeps serving the old
generation until the new one publishes. Writers for one canonical root —
reindex, `update_file`, mutations, embeddings and attached front-end writes —
serialize behind that root's write permit. Reindex builds its graph privately
and publishes once; a failed open or rebuild keeps the previous publication.

One exclusion applies to semantic search: a shared local embedding model
still takes turns behind its inference mutex, so concurrent semantic searches
using the same local model may serialize. Graph reads (navigation, query,
traversal, history, analysis) remain independent; Craie should use the
HTTP embedding lane, or separate model sessions, for concurrent semantic
reads.

### Lifecycle seam

`coderadar::lifecycle::ProjectLifecycle` is the narrow service-facing handle
outside `coderadar::api` for services such as Craie: `attach(&project)`,
`probe_writer()` (non-blocking `Idle`/`Busy`/`Closed`), `quiesce()` and
`close()`. In 0.19 `close` drains the root writer permit; managed watcher,
provenance and LSP teardown join this seam with the M4 registry. `Project`'s
`Drop` remains a best-effort fallback for ordinary library handles.

## External embeddings over HTTP

Configure an OpenAI-compatible `/v1/embeddings` endpoint instead of loading an
in-process model:

```toml
[embedding]
model = "google/embeddinggemma-2"
dimension = 512
endpoint_url = "http://127.0.0.1:8080"   # or .../v1 or .../v1/embeddings
# api_key_env = "SILK_ONNX_TOKEN"        # optional bearer token env var
timeout_ms = 120000
```

When `endpoint_url` is set, CodeRadar POSTs `{model, input, task, dimensions}`
to `<base>/v1/embeddings` (`task` is `Document` or `Query`), sorts response
rows by `index`, checks the configured vector width, and returns the vectors.
This lane uses `reqwest` and works with or without the `embed` feature. A
missing `api_key_env` variable or an unreachable/refusing server is reported
as `MissingDependency` / `EngineError` rather than silently falling back.

# JSON output schemas (schema_version 1)

CodeRadar's script-facing reads emit JSON. Since **0.17.1** every report row
carries a `"schema_version": 1` field, and the `diagnose` result object carries
it at top level. The version is a **row field**, not an envelope: list-returning
commands still print a JSON array so existing 0.17.0 consumers keep working,
and consumers can check the version per row (or on the first row) to detect a
future schema move instead of silently filtering zero rows.

- `--format json` is accepted by the CLI commands below.
- MCP tools return the same rows (serialized as text JSON) as their CLI
  counterparts.
- The shared Python `ops`/`CodeGraph` surface returns the same dicts for the
  commands it exposes; `cycles` and `coupling` are Rust CLI/MCP-only in 0.17.1.
- Unknown/extra fields may be added in a future schema version; consumers must
  check `schema_version` before relying on the exact key set.

## Scope

| Command / MCP tool | Shape | Version location |
|---|---|---|
| `callers`, `coderadar_callers` | array of entity rows | `schema_version` on each row |
| `callees`, `coderadar_callees` | array of entity rows | `schema_version` on each row |
| `query`, `coderadar_query` | array of query rows | `schema_version` on each row |
| `get-smells`, `coderadar_get_smells` | array of smell findings | `schema_version` on each row |
| `dead-code`, `coderadar_dead_code` | array of dead-code findings | `schema_version` on each row |
| `find-clones`, `coderadar_find_clones` | array of clone groups | `schema_version` on each row |
| `find-scaffolding`, `coderadar_find_scaffolding` | array of scaffold findings | `schema_version` on each row |
| `diagnose`, `coderadar_diagnose` | object | top-level `schema_version` |
| `cycles`, `coderadar_cycles` (Rust only) | array of cycle rows | `schema_version` on each row |
| `coupling`, `coderadar_coupling` (Rust only) | array of coupling rows | `schema_version` on each row |
| `pr brief`, `coderadar_pr_brief` | one object | top-level `schema_version` |
| `pr check`, `coderadar_pr_check` | one object | top-level `schema_version` |
| `issue draft`, `coderadar_issue_draft` | one object | top-level `schema_version` |
| `issue from-diff` | one object | top-level `schema_version` |
| `pr create`, `coderadar_pr_create`, `issue create`, `coderadar_issue_create` (Rust only) | one object | top-level `schema_version` |

Other commands (`status`, `node`, `search`, `explore`, `reindex`, mutations,
history, annotations) are not covered by this version stamp yet; their shapes
are documented by their renderers and tests.

## `get-smells` / `coderadar_get_smells`

One row per finding:

| Field | Type | Notes |
|---|---|---|
| `rule_id` | string | Rule vocabulary below |
| `entity_id` | string | `path/to/file.ext::Qualified.name` or `path/to/file.ext::Type` |
| `severity` | string | `Info`, `Medium`, `High`, or `Critical` |
| `message` | string | Human-readable finding; cross-file class findings append `across N files` |
| `entity_name` | string | Present when the entity resolves |
| `signals` | object of numbers | Rule-specific metrics; keys are **case-sensitive** (`WMC`, `CBO`, `LOC`, ...) |
| `schema_version` | integer | `1` |

Rule ids: `god-class`, `brain-method`, `long-method`, `long-parameter-list`,
`deep-nesting`, `data-class`, `high-cyclomatic-complexity`,
`excessive-returns`, `too-many-fields`, `dead-code`, `dead-branch`,
`intra-dead-statements`.

Signal keys by rule:

| Rule | Signals |
|---|---|
| `god-class` | `WMC`, `CBO`, `type_methods`, `type_files` |
| `brain-method` | `max_method_cyclomatic`, `WMC`, `type_methods`, `type_files` |
| `long-method` | `LOC`, `cyclomatic` |
| `long-parameter-list` | `param_count`, `total_param_count` |
| `deep-nesting` | `nesting_depth` |
| `data-class` | `field_count`, `WMC` |
| `high-cyclomatic-complexity` | `cyclomatic` |
| `excessive-returns` | `return_count` |
| `too-many-fields` | `field_count` |
| `dead-branch` | `dead_branches` |
| `dead-code`, `intra-dead-statements` | (no extra signals) |

> **Case reconciliation with the Weave `spaghetti.py` sample:** the recorded
> Weave sample used lowercase `wmc`/`cbo` in its fixture rows. CodeRadar emits
> uppercase `WMC`/`CBO`; consumers must read the uppercase keys. The sample's
> `rule_id`/`entity_id` contract is unchanged.

Since 0.17.1 class-scope rules aggregate methods by type across files: a Rust
`impl Type` block in another module contributes to the defining type's row, so
`type_methods` is the number of methods and `type_files` the number of files
that define them. `god-class` / `brain-method` emit one finding at the defining
type entity id.

`deep-nesting` counts genuine nesting only: a flat `if / else if / ...` chain
is depth 1 in every supported language.

## `dead-code` / `coderadar_dead_code`

| Field | Type | Notes |
|---|---|---|
| `entity_id` | string | Function/method id |
| `entity_name` | string | Present when the entity resolves |
| `kind` | string | Entity kind (`function`/`method`) |
| `tier` | string | `Speculative` (<0.40), `Low` (0.40–0.59), `Medium` (0.60–0.79), `High` (0.80–0.94), `Certain` (≥0.95) |
| `score` | number | 0.0–1.0 confidence |
| `removable_lines` | integer | Estimated lines removable |
| `evidence` | array of strings | Why the finding was produced; an empty array is not proof |
| `nearest_root_distance` | integer | Optional; graph distance to a root when known |
| `file` | string | Project-relative path |
| `line` | integer | Definition line |
| `schema_version` | integer | `1` |

`--min-confidence` filters on `score` (default `0.6`). Weak-surface findings
such as public methods of instantiated classes and non-std trait impl methods
are capped at `Low` (≤0.45); `Drop` and standard runtime trait impls are
production roots.

## `callers` / `callees`

Arrays of entity rows (the same fields as `node`/`search` hits) with
`schema_version` added. A row for an external/builtin id that has no entity
record is sparse: `id`, `name`, `kind`, `schema_version`. Unknown ids return
an empty array; the CLI text renderer distinguishes unknown from callerless.

## `query` / `coderadar_query`

Rows contain the selected fields (or the entity's full default field set when
no `select` is used), plus the identity fields `id`, `file_path`, `kind`,
`parent_id`, plus `schema_version`. See the bundled
`coderadar docs query-language` reference for every selectable field.

## `find-clones` / `coderadar_find_clones`

| Field | Type | Notes |
|---|---|---|
| `clone_type` | string | `type-1`, `type-2`, or `type-3` |
| `similarity` | number | 0.0–1.0 |
| `confidence_tier` | string | `Speculative`/`Low`/`Medium`/`High`/`Certain` |
| `reason` | string or null | Evidence note when present |
| `instances` | array of objects | `entity_id`, `file`, `span_start`, `span_end`, `start_line`, `start_col`, `end_line`, `end_col` |
| `schema_version` | integer | `1` |

## `find-scaffolding` / `coderadar_find_scaffolding`

| Field | Type | Notes |
|---|---|---|
| `kind` | string | `placeholder-body`, `secret`, `comment-marker`, `temp-file`, or `scan-stats` |
| `file` | string | Project-relative path (empty for the stats row) |
| `line` | integer | Line number (0 for the stats row) |
| `label` | string | Marker/category or stats summary |
| `snippet` | string | Source excerpt; secrets are redacted |
| `schema_version` | integer | `1` |

One trailing `scan-stats` row is always emitted; it has an empty `snippet`.

## `diagnose` / `coderadar_diagnose`

Result object:

| Field | Type | Notes |
|---|---|---|
| `unresolved` | array of `{id, targets}` | `targets` is a comma-separated string of unresolved callee names |
| `ambiguous_bases` | array of `{class, base, candidates}` | Ambiguous base-class resolutions |
| `ambiguous_base_count` | integer | Length of `ambiguous_bases` |
| `schema_version` | integer | `1` |

## `cycles` / `coderadar_cycles` (Rust CLI/MCP only)

Call-edge strongly connected components (iterative Kosaraju SCC) at
`--level file|function|type` (default `file`), with `--min-size` (default 2,
minimum 2) and `--format text|json`. External edges are excluded; ordering is
widest first, then lexicographic.

| Field | Type | Notes |
|---|---|---|
| `level` | string | `file`, `function`, or `type` |
| `size` | integer | Number of members in the component |
| `members` | array of strings | Sorted node ids at the requested level (file paths, function ids, or type ids) |
| `schema_version` | integer | `1` |

## `coupling` / `coderadar_coupling` (Rust CLI/MCP only)

Function and type coupling metrics. Thresholds: `--min-fanout` (default 12)
and `--min-complexity` (default 8) control which function rows appear; a
function is a hub when both thresholds are met. `--types` filters type rows by
name or id (comma-separated). `--format text|json`.

Function rows (`kind: "function"`):

| Field | Type | Notes |
|---|---|---|
| `kind` | string | `function` |
| `id` | string | Function id |
| `name` | string | Function name |
| `file` | string | Project-relative path |
| `parent_class` | string | Present for methods |
| `fan_in` | integer | Distinct in-repo callers |
| `fan_out` | integer | Distinct callees (including external ids) |
| `complexity` | integer | McCabe cyclomatic complexity |
| `line_count` | integer | Inclusive definition span |
| `is_hub` | boolean | `fan_out >= min_fanout && complexity >= min_complexity` |
| `schema_version` | integer | `1` |

Type rows (`kind: "type"`), aggregated across every file that defines the type:

| Field | Type | Notes |
|---|---|---|
| `kind` | string | `type` |
| `id` | string | Defining type entity id (or file-local fallback when unresolved) |
| `name` | string | Type name |
| `method_count` | integer | Methods/impl methods aggregated by type |
| `wmc` | integer | Sum of method cyclomatic complexity |
| `file_count` | integer | Number of files contributing methods |
| `max_method_cyclomatic` | integer | Highest single-method complexity |
| `fan_in` | integer | Sum of method fan-in |
| `fan_out` | integer | Sum of method fan-out |
| `schema_version` | integer | `1` |

## Workflow contracts (`pr brief`, `pr check`, `issue draft`, `issue from-diff`)

All four return one JSON object with top-level `schema_version: 1`,
deterministic ordering, canonical entity ids and explicit truncation metadata.
Golden fixtures live under `core_indexer/golden/`; the Rust typed structs are
the source of truth.

| Contract | Top-level fields |
|---|---|
| `pr brief` | `schema_version`, `base_ref`, `head_ref`, `base_commit`, `head_commit`, `worktree`, `summary`, `entity_delta`, `public_surface`, `blast_radius`, `graph_delta`, `reviewers`, `truncated`, `truncation` |
| `pr check` | `schema_version`, `base_ref`, `head_ref`, `base_commit`, `head_commit`, `worktree`, `strict`, `status` (`pass`/`warn`/`fail`), `summary`, `findings` |
| `issue draft` | `schema_version`, `title`, `summary`, `targets`, `call_graph`, `recent_changes`, `ownership`, `environment`, `related_files`, `policy_finding`, `truncated`, `truncation` |
| `issue from-diff` | `schema_version`, `base_ref`, `head_ref`, `base_commit`, `head_commit`, `worktree`, `status`, `findings_count`, `drafts_total`, `drafts`, `truncated`, `check` |

Each `pr check` finding carries `id`, `rule` (`new_unresolved` |
`public_api_break` | `blast_radius` | `new_cycle`), `severity` (`warn`/`fail`),
`message`, `file`, `line`, `col`, `entity_id` and `related_ids`. Reviewer and
ownership rows omit `email` unless `include_emails` is requested. Truncation
counters (`*_total`, `*_shown`, `max_items`, `max_drafts`) always travel with
the boolean `truncated` so agents can detect a bounded payload.

## Contract tests

`tests/test_json_schema_contract.py` ports the Weave `spaghetti.py` recorded
smell rows and schema-drift samples: the real `get-smells` rows must validate
(the `rule_id`/`entity_id` contract, with uppercase `WMC`/`CBO` signals), and
foreign-schema payloads must be rejected by the same validator. Rust unit tests
cover `cycles`/`coupling` row shapes and `schema_version`.

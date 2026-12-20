# CodeRadar as a Rust library (0.18.0)

`coderadar` is usable as a plain Rust crate (`coderadar::api`) without pyo3 or
ONNX Runtime in the dependency tree.

## Feature flags

| Feature (crate `coderadar`) | Enables | Default |
|---|---|---|
| `python` | pyo3 extension module (`_native`) and the Python-facing bindings; depends on `core_indexer/python` | yes |
| `embed` | in-process ONNX embeddings via `embroider` / `ort` | yes |
| `cli` | the `coderadar` CLI binary (`clap`) | yes |
| `mcp` | the MCP stdio server (`coderadar mcp serve`) | yes |

The default build keeps today's product: all four features on. A plugin such
as Reticule builds the library without Python or the CLI:

```bash
cargo build -p coderadar --no-default-features --features embed
```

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
  `<root>/.coderadar.toml` (relative paths resolve against the root).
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

`set_project` switches the process engine (and the handle) to another root;
`Project::open` returns a handle for a root. The CLI, MCP server and Python
bindings are thin layers over this API.

### Mutations, session id and dry run

Mutation parameter structs carry `dry_run` (where the operation supports a
plan) and `session_id: Option<String>`. A supplied `session_id` is written to
every provenance event in the OKFgraph `provenance_record_edit` batch (Silk
passes its conversation id); `None` keeps the process/session default.

### Concurrency

`Project` is `Send + Sync`. It can be shared across threads (for example in an
`Arc`): reads take the shared gate and run concurrently; mutations and
reindexes take a per-project mutex keyed by the canonical root, so writes to
one project are serialized while other reads keep running.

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

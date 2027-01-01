//! Pure-Rust façade over the engine for the ported Rust application.
//!
//! The PyO3 bindings in `lib.rs` build Python dictionaries. This module
//! exposes the same reads as `serde_json::Value` so `rust/coderadar` can link
//! the engine as an rlib without a Python interpreter in the middle (M-FFI:
//! no function round-trips through Python).

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use serde_json::{json, Map, Value};

use crate::graph::CodeGraph;
use crate::query::exec::{execute_query, QueryValue};
use crate::query::grammar::parse_query;
use crate::types::{Function, ProjectedGraph};

/// Load a project's projection from Git/worktree + the disposable cache.
///
/// Phase 3 removed Macrame cold start. `root` names the project directory;
/// `_db_path` is retained only for call-site compatibility (a legacy
/// `.coderadar/store/coderadar.db` is never opened by the runtime).
pub fn load_projection(_db_path: &str, root: Option<&str>) -> Result<Arc<ProjectedGraph>, String> {
    let root = root.ok_or_else(|| {
        "InvalidRequest: load_projection needs a project root (Git/cache rebuild)".to_string()
    })?;
    let root_path = Path::new(root);
    let config = crate::active_config();
    crate::config_activation::activate_root(root_path).ok();
    let projection = crate::git_graph::projection_for_worktree(root_path)?.graph;
    let graph = CodeGraph::new((*crate::active_config()).clone());
    graph.commit_projection((*projection).clone());
    *crate::INDEXED_ROOT.write() =
        Some(std::fs::canonicalize(root_path).unwrap_or_else(|_| root_path.to_path_buf()));
    let snapshot = graph.snapshot();
    *crate::GLOBAL_GRAPH.write() = Some(graph);
    let _ = config;
    Ok(snapshot)
}

/// Clone the live engine projection, if a graph is loaded.
///
/// Engine mutations commit a new `Arc`, so readers that cache the `Arc`
/// returned by `load_projection` can go stale. Callers such as the Rust app's
/// `state::projection` use this to see the same graph the engine just wrote.
pub fn live_snapshot() -> Option<Arc<ProjectedGraph>> {
    let guard = crate::GLOBAL_GRAPH.read();
    guard.as_ref().map(|graph| graph.snapshot())
}

fn insert(map: &mut Map<String, Value>, key: &str, value: impl Into<Value>) {
    map.insert(key.to_string(), value.into());
}

/// Version of the JSON row contract emitted by report commands.
pub const JSON_SCHEMA_VERSION: u32 = 1;

/// Stamp one report row with the schema version.
fn stamp_row(map: &mut Map<String, Value>) {
    insert(map, "schema_version", JSON_SCHEMA_VERSION);
}

/// Activate `<root>/.coderadar.toml` for the rest of this process.
///
/// The Rust CLI and MCP call this before any graph work. A missing or broken
/// file applies defaults and is reported in the returned JSON instead of
/// failing startup.
pub fn activate_config(root: &str) -> Value {
    match crate::config_activation::activate_root(Path::new(root)) {
        Ok(value) => value,
        Err(error) => json!({
            "applied": {},
            "ignored": [],
            "config_present": true,
            "config_error": error,
        }),
    }
}

/// The configuration currently in force, as JSON.
pub fn active_config_json() -> Value {
    crate::config_activation::active_json()
}

/// The process-wide active configuration Arc (default adapter reads).
pub fn active_config_arc() -> Arc<crate::graph::GraphConfig> {
    crate::active_config()
}

/// Run `operation` with an explicit configuration instead of the process-wide
/// one, e.g. so Git writes follow one project's `[git].allow_write`. Covers
/// configuration read on the calling thread, not on threads it spawns.
pub fn with_config<T>(config: Arc<crate::graph::GraphConfig>, operation: impl FnOnce() -> T) -> T {
    crate::with_scoped_config(config, operation)
}

/// Legacy global graph revision and indexed-at timestamp.
pub fn global_generation_meta() -> (Option<i64>, f64) {
    let revision = *crate::LEDGER_REVISION.read();
    let indexed_at = crate::GLOBAL_GRAPH
        .read()
        .as_ref()
        .map(|graph| graph.indexed_at())
        .unwrap_or(0.0);
    (revision, indexed_at)
}

/// Configured LSP surface (no server is started).
pub fn lsp_status() -> Value {
    crate::lsp::status()
}

/// Parse `coderadar-rs lsp ...` arguments in the engine.
pub fn lsp_cli(args: &[String], workspace: &str) -> Result<Value, String> {
    crate::lsp::cli(args, Path::new(workspace))
}

/// Parse MCP definition-tool arguments in the engine.
pub fn lsp_definition_args(workspace: &str, args: &Value) -> Result<Value, String> {
    // `state::root()` can carry Windows verbatim prefixes; LSP URIs must
    // receive the normal drive spelling.
    let root = crate::fs::strip_verbatim_prefix(PathBuf::from(workspace));
    crate::lsp::definition_args(&root, args)
}

/// Apply `[resolution.lsp].override_threshold` to graph-edge rows.
///
/// # Errors
/// Returns `InvalidRequest` for a non-array input, or the LSP server error
/// when a low-confidence row is checked.
pub fn lsp_override_edges(workspace: &str, edges: &Value) -> Result<Value, String> {
    let root = crate::fs::strip_verbatim_prefix(PathBuf::from(workspace));
    crate::lsp::override_edges(&root, edges)
}

/// Ask the configured LSP server for a definition.
///
/// # Errors
/// Returns an explicit message for spawn/protocol/server failures.
pub fn lsp_definition(
    language: &str,
    workspace: &str,
    path: &str,
    line: u32,
    column: u32,
) -> Result<Option<Value>, String> {
    crate::lsp::definition(
        language,
        Path::new(workspace),
        Path::new(path),
        line,
        column,
    )
}

/// Parse the CLI `context` arguments in the engine.
pub fn graphrag_cli(args: &[String]) -> Result<Value, String> {
    crate::agent::cli(args)
}

/// Parse the MCP `coderadar_context` arguments in the engine.
pub fn graphrag_mcp(args: &Value) -> Result<Value, String> {
    crate::agent::mcp(args)
}

/// Run the GraphRAG pipeline over the loaded projection.
///
/// # Errors
/// Returns a message when no graph is loaded or a search primitive fails.
pub fn graphrag_context(query: &str, max_tokens: usize) -> Result<Value, String> {
    crate::agent::graphrag_context(query, max_tokens)
}

/// Canonical archive cutoff from `[retention] archive_after_days`.
pub fn retention_cutoff(days: Option<i64>) -> Result<String, String> {
    crate::config_activation::retention_cutoff(days)
}

/// Active `[watch]` settings as `(debounce_ms, max_file_size_bytes)`.
pub fn watch_settings() -> (u64, u64) {
    crate::config_activation::watch_settings()
}

/// Resolve the MCP startup root from client roots, `--path` and cwd.
pub fn mcp_resolve_root(
    client_roots: &[String],
    path_flag: Option<&str>,
    cwd: Option<&str>,
    launch_cwd: Option<&str>,
) -> Value {
    let root =
        crate::mcp_runtime::resolve_root(client_roots, path_flag, cwd, launch_cwd.map(Path::new));
    root.json()
}

/// Resolve an MCP tool call's `project_path` selector.
pub fn mcp_resolve_selector(path: &str) -> Option<Value> {
    crate::mcp_runtime::resolve_selector(path).map(|root| root.json())
}

/// Remember an explicit `coderadar_set_project` choice.
pub fn mcp_record_project(launch_cwd: &str, root: &str) {
    crate::mcp_runtime::record_project(Path::new(launch_cwd), Path::new(root));
}

/// One-line startup description for a resolved root.
pub fn mcp_describe(root: &Value) -> String {
    let resolved = crate::mcp_runtime::ResolvedRoot {
        path: PathBuf::from(root.get("path").and_then(Value::as_str).unwrap_or(".")),
        source: root
            .get("source")
            .and_then(Value::as_str)
            .unwrap_or("cwd")
            .to_string(),
        marker: root
            .get("marker")
            .and_then(Value::as_str)
            .map(PathBuf::from),
    };
    resolved.describe()
}

/// The live entity as a JSON object, in the shape the Python bindings return.
pub fn entity_json(snap: &ProjectedGraph, entity_id: &str) -> Option<Value> {
    if let Some(f) = snap.functions.get(entity_id) {
        let mut d = Map::new();
        insert(&mut d, "id", f.id.clone());
        insert(&mut d, "name", f.name.clone());
        insert(&mut d, "references", f.resolved_refs.clone());
        insert(
            &mut d,
            "kind",
            match f.kind {
                crate::types::FunctionKind::Free
                | crate::types::FunctionKind::StaticMethod
                | crate::types::FunctionKind::ClassMethod => "function",
                _ => "method",
            },
        );
        if let Some((file, _)) = f.id.rsplit_once("::") {
            insert(&mut d, "file_path", file);
        }
        insert(&mut d, "parent_module", f.parent_module.clone());
        if let Some(pc) = &f.parent_class {
            insert(&mut d, "parent_id", pc.clone());
        }
        if let Some(doc) = &f.docstring {
            insert(&mut d, "docstring", doc.clone());
        }
        if let Some(ret) = &f.return_type {
            insert(&mut d, "return_type", ret.clone());
        }
        insert(&mut d, "line", f.line);
        insert(&mut d, "end_line", f.exit_line);
        insert(&mut d, "start_line", f.line);
        insert(&mut d, "decorators", f.decorators.clone());
        insert(&mut d, "is_async", f.is_async);
        insert(&mut d, "is_generator", f.is_generator);
        insert(&mut d, "span_start", f.span.start);
        insert(&mut d, "span_end", f.span.end);
        insert(&mut d, "name_span_start", f.name_span.start);
        insert(&mut d, "name_span_end", f.name_span.end);
        insert(&mut d, "has_embedding", !f.embedding.vec.is_empty());
        insert(&mut d, "embedding_hash", f.embedding.hash.clone());
        let params: Vec<String> = f
            .parameters
            .iter()
            .map(|p| {
                let mut s = p.name.clone();
                if let Some(a) = &p.annotation {
                    s.push_str(": ");
                    s.push_str(a);
                }
                if let Some(v) = &p.default_value {
                    s.push_str(" = ");
                    s.push_str(v);
                }
                s
            })
            .collect();
        let keyword = crate::convert_pure::declaration_keyword(&f.id);
        let sig = if keyword.is_empty() {
            format!("{}({})", f.name, params.join(", "))
        } else {
            format!("{} {}({})", keyword, f.name, params.join(", "))
        };
        let sig = match &f.return_type {
            Some(ret) => format!("{sig} -> {ret}"),
            None => sig,
        };
        insert(&mut d, "signature", sig);
        if let Some(m) = snap.modules.get(&f.parent_module) {
            insert(&mut d, "file_path", m.path.to_string_lossy().to_string());
        }
        return Some(Value::Object(d));
    }
    if let Some(c) = snap.classes.get(entity_id) {
        let mut d = Map::new();
        insert(&mut d, "id", c.id.clone());
        insert(&mut d, "name", c.name.clone());
        insert(&mut d, "grammar_kind", c.grammar_kind.clone());
        insert(&mut d, "name_span_start", c.name_span.start);
        insert(&mut d, "name_span_end", c.name_span.end);
        insert(&mut d, "kind", "class");
        insert(&mut d, "parent_module", c.parent_module.clone());
        if let Some((file, _)) = c.id.rsplit_once("::") {
            insert(&mut d, "file_path", file);
        }
        if let Some(pc) = &c.parent_class {
            insert(&mut d, "parent_id", pc.clone());
        }
        if let Some(doc) = &c.docstring {
            insert(&mut d, "docstring", doc.clone());
        }
        insert(&mut d, "line", c.line);
        insert(&mut d, "end_line", c.exit_line);
        insert(&mut d, "start_line", c.line);
        insert(&mut d, "decorators", c.decorators.clone());
        insert(&mut d, "span_start", c.span.start);
        insert(&mut d, "span_end", c.span.end);
        insert(
            &mut d,
            "bases",
            c.bases.iter().map(|b| b.name.clone()).collect::<Vec<_>>(),
        );
        insert(&mut d, "has_embedding", !c.embedding.vec.is_empty());
        insert(&mut d, "embedding_hash", c.embedding.hash.clone());
        if let Some(m) = snap.modules.get(&c.parent_module) {
            insert(&mut d, "file_path", m.path.to_string_lossy().to_string());
        }
        return Some(Value::Object(d));
    }
    if let Some(m) = snap.modules.get(entity_id) {
        let mut d = Map::new();
        insert(&mut d, "id", m.id.clone());
        insert(&mut d, "name", m.name.clone());
        insert(&mut d, "kind", "module");
        insert(&mut d, "file_path", m.path.to_string_lossy().to_string());
        insert(&mut d, "language", format!("{:?}", m.language));
        insert(&mut d, "parse_quality", format!("{:?}", m.parse_quality));
        insert(&mut d, "classes", m.classes.clone());
        insert(&mut d, "functions", m.functions.clone());
        insert(&mut d, "imports", m.imports.clone());
        insert(&mut d, "constants", m.constants.clone());
        insert(&mut d, "type_aliases", m.type_aliases.clone());
        insert(&mut d, "file_version", m.file_version);
        insert(&mut d, "has_embedding", !m.embedding.vec.is_empty());
        insert(&mut d, "embedding_hash", m.embedding.hash.clone());
        return Some(Value::Object(d));
    }
    if let Some(i) = snap.imports.get(entity_id) {
        let mut d = Map::new();
        insert(&mut d, "id", i.id.clone());
        insert(&mut d, "name", i.raw.clone());
        insert(&mut d, "kind", "import");
        insert(&mut d, "line", i.line);
        insert(&mut d, "start_line", i.line);
        insert(&mut d, "name_span_start", i.name_span.start);
        insert(&mut d, "name_span_end", i.name_span.end);
        insert(&mut d, "has_embedding", !i.embedding.vec.is_empty());
        insert(&mut d, "embedding_hash", i.embedding.hash.clone());
        return Some(Value::Object(d));
    }
    if let Some(k) = snap.constants.get(entity_id) {
        let mut d = Map::new();
        insert(&mut d, "id", k.id.clone());
        insert(&mut d, "name", k.name.clone());
        insert(&mut d, "kind", "constant");
        if let Some(a) = &k.annotation {
            insert(&mut d, "annotation", a.clone());
        }
        insert(&mut d, "span_start", k.span.start);
        insert(&mut d, "span_end", k.span.end);
        insert(&mut d, "has_embedding", !k.embedding.vec.is_empty());
        insert(&mut d, "embedding_hash", k.embedding.hash.clone());
        return Some(Value::Object(d));
    }
    if let Some(t) = snap.type_aliases.get(entity_id) {
        let mut d = Map::new();
        insert(&mut d, "id", t.id.clone());
        insert(&mut d, "name", t.name.clone());
        insert(&mut d, "kind", "type_alias");
        insert(&mut d, "target", t.target.clone());
        insert(&mut d, "span_start", t.span.start);
        insert(&mut d, "span_end", t.span.end);
        insert(&mut d, "has_embedding", !t.embedding.vec.is_empty());
        insert(&mut d, "embedding_hash", t.embedding.hash.clone());
        return Some(Value::Object(d));
    }
    if let Some(r) = snap.routes.get(entity_id) {
        let mut d = Map::new();
        insert(&mut d, "id", r.id.clone());
        insert(&mut d, "name", r.pattern.clone());
        insert(&mut d, "kind", "route");
        insert(&mut d, "file_path", r.file_path.clone());
        insert(&mut d, "handler", r.handler_id.clone());
        insert(&mut d, "methods", r.methods.clone());
        insert(&mut d, "framework", r.framework.clone());
        return Some(Value::Object(d));
    }
    None
}

/// Compress plan results into a token-budgeted context (GraphRAG).
///
/// `strategy` is `signatures_only`, `structural` (adds `body_skeleton`) or
/// `full`. Rows are admitted in order until the next one would exceed
/// `max_tokens`; the estimate is `max(1, chars / 4)` per row.
pub fn graphrag_build_context(
    results: &[Value],
    intent: &str,
    max_tokens: usize,
    strategy: &str,
) -> Value {
    let mut used = 0usize;
    let mut rows: Vec<Value> = Vec::new();
    let mut per_entity = Map::new();
    for result in results {
        let compressed = match strategy {
            "signatures_only" => json!({
                "name": result.get("name").cloned().unwrap_or_else(|| json!("")),
                "signature": result.get("signature").cloned().unwrap_or_else(|| json!("")),
                "docstring": result.get("docstring").cloned().unwrap_or_else(|| json!("")),
            }),
            "full" => result.clone(),
            _ => {
                let mut row = result.clone();
                if let Value::Object(ref mut map) = row {
                    let body = result.get("body").and_then(Value::as_str).unwrap_or("");
                    insert(map, "body_skeleton", skeletonize(body));
                }
                row
            }
        };
        let tokens = estimate_tokens(&compressed);
        if used + tokens > max_tokens {
            break;
        }
        used += tokens;
        let id = result
            .get("id")
            .or_else(|| result.get("entity_id"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        insert(&mut per_entity, &id, strategy);
        rows.push(compressed);
    }
    json!({
        "intent": intent,
        "rows": rows,
        "tokens_used": used,
        "strategy_per_entity": per_entity,
        "elapsed_ms": 0.0,
    })
}

/// The lines of a body that carry control flow or a definition.
fn skeletonize(body: &str) -> String {
    const KEYWORDS: &[&str] = &[
        "if ", "for ", "while ", "return ", "def ", "class ", "try:", "except", "raise", "with ",
        "match ", "case ",
    ];
    body.lines()
        .filter(|line| {
            let stripped = line.trim();
            KEYWORDS.iter().any(|keyword| stripped.starts_with(keyword))
                || (stripped.contains('(') && stripped.ends_with(')'))
        })
        .collect::<Vec<_>>()
        .join(
            "
",
        )
}

/// `max(1, chars / 4)` over the row's values, like the Python builder.
fn estimate_tokens(row: &Value) -> usize {
    let chars: usize = match row {
        Value::Object(map) => map
            .values()
            .map(|value| match value {
                Value::String(text) => text.chars().count(),
                other => other.to_string().chars().count(),
            })
            .sum(),
        other => other.to_string().chars().count(),
    };
    (chars / 4).max(1)
}

/// Plan, execute and compress one natural-language query (GraphRAG).
///
/// # Errors
/// Returns the standard no-graph error when the engine has no projection.
pub fn graphrag_execute(
    snap: &ProjectedGraph,
    text: &str,
    max_tokens: usize,
    strategy: &str,
) -> Value {
    let plan = plan_query(text);
    let intent = plan["intent"].as_str().unwrap_or("scope_exploration");
    let params = &plan["params"];
    let param = |name: &str| params.get(name).and_then(Value::as_str).unwrap_or("");
    let results: Vec<Value> = match plan["method"].as_str().unwrap_or("") {
        "callers_of" => {
            let id = if param("entity_id").is_empty() {
                param("target_id")
            } else {
                param("entity_id")
            };
            if id.is_empty() {
                Vec::new()
            } else {
                callers(snap, id)
            }
        }
        "traverse" => {
            let start = param("start_id");
            if start.is_empty() {
                Vec::new()
            } else {
                let depth = params
                    .get("max_depth")
                    .or_else(|| params.get("depth"))
                    .and_then(Value::as_u64)
                    .unwrap_or(3) as usize;
                let kinds: Vec<String> = params
                    .get("edge_types")
                    .and_then(Value::as_array)
                    .map(|rows| {
                        rows.iter()
                            .filter_map(Value::as_str)
                            .map(|kind| kind.to_ascii_lowercase())
                            .collect()
                    })
                    .unwrap_or_default();
                traverse(snap, start, "out", &kinds, depth)
            }
        }
        "find" => {
            let id = param("entity_id");
            if id.is_empty() {
                Vec::new()
            } else {
                lookup(snap, id).into_iter().collect()
            }
        }
        "list_by_kind" => list_by_kind(snap, param("kind"), 100),
        _ => Vec::new(),
    };
    graphrag_build_context(&results, intent, max_tokens, strategy)
}

/// Rows of one entity kind, in id order, capped at `limit`.
fn list_by_kind(snap: &ProjectedGraph, kind: &str, limit: usize) -> Vec<Value> {
    let kind = if kind.is_empty() { "function" } else { kind };
    let mut ids: Vec<String> = match kind {
        "class" => snap.classes.keys().cloned().collect(),
        "module" => snap.modules.keys().cloned().collect(),
        "import" => snap.imports.keys().cloned().collect(),
        "constant" => snap.constants.keys().cloned().collect(),
        "type_alias" => snap.type_aliases.keys().cloned().collect(),
        "route" => snap.routes.keys().cloned().collect(),
        _ => snap.functions.keys().cloned().collect(),
    };
    ids.sort();
    ids.iter()
        .filter_map(|id| entity_json(snap, id))
        .take(limit)
        .collect()
}

/// Classify a natural-language query into an intent and engine route.
///
/// The keyword ladder is the Python planner's, in its order: the first
/// matching family wins, so "who calls X" is impact analysis even though it
/// also contains "call".
pub fn plan_query(text: &str) -> Value {
    let lower = text.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|word| lower.contains(word));
    let (intent, method, params, top_k) = if has(&[
        "impact",
        "what breaks",
        "depends on",
        "who calls",
        "callers of",
        "affected by",
    ]) {
        (
            "impact_analysis",
            "callers_of",
            json!({"query_text": text, "depth": 3}),
            10,
        )
    } else if has(&["chain", "path from", "how does", "reach", "flow from"]) {
        (
            "call_chain",
            "traverse",
            json!({"query_text": text, "max_depth": 5, "edge_types": ["CALLS"]}),
            10,
        )
    } else if has(&["find", "search", "similar", "like", "related"]) {
        (
            "similarity_search",
            "search_similar",
            json!({"query_text": text, "top_k": 10}),
            10,
        )
    } else if has(&["dependencies", "imports", "module graph", "what imports"]) {
        (
            "dependency_graph",
            "traverse",
            json!({"query_text": text, "depth": 3, "edge_types": ["IMPORTS"]}),
            10,
        )
    } else if has(&["what is", "define", "show me", "definition", "signature of"]) {
        ("definition_lookup", "find", json!({"query_text": text}), 10)
    } else {
        (
            "scope_exploration",
            "list_by_kind",
            json!({"query_text": text}),
            10,
        )
    };
    json!({
        "intent": intent,
        "method": method,
        "params": params,
        "top_k": top_k,
    })
}

/// One module's children in the FFI binding's shape: full entity rows for
/// classes and functions, `raw`/`kind` imports, and `id`/`name` constants.
/// Returns `None` when the id is not a module.
pub fn module_children(snap: &ProjectedGraph, module_id: &str) -> Option<Value> {
    let module = snap.modules.get(module_id)?;
    let entities = |ids: &Vec<String>| -> Vec<Value> {
        ids.iter().filter_map(|id| entity_json(snap, id)).collect()
    };
    let imports: Vec<Value> = module
        .imports
        .iter()
        .filter_map(|id| snap.imports.get(id.as_str()))
        .map(|i| {
            json!({
                "id": i.id,
                "raw": i.raw,
                "kind": format!("{:?}", i.kind),
                "line": i.line,
            })
        })
        .collect();
    let constants: Vec<Value> = module
        .constants
        .iter()
        .filter_map(|id| snap.constants.get(id.as_str()))
        .map(|c| json!({"id": c.id, "name": c.name}))
        .collect();
    Some(json!({
        "module_id": module_id,
        "classes": entities(&module.classes),
        "functions": entities(&module.functions),
        "imports": imports,
        "constants": constants,
    }))
}

/// A sparse row for a call-graph id with no concept row (external/builtin).
pub fn unresolved_json(entity_id: &str) -> Value {
    let name = entity_id.rsplit("::").next().unwrap_or(entity_id);
    json!({
        "id": entity_id,
        "name": name,
        "kind": crate::convert_pure::unresolved_ref_kind(entity_id),
    })
}

/// Look up an entity by any accepted spelling, including dotted names.
pub fn lookup(snap: &ProjectedGraph, entity_id: &str) -> Option<Value> {
    let id = crate::canonical_lookup_id(entity_id);
    if let Some(found) = entity_json(snap, &id) {
        return Some(found);
    }
    let resolved = crate::resolve_qualified_name(snap, &id)?;
    entity_json(snap, &resolved)
}

fn signature_text(f: &Function) -> Option<String> {
    crate::function_signature_text(f)
}

/// Keyword search over names, signatures and docstrings (OR semantics).
pub fn search(
    snap: &ProjectedGraph,
    query: &str,
    top_k: usize,
    kind: Option<&str>,
) -> Result<Vec<Value>, String> {
    const KINDS: &[&str] = &[
        "function",
        "class",
        "type_alias",
        "constant",
        "module",
        "import",
        "route",
    ];
    let kind_filter = kind.map(|k| k.to_lowercase());
    if let Some(k) = &kind_filter {
        if !KINDS.contains(&k.as_str()) {
            return Err(format!(
                "unknown kind `{k}` (expected: function | class | type_alias | constant | module | import | route)"
            ));
        }
    }
    let wants = |wanted: &str| kind_filter.is_none() || kind_filter.as_deref() == Some(wanted);
    let tokens = crate::search_tokens(query);
    let mut scored: Vec<(usize, Value)> = Vec::new();

    macro_rules! scan {
        ($kind:literal, $map:expr, $field:ident, $weight:expr, $sig:expr, $doc:expr) => {
            if wants($kind) {
                for (id, e) in $map.iter() {
                    let name = e.$field.to_lowercase();
                    let sig = $sig(e).map(|s| s.to_lowercase());
                    let doc = $doc(e).map(|s| s.to_lowercase());
                    let score =
                        crate::token_entity_score(&name, sig.as_deref(), doc.as_deref(), &tokens);
                    if score > 0 {
                        if let Some(row) = entity_json(snap, id) {
                            scored.push((score * $weight, row));
                        }
                    }
                }
            }
        };
    }
    let doc_f = |f: &Function| f.docstring.clone();
    let doc_c = |c: &crate::types::Class| c.docstring.clone();
    let no_sig_c = |_c: &crate::types::Class| -> Option<String> { None };
    let no_op_t = |_e: &crate::types::TypeAlias| -> Option<String> { None };
    let no_op_k = |_e: &crate::types::Constant| -> Option<String> { None };
    let no_op_m = |_e: &crate::types::Module| -> Option<String> { None };
    let no_op_i = |_e: &crate::types::Import| -> Option<String> { None };
    let no_op_r = |_e: &crate::types::Route| -> Option<String> { None };
    scan!("function", snap.functions, name, 10, signature_text, doc_f);
    scan!("class", snap.classes, name, 10, no_sig_c, doc_c);
    scan!("type_alias", snap.type_aliases, name, 10, no_op_t, no_op_t);
    scan!("constant", snap.constants, name, 9, no_op_k, no_op_k);
    scan!("module", snap.modules, name, 9, no_op_m, no_op_m);
    scan!("import", snap.imports, raw, 8, no_op_i, no_op_i);
    scan!("route", snap.routes, pattern, 10, no_op_r, no_op_r);

    scored.sort_by_key(|(s, _)| std::cmp::Reverse(*s));
    scored.truncate(top_k);
    Ok(scored.into_iter().map(|(_, row)| row).collect())
}

fn ids_to_rows(snap: &ProjectedGraph, ids: impl IntoIterator<Item = String>) -> Vec<Value> {
    ids.into_iter()
        .map(|id| {
            let mut row = entity_json(snap, &id).unwrap_or_else(|| unresolved_json(&id));
            if let Some(object) = row.as_object_mut() {
                stamp_row(object);
            }
            row
        })
        .collect()
}

/// Direct callers (reverse call index).
pub fn callers(snap: &ProjectedGraph, entity_id: &str) -> Vec<Value> {
    let id = crate::canonical_lookup_id(entity_id);
    let ids: Vec<String> = snap
        .callers_by_callee
        .get(id.as_str())
        .map(|s| s.iter().cloned().collect())
        .unwrap_or_default();
    ids_to_rows(snap, ids)
}

/// Direct callees (forward call index).
pub fn callees(snap: &ProjectedGraph, entity_id: &str) -> Vec<Value> {
    let id = crate::canonical_lookup_id(entity_id);
    let ids: Vec<String> = snap
        .callees_by_caller
        .get(id.as_str())
        .map(|s| s.iter().cloned().collect())
        .unwrap_or_default();
    ids_to_rows(snap, ids)
}

/// Graph statistics, matching `graph_stats()`'s public keys.
pub fn stats(snap: &ProjectedGraph) -> Value {
    let has_row = |id: &str| entity_json(snap, id).is_some();
    let mut asserted = 0usize;
    let mut external = 0usize;
    let mut unresolved = 0usize;
    let mut route_edges = 0usize;
    for (caller, targets) in &snap.callees_by_caller {
        let is_route = snap.routes.contains_key(caller.as_str());
        for callee in targets {
            if is_route {
                route_edges += 1;
            } else if callee.starts_with("external::") {
                external += 1;
            } else if has_row(callee) {
                asserted += 1;
            } else {
                unresolved += 1;
            }
        }
    }
    let total: usize = snap.callees_by_caller.values().map(|s| s.len()).sum();
    json!({
        "modules": snap.modules.len(),
        "classes": snap.classes.len(),
        "functions": snap.functions.len(),
        "imports": snap.imports.len(),
        "constants": snap.constants.len(),
        "type_aliases": snap.type_aliases.len(),
        "routes": snap.routes.len(),
        "route_edges": route_edges,
        "file_count": snap.file_to_modules.len(),
        "call_edges": total,
        "asserted_call_edges": asserted,
        "external_call_edges": external,
        "unresolved_call_edges": unresolved,
    })
}

fn query_value(v: QueryValue) -> Value {
    match v {
        QueryValue::String(s) => Value::String(s),
        QueryValue::Int(i) => json!(i),
        QueryValue::Float(f) => json!(f),
        QueryValue::Bool(b) => Value::Bool(b),
        QueryValue::List(l) => Value::Array(l.into_iter().map(query_value).collect()),
        QueryValue::Null => Value::Null,
    }
}

/// Run a Pest query against the projection, returning JSON rows.
pub fn query(snap: &ProjectedGraph, text: &str) -> Result<Vec<Value>, String> {
    let parsed = parse_query(text).map_err(|e| e.to_string())?;
    Ok(execute_query(snap, &parsed)
        .into_iter()
        .map(|row| {
            let mut map: Map<String, Value> = row
                .fields
                .into_iter()
                .map(|(k, v)| (k, query_value(v)))
                .collect();
            stamp_row(&mut map);
            Value::Object(map)
        })
        .collect())
}

/// One breadth-first traversal step for the edge kinds the CLI exposes.
pub fn traverse(
    snap: &ProjectedGraph,
    entity_id: &str,
    direction: &str,
    kinds: &[String],
    max_depth: usize,
) -> Vec<Value> {
    let core_dir = match direction {
        "out" | "downstream" => "out",
        "in" | "upstream" => "in",
        _ => "both",
    };
    let wants = |kind: &str| kinds.is_empty() || kinds.iter().any(|k| k == kind);
    let mut out: Vec<Value> = Vec::new();
    let mut seen = BTreeSet::new();
    let mut frontier: Vec<(String, usize, String)> = Vec::new();
    let root = crate::canonical_lookup_id(entity_id);
    seen.insert(root.clone());
    // The walk reports its start at depth 0, like `traverse_bfs`.
    if let Some(mut row) = entity_json(snap, &root) {
        if let Value::Object(ref mut map) = row {
            insert(map, "depth", 0usize);
            insert(map, "edge_type", "");
        }
        out.push(row);
    }
    frontier.push((root, 0, "self".to_string()));

    while let Some((id, depth, _edge)) = frontier.pop() {
        if depth >= max_depth {
            continue;
        }
        let mut next: Vec<(String, String)> = Vec::new();
        let mut push = |targets: &BTreeSet<String>, kind: &str| {
            if wants(kind) {
                for t in targets {
                    next.push((t.clone(), kind.to_string()));
                }
            }
        };
        if core_dir != "out" {
            push(
                &snap
                    .callers_by_callee
                    .get(id.as_str())
                    .cloned()
                    .unwrap_or_default(),
                "calls",
            );
            push(
                &snap.importers.get(id.as_str()).cloned().unwrap_or_default(),
                "imports",
            );
            push(
                &snap
                    .subclasses
                    .get(id.as_str())
                    .cloned()
                    .unwrap_or_default(),
                "extends",
            );
            push(
                &snap
                    .implementers
                    .get(id.as_str())
                    .cloned()
                    .unwrap_or_default(),
                "implements",
            );
            push(
                &snap
                    .decorated_by
                    .get(id.as_str())
                    .cloned()
                    .unwrap_or_default(),
                "decorates",
            );
            push(
                &snap
                    .instantiated_by
                    .get(id.as_str())
                    .cloned()
                    .unwrap_or_default(),
                "instantiates",
            );
            push(
                &snap
                    .referenced_by
                    .get(id.as_str())
                    .cloned()
                    .unwrap_or_default(),
                "references",
            );
            push(
                &snap
                    .overridden_by
                    .get(id.as_str())
                    .cloned()
                    .unwrap_or_default(),
                "overrides",
            );
        }
        if core_dir != "in" {
            push(
                &snap
                    .callees_by_caller
                    .get(id.as_str())
                    .cloned()
                    .unwrap_or_default(),
                "calls",
            );
            push(
                &snap
                    .imports_by_importer
                    .get(id.as_str())
                    .cloned()
                    .unwrap_or_default(),
                "imports",
            );
            if wants("extends") || wants("inherits") {
                if let Some(c) = snap.classes.get(id.as_str()) {
                    for t in c.resolved_bases.iter().chain(c.resolved_interfaces.iter()) {
                        next.push((t.clone(), "extends".to_string()));
                    }
                }
            }
            if wants("decorates") {
                if let Some(f) = snap.functions.get(id.as_str()) {
                    for t in &f.resolved_decorators {
                        next.push((t.clone(), "decorates".to_string()));
                    }
                }
            }
            if let Some(base) = snap.overrides_base.get(id.as_str()) {
                if wants("overrides") {
                    next.push((base.clone(), "overrides".to_string()));
                }
            }
        }
        for (target, edge_kind) in next {
            if seen.insert(target.clone()) {
                let mut row =
                    entity_json(snap, &target).unwrap_or_else(|| unresolved_json(&target));
                if let Value::Object(ref mut map) = row {
                    insert(map, "depth", depth + 1);
                    insert(map, "edge_type", edge_kind.clone());
                }
                out.push(row);
                frontier.push((target, depth + 1, edge_kind));
            }
        }
    }
    out
}

/// Normalize and validate `traverse` edge kinds like the Python binding.
///
/// # Errors
/// Returns the binding's unknown-edge-kind message.
pub fn normalize_traverse_edge_kinds(kinds: &[String]) -> Result<Vec<String>, String> {
    let normalized = crate::normalize_edge_kinds(kinds);
    crate::validate_edge_kinds(&normalized)?;
    Ok(normalized)
}

/// Index a project from source and make it the engine's loaded graph.
///
/// # Errors
/// Returns the engine's message when the walk or persist fails.
pub fn analyze(root: &str, create_store: bool, exclude: &[String]) -> Result<Value, String> {
    let outcome = crate::analyze_inner(root, create_store, exclude)?;
    Ok(json!({
        "files_indexed": outcome.files_indexed,
        "entities_extracted": outcome.total_entities,
        "extraction_failures": outcome.failures,
        "panicked_workers": outcome.panicked_workers,
        "blobs_stored": outcome.blobs_stored,
        "blobs_skipped_oversize": outcome.blobs_skipped_oversize,
        "blobs_skipped_excluded": outcome.blobs_skipped_excluded,
        "blobs_bytes": outcome.blobs_bytes,
    }))
}

// ── Unit 6: engine-backed analyses and store reads ────────────────────────

fn entity_name(snap: &ProjectedGraph, entity_id: &str) -> Option<String> {
    if let Some(f) = snap.functions.get(entity_id) {
        return Some(f.name.clone());
    }
    if let Some(c) = snap.classes.get(entity_id) {
        return Some(c.name.clone());
    }
    snap.modules.get(entity_id).map(|m| m.name.clone())
}

/// Ranked dead-code findings, as JSON dicts in the Python binding's shape.
///
/// # Errors
/// Returns `InvalidRequest` for a confidence outside [0, 1].
pub fn dead_code(
    snap: &Arc<ProjectedGraph>,
    min_confidence: f64,
    include_test_reachable: bool,
    max_findings: usize,
) -> Result<Vec<Value>, String> {
    dead_code_in(
        snap,
        crate::INDEXED_ROOT.read().clone(),
        min_confidence,
        include_test_reachable,
        max_findings,
    )
}

/// Dead-code findings against an explicit project root.
pub fn dead_code_in(
    snap: &Arc<ProjectedGraph>,
    root: Option<PathBuf>,
    min_confidence: f64,
    include_test_reachable: bool,
    max_findings: usize,
) -> Result<Vec<Value>, String> {
    if !(0.0..=1.0).contains(&min_confidence) {
        return Err("InvalidRequest: min_confidence must be in [0.0, 1.0]".to_string());
    }
    let options = crate::graph::deadcode::DeadCodeOptions {
        include_test_only: include_test_reachable,
        root,
    };
    let findings = crate::graph::deadcode::detect_dead(snap, options);
    let mut rows = Vec::new();
    for f in findings
        .iter()
        .filter(|f| f.score >= min_confidence as f32)
        .take(max_findings)
    {
        let mut row = Map::new();
        insert(&mut row, "entity_id", f.entity_id.clone());
        insert(&mut row, "kind", f.kind.as_str());
        insert(&mut row, "tier", f.tier.as_str());
        insert(&mut row, "score", f.score);
        insert(&mut row, "removable_lines", f.removable_lines);
        insert(&mut row, "evidence", f.evidence.clone());
        if let Some(distance) = f.nearest_root_distance {
            insert(&mut row, "nearest_root_distance", distance as u32);
        }
        if let Some(name) = entity_name(snap, &f.entity_id) {
            insert(&mut row, "entity_name", name);
        }
        let (file, line) = match snap.functions.get(&f.entity_id) {
            Some(func) => {
                let file = snap
                    .modules
                    .get(&func.parent_module)
                    .map(|m| m.path.to_string_lossy().to_string())
                    .unwrap_or_else(|| func.id.split("::").next().unwrap_or_default().to_string());
                (file, func.line as u32)
            }
            None => (
                f.entity_id
                    .split("::")
                    .next()
                    .unwrap_or_default()
                    .to_string(),
                0u32,
            ),
        };
        insert(&mut row, "file", file);
        insert(&mut row, "line", line);
        stamp_row(&mut row);
        rows.push(Value::Object(row));
    }
    Ok(rows)
}

/// Code-smell findings, as JSON dicts in the Python binding's shape.
///
/// # Errors
/// Returns `InvalidRequest` for an unknown strictness profile.
pub fn smells(
    snap: &Arc<ProjectedGraph>,
    entity_id: Option<&str>,
    rule_id: Option<&str>,
    strictness: &str,
) -> Result<Vec<Value>, String> {
    let root = crate::INDEXED_ROOT.read().clone();
    let config = crate::active_config();
    smells_in(
        snap,
        root.as_deref(),
        &config,
        entity_id,
        rule_id,
        strictness,
    )
}

/// Smell findings against an explicit root and configuration.
pub fn smells_in(
    snap: &Arc<ProjectedGraph>,
    root: Option<&Path>,
    config: &crate::graph::GraphConfig,
    entity_id: Option<&str>,
    rule_id: Option<&str>,
    strictness: &str,
) -> Result<Vec<Value>, String> {
    let profile = crate::smells::profile::Strictness::parse(strictness)
        .map_err(|e| format!("InvalidRequest: {e}"))?;
    let findings =
        crate::smells::engine::SmellEngine::new().run_with_context(snap, profile, root, config);
    let mut rows = Vec::new();
    for finding in findings.iter() {
        if entity_id.is_some_and(|id| id != finding.entity_id) {
            continue;
        }
        if rule_id.is_some_and(|id| id != finding.rule_id) {
            continue;
        }
        let mut row = Map::new();
        insert(&mut row, "rule_id", finding.rule_id.clone());
        insert(&mut row, "entity_id", finding.entity_id.clone());
        insert(&mut row, "severity", finding.severity.as_str());
        insert(&mut row, "message", finding.message.clone());
        if let Some(name) = entity_name(snap, &finding.entity_id) {
            insert(&mut row, "entity_name", name);
        }
        let mut signals = Map::new();
        for (key, value) in &finding.signals {
            insert(&mut signals, key, *value);
        }
        insert(&mut row, "signals", signals);
        stamp_row(&mut row);
        rows.push(Value::Object(row));
    }
    Ok(rows)
}

/// Call-edge SCC cycles at file, function or type level.
pub fn cycles(snap: &ProjectedGraph, level: &str, min_size: usize) -> Result<Vec<Value>, String> {
    crate::graph::cycles::cycles(snap, level, min_size)
}

/// Per-function and per-type coupling metrics.
pub fn coupling(
    snap: &ProjectedGraph,
    min_fanout: usize,
    min_complexity: usize,
    types: &str,
) -> Vec<Value> {
    let wanted: Vec<String> = types
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();
    crate::graph::cycles::coupling(snap, min_fanout, min_complexity, &wanted)
}

/// Clone groups, as JSON dicts in the Python binding's shape.
///
/// # Errors
/// Returns `InvalidRequest` for a similarity outside [0, 1] and `EngineError`
/// if detection panics internally.
pub fn clones(
    snap: &Arc<ProjectedGraph>,
    min_lines: usize,
    min_similarity: f64,
    max_groups: usize,
) -> Result<Vec<Value>, String> {
    let root = crate::indexed_root();
    clones_in(snap, &root, min_lines, min_similarity, max_groups)
}

/// Clone groups against an explicit project root.
pub fn clones_in(
    snap: &Arc<ProjectedGraph>,
    root: &Path,
    min_lines: usize,
    min_similarity: f64,
    max_groups: usize,
) -> Result<Vec<Value>, String> {
    if !(0.0..=1.0).contains(&min_similarity) {
        return Err("InvalidRequest: min_similarity must be in [0.0, 1.0]".to_string());
    }
    let options = crate::clones::CloneOptions {
        min_lines,
        min_similarity,
    };
    let detected = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        crate::clones::detect_clones_with_root(snap, options, root)
    }))
    .map_err(|_| {
        "EngineError: clone detection panicked internally (please report with min_lines/min_similarity); no results — not a clean scan".to_string()
    })?;
    let mut rows = Vec::new();
    for group in detected.iter().take(max_groups) {
        let mut row = Map::new();
        insert(&mut row, "clone_type", group.clone_type.as_str());
        insert(&mut row, "similarity", group.similarity);
        insert(&mut row, "confidence_tier", group.confidence_tier.as_str());
        row.insert(
            "reason".to_string(),
            group
                .reason
                .map(|r| Value::String(r.to_string()))
                .unwrap_or(Value::Null),
        );
        let mut sources: std::collections::HashMap<String, Vec<u8>> =
            std::collections::HashMap::new();
        let mut instances = Vec::new();
        for instance in &group.instances {
            let source = sources.entry(instance.file.clone()).or_insert_with(|| {
                crate::graph::module_resolution::read_project_file_with_root(&instance.file, root)
                    .into_bytes()
            });
            let (start_line, start_col) = crate::types::line_col_at(source, instance.span.start);
            let (end_line, end_col) = crate::types::line_col_at(source, instance.span.end);
            let mut d = Map::new();
            insert(&mut d, "entity_id", instance.entity_id.clone());
            insert(&mut d, "file", instance.file.clone());
            insert(&mut d, "span_start", instance.span.start);
            insert(&mut d, "span_end", instance.span.end);
            insert(&mut d, "start_line", start_line);
            insert(&mut d, "start_col", start_col);
            insert(&mut d, "end_line", end_line);
            insert(&mut d, "end_col", end_col);
            instances.push(Value::Object(d));
        }
        insert(&mut row, "instances", instances);
        stamp_row(&mut row);
        rows.push(Value::Object(row));
    }
    Ok(rows)
}

/// Scaffolding findings, as JSON dicts in the Python binding's shape.
///
/// # Errors
/// Returns `EngineError` when no project root has been indexed.
pub fn scaffolding(
    snap: &Arc<ProjectedGraph>,
    include_secrets: bool,
    max_findings: usize,
) -> Result<Vec<Value>, String> {
    let root = crate::INDEXED_ROOT
        .read()
        .clone()
        .ok_or_else(|| "EngineError: No graph loaded — run coderadar init first".to_string())?;
    scaffolding_in(snap, &root, include_secrets, max_findings)
}

/// Scaffolding findings against an explicit project root.
pub fn scaffolding_in(
    snap: &Arc<ProjectedGraph>,
    root: &Path,
    include_secrets: bool,
    max_findings: usize,
) -> Result<Vec<Value>, String> {
    let root = crate::fs::strip_verbatim_prefix(root.to_path_buf());
    let cfg = crate::scaffold::ScaffoldConfig {
        include_secrets,
        ..Default::default()
    };
    let mut findings = crate::scaffold::scan_path(&root, &cfg);
    let (placeholders, stats) = crate::scaffold::scan_placeholder_bodies(snap);
    findings.extend(placeholders);
    let mut rows = Vec::new();
    for kind in ["placeholder-body", "secret", "comment-marker", "temp-file"] {
        for finding in findings
            .iter()
            .filter(|f| f.kind.as_str() == kind)
            .take(max_findings)
        {
            let mut row = Map::new();
            insert(&mut row, "kind", finding.kind.as_str());
            insert(
                &mut row,
                "file",
                crate::fs::display_path(&root, &finding.file),
            );
            insert(&mut row, "line", finding.line as u32);
            insert(&mut row, "label", finding.label.clone());
            insert(&mut row, "snippet", finding.snippet.clone());
            stamp_row(&mut row);
            rows.push(Value::Object(row));
        }
    }
    let skipped = stats.skipped_no_module + stats.skipped_unreadable + stats.skipped_span;
    let mut stats_row = Map::new();
    insert(&mut stats_row, "kind", "scan-stats");
    insert(&mut stats_row, "file", "");
    insert(&mut stats_row, "line", 0u32);
    insert(
        &mut stats_row,
        "label",
        format!(
            "placeholder scan: {} functions, {} stubs, {} skipped (no-module {}, unreadable {}, span {}; {} via id fallback)",
            stats.functions,
            stats.stubs,
            skipped,
            stats.skipped_no_module,
            stats.skipped_unreadable,
            stats.skipped_span,
            stats.resolved_via_id_fallback
        ),
    );
    // The binding carries an empty snippet on the stats row too; the
    // renderer and agent schemas read `snippet` unconditionally.
    insert(&mut stats_row, "snippet", "");
    stamp_row(&mut stats_row);
    rows.push(Value::Object(stats_row));
    Ok(rows)
}

/// Raw blob bytes by digest from the process-local Git byte cache.
///
/// The Macrame blob store was removed in Phase 3. Git-backed history reads
/// populate the cache with the verified SHA-256 digest; `None` still means a
/// valid address with no cached bytes.
pub fn blob_get(digest: &str) -> Result<Option<Value>, String> {
    if !crate::okf::hash::is_digest_hex(digest) {
        return Err(format!(
            "InvalidRequest: malformed blob digest {digest:?}: expected 64 lowercase hex characters"
        ));
    }
    Ok(crate::git_graph::cached_blob(digest).map(|bytes| json!({"$bytes": bytes})))
}

/// Normalize a timestamp to canonical UTC microsecond form.
pub fn normalize_timestamp(value: &str) -> Result<String, String> {
    crate::storage::zulu_valid_from(value).ok_or_else(|| {
        format!(
            "InvalidRequest: invalid timestamp {value:?}: expected RFC3339 UTC (YYYY-MM-DDTHH:MM:SS.ffffffZ)"
        )
    })
}

/// Live local and remote-tracking branches with ahead/behind, fork point,
/// parent drift and merge state. `parent_ref` defaults to `main`, then the
/// checked-out branch, then the first local branch (plan phase 1).
pub fn branches(repo: &str, parent_ref: Option<&str>) -> Result<Vec<Value>, String> {
    let parent = resolve_parent_ref(repo, parent_ref)?;
    branch_plan(repo, &parent)
}

fn resolve_parent_ref(repo: &str, parent_ref: Option<&str>) -> Result<String, String> {
    if let Some(explicit) = parent_ref.map(str::trim).filter(|name| !name.is_empty()) {
        return Ok(explicit.to_string());
    }
    let head = crate::fs::git::head_info(repo).map_err(|e| format!("git head failed: {e:?}"))?;
    if crate::fs::git::branch_plan(repo, "main").is_ok() {
        return Ok("main".to_string());
    }
    if let Some(branch) = head.branch {
        return Ok(branch);
    }
    if let Some(first) = crate::fs::git::list_branches(repo)
        .map_err(|e| format!("EngineError: git branches failed: {e:?}"))?
        .into_iter()
        .next()
    {
        return Ok(first);
    }
    Err("InvalidRequest: repository has no branches or commits to plan against".to_string())
}

/// The content spine of one file from Git history.
pub fn history_of(file: &str) -> Result<Value, String> {
    let root = crate::git_graph::history_root();
    if !crate::git_graph::is_git_root(&root) {
        return Err(format!(
            "EngineError: history_of({file:?}) needs a Git repository (Macrame ledger was removed)"
        ));
    }
    history_of_git(&root, file)
}

fn require_git_root(what: &str) -> Result<PathBuf, String> {
    let root = crate::git_graph::history_root();
    if crate::git_graph::is_git_root(&root) {
        Ok(root)
    } else {
        Err(format!(
            "EngineError: {what} needs a Git repository — the Macrame ledger was removed in Phase 3"
        ))
    }
}

/// Batched entity fold at one instant over Git history.
pub fn lookup_at(
    ids: &[String],
    timestamp: &str,
    branch: &str,
    strict: bool,
    at: Option<&str>,
    valid: bool,
) -> Result<Value, String> {
    let root = require_git_root("lookup_at")?;
    lookup_at_git(&root, ids, timestamp, branch, strict, at, valid)
}

/// Per-entity content hashes at one instant over Git history.
pub fn content_hashes_at(
    ids: &[String],
    timestamp: &str,
    branch: &str,
    valid: bool,
) -> Result<Value, String> {
    let root = require_git_root("content_hashes_at")?;
    content_hashes_at_git(&root, ids, timestamp, branch, valid)
}

/// Source refs for a set of entity ids at one instant over Git history.
pub fn source_refs_at(
    ids: &[String],
    timestamp: &str,
    branch: &str,
    strict: bool,
    at: Option<&str>,
    valid: bool,
) -> Result<Value, String> {
    let root = require_git_root("source_refs_at")?;
    source_refs_at_git(&root, ids, timestamp, branch, strict, at, valid)
}

/// Whether history reads for `root` use the Git-backed full-graph path.
pub fn git_backed_project(root: &Path) -> bool {
    crate::git_graph::is_git_root(root)
}

type HashSpan = (String, Option<u64>, Option<u64>, Option<u64>);

fn hash_span(snap: &ProjectedGraph, id: &str) -> Option<HashSpan> {
    if let Some(f) = snap.functions.get(id) {
        return Some((
            f.id.clone(),
            Some(f.content_hash),
            Some(f.line as u64),
            Some(f.exit_line as u64),
        ));
    }
    if let Some(c) = snap.classes.get(id) {
        return Some((
            c.id.clone(),
            Some(c.content_hash),
            Some(c.line as u64),
            Some(c.exit_line as u64),
        ));
    }
    if let Some(m) = snap.modules.get(id) {
        return Some((m.id.clone(), Some(m.content_hash), None, None));
    }
    if let Some(i) = snap.imports.get(id) {
        return Some((i.id.clone(), None, Some(i.line as u64), None));
    }
    if let Some(k) = snap.constants.get(id) {
        return Some((k.id.clone(), None, None, None));
    }
    if let Some(t) = snap.type_aliases.get(id) {
        return Some((t.id.clone(), None, None, None));
    }
    snap.routes
        .get(id)
        .map(|r| (r.id.clone(), None, None, None))
}

fn git_read_err(message: String) -> String {
    if message.starts_with("InvalidRequest:")
        || message.starts_with("EngineError:")
        || message.starts_with("RuntimeError:")
    {
        message
    } else {
        format!("InvalidRequest: {message}")
    }
}

fn git_resolved_map(read: &crate::git_graph::GitRead) -> Map<String, Value> {
    let mut out = Map::new();
    insert(&mut out, "fold_ts", json!(read.fold_ts));
    insert(&mut out, "basis", json!(read.basis));
    insert(&mut out, "sha", json!(read.sha));
    insert(&mut out, "horizon", Value::Null);
    insert(&mut out, "dirty_at_commit", json!([]));
    insert(&mut out, "address", json!(read.address));
    insert(&mut out, "parent_drift", json!(0));
    insert(&mut out, "lineage", json!(read.fold_branch));
    out
}

fn lookup_entity_json(snap: &ProjectedGraph, id: &str) -> Value {
    let canon = crate::canonical_lookup_id(id);
    entity_json(snap, id)
        .or_else(|| {
            if canon != id {
                entity_json(snap, &canon)
            } else {
                None
            }
        })
        .or_else(|| {
            crate::resolve_qualified_name(snap, &canon)
                .and_then(|resolved_id| entity_json(snap, &resolved_id))
        })
        .unwrap_or(Value::Null)
}

fn source_ref_value(r: &crate::storage::SourceRef) -> Value {
    json!({
        "id": r.id,
        "file_path": r.file_path,
        "digest": r.digest,
        "span_start": r.span_start,
        "span_end": r.span_end,
        "has_span": r.has_span,
        "full_file": r.full_file,
        "start_line": r.start_line,
        "end_line": r.end_line,
        "handler_id": r.handler_id,
    })
}

/// Batched entity fold at one instant directly over Git history (Phase 2).
///
/// # Errors
/// Returns `InvalidRequest` for bad timestamps/unknown refs, or the failure
/// to build the projection from the commit tree and cache.
pub fn lookup_at_git(
    root: &Path,
    ids: &[String],
    timestamp: &str,
    branch: &str,
    strict: bool,
    at: Option<&str>,
    valid: bool,
) -> Result<Value, String> {
    let ts = if at.is_none() {
        normalize_timestamp(timestamp)?
    } else {
        timestamp.to_string()
    };
    let read = crate::git_graph::resolve_git_read(root, branch, &ts, strict, at, valid)
        .map_err(git_read_err)?;
    let projection = crate::git_graph::projection_for_read(root, &read)
        .map_err(|e| format!("EngineError: {e}"))?;
    let mut entities = Map::new();
    for id in ids {
        entities.insert(id.clone(), lookup_entity_json(&projection.graph, id));
    }
    let mut out = Map::new();
    insert(&mut out, "entities", entities);
    insert(&mut out, "predates_recorded_history", false);
    for (key, value) in git_resolved_map(&read) {
        out.insert(key, value);
    }
    Ok(Value::Object(out))
}

/// Per-entity content hashes at one instant directly over Git history.
///
/// # Errors
/// Returns `InvalidRequest` for bad timestamps/unknown refs, or the failure
/// to build the projection from the commit tree and cache.
pub fn content_hashes_at_git(
    root: &Path,
    ids: &[String],
    timestamp: &str,
    branch: &str,
    valid: bool,
) -> Result<Value, String> {
    let ts = normalize_timestamp(timestamp)?;
    if valid && branch != "main" {
        return Err("InvalidRequest: valid-axis reads on a branch need U-2".to_string());
    }
    let read = crate::git_graph::resolve_git_read(root, branch, &ts, false, None, valid)
        .map_err(git_read_err)?;
    let projection = crate::git_graph::projection_for_read(root, &read)
        .map_err(|e| format!("EngineError: {e}"))?;
    let snap = &projection.graph;
    let mut hashes = Map::new();
    for id in ids {
        let canon = crate::canonical_lookup_id(id);
        let found = hash_span(snap, id)
            .or_else(|| {
                if canon != *id {
                    hash_span(snap, &canon)
                } else {
                    None
                }
            })
            .or_else(|| {
                crate::resolve_qualified_name(snap, &canon).and_then(|r| hash_span(snap, &r))
            });
        let value = match found {
            Some((actual, hash, start, end)) => json!({
                "id": actual,
                "content_hash": hash,
                "start_line": start,
                "end_line": end,
            }),
            None => Value::Null,
        };
        hashes.insert(id.clone(), value);
    }
    Ok(json!({"hashes": hashes, "predates_recorded_history": false}))
}

/// Source refs for a set of entity ids at one instant directly over Git.
///
/// # Errors
/// Returns `InvalidRequest` for bad timestamps/unknown refs, or the failure
/// to build the projection from the commit tree and cache.
pub fn source_refs_at_git(
    root: &Path,
    ids: &[String],
    timestamp: &str,
    branch: &str,
    strict: bool,
    at: Option<&str>,
    valid: bool,
) -> Result<Value, String> {
    let ts = if at.is_none() {
        normalize_timestamp(timestamp)?
    } else {
        timestamp.to_string()
    };
    let read = crate::git_graph::resolve_git_read(root, branch, &ts, strict, at, valid)
        .map_err(git_read_err)?;
    let projection = crate::git_graph::projection_for_read(root, &read)
        .map_err(|e| format!("EngineError: {e}"))?;
    let refs = crate::git_graph::source_refs_for_projection(root, &projection, ids);
    let mut by_id = Map::new();
    for (id, r) in refs {
        by_id.insert(id, source_ref_value(&r));
    }
    let mut out = Map::new();
    insert(&mut out, "refs", by_id);
    insert(&mut out, "predates_recorded_history", false);
    for (key, value) in git_resolved_map(&read) {
        out.insert(key, value);
    }
    Ok(Value::Object(out))
}

/// `history_of` directly over Git path history (Phase 2).
///
/// # Errors
/// Returns `EngineError` when `.git` history cannot be read.
pub fn history_of_git(root: &Path, file: &str) -> Result<Value, String> {
    let module_id = crate::canonical_lookup_id(&format!("{file}::module"));
    let path = module_id
        .strip_suffix("::module")
        .unwrap_or(file)
        .to_string();
    let chain = crate::git_graph::git_history_of(root, &path)
        .map_err(|e| format!("EngineError: history_of({file:?}) failed: {e}"))?;
    let mut versions = Vec::new();
    for version in &chain {
        let mut row = Map::new();
        row.insert("digest".to_string(), json!(version.digest));
        row.insert("valid_from".to_string(), json!(version.valid_from));
        row.insert("valid_to".to_string(), json!(version.valid_to));
        row.insert("open".to_string(), json!(version.open));
        row.insert("parent_digest".to_string(), json!(version.parent_digest));
        row.insert("size_bytes".to_string(), json!(version.size_bytes));
        row.insert("line_count".to_string(), json!(version.line_count));
        if let Some(hop) = &version.via_rename {
            if let Some(file) = &version.file {
                row.insert("file".to_string(), json!(file));
            }
            row.insert(
                "via_rename".to_string(),
                json!({
                    "from": hop.from,
                    "to": hop.to,
                    "commit": hop.commit,
                    "similarity": hop.similarity,
                }),
            );
        }
        versions.push(Value::Object(row));
    }
    let count = versions.len();
    Ok(json!({"file": path, "versions": versions, "count": count}))
}

/// `changes_between` directly over Git trees (Phase 2), preserving the
/// existing report shape.
///
/// # Errors
/// Returns `InvalidRequest` for bad stamps or the Git read failure.
pub fn changes_between_git(
    root: &Path,
    t1: &str,
    t2: &str,
    scope: Option<&str>,
    branch: &str,
    valid: bool,
) -> Result<Value, String> {
    crate::git_graph::changes_between_git(root, t1, t2, scope, branch, valid).map_err(git_read_err)
}

/// Legacy ledger generation listing was removed with Macrame in Phase 3.
pub fn recorded_generations(
    _from: Option<&str>,
    _to: Option<&str>,
    _branch: &str,
) -> Result<Vec<String>, String> {
    Err(
        "InvalidRequest: recorded generations are unavailable — the Macrame ledger was removed in Phase 3"
            .to_string(),
    )
}

/// Every concept id visible on a lineage (legacy ledger; removed in Phase 3).
pub fn visible_all_concept_ids(_branch: &str) -> Result<Vec<String>, String> {
    Err(
        "InvalidRequest: ledger visibility sets are unavailable — Macrame was removed in Phase 3"
            .to_string(),
    )
}

/// Canonical id for a possibly old-spelled entity id.
pub fn canonical_id(id: &str) -> String {
    crate::canonical_lookup_id(id)
}

/// Every module id visible on a lineage (legacy ledger; removed in Phase 3).
pub fn visible_module_concept_ids(_branch: &str) -> Result<Vec<String>, String> {
    Err(
        "InvalidRequest: ledger visibility sets are unavailable — Macrame was removed in Phase 3"
            .to_string(),
    )
}

// ── Unit 9: mutation planners and single-file sync ───────────────────────

use std::sync::RwLock;

use crate::mutation::{MutationEngine, MutationPlan};

static PLANS: OnceLock<RwLock<HashMap<String, MutationPlan>>> = OnceLock::new();

fn plans() -> &'static RwLock<HashMap<String, MutationPlan>> {
    PLANS.get_or_init(|| RwLock::new(HashMap::new()))
}

fn make_engine() -> MutationEngine {
    let engine = MutationEngine::new(crate::active_config().mutation.clone());
    match crate::INDEXED_ROOT.read().clone() {
        Some(root) => engine.with_project_root(root),
        None => engine,
    }
}

/// Canonical form of an entity id (full spelling, not just its file head).
pub fn canonical_entity_id(entity_id: &str) -> String {
    crate::canonical_entity_id(entity_id)
}

pub(crate) fn plan_json(plan: &MutationPlan) -> Value {
    let mut sources: HashMap<String, Vec<u8>> = HashMap::new();
    let edits: Vec<Value> = plan
        .edits
        .iter()
        .map(|e| {
            let source = sources.entry(e.file.clone()).or_insert_with(|| {
                crate::graph::module_resolution::read_project_file(&e.file).into_bytes()
            });
            let (line, col) = crate::types::line_col_at(source, e.span.start);
            let (end_line, end_col) = crate::types::line_col_at(source, e.span.end);
            json!({
                "file": e.file,
                "span_start": e.span.start,
                "span_end": e.span.end,
                "line": line,
                "col": col,
                "end_line": end_line,
                "end_col": end_col,
                "replacement": e.replacement,
                "expected_hash": e.expected_hash,
            })
        })
        .collect();
    let unverified: Vec<Value> = plan
        .unverified_sites
        .iter()
        .map(|u| {
            json!({
                "file": u.file,
                "line": u.line,
                "snippet": u.snippet,
                "reason": u.reason,
            })
        })
        .collect();
    json!({
        "id": plan.id,
        "tool": plan.tool,
        "diff_preview": plan.diff_preview,
        "affected_files": plan.affected_files,
        "warnings": plan.warnings,
        "unverified_sites": unverified,
        "edits": edits,
    })
}

fn stash(plan: MutationPlan) -> (String, Value) {
    let id = plan.id.clone();
    let value = plan_json(&plan);
    if let Ok(mut map) = plans().write() {
        map.insert(id.clone(), plan);
    }
    (id, value)
}

fn mutation_error(e: impl std::fmt::Debug) -> String {
    format!("MutationFailed: {e:?}")
}

/// Plan a body replacement. The plan is stashed for a later `apply_plan`.
///
/// # Errors
/// Returns the planner's refusal.
pub fn plan_replace_body(
    entity_id: &str,
    new_body: &str,
    expected_hash: Option<String>,
    dry_run: bool,
    snap: &ProjectedGraph,
) -> Result<(String, Value), String> {
    let plan = make_engine()
        .plan_body_replacement(entity_id, new_body, expected_hash, dry_run, snap)
        .map_err(mutation_error)?;
    Ok(stash(plan))
}

/// Plan a signature update. The plan is stashed for a later `apply_plan`.
///
/// # Errors
/// Returns the planner's refusal.
pub fn plan_update_signature(
    entity_id: &str,
    new_signature: &str,
    inject_defaults: bool,
    dry_run: bool,
    snap: &ProjectedGraph,
) -> Result<(String, Value), String> {
    let plan = make_engine()
        .plan_signature_update(
            entity_id,
            new_signature,
            &HashMap::new(),
            inject_defaults,
            dry_run,
            snap,
        )
        .map_err(mutation_error)?;
    Ok(stash(plan))
}

/// Plan a rename. The plan is stashed for a later `apply_plan`.
///
/// # Errors
/// Returns the planner's refusal.
pub fn plan_rename(
    entity_id: &str,
    new_name: &str,
    dry_run: bool,
    snap: &ProjectedGraph,
) -> Result<(String, Value), String> {
    let plan = make_engine()
        .plan_rename(entity_id, new_name, false, dry_run, snap)
        .map_err(mutation_error)?;
    Ok(stash(plan))
}

/// Plan a new entity. The plan is stashed for a later `apply_plan`.
///
/// # Errors
/// Returns the planner's refusal.
pub fn plan_create_entity(
    target_file: &str,
    anchor: &str,
    code: &str,
    dry_run: bool,
    snap: &ProjectedGraph,
) -> Result<(String, Value), String> {
    let plan = make_engine()
        .plan_create_entity(target_file, anchor, code, dry_run, snap)
        .map_err(mutation_error)?;
    Ok(stash(plan))
}

/// Apply a previously planned mutation, returning the engine's disk outcome.
///
/// # Errors
/// Returns `MutationFailed` when the plan is unknown or the write fails.
pub fn apply_plan(id: &str) -> Result<Value, String> {
    apply_plan_context(id, None)
}

/// Apply a previously planned mutation with an explicit canonical target id
/// (used by the ported mutation ops so provenance events target entities).
pub fn apply_plan_context(id: &str, target: Option<&str>) -> Result<Value, String> {
    apply_plan_context_session(id, target, None)
}

/// Apply a planned mutation with an explicit provenance session id.
///
/// # Errors
/// Returns `MutationFailed` when the plan is unknown or the write fails.
pub fn apply_plan_context_session(
    id: &str,
    target: Option<&str>,
    session_id: Option<&str>,
) -> Result<Value, String> {
    let plan = plans()
        .write()
        .map_err(|e| mutation_error(e.to_string()))?
        .remove(id)
        .ok_or_else(|| format!("MutationFailed: unknown plan {id:?}"))?;
    let mut files: Vec<String> = plan.affected_files.clone();
    for edit in &plan.edits {
        if !files.contains(&edit.file) {
            files.push(edit.file.clone());
        }
    }
    let pre_bytes = crate::okf::provenance::capture_pre_files(&files);
    let result = make_engine().apply(&plan);
    let disk_status = format!("{:?}", result.disk_status);
    let mut value = serde_json::to_value(&result).map_err(|e| mutation_error(e.to_string()))?;
    let targets: Vec<String> = target.map(|id| vec![id.to_string()]).unwrap_or_default();
    let outcome = crate::okf::provenance::record_mutation(
        &crate::indexed_root(),
        &crate::okf::provenance::MutationOutcome {
            tool: &plan.tool,
            targets,
            affected_files: files,
            pre_bytes,
            post_bytes: std::collections::BTreeMap::new(),
            disk_status: &disk_status,
            rationale: None,
            session_id,
        },
    );
    crate::okf::provenance::attach_report(&mut value, outcome)?;
    Ok(value)
}

/// Sync one file into the graph, from `content` or from disk.
///
/// # Errors
/// Returns the engine's update failure.
pub fn update_file(file_path: &str, content: Option<&str>) -> Result<Value, String> {
    update_file_session(file_path, content, None)
}

/// Sync one file into the graph with an explicit provenance session id.
///
/// # Errors
/// Returns the engine's update failure.
pub fn update_file_session(
    file_path: &str,
    content: Option<&str>,
    session_id: Option<&str>,
) -> Result<Value, String> {
    let files = vec![file_path.to_string()];
    let pre_bytes = crate::okf::provenance::capture_pre_files(&files);
    let outcome = match (|| -> Result<_, String> {
        let mut guard = crate::GLOBAL_GRAPH.write();
        let graph = guard
            .as_mut()
            .ok_or_else(|| "No graph loaded — run coderadar init first".to_string())?;
        graph
            .update_file(file_path, content, None)
            .map_err(|e| format!("EngineError: {e}"))
    })() {
        Ok(outcome) => outcome,
        Err(error) => {
            // Best-effort record of the rejected attempt; the mutation
            // failure itself is what the caller must see.
            let mut scratch = Value::Null;
            let outcome = crate::okf::provenance::record_mutation(
                &crate::indexed_root(),
                &crate::okf::provenance::MutationOutcome {
                    tool: "update_file",
                    targets: Vec::new(),
                    affected_files: files,
                    pre_bytes,
                    post_bytes: std::collections::BTreeMap::new(),
                    disk_status: "Restored",
                    rationale: None,
                    session_id,
                },
            );
            let _ = crate::okf::provenance::attach_report(&mut scratch, outcome);
            return Err(error);
        }
    };
    let applied = outcome.update_error.is_none();
    let quality = match outcome.parse_quality {
        crate::types::ParseQuality::Clean => "clean",
        crate::types::ParseQuality::Partial => "partial",
        crate::types::ParseQuality::Tainted => "tainted",
        crate::types::ParseQuality::Deferred => "deferred",
    };
    let mut value = json!({
        "fully_applied": outcome.parse_errors == 0,
        "entities_added": outcome.entities_added,
        "entities_removed": outcome.entities_removed,
        "affected_files": outcome.affected_files,
        "source_hash": outcome.source_hash,
        "update_error": outcome.update_error,
        "persistence_error": outcome.persistence_error,
        "blob_error": outcome.blob_error,
        "parse_quality": quality,
        "parse_errors": outcome.parse_errors,
        "elapsed_ms": outcome.elapsed_ms,
        "changed_symbols": outcome.changed_symbols.iter().map(|s| json!({
            "kind": s.kind,
            "operation": s.operation,
            "id": s.id,
            "name": s.name,
            "line": s.line,
        })).collect::<Vec<_>>(),
        "new_unresolved": outcome.new_unresolved,
        "newly_resolved": outcome.newly_resolved,
        "epoch_before": outcome.epoch_before,
        "epoch_after": outcome.epoch_after,
        "observed_at": outcome.observed_at,
        "source": outcome.source,
        "lineage": outcome.lineage,
        "blobs_stored": outcome.blobs_stored,
        "blobs_skipped_oversize": outcome.blobs_skipped_oversize,
        "blobs_skipped_excluded": outcome.blobs_skipped_excluded,
        "blobs_bytes": outcome.blobs_bytes,
    });
    let post_bytes = if applied {
        crate::okf::provenance::capture_post_files(&files)
    } else {
        std::collections::BTreeMap::new()
    };
    let outcome = crate::okf::provenance::record_mutation(
        &crate::indexed_root(),
        &crate::okf::provenance::MutationOutcome {
            tool: "update_file",
            targets: Vec::new(),
            affected_files: files,
            pre_bytes,
            post_bytes,
            disk_status: if applied { "Installed" } else { "Restored" },
            rationale: None,
            session_id,
        },
    );
    crate::okf::provenance::attach_report(&mut value, outcome)?;
    Ok(value)
}

/// Fold several `update_file` calls into one report, as the Python
/// `BatchContext` does when its context exits.
///
/// # Errors
/// Returns a message when the two input lists have different lengths or any
/// single update fails; the caller can then surface the failed file.
pub fn batch_update(files: &[String], contents: &[Option<String>]) -> Result<Value, String> {
    if files.len() != contents.len() {
        return Err(format!(
            "InvalidRequest: batch needs one content entry per file ({} files, {} contents)",
            files.len(),
            contents.len()
        ));
    }
    let mut reports = Vec::with_capacity(files.len());
    for (path, content) in files.iter().zip(contents) {
        reports.push(update_file(path, content.as_deref())?);
    }
    let quality_rank = |value: Option<&str>| match value {
        Some("partial") => 1,
        Some("tainted") => 2,
        Some("deferred") => 3,
        _ => 0,
    };
    let mut quality = 0;
    let mut fully_applied = true;
    let mut entities_added = 0i64;
    let mut entities_removed = 0i64;
    let mut parse_errors = 0i64;
    let mut elapsed_ms = 0.0f64;
    let mut affected: Vec<String> = Vec::new();
    let mut symbols: Vec<Value> = Vec::new();
    let mut unresolved: Vec<Value> = Vec::new();
    let mut resolved: Vec<Value> = Vec::new();
    let mut errors: Vec<String> = Vec::new();
    let mut epoch_before: Value = Value::Null;
    let mut epoch_after: Value = Value::Null;
    let mut blobs_stored = 0i64;
    let mut blobs_skipped_oversize = 0i64;
    let mut blobs_skipped_excluded = 0i64;
    let mut blobs_bytes = 0i64;
    for report in &reports {
        quality = quality.max(quality_rank(report["parse_quality"].as_str()));
        fully_applied &= report["fully_applied"].as_bool().unwrap_or(false);
        entities_added += report["entities_added"].as_i64().unwrap_or(0);
        entities_removed += report["entities_removed"].as_i64().unwrap_or(0);
        parse_errors += report["parse_errors"].as_i64().unwrap_or(0);
        elapsed_ms += report["elapsed_ms"].as_f64().unwrap_or(0.0);
        if let Some(rows) = report["affected_files"].as_array() {
            for row in rows {
                if let Some(text) = row.as_str() {
                    if !affected.iter().any(|value| value == text) {
                        affected.push(text.to_string());
                    }
                }
            }
        }
        for key in ["changed_symbols", "new_unresolved", "newly_resolved"] {
            let target = match key {
                "changed_symbols" => &mut symbols,
                "new_unresolved" => &mut unresolved,
                _ => &mut resolved,
            };
            if let Some(rows) = report[key].as_array() {
                target.extend(rows.iter().cloned());
            }
        }
        for key in ["update_error", "persistence_error", "blob_error"] {
            if let Some(text) = report[key].as_str() {
                if !text.is_empty() {
                    errors.push(text.to_string());
                }
            }
        }
        if epoch_before.is_null() && !report["epoch_before"].is_null() {
            epoch_before = report["epoch_before"].clone();
        }
        if !report["epoch_after"].is_null() {
            epoch_after = report["epoch_after"].clone();
        }
        blobs_stored += report["blobs_stored"].as_i64().unwrap_or(0);
        blobs_skipped_oversize += report["blobs_skipped_oversize"].as_i64().unwrap_or(0);
        blobs_skipped_excluded += report["blobs_skipped_excluded"].as_i64().unwrap_or(0);
        blobs_bytes += report["blobs_bytes"].as_i64().unwrap_or(0);
    }
    Ok(json!({
        "fully_applied": fully_applied,
        "entities_added": entities_added,
        "entities_removed": entities_removed,
        "affected_files": affected,
        "changed_symbols": symbols,
        "new_unresolved": unresolved,
        "newly_resolved": resolved,
        "parse_quality": match quality { 1 => "partial", 2 => "tainted", 3 => "deferred", _ => "clean" },
        "parse_errors": parse_errors,
        "elapsed_ms": elapsed_ms,
        "epoch_before": epoch_before,
        "epoch_after": epoch_after,
        "update_error": if errors.is_empty() { Value::Null } else { Value::String(errors.join("; ")) },
        "blobs_stored": blobs_stored,
        "blobs_skipped_oversize": blobs_skipped_oversize,
        "blobs_skipped_excluded": blobs_skipped_excluded,
        "blobs_bytes": blobs_bytes,
    }))
}

/// Snapshot the mtimes of watched files and return the changed paths.
///
/// The previous snapshot is the `stamps` object from an earlier call. An
/// empty object makes every eligible file look new.
pub fn watch_changes(paths: &[String], previous: &Value, max_bytes: u64) -> Value {
    use std::time::UNIX_EPOCH;

    fn walk(path: &std::path::Path, max_bytes: u64, found: &mut Map<String, Value>) {
        let Ok(entries) = std::fs::read_dir(path) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = path
                .file_name()
                .and_then(|value| value.to_str())
                .unwrap_or("");
            if path.is_dir() {
                if matches!(name, ".git" | ".coderadar" | "target" | "__pycache__") {
                    continue;
                }
                walk(&path, max_bytes, found);
            } else if path.is_file() {
                if let Ok(meta) = path.metadata() {
                    if meta.len() <= max_bytes {
                        if let Ok(stamp) = meta.modified() {
                            if let Ok(modified) = stamp.duration_since(UNIX_EPOCH) {
                                found.insert(
                                    path.to_string_lossy().into_owned(),
                                    json!(modified.as_millis()),
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    let mut current = Map::new();
    for root in paths {
        walk(std::path::Path::new(root), max_bytes, &mut current);
    }
    let prior = previous.as_object();
    let mut changed: Vec<String> = current
        .iter()
        .filter(|(path, stamp)| prior.and_then(|rows| rows.get(*path)) != Some(*stamp))
        .map(|(path, _)| path.clone())
        .collect();
    changed.sort();
    json!({ "changed": changed, "stamps": Value::Object(current) })
}

// ── Gemma-2 INT8 text vectors via embroider 0.17.1 ───────────────────────

/// CodeRadar's contract model/precision defaults (for its own OKFgraph DB).
pub const EMBED_MODEL: &str = "google/embeddinggemma-2";
pub const EMBED_DIMENSION: usize = 512;
pub const EMBED_PRECISION: &str = "int8";

#[cfg(feature = "embed")]
type EmbedEngine = Arc<parking_lot::Mutex<embroider::JinaV5>>;

#[cfg(feature = "embed")]
static EMBROIDER_MODELS: OnceLock<parking_lot::Mutex<HashMap<String, EmbedEngine>>> =
    OnceLock::new();

#[cfg(feature = "embed")]
fn embedding_runtime_pins() -> (String, String, String, usize) {
    let pins = crate::vector_store::active_pins();
    (
        pins.model,
        pins.precision.trim().to_string(),
        pins.device.trim().to_string(),
        pins.dimension,
    )
}

#[cfg(feature = "embed")]
fn resolve_embedding_precision(
    device: &str,
    configured: &str,
) -> Result<embroider::Precision, String> {
    let requested = if configured.trim().is_empty() {
        "int8"
    } else {
        configured.trim()
    };
    if requested == "auto" {
        return Err(
            "InvalidRequest: CodeRadar embeddings require an explicit precision pin \
             (int8 on CPU, fp16 on CUDA); 'auto' is refused rather than silently \
             falling back to fp32"
                .to_string(),
        );
    }
    let precision = embroider::Precision::parse(requested).map_err(|error| {
        format!("InvalidRequest: invalid embedding precision {requested:?}: {error}")
    })?;
    if matches!(precision, embroider::Precision::Fp32) && requested == "fp32" {
        // Explicit fp32 is never CodeRadar's requested CPU contract on the
        // default model; refuse quietly downgrading int8 to fp32.
        return Err(
            "InvalidRequest: CodeRadar's embedding contract requires int8 on CPU \
             (or fp16 on CUDA), not fp32; set [okfgraph.embedding] precision \
             explicitly to int8/fp16 for the target device"
                .to_string(),
        );
    }
    let _ = device;
    Ok(precision)
}

#[cfg(feature = "embed")]
fn open_embedding_engine(model_name: &str, dimension: usize) -> Result<EmbedEngine, String> {
    if model_name != EMBED_MODEL {
        // Support registry models only when explicitly configured; the
        // CodeRadar contract default is EmbeddingGemma-2, and unsupported
        // ids are an actionable error without fallback.
        if embroider::resolve_model(model_name).is_none() {
            return Err(format!(
                "MissingDependency: embedding model {model_name:?} is not in the \
                 embroider registry; use {EMBED_MODEL:?} (512d int8 on CPU)"
            ));
        }
    }
    let (_pinned_model, precision_setting, device_setting, _pinned_dimension) =
        embedding_runtime_pins();
    let device_str = if device_setting.is_empty() {
        "cpu".to_string()
    } else {
        device_setting
    };
    let precision = resolve_embedding_precision(&device_str, &precision_setting)?;
    let device = embroider::DeviceReq::parse(&device_str).map_err(|error| {
        format!("InvalidRequest: invalid embedding device {device_str:?}: {error}")
    })?;
    let cache_dir = std::env::var_os("CODERADAR_MODEL_CACHE")
        .or_else(|| std::env::var_os("HF_HOME"))
        .map(PathBuf::from);
    let key = format!("{model_name}|{dimension}|{precision_setting}|{device_str}");
    let models = EMBROIDER_MODELS.get_or_init(|| parking_lot::Mutex::new(HashMap::new()));
    if let Some(engine) = models.lock().get(&key) {
        return Ok(Arc::clone(engine));
    }
    let engine = embroider::JinaV5::open(
        model_name, None, cache_dir, dimension, device, None, precision, false,
    )
    .map_err(|error| {
        format!(
            "MissingDependency: embroider could not load {model_name:?} \
             ({dimension}d, precision {precision_setting}, device {device_str}): {error:#}; \
             ensure the pinned model artifact is cached or fetchable"
        )
    })?;
    let engine = Arc::new(parking_lot::Mutex::new(engine));
    models.lock().insert(key, Arc::clone(&engine));
    Ok(engine)
}

#[cfg(feature = "embed")]
fn embedding_model_checked(model_name: &str, dimension: usize) -> Result<EmbedEngine, String> {
    open_embedding_engine(model_name, dimension)
}

/// DR-11 preprocessing version. Bumped to 2 for Gemma-2/BLAKE3 keys: old
/// `#pp1#` keys miss and re-embed once, never silently reuse old vectors.
pub const EMBED_PREPROCESS_VERSION: u32 = 2;

/// The text that gets embedded for one entity (DR-11 embed-what).
///
/// Functions, classes and modules embed `signature + docstring`; anything
/// else embeds `signature or name`. Bodies stay unembedded on purpose.
pub fn embed_body(entity: &Value, kind: &str) -> String {
    let field =
        |name: &str| -> &str { entity.get(name).and_then(Value::as_str).unwrap_or_default() };
    let signature = field("signature");
    let name = field("name");
    if matches!(kind, "function" | "class" | "module") {
        let doc = field("docstring");
        if doc.trim().is_empty() {
            if signature.is_empty() {
                name.to_string()
            } else {
                signature.to_string()
            }
        } else {
            format!(
                "{signature}
{doc}"
            )
            .trim()
            .to_string()
        }
    } else if signature.is_empty() {
        name.to_string()
    } else {
        signature.to_string()
    }
}

/// The dedup key stored as `embedding_hash`: `{model}#pp{N}#{blake3_hex}`.
pub fn embed_cache_key(body_hash: &str, model_id: &str) -> String {
    format!("{model_id}#pp{EMBED_PREPROCESS_VERSION}#{body_hash}")
}

/// The model id baked into a stored key (`None` for legacy bare hashes).
pub fn stored_key_model(stored_hash: &str) -> Option<String> {
    let (model, _) = stored_hash.split_once('#')?;
    if model.is_empty() {
        None
    } else {
        Some(model.to_string())
    }
}

/// BLAKE3 embed-body dedup digest (`coderadar.embed_body.v1`) in lowercase
/// 64-char hex. Used for DR-11 embedding cache keys.
pub fn content_hash(data: &[u8]) -> String {
    crate::okf::hash::hex_lower(&crate::okf::hash::embed_body_hash_bytes(data))
}

/// Embed a batch with content-addressed dedup (DR-11 §13.1).
///
/// Returns `{vectors, metrics}`: `vectors[i]` is `null` for a cache hit and
/// the vector for a miss; `metrics` counts hits, misses and generated
/// vectors. Cache hits compare the stored `embedding_hash` against the
/// caller's hash, so an edited body re-embeds exactly once.
///
/// # Errors
/// Returns the model/engine error when a miss cannot be embedded.
#[expect(
    clippy::too_many_arguments,
    reason = "one call carries the batch and its cache keys"
)]
pub fn embedding_batch(
    snap: &ProjectedGraph,
    model_name: &str,
    ids: &[String],
    bodies: &[String],
    hashes: &[String],
    batch_size: usize,
    dimension: usize,
    max_body_tokens: usize,
    deterministic: bool,
) -> Result<Value, String> {
    let pins = crate::vector_store::active_pins();
    if model_name != pins.model {
        return Err(format!(
            "InvalidRequest: embedding model {model_name:?} differs from configured pin {:?}; \
             refusing mixed vector spaces",
            pins.model
        ));
    }
    if dimension != pins.dimension {
        return Err(format!(
            "InvalidRequest: embedding dimension mismatch: requested {dimension}-dim, \
             configured {} (model switch? recompute from clean)",
            pins.dimension
        ));
    }
    let mut slots: Vec<Option<Vec<f64>>> = vec![None; ids.len()];
    let mut misses: Vec<usize> = Vec::new();
    let mut hits = 0usize;
    for (index, id) in ids.iter().enumerate() {
        let cached = entity_json(snap, id).is_some_and(|entity| {
            entity
                .get("has_embedding")
                .and_then(Value::as_bool)
                .unwrap_or(false)
                && entity.get("embedding_hash").and_then(Value::as_str)
                    == hashes.get(index).map(String::as_str)
        });
        if cached {
            hits += 1;
        } else {
            misses.push(index);
        }
    }
    if !misses.is_empty() {
        let limit = max_body_tokens.saturating_mul(4);
        let texts: Vec<String> = misses
            .iter()
            .map(|index| {
                bodies
                    .get(*index)
                    .map(|body| body.chars().take(limit).collect())
                    .unwrap_or_default()
            })
            .collect();
        let vectors =
            embed_texts_checked(model_name, &texts, batch_size, dimension, deterministic)?;
        for (slot, vector) in misses.iter().zip(vectors) {
            slots[*slot] = Some(vector);
        }
    }
    Ok(json!({
        "vectors": slots,
        "metrics": {
            "cache_hit": hits,
            "cache_miss": misses.len(),
            "generated": misses.len(),
        },
    }))
}

/// Embed text with the CodeRadar-pinned Gemma-2 model via embroider.
///
/// Vectors are produced as `f32` by embroider and widened to `f64` for the
/// in-memory projection. Default pins are `google/embeddinggemma-2`, 512d,
/// CPU `int8` (CUDA `fp16` when explicitly configured); there is no PyTorch
/// or silent fp32 fallback.
///
/// # Errors
/// Returns an explicit error for an unsupported model, missing/invalid
/// precision pin, or an unavailable model artifact; never substitutes zero
/// vectors.
pub fn embed_texts(
    model_name: &str,
    texts: &[String],
    batch_size: usize,
) -> Result<Vec<Vec<f64>>, String> {
    let dimension = crate::vector_store::active_pins().dimension;
    embed_texts_with_dimension(model_name, texts, batch_size, dimension)
}

/// Like [`embed_texts`] with an explicit expected width.
pub fn embed_texts_with_dimension(
    model_name: &str,
    texts: &[String],
    batch_size: usize,
    dimension: usize,
) -> Result<Vec<Vec<f64>>, String> {
    let config = crate::active_config();
    embed_texts_with_dimension_for(model_name, texts, batch_size, dimension, &config)
}

/// Embed a batch with explicit model/runtime config (HTTP lane pin isolation).
pub fn embed_texts_with_dimension_for(
    model_name: &str,
    texts: &[String],
    batch_size: usize,
    dimension: usize,
    config: &crate::graph::GraphConfig,
) -> Result<Vec<Vec<f64>>, String> {
    if texts.is_empty() {
        return Ok(Vec::new());
    }
    if let Some(external) = crate::http_embed::external_from_config(config) {
        let mut all: Vec<Vec<f64>> = Vec::with_capacity(texts.len());
        for slice in texts.chunks(batch_size.max(1)) {
            let vectors = crate::http_embed::embed_batch(
                &external, model_name, slice, "Document", dimension,
            )?;
            all.extend(vectors);
        }
        return Ok(all);
    }
    #[cfg(feature = "embed")]
    {
        let engine = embedding_model_checked(model_name, dimension)?;
        let mut all: Vec<Vec<f64>> = Vec::with_capacity(texts.len());
        let chunk = batch_size.max(1);
        for slice in texts.chunks(chunk) {
            let vectors = engine
                .lock()
                .encode_many(slice, "Document")
                .map_err(|error| format!("EngineError: embroider embedding failed: {error:#}"))?;
            for vector in vectors {
                all.push(vector.into_iter().map(f64::from).collect());
            }
        }
        Ok(all)
    }
    #[cfg(not(feature = "embed"))]
    {
        let _ = (model_name, batch_size);
        Err(
            "MissingDependency: in-process embeddings require the `embed` feature; \
             configure [embedding] endpoint_url for the HTTP embedding lane"
                .to_string(),
        )
    }
}

/// Embed a search query using the same engine and the `Query` task prompt
/// (matching OKFgraph's Gemma-2 text contract). When
/// `CODERADAR_DETERMINISTIC_EMBEDDINGS=1` is set, returns the deterministic
/// hashing vector instead of loading the model.
pub fn embed_query_text(
    model_name: &str,
    query: &str,
    dimension: usize,
) -> Result<Vec<f64>, String> {
    let config = crate::active_config();
    embed_query_text_for(model_name, query, dimension, &config)
}

/// Embed one query using an explicit configuration's HTTP lane settings.
pub fn embed_query_text_for(
    model_name: &str,
    query: &str,
    dimension: usize,
    config: &crate::graph::GraphConfig,
) -> Result<Vec<f64>, String> {
    if deterministic_embeddings_enabled() {
        return Ok(deterministic_vector(query, dimension));
    }
    if let Some(external) = crate::http_embed::external_from_config(config) {
        let vectors = crate::http_embed::embed_batch(
            &external,
            model_name,
            &[query.to_string()],
            "Query",
            dimension,
        )?;
        return Ok(vectors.into_iter().next().unwrap_or_default());
    }
    #[cfg(feature = "embed")]
    {
        let engine = embedding_model_checked(model_name, dimension)?;
        let vector = engine
            .lock()
            .encode_one(query, "Query")
            .map_err(|error| format!("EngineError: embroider embedding failed: {error:#}"))?;
        Ok(vector.into_iter().map(f64::from).collect())
    }
    #[cfg(not(feature = "embed"))]
    {
        let _ = model_name;
        Err(
            "MissingDependency: in-process embeddings require the `embed` feature; \
             configure [embedding] endpoint_url for the HTTP embedding lane"
                .to_string(),
        )
    }
}

/// Whether the explicit deterministic hashing fallback is enabled.
pub fn deterministic_embeddings_enabled() -> bool {
    std::env::var("CODERADAR_DETERMINISTIC_EMBEDDINGS").as_deref() == Ok("1")
}

fn deterministic_vector(text: &str, dimension: usize) -> Vec<f64> {
    use std::hash::{Hash, Hasher};

    let mut vector = vec![0.0f64; dimension.max(1)];
    let width = vector.len();
    for token in text
        .split(|c: char| !c.is_alphanumeric() && c != '_')
        .filter(|token| !token.is_empty())
    {
        let lowered = token.to_lowercase();
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        lowered.hash(&mut hasher);
        vector[hasher.finish() as usize % width] += 1.0;
        let mut bigram_hasher = std::collections::hash_map::DefaultHasher::new();
        format!("{lowered}#").hash(&mut bigram_hasher);
        vector[bigram_hasher.finish() as usize % width] += 0.25;
    }
    vector
}

/// Embed with an explicit dimension contract and an opt-out fallback.
///
/// `deterministic` is selected only by `CODERADAR_DETERMINISTIC_EMBEDDINGS=1`;
/// it is not vector-compatible with Python and must be an explicit choice.
///
/// # Errors
/// Returns a message when the model cannot load or produces the wrong width.
pub fn embed_texts_checked(
    model_name: &str,
    texts: &[String],
    batch_size: usize,
    dimension: usize,
    deterministic: bool,
) -> Result<Vec<Vec<f64>>, String> {
    let config = crate::active_config();
    embed_texts_checked_for(
        model_name,
        texts,
        batch_size,
        dimension,
        deterministic,
        &config,
    )
}

/// [`embed_texts_checked`] with an explicit configuration for the HTTP lane.
pub fn embed_texts_checked_for(
    model_name: &str,
    texts: &[String],
    batch_size: usize,
    dimension: usize,
    deterministic: bool,
    config: &crate::graph::GraphConfig,
) -> Result<Vec<Vec<f64>>, String> {
    if deterministic {
        return Ok(texts
            .iter()
            .map(|text| deterministic_vector(text, dimension))
            .collect());
    }
    let vectors = embed_texts_with_dimension_for(model_name, texts, batch_size, dimension, config)?;
    for vector in &vectors {
        if vector.len() != dimension {
            return Err(format!(
                "EngineError: model {model_name:?} produced {}-dimensional vectors; \
                 store expects {dimension}",
                vector.len()
            ));
        }
    }
    Ok(vectors)
}

// ── Unit 12: embedding-backed search (pure Rust) ─────────────────────────

pub(crate) fn materialize_scored_ids(
    snap: &ProjectedGraph,
    mut scored: Vec<(String, f64)>,
    top_k: usize,
) -> Value {
    // Deterministic order: similarity desc, id asc.
    scored.sort_by(|a, b| {
        b.1.partial_cmp(&a.1)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.0.cmp(&b.0))
    });
    scored.truncate(top_k);
    let rows: Vec<Value> = scored
        .into_iter()
        .filter_map(|(id, similarity)| {
            let mut row = entity_json(snap, &id)?;
            if let Some(map) = row.as_object_mut() {
                insert(map, "similarity", similarity);
            }
            Some(row)
        })
        .collect();
    json!(rows)
}

fn search_similar_scored(query: &[f64], top_k: usize) -> Result<Vec<(String, f64)>, String> {
    let pins = crate::vector_store::active_pins();
    let kind = crate::vector_store::store_kind(&pins)?;
    let top_k = top_k.clamp(1, 50);
    match kind {
        crate::vector_store::StoreKind::Okfgraph => {
            let bridge = crate::vector_store::required_bridge(Some(&crate::indexed_root()))?;
            crate::vector_store::search_okfgraph(&bridge, query, top_k)
        }
        crate::vector_store::StoreKind::Local => {
            crate::vector_store::search_local(&crate::indexed_root(), query, top_k)
        }
    }
}

/// Search the configured vector store (OKFgraph or local disposable cache)
/// with a ready query vector, returning materialized entity rows.
pub fn search_similar_vec(query: &[f64], top_k: usize) -> Result<Value, String> {
    let guard = crate::GLOBAL_GRAPH.read();
    let graph = guard
        .as_ref()
        .ok_or_else(|| "No graph loaded — run coderadar init first".to_string())?;
    let snap = graph.snapshot();
    let scored = search_similar_scored(query, top_k)?;
    Ok(materialize_scored_ids(&snap, scored, top_k.clamp(1, 50)))
}

/// Fuse the in-memory BM25 lexical arm and the configured vector store arm
/// with reciprocal rank fusion (RRF_K=60, depth max(5*top_k,50)).
pub fn search_hybrid_vec(
    model: &str,
    text: &str,
    query: &[f64],
    top_k: usize,
) -> Result<Value, String> {
    let guard = crate::GLOBAL_GRAPH.read();
    let graph = guard
        .as_ref()
        .ok_or_else(|| "No graph loaded — run coderadar init first".to_string())?;
    let snap = graph.snapshot();
    let pins = crate::vector_store::active_pins();
    if model != pins.model {
        return Err(format!(
            "InvalidRequest: search_hybrid model {model:?} differs from configured pin {:?}; \
             refusing mixed embedding spaces",
            pins.model
        ));
    }
    let top_k = top_k.clamp(1, 50);
    let depth = (top_k * 5).max(50);
    let keyword: Vec<String> = graph
        .lexical_index()
        .search(text, depth, false)
        .into_iter()
        .map(|(id, _)| id)
        .collect();
    let vector: Vec<String> = search_similar_scored(query, depth)?
        .into_iter()
        .map(|(id, _)| id)
        .collect();
    search_hybrid_fuse(&snap, &keyword, &vector, top_k)
}

/// Reciprocal-rank fusion of keyword and vector id lists over one snapshot.
pub(crate) fn search_hybrid_fuse(
    snap: &ProjectedGraph,
    keyword: &[String],
    vector: &[String],
    top_k: usize,
) -> Result<Value, String> {
    const RRF_K: usize = 60;
    let mut scores: std::collections::HashMap<String, f64> = std::collections::HashMap::new();
    let mut vector_rank: std::collections::HashMap<String, usize> =
        std::collections::HashMap::new();
    let mut keyword_rank: std::collections::HashMap<String, usize> =
        std::collections::HashMap::new();
    for (rank, id) in vector.iter().enumerate() {
        *scores.entry(id.clone()).or_insert(0.0) += 1.0 / ((RRF_K + rank + 1) as f64);
        vector_rank.entry(id.clone()).or_insert(rank + 1);
    }
    for (rank, id) in keyword.iter().enumerate() {
        *scores.entry(id.clone()).or_insert(0.0) += 1.0 / ((RRF_K + rank + 1) as f64);
        keyword_rank.entry(id.clone()).or_insert(rank + 1);
    }
    let mut fused: Vec<(String, f64)> = scores.into_iter().collect();
    fused.sort_by(|a, b| {
        b.1.partial_cmp(&a.1)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.0.cmp(&b.0))
    });
    fused.truncate(top_k);
    let rows: Vec<Value> = fused
        .into_iter()
        .filter_map(|(id, score)| {
            let mut row = entity_json(snap, &id)?;
            if let Some(map) = row.as_object_mut() {
                insert(map, "score", score);
                match vector_rank.get(&id) {
                    Some(rank) => insert(map, "vector_rank", *rank as u64),
                    None => insert(map, "vector_rank", Value::Null),
                }
                match keyword_rank.get(&id) {
                    Some(rank) => insert(map, "keyword_rank", *rank as u64),
                    None => insert(map, "keyword_rank", Value::Null),
                }
            }
            Some(row)
        })
        .collect();
    Ok(json!(rows))
}

/// Write a batch of vectors into the projection (one clone, not one per row).
pub fn set_embeddings(entries: Vec<(String, Vec<f64>, String)>) -> Result<Value, String> {
    let mut guard = crate::GLOBAL_GRAPH.write();
    let graph = guard
        .as_mut()
        .ok_or_else(|| "No graph loaded — run coderadar analyze first".to_string())?;
    let (applied, missing) = graph
        .set_embeddings_bulk(entries)
        .map_err(|e| e.to_string())?;
    Ok(json!({"applied": applied, "missing": missing}))
}

/// Clear every embedding vector (model-switch maintenance).
pub fn clear_embeddings() -> Result<Value, String> {
    let mut guard = crate::GLOBAL_GRAPH.write();
    let graph = guard
        .as_mut()
        .ok_or_else(|| "No graph loaded — run coderadar analyze first".to_string())?;
    Ok(json!({"cleared": graph.clear_all_embeddings()}))
}

/// Persist vector rows to the configured store (OKFgraph default, or the
/// local disposable `.coderadar/cache/vectors.bin` with `embedding.store = "local"`).
pub fn persist_embeddings(model: &str, entries: Vec<(String, String)>) -> Result<Value, String> {
    let guard = crate::GLOBAL_GRAPH.read();
    let graph = guard
        .as_ref()
        .ok_or_else(|| "No graph loaded — run coderadar analyze first".to_string())?;
    let snap = graph.snapshot();
    crate::vector_store::persist_vectors(model, &entries, &snap)
}

/// Collect `(id, embed_text, content_hash)` for every indexable entity.
pub fn embedding_targets() -> Result<Vec<(String, String, String)>, String> {
    let guard = crate::GLOBAL_GRAPH.read();
    let graph = guard
        .as_ref()
        .ok_or_else(|| "No graph loaded — run coderadar init first".to_string())?;
    let snap = graph.snapshot();
    let model = crate::vector_store::active_pins().model;
    let mut out = Vec::new();
    let mut collect = |id: &crate::types::EntityId, kind: &str| {
        let Some(value) = entity_json(&snap, id) else {
            return;
        };
        let body = embed_body(&value, kind);
        let key = embed_cache_key(&crate::okf::hash::embed_body_hash_hex(&body), &model);
        out.push((id.to_string(), body, key));
    };
    for id in snap.functions.keys() {
        collect(id, "function");
    }
    for id in snap.classes.keys() {
        collect(id, "class");
    }
    for id in snap.modules.keys() {
        collect(id, "module");
    }
    for id in snap.imports.keys() {
        collect(id, "import");
    }
    for id in snap.constants.keys() {
        collect(id, "constant");
    }
    for id in snap.type_aliases.keys() {
        collect(id, "type_alias");
    }
    Ok(out)
}

/// Sorted, de-duplicated unresolved call targets for one entity.
pub fn unresolved_targets(entity_id: &str) -> Vec<String> {
    let guard = crate::GLOBAL_GRAPH.read();
    let Some(graph) = guard.as_ref() else {
        return Vec::new();
    };
    let snap = graph.snapshot();
    crate::graph::CodeGraph::list_unresolved_targets(&snap, entity_id)
}

/// Snapshot-explicit unresolved call targets for one entity.
pub fn unresolved_targets_in(snap: &ProjectedGraph, entity_id: &str) -> Vec<String> {
    crate::graph::CodeGraph::list_unresolved_targets(snap, entity_id)
}

/// Ambiguous base-class findings as plain JSON rows.
pub fn ambiguous_base_details() -> Vec<Value> {
    let guard = crate::GLOBAL_GRAPH.read();
    let Some(graph) = guard.as_ref() else {
        return Vec::new();
    };
    let snap = graph.snapshot();
    ambiguous_base_details_in(&snap)
}

/// Snapshot-explicit ambiguous base-class findings.
pub fn ambiguous_base_details_in(snap: &ProjectedGraph) -> Vec<Value> {
    snap.ambiguous_bases
        .iter()
        .map(|a| {
            json!({
                "class": a.class_name,
                "base": a.base_name,
                "candidates": a.candidates.clone(),
            })
        })
        .collect()
}

// ── Issue & PR Intelligence (offline workflow contracts) ────────────────

/// Typed semantic PR brief for `root`.
pub fn pr_brief(
    root: &str,
    options: crate::workflow::PrBriefOptions,
) -> Result<crate::workflow::PrBrief, String> {
    crate::workflow::build_pr_brief(Path::new(root), &options)
}

/// JSON form of the semantic PR brief (`schema_version = 1`).
pub fn pr_brief_json(
    root: &str,
    options: crate::workflow::PrBriefOptions,
) -> Result<Value, String> {
    pr_brief(root, options)?.to_json()
}

/// Markdown form of the semantic PR brief.
pub fn pr_brief_markdown(
    root: &str,
    options: crate::workflow::PrBriefOptions,
) -> Result<String, String> {
    Ok(pr_brief(root, options)?.to_markdown())
}

/// Typed pre-PR policy gate for `root`.
pub fn pr_check(
    root: &str,
    options: crate::workflow::PrCheckOptions,
) -> Result<crate::workflow::PrCheckReport, String> {
    crate::workflow::build_pr_check(Path::new(root), &options)
}

/// JSON form of the pre-PR policy gate (`schema_version = 1`).
pub fn pr_check_json(
    root: &str,
    options: crate::workflow::PrCheckOptions,
) -> Result<Value, String> {
    pr_check(root, options)?.to_json()
}

/// Plain-text form of the pre-PR policy gate.
pub fn pr_check_text(
    root: &str,
    options: crate::workflow::PrCheckOptions,
) -> Result<String, String> {
    Ok(pr_check(root, options)?.to_text())
}

/// Typed symbol-anchored issue draft for `root`.
pub fn issue_draft(
    root: &str,
    options: crate::workflow::IssueDraftOptions,
) -> Result<crate::workflow::IssueDraft, String> {
    crate::workflow::build_issue_draft(Path::new(root), &options)
}

/// JSON form of the issue draft.
pub fn issue_draft_json(
    root: &str,
    options: crate::workflow::IssueDraftOptions,
) -> Result<Value, String> {
    issue_draft(root, options)?.to_json()
}

/// Markdown form of the issue draft.
pub fn issue_draft_markdown(
    root: &str,
    options: crate::workflow::IssueDraftOptions,
) -> Result<String, String> {
    let compact = options.compact;
    let draft = issue_draft(root, options)?;
    Ok(if compact {
        draft.to_markdown_compact()
    } else {
        draft.to_markdown()
    })
}

/// Typed findings-to-issue export for `root`.
pub fn issue_from_diff(
    root: &str,
    options: crate::workflow::IssueFromDiffOptions,
) -> Result<crate::workflow::IssueFromDiffReport, String> {
    crate::workflow::build_issue_from_diff(Path::new(root), &options)
}

/// JSON form of the findings-to-issue export.
pub fn issue_from_diff_json(
    root: &str,
    options: crate::workflow::IssueFromDiffOptions,
) -> Result<Value, String> {
    issue_from_diff(root, options)?.to_json()
}

/// Markdown form of the findings-to-issue export.
pub fn issue_from_diff_markdown(
    root: &str,
    options: crate::workflow::IssueFromDiffOptions,
) -> Result<String, String> {
    let compact = options.draft.compact;
    let report = issue_from_diff(root, options)?;
    Ok(if compact {
        report.to_markdown_compact()
    } else {
        report.to_markdown()
    })
}

/// File an issue draft on GitHub through `gh`. A dry run unless
/// `options.dry_run` is `false`; needs `[github].allow_create`.
pub fn issue_create(
    root: &str,
    options: crate::workflow::IssueCreateOptions,
) -> Result<crate::workflow::FilingReport, String> {
    crate::workflow::create_issue(Path::new(root), &options)
}

/// Open a pull request on GitHub through `gh`. A dry run unless
/// `options.dry_run` is `false`; needs `[github].allow_create` and a pushed
/// branch.
pub fn pr_create(
    root: &str,
    options: crate::workflow::PrCreateOptions,
) -> Result<crate::workflow::FilingReport, String> {
    crate::workflow::create_pr(Path::new(root), &options)
}

// ── Unit 14: git-sync primitives (pure Rust) ────────────────────────────

pub fn branch_plan(repo: &str, parent_ref: &str) -> Result<Vec<Value>, String> {
    let parent_ref = if parent_ref.trim().is_empty() {
        resolve_parent_ref(repo, None)?
    } else {
        parent_ref.to_string()
    };
    let entries = crate::fs::git::branch_plan(repo, &parent_ref)
        .map_err(|e| format!("branch plan failed: {e:?}"))?;
    Ok(entries
        .into_iter()
        .map(|e| {
            json!({
                "name": e.name,
                "tip": e.tip,
                "merged": e.merged,
                "ahead": e.ahead,
                "behind": e.behind,
                "fork_point": e.fork_point,
                "parent_drift": e.parent_drift,
                "remote": e.remote,
            })
        })
        .collect())
}

pub fn git_head(repo: &str) -> Result<Value, String> {
    let head = crate::fs::git::head_info(repo).map_err(|e| format!("git head failed: {e:?}"))?;
    let unborn = head.sha.is_none() && head.branch.is_none();
    Ok(json!({
        "branch": head.branch,
        "sha": head.sha,
        "detached": head.branch.is_none() && head.sha.is_some(),
        "unborn": unborn,
        "head_ref": head.head_ref,
    }))
}

pub fn git_workdir_changes(repo: &str, sha: &str) -> Result<Vec<Value>, String> {
    let changes = crate::fs::git::workdir_changes(repo, sha)
        .map_err(|e| format!("git workdir changes failed: {e:?}"))?;
    Ok(changes
        .into_iter()
        .map(|c| json!({"path": c.path, "in_tree": c.in_tree, "in_workdir": c.in_workdir}))
        .collect())
}

pub fn git_blob_text(repo: &str, sha: &str, path: &str) -> Result<String, String> {
    let bytes = crate::fs::git::blob_bytes(repo, sha, std::path::Path::new(path))
        .map_err(|e| format!("git blob failed: {e:?}"))?;
    String::from_utf8(bytes).map_err(|_| format!("{path} at {sha} is not UTF-8"))
}

fn allow_write() -> bool {
    crate::active_config().git.allow_write
}

fn map_write(value: Result<Value, crate::fs::git_write::GitWriteError>) -> Result<Value, String> {
    value.map_err(|error| error.to_string())
}

/// Rich Git diagnostics: branch/OID, dirty files, mark/checkpoint counts and
/// the write gate state.
pub fn git_status(repo: &str) -> Result<Value, String> {
    map_write(crate::fs::git_write::status(repo, allow_write()))
}

/// Repository initialization via `gix::init`.
pub fn git_init(path: &str, default_branch: Option<&str>, dry_run: bool) -> Result<Value, String> {
    map_write(crate::fs::git_write::init_repo(
        path,
        default_branch,
        dry_run,
        allow_write(),
    ))
}

pub fn git_branch_create(
    repo: &str,
    name: &str,
    start_point: Option<&str>,
    force: bool,
    dry_run: bool,
) -> Result<Value, String> {
    map_write(crate::fs::git_write::create_branch(
        repo,
        name,
        start_point,
        force,
        dry_run,
        allow_write(),
    ))
}

pub fn git_branch_rename(
    repo: &str,
    old_name: &str,
    new_name: &str,
    force: bool,
    dry_run: bool,
) -> Result<Value, String> {
    map_write(crate::fs::git_write::rename_branch(
        repo,
        old_name,
        new_name,
        force,
        dry_run,
        allow_write(),
    ))
}

pub fn git_branch_delete(
    repo: &str,
    name: &str,
    force: bool,
    dry_run: bool,
) -> Result<Value, String> {
    map_write(crate::fs::git_write::delete_branch(
        repo,
        name,
        force,
        dry_run,
        allow_write(),
    ))
}

pub fn git_tag_list(repo: &str) -> Result<Vec<Value>, String> {
    crate::fs::git_write::list_tags(repo).map_err(|error| error.to_string())
}

pub fn git_tag_create(
    repo: &str,
    name: &str,
    target: Option<&str>,
    message: Option<&str>,
    force: bool,
    dry_run: bool,
) -> Result<Value, String> {
    map_write(crate::fs::git_write::create_tag(
        repo,
        name,
        target,
        message,
        force,
        dry_run,
        allow_write(),
    ))
}

pub fn git_tag_delete(repo: &str, name: &str, dry_run: bool) -> Result<Value, String> {
    map_write(crate::fs::git_write::delete_tag(
        repo,
        name,
        dry_run,
        allow_write(),
    ))
}

pub fn git_mark_list(repo: &str) -> Result<Vec<Value>, String> {
    crate::fs::git_write::list_marks(repo).map_err(|error| error.to_string())
}

pub fn git_mark_resolve(repo: &str, name: &str) -> Result<Value, String> {
    crate::fs::git_write::resolve_mark(repo, name).map_err(|error| error.to_string())
}

pub fn git_mark_create(
    repo: &str,
    name: &str,
    target: Option<&str>,
    message: Option<&str>,
    force: bool,
    dry_run: bool,
) -> Result<Value, String> {
    map_write(crate::fs::git_write::create_mark(
        repo,
        name,
        target,
        message,
        force,
        dry_run,
        allow_write(),
    ))
}

pub fn git_mark_delete(repo: &str, name: &str, dry_run: bool) -> Result<Value, String> {
    map_write(crate::fs::git_write::delete_mark(
        repo,
        name,
        dry_run,
        allow_write(),
    ))
}

pub fn git_checkpoint_create(
    repo: &str,
    id: Option<&str>,
    message: Option<&str>,
    dry_run: bool,
) -> Result<Value, String> {
    map_write(crate::fs::git_write::create_checkpoint(
        repo,
        id,
        message,
        dry_run,
        allow_write(),
    ))
}

pub fn git_checkpoint_list(repo: &str) -> Result<Vec<Value>, String> {
    crate::fs::git_write::list_checkpoints(repo).map_err(|error| error.to_string())
}

pub fn git_checkpoint_delete(repo: &str, id: &str, dry_run: bool) -> Result<Value, String> {
    map_write(crate::fs::git_write::delete_checkpoint(
        repo,
        id,
        dry_run,
        allow_write(),
    ))
}

pub fn git_checkpoint_prune(repo: &str, keep: usize, dry_run: bool) -> Result<Value, String> {
    map_write(crate::fs::git_write::prune_checkpoints(
        repo,
        keep,
        dry_run,
        allow_write(),
    ))
}

pub fn git_commit(
    repo: &str,
    message: &str,
    paths: Option<Vec<String>>,
    dry_run: bool,
) -> Result<Value, String> {
    map_write(crate::fs::git_write::commit(
        repo,
        message,
        paths,
        dry_run,
        allow_write(),
    ))
}

pub fn git_switch(
    repo: &str,
    branch: &str,
    keep_dirty: bool,
    create: bool,
    start_point: Option<&str>,
    dry_run: bool,
) -> Result<Value, String> {
    map_write(crate::fs::git_write::switch_branch(
        repo,
        branch,
        keep_dirty,
        create,
        start_point,
        dry_run,
        allow_write(),
    ))
}

pub fn git_merge(
    repo: &str,
    target: &str,
    message: Option<&str>,
    dry_run: bool,
) -> Result<Value, String> {
    map_write(crate::fs::git_write::merge_branch(
        repo,
        target,
        message,
        dry_run,
        allow_write(),
    ))
}

pub fn git_reset_soft(repo: &str, target: &str, dry_run: bool) -> Result<Value, String> {
    map_write(crate::fs::git_write::reset_soft(
        repo,
        target,
        dry_run,
        allow_write(),
    ))
}

pub fn git_cherry_pick(repo: &str, rev: &str, dry_run: bool) -> Result<Value, String> {
    map_write(crate::fs::git_write::cherry_pick(
        repo,
        rev,
        dry_run,
        allow_write(),
    ))
}

pub fn git_revert(repo: &str, rev: &str, dry_run: bool) -> Result<Value, String> {
    map_write(crate::fs::git_write::revert(
        repo,
        rev,
        dry_run,
        allow_write(),
    ))
}

pub fn git_rebase(repo: &str, onto: &str, flatten: bool, dry_run: bool) -> Result<Value, String> {
    map_write(crate::fs::git_write::rebase(
        repo,
        onto,
        flatten,
        dry_run,
        allow_write(),
    ))
}

pub fn git_reset_hard(repo: &str, target: &str, dry_run: bool) -> Result<Value, String> {
    map_write(crate::fs::git_write::reset_hard(
        repo,
        target,
        dry_run,
        allow_write(),
    ))
}

pub fn git_clean(
    repo: &str,
    include_ignored: bool,
    force: bool,
    dry_run: bool,
) -> Result<Value, String> {
    map_write(crate::fs::git_write::clean(
        repo,
        include_ignored,
        force,
        dry_run,
        allow_write(),
    ))
}

pub fn git_checkpoint_restore(repo: &str, id: &str, dry_run: bool) -> Result<Value, String> {
    map_write(crate::fs::git_write::restore_checkpoint(
        repo,
        id,
        dry_run,
        allow_write(),
    ))
}

pub fn git_stash_list(repo: &str) -> Result<Vec<Value>, String> {
    crate::fs::git_write::list_stashes(repo).map_err(|error| error.to_string())
}

pub fn git_stash_push(repo: &str, message: Option<&str>, dry_run: bool) -> Result<Value, String> {
    map_write(crate::fs::git_write::stash_push(
        repo,
        message,
        dry_run,
        allow_write(),
    ))
}

pub fn git_stash_apply(repo: &str, id: Option<&str>, dry_run: bool) -> Result<Value, String> {
    map_write(crate::fs::git_write::stash_apply(
        repo,
        id,
        false,
        dry_run,
        allow_write(),
    ))
}

pub fn git_stash_pop(repo: &str, id: Option<&str>, dry_run: bool) -> Result<Value, String> {
    map_write(crate::fs::git_write::stash_apply(
        repo,
        id,
        true,
        dry_run,
        allow_write(),
    ))
}

pub fn git_stash_drop(repo: &str, id: Option<&str>, dry_run: bool) -> Result<Value, String> {
    map_write(crate::fs::git_write::stash_drop(
        repo,
        id,
        dry_run,
        allow_write(),
    ))
}

/// Observe Git state, emit pick-up events, invalidate the disposable cache
/// when HEAD moved/switched and persist the snapshot (plan phase 1).
pub fn git_sync_state(repo: &str) -> Result<Value, String> {
    let observation = crate::fs::git_state::observe(repo)?;
    Ok(json!({
        "repo": repo,
        "head": {
            "branch": observation.head.branch,
            "sha": observation.head.sha,
            "detached": observation.head.branch.is_none() && observation.head.sha.is_some(),
            "unborn": observation.head.sha.is_none() && observation.head.branch.is_none(),
            "head_ref": observation.head.head_ref,
        },
        "checkout": observation.head.branch,
        "previous": {
            "checkout": observation.previous.head_ref.as_ref().and_then(|name| name.strip_prefix("refs/heads/")).map(str::to_string).or_else(|| observation.previous.branch.clone()),
            "head": observation.previous.head_oid,
            "head_ref": observation.previous.head_ref,
        },
        "head_moved": observation.head_moved,
        "checkout_changed": observation.checkout_changed,
        "events": observation.events,
        "cache_invalidated": observation.cache_invalidated,
        "state_path": observation.state_path.display().to_string(),
        "dirty": observation.dirty,
        "empty": observation.head.sha.is_none(),
    }))
}

/// Sync one file as an observation write (source + lineage preserved).
pub fn update_file_observed(
    file_path: &str,
    content: Option<&str>,
    source: &str,
    lineage: Option<&str>,
) -> Result<Value, String> {
    let observation = crate::storage::ObservationSource {
        source,
        tool: None,
        plan_id: None,
        attempt_id: None,
        lineage,
    };
    let outcome = {
        let guard = crate::GLOBAL_GRAPH.read();
        let graph = guard
            .as_ref()
            .ok_or_else(|| "No graph loaded — run coderadar init first".to_string())?;
        graph
            .update_file_observed(file_path, content, None, &observation)
            .map_err(|e| format!("EngineError: {e}"))?
    };
    let quality = match outcome.parse_quality {
        crate::types::ParseQuality::Clean => "clean",
        crate::types::ParseQuality::Partial => "partial",
        crate::types::ParseQuality::Tainted => "tainted",
        crate::types::ParseQuality::Deferred => "deferred",
    };
    Ok(json!({
        "fully_applied": outcome.parse_errors == 0,
        "source_hash": outcome.source_hash,
        "entities_added": outcome.entities_added,
        "entities_removed": outcome.entities_removed,
        "affected_files": outcome.affected_files,
        "parse_quality": quality,
        "parse_errors": outcome.parse_errors,
        "observed_at": outcome.observed_at,
    }))
}

/// Drop a file's entities as an observation on `lineage`.
pub fn remove_file_observed(file_path: &str, lineage: Option<&str>) -> Result<Value, String> {
    let canonical = crate::graph::module_resolution::canonical_file_form(file_path);
    let removed = {
        let guard = crate::GLOBAL_GRAPH.read();
        let graph = guard
            .as_ref()
            .ok_or_else(|| "No graph loaded — run coderadar init first".to_string())?;
        graph.remove_file_on(&canonical, lineage)
    };
    Ok(json!({"removed": removed.len(), "file": canonical}))
}

pub fn list_branches(repo: &str) -> Result<Vec<String>, String> {
    crate::fs::git::list_branches(repo).map_err(|e| format!("list_branches: {e:?}"))
}

/// Persist framework route nodes/edges and retire ghosts outside `scope`.
pub fn register_synthetic_routes(
    nodes: Vec<(String, String, String, String, Vec<String>, String)>,
    edges: Vec<(String, String, String)>,
    scope: &str,
) -> Result<Value, String> {
    let mut guard = crate::GLOBAL_GRAPH.write();
    let graph = guard
        .as_mut()
        .ok_or_else(|| "No graph loaded — run coderadar analyze first".to_string())?;
    let (routes_upserted, routes_retired, pairs_retired) =
        graph.register_synthetic_routes(nodes, edges, scope)?;
    Ok(json!({
        "ok": true,
        "routes_upserted": routes_upserted,
        "routes_retired": routes_retired,
        "pairs_retired": pairs_retired,
    }))
}

/// Stats plus the ledger stamp fields the Python CLI surfaces.
pub fn stats_full(snap: &ProjectedGraph) -> Value {
    let graph_guard = crate::GLOBAL_GRAPH.read();
    let indexed_at = graph_guard
        .as_ref()
        .map(|graph| graph.indexed_at())
        .unwrap_or(0.0);
    let revision = *crate::LEDGER_REVISION.read();
    let root = crate::indexed_root();
    stats_full_in(snap, &root, revision, indexed_at)
}

/// Stats plus the revision/indexed-root snapshots for an explicit generation.
pub fn stats_full_in(
    snap: &ProjectedGraph,
    root: &Path,
    revision: Option<i64>,
    indexed_at: f64,
) -> Value {
    let mut value = stats(snap);
    if let Some(map) = value.as_object_mut() {
        map.insert("revision".into(), json!(revision));
        map.insert("indexed_at".into(), json!(indexed_at));
        map.insert("indexed_root".into(), json!(root.to_string_lossy()));
    }
    value
}

/// Every call site in one function, with the resolver's verdict.
///
/// Mirrors the Python `call_sites` op as data. Returns `null` when the
/// entity is not a function.
pub fn call_sites(snap: &ProjectedGraph, entity_id: &str) -> Option<Value> {
    let id = canonical_entity_id(entity_id);
    let sites = crate::graph::CodeGraph::list_call_sites(snap, &id)?;
    Some(serde_json::json!(sites
        .iter()
        .map(|site| serde_json::json!({
            "name": site.name,
            "path": site.path,
            "line": site.line,
            "col": site.col,
            "status": site.status,
            "target": site.target,
            "reason": site.reason,
        }))
        .collect::<Vec<Value>>()))
}

/// The checkout pointer lived in the removed Macrame store; no-op in Phase 3.
pub fn record_checkout(_branch: Option<&str>) -> Result<(), String> {
    Ok(())
}

/// Whether a path is excluded by config, extra patterns and the baseline.
/// used by the cold-start staleness walk with the same rules as `analyze`.
pub fn is_excluded(root: &str, path: &str, is_dir: bool, extra: &[String]) -> bool {
    let Some(matcher) = crate::exclusion_gitignore(extra) else {
        return false;
    };
    let path = std::path::Path::new(path);
    let rel = path
        .strip_prefix(std::path::Path::new(root))
        .unwrap_or(path);
    crate::path_excluded(&matcher, rel, is_dir)
}

/// Every indexable source file under `root`, relative and slash-separated.
///
/// Walks with the same exclusion rules as `analyze`, so a caller can preview
/// exactly what an index would see.
pub fn project_files(root: &str, extra: &[String]) -> Vec<String> {
    fn walk(
        root: &std::path::Path,
        dir: &std::path::Path,
        extra: &[String],
        found: &mut Vec<String>,
    ) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = path
                .file_name()
                .and_then(|value| value.to_str())
                .unwrap_or("");
            let is_dir = path.is_dir();
            if matches!(name, ".git" | ".coderadar" | "target" | "__pycache__")
                || is_excluded(
                    &root.to_string_lossy(),
                    &path.to_string_lossy(),
                    is_dir,
                    extra,
                )
            {
                continue;
            }
            if is_dir {
                walk(root, &path, extra, found);
            } else if path.is_file() && indexable_file(&path) {
                if let Ok(relative) = path.strip_prefix(root) {
                    found.push(relative.to_string_lossy().replace('\\', "/"));
                }
            }
        }
    }
    let root_path = std::path::Path::new(root);
    let mut found = Vec::new();
    walk(root_path, root_path, extra, &mut found);
    found.sort();
    found
}

/// The nearest marker root at or above `path`.
pub fn find_marker(path: &str) -> Option<String> {
    crate::mcp_runtime::find_marker(std::path::Path::new(path))
        .map(|root| root.to_string_lossy().into_owned())
}

/// Remember the project chosen from a launch directory.
pub fn record_project(launch_cwd: &str, root: &str) {
    crate::mcp_runtime::record_project(
        std::path::Path::new(launch_cwd),
        std::path::Path::new(root),
    );
}

/// The project remembered for a launch directory.
pub fn last_project_for(launch_cwd: &str) -> Option<String> {
    crate::mcp_runtime::last_project_for(std::path::Path::new(launch_cwd))
        .map(|root| root.to_string_lossy().into_owned())
}

/// The file that records the last project per launch directory.
pub fn project_state_file() -> Option<String> {
    crate::mcp_runtime::state_file().map(|path| path.to_string_lossy().into_owned())
}

/// The live graph config as JSON.
pub fn config_json() -> Value {
    crate::config_activation::active_json()
}

/// The effective embedding settings: configured model and dimension.
pub fn embedding_settings() -> Value {
    let pins = crate::vector_store::active_pins();
    json!({"model": pins.model, "dimension": pins.dimension})
}

/// The engine's built-in exclusion baseline, used by `exclude list`.
pub fn default_excludes() -> Vec<String> {
    crate::DEFAULT_EXCLUDES
        .iter()
        .map(|pattern| (*pattern).to_string())
        .collect()
}

/// Blame rows for one file: `{line, count, author, commit}`.
pub fn git_blame(repo: &str, file: &str) -> Result<Value, String> {
    let rows =
        crate::fs::git::blame_file(repo, file).map_err(|e| format!("git blame failed: {e:?}"))?;
    Ok(serde_json::json!(rows
        .iter()
        .map(|row| serde_json::json!({
            "line": row.line_number,
            "count": row.line_count,
            "author": row.author,
            "commit": row.commit,
        }))
        .collect::<Vec<Value>>()))
}

/// Whether the worktree has no uncommitted or untracked changes.
pub fn git_worktree_clean(repo: &str) -> Result<bool, String> {
    crate::fs::git::is_worktree_clean(repo).map_err(|e| format!("{e:?}"))
}

/// Repo-relative paths changed between two revisions.
pub fn git_changed_files(
    repo: &str,
    old_oid: Option<&str>,
    new_oid: Option<&str>,
) -> Result<Vec<String>, String> {
    crate::fs::git::changed_files_between(repo, old_oid, new_oid)
        .map_err(|e| format!("git diff failed: {e:?}"))
}

/// Dirty/untracked paths, excluding `.coderadar/` and `.git/`.
pub fn git_dirty_paths(repo: &str) -> Result<Vec<String>, String> {
    crate::fs::git::dirty_paths(repo).map_err(|e| format!("git status failed: {e:?}"))
}

/// Files changed between two revisions with the resolved endpoints.
pub fn git_diff(repo: &str, old_oid: Option<&str>, new_oid: Option<&str>) -> Result<Value, String> {
    let files = git_changed_files(repo, old_oid, new_oid)?;
    Ok(json!({
        "repo": repo,
        "old": old_oid,
        "new": new_oid,
        "files": files,
    }))
}

// ── Cold-start fast path ────────────────────────────────────────────────
//
// Python's `coldstart.build_graph` loads the ledger and replays only files
// newer than it. Rust's full analyze is already much faster, but the caller
// edge is real, so the decision lives in the engine and can be retired as
// one unit when those callers move to `analyze` directly.

static COLDSTART_BUILD_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

const INDEXABLE_EXTS: &[&str] = &[
    "py", "pyi", "ts", "tsx", "js", "jsx", "mjs", "cjs", "go", "rs", "java", "c", "h", "cpp", "cc",
    "cxx", "hpp", "hxx", "rb", "php", "cs", "kt", "kts", "swift", "scala", "sc", "lua", "ex",
    "exs", "zig", "zon", "r", "sh", "bash", "zsh", "dart", "proto", "sql", "hcl", "tf", "cmake",
    "graphql", "gql", "erl", "hrl", "hs", "lhs", "nix", "groovy", "gvy",
];

struct ColdConfig {
    excludes: Vec<String>,
    db: std::path::PathBuf,
    present: bool,
    mtime: Option<f64>,
}

fn cold_config(root: &std::path::Path) -> ColdConfig {
    let path = root.join(".coderadar.toml");
    let Ok(raw) = std::fs::read_to_string(&path) else {
        return ColdConfig {
            excludes: Vec::new(),
            db: root.join(".coderadar").join("cache").join("graph.bin"),
            present: false,
            mtime: None,
        };
    };
    let mtime = std::fs::metadata(&path)
        .ok()
        .and_then(|meta| meta.modified().ok())
        .and_then(|stamp| stamp.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|elapsed| elapsed.as_secs_f64());
    let mut excludes = Vec::new();
    let db = root.join(".coderadar").join("cache").join("graph.bin");
    if let Ok(parsed) = toml::from_str::<toml::Value>(&raw) {
        if let Some(rows) = parsed
            .get("project")
            .and_then(|section| section.get("exclude"))
            .and_then(toml::Value::as_array)
        {
            excludes = rows
                .iter()
                .filter_map(toml::Value::as_str)
                .filter(|pattern| !pattern.is_empty())
                .map(str::to_string)
                .collect();
        }
    }
    ColdConfig {
        excludes,
        db,
        present: true,
        mtime,
    }
}

fn record_cold_config(root: &std::path::Path, config: &ColdConfig) {
    let marker = root.join(".coderadar");
    if !marker.is_dir() {
        return;
    }
    let document = json!({
        "exclude": config.excludes,
        "toml_present": config.present,
        "toml_mtime": config.mtime,
    });
    let _ = std::fs::write(
        marker.join("indexed_config.json"),
        serde_json::to_string(&document).unwrap_or_default(),
    );
}

/// Snapshot the config an analyze honored, in the Python sidecar shape.
pub fn record_indexed_config(root: &str) {
    let resolved = crate::fs::strip_verbatim_prefix(
        std::fs::canonicalize(root).unwrap_or_else(|_| std::path::PathBuf::from(root)),
    );
    let config = cold_config(&resolved);
    record_cold_config(&resolved, &config);
}

fn cold_config_changed(root: &std::path::Path, config: &ColdConfig) -> bool {
    let Ok(text) = std::fs::read_to_string(root.join(".coderadar").join("indexed_config.json"))
    else {
        return config.present && !config.excludes.is_empty();
    };
    let Ok(recorded) = serde_json::from_str::<Value>(&text) else {
        return config.present && !config.excludes.is_empty();
    };
    if recorded.get("toml_present").and_then(Value::as_bool) != Some(config.present) {
        return true;
    }
    let recorded_excludes: Vec<String> = recorded
        .get("exclude")
        .and_then(Value::as_array)
        .map(|rows| {
            rows.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    if recorded_excludes != config.excludes {
        return true;
    }
    let old_mtime = recorded.get("toml_mtime").and_then(Value::as_f64);
    match (old_mtime, config.mtime) {
        (Some(old), Some(new)) => old != new,
        _ => false,
    }
}

fn indexable_file(path: &std::path::Path) -> bool {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("");
    name.eq_ignore_ascii_case("dockerfile")
        || path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| INDEXABLE_EXTS.contains(&ext.to_ascii_lowercase().as_str()))
}

pub(crate) fn stale_cold_files(
    root: &std::path::Path,
    db_stamp: std::time::SystemTime,
    excludes: &[String],
) -> Vec<String> {
    fn walk(
        dir: &std::path::Path,
        root: &std::path::Path,
        stamp: std::time::SystemTime,
        excludes: &[String],
        found: &mut Vec<String>,
    ) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = path
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("");
            let is_dir = path.is_dir();
            if matches!(name, ".git" | ".coderadar" | "target" | "__pycache__")
                || is_excluded(
                    &root.to_string_lossy(),
                    &path.to_string_lossy(),
                    is_dir,
                    excludes,
                )
            {
                continue;
            }
            if is_dir {
                walk(&path, root, stamp, excludes, found);
            } else if path.is_file()
                && indexable_file(&path)
                && path
                    .metadata()
                    .and_then(|meta| meta.modified())
                    .ok()
                    .and_then(|modified| modified.duration_since(stamp).ok())
                    .is_some_and(|elapsed| elapsed.as_secs_f64() > 2.0)
            {
                let Ok(relative) = path.strip_prefix(root) else {
                    continue;
                };
                found.push(relative.to_string_lossy().replace('\\', "/"));
            }
        }
    }
    let mut found = Vec::new();
    walk(root, root, db_stamp, excludes, &mut found);
    found.sort();
    found
}

fn rehydrate_cold_embeddings(_config: &ColdConfig) {
    let pins = crate::vector_store::active_pins();
    let Ok(crate::vector_store::StoreKind::Local) = crate::vector_store::store_kind(&pins) else {
        return;
    };
    let root_dir = crate::git_graph::history_root();
    let entries = {
        let guard = crate::GLOBAL_GRAPH.read();
        let Some(graph) = guard.as_ref() else {
            return;
        };
        let snap = graph.snapshot();
        match crate::vector_store::local_rehydrate_entries(&snap, &pins.model, &root_dir) {
            Ok((entries, ..)) => entries,
            Err(_) => return,
        }
    };
    if !entries.is_empty() {
        let _ = set_embeddings(entries);
    }
}

fn coldstart_analyze(
    root: &std::path::Path,
    create_store: bool,
    reason: &str,
    load_error: Option<String>,
) -> Result<Value, String> {
    let analyzed = analyze(&root.to_string_lossy(), create_store, &[])?;
    let config = cold_config(root);
    record_cold_config(root, &config);
    if config.db.is_file() {
        let _ = load_projection("", Some(&root.to_string_lossy()));
        rehydrate_cold_embeddings(&config);
    }
    let mut report = json!({
        "path": "analyze",
        "reason": reason,
        "root": root.to_string_lossy(),
        "store": config.db.to_string_lossy(),
    });
    if let Some(error) = load_error {
        report["load_error"] = json!(error);
    }
    if let (Some(map), Some(rows)) = (report.as_object_mut(), analyzed.as_object()) {
        for (key, value) in rows {
            map.insert(key.clone(), value.clone());
        }
    }
    Ok(report)
}

/// A current graph for `root`, the cheap way: load the ledger and replay
/// only files newer than it. No store, an unloadable store, or a changed
/// config falls back to a full analyze.
///
/// # Errors
/// Returns the engine's error when a full analyze fails.
pub fn coldstart_build_graph(root: &str, create_store: bool) -> Result<Value, String> {
    let _guard = COLDSTART_BUILD_LOCK
        .lock()
        .map_err(|e| format!("coldstart build lock poisoned: {e}"))?;
    let root = crate::fs::strip_verbatim_prefix(
        std::path::Path::new(root)
            .canonicalize()
            .unwrap_or_else(|_| std::path::PathBuf::from(root)),
    );
    let config = cold_config(&root);
    if !config.db.is_file() {
        return coldstart_analyze(&root, create_store, "no-cache", None);
    }
    let root_text = root.to_string_lossy().to_string();
    if let Err(error) = load_projection("", Some(&root_text)) {
        return coldstart_analyze(&root, create_store, "cache-load-failed", Some(error));
    }
    if cold_config_changed(&root, &config) {
        return coldstart_analyze(&root, create_store, "config-changed", None);
    }
    let stamp = std::fs::metadata(&config.db)
        .and_then(|meta| meta.modified())
        .map_err(|e| format!("cannot stat cache: {e}"))?;
    let stale = stale_cold_files(&root, stamp, &config.excludes);
    let mut updated = Vec::new();
    let mut failed = Vec::new();
    for path in &stale {
        match update_file(path, None) {
            Ok(result) => updated.push(json!({
                "path": path,
                "fully_applied": result.get("fully_applied").cloned().unwrap_or(json!(false)),
                "parse_quality": result.get("parse_quality").cloned().unwrap_or(Value::Null),
            })),
            Err(error) => failed.push(json!({"path": path, "error": error})),
        }
    }
    rehydrate_cold_embeddings(&config);
    let guard = crate::GLOBAL_GRAPH.read();
    let stats = guard
        .as_ref()
        .map(|graph| stats(&graph.snapshot()))
        .unwrap_or(Value::Null);
    Ok(json!({
        "path": "load",
        "reason": "warm-cache",
        "root": root_text,
        "store": config.db.to_string_lossy(),
        "fresh": stale.is_empty(),
        "stale": stale,
        "updated": updated,
        "failed": failed,
        "stats": stats,
    }))
}

/// Resolve, enter and ensure a project — the shared project opener.
///
/// Walks to the `.coderadar` marker (or `.coderadar.toml`) above `path`,
/// makes that root the process cwd, activates its TOML and, when `ensure`
/// is set, cold-starts or indexes it. Returns
/// `{root, marker, confirmed, source, config_ignored, config_error, stats}`
/// where `source` is the ladder rung that chose the root (`"already"` when
/// this root is already served — nothing is rebuilt) and `stats` is the
/// post-ensure generation summary (`{}` when `ensure` is false).
///
/// # Errors
/// Returns `InvalidRequest` for an unusable path or an unmarked root
/// without `confirm`, and `EngineError` when the index will not build.
/// A broken TOML never fails the open: it is reported in `config_error`
/// and the defaults stand (the MCP warn-and-continue rule).
pub fn open_project(path: &str, confirm: bool, ensure: bool) -> Result<Value, String> {
    let selected = crate::mcp_runtime::resolve_selector(path).ok_or_else(|| {
        format!(
            "InvalidRequest: `{path}` names no readable directory, so no project can be              selected from it. Pass a directory (or any file inside one) and retry."
        )
    })?;
    if !selected.confirmed() && !confirm {
        return Err(format!(
            "InvalidRequest: No `.coderadar/` or `.coderadar.toml` was found at or above              `{}`, so nothing confirms that directory as a project root. Run `coderadar init`              there if it should be one, or re-call with confirm=true to serve it anyway.",
            selected.path.display()
        ));
    }
    let root = selected.path.to_string_lossy().into_owned();
    let marker = marker_name(&selected.path);
    if already_serving(&selected.path) {
        return Ok(json!({
            "root": root,
            "marker": marker,
            "confirmed": selected.confirmed(),
            "source": "already",
            "config_ignored": [],
            "config_error": Value::Null,
            "stats": served_stats(),
        }));
    }
    let (ignored, config_error) = match crate::config_activation::activate_root(&selected.path) {
        Ok(report) => (
            report.get("ignored").cloned().unwrap_or_else(|| json!([])),
            report.get("config_error").cloned().unwrap_or(Value::Null),
        ),
        Err(error) => (json!([]), json!(error)),
    };
    std::env::set_current_dir(&selected.path)
        .map_err(|error| format!("EngineError: cannot enter `{root}`: {error}"))?;
    let mut stats = json!({});
    if ensure {
        coldstart_build_graph(&root, false).map_err(|error| {
            format!("EngineError: project opens but the index will not build: {error}")
        })?;
        // The analyze path reports its own counters; the opener promises the
        // loaded generation's summary, which is what callers read next.
        stats = served_stats();
    }
    Ok(json!({
        "root": root,
        "marker": marker,
        "confirmed": selected.confirmed(),
        "source": selected.source,
        "config_ignored": ignored,
        "config_error": config_error,
        "stats": stats,
    }))
}

/// The marker file/dir that confirmed `root`, by name — `.coderadar` or
/// `.coderadar.toml`. `ResolvedRoot` records the root itself; the reference
/// reports the marker that confirmed it, so name it here.
fn marker_name(root: &std::path::Path) -> Option<String> {
    for name in [".coderadar", ".coderadar.toml"] {
        if root.join(name).exists() {
            return Some(name.to_string());
        }
    }
    None
}

/// Whether `path` is already the process cwd (the pre-ops rule compared the
/// served root, not the index: staying put rebuilds nothing).
fn already_serving(path: &std::path::Path) -> bool {
    let Ok(cwd) = std::env::current_dir() else {
        return false;
    };
    let cwd = crate::fs::strip_verbatim_prefix(cwd);
    let target = crate::fs::strip_verbatim_prefix(path.to_path_buf());
    if cfg!(windows) {
        cwd.to_string_lossy().to_lowercase() == target.to_string_lossy().to_lowercase()
    } else {
        cwd == target
    }
}

/// The loaded generation's summary, or `{}` when nothing is loaded.
fn served_stats() -> Value {
    crate::GLOBAL_GRAPH
        .read()
        .as_ref()
        .map(|graph| stats(&graph.snapshot()))
        .unwrap_or_else(|| json!({}))
}

#[cfg(test)]
mod embedding_model_tests {
    use super::*;

    #[test]
    fn contract_defaults_are_gemma2_512_int8() {
        assert_eq!(EMBED_MODEL, "google/embeddinggemma-2");
        assert_eq!(EMBED_DIMENSION, 512);
        assert_eq!(EMBED_PRECISION, "int8");
        assert_eq!(EMBED_PREPROCESS_VERSION, 2);
        assert_eq!(
            embed_cache_key("00".repeat(32).as_str(), EMBED_MODEL)
                .split("#")
                .next(),
            Some(EMBED_MODEL)
        );
    }

    #[cfg(feature = "embed")]
    #[test]
    fn unknown_model_is_an_explicit_error() {
        let Err(error) = embedding_model_checked("not/a/model", 512) else {
            panic!("unknown model must be refused");
        };
        assert!(error.contains("MissingDependency"), "{error}");
    }

    #[cfg(feature = "embed")]
    #[test]
    fn auto_and_fp32_precision_are_refused_explicitly() {
        assert!(resolve_embedding_precision("cpu", "auto").is_err());
        assert!(resolve_embedding_precision("cpu", "fp32").is_err());
        assert!(resolve_embedding_precision("cpu", "int8").is_ok());
    }

    #[test]
    fn embed_body_and_dedup_match_hash_contract() {
        let fixture: serde_json::Value = serde_json::from_str(include_str!(
            "../tests/fixtures/okf/embeddings/hash_contract.json"
        ))
        .expect("hash contract fixture");
        let config = &fixture["coderadar_config"];
        assert_eq!(config["model"], EMBED_MODEL);
        assert_eq!(config["dimension"], EMBED_DIMENSION);
        assert_eq!(config["precision"], EMBED_PRECISION);
        assert_eq!(config["preprocess_version"], EMBED_PREPROCESS_VERSION);
        for case in fixture["embed_body_cases"].as_array().unwrap() {
            let kind = case["kind"].as_str().unwrap();
            let body = embed_body(&case["entity"], kind);
            assert_eq!(
                body,
                case["embed_text"].as_str().unwrap(),
                "{}",
                case["name"]
            );
        }
        for case in fixture["embedding_hash_cases"].as_array().unwrap() {
            let text = case["embed_text"].as_str().unwrap();
            let digest = content_hash(text.as_bytes());
            assert_eq!(
                digest,
                case["blake3_hex"].as_str().unwrap(),
                "{}",
                case["name"]
            );
            let key = embed_cache_key(&digest, EMBED_MODEL);
            assert_eq!(key, case["dedup_key"].as_str().unwrap(), "{}", case["name"]);
        }
    }
}

#[cfg(test)]
mod coldstart_tests {
    use super::*;

    fn temp_root(label: &str) -> std::path::PathBuf {
        let root =
            std::env::temp_dir().join(format!("core-coldstart-{}-{label}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join(".coderadar")).expect("temp root");
        root
    }

    #[test]
    fn cold_config_reads_database_path_and_excludes() {
        let root = temp_root("config");
        std::fs::write(
            root.join(".coderadar.toml"),
            "[project]\nexclude = [\"vendor/**\"]\n[database]\npath = \"custom/store.db\"\n",
        )
        .expect("config");
        let config = cold_config(&root);
        assert_eq!(config.excludes, vec!["vendor/**"]);
        assert_eq!(config.db, root.join(".coderadar/cache/graph.bin"));
        assert!(config.present);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn cold_config_change_is_detected_after_recording() {
        let root = temp_root("sidecar");
        std::fs::write(root.join(".coderadar.toml"), "[project]\nexclude = []\n").expect("config");
        let config = cold_config(&root);
        record_cold_config(&root, &config);
        assert!(!cold_config_changed(&root, &config));
        std::fs::write(
            root.join(".coderadar.toml"),
            "[project]\nexclude = [\"new/**\"]\n",
        )
        .expect("changed config");
        assert!(cold_config_changed(&root, &cold_config(&root)));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn stale_cold_files_uses_mtime_and_extensions() {
        let root = temp_root("stale");
        let db = root.join(".coderadar/cache/graph.bin");
        std::fs::create_dir_all(db.parent().unwrap()).expect("cache dir");
        std::fs::write(&db, "store").expect("store");
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(60);
        std::fs::OpenOptions::new()
            .write(true)
            .open(&db)
            .expect("open store")
            .set_modified(old)
            .expect("set store mtime");
        std::fs::create_dir_all(root.join("src")).expect("src");
        std::fs::write(root.join("src/a.py"), "x = 1\n").expect("source");
        std::fs::write(root.join("src/notes.txt"), "not indexable").expect("notes");
        let stamp = std::fs::metadata(&db)
            .and_then(|meta| meta.modified())
            .expect("stamp");
        assert_eq!(stale_cold_files(&root, stamp, &[]), vec!["src/a.py"]);
        let _ = std::fs::remove_dir_all(&root);
    }
}

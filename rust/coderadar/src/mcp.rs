//! Unit 5: a stdio JSON-RPC server over the same library as the CLI.

use std::io::Write;
use std::path::PathBuf;
use std::sync::OnceLock;

use core_indexer::mcp_catalogue::{Args, find, specs};
use core_indexer::mcp_runtime::{HandshakeGuard, McpSession, ParentWatchdog, stdin_messages};
use serde_json::{Value, json};

static SESSION: OnceLock<McpSession> = OnceLock::new();

fn api_project() -> crate::api::Project {
    crate::api::Project::attached(&served_root())
}

fn api_rows(rows: Vec<crate::api::Row>) -> Vec<Value> {
    rows.into_iter().map(Value::from).collect()
}

pub(crate) fn coldstart(root: PathBuf) -> Result<Value, String> {
    crate::state::coldstart(root)
}

fn tool_result(id: Value, result: Result<String, String>, shared: bool) -> Value {
    match result {
        Ok(text) => {
            let mut payload = json!({
                "content": [{"type": "text", "text": text}],
                "isError": false,
            });
            if shared {
                payload["structuredContent"] = json!({"result": text});
            }
            json!({"jsonrpc": "2.0", "id": id, "result": payload})
        }
        Err(message) => json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {
                "content": [{"type": "text", "text": op_error_message(&message)}],
                "isError": true,
            },
        }),
    }
}

/// MCP protocol versions this server can serve via the initialize handshake.
/// The newest is the default when a client asks for something unknown.
const SUPPORTED_PROTOCOLS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

fn negotiated_protocol(requested: &str) -> &'static str {
    SUPPORTED_PROTOCOLS
        .iter()
        .copied()
        .find(|version| *version == requested)
        .unwrap_or(SUPPORTED_PROTOCOLS[0])
}

fn tool_catalogue() -> Value {
    Value::Array(
        specs()
            .iter()
            .map(core_indexer::mcp_catalogue::ToolSpec::to_mcp)
            .collect(),
    )
}

fn canonical(path: &std::path::Path) -> std::path::PathBuf {
    core_indexer::fs::strip_verbatim_prefix(
        path.canonicalize().unwrap_or_else(|_| path.to_path_buf()),
    )
}

fn compare_path(left: &std::path::Path, right: &std::path::Path) -> bool {
    let spell = |path: &std::path::Path| {
        let text = path.to_string_lossy().replace('/', "\\");
        if cfg!(windows) {
            text.to_lowercase()
        } else {
            text
        }
    };
    spell(left) == spell(right)
}

/// Resolve a tool call's `project_path` the way the original does: a file
/// selects its directory, and the nearest enclosing marker selects the root.
fn selected_project(input: &str) -> Option<std::path::PathBuf> {
    let path = canonical(std::path::Path::new(input));
    let start = if path.is_dir() {
        path
    } else {
        path.parent()?.to_path_buf()
    };
    let mut candidate = start.clone();
    loop {
        if candidate.join(".coderadar").exists() || candidate.join(".coderadar.toml").exists() {
            return Some(candidate);
        }
        if !candidate.pop() {
            break;
        }
    }
    Some(start)
}

fn served_root() -> std::path::PathBuf {
    canonical(&crate::state::root().unwrap_or_else(|| std::env::current_dir().unwrap_or_default()))
}

/// The MCP project guard. Without it a tool would silently answer about the
/// one served graph while an agent asked about a different checkout.
fn wrong_project(args: &Value) -> Option<String> {
    let input = args.get("project_path")?.as_str()?;
    if input.is_empty() {
        return None;
    }
    let Some(selected) = selected_project(input) else {
        return Some(format!(
            "`{input}` names no readable directory, so no project can be selected from it. Pass a directory (or any file inside one) and retry."
        ));
    };
    let served = served_root();
    if compare_path(&selected, &served) {
        return None;
    }
    let served = served.display();
    Some(format!(
        "This server is serving `{served}` and cannot answer for `{}`.\n\nOne project at a time in this build: the index is a single in-process graph. To ask about that other project instead, call `coderadar_set_project` with `{}` — this server switches there and re-indexes. Or drop the `project_path` argument to keep asking about `{served}`.",
        selected.display(),
        selected.display()
    ))
}

const NO_EXTENSION_MESSAGE: &str = "The CodeRadar native extension is not available in this environment, so no code intelligence can be served.\n\nInstall it with `uv run maturin develop --release`, then restart the MCP server. Until then, fall back to reading files directly.";

const SHARED_TOOL_NAMES: &[&str] = &[
    "coderadar_explore",
    "coderadar_node",
    "coderadar_search",
    "coderadar_affected",
    "coderadar_resolve",
    "coderadar_query",
    "coderadar_search_similar",
    "coderadar_search_hybrid",
    "coderadar_compute_embeddings",
    "coderadar_module_children",
    "coderadar_callers",
    "coderadar_callees",
    "coderadar_diagnose",
    "coderadar_as_of",
    "coderadar_changes_between",
    "coderadar_annotations_on",
    "coderadar_comments_on",
    "coderadar_annotation_history",
    "coderadar_comment_history",
    "coderadar_open_items",
    "coderadar_traverse",
    "coderadar_get_smells",
    "coderadar_dead_code",
    "coderadar_find_clones",
    "coderadar_find_scaffolding",
    "coderadar_replace_body",
    "coderadar_update_signature",
    "coderadar_rename",
    "coderadar_create_entity",
    "coderadar_reindex",
    "coderadar_update_file",
    "coderadar_set_project",
    "coderadar_status",
];

fn is_shared_tool(name: &str) -> bool {
    SHARED_TOOL_NAMES.contains(&name)
}

fn no_index_message() -> String {
    let root = served_root();
    let root = root.display();
    let session_root = SESSION.get().map(|session| session.root());
    let source = session_root
        .as_ref()
        .and_then(|value| value.get("source"))
        .and_then(Value::as_str)
        .unwrap_or("cwd");
    let confirmed = session_root
        .as_ref()
        .and_then(|value| value.get("confirmed"))
        .and_then(Value::as_bool)
        .unwrap_or(true);
    if confirmed {
        format!(
            "No code was indexed under `{root}`, which is where this server is serving from (chosen from: {source}).\n\nThat directory does carry a `.coderadar` marker, so it is very likely the right project and simply has no indexed code yet.\n\nRun `coderadar_reindex` to index it now."
        )
    } else {
        format!(
            "No code was indexed under `{root}`, which is where this server is serving from (chosen from: {source}).\n\nNothing on disk confirmed that directory as a project root — no `.coderadar/` or `.coderadar.toml` was found at or above it.\n\nIf that is the wrong project, call `coderadar_set_project` with the right directory to switch this server there, restart with `coderadar mcp serve --path <project root>`, or run `coderadar init` in the right directory so it can be found automatically.\n\nIf it is the right project, run `coderadar_reindex` to index it."
        )
    }
}

/// Word an engine error for an agent, matching the Python MCP error helper.
fn op_error_message(error: &str) -> String {
    if error.starts_with("NoIndex:") {
        return no_index_message();
    }
    if let Some(detail) = error.strip_prefix("InvalidRequest: ") {
        return detail.to_string();
    }
    error.to_string()
}

fn error_detail(error: &str) -> &str {
    for prefix in [
        "InvalidRequest: ",
        "NotFound: ",
        "MutationFailed: ",
        "EngineError: ",
        "ContentUnavailable: ",
        "TemporalUnsupported: ",
        "MissingDependency: ",
        "NoEmbeddings: ",
        "NoExtension: ",
    ] {
        if let Some(detail) = error.strip_prefix(prefix) {
            return detail;
        }
    }
    if let Some(detail) = error.strip_prefix("NoIndex:") {
        return detail.trim_start();
    }
    error
}

fn not_found_text(detail: &str) -> String {
    if detail.starts_with("Entity `")
        && detail.ends_with("not found.")
        && !detail.contains("Try ")
        && !detail.contains("Did you mean")
    {
        format!("{detail}\nTry coderadar_search to locate it.")
    } else {
        detail.to_string()
    }
}

fn op_error_text(error: &str, failed: Option<&str>) -> String {
    if error.starts_with("NoIndex:") {
        return no_index_message();
    }
    if let Some(detail) = error.strip_prefix("InvalidRequest: ") {
        return match failed {
            Some(_) => format!("Invalid request: {detail}"),
            None => detail.to_string(),
        };
    }
    if let Some(detail) = error.strip_prefix("TemporalUnsupported: ") {
        return match failed {
            Some(_) => format!("Invalid request: {detail}"),
            None => detail.to_string(),
        };
    }
    if let Some(detail) = error.strip_prefix("NotFound: ") {
        return not_found_text(detail);
    }
    if let Some(detail) = error.strip_prefix("MutationFailed: ") {
        return crate::render_remaining::mutation_error(
            detail.to_string(),
            "`coderadar_update_file`".to_string(),
        )
        .unwrap_or_else(|_| detail.to_string());
    }
    if error.starts_with("NoExtension: ") {
        return NO_EXTENSION_MESSAGE.to_string();
    }
    let detail = error_detail(error);
    match failed {
        Some(label) => format!("{label}: {detail}"),
        None => format!("Request failed: {detail}"),
    }
}

fn embedding_error_text(error: &str) -> String {
    if error.starts_with("NoIndex:") {
        return no_index_message();
    }
    if error.starts_with("MissingDependency: ") {
        return crate::render_remaining::fastembed_missing(
            "`coderadar_compute_embeddings`".to_string(),
        )
        .unwrap_or_else(|_| error_detail(error).to_string());
    }
    if error.starts_with("NoEmbeddings") {
        return crate::render_remaining::no_embeddings(
            "`coderadar_compute_embeddings`".to_string(),
            "`coderadar_reindex`".to_string(),
        )
        .unwrap_or_default();
    }
    if let Some(detail) = error.strip_prefix("EngineError: ") {
        return detail.to_string();
    }
    if let Some(detail) = error.strip_prefix("InvalidRequest: ") {
        return detail.to_string();
    }
    op_error_text(error, None)
}

fn compute_embeddings_error_text(error: &str) -> String {
    if error.starts_with("NoIndex:") {
        return no_index_message();
    }
    if let Some(detail) = error.strip_prefix("InvalidRequest: ") {
        return detail.to_string();
    }
    if let Some(detail) = error.strip_prefix("NotFound: ") {
        return not_found_text(detail);
    }
    if error.starts_with("MutationFailed: ") {
        return op_error_text(error, None);
    }
    format!(
        "Embedding generation failed: {}\n\nUses the native Gemma-2 INT8 model (google/embeddinggemma-2, 512d); ensure the model artifact is cached or fetchable and the precision pin is explicit",
        error_detail(error)
    )
}

fn edit_error_text(error: &str) -> String {
    if error.starts_with("NoIndex:") {
        return no_index_message();
    }
    if let Some(detail) = error.strip_prefix("InvalidRequest: ") {
        return detail.to_string();
    }
    if let Some(detail) = error.strip_prefix("NotFound: ") {
        return not_found_text(detail);
    }
    if let Some(detail) = error.strip_prefix("MutationFailed: ") {
        return crate::render_remaining::mutation_error(
            detail.to_string(),
            "`coderadar_update_file`".to_string(),
        )
        .unwrap_or_else(|_| detail.to_string());
    }
    if let Some(detail) = error.strip_prefix("EngineError: ") {
        return format!("Request failed: {detail}");
    }
    crate::render_remaining::mutation_error(
        error.to_string(),
        "`coderadar_update_file`".to_string(),
    )
    .unwrap_or_else(|_| error.to_string())
}

fn edit_message(result: Result<Value, String>) -> Result<String, String> {
    match result {
        Ok(outcome) => {
            crate::render_remaining::edit(outcome, "call again with `dry_run=False`".to_string())
        }
        Err(error) => Ok(edit_error_text(&error)),
    }
}

fn stale_prefix(entity: &Value) -> Result<String, String> {
    let file_path = entity
        .get("file_path")
        .and_then(Value::as_str)
        .unwrap_or("");
    if file_path.is_empty() {
        return Ok(String::new());
    }
    let stale = crate::port::stale_files(vec![file_path.to_string()])?;
    if stale.is_empty() {
        return Ok(String::new());
    }
    let banner =
        crate::render_remaining::stale_banner(Value::Array(stale), vec![file_path.to_string()])?;
    if banner.is_empty() {
        return Ok(String::new());
    }
    Ok(format!("{banner}\n"))
}

fn dry_run(raw: &Value) -> bool {
    raw.get("dry_run").and_then(Value::as_bool).unwrap_or(true)
}

fn call_tool(name: &str, raw: &Value) -> Result<String, String> {
    let spec = find(name).ok_or_else(|| format!("Unknown tool: {name}"))?;
    let a = Args::new(spec, raw)
        .map_err(|message| format!("Error executing tool {name}: {message}"))?;
    let shared = is_shared_tool(name);
    if name != "coderadar_set_project"
        && let Some(message) = wrong_project(raw)
    {
        return if shared { Ok(message) } else { Err(message) };
    }
    if !shared {
        return call_extra_tool(name, raw, &a)
            .and_then(|value| serde_json::to_string_pretty(&value).map_err(|e| e.to_string()));
    }
    match name {
        "coderadar_status" => {
            let value = api_project()
                .status(crate::api::StatusParams {})
                .map(Value::from)?;
            crate::render_remaining::status(value)
        }
        "coderadar_explore" => {
            let query_text = a.str("query");
            let symbol_list = a.strings("symbols");
            match api_project()
                .explore(crate::api::ExploreParams {
                    query: query_text.clone(),
                    symbols: symbol_list.clone(),
                    direction: a.str("direction"),
                    max_files: a.i64("max_files"),
                })
                .map(Value::from)
            {
                Ok(result) => crate::render_data::explore(&result),
                Err(error) if error.starts_with("InvalidRequest: ") => {
                    crate::render_remaining::explore_usage(None)
                }
                Err(error) if error.starts_with("NotFound: ") => {
                    let names = crate::port::parse_names(query_text, symbol_list)?;
                    crate::render_remaining::explore_miss(
                        names,
                        "`coderadar_search`".to_string(),
                        "`coderadar_search_similar`".to_string(),
                    )
                }
                Err(error) => Ok(op_error_text(&error, None)),
            }
        }
        "coderadar_search" => {
            let query = a.str("query");
            let kind = a.opt_str("kind");
            let top_k = a.i64("top_k");
            if top_k < 0 {
                return Err(
                    "Error executing tool coderadar_search: can't convert negative int to unsigned"
                        .to_string(),
                );
            }
            match api_project()
                .search(crate::api::SearchParams {
                    query: query.clone(),
                    kind: kind.clone(),
                    top_k,
                })
                .map(api_rows)
            {
                Ok(rows) => crate::render_data::search(
                    &query,
                    kind.as_deref(),
                    &rows,
                    "`coderadar_search_similar`",
                    "`coderadar_explore`",
                ),
                Err(error) => Ok(op_error_text(&error, None)),
            }
        }
        "coderadar_node" => {
            match api_project()
                .node(crate::api::NodeParams {
                    entity_id: a.str("entity_id"),
                    include_neighbors: a.bool("include_neighbors"),
                })
                .map(Value::from)
            {
                Ok(entity) => {
                    let prefix = stale_prefix(&entity)?;
                    let text = crate::render_data::node(&entity)?;
                    Ok(format!("{prefix}{text}"))
                }
                Err(error) => Ok(op_error_text(&error, None)),
            }
        }
        "coderadar_callers" => {
            let entity_id = a.str("entity_id");
            match api_project()
                .callers(crate::api::CallersParams {
                    entity_id: entity_id.clone(),
                })
                .map(api_rows)
            {
                Ok(rows) => {
                    if rows.is_empty()
                        && crate::port::find_entity(entity_id.clone())?.is_none()
                        && !entity_id.starts_with("external::")
                    {
                        Ok(format!("Unknown entity: {entity_id}"))
                    } else {
                        Ok(crate::render_data::callers(&entity_id, &rows))
                    }
                }
                Err(error) => Ok(op_error_text(&error, None)),
            }
        }
        "coderadar_callees" => {
            let entity_id = a.str("entity_id");
            match api_project()
                .callees(crate::api::CalleesParams {
                    entity_id: entity_id.clone(),
                })
                .map(api_rows)
            {
                Ok(rows) => {
                    if rows.is_empty()
                        && crate::port::find_entity(entity_id.clone())?.is_none()
                        && !entity_id.starts_with("external::")
                    {
                        Ok(format!("Unknown entity: {entity_id}"))
                    } else {
                        Ok(crate::render_data::callees(&entity_id, &rows))
                    }
                }
                Err(error) => Ok(op_error_text(&error, None)),
            }
        }
        "coderadar_affected" => {
            let entity_id = a.str("entity_id");
            match api_project()
                .affected(crate::api::AffectedParams {
                    entity_id: entity_id.clone(),
                    max_depth: a.i64("max_depth"),
                })
                .map(Value::from)
            {
                Ok(result) => {
                    let prefix = match result.get("entity") {
                        Some(entity) => stale_prefix(entity)?,
                        None => String::new(),
                    };
                    let text = crate::render_data::affected(&entity_id, &result)?;
                    Ok(format!("{prefix}{text}"))
                }
                Err(error) => Ok(op_error_text(&error, None)),
            }
        }
        "coderadar_resolve" => match api_project()
            .resolve(crate::api::ResolveParams {
                name: a.str("name"),
                limit: a.i64("limit"),
            })
            .map(Value::from)
        {
            Ok(result) => crate::render_data::resolve(&result, "`coderadar_search`"),
            Err(error) => Ok(op_error_text(&error, None)),
        },
        "coderadar_query" => {
            let query = a.str("query");
            match api_project()
                .query(crate::api::QueryParams {
                    query: query.clone(),
                })
                .map(api_rows)
            {
                Ok(rows) => crate::render_data::query(&query, &rows, Some(30)),
                Err(error) => {
                    if error.starts_with("InvalidRequest: ") {
                        if query.trim().is_empty() {
                            crate::render_remaining::query_usage()
                        } else {
                            Ok(format!("Query failed: {}", error_detail(&error)))
                        }
                    } else if error.starts_with("EngineError: ") {
                        Ok(format!("Query failed: {}", error_detail(&error)))
                    } else {
                        Ok(op_error_text(&error, None))
                    }
                }
            }
        }
        "coderadar_search_similar" => {
            let raw_query = raw.get("query").cloned().unwrap_or(Value::Null);
            if let Some(text) = raw_query.as_str()
                && text.trim().is_empty()
            {
                return Ok(
                    "Please provide a natural-language query for semantic search.".to_string(),
                );
            }
            let query_text = raw_query.as_str().unwrap_or("").to_string();
            match crate::api::EmbeddingQuery::from_value(raw_query).and_then(|query| {
                api_project().search_similar(crate::api::SearchSimilarParams {
                    query,
                    top_k: a.i64("top_k"),
                })
            }) {
                Ok(rows) => crate::render_remaining::search_similar(query_text, api_rows(rows)),
                Err(error) => Ok(embedding_error_text(&error)),
            }
        }
        "coderadar_search_hybrid" => {
            let raw_query = raw.get("query").cloned().unwrap_or(Value::Null);
            let display = raw_query.as_str().unwrap_or("").to_string();
            match crate::api::EmbeddingQuery::from_value(raw_query).and_then(|query| {
                api_project().search_hybrid(crate::api::SearchHybridParams {
                    query,
                    top_k: a.i64("top_k"),
                    query_text: String::new(),
                })
            }) {
                Ok(rows) => {
                    crate::render_remaining::search_hybrid(display, Value::Array(api_rows(rows)))
                }
                Err(error) => Ok(embedding_error_text(&error)),
            }
        }
        "coderadar_compute_embeddings" => {
            match api_project()
                .compute_embeddings(crate::api::ComputeEmbeddingsParams {
                    model_name: a.opt_str("model_name"),
                    recompute: a.bool("recompute"),
                    batch_size: 32,
                })
                .map(Value::from)
            {
                Ok(metrics) => crate::render_remaining::compute_embeddings(
                    metrics,
                    "`coderadar_search_similar`".to_string(),
                ),
                Err(error) => Ok(compute_embeddings_error_text(&error)),
            }
        }
        "coderadar_module_children" => match api_project()
            .module_children(crate::api::ModuleChildrenParams {
                module_id: a.str("module_id"),
            })
            .map(Value::from)
        {
            Ok(result) => crate::render_data::module_children(&result),
            Err(error) => Ok(op_error_text(&error, None)),
        },
        "coderadar_diagnose" => {
            match api_project()
                .diagnose(crate::api::DiagnoseParams {
                    unresolved: a.bool("unresolved"),
                    low_confidence: a.bool("low_confidence"),
                })
                .map(Value::from)
            {
                Ok(result) => crate::render_remaining::diagnose(result),
                Err(error) => Ok(op_error_text(&error, None)),
            }
        }
        "coderadar_traverse" => {
            match api_project()
                .traverse(crate::api::TraverseParams {
                    entity_id: a.str("entity_id"),
                    direction: a.str("direction"),
                    edge_kinds: a.strings("edge_kinds"),
                    max_depth: a.i64("max_depth"),
                })
                .map(Value::from)
            {
                Ok(result) => crate::render_data::traverse(&result),
                Err(error) if error.starts_with("EngineError: ") => {
                    Ok(format!("Traversal failed: {}", error_detail(&error)))
                }
                Err(error) => Ok(op_error_text(&error, None)),
            }
        }
        "coderadar_get_smells" => {
            let entity_id = a.opt_str("entity_id");
            let rule_id = a.opt_str("rule_id");
            match api_project()
                .get_smells(crate::api::GetSmellsParams {
                    entity_id: entity_id.clone(),
                    rule_id: rule_id.clone(),
                    strictness: a.str("strictness"),
                })
                .map(api_rows)
            {
                Ok(rows) => {
                    crate::render_data::get_smells(&rows, entity_id.as_deref(), rule_id.as_deref())
                }
                Err(error) => Ok(op_error_text(&error, Some("Smell detection failed"))),
            }
        }
        "coderadar_dead_code" => {
            let min_confidence = a.f64("min_confidence");
            match api_project()
                .dead_code(crate::api::DeadCodeParams {
                    min_confidence,
                    include_test_reachable: a.bool("include_test_reachable"),
                    max_findings: a.i64("max_findings"),
                })
                .map(api_rows)
            {
                Ok(rows) => crate::render_data::dead_code(&rows, min_confidence),
                Err(error) => Ok(op_error_text(&error, Some("Dead-code detection failed"))),
            }
        }
        "coderadar_find_clones" => {
            let min_lines = a.i64("min_lines");
            let min_similarity = a.f64("min_similarity");
            match api_project()
                .find_clones(crate::api::FindClonesParams {
                    min_lines,
                    min_similarity,
                    max_groups: a.i64("max_groups"),
                })
                .map(api_rows)
            {
                Ok(rows) => crate::render_data::find_clones(&rows, min_lines, min_similarity),
                Err(error) if error.starts_with("EngineError: ") => {
                    let detail = error_detail(&error);
                    let mut message = format!("Clone detection failed: {detail}");
                    if detail.starts_with("engine panic") {
                        message.push_str(
                            ". The session is still alive — retry with different parameters or skip clone detection for now.",
                        );
                    }
                    Ok(message)
                }
                Err(error) => Ok(op_error_text(&error, None)),
            }
        }
        "coderadar_find_scaffolding" => {
            let include_secrets = a.bool("include_secrets");
            match api_project()
                .find_scaffolding(crate::api::FindScaffoldingParams {
                    include_secrets,
                    max_findings: a.i64("max_findings"),
                })
                .map(api_rows)
            {
                Ok(rows) => crate::render_data::find_scaffolding(&rows, include_secrets),
                Err(error) => Ok(op_error_text(&error, Some("Scaffold scan failed"))),
            }
        }
        "coderadar_annotations_on" => {
            match api_project()
                .annotations_on(crate::api::AnnotationsOnParams {
                    target: a.str("target"),
                })
                .map(Value::from)
            {
                Ok(result) => crate::render_remaining::annotation_versions(result),
                Err(error) if error.starts_with("EngineError: ") => {
                    Ok(format!("Annotations read failed: {}", error_detail(&error)))
                }
                Err(error) => Ok(op_error_text(&error, Some("Annotations read"))),
            }
        }
        "coderadar_comments_on" => match api_project()
            .comments_on(crate::api::CommentsOnParams {
                target: a.str("target"),
            })
            .map(Value::from)
        {
            Ok(result) => crate::render_remaining::annotation_versions(result),
            Err(error) if error.starts_with("EngineError: ") => {
                Ok(format!("Comments read failed: {}", error_detail(&error)))
            }
            Err(error) => Ok(op_error_text(&error, Some("Comments read"))),
        },
        "coderadar_annotation_history" => {
            match api_project()
                .annotation_history(crate::api::AnnotationHistoryParams { id: a.str("id") })
                .map(Value::from)
            {
                Ok(result) => crate::render_remaining::annotation_versions(result),
                Err(error) if error.starts_with("EngineError: ") => Ok(format!(
                    "Annotation history failed: {}",
                    error_detail(&error)
                )),
                Err(error) => Ok(op_error_text(&error, Some("Annotation history"))),
            }
        }
        "coderadar_comment_history" => {
            match api_project()
                .comment_history(crate::api::CommentHistoryParams { id: a.str("id") })
                .map(Value::from)
            {
                Ok(result) => crate::render_remaining::annotation_versions(result),
                Err(error) if error.starts_with("EngineError: ") => {
                    Ok(format!("Comment history failed: {}", error_detail(&error)))
                }
                Err(error) => Ok(op_error_text(&error, Some("Comment history"))),
            }
        }
        "coderadar_open_items" => {
            match api_project()
                .open_items(crate::api::OpenItemsParams {
                    scope: a.opt_str("scope"),
                })
                .map(Value::from)
            {
                Ok(result) => crate::render_remaining::open_items(result),
                Err(error) if error.starts_with("EngineError: ") => {
                    Ok(format!("Open items failed: {}", error_detail(&error)))
                }
                Err(error) => Ok(op_error_text(&error, Some("Open items"))),
            }
        }
        "coderadar_as_of" => {
            match api_project()
                .as_of(crate::api::AsOfParams {
                    timestamp: a.str("timestamp"),
                    query: a.str("query"),
                    symbols: a.strings("symbols"),
                    branch: a.str("branch"),
                    strict: a.bool("strict"),
                    at: a.opt_str("at"),
                    valid: a.bool("valid"),
                })
                .map(Value::from)
            {
                Ok(result) => crate::render_data::as_of(
                    &result,
                    None,
                    "`coderadar_query`",
                    "`coderadar_search`",
                ),
                Err(error) if error.starts_with("EngineError: ") => {
                    Ok(format!("Temporal query failed: {}.", error_detail(&error)))
                }
                Err(error) => Ok(op_error_text(&error, None)),
            }
        }
        "coderadar_changes_between" => {
            match api_project()
                .changes_between(crate::api::ChangesBetweenParams {
                    t1: a.str("t1"),
                    t2: a.str("t2"),
                    scope: a.opt_str("scope"),
                    branch: a.str("branch"),
                    valid: a.bool("valid"),
                })
                .map(Value::from)
            {
                Ok(result) => crate::render_remaining::changes_between(result, 25),
                Err(error) if error.starts_with("EngineError: ") => {
                    Ok(format!("History diff failed: {}", error_detail(&error)))
                }
                Err(error) => Ok(op_error_text(&error, Some("History diff"))),
            }
        }
        "coderadar_replace_body" => edit_message(
            api_project()
                .replace_body(crate::api::ReplaceBodyParams {
                    entity_id: a.str("entity_id"),
                    new_body: a.str("new_body"),
                    expected_hash: a.opt_str("expected_hash"),
                    dry_run: dry_run(raw),
                    session_id: None,
                })
                .map(Value::from),
        ),
        "coderadar_update_signature" => edit_message(
            api_project()
                .update_signature(crate::api::UpdateSignatureParams {
                    entity_id: a.str("entity_id"),
                    new_signature: a.str("new_signature"),
                    inject_defaults: a.bool("inject_defaults"),
                    dry_run: dry_run(raw),
                    session_id: None,
                })
                .map(Value::from),
        ),
        "coderadar_rename" => edit_message(
            api_project()
                .rename(crate::api::RenameParams {
                    entity_id: a.str("entity_id"),
                    new_name: a.str("new_name"),
                    dry_run: dry_run(raw),
                    session_id: None,
                })
                .map(Value::from),
        ),
        "coderadar_create_entity" => edit_message(
            api_project()
                .create_entity(crate::api::CreateEntityParams {
                    file_path: a.str("file_path"),
                    language: a.str("language"),
                    kind: a.str("kind"),
                    name: a.str("name"),
                    body: a.str("body"),
                    decorators: a.strings("decorators"),
                    anchor: a.str("anchor"),
                    signature: a.opt_str("signature"),
                    dry_run: dry_run(raw),
                    session_id: None,
                })
                .map(Value::from),
        ),
        "coderadar_reindex" => match api_project()
            .reindex(crate::api::ReindexParams {
                with_embeddings: a.bool("with_embeddings"),
                full: a.bool("full"),
            })
            .map(Value::from)
        {
            Ok(value) => crate::render_remaining::reindex(value),
            Err(error) => Ok(format!("Reindex failed: {}", error_detail(&error))),
        },
        "coderadar_update_file" => {
            let file_path = a.str("file_path");
            let content = a.opt_str("content");
            match api_project()
                .update_file(crate::api::UpdateFileParams {
                    file_path: file_path.clone(),
                    content: content.clone(),
                    session_id: None,
                })
                .map(Value::from)
            {
                Ok(report) => {
                    crate::render_data::update_file(&file_path, &report, content.is_some())
                }
                Err(error) if error.starts_with("EngineError: ") => {
                    Ok(format!("Update failed: {}", error_detail(&error)))
                }
                Err(error) => Ok(op_error_text(&error, None)),
            }
        }
        "coderadar_set_project" => {
            let raw_path = a.str("project_path");
            let confirm = a.bool("confirm");
            let opened = match core_indexer::api::open_project(&raw_path, confirm, false) {
                Ok(value) => value,
                Err(error) => return Ok(op_error_text(&error, None)),
            };
            let root = opened
                .get("root")
                .and_then(Value::as_str)
                .unwrap_or(&raw_path)
                .to_string();
            if opened.get("source").and_then(Value::as_str) == Some("already") {
                return Ok(format!(
                    "Already serving `{root}` — nothing to switch. Use `coderadar_reindex` to refresh the index."
                ));
            }
            if let Some(session) = SESSION.get() {
                if let Err(error) = session.set_project(&root, true, coldstart) {
                    return Ok(op_error_text(&error, None));
                }
            } else if let Err(error) = crate::state::load(std::path::Path::new(&root)) {
                return Ok(op_error_text(&error, None));
            }
            let confirmed = opened
                .get("confirmed")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let mut first = format!("Switched to `{root}`");
            if confirmed {
                let marker = opened
                    .get("marker")
                    .and_then(Value::as_str)
                    .unwrap_or(".coderadar");
                first.push_str(&format!(" (marker {marker})"));
            } else {
                first.push_str(" — unconfirmed: no marker found, serving on your say-so");
            }
            let mut lines = vec![first];
            if let Some(ignored) = opened.get("config_ignored").and_then(Value::as_array)
                && !ignored.is_empty()
            {
                let shown: Vec<String> = ignored
                    .iter()
                    .take(3)
                    .map(|value| match value {
                        Value::String(text) => text.clone(),
                        other => other.to_string(),
                    })
                    .collect();
                let mut joined = shown.join(", ");
                if ignored.len() > 3 {
                    joined.push_str(", ...");
                }
                lines.push(format!(
                    "Config: {} setting(s) with no consumer were ignored ({joined}).",
                    ignored.len()
                ));
            }
            if let Some(error) = opened.get("config_error").filter(|value| !value.is_null()) {
                let text = match error {
                    Value::String(text) => text.clone(),
                    other => other.to_string(),
                };
                lines.push(format!(
                    "WARNING: config not applied ({text}) — this project runs on defaults, including default mutation policy."
                ));
            }
            if SESSION.get().is_some() {
                lines.push(
                    "Indexing restarted in the background — tool calls will wait for it or report progress."
                        .to_string(),
                );
            } else {
                lines.push(
                    "No background index handle in this process — call `coderadar_reindex` to build the new graph."
                        .to_string(),
                );
            }
            Ok(lines.join("\n"))
        }
        other => Err(format!("unknown tool `{other}`")),
    }
}

fn brief_params(a: &Args<'_>) -> Result<crate::api::PrBriefParams, String> {
    let max_items = a.i64("max_items");
    let reviewer_limit = a.i64("reviewer_limit");
    let history_limit = a.i64("history_limit");
    if max_items <= 0 {
        return Err("InvalidRequest: max_items must be at least 1".to_string());
    }
    if reviewer_limit < 0 || history_limit < 0 {
        return Err(
            "InvalidRequest: reviewer_limit and history_limit must not be negative".to_string(),
        );
    }
    Ok(crate::api::PrBriefParams {
        base: a.opt_str("base"),
        head: a.opt_str("head"),
        worktree: false,
        max_items: max_items as usize,
        reviewer_limit: reviewer_limit as usize,
        history_limit: history_limit as usize,
        include_emails: a.bool("include_emails"),
        exclude_authors: a.strings("exclude_authors").unwrap_or_default(),
        include_bots: a.bool("include_bots"),
    })
}

fn draft_params(a: &Args<'_>) -> Result<crate::api::IssueDraftParams, String> {
    let depth = a.i64("depth");
    let history_limit = a.i64("history_limit");
    let owner_limit = a.i64("owner_limit");
    let max_callers = a.i64("max_callers");
    let max_callees = a.i64("max_callees");
    let max_targets = a.i64("max_targets");
    if !(1..=10).contains(&depth) {
        return Err("InvalidRequest: depth must be between 1 and 10".to_string());
    }
    if history_limit < 0 || owner_limit < 0 || max_callers < 0 || max_callees < 0 || max_targets < 1
    {
        return Err(
            "InvalidRequest: limits must be non-negative and max_targets must be at least 1"
                .to_string(),
        );
    }
    Ok(crate::api::IssueDraftParams {
        symbols: a.strings("symbols").unwrap_or_default(),
        at: a.strings("at").unwrap_or_default(),
        paths: a.strings("paths").unwrap_or_default(),
        trace: a.opt_str("trace"),
        depth: depth as usize,
        history_limit: history_limit as usize,
        owner_limit: owner_limit as usize,
        max_callers: max_callers as usize,
        max_callees: max_callees as usize,
        max_targets: max_targets as usize,
        include_emails: a.bool("include_emails"),
        exclude_authors: a.strings("exclude_authors").unwrap_or_default(),
        include_bots: a.bool("include_bots"),
        compact: a.bool("compact"),
    })
}

fn call_extra_tool(name: &str, raw: &Value, a: &Args<'_>) -> Result<Value, String> {
    match name {
        "coderadar_blob_get" => {
            crate::port::blob_get(a.str("digest")).map(|value| value.unwrap_or(Value::Null))
        }
        "coderadar_stale_files" => {
            crate::port::stale_files(a.strings("paths").unwrap_or_default()).map(Value::Array)
        }
        "coderadar_read_source" => {
            let entity = crate::port::find_entity(a.str("entity_id"))?
                .ok_or_else(|| "NotFound: entity does not exist".to_string())?;
            crate::port::read_source(entity)?
                .map(Value::String)
                .ok_or_else(|| "ContentUnavailable: no source for that entity".to_string())
        }
        "coderadar_history_of" => crate::port::history_of(a.str("file"), None),
        "coderadar_pr_brief" => api_project()
            .pr_brief(crate::api::PrBriefParams {
                worktree: a.bool("worktree"),
                ..brief_params(a)?
            })
            .map(Value::from),
        "coderadar_pr_create" => api_project()
            .pr_create(crate::api::PrCreateParams {
                brief: brief_params(a)?,
                title: a.opt_str("title"),
                body: a.opt_str("body"),
                labels: a.strings("labels").unwrap_or_default(),
                repo: a.opt_str("repo"),
                draft: a.bool("draft"),
                dry_run: a.bool("dry_run"),
            })
            .map(Value::from),
        "coderadar_pr_check" => {
            let max_items = a.i64("max_items");
            if max_items <= 0 {
                return Err("InvalidRequest: max_items must be at least 1".to_string());
            }
            api_project()
                .pr_check(crate::api::PrCheckParams {
                    base: a.opt_str("base"),
                    head: a.opt_str("head"),
                    worktree: a.bool("worktree"),
                    max_items: max_items as usize,
                    strict: a.bool("strict"),
                })
                .map(Value::from)
        }
        "coderadar_issue_draft" => api_project().issue_draft(draft_params(a)?).map(Value::from),
        "coderadar_issue_create" => api_project()
            .issue_create(crate::api::IssueCreateParams {
                draft: draft_params(a)?,
                title: a.opt_str("title"),
                body: a.opt_str("body"),
                labels: a.strings("labels").unwrap_or_default(),
                repo: a.opt_str("repo"),
                allow_duplicate: a.bool("allow_duplicate"),
                dry_run: a.bool("dry_run"),
            })
            .map(Value::from),
        "coderadar_branches" => api_project()
            .branches(crate::api::GitBranchesParams {
                parent_ref: a.opt_str("parent_ref"),
            })
            .map(|rows| Value::Array(api_rows(rows))),
        "coderadar_git_head" => api_project()
            .head(crate::api::GitHeadParams {})
            .map(Value::from),
        "coderadar_git_status" => api_project()
            .git_status(crate::api::GitStatusParams {})
            .map(Value::from),
        "coderadar_git_is_clean" => {
            let root = served_root().to_string_lossy().into_owned();
            core_indexer::api::git_worktree_clean(&root).map(Value::Bool)
        }
        "coderadar_git_blame" => api_project()
            .blame(crate::api::GitBlameParams {
                file: a.str("file"),
            })
            .map(|rows| Value::Array(api_rows(rows))),
        "coderadar_git_diff" => api_project()
            .diff(crate::api::GitDiffParams {
                old: a.opt_str("old"),
                new: a.opt_str("new"),
            })
            .map(Value::from),
        "coderadar_git_branches" => api_project()
            .branches(crate::api::GitBranchesParams {
                parent_ref: a.opt_str("parent_ref"),
            })
            .map(|rows| Value::Array(api_rows(rows))),
        "coderadar_git_tags" => api_project()
            .git_tags(crate::api::GitListParams {})
            .map(|rows| Value::Array(api_rows(rows))),
        "coderadar_git_tag_create" => api_project()
            .git_tag_create(crate::api::GitTagCreateParams {
                name: a.str("name"),
                target: a.opt_str("target"),
                message: a.opt_str("message"),
                force: a.bool("force"),
                dry_run: a.bool("dry_run"),
            })
            .map(Value::from),
        "coderadar_git_tag_delete" => api_project()
            .git_tag_delete(crate::api::GitNamedDeleteParams {
                name: a.str("name"),
                dry_run: a.bool("dry_run"),
            })
            .map(Value::from),
        "coderadar_git_branch_create" => api_project()
            .git_branch_create(crate::api::GitBranchCreateParams {
                name: a.str("name"),
                start_point: a.opt_str("start_point"),
                force: a.bool("force"),
                dry_run: a.bool("dry_run"),
            })
            .map(Value::from),
        "coderadar_git_branch_rename" => api_project()
            .git_branch_rename(crate::api::GitBranchRenameParams {
                old: a.str("old"),
                new: a.str("new"),
                force: a.bool("force"),
                dry_run: a.bool("dry_run"),
            })
            .map(Value::from),
        "coderadar_git_branch_delete" => api_project()
            .git_branch_delete(crate::api::GitBranchDeleteParams {
                name: a.str("name"),
                force: a.bool("force"),
                dry_run: a.bool("dry_run"),
            })
            .map(Value::from),
        "coderadar_git_marks" => api_project()
            .git_marks(crate::api::GitListParams {})
            .map(|rows| Value::Array(api_rows(rows))),
        "coderadar_git_mark_create" => api_project()
            .git_mark_create(crate::api::GitMarkCreateParams {
                name: a.str("name"),
                target: a.opt_str("target"),
                message: a.opt_str("message"),
                force: a.bool("force"),
                dry_run: a.bool("dry_run"),
            })
            .map(Value::from),
        "coderadar_git_mark_resolve" => api_project()
            .git_mark_resolve(crate::api::GitNamedParams {
                name: a.str("name"),
            })
            .map(Value::from),
        "coderadar_git_mark_delete" => api_project()
            .git_mark_delete(crate::api::GitNamedDeleteParams {
                name: a.str("name"),
                dry_run: a.bool("dry_run"),
            })
            .map(Value::from),
        "coderadar_git_checkpoints" => api_project()
            .git_checkpoints(crate::api::GitListParams {})
            .map(|rows| Value::Array(api_rows(rows))),
        "coderadar_git_checkpoint_create" => api_project()
            .git_checkpoint_create(crate::api::GitCheckpointCreateParams {
                id: a.opt_str("id"),
                message: a.opt_str("message"),
                dry_run: a.bool("dry_run"),
            })
            .map(Value::from),
        "coderadar_git_checkpoint_delete" => api_project()
            .git_checkpoint_delete(crate::api::GitCheckpointDeleteParams {
                id: a.str("id"),
                dry_run: a.bool("dry_run"),
            })
            .map(Value::from),
        "coderadar_git_checkpoint_prune" => api_project()
            .git_checkpoint_prune(crate::api::GitCheckpointPruneParams {
                keep: a.i64("keep").max(0) as usize,
                dry_run: a.bool("dry_run"),
            })
            .map(Value::from),
        "coderadar_git_commit" => api_project()
            .git_commit(crate::api::GitCommitParams {
                message: a.str("message"),
                paths: a.strings("paths"),
                dry_run: a.bool("dry_run"),
            })
            .map(Value::from),
        "coderadar_git_switch" => api_project()
            .git_switch(crate::api::GitSwitchParams {
                branch: a.str("branch"),
                keep_dirty: a.bool("keep_dirty"),
                create: a.bool("create"),
                start_point: a.opt_str("start_point"),
                dry_run: a.bool("dry_run"),
            })
            .map(Value::from),
        "coderadar_git_merge" => api_project()
            .git_merge(crate::api::GitMergeParams {
                target: a.str("target"),
                message: a.opt_str("message"),
                dry_run: a.bool("dry_run"),
            })
            .map(Value::from),
        "coderadar_git_reset_soft" => api_project()
            .git_reset_soft(crate::api::GitResetSoftParams {
                target: a.str("target"),
                dry_run: a.bool("dry_run"),
            })
            .map(Value::from),
        "coderadar_git_reset_hard" => api_project()
            .git_reset_hard(crate::api::GitResetHardParams {
                target: a.str("target"),
                dry_run: a.bool("dry_run"),
            })
            .map(Value::from),
        "coderadar_git_clean" => api_project()
            .git_clean(crate::api::GitCleanParams {
                include_ignored: a.bool("include_ignored"),
                force: a.bool("force"),
                dry_run: a.bool("dry_run"),
            })
            .map(Value::from),
        "coderadar_git_cherry_pick" => api_project()
            .git_cherry_pick(crate::api::GitCherryPickParams {
                rev: a.str("rev"),
                dry_run: a.bool("dry_run"),
            })
            .map(Value::from),
        "coderadar_git_revert" => api_project()
            .git_revert(crate::api::GitRevertParams {
                rev: a.str("rev"),
                dry_run: a.bool("dry_run"),
            })
            .map(Value::from),
        "coderadar_git_rebase" => api_project()
            .git_rebase(crate::api::GitRebaseParams {
                onto: a.str("onto"),
                flatten: a.bool("flatten"),
                dry_run: a.bool("dry_run"),
            })
            .map(Value::from),
        "coderadar_git_checkpoint_restore" => api_project()
            .git_checkpoint_restore(crate::api::GitCheckpointRestoreParams {
                id: a.str("id"),
                dry_run: a.bool("dry_run"),
            })
            .map(Value::from),
        "coderadar_git_stashes" => api_project()
            .git_stashes(crate::api::GitListParams {})
            .map(|rows| Value::Array(api_rows(rows))),
        "coderadar_git_stash_push" => api_project()
            .git_stash_push(crate::api::GitStashPushParams {
                message: a.opt_str("message"),
                dry_run: a.bool("dry_run"),
            })
            .map(Value::from),
        "coderadar_git_stash_apply" => api_project()
            .git_stash_apply(crate::api::GitStashRefParams {
                id: a.opt_str("id"),
                dry_run: a.bool("dry_run"),
            })
            .map(Value::from),
        "coderadar_git_stash_pop" => api_project()
            .git_stash_pop(crate::api::GitStashRefParams {
                id: a.opt_str("id"),
                dry_run: a.bool("dry_run"),
            })
            .map(Value::from),
        "coderadar_git_stash_drop" => api_project()
            .git_stash_drop(crate::api::GitStashRefParams {
                id: a.opt_str("id"),
                dry_run: a.bool("dry_run"),
            })
            .map(Value::from),
        "coderadar_git_init" => api_project()
            .git_init(crate::api::GitInitParams {
                path: a.opt_str("path"),
                default_branch: a.opt_str("default_branch"),
                dry_run: a.bool("dry_run"),
            })
            .map(Value::from),
        "coderadar_lsp_status" => Ok(core_indexer::api::lsp_status()),
        "coderadar_lsp_definition" => {
            let root = crate::state::root()
                .ok_or_else(|| "No graph loaded — run coderadar init first".to_string())?;
            core_indexer::api::lsp_definition_args(&root.to_string_lossy(), raw)
        }
        "coderadar_lsp_override" => {
            let root = crate::state::root()
                .ok_or_else(|| "No graph loaded — run coderadar init first".to_string())?;
            let edges = a.raw("edges").unwrap_or(&Value::Null);
            core_indexer::api::lsp_override_edges(&root.to_string_lossy(), edges)
        }
        "coderadar_context" => core_indexer::api::graphrag_mcp(raw),
        "coderadar_cycles" => api_project()
            .cycles(crate::api::CyclesParams {
                level: a.str("level"),
                min_size: a.i64("min_size"),
            })
            .map(|rows| Value::Array(api_rows(rows))),
        "coderadar_coupling" => api_project()
            .coupling(crate::api::CouplingParams {
                min_fanout: a.i64("min_fanout"),
                min_complexity: a.i64("min_complexity"),
                types: a.opt_str("types"),
            })
            .map(|rows| Value::Array(api_rows(rows))),
        other => Err(format!("unknown tool `{other}`")),
    }
}

fn resource_entries() -> Vec<Value> {
    let mut rows = Vec::new();
    for name in crate::assets::SKILL_NAMES.iter().rev() {
        rows.push(json!({
            "uri": format!("skills://{name}"),
            "name": name,
            "description": crate::assets::skill_description(name).unwrap_or(""),
            "mimeType": "text/markdown",
        }));
    }
    for (name, description) in crate::assets::DOC_NAMES
        .iter()
        .zip(crate::assets::DOC_DESCRIPTIONS)
    {
        rows.push(json!({
            "uri": format!("docs://{name}"),
            "name": name,
            "description": description,
            "mimeType": "text/markdown",
        }));
    }
    rows
}

fn read_resource(uri: &str) -> Result<Value, String> {
    let (text, mime) = if let Some(name) = uri.strip_prefix("skills://") {
        (
            crate::assets::skill_text(name).ok_or_else(|| format!("unknown resource {uri:?}"))?,
            "text/markdown",
        )
    } else if let Some(name) = uri.strip_prefix("docs://") {
        (
            crate::assets::doc_text(name).ok_or_else(|| format!("unknown resource {uri:?}"))?,
            "text/markdown",
        )
    } else {
        return Err(format!("unknown resource {uri:?}"));
    };
    Ok(json!({
        "contents": [{"uri": uri, "mimeType": mime, "text": text}],
    }))
}

fn invalid_params(id: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {"code": -32602, "message": "Invalid request parameters", "data": ""},
    })
}

fn method_not_found(id: Value, method: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {"code": -32601, "message": "Method not found", "data": method},
    })
}

fn valid_initialize(params: Option<&Value>) -> bool {
    params.and_then(Value::as_object).is_some_and(|map| {
        map.get("protocolVersion").is_some_and(Value::is_string)
            && map.get("capabilities").is_some_and(Value::is_object)
            && map
                .get("clientInfo")
                .and_then(Value::as_object)
                .is_some_and(|info| {
                    info.get("name").is_some_and(Value::is_string)
                        && info.get("version").is_some_and(Value::is_string)
                })
    })
}

fn valid_complete(params: Option<&Value>) -> bool {
    let Some(map) = params.and_then(Value::as_object) else {
        return false;
    };
    let arg_ok = map
        .get("argument")
        .and_then(Value::as_object)
        .is_some_and(|arg| {
            arg.get("name").is_some_and(Value::is_string)
                && arg.get("value").is_some_and(Value::is_string)
        });
    if !arg_ok {
        return false;
    }
    let Some(reference) = map.get("ref").and_then(Value::as_object) else {
        return false;
    };
    match reference.get("type").and_then(Value::as_str) {
        None | Some("ref/prompt") => reference.get("name").is_some_and(Value::is_string),
        Some("ref/resource") => reference.get("uri").is_some_and(Value::is_string),
        _ => false,
    }
}

fn valid_set_level(params: Option<&Value>) -> bool {
    params
        .and_then(Value::as_object)
        .and_then(|map| map.get("level"))
        .and_then(Value::as_str)
        .is_some_and(|level| {
            [
                "debug",
                "info",
                "notice",
                "warning",
                "error",
                "critical",
                "alert",
                "emergency",
            ]
            .contains(&level)
        })
}

fn dispatch(message: &Value) -> Option<Value> {
    let id = message.get("id").cloned().unwrap_or(Value::Null);
    let method = message.get("method").and_then(Value::as_str)?;
    if method.starts_with("notifications/") {
        return None;
    }
    let response = match method {
        "initialize" => {
            if !valid_initialize(message.get("params")) {
                invalid_params(id)
            } else {
                let requested = message
                    .get("params")
                    .and_then(|params| params.get("protocolVersion"))
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "protocolVersion": negotiated_protocol(requested),
                        "serverInfo": {"name": "CodeRadar", "version": env!("CARGO_PKG_VERSION")},
                        "capabilities": {
                            "experimental": {},
                            "prompts": {"listChanged": false},
                            "resources": {"listChanged": false, "subscribe": false},
                            "tools": {"listChanged": false},
                        },
                        "instructions": crate::assets::SERVER_INSTRUCTIONS,
                    },
                })
            }
        }
        "ping" => json!({"jsonrpc": "2.0", "id": id, "result": {}}),
        "tools/list" => json!({
            "jsonrpc": "2.0", "id": id,
            "result": {"tools": tool_catalogue()},
        }),
        "prompts/list" => json!({
            "jsonrpc": "2.0", "id": id, "result": {"prompts": []},
        }),
        "resources/templates/list" => json!({
            "jsonrpc": "2.0", "id": id, "result": {"resourceTemplates": []},
        }),
        "resources/list" => json!({
            "jsonrpc": "2.0", "id": id,
            "result": {"resources": resource_entries()},
        }),
        "resources/read" => {
            let params = message.get("params").unwrap_or(&Value::Null);
            let Some(uri) = params.get("uri").and_then(Value::as_str) else {
                return Some(invalid_params(id));
            };
            match read_resource(uri) {
                Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
                Err(_) => json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "error": {
                        "code": -32602,
                        "message": format!("Unknown resource: {uri}"),
                        "data": {"uri": uri},
                    },
                }),
            }
        }
        "logging/setLevel" => {
            if valid_set_level(message.get("params")) {
                method_not_found(id, method)
            } else {
                invalid_params(id)
            }
        }
        "completion/complete" => {
            if valid_complete(message.get("params")) {
                method_not_found(id, method)
            } else {
                invalid_params(id)
            }
        }
        "tools/call" => {
            let params = message.get("params").unwrap_or(&Value::Null);
            let Some(name) = params.get("name").and_then(Value::as_str) else {
                return Some(invalid_params(id));
            };
            if find(name).is_none() {
                return Some(tool_result(id, Err(format!("Unknown tool: {name}")), false));
            }
            let arguments = params.get("arguments").unwrap_or(&Value::Null);
            if !arguments.is_null() && !arguments.is_object() {
                return Some(invalid_params(id));
            }
            if let Some(session) = SESSION.get() {
                if let Err(error) = session.ensure_ready() {
                    return Some(tool_result(id, Err(error), false));
                }
                if let Some(path) = session.retarget(coldstart)
                    && let Err(error) = crate::state::load(&path)
                {
                    return Some(tool_result(id, Err(error), false));
                }
            }
            let shared = is_shared_tool(name);
            tool_result(id, call_tool(name, arguments), shared)
        }
        _ => method_not_found(id, method),
    };
    Some(response)
}

/// Serve newline-delimited JSON-RPC on stdin until EOF.
///
/// # Errors
/// Returns an I/O error only; protocol errors are replied to inline.
pub fn serve(path_flag: Option<&str>) -> Result<(), String> {
    let launch = std::env::current_dir().unwrap_or_default();
    let env_path = std::env::var("CODERADAR_MCP_PATH").ok();
    let path_flag = path_flag.map(str::to_string).or(env_path);
    let session = McpSession::new(launch, path_flag.as_deref());
    eprintln!("{}", session.describe());
    let root = PathBuf::from(session.root()["path"].as_str().unwrap_or("."));
    let _ = SESSION.set(session.clone());
    let _activation = core_indexer::api::activate_config(&root.to_string_lossy());
    let _ = std::env::set_current_dir(&root);
    session.begin(coldstart);
    let timeout = std::env::var("CODERADAR_HANDSHAKE_TIMEOUT")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(60);
    let guard = HandshakeGuard::arm(timeout);
    let _watchdog = ParentWatchdog::start();
    let stdout = std::io::stdout();
    let mut writer = stdout.lock();
    let rx = stdin_messages(&session);

    for parsed in rx {
        guard.disarm();
        let message: Value = match parsed {
            Ok(value) => value,
            Err(error) => {
                writeln!(writer, "{}", json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32700, "message": error}}))
                    .map_err(|e| e.to_string())?;
                continue;
            }
        };
        let roots_line = if message.get("method").and_then(Value::as_str) == Some("tools/call") {
            session.roots_request_line()
        } else {
            None
        };
        if let Some(line) = roots_line {
            writeln!(writer, "{line}").map_err(|e| e.to_string())?;
            writer.flush().map_err(|e| e.to_string())?;
            session.wait_for_roots();
        }
        if let Some(response) = dispatch(&message) {
            writeln!(
                writer,
                "{}",
                serde_json::to_string(&response).map_err(|e| e.to_string())?
            )
            .map_err(|e| e.to_string())?;
            writer.flush().map_err(|e| e.to_string())?;
        }
    }
    guard.disarm();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nested_project_path_selects_the_marker_root() {
        let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..");
        let repo = canonical(&repo);
        let nested = repo.join("py_agent").join("src");
        assert_eq!(selected_project(&nested.to_string_lossy()), Some(repo));
    }

    #[test]
    fn invalid_request_errors_drop_the_exception_prefix() {
        assert_eq!(
            op_error_message("InvalidRequest: Please provide a query."),
            "Please provide a query."
        );
    }

    #[test]
    fn path_comparison_is_case_insensitive_on_windows() {
        let left = std::path::Path::new("D:/User/Project");
        let right = std::path::Path::new(r"d:\user\project");
        assert_eq!(compare_path(left, right), cfg!(windows));
    }
}

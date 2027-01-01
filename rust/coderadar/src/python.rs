//! PyO3 bindings for the `coderadar` crate (moved out of `lib.rs` so
//! non-Python feature builds link no pyo3).

use pyo3::exceptions::PyRuntimeError;
use pyo3::prelude::*;

use super::*;

fn api_project() -> crate::api::Project {
    let root = crate::state::root()
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_default();
    crate::api::Project::attached(&root)
}

fn api_rows(rows: Vec<crate::api::Row>) -> Vec<serde_json::Value> {
    rows.into_iter().map(Into::into).collect()
}

// The Python API's error taxonomy is part of the contract: callers catch
// `NoIndex`, `InvalidRequest`, etc. by class, not by message text.
pyo3::create_exception!(coderadar, OpError, pyo3::exceptions::PyException);

pyo3::create_exception!(coderadar, NoExtension, OpError);

pyo3::create_exception!(coderadar, NoIndex, OpError);

pyo3::create_exception!(coderadar, InvalidRequest, OpError);

pyo3::create_exception!(coderadar, TemporalUnsupported, InvalidRequest);

pyo3::create_exception!(coderadar, NotFound, OpError);

pyo3::create_exception!(coderadar, EngineError, OpError);

pyo3::create_exception!(coderadar, MissingDependency, OpError);

pyo3::create_exception!(coderadar, NoEmbeddings, OpError);

pyo3::create_exception!(coderadar, MutationFailed, OpError);

pyo3::create_exception!(coderadar, ContentUnavailable, OpError);

#[allow(unused_imports)]
use pynum::Num;

fn error(message: String) -> PyErr {
    use pyo3::exceptions as e;
    let (kind, text) = message.split_once(": ").unwrap_or(("", message.as_str()));
    let text = text.to_string();
    match kind {
        "TypeError" => e::PyTypeError::new_err(text),
        "KeyError" => e::PyKeyError::new_err(text),
        "IndexError" => e::PyIndexError::new_err(text),
        "OverflowError" => e::PyOverflowError::new_err(text),
        "ZeroDivisionError" => e::PyZeroDivisionError::new_err(text),
        "AttributeError" => e::PyAttributeError::new_err(text),
        "RuntimeError" => e::PyRuntimeError::new_err(text),
        "NotImplementedError" => e::PyNotImplementedError::new_err(text),
        "LookupError" => e::PyLookupError::new_err(text),
        "ArithmeticError" => e::PyArithmeticError::new_err(text),
        "UnicodeError" => e::PyUnicodeError::new_err(text),
        "ValueError" => e::PyValueError::new_err(text),
        "NoIndex" => NoIndex::new_err(text),
        "InvalidRequest" => InvalidRequest::new_err(text),
        "NotFound" => NotFound::new_err(text),
        "EngineError" => EngineError::new_err(text),
        "MissingDependency" => MissingDependency::new_err(text),
        "NoEmbeddings" => NoEmbeddings::new_err(text),
        "MutationFailed" => MutationFailed::new_err(text),
        "ContentUnavailable" => ContentUnavailable::new_err(text),
        "TemporalUnsupported" => TemporalUnsupported::new_err(text),
        _ => e::PyValueError::new_err(message),
    }
}

fn friendly_entity_id_inner(entity_id: String) -> Result<String, String> {
    let out = port::friendly_entity_id(entity_id)?;
    Ok(out)
}

/// `friendly_entity_id`.
#[pyfunction]
#[pyo3(name = "friendly_entity_id", signature = (entity_id))]
fn friendly_entity_id(entity_id: String) -> PyResult<String> {
    friendly_entity_id_inner(entity_id).map_err(error)
}

fn canonical_entity_id_inner(entity_id: String) -> Result<String, String> {
    let out = port::canonical_entity_id(entity_id)?;
    Ok(out)
}

/// `canonical_entity_id`.
#[pyfunction]
#[pyo3(name = "canonical_entity_id", signature = (entity_id))]
fn canonical_entity_id(entity_id: String) -> PyResult<String> {
    canonical_entity_id_inner(entity_id).map_err(error)
}

fn display_file_inner(d: Bound<'_, PyAny>) -> Result<String, String> {
    let d: serde_json::Value = crate::pyconv::FromPy::from_py(&d)?;
    let out = port::display_file(d)?;
    Ok(out)
}

/// `display_file`.
#[pyfunction]
#[pyo3(name = "display_file", signature = (d))]
fn display_file(d: Bound<'_, PyAny>) -> PyResult<String> {
    display_file_inner(d).map_err(error)
}

fn find_entity_inner(entity_id: String) -> Result<Option<serde_json::Value>, String> {
    let out = port::find_entity(entity_id)?;
    Ok(out)
}

/// `find_entity`.
#[pyfunction]
#[pyo3(name = "find_entity", signature = (entity_id))]
fn find_entity(py: Python<'_>, entity_id: String) -> PyResult<Py<PyAny>> {
    find_entity_inner(entity_id)
        .map_err(error)
        .and_then(|v| crate::pyconv::ToPy::to_py(&v, py))
}

fn callers_inner(entity_id: String) -> Result<Vec<serde_json::Value>, String> {
    let out = api_project().callers(crate::api::CallersParams { entity_id })?;
    Ok(api_rows(out))
}

/// `callers`.
#[pyfunction]
#[pyo3(name = "callers", signature = (entity_id))]
fn callers(py: Python<'_>, entity_id: String) -> PyResult<Py<PyAny>> {
    callers_inner(entity_id)
        .map_err(error)
        .and_then(|v| crate::pyconv::ToPy::to_py(&v, py))
}

fn callees_inner(entity_id: String) -> Result<Vec<serde_json::Value>, String> {
    let out = api_project().callees(crate::api::CalleesParams { entity_id })?;
    Ok(api_rows(out))
}

/// `callees`.
#[pyfunction]
#[pyo3(name = "callees", signature = (entity_id))]
fn callees(py: Python<'_>, entity_id: String) -> PyResult<Py<PyAny>> {
    callees_inner(entity_id)
        .map_err(error)
        .and_then(|v| crate::pyconv::ToPy::to_py(&v, py))
}

fn suggest_entities_inner(entity_id: String, limit: i64) -> Result<Vec<serde_json::Value>, String> {
    let out = port::suggest_entities(entity_id, limit)?;
    Ok(out)
}

/// `suggest_entities`.
#[pyfunction]
#[pyo3(name = "suggest_entities", signature = (entity_id, limit=3))]
fn suggest_entities(py: Python<'_>, entity_id: String, limit: i64) -> PyResult<Py<PyAny>> {
    suggest_entities_inner(entity_id, limit)
        .map_err(error)
        .and_then(|v| crate::pyconv::ToPy::to_py(&v, py))
}

fn search_inner(
    query: String,
    kind: Option<String>,
    top_k: i64,
) -> Result<Vec<serde_json::Value>, String> {
    let out = api_project().search(crate::api::SearchParams { query, kind, top_k })?;
    Ok(api_rows(out))
}

/// `search`.
#[pyfunction]
#[pyo3(name = "search", signature = (query, kind=None, top_k=10))]
fn search(py: Python<'_>, query: String, kind: Option<String>, top_k: i64) -> PyResult<Py<PyAny>> {
    search_inner(query, kind, top_k)
        .map_err(error)
        .and_then(|v| crate::pyconv::ToPy::to_py(&v, py))
}

fn search_symbols_inner(
    query: String,
    top_k: i64,
    raw: bool,
) -> Result<Vec<serde_json::Value>, String> {
    let out = port::search_symbols(query, top_k, raw)?;
    Ok(out)
}

/// `search_symbols`.
#[pyfunction]
#[pyo3(name = "search_symbols", signature = (query, top_k=10, raw=false))]
fn search_symbols(py: Python<'_>, query: String, top_k: i64, raw: bool) -> PyResult<Py<PyAny>> {
    search_symbols_inner(query, top_k, raw)
        .map_err(error)
        .and_then(|v| crate::pyconv::ToPy::to_py(&v, py))
}

fn node_inner(entity_id: String, include_neighbors: bool) -> Result<serde_json::Value, String> {
    let out = api_project().node(crate::api::NodeParams {
        entity_id,
        include_neighbors,
    })?;
    Ok(out.into())
}

/// `node`.
#[pyfunction]
#[pyo3(name = "node", signature = (entity_id, include_neighbors=false))]
fn node(py: Python<'_>, entity_id: String, include_neighbors: bool) -> PyResult<Py<PyAny>> {
    node_inner(entity_id, include_neighbors)
        .map_err(error)
        .and_then(|v| crate::pyconv::ToPy::to_py(&v, py))
}

fn affected_inner(entity_id: String, max_depth: i64) -> Result<serde_json::Value, String> {
    let out = api_project().affected(crate::api::AffectedParams {
        entity_id,
        max_depth,
    })?;
    Ok(out.into())
}

/// `affected`.
#[pyfunction]
#[pyo3(name = "affected", signature = (entity_id, max_depth=5))]
fn affected(py: Python<'_>, entity_id: String, max_depth: i64) -> PyResult<Py<PyAny>> {
    affected_inner(entity_id, max_depth)
        .map_err(error)
        .and_then(|v| crate::pyconv::ToPy::to_py(&v, py))
}

fn module_children_inner(module_id: String) -> Result<serde_json::Value, String> {
    let out = api_project().module_children(crate::api::ModuleChildrenParams { module_id })?;
    Ok(out.into())
}

/// `module_children`.
#[pyfunction]
#[pyo3(name = "module_children", signature = (module_id))]
fn module_children(py: Python<'_>, module_id: String) -> PyResult<Py<PyAny>> {
    module_children_inner(module_id)
        .map_err(error)
        .and_then(|v| crate::pyconv::ToPy::to_py(&v, py))
}

fn resolve_inner(name: String, limit: i64) -> Result<serde_json::Value, String> {
    let out = api_project().resolve(crate::api::ResolveParams { name, limit })?;
    Ok(out.into())
}

/// `resolve`.
#[pyfunction]
#[pyo3(name = "resolve", signature = (name, limit=5))]
fn resolve(py: Python<'_>, name: String, limit: i64) -> PyResult<Py<PyAny>> {
    resolve_inner(name, limit)
        .map_err(error)
        .and_then(|v| crate::pyconv::ToPy::to_py(&v, py))
}

fn normalize_query_spelling_inner(query: String) -> Result<String, String> {
    let out = port::normalize_query_spelling(query)?;
    Ok(out)
}

/// `normalize_query_spelling`.
#[pyfunction]
#[pyo3(name = "normalize_query_spelling", signature = (query))]
fn normalize_query_spelling(query: String) -> PyResult<String> {
    normalize_query_spelling_inner(query).map_err(error)
}

fn parse_names_inner(query: String, symbols: Bound<'_, PyAny>) -> Result<Vec<String>, String> {
    let symbols: Option<Vec<String>> = crate::pyconv::FromPy::from_py(&symbols)?;
    let out = port::parse_names(query, symbols)?;
    Ok(out)
}

/// `parse_names`.
#[pyfunction]
#[pyo3(name = "parse_names", signature = (query, symbols=None))]
fn parse_names(
    py: Python<'_>,
    query: String,
    symbols: Option<Bound<'_, PyAny>>,
) -> PyResult<Vec<String>> {
    let symbols = symbols.unwrap_or_else(|| py.None().into_bound(py));
    parse_names_inner(query, symbols).map_err(error)
}

fn resolve_names_inner(names: Vec<String>) -> Result<Vec<serde_json::Value>, String> {
    let out = port::resolve_names(names)?;
    Ok(out)
}

/// `resolve_names`.
#[pyfunction]
#[pyo3(name = "resolve_names", signature = (names))]
fn resolve_names(py: Python<'_>, names: Vec<String>) -> PyResult<Py<PyAny>> {
    resolve_names_inner(names)
        .map_err(error)
        .and_then(|v| crate::pyconv::ToPy::to_py(&v, py))
}

fn explore_inner(
    query: String,
    symbols: Bound<'_, PyAny>,
    direction: String,
    max_files: i64,
) -> Result<serde_json::Value, String> {
    let symbols: Option<Vec<String>> = crate::pyconv::FromPy::from_py(&symbols)?;
    let out = api_project().explore(crate::api::ExploreParams {
        query,
        symbols,
        direction,
        max_files,
    })?;
    Ok(out.into())
}

/// `explore`.
#[pyfunction]
#[pyo3(name = "explore", signature = (query=String::from(""), symbols=None, direction=String::from("both"), max_files=8))]
fn explore(
    py: Python<'_>,
    query: String,
    symbols: Option<Bound<'_, PyAny>>,
    direction: String,
    max_files: i64,
) -> PyResult<Py<PyAny>> {
    let symbols = symbols.unwrap_or_else(|| py.None().into_bound(py));
    explore_inner(query, symbols, direction, max_files)
        .map_err(error)
        .and_then(|v| crate::pyconv::ToPy::to_py(&v, py))
}

fn traverse_inner(
    entity_id: String,
    direction: String,
    edge_kinds: Bound<'_, PyAny>,
    max_depth: i64,
) -> Result<serde_json::Value, String> {
    let edge_kinds: Option<Vec<String>> = crate::pyconv::FromPy::from_py(&edge_kinds)?;
    let out = api_project().traverse(crate::api::TraverseParams {
        entity_id,
        direction,
        edge_kinds,
        max_depth,
    })?;
    Ok(out.into())
}

/// `traverse`.
#[pyfunction]
#[pyo3(name = "traverse", signature = (entity_id, direction=String::from("both"), edge_kinds=None, max_depth=3))]
fn traverse(
    py: Python<'_>,
    entity_id: String,
    direction: String,
    edge_kinds: Option<Bound<'_, PyAny>>,
    max_depth: i64,
) -> PyResult<Py<PyAny>> {
    let edge_kinds = edge_kinds.unwrap_or_else(|| py.None().into_bound(py));
    traverse_inner(entity_id, direction, edge_kinds, max_depth)
        .map_err(error)
        .and_then(|v| crate::pyconv::ToPy::to_py(&v, py))
}

fn query_inner(query: String) -> Result<Vec<serde_json::Value>, String> {
    let out = api_project().query(crate::api::QueryParams { query })?;
    Ok(api_rows(out))
}

/// `query`.
#[pyfunction]
#[pyo3(name = "query", signature = (query))]
fn query(py: Python<'_>, query: String) -> PyResult<Py<PyAny>> {
    query_inner(query)
        .map_err(error)
        .and_then(|v| crate::pyconv::ToPy::to_py(&v, py))
}

fn canonical_file_path_inner(file_path: String) -> Result<String, String> {
    let out = port::canonical_file_path(file_path)?;
    Ok(out)
}

/// `canonical_file_path`.
#[pyfunction]
#[pyo3(name = "canonical_file_path", signature = (file_path))]
fn canonical_file_path(file_path: String) -> PyResult<String> {
    canonical_file_path_inner(file_path).map_err(error)
}

fn blob_get_inner(digest: String) -> Result<Option<serde_json::Value>, String> {
    let out = port::blob_get(digest)?;
    Ok(out)
}

/// `blob_get`.
#[pyfunction]
#[pyo3(name = "blob_get", signature = (digest))]
fn blob_get(py: Python<'_>, digest: String) -> PyResult<Py<PyAny>> {
    blob_get_inner(digest)
        .map_err(error)
        .and_then(|v| crate::pyconv::ToPy::to_py(&v, py))
}

fn normalize_timestamp_inner(timestamp: String) -> Result<String, String> {
    core_indexer::api::normalize_timestamp(&timestamp)
}

/// `normalize_timestamp` — Macrame canonical UTC, or `InvalidRequest`.
#[pyfunction]
#[pyo3(name = "normalize_timestamp", signature = (timestamp))]
fn normalize_timestamp(timestamp: String) -> PyResult<String> {
    normalize_timestamp_inner(timestamp).map_err(error)
}

fn lookup_entities_at_inner(
    entity_ids: Vec<String>,
    timestamp: String,
    branch: String,
    strict: bool,
    at: Option<String>,
    valid: bool,
) -> Result<serde_json::Value, String> {
    if let Some(root) = crate::port::git_history_project() {
        return core_indexer::api::lookup_at_git(
            &root,
            &entity_ids,
            &timestamp,
            &branch,
            strict,
            at.as_deref(),
            valid,
        );
    }
    core_indexer::api::lookup_at(
        &entity_ids,
        &timestamp,
        &branch,
        strict,
        at.as_deref(),
        valid,
    )
}

/// Batched as-of-T entity fold: `{entities: {id: dict | None}, predates_recorded_history,
/// basis, horizon, sha, dirty_at_commit, address, parent_drift, fold_ts, lineage}`.
#[pyfunction]
#[pyo3(name = "lookup_entities_at", signature = (entity_ids, timestamp, branch=String::from("main"), strict=false, at=None, valid=false))]
fn lookup_entities_at(
    py: Python<'_>,
    entity_ids: Vec<String>,
    timestamp: String,
    branch: String,
    strict: bool,
    at: Option<String>,
    valid: bool,
) -> PyResult<Py<PyAny>> {
    lookup_entities_at_inner(entity_ids, timestamp, branch, strict, at, valid)
        .map_err(error)
        .and_then(|v| crate::pyconv::ToPy::to_py(&v, py))
}

fn lookup_entity_at_inner(
    entity_id: String,
    timestamp: String,
    branch: String,
    strict: bool,
    at: Option<String>,
    valid: bool,
) -> Result<serde_json::Value, String> {
    let batch = lookup_entities_at_inner(
        vec![entity_id.clone()],
        timestamp,
        branch,
        strict,
        at,
        valid,
    )?;
    let mut out = batch.as_object().cloned().unwrap_or_default();
    let entity = out
        .get("entities")
        .and_then(|entities| entities.get(&entity_id))
        .cloned()
        .unwrap_or(serde_json::Value::Null);
    out.remove("entities");
    out.insert("entity".to_string(), entity);
    Ok(serde_json::Value::Object(out))
}

/// One entity as of T plus the arm's metadata; `entity` is `None` when absent.
#[pyfunction]
#[pyo3(name = "lookup_entity_at", signature = (entity_id, timestamp, branch=String::from("main"), strict=false, at=None, valid=false))]
fn lookup_entity_at(
    py: Python<'_>,
    entity_id: String,
    timestamp: String,
    branch: String,
    strict: bool,
    at: Option<String>,
    valid: bool,
) -> PyResult<Py<PyAny>> {
    lookup_entity_at_inner(entity_id, timestamp, branch, strict, at, valid)
        .map_err(error)
        .and_then(|v| crate::pyconv::ToPy::to_py(&v, py))
}

fn entity_source_ref_at_inner(
    entity_id: String,
    timestamp: String,
    branch: String,
    strict: bool,
    at: Option<String>,
    valid: bool,
) -> Result<serde_json::Value, String> {
    let batch = if let Some(root) = crate::port::git_history_project() {
        core_indexer::api::source_refs_at_git(
            &root,
            std::slice::from_ref(&entity_id),
            &timestamp,
            &branch,
            strict,
            at.as_deref(),
            valid,
        )?
    } else {
        core_indexer::api::source_refs_at(
            std::slice::from_ref(&entity_id),
            &timestamp,
            &branch,
            strict,
            at.as_deref(),
            valid,
        )?
    };
    Ok(batch
        .get("refs")
        .and_then(|refs| refs.get(&entity_id))
        .cloned()
        .unwrap_or(serde_json::Value::Null))
}

/// Where one entity's bytes live at T (ten keys), or `None` when absent.
#[pyfunction]
#[pyo3(name = "entity_source_ref_at", signature = (entity_id, timestamp, branch=String::from("main"), strict=false, at=None, valid=false))]
fn entity_source_ref_at(
    py: Python<'_>,
    entity_id: String,
    timestamp: String,
    branch: String,
    strict: bool,
    at: Option<String>,
    valid: bool,
) -> PyResult<Py<PyAny>> {
    entity_source_ref_at_inner(entity_id, timestamp, branch, strict, at, valid)
        .map_err(error)
        .and_then(|v| crate::pyconv::ToPy::to_py(&v, py))
}

/// Downstream walk as of T: the engine's one temporal traversal, not a copy.
#[pyfunction]
#[pyo3(name = "traverse_at", signature = (start_id, max_depth, edge_kinds, direction, timestamp, branch=String::from("main"), strict=false, at=None, valid=false))]
fn traverse_at(
    py: Python<'_>,
    start_id: String,
    max_depth: i64,
    edge_kinds: Vec<String>,
    direction: String,
    timestamp: String,
    branch: String,
    strict: bool,
    at: Option<String>,
    valid: bool,
) -> PyResult<Vec<Py<PyAny>>> {
    core_indexer::traverse_at_nodes_ctx(
        py,
        &start_id,
        max_depth.max(0) as usize,
        &edge_kinds,
        &direction,
        &timestamp,
        &branch,
        strict,
        at.as_deref(),
        valid,
    )
}

fn read_source_inner(entity: Bound<'_, PyAny>) -> Result<Option<String>, String> {
    let entity: serde_json::Value = crate::pyconv::FromPy::from_py(&entity)?;
    let out = port::read_source(entity)?;
    Ok(out)
}

/// `read_source`.
#[pyfunction]
#[pyo3(name = "read_source", signature = (entity))]
fn read_source(entity: Bound<'_, PyAny>) -> PyResult<Option<String>> {
    read_source_inner(entity).map_err(error)
}

fn stale_files_inner(file_paths: Vec<String>) -> Result<Vec<serde_json::Value>, String> {
    let out = port::stale_files(file_paths)?;
    Ok(out)
}

/// `stale_files`.
#[pyfunction]
#[pyo3(name = "stale_files", signature = (file_paths))]
fn stale_files(py: Python<'_>, file_paths: Vec<String>) -> PyResult<Py<PyAny>> {
    stale_files_inner(file_paths)
        .map_err(error)
        .and_then(|v| crate::pyconv::ToPy::to_py(&v, py))
}

fn dead_code_inner(
    min_confidence: f64,
    include_test_reachable: bool,
    max_findings: i64,
) -> Result<Vec<serde_json::Value>, String> {
    let out = api_project().dead_code(crate::api::DeadCodeParams {
        min_confidence,
        include_test_reachable,
        max_findings,
    })?;
    Ok(api_rows(out))
}

/// `dead_code`.
#[pyfunction]
#[pyo3(name = "dead_code", signature = (min_confidence=0.6, include_test_reachable=false, max_findings=100))]
fn dead_code(
    py: Python<'_>,
    min_confidence: f64,
    include_test_reachable: bool,
    max_findings: i64,
) -> PyResult<Py<PyAny>> {
    dead_code_inner(min_confidence, include_test_reachable, max_findings)
        .map_err(error)
        .and_then(|v| crate::pyconv::ToPy::to_py(&v, py))
}

fn get_smells_inner(
    entity_id: Option<String>,
    rule_id: Option<String>,
    strictness: String,
) -> Result<Vec<serde_json::Value>, String> {
    let out = api_project().get_smells(crate::api::GetSmellsParams {
        entity_id,
        rule_id,
        strictness,
    })?;
    Ok(api_rows(out))
}

/// `get_smells`.
#[pyfunction]
#[pyo3(name = "get_smells", signature = (entity_id=None, rule_id=None, strictness=String::from("normal")))]
fn get_smells(
    py: Python<'_>,
    entity_id: Option<String>,
    rule_id: Option<String>,
    strictness: String,
) -> PyResult<Py<PyAny>> {
    get_smells_inner(entity_id, rule_id, strictness)
        .map_err(error)
        .and_then(|v| crate::pyconv::ToPy::to_py(&v, py))
}

fn find_clones_inner(
    min_lines: i64,
    min_similarity: f64,
    max_groups: i64,
) -> Result<Vec<serde_json::Value>, String> {
    let out = api_project().find_clones(crate::api::FindClonesParams {
        min_lines,
        min_similarity,
        max_groups,
    })?;
    Ok(api_rows(out))
}

/// `find_clones`.
#[pyfunction]
#[pyo3(name = "find_clones", signature = (min_lines=10, min_similarity=0.8, max_groups=100))]
fn find_clones(
    py: Python<'_>,
    min_lines: i64,
    min_similarity: f64,
    max_groups: i64,
) -> PyResult<Py<PyAny>> {
    find_clones_inner(min_lines, min_similarity, max_groups)
        .map_err(error)
        .and_then(|v| crate::pyconv::ToPy::to_py(&v, py))
}

fn find_scaffolding_inner(
    include_secrets: bool,
    max_findings: i64,
) -> Result<Vec<serde_json::Value>, String> {
    let out = api_project().find_scaffolding(crate::api::FindScaffoldingParams {
        include_secrets,
        max_findings,
    })?;
    Ok(api_rows(out))
}

/// `find_scaffolding`.
#[pyfunction]
#[pyo3(name = "find_scaffolding", signature = (include_secrets=false, max_findings=100))]
fn find_scaffolding(
    py: Python<'_>,
    include_secrets: bool,
    max_findings: i64,
) -> PyResult<Py<PyAny>> {
    find_scaffolding_inner(include_secrets, max_findings)
        .map_err(error)
        .and_then(|v| crate::pyconv::ToPy::to_py(&v, py))
}

fn replace_body_inner(
    entity_id: String,
    new_body: String,
    expected_hash: Option<String>,
    dry_run: bool,
    graph: Option<Bound<'_, PyAny>>,
) -> Result<serde_json::Value, String> {
    let graph: Option<serde_json::Value> = match &graph {
        None => None,
        Some(v) => Some(crate::pyconv::FromPy::from_py(v)?),
    };
    let _ = graph;
    let out = api_project().replace_body(crate::api::ReplaceBodyParams {
        entity_id,
        new_body,
        expected_hash,
        dry_run,
        session_id: None,
    })?;
    Ok(out.into())
}

/// `replace_body`.
#[pyfunction]
#[pyo3(name = "replace_body", signature = (entity_id, new_body, expected_hash=None, dry_run=true, *, graph=None))]
fn replace_body(
    py: Python<'_>,
    entity_id: String,
    new_body: String,
    expected_hash: Option<String>,
    dry_run: bool,
    graph: Option<Bound<'_, PyAny>>,
) -> PyResult<Py<PyAny>> {
    replace_body_inner(entity_id, new_body, expected_hash, dry_run, graph)
        .map_err(error)
        .and_then(|v| crate::pyconv::ToPy::to_py(&v, py))
}

fn update_signature_inner(
    entity_id: String,
    new_signature: String,
    inject_defaults: bool,
    dry_run: bool,
    graph: Option<Bound<'_, PyAny>>,
) -> Result<serde_json::Value, String> {
    let graph: Option<serde_json::Value> = match &graph {
        None => None,
        Some(v) => Some(crate::pyconv::FromPy::from_py(v)?),
    };
    let _ = graph;
    let out = api_project().update_signature(crate::api::UpdateSignatureParams {
        entity_id,
        new_signature,
        inject_defaults,
        dry_run,
        session_id: None,
    })?;
    Ok(out.into())
}

/// `update_signature`.
#[pyfunction]
#[pyo3(name = "update_signature", signature = (entity_id, new_signature, inject_defaults=false, dry_run=true, *, graph=None))]
fn update_signature(
    py: Python<'_>,
    entity_id: String,
    new_signature: String,
    inject_defaults: bool,
    dry_run: bool,
    graph: Option<Bound<'_, PyAny>>,
) -> PyResult<Py<PyAny>> {
    update_signature_inner(entity_id, new_signature, inject_defaults, dry_run, graph)
        .map_err(error)
        .and_then(|v| crate::pyconv::ToPy::to_py(&v, py))
}

fn rename_inner(
    entity_id: String,
    new_name: String,
    dry_run: bool,
    graph: Option<Bound<'_, PyAny>>,
) -> Result<serde_json::Value, String> {
    let graph: Option<serde_json::Value> = match &graph {
        None => None,
        Some(v) => Some(crate::pyconv::FromPy::from_py(v)?),
    };
    let _ = graph;
    let out = api_project().rename(crate::api::RenameParams {
        entity_id,
        new_name,
        dry_run,
        session_id: None,
    })?;
    Ok(out.into())
}

/// `rename`.
#[pyfunction]
#[pyo3(name = "rename", signature = (entity_id, new_name, dry_run=true, *, graph=None))]
fn rename(
    py: Python<'_>,
    entity_id: String,
    new_name: String,
    dry_run: bool,
    graph: Option<Bound<'_, PyAny>>,
) -> PyResult<Py<PyAny>> {
    rename_inner(entity_id, new_name, dry_run, graph)
        .map_err(error)
        .and_then(|v| crate::pyconv::ToPy::to_py(&v, py))
}

fn render_entity_code_inner(
    language: String,
    kind: String,
    name: String,
    body: String,
    decorators: Bound<'_, PyAny>,
    signature: String,
) -> Result<String, String> {
    let decorators: Option<Vec<String>> = crate::pyconv::FromPy::from_py(&decorators)?;
    let out = port::render_entity_code(language, kind, name, body, decorators, signature)?;
    Ok(out)
}

/// `render_entity_code`.
#[pyfunction]
#[pyo3(name = "render_entity_code", signature = (language, kind, name, body, decorators, signature=String::from("")))]
fn render_entity_code(
    py: Python<'_>,
    language: String,
    kind: String,
    name: String,
    body: String,
    decorators: Option<Bound<'_, PyAny>>,
    signature: String,
) -> PyResult<String> {
    let decorators = decorators.unwrap_or_else(|| py.None().into_bound(py));
    render_entity_code_inner(language, kind, name, body, decorators, signature).map_err(error)
}

fn create_entity_inner(
    file_path: String,
    language: String,
    kind: String,
    name: String,
    body: String,
    decorators: Bound<'_, PyAny>,
    anchor: String,
    signature: Option<String>,
    dry_run: bool,
    graph: Option<Bound<'_, PyAny>>,
) -> Result<serde_json::Value, String> {
    let decorators: Option<Vec<String>> = crate::pyconv::FromPy::from_py(&decorators)?;
    let graph: Option<serde_json::Value> = match &graph {
        None => None,
        Some(v) => Some(crate::pyconv::FromPy::from_py(v)?),
    };
    let _ = graph;
    let out = api_project().create_entity(crate::api::CreateEntityParams {
        file_path,
        language,
        kind,
        name,
        body,
        decorators,
        anchor,
        signature,
        dry_run,
        session_id: None,
    })?;
    Ok(out.into())
}

/// `create_entity`.
#[pyfunction]
#[pyo3(name = "create_entity", signature = (file_path, language, kind, name, body, decorators=None, anchor=String::from("end"), signature=None, dry_run=true, *, graph=None))]
fn create_entity(
    py: Python<'_>,
    file_path: String,
    language: String,
    kind: String,
    name: String,
    body: String,
    decorators: Option<Bound<'_, PyAny>>,
    anchor: String,
    signature: Option<String>,
    dry_run: bool,
    graph: Option<Bound<'_, PyAny>>,
) -> PyResult<Py<PyAny>> {
    let decorators = decorators.unwrap_or_else(|| py.None().into_bound(py));
    create_entity_inner(
        file_path, language, kind, name, body, decorators, anchor, signature, dry_run, graph,
    )
    .map_err(error)
    .and_then(|v| crate::pyconv::ToPy::to_py(&v, py))
}

fn update_file_inner(
    file_path: String,
    content: Option<String>,
    graph: Option<Bound<'_, PyAny>>,
) -> Result<serde_json::Value, String> {
    let graph: Option<serde_json::Value> = match &graph {
        None => None,
        Some(v) => Some(crate::pyconv::FromPy::from_py(v)?),
    };
    let _ = graph;
    let out = api_project().update_file(crate::api::UpdateFileParams {
        file_path,
        content,
        session_id: None,
    })?;
    Ok(out.into())
}

/// `update_file`.
#[pyfunction]
#[pyo3(name = "update_file", signature = (file_path, content=None, *, graph=None))]
fn update_file(
    py: Python<'_>,
    file_path: String,
    content: Option<String>,
    graph: Option<Bound<'_, PyAny>>,
) -> PyResult<Py<PyAny>> {
    update_file_inner(file_path, content, graph)
        .map_err(error)
        .and_then(|v| crate::pyconv::ToPy::to_py(&v, py))
}

fn branches_inner(
    repo: String,
    parent_ref: Option<String>,
    graph: Option<Bound<'_, PyAny>>,
) -> Result<Vec<serde_json::Value>, String> {
    let graph: Option<serde_json::Value> = match &graph {
        None => None,
        Some(v) => Some(crate::pyconv::FromPy::from_py(v)?),
    };
    let _ = graph;
    core_indexer::api::branches(&repo, parent_ref.as_deref())
}

/// `branches`.
#[pyfunction]
#[pyo3(name = "branches", signature = (repo=String::from("."), parent_ref=None, *, graph=None))]
fn branches(
    py: Python<'_>,
    repo: String,
    parent_ref: Option<String>,
    graph: Option<Bound<'_, PyAny>>,
) -> PyResult<Py<PyAny>> {
    branches_inner(repo, parent_ref, graph)
        .map_err(error)
        .and_then(|v| crate::pyconv::ToPy::to_py(&v, py))
}

/// `head`.
#[pyfunction]
#[pyo3(name = "head", signature = (repo=String::from(".")))]
fn head(py: Python<'_>, repo: String) -> PyResult<Py<PyAny>> {
    value_result(py, core_indexer::api::git_head(&repo))
}

/// `is_clean`.
#[pyfunction]
#[pyo3(name = "is_clean", signature = (repo=String::from(".")))]
fn is_clean(repo: String) -> PyResult<bool> {
    core_indexer::api::git_worktree_clean(&repo).map_err(error)
}

/// `blame`.
#[pyfunction]
#[pyo3(name = "blame", signature = (file, repo=String::from(".")))]
fn blame(py: Python<'_>, file: String, repo: String) -> PyResult<Py<PyAny>> {
    value_result(py, core_indexer::api::git_blame(&repo, &file))
}

/// `diff`.
#[pyfunction]
#[pyo3(name = "diff", signature = (repo=String::from("."), old=None, new=None))]
fn diff(
    py: Python<'_>,
    repo: String,
    old: Option<String>,
    new: Option<String>,
) -> PyResult<Py<PyAny>> {
    value_result(
        py,
        core_indexer::api::git_diff(&repo, old.as_deref(), new.as_deref()),
    )
}

fn pr_brief_options(
    base: Option<String>,
    head: Option<String>,
    worktree: bool,
    max_items: i64,
    reviewer_limit: i64,
    history_limit: i64,
    include_emails: bool,
    exclude_authors: Option<Vec<String>>,
    include_bots: bool,
) -> Result<core_indexer::workflow::PrBriefOptions, String> {
    if max_items <= 0 {
        return Err("InvalidRequest: max_items must be at least 1".to_string());
    }
    if reviewer_limit < 0 || history_limit < 0 {
        return Err(
            "InvalidRequest: reviewer_limit and history_limit must not be negative".to_string(),
        );
    }
    Ok(core_indexer::workflow::PrBriefOptions {
        base,
        head,
        worktree,
        max_items: max_items as usize,
        reviewer_limit: reviewer_limit as usize,
        history_limit: history_limit as usize,
        include_emails,
        exclude_authors: exclude_authors.unwrap_or_default(),
        include_bots,
    })
}

/// `pr_brief`.
#[pyfunction]
#[pyo3(name = "pr_brief", signature = (repo=String::from("."), base=None, head=None, worktree=false, max_items=200, reviewer_limit=3, history_limit=10, include_emails=false, exclude_authors=None, include_bots=false))]
fn pr_brief(
    py: Python<'_>,
    repo: String,
    base: Option<String>,
    head: Option<String>,
    worktree: bool,
    max_items: i64,
    reviewer_limit: i64,
    history_limit: i64,
    include_emails: bool,
    exclude_authors: Option<Vec<String>>,
    include_bots: bool,
) -> PyResult<Py<PyAny>> {
    let options = pr_brief_options(
        base,
        head,
        worktree,
        max_items,
        reviewer_limit,
        history_limit,
        include_emails,
        exclude_authors,
        include_bots,
    )
    .map_err(error)?;
    value_result(py, core_indexer::api::pr_brief_json(&repo, options))
}

/// `pr_brief_markdown`.
#[pyfunction]
#[pyo3(name = "pr_brief_markdown", signature = (repo=String::from("."), base=None, head=None, worktree=false, max_items=200, reviewer_limit=3, history_limit=10, include_emails=false, exclude_authors=None, include_bots=false))]
fn pr_brief_markdown(
    repo: String,
    base: Option<String>,
    head: Option<String>,
    worktree: bool,
    max_items: i64,
    reviewer_limit: i64,
    history_limit: i64,
    include_emails: bool,
    exclude_authors: Option<Vec<String>>,
    include_bots: bool,
) -> PyResult<String> {
    let options = pr_brief_options(
        base,
        head,
        worktree,
        max_items,
        reviewer_limit,
        history_limit,
        include_emails,
        exclude_authors,
        include_bots,
    )
    .map_err(error)?;
    core_indexer::api::pr_brief_markdown(&repo, options).map_err(error)
}

#[allow(clippy::too_many_arguments)]
fn issue_draft_options_from_args(
    symbols: Option<Vec<String>>,
    at: Option<Vec<String>>,
    paths: Option<Vec<String>>,
    trace: Option<String>,
    depth: i64,
    history_limit: i64,
    owner_limit: i64,
    max_callers: i64,
    max_callees: i64,
    max_targets: i64,
    include_emails: bool,
    exclude_authors: Option<Vec<String>>,
    include_bots: bool,
    compact: bool,
) -> Result<core_indexer::workflow::IssueDraftOptions, String> {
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
    Ok(core_indexer::workflow::IssueDraftOptions {
        symbols: symbols.unwrap_or_default(),
        at: at.unwrap_or_default(),
        paths: paths.unwrap_or_default(),
        trace,
        depth: depth as usize,
        history_limit: history_limit as usize,
        owner_limit: owner_limit as usize,
        max_callers: max_callers as usize,
        max_callees: max_callees as usize,
        max_targets: max_targets as usize,
        include_emails,
        exclude_authors: exclude_authors.unwrap_or_default(),
        include_bots,
        compact,
    })
}

/// `pr_check`.
#[pyfunction]
#[pyo3(name = "pr_check", signature = (repo=String::from("."), base=None, head=None, worktree=false, max_items=200, strict=false))]
fn pr_check(
    py: Python<'_>,
    repo: String,
    base: Option<String>,
    head: Option<String>,
    worktree: bool,
    max_items: i64,
    strict: bool,
) -> PyResult<Py<PyAny>> {
    if max_items <= 0 {
        return Err(error(
            "InvalidRequest: max_items must be at least 1".to_string(),
        ));
    }
    let options = core_indexer::workflow::PrCheckOptions {
        base,
        head,
        worktree,
        max_items: max_items as usize,
        strict,
    };
    value_result(py, core_indexer::api::pr_check_json(&repo, options))
}

/// `pr_check_text`.
#[pyfunction]
#[pyo3(name = "pr_check_text", signature = (repo=String::from("."), base=None, head=None, worktree=false, max_items=200, strict=false))]
fn pr_check_text(
    repo: String,
    base: Option<String>,
    head: Option<String>,
    worktree: bool,
    max_items: i64,
    strict: bool,
) -> PyResult<String> {
    if max_items <= 0 {
        return Err(error(
            "InvalidRequest: max_items must be at least 1".to_string(),
        ));
    }
    let options = core_indexer::workflow::PrCheckOptions {
        base,
        head,
        worktree,
        max_items: max_items as usize,
        strict,
    };
    core_indexer::api::pr_check_text(&repo, options).map_err(error)
}

/// `issue_draft`.
#[pyfunction]
#[pyo3(name = "issue_draft", signature = (repo=String::from("."), symbols=None, at=None, paths=None, trace=None, depth=2, history_limit=10, owner_limit=3, max_callers=50, max_callees=50, max_targets=50, include_emails=false, exclude_authors=None, include_bots=false, compact=false))]
#[allow(clippy::too_many_arguments)]
fn issue_draft(
    py: Python<'_>,
    repo: String,
    symbols: Option<Vec<String>>,
    at: Option<Vec<String>>,
    paths: Option<Vec<String>>,
    trace: Option<String>,
    depth: i64,
    history_limit: i64,
    owner_limit: i64,
    max_callers: i64,
    max_callees: i64,
    max_targets: i64,
    include_emails: bool,
    exclude_authors: Option<Vec<String>>,
    include_bots: bool,
    compact: bool,
) -> PyResult<Py<PyAny>> {
    let options = issue_draft_options_from_args(
        symbols,
        at,
        paths,
        trace,
        depth,
        history_limit,
        owner_limit,
        max_callers,
        max_callees,
        max_targets,
        include_emails,
        exclude_authors,
        include_bots,
        compact,
    )
    .map_err(error)?;
    value_result(py, core_indexer::api::issue_draft_json(&repo, options))
}

/// `issue_draft_markdown`.
#[pyfunction]
#[pyo3(name = "issue_draft_markdown", signature = (repo=String::from("."), symbols=None, at=None, paths=None, trace=None, depth=2, history_limit=10, owner_limit=3, max_callers=50, max_callees=50, max_targets=50, include_emails=false, exclude_authors=None, include_bots=false, compact=false))]
#[allow(clippy::too_many_arguments)]
fn issue_draft_markdown(
    repo: String,
    symbols: Option<Vec<String>>,
    at: Option<Vec<String>>,
    paths: Option<Vec<String>>,
    trace: Option<String>,
    depth: i64,
    history_limit: i64,
    owner_limit: i64,
    max_callers: i64,
    max_callees: i64,
    max_targets: i64,
    include_emails: bool,
    exclude_authors: Option<Vec<String>>,
    include_bots: bool,
    compact: bool,
) -> PyResult<String> {
    let options = issue_draft_options_from_args(
        symbols,
        at,
        paths,
        trace,
        depth,
        history_limit,
        owner_limit,
        max_callers,
        max_callees,
        max_targets,
        include_emails,
        exclude_authors,
        include_bots,
        compact,
    )
    .map_err(error)?;
    core_indexer::api::issue_draft_markdown(&repo, options).map_err(error)
}

/// `issue_from_diff`.
#[pyfunction]
#[pyo3(name = "issue_from_diff", signature = (repo=String::from("."), base=None, head=None, worktree=false, strict=false, max_drafts=50, max_items=200, depth=2, history_limit=10, owner_limit=3, max_callers=50, max_callees=50, max_targets=50, include_emails=false, exclude_authors=None, include_bots=false, compact=false))]
#[allow(clippy::too_many_arguments)]
fn issue_from_diff(
    py: Python<'_>,
    repo: String,
    base: Option<String>,
    head: Option<String>,
    worktree: bool,
    strict: bool,
    max_drafts: i64,
    max_items: i64,
    depth: i64,
    history_limit: i64,
    owner_limit: i64,
    max_callers: i64,
    max_callees: i64,
    max_targets: i64,
    include_emails: bool,
    exclude_authors: Option<Vec<String>>,
    include_bots: bool,
    compact: bool,
) -> PyResult<Py<PyAny>> {
    if max_drafts <= 0 || max_items <= 0 {
        return Err(error(
            "InvalidRequest: max_drafts and max_items must be at least 1".to_string(),
        ));
    }
    let draft = issue_draft_options_from_args(
        None,
        None,
        None,
        None,
        depth,
        history_limit,
        owner_limit,
        max_callers,
        max_callees,
        max_targets,
        include_emails,
        exclude_authors,
        include_bots,
        compact,
    )
    .map_err(error)?;
    let options = core_indexer::workflow::IssueFromDiffOptions {
        base,
        head,
        worktree,
        strict,
        max_drafts: max_drafts as usize,
        max_items: max_items as usize,
        draft,
    };
    value_result(py, core_indexer::api::issue_from_diff_json(&repo, options))
}

/// `issue_from_diff_markdown`.
#[pyfunction]
#[pyo3(name = "issue_from_diff_markdown", signature = (repo=String::from("."), base=None, head=None, worktree=false, strict=false, max_drafts=50, max_items=200, depth=2, history_limit=10, owner_limit=3, max_callers=50, max_callees=50, max_targets=50, include_emails=false, exclude_authors=None, include_bots=false, compact=false))]
#[allow(clippy::too_many_arguments)]
fn issue_from_diff_markdown(
    repo: String,
    base: Option<String>,
    head: Option<String>,
    worktree: bool,
    strict: bool,
    max_drafts: i64,
    max_items: i64,
    depth: i64,
    history_limit: i64,
    owner_limit: i64,
    max_callers: i64,
    max_callees: i64,
    max_targets: i64,
    include_emails: bool,
    exclude_authors: Option<Vec<String>>,
    include_bots: bool,
    compact: bool,
) -> PyResult<String> {
    if max_drafts <= 0 || max_items <= 0 {
        return Err(error(
            "InvalidRequest: max_drafts and max_items must be at least 1".to_string(),
        ));
    }
    let draft = issue_draft_options_from_args(
        None,
        None,
        None,
        None,
        depth,
        history_limit,
        owner_limit,
        max_callers,
        max_callees,
        max_targets,
        include_emails,
        exclude_authors,
        include_bots,
        compact,
    )
    .map_err(error)?;
    let options = core_indexer::workflow::IssueFromDiffOptions {
        base,
        head,
        worktree,
        strict,
        max_drafts: max_drafts as usize,
        max_items: max_items as usize,
        draft,
    };
    core_indexer::api::issue_from_diff_markdown(&repo, options).map_err(error)
}

/// `git_status`.
#[pyfunction]
#[pyo3(name = "git_status", signature = (repo=String::from(".")))]
fn git_status(py: Python<'_>, repo: String) -> PyResult<Py<PyAny>> {
    value_result(py, core_indexer::api::git_status(&repo))
}

/// `git_init`.
#[pyfunction]
#[pyo3(name = "git_init", signature = (path=String::from("."), default_branch=None, dry_run=false))]
fn git_init(
    py: Python<'_>,
    path: String,
    default_branch: Option<String>,
    dry_run: bool,
) -> PyResult<Py<PyAny>> {
    value_result(
        py,
        core_indexer::api::git_init(&path, default_branch.as_deref(), dry_run),
    )
}

/// `branch_create`.
#[pyfunction]
#[pyo3(name = "branch_create", signature = (name, repo=String::from("."), start_point=None, force=false, dry_run=false))]
fn branch_create(
    py: Python<'_>,
    name: String,
    repo: String,
    start_point: Option<String>,
    force: bool,
    dry_run: bool,
) -> PyResult<Py<PyAny>> {
    value_result(
        py,
        core_indexer::api::git_branch_create(&repo, &name, start_point.as_deref(), force, dry_run),
    )
}

/// `branch_rename`.
#[pyfunction]
#[pyo3(name = "branch_rename", signature = (old, new, repo=String::from("."), force=false, dry_run=false))]
fn branch_rename(
    py: Python<'_>,
    old: String,
    new: String,
    repo: String,
    force: bool,
    dry_run: bool,
) -> PyResult<Py<PyAny>> {
    value_result(
        py,
        core_indexer::api::git_branch_rename(&repo, &old, &new, force, dry_run),
    )
}

/// `branch_delete`.
#[pyfunction]
#[pyo3(name = "branch_delete", signature = (name, repo=String::from("."), force=false, dry_run=false))]
fn branch_delete(
    py: Python<'_>,
    name: String,
    repo: String,
    force: bool,
    dry_run: bool,
) -> PyResult<Py<PyAny>> {
    value_result(
        py,
        core_indexer::api::git_branch_delete(&repo, &name, force, dry_run),
    )
}

/// `tag_list`.
#[pyfunction]
#[pyo3(name = "tag_list", signature = (repo=String::from(".")))]
fn tag_list(py: Python<'_>, repo: String) -> PyResult<Py<PyAny>> {
    let rows = core_indexer::api::git_tag_list(&repo).map_err(error)?;
    json_to_py_value(py, serde_json::Value::Array(rows))
}

fn json_to_py_value(py: Python<'_>, value: serde_json::Value) -> PyResult<Py<PyAny>> {
    crate::pyconv::ToPy::to_py(&value, py)
}

/// `tag_create`.
#[pyfunction]
#[pyo3(name = "tag_create", signature = (name, repo=String::from("."), target=None, message=None, force=false, dry_run=false))]
fn tag_create(
    py: Python<'_>,
    name: String,
    repo: String,
    target: Option<String>,
    message: Option<String>,
    force: bool,
    dry_run: bool,
) -> PyResult<Py<PyAny>> {
    value_result(
        py,
        core_indexer::api::git_tag_create(
            &repo,
            &name,
            target.as_deref(),
            message.as_deref(),
            force,
            dry_run,
        ),
    )
}

/// `tag_delete`.
#[pyfunction]
#[pyo3(name = "tag_delete", signature = (name, repo=String::from("."), dry_run=false))]
fn tag_delete(py: Python<'_>, name: String, repo: String, dry_run: bool) -> PyResult<Py<PyAny>> {
    value_result(py, core_indexer::api::git_tag_delete(&repo, &name, dry_run))
}

/// `mark_list`.
#[pyfunction]
#[pyo3(name = "mark_list", signature = (repo=String::from(".")))]
fn mark_list(py: Python<'_>, repo: String) -> PyResult<Py<PyAny>> {
    let rows = core_indexer::api::git_mark_list(&repo).map_err(error)?;
    json_to_py_value(py, serde_json::Value::Array(rows))
}

/// `mark_resolve`.
#[pyfunction]
#[pyo3(name = "mark_resolve", signature = (name, repo=String::from(".")))]
fn mark_resolve(py: Python<'_>, name: String, repo: String) -> PyResult<Py<PyAny>> {
    value_result(py, core_indexer::api::git_mark_resolve(&repo, &name))
}

/// `mark_create`.
#[pyfunction]
#[pyo3(name = "mark_create", signature = (name, repo=String::from("."), target=None, message=None, force=false, dry_run=false))]
fn mark_create(
    py: Python<'_>,
    name: String,
    repo: String,
    target: Option<String>,
    message: Option<String>,
    force: bool,
    dry_run: bool,
) -> PyResult<Py<PyAny>> {
    value_result(
        py,
        core_indexer::api::git_mark_create(
            &repo,
            &name,
            target.as_deref(),
            message.as_deref(),
            force,
            dry_run,
        ),
    )
}

/// `mark_delete`.
#[pyfunction]
#[pyo3(name = "mark_delete", signature = (name, repo=String::from("."), dry_run=false))]
fn mark_delete(py: Python<'_>, name: String, repo: String, dry_run: bool) -> PyResult<Py<PyAny>> {
    value_result(
        py,
        core_indexer::api::git_mark_delete(&repo, &name, dry_run),
    )
}

/// `checkpoint_create`.
#[pyfunction]
#[pyo3(name = "checkpoint_create", signature = (repo=String::from("."), id=None, message=None, dry_run=false))]
fn checkpoint_create(
    py: Python<'_>,
    repo: String,
    id: Option<String>,
    message: Option<String>,
    dry_run: bool,
) -> PyResult<Py<PyAny>> {
    value_result(
        py,
        core_indexer::api::git_checkpoint_create(&repo, id.as_deref(), message.as_deref(), dry_run),
    )
}

/// `checkpoint_list`.
#[pyfunction]
#[pyo3(name = "checkpoint_list", signature = (repo=String::from(".")))]
fn checkpoint_list(py: Python<'_>, repo: String) -> PyResult<Py<PyAny>> {
    let rows = core_indexer::api::git_checkpoint_list(&repo).map_err(error)?;
    json_to_py_value(py, serde_json::Value::Array(rows))
}

/// `checkpoint_delete`.
#[pyfunction]
#[pyo3(name = "checkpoint_delete", signature = (id, repo=String::from("."), dry_run=false))]
fn checkpoint_delete(
    py: Python<'_>,
    id: String,
    repo: String,
    dry_run: bool,
) -> PyResult<Py<PyAny>> {
    value_result(
        py,
        core_indexer::api::git_checkpoint_delete(&repo, &id, dry_run),
    )
}

/// `checkpoint_prune`.
#[pyfunction]
#[pyo3(name = "checkpoint_prune", signature = (repo=String::from("."), keep=5usize, dry_run=false))]
fn checkpoint_prune(
    py: Python<'_>,
    repo: String,
    keep: usize,
    dry_run: bool,
) -> PyResult<Py<PyAny>> {
    value_result(
        py,
        core_indexer::api::git_checkpoint_prune(&repo, keep, dry_run),
    )
}

/// `commit`.
#[pyfunction]
#[pyo3(name = "commit", signature = (message, repo=String::from("."), paths=None, dry_run=false))]
fn commit(
    py: Python<'_>,
    message: String,
    repo: String,
    paths: Option<Vec<String>>,
    dry_run: bool,
) -> PyResult<Py<PyAny>> {
    value_result(
        py,
        core_indexer::api::git_commit(&repo, &message, paths, dry_run),
    )
}

/// `switch`.
#[pyfunction]
#[pyo3(name = "switch", signature = (branch, repo=String::from("."), keep_dirty=false, dry_run=false, create=false, start_point=None))]
fn switch(
    py: Python<'_>,
    branch: String,
    repo: String,
    keep_dirty: bool,
    dry_run: bool,
    create: bool,
    start_point: Option<String>,
) -> PyResult<Py<PyAny>> {
    value_result(
        py,
        core_indexer::api::git_switch(
            &repo,
            &branch,
            keep_dirty,
            create,
            start_point.as_deref(),
            dry_run,
        ),
    )
}

/// `merge`.
#[pyfunction]
#[pyo3(name = "merge", signature = (target, repo=String::from("."), message=None, dry_run=false))]
fn merge(
    py: Python<'_>,
    target: String,
    repo: String,
    message: Option<String>,
    dry_run: bool,
) -> PyResult<Py<PyAny>> {
    value_result(
        py,
        core_indexer::api::git_merge(&repo, &target, message.as_deref(), dry_run),
    )
}

/// `reset_soft`.
#[pyfunction]
#[pyo3(name = "reset_soft", signature = (target, repo=String::from("."), dry_run=false))]
fn reset_soft(py: Python<'_>, target: String, repo: String, dry_run: bool) -> PyResult<Py<PyAny>> {
    value_result(
        py,
        core_indexer::api::git_reset_soft(&repo, &target, dry_run),
    )
}

/// `cherry_pick`.
#[pyfunction]
#[pyo3(name = "cherry_pick", signature = (rev, repo=String::from("."), dry_run=false))]
fn cherry_pick(py: Python<'_>, rev: String, repo: String, dry_run: bool) -> PyResult<Py<PyAny>> {
    value_result(py, core_indexer::api::git_cherry_pick(&repo, &rev, dry_run))
}

/// `revert`.
#[pyfunction]
#[pyo3(name = "revert", signature = (rev, repo=String::from("."), dry_run=false))]
fn revert(py: Python<'_>, rev: String, repo: String, dry_run: bool) -> PyResult<Py<PyAny>> {
    value_result(py, core_indexer::api::git_revert(&repo, &rev, dry_run))
}

/// `rebase`.
#[pyfunction]
#[pyo3(name = "rebase", signature = (onto, repo=String::from("."), flatten=false, dry_run=false))]
fn rebase_op(
    py: Python<'_>,
    onto: String,
    repo: String,
    flatten: bool,
    dry_run: bool,
) -> PyResult<Py<PyAny>> {
    value_result(
        py,
        core_indexer::api::git_rebase(&repo, &onto, flatten, dry_run),
    )
}

/// `reset_hard`.
#[pyfunction]
#[pyo3(name = "reset_hard", signature = (target, repo=String::from("."), dry_run=false))]
fn reset_hard(py: Python<'_>, target: String, repo: String, dry_run: bool) -> PyResult<Py<PyAny>> {
    value_result(
        py,
        core_indexer::api::git_reset_hard(&repo, &target, dry_run),
    )
}

/// `clean`.
#[pyfunction]
#[pyo3(name = "clean", signature = (repo=String::from("."), include_ignored=false, force=false, dry_run=false))]
fn clean(
    py: Python<'_>,
    repo: String,
    include_ignored: bool,
    force: bool,
    dry_run: bool,
) -> PyResult<Py<PyAny>> {
    value_result(
        py,
        core_indexer::api::git_clean(&repo, include_ignored, force, dry_run),
    )
}

/// `checkpoint_restore`.
#[pyfunction]
#[pyo3(name = "checkpoint_restore", signature = (id, repo=String::from("."), dry_run=false))]
fn checkpoint_restore(
    py: Python<'_>,
    id: String,
    repo: String,
    dry_run: bool,
) -> PyResult<Py<PyAny>> {
    value_result(
        py,
        core_indexer::api::git_checkpoint_restore(&repo, &id, dry_run),
    )
}

/// `stash_push`.
#[pyfunction]
#[pyo3(name = "stash_push", signature = (repo=String::from("."), message=None, dry_run=false))]
fn stash_push(
    py: Python<'_>,
    repo: String,
    message: Option<String>,
    dry_run: bool,
) -> PyResult<Py<PyAny>> {
    value_result(
        py,
        core_indexer::api::git_stash_push(&repo, message.as_deref(), dry_run),
    )
}

/// `stash_list`.
#[pyfunction]
#[pyo3(name = "stash_list", signature = (repo=String::from(".")))]
fn stash_list(py: Python<'_>, repo: String) -> PyResult<Py<PyAny>> {
    let rows = core_indexer::api::git_stash_list(&repo).map_err(error)?;
    json_to_py_value(py, serde_json::Value::Array(rows))
}

/// `stash_apply`.
#[pyfunction]
#[pyo3(name = "stash_apply", signature = (id=None, repo=String::from("."), dry_run=false))]
fn stash_apply(
    py: Python<'_>,
    id: Option<String>,
    repo: String,
    dry_run: bool,
) -> PyResult<Py<PyAny>> {
    value_result(
        py,
        core_indexer::api::git_stash_apply(&repo, id.as_deref(), dry_run),
    )
}

/// `stash_pop`.
#[pyfunction]
#[pyo3(name = "stash_pop", signature = (id=None, repo=String::from("."), dry_run=false))]
fn stash_pop(
    py: Python<'_>,
    id: Option<String>,
    repo: String,
    dry_run: bool,
) -> PyResult<Py<PyAny>> {
    value_result(
        py,
        core_indexer::api::git_stash_pop(&repo, id.as_deref(), dry_run),
    )
}

/// `stash_drop`.
#[pyfunction]
#[pyo3(name = "stash_drop", signature = (id=None, repo=String::from("."), dry_run=false))]
fn stash_drop(
    py: Python<'_>,
    id: Option<String>,
    repo: String,
    dry_run: bool,
) -> PyResult<Py<PyAny>> {
    value_result(
        py,
        core_indexer::api::git_stash_drop(&repo, id.as_deref(), dry_run),
    )
}

fn as_of_inner(
    timestamp: String,
    query: String,
    symbols: Bound<'_, PyAny>,
    branch: String,
    strict: bool,
    at: Option<String>,
    valid: bool,
    graph: Option<Bound<'_, PyAny>>,
) -> Result<serde_json::Value, String> {
    let symbols: Option<Vec<String>> = crate::pyconv::FromPy::from_py(&symbols)?;
    let graph: Option<serde_json::Value> = match &graph {
        None => None,
        Some(v) => Some(crate::pyconv::FromPy::from_py(v)?),
    };
    let _ = graph;
    let out = api_project().as_of(crate::api::AsOfParams {
        timestamp,
        query,
        symbols,
        branch,
        strict,
        at,
        valid,
    })?;
    Ok(out.into())
}

/// `as_of`.
#[pyfunction]
#[pyo3(name = "as_of", signature = (timestamp, query=String::from(""), symbols=None, branch=String::from("main"), *, strict=false, at=None, valid=false, graph=None))]
fn as_of(
    py: Python<'_>,
    timestamp: String,
    query: Option<String>,
    symbols: Option<Bound<'_, PyAny>>,
    branch: Option<String>,
    strict: Option<bool>,
    at: Option<String>,
    valid: Option<bool>,
    graph: Option<Bound<'_, PyAny>>,
) -> PyResult<Py<PyAny>> {
    let symbols = symbols.unwrap_or_else(|| py.None().into_bound(py));
    as_of_inner(
        timestamp,
        query.unwrap_or_default(),
        symbols,
        branch.unwrap_or_else(|| "main".to_string()),
        strict.unwrap_or(false),
        at,
        valid.unwrap_or(false),
        graph,
    )
    .map_err(error)
    .and_then(|v| crate::pyconv::ToPy::to_py(&v, py))
}

fn history_of_inner(
    file: String,
    graph: Option<Bound<'_, PyAny>>,
) -> Result<serde_json::Value, String> {
    let graph: Option<serde_json::Value> = match &graph {
        None => None,
        Some(v) => Some(crate::pyconv::FromPy::from_py(v)?),
    };
    let out = port::history_of(file, graph)?;
    Ok(out)
}

/// `history_of`.
#[pyfunction]
#[pyo3(name = "history_of", signature = (file, *, graph=None))]
fn history_of(
    py: Python<'_>,
    file: String,
    graph: Option<Bound<'_, PyAny>>,
) -> PyResult<Py<PyAny>> {
    history_of_inner(file, graph)
        .map_err(error)
        .and_then(|v| crate::pyconv::ToPy::to_py(&v, py))
}

fn changes_between_inner(
    t1: String,
    t2: String,
    scope: Option<String>,
    branch: String,
    valid: bool,
    graph: Option<Bound<'_, PyAny>>,
) -> Result<serde_json::Value, String> {
    let graph: Option<serde_json::Value> = match &graph {
        None => None,
        Some(v) => Some(crate::pyconv::FromPy::from_py(v)?),
    };
    let _ = graph;
    let out = api_project().changes_between(crate::api::ChangesBetweenParams {
        t1,
        t2,
        scope,
        branch,
        valid,
    })?;
    Ok(out.into())
}

/// `changes_between`.
#[pyfunction]
#[pyo3(name = "changes_between", signature = (t1, t2, scope=None, branch=String::from("main"), *, valid=false, graph=None))]
fn changes_between(
    py: Python<'_>,
    t1: String,
    t2: String,
    scope: Option<String>,
    branch: Option<String>,
    valid: Option<bool>,
    graph: Option<Bound<'_, PyAny>>,
) -> PyResult<Py<PyAny>> {
    changes_between_inner(
        t1,
        t2,
        scope,
        branch.unwrap_or_else(|| "main".to_string()),
        valid.unwrap_or(false),
        graph,
    )
    .map_err(error)
    .and_then(|v| crate::pyconv::ToPy::to_py(&v, py))
}

fn extract_all_exports_inner(source: String) -> Result<Option<Vec<String>>, String> {
    let out = port::extract_all_exports(source)?;
    Ok(out)
}

/// `extract_all_exports`.
#[pyfunction]
#[pyo3(name = "extract_all_exports", signature = (source))]
fn extract_all_exports(py: Python<'_>, source: String) -> PyResult<Py<PyAny>> {
    extract_all_exports_inner(source)
        .map_err(error)
        .and_then(|v| crate::pyconv::ToPy::to_py(&v, py))
}

fn canonical_route_pattern_inner(path: String) -> Result<serde_json::Value, String> {
    let out = port::canonical_route_pattern(path)?;
    Ok(out)
}

/// `canonical_route_pattern`.
#[pyfunction]
#[pyo3(name = "canonical_route_pattern", signature = (path))]
fn canonical_route_pattern(py: Python<'_>, path: String) -> PyResult<Py<PyAny>> {
    canonical_route_pattern_inner(path)
        .map_err(error)
        .and_then(|v| crate::pyconv::ToPy::to_py(&v, py))
}

fn route_patterns_match_inner(query: String, candidate: String) -> Result<bool, String> {
    let out = port::route_patterns_match(query, candidate)?;
    Ok(out)
}

/// `route_patterns_match`.
#[pyfunction]
#[pyo3(name = "route_patterns_match", signature = (query, candidate))]
fn route_patterns_match(query: String, candidate: String) -> PyResult<bool> {
    route_patterns_match_inner(query, candidate).map_err(error)
}

fn prefer_in_dir_inner(
    candidates: Bound<'_, PyAny>,
    name: String,
    dir_hint: String,
    confidence: f64,
) -> Result<Option<serde_json::Value>, String> {
    let candidates: Vec<serde_json::Value> = crate::pyconv::FromPy::from_py(&candidates)?;
    let out = port::prefer_in_dir(candidates, name, dir_hint, confidence)?;
    Ok(out)
}

/// `prefer_in_dir`.
#[pyfunction]
#[pyo3(name = "prefer_in_dir", signature = (candidates, name, dir_hint, *, confidence=0.85))]
fn prefer_in_dir(
    py: Python<'_>,
    candidates: Bound<'_, PyAny>,
    name: String,
    dir_hint: String,
    confidence: f64,
) -> PyResult<Py<PyAny>> {
    prefer_in_dir_inner(candidates, name, dir_hint, confidence)
        .map_err(error)
        .and_then(|v| crate::pyconv::ToPy::to_py(&v, py))
}

fn not_found_inner(
    entity_id: String,
    candidates: Bound<'_, PyAny>,
    hint: String,
) -> Result<String, String> {
    let candidates: Vec<serde_json::Value> = if candidates.is_none() {
        Vec::new()
    } else {
        crate::pyconv::FromPy::from_py(&candidates)?
    };
    let out = port::render_not_found(entity_id, candidates, hint)?;
    Ok(out)
}

/// `not_found`.
#[pyfunction]
#[pyo3(name = "not_found", signature = (entity_id, candidates, hint=String::from("coderadar_search")))]
fn not_found(entity_id: String, candidates: Bound<'_, PyAny>, hint: String) -> PyResult<String> {
    not_found_inner(entity_id, candidates, hint).map_err(error)
}

fn search_miss_inner(
    query: String,
    kind: Option<String>,
    search_similar: String,
    explore: String,
) -> Result<String, String> {
    let out = port::search_miss(query, kind, search_similar, explore)?;
    Ok(out)
}

/// `search_miss`.
#[pyfunction]
#[pyo3(name = "search_miss", signature = (query, kind, *, search_similar=String::from("`coderadar_search_similar`"), explore=String::from("`coderadar_explore`")))]
fn search_miss(
    query: String,
    kind: Option<String>,
    search_similar: String,
    explore: String,
) -> PyResult<String> {
    search_miss_inner(query, kind, search_similar, explore).map_err(error)
}

fn diagnose_inner(result: Bound<'_, PyAny>) -> Result<String, String> {
    let result: serde_json::Value = crate::pyconv::FromPy::from_py(&result)?;
    let out = port::render_diagnose(result)?;
    Ok(out)
}

/// `diagnose`.
#[pyfunction]
#[pyo3(name = "diagnose", signature = (result))]
fn diagnose(result: Bound<'_, PyAny>) -> PyResult<String> {
    diagnose_inner(result).map_err(error)
}

fn stale_banner_inner(
    stale_files: Bound<'_, PyAny>,
    referenced_paths: Vec<String>,
) -> Result<String, String> {
    let stale_files: serde_json::Value = crate::pyconv::FromPy::from_py(&stale_files)?;
    let out = port::stale_banner(stale_files, referenced_paths)?;
    Ok(out)
}

/// `stale_banner`.
#[pyfunction]
#[pyo3(name = "stale_banner", signature = (stale_files, referenced_paths))]
fn stale_banner(stale_files: Bound<'_, PyAny>, referenced_paths: Vec<String>) -> PyResult<String> {
    stale_banner_inner(stale_files, referenced_paths).map_err(error)
}

fn explore_usage_inner(example: Option<String>) -> Result<String, String> {
    let out = port::explore_usage(example)?;
    Ok(out)
}

/// `explore_usage`.
#[pyfunction]
#[pyo3(name = "explore_usage", signature = (*, example=None))]
fn explore_usage(example: Option<String>) -> PyResult<String> {
    explore_usage_inner(example).map_err(error)
}

fn explore_miss_inner(
    names: Vec<String>,
    search: String,
    search_similar: String,
) -> Result<String, String> {
    let out = port::explore_miss(names, search, search_similar)?;
    Ok(out)
}

/// `explore_miss`.
#[pyfunction]
#[pyo3(name = "explore_miss", signature = (names, *, search=String::from("`coderadar_search`"), search_similar=String::from("`coderadar_search_similar`")))]
fn explore_miss(names: Vec<String>, search: String, search_similar: String) -> PyResult<String> {
    explore_miss_inner(names, search, search_similar).map_err(error)
}

fn apply_output_budget_inner(
    lines: Vec<String>,
    max_chars: Option<i64>,
    max_per_file: Option<i64>,
) -> Result<String, String> {
    let out = port::apply_output_budget(lines, max_chars, max_per_file)?;
    Ok(out)
}

/// `apply_output_budget`.
#[pyfunction]
#[pyo3(name = "apply_output_budget", signature = (lines, max_chars=None, max_per_file=None))]
fn apply_output_budget(
    lines: Vec<String>,
    max_chars: Option<i64>,
    max_per_file: Option<i64>,
) -> PyResult<String> {
    apply_output_budget_inner(lines, max_chars, max_per_file).map_err(error)
}

fn extract_path_from_header_inner(header: String) -> Result<String, String> {
    let out = port::extract_path_from_header(header)?;
    Ok(out)
}

/// `extract_path_from_header`.
#[pyfunction]
#[pyo3(name = "extract_path_from_header", signature = (header))]
fn extract_path_from_header(header: String) -> PyResult<String> {
    extract_path_from_header_inner(header).map_err(error)
}

fn trim_to_char_budget_inner(
    body_lines: Vec<String>,
    max_chars: i64,
) -> Result<Vec<String>, String> {
    let out = port::trim_to_char_budget(body_lines, max_chars)?;
    Ok(out)
}

/// `trim_to_char_budget`.
#[pyfunction]
#[pyo3(name = "trim_to_char_budget", signature = (body_lines, max_chars))]
fn trim_to_char_budget(body_lines: Vec<String>, max_chars: i64) -> PyResult<Vec<String>> {
    trim_to_char_budget_inner(body_lines, max_chars).map_err(error)
}

fn query_usage_inner() -> Result<String, String> {
    let out = port::query_usage()?;
    Ok(out)
}

/// `query_usage`.
#[pyfunction]
#[pyo3(name = "query_usage", signature = ())]
fn query_usage() -> PyResult<String> {
    query_usage_inner().map_err(error)
}

fn search_similar_inner(query: String, results: Bound<'_, PyAny>) -> Result<String, String> {
    let results: Vec<serde_json::Value> = crate::pyconv::FromPy::from_py(&results)?;
    let out = port::search_similar(query, results)?;
    Ok(out)
}

/// `search_similar`.
#[pyfunction]
#[pyo3(name = "search_similar", signature = (query, results))]
fn search_similar(query: String, results: Bound<'_, PyAny>) -> PyResult<String> {
    search_similar_inner(query, results).map_err(error)
}

fn search_hybrid_inner(query: String, results: Bound<'_, PyAny>) -> Result<String, String> {
    let results: serde_json::Value = crate::pyconv::FromPy::from_py(&results)?;
    let out = port::search_hybrid(query, results)?;
    Ok(out)
}

/// `search_hybrid`.
#[pyfunction]
#[pyo3(name = "search_hybrid", signature = (query, results))]
fn search_hybrid(query: String, results: Bound<'_, PyAny>) -> PyResult<String> {
    search_hybrid_inner(query, results).map_err(error)
}

fn fastembed_missing_inner(compute: String) -> Result<String, String> {
    let out = port::fastembed_missing(compute)?;
    Ok(out)
}

/// `fastembed_missing`.
#[pyfunction]
#[pyo3(name = "fastembed_missing", signature = (compute=String::from("`coderadar_compute_embeddings`")))]
fn fastembed_missing(compute: String) -> PyResult<String> {
    fastembed_missing_inner(compute).map_err(error)
}

fn no_embeddings_inner(
    compute: Option<Bound<'_, PyAny>>,
    reindex: String,
) -> Result<String, String> {
    let compute = match compute {
        None if reindex == "`coderadar_reindex with_embeddings=True`" => {
            "`coderadar_compute_embeddings`".to_string()
        }
        None => "None".to_string(),
        Some(value) => value
            .str()
            .map_err(|e| e.to_string())?
            .to_string_lossy()
            .into_owned(),
    };
    let out = port::no_embeddings(compute, reindex)?;
    Ok(out)
}

/// `no_embeddings`.
#[pyfunction]
#[pyo3(name = "no_embeddings", signature = (compute=None, reindex=String::from("`coderadar_reindex with_embeddings=True`")))]
fn no_embeddings(compute: Option<Bound<'_, PyAny>>, reindex: String) -> PyResult<String> {
    no_embeddings_inner(compute, reindex).map_err(error)
}

fn compute_embeddings_inner(
    metrics: Bound<'_, PyAny>,
    search_similar: String,
) -> Result<String, String> {
    let metrics: serde_json::Value = crate::pyconv::FromPy::from_py(&metrics)?;
    let out = port::compute_embeddings(metrics, search_similar)?;
    Ok(out)
}

/// `compute_embeddings`.
#[pyfunction]
#[pyo3(name = "compute_embeddings", signature = (metrics, *, search_similar=String::from("`coderadar_search_similar`")))]
fn compute_embeddings(metrics: Bound<'_, PyAny>, search_similar: String) -> PyResult<String> {
    compute_embeddings_inner(metrics, search_similar).map_err(error)
}

fn export_annotations_inner(result: Bound<'_, PyAny>) -> Result<String, String> {
    let result: serde_json::Value = crate::pyconv::FromPy::from_py(&result)?;
    let out = port::export_annotations(result)?;
    Ok(out)
}

/// `export_annotations`.
#[pyfunction]
#[pyo3(name = "export_annotations", signature = (result))]
fn export_annotations(result: Bound<'_, PyAny>) -> PyResult<String> {
    export_annotations_inner(result).map_err(error)
}

fn import_annotations_inner(result: Bound<'_, PyAny>) -> Result<String, String> {
    let result: serde_json::Value = crate::pyconv::FromPy::from_py(&result)?;
    let out = port::import_annotations(result)?;
    Ok(out)
}

/// `import_annotations`.
#[pyfunction]
#[pyo3(name = "import_annotations", signature = (result))]
fn import_annotations(result: Bound<'_, PyAny>) -> PyResult<String> {
    import_annotations_inner(result).map_err(error)
}

fn open_items_inner(result: Bound<'_, PyAny>) -> Result<String, String> {
    let result: serde_json::Value = crate::pyconv::FromPy::from_py(&result)?;
    let out = port::open_items(result)?;
    Ok(out)
}

/// `open_items`.
#[pyfunction]
#[pyo3(name = "open_items", signature = (result))]
fn open_items(result: Bound<'_, PyAny>) -> PyResult<String> {
    open_items_inner(result).map_err(error)
}

fn annotation_versions_inner(result: Bound<'_, PyAny>) -> Result<String, String> {
    let result: serde_json::Value = crate::pyconv::FromPy::from_py(&result)?;
    let out = port::annotation_versions(result)?;
    Ok(out)
}

/// `annotation_versions`.
#[pyfunction]
#[pyo3(name = "annotation_versions", signature = (result))]
fn annotation_versions(result: Bound<'_, PyAny>) -> PyResult<String> {
    annotation_versions_inner(result).map_err(error)
}

fn annotation_stored_inner(result: Bound<'_, PyAny>) -> Result<String, String> {
    let result: serde_json::Value = crate::pyconv::FromPy::from_py(&result)?;
    let out = port::annotation_stored(result)?;
    Ok(out)
}

/// `annotation_stored`.
#[pyfunction]
#[pyo3(name = "annotation_stored", signature = (result))]
fn annotation_stored(result: Bound<'_, PyAny>) -> PyResult<String> {
    annotation_stored_inner(result).map_err(error)
}

fn migrate_to_commit_time_inner(result: Bound<'_, PyAny>) -> Result<String, String> {
    let result: serde_json::Value = crate::pyconv::FromPy::from_py(&result)?;
    let out = port::migrate_to_commit_time(result)?;
    Ok(out)
}

/// `migrate_to_commit_time`.
#[pyfunction]
#[pyo3(name = "migrate_to_commit_time", signature = (result))]
fn migrate_to_commit_time(result: Bound<'_, PyAny>) -> PyResult<String> {
    migrate_to_commit_time_inner(result).map_err(error)
}

fn edit_inner(outcome: Bound<'_, PyAny>, apply_hint: String) -> Result<String, String> {
    let outcome: serde_json::Value = crate::pyconv::FromPy::from_py(&outcome)?;
    let out = port::edit(outcome, apply_hint)?;
    Ok(out)
}

/// `edit`.
#[pyfunction]
#[pyo3(name = "edit", signature = (outcome, apply_hint=String::from("call again with `dry_run=False`")))]
fn edit(outcome: Bound<'_, PyAny>, apply_hint: String) -> PyResult<String> {
    edit_inner(outcome, apply_hint).map_err(error)
}

fn mutation_error_inner(raw: String, update_file: String) -> Result<String, String> {
    let out = port::mutation_error(raw, update_file)?;
    Ok(out)
}

/// `mutation_error`.
#[pyfunction]
#[pyo3(name = "mutation_error", signature = (raw, *, update_file=String::from("`coderadar_update_file`")))]
fn mutation_error(raw: String, update_file: String) -> PyResult<String> {
    mutation_error_inner(raw, update_file).map_err(error)
}

fn mutation_plan_inner(plan: Bound<'_, PyAny>) -> Result<String, String> {
    let plan: serde_json::Value = crate::pyconv::FromPy::from_py(&plan)?;
    let out = port::mutation_plan(plan)?;
    Ok(out)
}

/// `mutation_plan`.
#[pyfunction]
#[pyo3(name = "mutation_plan", signature = (plan))]
fn mutation_plan(plan: Bound<'_, PyAny>) -> PyResult<String> {
    mutation_plan_inner(plan).map_err(error)
}

fn mutation_applied_inner(
    result: Bound<'_, PyAny>,
    unverified_sites: Option<Bound<'_, PyAny>>,
) -> Result<String, String> {
    let result: serde_json::Value = crate::pyconv::FromPy::from_py(&result)?;
    let unverified_sites: Option<serde_json::Value> = match &unverified_sites {
        None => None,
        Some(v) if !v.is_truthy().unwrap_or(false) => None,
        Some(v) => Some(crate::pyconv::FromPy::from_py(v)?),
    };
    let out = port::mutation_applied(result, unverified_sites)?;
    Ok(out)
}

/// `mutation_applied`.
#[pyfunction]
#[pyo3(name = "mutation_applied", signature = (result, unverified_sites=None))]
fn mutation_applied(
    result: Bound<'_, PyAny>,
    unverified_sites: Option<Bound<'_, PyAny>>,
) -> PyResult<String> {
    mutation_applied_inner(result, unverified_sites).map_err(error)
}

fn reindex_inner(result: Bound<'_, PyAny>) -> Result<String, String> {
    let result: serde_json::Value = crate::pyconv::FromPy::from_py(&result)?;
    let out = port::reindex(result)?;
    Ok(out)
}

/// `reindex`.
#[pyfunction]
#[pyo3(name = "reindex", signature = (result))]
fn reindex(result: Bound<'_, PyAny>) -> PyResult<String> {
    reindex_inner(result).map_err(error)
}

fn status_inner(result: Bound<'_, PyAny>) -> Result<String, String> {
    let result: serde_json::Value = crate::pyconv::FromPy::from_py(&result)?;
    let out = port::status(result)?;
    Ok(out)
}

/// `status`.
#[pyfunction]
#[pyo3(name = "status", signature = (result))]
fn status(result: Bound<'_, PyAny>) -> PyResult<String> {
    status_inner(result).map_err(error)
}

fn run_framework_extraction_inner(root: Bound<'_, PyAny>) -> Result<serde_json::Value, String> {
    let root: serde_json::Value = crate::pyconv::FromPy::from_py(&root)?;
    let out = port::run_framework_extraction(root)?;
    Ok(out)
}

/// `run_framework_extraction`.
#[pyfunction]
#[pyo3(name = "run_framework_extraction", signature = (root))]
fn run_framework_extraction(py: Python<'_>, root: Bound<'_, PyAny>) -> PyResult<Py<PyAny>> {
    run_framework_extraction_inner(root)
        .map_err(error)
        .and_then(|v| crate::pyconv::ToPy::to_py(&v, py))
}

fn refresh_framework_file_inner(
    root: Bound<'_, PyAny>,
    rel_posix: String,
    content: Option<String>,
) -> Result<serde_json::Value, String> {
    let root: serde_json::Value = crate::pyconv::FromPy::from_py(&root)?;
    let out = port::refresh_framework_file(root, rel_posix, content)?;
    Ok(out)
}

/// `refresh_framework_file`.
#[pyfunction]
#[pyo3(name = "refresh_framework_file", signature = (root, rel_posix, content=None))]
fn refresh_framework_file(
    py: Python<'_>,
    root: Bound<'_, PyAny>,
    rel_posix: String,
    content: Option<String>,
) -> PyResult<Py<PyAny>> {
    refresh_framework_file_inner(root, rel_posix, content)
        .map_err(error)
        .and_then(|v| crate::pyconv::ToPy::to_py(&v, py))
}

/// Thin facade entry points that were previously Python-only: analysis,
/// annotations and git synchronisation. They return the same Python objects
/// as the ops they delegate to, without routing through Python.
#[pyfunction]
#[pyo3(name = "analyze", signature = (root, create_store=false, exclude=None))]
fn analyze_op(
    py: Python<'_>,
    root: String,
    create_store: bool,
    exclude: Option<Vec<String>>,
) -> PyResult<Py<PyAny>> {
    let report =
        crate::port::analyze_with_routes(&root, create_store, &exclude.unwrap_or_default())
            .map_err(error)?;
    crate::state::load(std::path::Path::new(&root)).map_err(error)?;
    crate::pyconv::ToPy::to_py(&report, py)
}

#[pyfunction]
#[pyo3(name = "annotate", signature = (about, body))]
fn annotate_op(py: Python<'_>, about: String, body: String) -> PyResult<Py<PyAny>> {
    crate::annotations_ops::annotate(&about, &body)
        .map_err(error)
        .and_then(|value| crate::pyconv::ToPy::to_py(&value, py))
}

#[pyfunction]
#[pyo3(name = "comment", signature = (about, body))]
fn comment_op(py: Python<'_>, about: String, body: String) -> PyResult<Py<PyAny>> {
    crate::annotations_ops::comment(&about, &body)
        .map_err(error)
        .and_then(|value| crate::pyconv::ToPy::to_py(&value, py))
}

#[pyfunction]
#[pyo3(name = "revise_annotation", signature = (id, body))]
fn revise_annotation_op(py: Python<'_>, id: String, body: String) -> PyResult<Py<PyAny>> {
    crate::annotations_ops::revise_annotation(&id, &body)
        .map_err(error)
        .and_then(|value| crate::pyconv::ToPy::to_py(&value, py))
}

#[pyfunction]
#[pyo3(name = "retire_annotation", signature = (id))]
fn retire_annotation_op(py: Python<'_>, id: String) -> PyResult<Py<PyAny>> {
    crate::annotations_ops::retire_annotation(&id)
        .map_err(error)
        .and_then(|value| crate::pyconv::ToPy::to_py(&value, py))
}

#[pyfunction]
#[pyo3(name = "annotations_on", signature = (target))]
fn annotations_on_op(py: Python<'_>, target: String) -> PyResult<Py<PyAny>> {
    crate::annotations_ops::annotations_on(&target)
        .map_err(error)
        .and_then(|value| crate::pyconv::ToPy::to_py(&value, py))
}

#[pyfunction]
#[pyo3(name = "comments_on", signature = (target))]
fn comments_on_op(py: Python<'_>, target: String) -> PyResult<Py<PyAny>> {
    crate::annotations_ops::comments_on(&target)
        .map_err(error)
        .and_then(|value| crate::pyconv::ToPy::to_py(&value, py))
}

#[pyfunction]
#[pyo3(name = "annotation_history", signature = (id))]
fn annotation_history_op(py: Python<'_>, id: String) -> PyResult<Py<PyAny>> {
    crate::annotations_ops::annotation_history(&id)
        .map_err(error)
        .and_then(|value| crate::pyconv::ToPy::to_py(&value, py))
}

#[pyfunction]
#[pyo3(name = "comment_history", signature = (id))]
fn comment_history_op(py: Python<'_>, id: String) -> PyResult<Py<PyAny>> {
    crate::annotations_ops::comment_history(&id)
        .map_err(error)
        .and_then(|value| crate::pyconv::ToPy::to_py(&value, py))
}

#[pyfunction]
#[pyo3(name = "sync_git", signature = (repo, store_path=None, parent_ref=String::from("main"), catch_up=true, source=String::from("watch")))]
fn sync_git_op(
    py: Python<'_>,
    repo: String,
    store_path: Option<String>,
    parent_ref: String,
    catch_up: bool,
    source: String,
) -> PyResult<Py<PyAny>> {
    crate::port::sync_git(repo, store_path, parent_ref, catch_up, source)
        .map_err(error)
        .and_then(|value| crate::pyconv::ToPy::to_py(&value, py))
}

fn value_result(py: Python<'_>, result: Result<serde_json::Value, String>) -> PyResult<Py<PyAny>> {
    result
        .map_err(error)
        .and_then(|value| crate::pyconv::ToPy::to_py(&value, py))
}

fn loaded_snap() -> Result<std::sync::Arc<core_indexer::types::ProjectedGraph>, String> {
    crate::state::projection()
        .ok_or_else(|| "No graph loaded — run coderadar init first".to_string())
}

#[pyfunction]
#[pyo3(name = "stats_op", signature = ())]
fn stats_op(py: Python<'_>) -> PyResult<Py<PyAny>> {
    let snap = loaded_snap().map_err(error)?;
    value_result(py, Ok(core_indexer::api::stats_full(&snap)))
}

/// Resolve, enter and ensure a project (the shared project opener).
#[pyfunction]
#[pyo3(name = "open_project", signature = (path, confirm=false, ensure=true))]
fn open_project_op(py: Python<'_>, path: &str, confirm: bool, ensure: bool) -> PyResult<Py<PyAny>> {
    value_result(py, core_indexer::api::open_project(path, confirm, ensure))
}

/// Dispatch the public `render` surface: `name` plus the reference call's
/// arguments as a JSON object.
#[pyfunction]
#[pyo3(name = "render_named")]
fn render_named_op(name: &str, args: &str) -> PyResult<String> {
    let args: serde_json::Value = serde_json::from_str(args).map_err(|error| {
        pyo3::exceptions::PyValueError::new_err(format!("render_named: bad args JSON: {error}"))
    })?;
    crate::render_api::dispatch(name, &args).map_err(error)
}

/// Cumulative blob activity for the loaded generation (§1.9, DR-30).
///
/// Reset by `analyze`/`load_snapshot`, incremented by every write-through
/// put. All-zero means no blob activity yet or the kill switch is on.
#[pyfunction]
#[pyo3(name = "blob_stats")]
fn blob_stats_op(py: Python<'_>) -> PyResult<Py<PyAny>> {
    let stats = core_indexer::storage::blob_stats_snapshot();
    value_result(
        py,
        Ok(serde_json::json!({
            "stored": stats.stored,
            "skipped_oversize": stats.skipped_oversize,
            "skipped_excluded": stats.skipped_excluded,
            "bytes": stats.bytes,
        })),
    )
}

/// This generation's edge-persist failure, or `None` when edges persisted
/// cleanly (H-12). Same lifetime as `blob_stats`.
#[pyfunction]
#[pyo3(name = "edge_persist_error")]
fn edge_persist_error_op() -> Option<String> {
    core_indexer::storage::edge_persist_error_snapshot()
}

#[pyfunction]
#[pyo3(name = "reindex_op", signature = (root=None))]
fn reindex_op(py: Python<'_>, root: Option<String>) -> PyResult<Py<PyAny>> {
    let root_path = root
        .map(std::path::PathBuf::from)
        .or_else(crate::state::root)
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_default());
    let report = crate::port::analyze_with_routes(&root_path.to_string_lossy(), false, &[])
        .map_err(error)?;
    crate::state::load(&root_path).map_err(error)?;
    value_result(py, Ok(report))
}

#[pyfunction]
#[pyo3(name = "remove_file_op", signature = (file_path, lineage=None))]
fn remove_file_op(
    py: Python<'_>,
    file_path: String,
    lineage: Option<String>,
) -> PyResult<Py<PyAny>> {
    value_result(
        py,
        core_indexer::api::remove_file_observed(&file_path, lineage.as_deref()),
    )
}

#[pyfunction]
#[pyo3(name = "plan_replace_body_op", signature = (entity_id, new_body, expected_hash=None, dry_run=true))]
fn plan_replace_body_op(
    py: Python<'_>,
    entity_id: String,
    new_body: String,
    expected_hash: Option<String>,
    dry_run: bool,
) -> PyResult<Py<PyAny>> {
    let snap = loaded_snap().map_err(error)?;
    let (id, plan) =
        core_indexer::api::plan_replace_body(&entity_id, &new_body, expected_hash, dry_run, &snap)
            .map_err(error)?;
    value_result(py, Ok(serde_json::json!({ "id": id, "plan": plan })))
}

#[pyfunction]
#[pyo3(name = "plan_rename_op", signature = (entity_id, new_name, dry_run=true))]
fn plan_rename_op(
    py: Python<'_>,
    entity_id: String,
    new_name: String,
    dry_run: bool,
) -> PyResult<Py<PyAny>> {
    let snap = loaded_snap().map_err(error)?;
    let (id, plan) =
        core_indexer::api::plan_rename(&entity_id, &new_name, dry_run, &snap).map_err(error)?;
    value_result(py, Ok(serde_json::json!({ "id": id, "plan": plan })))
}

#[pyfunction]
#[pyo3(name = "plan_update_signature_op", signature = (entity_id, new_signature, inject_defaults=false, dry_run=true))]
fn plan_update_signature_op(
    py: Python<'_>,
    entity_id: String,
    new_signature: String,
    inject_defaults: bool,
    dry_run: bool,
) -> PyResult<Py<PyAny>> {
    let snap = loaded_snap().map_err(error)?;
    let (id, plan) = core_indexer::api::plan_update_signature(
        &entity_id,
        &new_signature,
        inject_defaults,
        dry_run,
        &snap,
    )
    .map_err(error)?;
    value_result(py, Ok(serde_json::json!({ "id": id, "plan": plan })))
}

#[pyfunction]
#[pyo3(name = "plan_create_entity_op", signature = (target_file, anchor, code, dry_run=true))]
fn plan_create_entity_op(
    py: Python<'_>,
    target_file: String,
    anchor: String,
    code: String,
    dry_run: bool,
) -> PyResult<Py<PyAny>> {
    let snap = loaded_snap().map_err(error)?;
    let (id, plan) =
        core_indexer::api::plan_create_entity(&target_file, &anchor, &code, dry_run, &snap)
            .map_err(error)?;
    value_result(py, Ok(serde_json::json!({ "id": id, "plan": plan })))
}

#[pyfunction]
#[pyo3(name = "apply_plan_op", signature = (id))]
fn apply_plan_op(py: Python<'_>, id: String) -> PyResult<Py<PyAny>> {
    value_result(py, core_indexer::api::apply_plan(&id))
}

#[pyfunction]
#[pyo3(name = "open_items_op", signature = (scope=None))]
fn open_items_op(py: Python<'_>, scope: Option<String>) -> PyResult<Py<PyAny>> {
    let items = core_indexer::okf::annotations::open_items(scope.as_deref())
        .map_err(|e| e.to_error_string())
        .map_err(error)?;
    let rows = serde_json::to_value(items)
        .map_err(|e| format!("EngineError: {e:?}"))
        .map_err(error)?;
    value_result(py, Ok(rows))
}

#[pyfunction]
#[pyo3(name = "diagnose_op", signature = (unresolved=false, low_confidence=false))]
fn diagnose_op(py: Python<'_>, unresolved: bool, low_confidence: bool) -> PyResult<Py<PyAny>> {
    value_result(
        py,
        api_project()
            .diagnose(crate::api::DiagnoseParams {
                unresolved,
                low_confidence,
            })
            .map(Into::into),
    )
}

#[pyfunction]
#[pyo3(name = "compute_embeddings_op", signature = (model_name=None, batch_size=32, recompute=false))]
fn compute_embeddings_op(
    py: Python<'_>,
    model_name: Option<String>,
    batch_size: i64,
    recompute: bool,
) -> PyResult<Py<PyAny>> {
    value_result(
        py,
        api_project()
            .compute_embeddings(crate::api::ComputeEmbeddingsParams {
                model_name,
                recompute,
                batch_size,
            })
            .map(Into::into),
    )
}

#[pyfunction]
#[pyo3(name = "search_similar_op", signature = (query, top_k=10))]
fn search_similar_op(
    py: Python<'_>,
    query: pyo3::Bound<'_, PyAny>,
    top_k: i64,
) -> PyResult<Py<PyAny>> {
    let query: serde_json::Value = crate::pyconv::FromPy::from_py(&query).map_err(error)?;
    value_result(
        py,
        crate::api::EmbeddingQuery::from_value(query)
            .and_then(|query| {
                api_project().search_similar(crate::api::SearchSimilarParams { query, top_k })
            })
            .map(|rows| serde_json::Value::Array(api_rows(rows))),
    )
}

#[pyfunction]
#[pyo3(name = "search_hybrid_op", signature = (query, top_k=10, query_text=String::from("")))]
fn search_hybrid_op(
    py: Python<'_>,
    query: pyo3::Bound<'_, PyAny>,
    top_k: i64,
    query_text: String,
) -> PyResult<Py<PyAny>> {
    let query: serde_json::Value = crate::pyconv::FromPy::from_py(&query).map_err(error)?;
    value_result(
        py,
        crate::api::EmbeddingQuery::from_value(query)
            .and_then(|query| {
                api_project().search_hybrid(crate::api::SearchHybridParams {
                    query,
                    top_k,
                    query_text,
                })
            })
            .map(|rows| serde_json::Value::Array(api_rows(rows))),
    )
}

#[pyfunction]
#[pyo3(name = "call_sites_op", signature = (entity_id))]
fn call_sites_op(py: Python<'_>, entity_id: String) -> PyResult<Py<PyAny>> {
    let snap = loaded_snap().map_err(error)?;
    value_result(
        py,
        Ok(core_indexer::api::call_sites(&snap, &entity_id).into()),
    )
}

#[pyfunction]
#[pyo3(name = "export_annotations_op", signature = (path=None))]
fn export_annotations_op(py: Python<'_>, path: Option<String>) -> PyResult<Py<PyAny>> {
    let document = core_indexer::okf::annotations::export_all()
        .map_err(|e| e.to_error_string())
        .map_err(error)?;
    let value = serde_json::to_value(document)
        .map_err(|e| format!("EngineError: {e:?}"))
        .map_err(error)?;
    let rows = value
        .get("rows")
        .and_then(serde_json::Value::as_array)
        .cloned()
        .unwrap_or_default();
    let versions = rows
        .iter()
        .map(|row| {
            row.get("versions")
                .and_then(serde_json::Value::as_array)
                .map_or(0, Vec::len)
        })
        .sum::<usize>();
    let mut kinds = serde_json::Map::new();
    for row in &rows {
        let kind = row
            .get("kind")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("");
        *kinds
            .entry(kind.to_string())
            .or_insert_with(|| serde_json::json!(0)) = serde_json::json!(
            kinds
                .get(kind)
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(0)
                + 1
        );
    }
    let raw = serde_json::to_string(&value)
        .map_err(|e| format!("EngineError: {e:?}"))
        .map_err(error)?;
    let mut report = serde_json::json!({
        "format": value.get("format").cloned().unwrap_or(serde_json::Value::Null),
        "exported_at": value.get("exported_at").cloned().unwrap_or(serde_json::Value::Null),
        "rows": rows.len(),
        "versions": versions,
        "kinds": kinds,
    });
    if let Some(path) = path {
        let target = std::path::Path::new(&path);
        if let Some(parent) = target.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)
                .map_err(|e| e.to_string())
                .map_err(error)?;
        }
        let tmp = target.with_file_name(format!(
            "{}.tmp",
            target
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("export")
        ));
        std::fs::write(&tmp, raw)
            .map_err(|e| e.to_string())
            .map_err(error)?;
        std::fs::rename(&tmp, target)
            .map_err(|e| e.to_string())
            .map_err(error)?;
        report["path"] = serde_json::json!(path);
    } else {
        report["payload"] = serde_json::json!(raw);
    }
    value_result(py, Ok(report))
}

#[pyfunction]
#[pyo3(name = "import_annotations_op", signature = (source, on_conflict=String::from("error")))]
fn import_annotations_op(
    py: Python<'_>,
    source: pyo3::Bound<'_, PyAny>,
    on_conflict: String,
) -> PyResult<Py<PyAny>> {
    let value: serde_json::Value = crate::pyconv::FromPy::from_py(&source).map_err(error)?;
    let payload = match value {
        serde_json::Value::String(text) if text.trim_start().starts_with('{') => text,
        serde_json::Value::String(path) => std::fs::read_to_string(path)
            .map_err(|e| e.to_string())
            .map_err(error)?,
        other => serde_json::to_string(&other)
            .map_err(|e| e.to_string())
            .map_err(error)?,
    };
    let report = core_indexer::okf::annotations::import_all(&payload, &on_conflict)
        .map_err(|e| e.to_error_string())
        .map_err(error)?;
    let rows = serde_json::to_value(report)
        .map_err(|e| format!("EngineError: {e:?}"))
        .map_err(error)?;
    value_result(py, Ok(rows))
}

#[pyfunction]
#[pyo3(name = "record_checkout_op", signature = (branch=None))]
fn record_checkout_op(py: Python<'_>, branch: Option<String>) -> PyResult<Py<PyAny>> {
    core_indexer::api::record_checkout(branch.as_deref()).map_err(error)?;
    crate::pyconv::ToPy::to_py(&serde_json::Value::Null, py)
}

#[pyfunction]
#[pyo3(name = "load_snapshot_op", signature = (snapshot, root=None))]
fn load_snapshot_op(py: Python<'_>, snapshot: String, root: Option<String>) -> PyResult<Py<PyAny>> {
    let snapshot_path = std::path::Path::new(&snapshot);
    let root_path = root
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_default());
    crate::state::load_from(snapshot_path, &root_path).map_err(error)?;
    let snap = crate::state::projection()
        .ok_or_else(|| error("snapshot did not produce a graph".to_string()))?;
    value_result(py, Ok(core_indexer::api::stats_full(&snap)))
}

#[pyfunction]
#[pyo3(name = "status_op", signature = (root=None))]
fn status_op(py: Python<'_>, root: Option<String>) -> PyResult<Py<PyAny>> {
    value_result(py, crate::port::status_op(root))
}

#[pyfunction]
#[pyo3(name = "framework_claims_reference", signature = (name, framework))]
fn framework_claims_reference(name: String, framework: String) -> PyResult<bool> {
    crate::port::framework_claims_reference(name, framework).map_err(error)
}

#[pyfunction]
#[pyo3(name = "framework_detect", signature = (root, framework))]
fn framework_detect(root: String, framework: String) -> PyResult<bool> {
    crate::port::framework_detect(root, framework).map_err(error)
}

#[pyfunction]
#[pyo3(name = "framework_extract", signature = (file_path, source, framework))]
fn framework_extract(
    py: Python<'_>,
    file_path: String,
    source: String,
    framework: String,
) -> PyResult<Py<PyAny>> {
    value_result(
        py,
        crate::port::framework_extract(file_path, source, framework),
    )
}

#[pyfunction]
#[pyo3(name = "framework_resolve_one", signature = (name, framework, candidates))]
fn framework_resolve_one(
    py: Python<'_>,
    name: String,
    framework: String,
    candidates: Bound<'_, PyAny>,
) -> PyResult<Py<PyAny>> {
    let rows: Vec<serde_json::Value> =
        crate::pyconv::FromPy::from_py(&candidates).map_err(error)?;
    value_result(
        py,
        crate::port::framework_resolve_one(name, framework, rows),
    )
}

#[pyfunction]
#[pyo3(name = "framework_resolve_reference", signature = (name, candidates, limit=5))]
fn framework_resolve_reference(
    py: Python<'_>,
    name: String,
    candidates: Bound<'_, PyAny>,
    limit: i64,
) -> PyResult<Py<PyAny>> {
    let rows: Vec<serde_json::Value> =
        crate::pyconv::FromPy::from_py(&candidates).map_err(error)?;
    value_result(
        py,
        crate::port::framework_resolve_reference(name, rows, limit),
    )
}

#[pyfunction]
#[pyo3(name = "framework_resolve_route", signature = (path, routes, callees, limit=5))]
fn framework_resolve_route(
    py: Python<'_>,
    path: String,
    routes: Bound<'_, PyAny>,
    callees: Bound<'_, PyAny>,
    limit: i64,
) -> PyResult<Py<PyAny>> {
    let routes: Vec<serde_json::Value> = crate::pyconv::FromPy::from_py(&routes).map_err(error)?;
    let callees: Vec<serde_json::Value> =
        crate::pyconv::FromPy::from_py(&callees).map_err(error)?;
    value_result(
        py,
        crate::port::framework_resolve_route(path, routes, callees, limit),
    )
}

#[pyfunction]
#[pyo3(name = "embed_texts_op", signature = (texts, model=None))]
fn embed_texts_op(
    py: Python<'_>,
    texts: Vec<String>,
    model: Option<String>,
) -> PyResult<Py<PyAny>> {
    value_result(py, crate::port::embed_texts_op(texts, model))
}

/// Compress plan results into a token-budgeted GraphRAG context.
#[pyfunction]
#[pyo3(
    name = "graphrag_build_context",
    signature = (results_json, intent, max_tokens=8192, strategy="structural")
)]
fn graphrag_build_context_op(
    py: Python<'_>,
    results_json: &str,
    intent: &str,
    max_tokens: usize,
    strategy: &str,
) -> PyResult<Py<PyAny>> {
    let results: Vec<serde_json::Value> = serde_json::from_str(results_json)
        .map_err(|e| pyo3::exceptions::PyValueError::new_err(format!("InvalidRequest: {e}")))?;
    value_result(
        py,
        Ok(core_indexer::api::graphrag_build_context(
            &results, intent, max_tokens, strategy,
        )),
    )
}

/// Plan, execute and compress one natural-language query (GraphRAG).
#[pyfunction]
#[pyo3(
    name = "graphrag_execute",
    signature = (text, max_tokens=8192, strategy="structural")
)]
fn graphrag_execute_op(
    py: Python<'_>,
    text: &str,
    max_tokens: usize,
    strategy: &str,
) -> PyResult<Py<PyAny>> {
    let snap = crate::state::projection().ok_or_else(|| {
        pyo3::exceptions::PyRuntimeError::new_err("No graph loaded — run coderadar init first")
    })?;
    value_result(
        py,
        Ok(core_indexer::api::graphrag_execute(
            &snap, text, max_tokens, strategy,
        )),
    )
}

// ── MCP startup handles (plan unit S7) ───────────────────────────────────
type BuildFn = std::sync::Arc<dyn Fn(String) -> Result<serde_json::Value, String> + Send + Sync>;

struct StartupState {
    index: core_indexer::mcp_runtime::BackgroundIndex,
    build: BuildFn,
}

static STARTUP: std::sync::OnceLock<std::sync::Mutex<Option<StartupState>>> =
    std::sync::OnceLock::new();

fn startup_slot() -> &'static std::sync::Mutex<Option<StartupState>> {
    STARTUP.get_or_init(|| std::sync::Mutex::new(None))
}

fn startup_error(message: &str) -> PyErr {
    pyo3::exceptions::PyRuntimeError::new_err(message.to_string())
}

fn startup_state() -> PyResult<(core_indexer::mcp_runtime::BackgroundIndex, BuildFn)> {
    let guard = startup_slot()
        .lock()
        .map_err(|_| startup_error("startup index lock poisoned"))?;
    let state = guard
        .as_ref()
        .ok_or_else(|| startup_error("no startup index is configured"))?;
    Ok((state.index.clone(), std::sync::Arc::clone(&state.build)))
}

fn env_seconds(name: &str, default: f64, minimum: f64) -> f64 {
    std::env::var(name)
        .ok()
        .and_then(|raw| raw.trim().parse::<f64>().ok())
        .map(|value| value.max(minimum))
        .unwrap_or(default)
}

fn outcome_json(outcome: serde_json::Value) -> serde_json::Value {
    let mut map = match outcome {
        serde_json::Value::Object(map) => map,
        _ => serde_json::Map::new(),
    };
    map.entry("stats".to_string())
        .or_insert_with(|| serde_json::json!({}));
    serde_json::Value::Object(map)
}

/// Install the process-wide background index (default cold start or a stub).
#[pyfunction]
#[pyo3(name = "startup_configure", signature = (root, analyze=None))]
fn startup_configure(root: &str, analyze: Option<Py<PyAny>>) -> PyResult<()> {
    let build: BuildFn = match analyze {
        Some(callable) => std::sync::Arc::new(move |root: String| {
            Python::with_gil(|py| match callable.bind(py).call1((root,)) {
                Ok(_) => Ok(serde_json::Value::Null),
                Err(error) => Err(format!("{error}")),
            })
        }),
        None => std::sync::Arc::new(|root: String| {
            crate::state::coldstart(std::path::PathBuf::from(root))
        }),
    };
    let mut guard = startup_slot()
        .lock()
        .map_err(|_| startup_error("startup index lock poisoned"))?;
    *guard = Some(StartupState {
        index: core_indexer::mcp_runtime::BackgroundIndex::new(std::path::PathBuf::from(root)),
        build,
    });
    Ok(())
}

#[pyfunction]
#[pyo3(name = "startup_start")]
fn startup_start() -> PyResult<()> {
    let (index, build) = startup_state()?;
    index.start(move |root| build(root));
    Ok(())
}

#[pyfunction]
#[pyo3(name = "startup_restart")]
fn startup_restart(root: String) -> PyResult<()> {
    let (index, build) = startup_state()?;
    index.restart(std::path::PathBuf::from(root), move |root| build(root));
    Ok(())
}

#[pyfunction]
#[pyo3(name = "startup_status")]
fn startup_status(py: Python<'_>) -> PyResult<Py<PyAny>> {
    let (index, _) = startup_state()?;
    value_result(py, Ok(outcome_json(index.status())))
}

/// Start if needed, wait up to `timeout`, and report where we got to.
#[pyfunction]
#[pyo3(name = "startup_wait", signature = (timeout=None))]
fn startup_wait(py: Python<'_>, timeout: Option<f64>) -> PyResult<Py<PyAny>> {
    let (index, build) = startup_state()?;
    index.start(move |root| build(root));
    let outcome = py.allow_threads(move || {
        let budget = timeout.unwrap_or_else(|| env_seconds("CODERADAR_INDEX_WAIT", 25.0, 1.0));
        let heartbeat = env_seconds("CODERADAR_INDEX_HEARTBEAT", 5.0, 1.0);
        index.wait(
            std::time::Duration::from_secs_f64(budget.max(0.0)),
            std::time::Duration::from_secs_f64(heartbeat),
        )
    });
    value_result(py, Ok(outcome_json(outcome)))
}

#[pyfunction]
#[pyo3(name = "startup_root")]
fn startup_root() -> PyResult<String> {
    let (index, _) = startup_state()?;
    let status = index.status();
    Ok(status
        .get("root")
        .and_then(serde_json::Value::as_str)
        .unwrap_or(".")
        .to_string())
}

#[pyfunction]
#[pyo3(name = "startup_elapsed")]
fn startup_elapsed() -> PyResult<f64> {
    let (index, _) = startup_state()?;
    Ok(index
        .status()
        .get("elapsed")
        .and_then(serde_json::Value::as_f64)
        .unwrap_or(0.0))
}

/// What to tell the agent when the index is not ready yet.
#[pyfunction]
#[pyo3(name = "startup_progress_message")]
fn startup_progress_message(outcome_json: &str) -> PyResult<String> {
    let outcome: serde_json::Value = serde_json::from_str(outcome_json)
        .map_err(|e| pyo3::exceptions::PyValueError::new_err(format!("InvalidRequest: {e}")))?;
    let status = outcome
        .get("status")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("");
    if status == "failed" {
        let error = outcome
            .get("error")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("unknown error");
        return Ok(format!(
            "The project index failed to build, so no code intelligence is available: {error}\n\nFix the underlying problem and call coderadar_reindex to retry."
        ));
    }
    let elapsed = outcome
        .get("elapsed")
        .and_then(serde_json::Value::as_f64)
        .unwrap_or(0.0);
    Ok(format!(
        "The project is still being indexed ({elapsed:.0}s so far). Nothing is wrong — the first index walks every source file.\n\nRetry this call in a few seconds. Answering now would mean answering from a partial graph, which is worse than waiting."
    ))
}

// ── MCP lifecycle and lazy-root decisions (plan unit S7) ─────────────────

#[pyfunction]
#[pyo3(name = "lifecycle_parent_alive")]
fn lifecycle_parent_alive(pid: u32) -> bool {
    core_indexer::mcp_runtime::process_alive(pid)
}

#[pyfunction]
#[pyo3(name = "lifecycle_parent_pid")]
fn lifecycle_parent_pid() -> Option<u32> {
    core_indexer::mcp_runtime::current_parent_pid()
}

#[pyfunction]
#[pyo3(name = "lazy_should_ask")]
fn lazy_should_ask(attempted: bool, confirmed: bool, index_empty: bool) -> bool {
    if attempted {
        return false;
    }
    if !confirmed {
        return true;
    }
    index_empty
}

/// Trade up to a client root, or keep what we have.
#[pyfunction]
#[pyo3(name = "lazy_trade_up")]
fn lazy_trade_up(py: Python<'_>, current_json: &str, uris: Vec<String>) -> PyResult<Py<PyAny>> {
    let current: serde_json::Value = serde_json::from_str(current_json)
        .map_err(|e| pyo3::exceptions::PyValueError::new_err(format!("InvalidRequest: {e}")))?;
    let field = |name: &str| {
        current
            .get(name)
            .and_then(serde_json::Value::as_str)
            .map(str::to_string)
    };
    let resolved = core_indexer::mcp_runtime::ResolvedRoot {
        path: std::path::PathBuf::from(field("path").unwrap_or_default()),
        source: field("source").unwrap_or_default(),
        marker: field("marker").map(std::path::PathBuf::from),
    };
    let better = core_indexer::mcp_runtime::lazy_trade_up(&resolved, &uris)
        .map(|root| root.json())
        .unwrap_or(serde_json::Value::Null);
    value_result(py, Ok(better))
}

// ── MCP roots ladder (plan unit S7) ──────────────────────────────────────

#[pyfunction]
#[pyo3(name = "roots_uri_to_path")]
fn roots_uri_to_path(uri: &str) -> Option<String> {
    core_indexer::mcp_runtime::uri_to_path(uri)
        .map(|path| core_indexer::fs::display_path(&std::path::PathBuf::from("."), &path))
}

#[pyfunction]
#[pyo3(
    name = "roots_resolve_project_root",
    signature = (client_roots=None, path_flag=None, cwd=None, launch_cwd=None)
)]
fn roots_resolve_project_root(
    py: Python<'_>,
    client_roots: Option<Vec<String>>,
    path_flag: Option<String>,
    cwd: Option<String>,
    launch_cwd: Option<String>,
) -> PyResult<Py<PyAny>> {
    let launch = launch_cwd.map(std::path::PathBuf::from);
    let resolved = core_indexer::mcp_runtime::resolve_root(
        &client_roots.unwrap_or_default(),
        path_flag.as_deref(),
        cwd.as_deref(),
        launch.as_deref(),
    );
    value_result(py, Ok(resolved.json()))
}

#[pyfunction]
#[pyo3(name = "roots_resolve_from_client_roots")]
fn roots_resolve_from_client_roots(py: Python<'_>, uris: Vec<String>) -> PyResult<Py<PyAny>> {
    let resolved = core_indexer::mcp_runtime::resolve_client_roots(&uris)
        .map(|root| root.json())
        .unwrap_or(serde_json::Value::Null);
    value_result(py, Ok(resolved))
}

#[pyfunction]
#[pyo3(name = "roots_resolve_selector")]
fn roots_resolve_selector(py: Python<'_>, path: &str) -> PyResult<Py<PyAny>> {
    let resolved = core_indexer::mcp_runtime::resolve_selector(path)
        .map(|root| root.json())
        .unwrap_or(serde_json::Value::Null);
    value_result(py, Ok(resolved))
}

/// Make a resolved root the process cwd; returns the previous one.
#[pyfunction]
#[pyo3(name = "roots_adopt_project_root")]
fn roots_adopt_project_root(path: &str) -> PyResult<String> {
    let previous = std::env::current_dir()
        .map(|dir| dir.to_string_lossy().into_owned())
        .unwrap_or_default();
    std::env::set_current_dir(path)
        .map_err(|error| pyo3::exceptions::PyOSError::new_err(error.to_string()))?;
    Ok(previous)
}

#[pyfunction]
#[pyo3(name = "roots_describe", signature = (path, source, marker=None))]
fn roots_describe(path: &str, source: &str, marker: Option<String>) -> String {
    core_indexer::mcp_runtime::ResolvedRoot {
        path: std::path::PathBuf::from(path),
        source: source.to_string(),
        marker: marker.map(std::path::PathBuf::from),
    }
    .describe()
}

/// Classify a natural-language query into an intent and engine route.
#[pyfunction]
#[pyo3(name = "plan_query")]
fn plan_query_op(py: Python<'_>, text: &str) -> PyResult<Py<PyAny>> {
    value_result(py, Ok(core_indexer::api::plan_query(text)))
}

#[pyfunction]
#[pyo3(name = "embed_preprocess_version")]
fn embed_preprocess_version() -> u32 {
    core_indexer::api::EMBED_PREPROCESS_VERSION
}

#[pyfunction]
#[pyo3(name = "embed_query_text", signature = (model, text, dimension=512))]
fn embed_query_text_py(model: &str, text: &str, dimension: usize) -> PyResult<Vec<f64>> {
    core_indexer::api::embed_query_text(model, text, dimension).map_err(PyRuntimeError::new_err)
}

/// The embedded text for one entity row (JSON in, text out).
#[pyfunction]
#[pyo3(name = "embed_body", signature = (entity_json, kind))]
fn embed_body_op(entity_json: &str, kind: &str) -> PyResult<String> {
    let entity: serde_json::Value = serde_json::from_str(entity_json)
        .map_err(|e| pyo3::exceptions::PyValueError::new_err(format!("InvalidRequest: {e}")))?;
    Ok(core_indexer::api::embed_body(&entity, kind))
}

/// The stored dedup key for a body hash, or the model id inside a key.
#[pyfunction]
#[pyo3(name = "embed_cache_key")]
fn embed_cache_key_op(body_hash: &str, model_id: &str) -> String {
    core_indexer::api::embed_cache_key(body_hash, model_id)
}

#[pyfunction]
#[pyo3(name = "stored_key_model")]
fn stored_key_model_op(stored_hash: &str) -> Option<String> {
    core_indexer::api::stored_key_model(stored_hash)
}

/// BLAKE3 `coderadar.embed_body.v1` digest of bytes, lowercase 64-char hex.
#[pyfunction]
#[pyo3(name = "content_hash")]
fn content_hash_op(data: &[u8]) -> String {
    core_indexer::api::content_hash(data)
}

/// Content-addressed embedding batch over the loaded graph.
#[pyfunction]
#[pyo3(
    name = "embedding_batch",
    signature = (model, ids, bodies, hashes, batch_size=32, dimension=512,
                 max_body_tokens=2000, deterministic=false)
)]
#[expect(
    clippy::too_many_arguments,
    reason = "one call carries the batch, its cache keys and the model limits"
)]
fn embedding_batch_op(
    py: Python<'_>,
    model: &str,
    ids: Vec<String>,
    bodies: Vec<String>,
    hashes: Vec<String>,
    batch_size: usize,
    dimension: usize,
    max_body_tokens: usize,
    deterministic: bool,
) -> PyResult<Py<PyAny>> {
    let snap = crate::state::projection().ok_or_else(|| {
        pyo3::exceptions::PyRuntimeError::new_err("No graph loaded — run coderadar init first")
    })?;
    let result = core_indexer::api::embedding_batch(
        &snap,
        model,
        &ids,
        &bodies,
        &hashes,
        batch_size,
        dimension,
        max_body_tokens,
        deterministic,
    );
    value_result(py, result)
}

#[pyfunction]
#[pyo3(name = "config_op", signature = ())]
fn config_op(py: Python<'_>) -> PyResult<Py<PyAny>> {
    value_result(py, Ok(crate::port::config_op()))
}

#[pyfunction]
#[pyo3(name = "activate_config")]
fn activate_config_op(py: Python<'_>, root: &str) -> PyResult<Py<PyAny>> {
    value_result(py, Ok(core_indexer::api::activate_config(root)))
}

#[pyfunction]
#[pyo3(name = "lsp_status")]
fn lsp_status_op(py: Python<'_>) -> PyResult<Py<PyAny>> {
    value_result(py, Ok(core_indexer::api::lsp_status()))
}

#[pyfunction]
#[pyo3(name = "lsp_definition", signature = (language, path, line, column, root=None))]
fn lsp_definition_op(
    py: Python<'_>,
    language: &str,
    path: &str,
    line: u32,
    column: u32,
    root: Option<String>,
) -> PyResult<Py<PyAny>> {
    let workspace = root
        .or_else(|| crate::state::root().map(|path| path.to_string_lossy().into_owned()))
        .unwrap_or_else(|| ".".to_string());
    value_result(
        py,
        core_indexer::api::lsp_definition(language, &workspace, path, line, column)
            .map(|value| value.unwrap_or(serde_json::Value::Null)),
    )
}

#[pyfunction]
#[pyo3(name = "lsp_override_edges", signature = (edges, root=None))]
fn lsp_override_edges_op(
    py: Python<'_>,
    edges: Bound<'_, PyAny>,
    root: Option<String>,
) -> PyResult<Py<PyAny>> {
    let workspace = root
        .or_else(|| crate::state::root().map(|path| path.to_string_lossy().into_owned()))
        .unwrap_or_else(|| ".".to_string());
    let payload = crate::pyconv::from_py(&edges)
        .map_err(|error| PyRuntimeError::new_err(error.to_string()))?;
    value_result(
        py,
        core_indexer::api::lsp_override_edges(&workspace, &payload),
    )
}

#[pyfunction]
#[pyo3(name = "doc_names")]
fn doc_names_op() -> Vec<String> {
    crate::assets::DOC_NAMES
        .iter()
        .map(|name| (*name).to_string())
        .collect()
}

#[pyfunction]
#[pyo3(name = "doc_description")]
fn doc_description_op(name: &str) -> Option<String> {
    crate::assets::DOC_NAMES
        .iter()
        .position(|doc| *doc == name)
        .and_then(|index| crate::assets::DOC_DESCRIPTIONS.get(index))
        .map(|text| (*text).to_string())
}

#[pyfunction]
#[pyo3(name = "doc_text")]
fn doc_text_op(name: &str) -> Option<String> {
    crate::assets::doc_text(name).map(str::to_string)
}

#[pyfunction]
#[pyo3(name = "skill_names")]
fn skill_names_op() -> Vec<String> {
    crate::assets::SKILL_NAMES
        .iter()
        .map(|name| (*name).to_string())
        .collect()
}

#[pyfunction]
#[pyo3(name = "skill_description")]
fn skill_description_op(name: &str) -> Option<String> {
    crate::assets::skill_description(name).map(str::to_string)
}

#[pyfunction]
#[pyo3(name = "skill_text")]
fn skill_text_op(name: &str) -> Option<String> {
    crate::assets::skill_text(name).map(str::to_string)
}

#[pyfunction]
#[pyo3(name = "coldstart_build_graph", signature = (root, create_store=true))]
fn coldstart_build_graph_op(py: Python<'_>, root: &str, create_store: bool) -> PyResult<Py<PyAny>> {
    value_result(
        py,
        core_indexer::api::coldstart_build_graph(root, create_store),
    )
}

#[pyfunction]
#[pyo3(name = "coldstart_store_db_path")]
fn coldstart_store_db_path_op(root: &str) -> String {
    core_indexer::coldstart::store_db_path(std::path::Path::new(root))
        .to_string_lossy()
        .into_owned()
}

#[pyfunction]
#[pyo3(name = "coldstart_store_is_fresh", signature = (root, db_path, grace_s=None))]
fn coldstart_store_is_fresh_op(root: &str, db_path: &str, grace_s: Option<f64>) -> bool {
    core_indexer::coldstart::store_is_fresh(
        std::path::Path::new(root),
        std::path::Path::new(db_path),
        grace_s.unwrap_or(core_indexer::coldstart::DEFAULT_GRACE_SECONDS),
    )
}

#[pyfunction]
#[pyo3(name = "coldstart_stale_source_files", signature = (root, db_path, grace_s=None))]
fn coldstart_stale_source_files_op(root: &str, db_path: &str, grace_s: Option<f64>) -> Vec<String> {
    core_indexer::coldstart::stale_source_files(
        std::path::Path::new(root),
        std::path::Path::new(db_path),
        grace_s.unwrap_or(core_indexer::coldstart::DEFAULT_GRACE_SECONDS),
    )
    .into_iter()
    .map(|path| path.to_string_lossy().into_owned())
    .collect()
}

#[pyfunction]
#[pyo3(name = "is_excluded", signature = (root, path, is_dir=false, extra=None))]
fn is_excluded_op(root: &str, path: &str, is_dir: bool, extra: Option<Vec<String>>) -> bool {
    core_indexer::api::is_excluded(root, path, is_dir, &extra.unwrap_or_default())
}

#[pyfunction]
#[pyo3(name = "project_files", signature = (root, extra=None))]
fn project_files_op(root: &str, extra: Option<Vec<String>>) -> Vec<String> {
    core_indexer::api::project_files(root, &extra.unwrap_or_default())
}

#[pyfunction]
#[pyo3(name = "find_marker")]
fn find_marker_op(path: &str) -> Option<String> {
    core_indexer::api::find_marker(path)
}

#[pyfunction]
#[pyo3(name = "record_project")]
fn record_project_op(launch_cwd: &str, root: &str) {
    core_indexer::api::record_project(launch_cwd, root);
}

#[pyfunction]
#[pyo3(name = "last_project_for")]
fn last_project_for_op(launch_cwd: &str) -> Option<String> {
    core_indexer::api::last_project_for(launch_cwd)
}

#[pyfunction]
#[pyo3(name = "project_state_file")]
fn project_state_file_op() -> Option<String> {
    core_indexer::api::project_state_file()
}

#[pyfunction]
#[pyo3(name = "config_json")]
fn config_json_op(py: Python<'_>) -> PyResult<Py<PyAny>> {
    value_result(py, Ok(core_indexer::api::config_json()))
}

#[pyfunction]
#[pyo3(name = "embedding_settings")]
fn embedding_settings_op(py: Python<'_>) -> PyResult<Py<PyAny>> {
    value_result(py, Ok(core_indexer::api::embedding_settings()))
}

#[pyfunction]
#[pyo3(name = "visualize", signature = (kind, format, args=None))]
fn visualize_op(kind: &str, format: &str, args: Option<Vec<String>>) -> PyResult<String> {
    let snap = crate::state::projection()
        .ok_or_else(|| PyRuntimeError::new_err("No graph loaded — run coderadar init first"))?;
    crate::visualize::render(kind, format, &args.unwrap_or_default(), &snap)
        .map_err(PyRuntimeError::new_err)
}

#[pyfunction]
#[pyo3(name = "batch_update_op", signature = (files, contents))]
fn batch_update_op(
    py: Python<'_>,
    files: Vec<String>,
    contents: Vec<Option<String>>,
) -> PyResult<Py<PyAny>> {
    value_result(py, crate::port::batch_update_op(files, contents))
}

#[pyfunction]
#[pyo3(name = "watch_changes_op", signature = (paths, previous, max_bytes=None))]
fn watch_changes_op(
    py: Python<'_>,
    paths: Vec<String>,
    previous: Bound<'_, PyAny>,
    max_bytes: Option<i64>,
) -> PyResult<Py<PyAny>> {
    let previous: serde_json::Value = crate::pyconv::FromPy::from_py(&previous).map_err(error)?;
    value_result(
        py,
        crate::port::watch_changes_op(paths, previous, max_bytes),
    )
}

/// Run the Rust CLI in-process and return the process exit code.
///
/// The Python shim's console entry point calls this when the built wheel is
/// installed, so `coderadar` no longer needs a sibling standalone binary.
#[cfg(feature = "cli")]
#[pyfunction]
#[pyo3(name = "cli_run", signature = (args))]
fn cli_run(args: Vec<String>) -> PyResult<u8> {
    Ok(crate::cli::execute(args))
}

#[pymodule]
#[pyo3(name = "_native")]
fn native_module(m: &Bound<'_, PyModule>) -> PyResult<()> {
    #[cfg(feature = "cli")]
    m.add_function(wrap_pyfunction!(cli_run, m)?)?;
    m.add_function(wrap_pyfunction!(friendly_entity_id, m)?)?;
    m.add_function(wrap_pyfunction!(canonical_entity_id, m)?)?;
    m.add_function(wrap_pyfunction!(display_file, m)?)?;
    m.add_function(wrap_pyfunction!(find_entity, m)?)?;
    m.add_function(wrap_pyfunction!(callers, m)?)?;
    m.add_function(wrap_pyfunction!(callees, m)?)?;
    m.add_function(wrap_pyfunction!(suggest_entities, m)?)?;
    m.add_function(wrap_pyfunction!(search, m)?)?;
    m.add_function(wrap_pyfunction!(search_symbols, m)?)?;
    m.add_function(wrap_pyfunction!(node, m)?)?;
    m.add_function(wrap_pyfunction!(affected, m)?)?;
    m.add_function(wrap_pyfunction!(module_children, m)?)?;
    m.add_function(wrap_pyfunction!(resolve, m)?)?;
    m.add_function(wrap_pyfunction!(normalize_query_spelling, m)?)?;
    m.add_function(wrap_pyfunction!(parse_names, m)?)?;
    m.add_function(wrap_pyfunction!(resolve_names, m)?)?;
    m.add_function(wrap_pyfunction!(explore, m)?)?;
    m.add_function(wrap_pyfunction!(traverse, m)?)?;
    m.add_function(wrap_pyfunction!(traverse_at, m)?)?;
    m.add_function(wrap_pyfunction!(normalize_timestamp, m)?)?;
    m.add_function(wrap_pyfunction!(lookup_entity_at, m)?)?;
    m.add_function(wrap_pyfunction!(lookup_entities_at, m)?)?;
    m.add_function(wrap_pyfunction!(entity_source_ref_at, m)?)?;
    m.add_function(wrap_pyfunction!(query, m)?)?;
    m.add_function(wrap_pyfunction!(canonical_file_path, m)?)?;
    m.add_function(wrap_pyfunction!(blob_get, m)?)?;
    m.add_function(wrap_pyfunction!(read_source, m)?)?;
    m.add_function(wrap_pyfunction!(stale_files, m)?)?;
    m.add_function(wrap_pyfunction!(dead_code, m)?)?;
    m.add_function(wrap_pyfunction!(get_smells, m)?)?;
    m.add_function(wrap_pyfunction!(find_clones, m)?)?;
    m.add_function(wrap_pyfunction!(find_scaffolding, m)?)?;
    m.add_function(wrap_pyfunction!(replace_body, m)?)?;
    m.add_function(wrap_pyfunction!(update_signature, m)?)?;
    m.add_function(wrap_pyfunction!(rename, m)?)?;
    m.add_function(wrap_pyfunction!(render_entity_code, m)?)?;
    m.add_function(wrap_pyfunction!(create_entity, m)?)?;
    m.add_function(wrap_pyfunction!(update_file, m)?)?;
    m.add_function(wrap_pyfunction!(branches, m)?)?;
    m.add_function(wrap_pyfunction!(head, m)?)?;
    m.add_function(wrap_pyfunction!(is_clean, m)?)?;
    m.add_function(wrap_pyfunction!(blame, m)?)?;
    m.add_function(wrap_pyfunction!(pr_brief, m)?)?;
    m.add_function(wrap_pyfunction!(pr_brief_markdown, m)?)?;
    m.add_function(wrap_pyfunction!(pr_check, m)?)?;
    m.add_function(wrap_pyfunction!(pr_check_text, m)?)?;
    m.add_function(wrap_pyfunction!(issue_draft, m)?)?;
    m.add_function(wrap_pyfunction!(issue_draft_markdown, m)?)?;
    m.add_function(wrap_pyfunction!(issue_from_diff, m)?)?;
    m.add_function(wrap_pyfunction!(issue_from_diff_markdown, m)?)?;
    m.add_function(wrap_pyfunction!(diff, m)?)?;
    m.add_function(wrap_pyfunction!(git_status, m)?)?;
    m.add_function(wrap_pyfunction!(git_init, m)?)?;
    m.add_function(wrap_pyfunction!(branch_create, m)?)?;
    m.add_function(wrap_pyfunction!(branch_rename, m)?)?;
    m.add_function(wrap_pyfunction!(branch_delete, m)?)?;
    m.add_function(wrap_pyfunction!(tag_list, m)?)?;
    m.add_function(wrap_pyfunction!(tag_create, m)?)?;
    m.add_function(wrap_pyfunction!(tag_delete, m)?)?;
    m.add_function(wrap_pyfunction!(mark_list, m)?)?;
    m.add_function(wrap_pyfunction!(mark_resolve, m)?)?;
    m.add_function(wrap_pyfunction!(mark_create, m)?)?;
    m.add_function(wrap_pyfunction!(mark_delete, m)?)?;
    m.add_function(wrap_pyfunction!(checkpoint_create, m)?)?;
    m.add_function(wrap_pyfunction!(checkpoint_list, m)?)?;
    m.add_function(wrap_pyfunction!(checkpoint_delete, m)?)?;
    m.add_function(wrap_pyfunction!(checkpoint_prune, m)?)?;
    m.add_function(wrap_pyfunction!(commit, m)?)?;
    m.add_function(wrap_pyfunction!(switch, m)?)?;
    m.add_function(wrap_pyfunction!(merge, m)?)?;
    m.add_function(wrap_pyfunction!(reset_soft, m)?)?;
    m.add_function(wrap_pyfunction!(cherry_pick, m)?)?;
    m.add_function(wrap_pyfunction!(revert, m)?)?;
    m.add_function(wrap_pyfunction!(rebase_op, m)?)?;
    m.add_function(wrap_pyfunction!(reset_hard, m)?)?;
    m.add_function(wrap_pyfunction!(clean, m)?)?;
    m.add_function(wrap_pyfunction!(checkpoint_restore, m)?)?;
    m.add_function(wrap_pyfunction!(stash_push, m)?)?;
    m.add_function(wrap_pyfunction!(stash_list, m)?)?;
    m.add_function(wrap_pyfunction!(stash_apply, m)?)?;
    m.add_function(wrap_pyfunction!(stash_pop, m)?)?;
    m.add_function(wrap_pyfunction!(stash_drop, m)?)?;
    m.add_function(wrap_pyfunction!(as_of, m)?)?;
    m.add_function(wrap_pyfunction!(history_of, m)?)?;
    m.add_function(wrap_pyfunction!(changes_between, m)?)?;
    m.add_function(wrap_pyfunction!(extract_all_exports, m)?)?;
    m.add_function(wrap_pyfunction!(canonical_route_pattern, m)?)?;
    m.add_function(wrap_pyfunction!(route_patterns_match, m)?)?;
    m.add_function(wrap_pyfunction!(prefer_in_dir, m)?)?;
    m.add_function(wrap_pyfunction!(not_found, m)?)?;
    m.add_function(wrap_pyfunction!(search_miss, m)?)?;
    m.add_function(wrap_pyfunction!(diagnose, m)?)?;
    m.add_function(wrap_pyfunction!(stale_banner, m)?)?;
    m.add_function(wrap_pyfunction!(explore_usage, m)?)?;
    m.add_function(wrap_pyfunction!(explore_miss, m)?)?;
    m.add_function(wrap_pyfunction!(apply_output_budget, m)?)?;
    m.add_function(wrap_pyfunction!(extract_path_from_header, m)?)?;
    m.add_function(wrap_pyfunction!(trim_to_char_budget, m)?)?;
    m.add_function(wrap_pyfunction!(query_usage, m)?)?;
    m.add_function(wrap_pyfunction!(search_similar, m)?)?;
    m.add_function(wrap_pyfunction!(search_hybrid, m)?)?;
    m.add_function(wrap_pyfunction!(fastembed_missing, m)?)?;
    m.add_function(wrap_pyfunction!(no_embeddings, m)?)?;
    m.add_function(wrap_pyfunction!(compute_embeddings, m)?)?;
    m.add_function(wrap_pyfunction!(export_annotations, m)?)?;
    m.add_function(wrap_pyfunction!(import_annotations, m)?)?;
    m.add_function(wrap_pyfunction!(open_items, m)?)?;
    m.add_function(wrap_pyfunction!(annotation_versions, m)?)?;
    m.add_function(wrap_pyfunction!(annotation_stored, m)?)?;
    m.add_function(wrap_pyfunction!(migrate_to_commit_time, m)?)?;
    m.add_function(wrap_pyfunction!(edit, m)?)?;
    m.add_function(wrap_pyfunction!(mutation_error, m)?)?;
    m.add_function(wrap_pyfunction!(mutation_plan, m)?)?;
    m.add_function(wrap_pyfunction!(mutation_applied, m)?)?;
    m.add_function(wrap_pyfunction!(reindex, m)?)?;
    m.add_function(wrap_pyfunction!(status, m)?)?;
    m.add_function(wrap_pyfunction!(run_framework_extraction, m)?)?;
    m.add_function(wrap_pyfunction!(refresh_framework_file, m)?)?;
    m.add("OpError", m.py().get_type::<OpError>())?;
    m.add("NoExtension", m.py().get_type::<NoExtension>())?;
    m.add("NoIndex", m.py().get_type::<NoIndex>())?;
    m.add("InvalidRequest", m.py().get_type::<InvalidRequest>())?;
    m.add(
        "TemporalUnsupported",
        m.py().get_type::<TemporalUnsupported>(),
    )?;
    m.add("NotFound", m.py().get_type::<NotFound>())?;
    m.add("EngineError", m.py().get_type::<EngineError>())?;
    m.add("MissingDependency", m.py().get_type::<MissingDependency>())?;
    m.add("NoEmbeddings", m.py().get_type::<NoEmbeddings>())?;
    m.add("MutationFailed", m.py().get_type::<MutationFailed>())?;
    m.add(
        "ContentUnavailable",
        m.py().get_type::<ContentUnavailable>(),
    )?;
    m.add_function(wrap_pyfunction!(analyze_op, m)?)?;
    m.add_function(wrap_pyfunction!(stats_op, m)?)?;
    m.add_function(wrap_pyfunction!(open_project_op, m)?)?;
    m.add_function(wrap_pyfunction!(render_named_op, m)?)?;
    m.add_function(wrap_pyfunction!(blob_stats_op, m)?)?;
    m.add_function(wrap_pyfunction!(edge_persist_error_op, m)?)?;
    m.add_function(wrap_pyfunction!(reindex_op, m)?)?;
    m.add_function(wrap_pyfunction!(remove_file_op, m)?)?;
    m.add_function(wrap_pyfunction!(plan_replace_body_op, m)?)?;
    m.add_function(wrap_pyfunction!(plan_rename_op, m)?)?;
    m.add_function(wrap_pyfunction!(plan_update_signature_op, m)?)?;
    m.add_function(wrap_pyfunction!(plan_create_entity_op, m)?)?;
    m.add_function(wrap_pyfunction!(apply_plan_op, m)?)?;
    m.add_function(wrap_pyfunction!(diagnose_op, m)?)?;
    m.add_function(wrap_pyfunction!(compute_embeddings_op, m)?)?;
    m.add_function(wrap_pyfunction!(search_similar_op, m)?)?;
    m.add_function(wrap_pyfunction!(search_hybrid_op, m)?)?;
    m.add_function(wrap_pyfunction!(call_sites_op, m)?)?;
    m.add_function(wrap_pyfunction!(export_annotations_op, m)?)?;
    m.add_function(wrap_pyfunction!(import_annotations_op, m)?)?;
    m.add_function(wrap_pyfunction!(record_checkout_op, m)?)?;
    m.add_function(wrap_pyfunction!(status_op, m)?)?;
    m.add_function(wrap_pyfunction!(load_snapshot_op, m)?)?;
    m.add_function(wrap_pyfunction!(framework_claims_reference, m)?)?;
    m.add_function(wrap_pyfunction!(framework_detect, m)?)?;
    m.add_function(wrap_pyfunction!(framework_extract, m)?)?;
    m.add_function(wrap_pyfunction!(framework_resolve_one, m)?)?;
    m.add_function(wrap_pyfunction!(framework_resolve_reference, m)?)?;
    m.add_function(wrap_pyfunction!(framework_resolve_route, m)?)?;
    m.add_function(wrap_pyfunction!(embed_texts_op, m)?)?;
    m.add_function(wrap_pyfunction!(plan_query_op, m)?)?;
    m.add_function(wrap_pyfunction!(startup_configure, m)?)?;
    m.add_function(wrap_pyfunction!(startup_start, m)?)?;
    m.add_function(wrap_pyfunction!(startup_restart, m)?)?;
    m.add_function(wrap_pyfunction!(startup_status, m)?)?;
    m.add_function(wrap_pyfunction!(startup_wait, m)?)?;
    m.add_function(wrap_pyfunction!(startup_root, m)?)?;
    m.add_function(wrap_pyfunction!(startup_elapsed, m)?)?;
    m.add_function(wrap_pyfunction!(startup_progress_message, m)?)?;
    m.add_function(wrap_pyfunction!(lifecycle_parent_alive, m)?)?;
    m.add_function(wrap_pyfunction!(lifecycle_parent_pid, m)?)?;
    m.add_function(wrap_pyfunction!(lazy_should_ask, m)?)?;
    m.add_function(wrap_pyfunction!(lazy_trade_up, m)?)?;
    m.add_function(wrap_pyfunction!(roots_uri_to_path, m)?)?;
    m.add_function(wrap_pyfunction!(roots_resolve_project_root, m)?)?;
    m.add_function(wrap_pyfunction!(roots_resolve_from_client_roots, m)?)?;
    m.add_function(wrap_pyfunction!(roots_resolve_selector, m)?)?;
    m.add_function(wrap_pyfunction!(roots_adopt_project_root, m)?)?;
    m.add_function(wrap_pyfunction!(roots_describe, m)?)?;
    m.add_function(wrap_pyfunction!(graphrag_build_context_op, m)?)?;
    m.add_function(wrap_pyfunction!(graphrag_execute_op, m)?)?;
    m.add_function(wrap_pyfunction!(embed_preprocess_version, m)?)?;
    m.add_function(wrap_pyfunction!(embed_query_text_py, m)?)?;
    m.add_function(wrap_pyfunction!(embed_body_op, m)?)?;
    m.add_function(wrap_pyfunction!(embed_cache_key_op, m)?)?;
    m.add_function(wrap_pyfunction!(stored_key_model_op, m)?)?;
    m.add_function(wrap_pyfunction!(content_hash_op, m)?)?;
    m.add_function(wrap_pyfunction!(embedding_batch_op, m)?)?;
    m.add_function(wrap_pyfunction!(config_op, m)?)?;
    m.add_function(wrap_pyfunction!(batch_update_op, m)?)?;
    m.add_function(wrap_pyfunction!(watch_changes_op, m)?)?;
    m.add_function(wrap_pyfunction!(annotate_op, m)?)?;
    m.add_function(wrap_pyfunction!(comment_op, m)?)?;
    m.add_function(wrap_pyfunction!(revise_annotation_op, m)?)?;
    m.add_function(wrap_pyfunction!(retire_annotation_op, m)?)?;
    m.add_function(wrap_pyfunction!(annotations_on_op, m)?)?;
    m.add_function(wrap_pyfunction!(comments_on_op, m)?)?;
    m.add_function(wrap_pyfunction!(annotation_history_op, m)?)?;
    m.add_function(wrap_pyfunction!(comment_history_op, m)?)?;
    m.add_function(wrap_pyfunction!(open_items_op, m)?)?;
    m.add_function(wrap_pyfunction!(sync_git_op, m)?)?;
    m.add_function(wrap_pyfunction!(activate_config_op, m)?)?;
    m.add_function(wrap_pyfunction!(lsp_status_op, m)?)?;
    m.add_function(wrap_pyfunction!(lsp_definition_op, m)?)?;
    m.add_function(wrap_pyfunction!(lsp_override_edges_op, m)?)?;
    m.add_function(wrap_pyfunction!(doc_names_op, m)?)?;
    m.add_function(wrap_pyfunction!(doc_description_op, m)?)?;
    m.add_function(wrap_pyfunction!(doc_text_op, m)?)?;
    m.add_function(wrap_pyfunction!(skill_names_op, m)?)?;
    m.add_function(wrap_pyfunction!(skill_description_op, m)?)?;
    m.add_function(wrap_pyfunction!(skill_text_op, m)?)?;
    m.add_function(wrap_pyfunction!(coldstart_build_graph_op, m)?)?;
    m.add_function(wrap_pyfunction!(coldstart_store_db_path_op, m)?)?;
    m.add_function(wrap_pyfunction!(coldstart_store_is_fresh_op, m)?)?;
    m.add_function(wrap_pyfunction!(coldstart_stale_source_files_op, m)?)?;
    m.add_function(wrap_pyfunction!(is_excluded_op, m)?)?;
    m.add_function(wrap_pyfunction!(project_files_op, m)?)?;
    m.add_function(wrap_pyfunction!(find_marker_op, m)?)?;
    m.add_function(wrap_pyfunction!(record_project_op, m)?)?;
    m.add_function(wrap_pyfunction!(last_project_for_op, m)?)?;
    m.add_function(wrap_pyfunction!(project_state_file_op, m)?)?;
    m.add_function(wrap_pyfunction!(config_json_op, m)?)?;
    m.add_function(wrap_pyfunction!(embedding_settings_op, m)?)?;
    m.add_function(wrap_pyfunction!(visualize_op, m)?)?;
    Ok(())
}

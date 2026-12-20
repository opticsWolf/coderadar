//! Unit 2: annotations, comments and their histories, straight onto the
//! `core_indexer` annotation API (no Python bridge).
//!
//! When `[okfgraph]` is enabled the calls delegate through the OKFgraph proxy
//! in `core_indexer::okf::annotations` while preserving every response shape.

use serde_json::{Value, json};

use core_indexer::annotations as ann;
use core_indexer::okf::annotations as notes;
use core_indexer::okf::annotations::ProxyError;

fn err(e: ProxyError) -> String {
    e.to_error_string()
}

fn require_inputs(about: &str, body: &str, noun: &str) -> Result<(), String> {
    if about.trim().is_empty() {
        return Err(format!(
            "InvalidRequest: Please provide a target concept id to {noun}."
        ));
    }
    if body.trim().is_empty() {
        return Err("InvalidRequest: The annotation body must be markdown text.".to_string());
    }
    Ok(())
}

fn json_of<T: serde::Serialize>(value: T, op: &str) -> Result<Value, String> {
    serde_json::to_value(value).map_err(|e| format!("EngineError: {op} returned bad JSON: {e}"))
}

/// Mint an enforced-list annotation on a concept.
pub fn annotate(about: &str, body: &str) -> Result<Value, String> {
    require_inputs(about, body, "annotate")?;
    notes::create(ann::ANNOTATION_KIND, about, body)
        .map_err(err)
        .and_then(|c| json_of(c, "annotate"))
}

/// Mint a freeform comment on a concept.
pub fn comment(about: &str, body: &str) -> Result<Value, String> {
    require_inputs(about, body, "comment on")?;
    notes::create(ann::COMMENT_KIND, about, body)
        .map_err(err)
        .and_then(|c| json_of(c, "comment"))
}

/// Supersede one annotation/comment row.
pub fn revise_annotation(id: &str, body: &str) -> Result<Value, String> {
    notes::revise(id, body)
        .map_err(err)
        .and_then(|r| json_of(r, "revise_annotation"))
}

/// Soft-retire one row, keeping its audit trail.
pub fn retire_annotation(id: &str) -> Result<Value, String> {
    let retired = notes::retire(id).map_err(err)?;
    Ok(json!({"id": id, "retired": retired}))
}

fn versions(kind: &str, target: &str) -> Result<Value, String> {
    let rows = notes::versions_for_chain(kind, target).map_err(err)?;
    versions_json(target, rows)
}

fn versions_json(target: &str, rows: Vec<ann::AnnVersion>) -> Result<Value, String> {
    let versions = json_of(rows, "versions")?;
    let count = versions.as_array().map_or(0, Vec::len);
    Ok(json!({"target": target, "versions": versions, "count": count}))
}

fn versions_with(
    config: &core_indexer::graph::OkfgraphConfig,
    root: &std::path::Path,
    kind: &str,
    target: &str,
) -> Result<Value, String> {
    let rows = notes::versions_for_chain_with_config(config, root, kind, target).map_err(err)?;
    versions_json(target, rows)
}

/// Explicit-config variant of [`annotations_on`].
pub(crate) fn annotations_on_in(
    config: &core_indexer::graph::OkfgraphConfig,
    root: &std::path::Path,
    target: &str,
) -> Result<Value, String> {
    versions_with(config, root, ann::ANNOTATION_KIND, target)
}

/// Explicit-config variant of [`comments_on`].
pub(crate) fn comments_on_in(
    config: &core_indexer::graph::OkfgraphConfig,
    root: &std::path::Path,
    target: &str,
) -> Result<Value, String> {
    versions_with(config, root, ann::COMMENT_KIND, target)
}

/// Every annotation version on a concept, newest first.
pub fn annotations_on(target: &str) -> Result<Value, String> {
    versions(ann::ANNOTATION_KIND, target)
}

/// Every comment version on a concept, newest first.
pub fn comments_on(target: &str) -> Result<Value, String> {
    versions(ann::COMMENT_KIND, target)
}

fn history(id: &str) -> Result<Value, String> {
    let rows = notes::history(id).map_err(err)?;
    history_json(id, rows)
}

fn history_json(id: &str, rows: Vec<ann::AnnVersion>) -> Result<Value, String> {
    let versions = json_of(rows, "history")?;
    let count = versions.as_array().map_or(0, Vec::len);
    Ok(json!({"id": id, "versions": versions, "count": count}))
}

fn history_with(
    config: &core_indexer::graph::OkfgraphConfig,
    root: &std::path::Path,
    id: &str,
) -> Result<Value, String> {
    let rows = notes::history_with_config(config, root, id).map_err(err)?;
    history_json(id, rows)
}

/// Explicit-config variant of [`annotation_history`].
pub(crate) fn annotation_history_in(
    config: &core_indexer::graph::OkfgraphConfig,
    root: &std::path::Path,
    id: &str,
) -> Result<Value, String> {
    history_with(config, root, id)
}

/// Explicit-config variant of [`comment_history`].
pub(crate) fn comment_history_in(
    config: &core_indexer::graph::OkfgraphConfig,
    root: &std::path::Path,
    id: &str,
) -> Result<Value, String> {
    history_with(config, root, id)
}

/// Every version of one annotation row.
pub fn annotation_history(id: &str) -> Result<Value, String> {
    history(id)
}

/// Every version of one comment row.
pub fn comment_history(id: &str) -> Result<Value, String> {
    history(id)
}

/// Every unchecked task item, optionally scoped to one id/prefix.
pub fn open_items(scope: Option<&str>) -> Result<Value, String> {
    let rows = notes::open_items(scope).map_err(err)?;
    open_items_json(scope, rows)
}

fn open_items_json(scope: Option<&str>, rows: Vec<ann::OpenItem>) -> Result<Value, String> {
    let count = rows.len();
    let items = json_of(rows, "open_items")?;
    Ok(json!({"scope": scope, "count": count, "items": items}))
}

/// Explicit-config variant of [`open_items`].
pub(crate) fn open_items_in(
    config: &core_indexer::graph::OkfgraphConfig,
    root: &std::path::Path,
    scope: Option<&str>,
) -> Result<Value, String> {
    let rows = notes::open_items_with_config(config, root, scope).map_err(err)?;
    open_items_json(scope, rows)
}

/// The store's own rows as one JSON document.
pub fn export_annotations() -> Result<Value, String> {
    let file = notes::export_all().map_err(err)?;
    json_of(file, "export_annotations")
}

/// Replay an export document into the store.
pub fn import_annotations(payload: &str, on_conflict: &str) -> Result<Value, String> {
    let report = notes::import_all(payload, on_conflict).map_err(err)?;
    json_of(report, "import_annotations")
}

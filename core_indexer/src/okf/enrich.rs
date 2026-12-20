//! Batched annotation enrichment for search/explore results.
//!
//! One `annotations_enrich` call covers every returned symbol. Live code
//! operations never block on OKFgraph: when the bridge is unreachable the
//! result rows are left intact and a warning is attached alongside them.

use std::collections::BTreeMap;

use serde_json::{Map, Value};

use super::client::{EnrichResult, Enrichment, OkfBridge};
use super::runtime;

pub const WARNING_KEY: &str = "annotation_warning";

/// Outcome of one enrichment attempt.
#[derive(Debug, Clone)]
pub enum EnrichOutcome {
    /// `[okfgraph]` is not enabled; nothing was attempted.
    Disabled,
    /// Enrichment succeeded; the map may be empty for unknown ids.
    Attached(BTreeMap<String, Enrichment>),
    /// OKFgraph was configured but unreachable; rows are unchanged and the
    /// warning names the remedy.
    Unavailable(String),
}

/// Enrich `canonical_ids` in one batched op when `[okfgraph]` is enabled.
pub fn enrich_ids(canonical_ids: &[String]) -> EnrichOutcome {
    let config = runtime::active_okfgraph_config();
    let root = runtime::resolve_root(None);
    enrich_ids_with_config(canonical_ids, &config, &root)
}

/// Enrich `canonical_ids` using an explicit project configuration and root.
pub fn enrich_ids_with_config(
    canonical_ids: &[String],
    config: &crate::graph::OkfgraphConfig,
    root: &std::path::Path,
) -> EnrichOutcome {
    if !config.enabled {
        return EnrichOutcome::Disabled;
    }
    if canonical_ids.is_empty() {
        return EnrichOutcome::Attached(BTreeMap::new());
    }
    let root = runtime::resolve_root(Some(root));
    let resolved = runtime::resolve_config_paths(config, &root);
    match OkfBridge::connect(&resolved, &root, None) {
        Ok(bridge) => enrich_ids_with_bridge(&bridge, canonical_ids),
        Err(error) => EnrichOutcome::Unavailable(error.to_error_string()),
    }
}

pub fn enrich_ids_with_bridge(bridge: &OkfBridge, canonical_ids: &[String]) -> EnrichOutcome {
    if canonical_ids.is_empty() {
        return EnrichOutcome::Attached(BTreeMap::new());
    }
    match bridge.annotations_enrich(canonical_ids) {
        Ok(EnrichResult { by_id }) => EnrichOutcome::Attached(by_id),
        Err(error) => EnrichOutcome::Unavailable(error.to_error_string()),
    }
}

fn row_id(row: &Value) -> Option<String> {
    row.get("id").and_then(Value::as_str).map(str::to_string)
}

/// Collect result-row ids in order, deduplicated.
pub fn collect_ids<'a>(rows: impl IntoIterator<Item = &'a Value>) -> Vec<String> {
    let mut ids = Vec::new();
    for row in rows {
        if let Some(id) = row_id(row) {
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
    }
    ids
}

/// Attach enrichment fields onto matching rows. Empty lists are omitted so a
/// repository without notes keeps its existing row shape.
pub fn attach_rows(rows: &mut [Value], outcome: &EnrichOutcome) {
    match outcome {
        EnrichOutcome::Attached(by_id) => {
            for row in rows {
                let Some(id) = row_id(row) else {
                    continue;
                };
                let Some(enrichment) = by_id.get(&id) else {
                    continue;
                };
                let Some(object) = row.as_object_mut() else {
                    continue;
                };
                if !enrichment.annotations.is_empty() {
                    object.insert(
                        "annotations".into(),
                        Value::Array(enrichment.annotations.clone()),
                    );
                }
                if !enrichment.comments.is_empty() {
                    object.insert("comments".into(), Value::Array(enrichment.comments.clone()));
                }
                if !enrichment.open_items.is_empty() {
                    object.insert(
                        "open_items".into(),
                        Value::Array(enrichment.open_items.clone()),
                    );
                }
                if !enrichment.recent_edits.is_empty() {
                    object.insert(
                        "recent_edits".into(),
                        Value::Array(enrichment.recent_edits.clone()),
                    );
                }
            }
        }
        EnrichOutcome::Unavailable(warning) => {
            for row in rows {
                if let Some(object) = row.as_object_mut() {
                    object.insert(WARNING_KEY.into(), Value::String(warning.clone()));
                }
            }
        }
        EnrichOutcome::Disabled => {}
    }
}

/// Attach enrichment to a list of rows (e.g. `search` results).
pub fn enrich_rows(rows: &mut [Value]) {
    let ids = collect_ids(rows.iter());
    if ids.is_empty() {
        return;
    }
    let outcome = enrich_ids(&ids);
    attach_rows(rows, &outcome);
}

/// Attach enrichment to search rows using an explicit config and root.
pub fn enrich_rows_with_config(
    rows: &mut [Value],
    config: &crate::graph::OkfgraphConfig,
    root: &std::path::Path,
) {
    let ids = collect_ids(rows.iter());
    if ids.is_empty() {
        return;
    }
    let outcome = enrich_ids_with_config(&ids, config, root);
    attach_rows(rows, &outcome);
}

/// Attach enrichment to an `explore`-shaped JSON object: every entity inside
/// `files[].entities[]`, and a top-level warning when unreachable.
pub fn enrich_explore(value: &mut Value) {
    let config = runtime::active_okfgraph_config();
    let root = runtime::resolve_root(None);
    enrich_explore_with_config(value, &config, &root);
}

/// Attach enrichment to an `explore` result using an explicit config and root.
pub fn enrich_explore_with_config(
    value: &mut Value,
    config: &crate::graph::OkfgraphConfig,
    root: &std::path::Path,
) {
    let mut ids: Vec<String> = Vec::new();
    if let Some(files) = value.get("files").and_then(Value::as_array) {
        for file in files {
            if let Some(entities) = file.get("entities").and_then(Value::as_array) {
                for id in collect_ids(entities.iter()) {
                    if !ids.contains(&id) {
                        ids.push(id);
                    }
                }
            }
        }
    }
    if ids.is_empty() {
        return;
    }
    let outcome = enrich_ids_with_config(&ids, config, root);
    match &outcome {
        EnrichOutcome::Unavailable(warning) => {
            if let Some(object) = value.as_object_mut() {
                object.insert(WARNING_KEY.into(), Value::String(warning.clone()));
            }
            return;
        }
        EnrichOutcome::Disabled => return,
        EnrichOutcome::Attached(_) => {}
    }
    if let Some(files) = value.get_mut("files").and_then(Value::as_array_mut) {
        for file in files {
            if let Some(entities) = file.get_mut("entities").and_then(Value::as_array_mut) {
                attach_rows(entities, &outcome);
            }
        }
    }
}

/// Helper for adapters that need to add a warning to an object result.
pub fn insert_warning(object: &mut Map<String, Value>, warning: impl Into<String>) {
    object.insert(WARNING_KEY.into(), Value::String(warning.into()));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::okf::client::OkfBridge;
    use crate::okf::error::BridgeError;
    use crate::okf::transport::StubTransport;
    use serde_json::json;

    #[test]
    fn one_batch_call_enriches_many_rows() {
        let transport = StubTransport::new(|op, params| {
            assert_eq!(op, "annotations_enrich");
            let ids = params["canonical_ids"].as_array().unwrap();
            assert_eq!(ids.len(), 2);
            Ok(json!({"by_id": {
                "a.py::f": {
                    "annotations": [{"id":"annotation:a.py::f:1","body":"- [ ] x\n"}],
                    "comments": [],
                    "open_items": [{"id":"annotation:a.py::f:1","about":"a.py::f","n":1,"line":1,"text":"x"}],
                    "recent_edits": [{"event_id":"e1","op_kind":"replace_body"}]
                }
            }}))
        });
        let bridge = OkfBridge::with_transport("repo-1", transport.clone());
        let outcome = enrich_ids_with_bridge(&bridge, &["a.py::f".into(), "b.py::g".into()]);
        assert_eq!(transport.count("annotations_enrich"), 1);
        let mut rows = vec![
            json!({"id": "a.py::f", "name": "f"}),
            json!({"id": "b.py::g", "name": "g"}),
        ];
        attach_rows(&mut rows, &outcome);
        assert_eq!(rows[0]["open_items"][0]["text"], "x");
        assert!(rows[0].get("comments").is_none());
        assert!(rows[1].get("annotations").is_none());
        assert!(rows[1].get("open_items").is_none());
    }

    #[test]
    fn unavailable_enrichment_skips_with_warning() {
        let transport = StubTransport::new(|_op, _params| {
            Err(BridgeError::new("OKF_UNAVAILABLE", "no server").with_remedy("run okf serve"))
        });
        let bridge = OkfBridge::with_transport("repo-1", transport);
        let outcome = enrich_ids_with_bridge(&bridge, &["a.py::f".into()]);
        assert!(matches!(outcome, EnrichOutcome::Unavailable(_)));
        let mut rows = vec![json!({"id": "a.py::f"})];
        attach_rows(&mut rows, &outcome);
        assert!(rows[0][WARNING_KEY].as_str().unwrap().contains("okf serve"));
        assert!(rows[0].get("annotations").is_none());
    }
}

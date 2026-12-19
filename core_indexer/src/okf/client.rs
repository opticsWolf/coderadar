//! Typed wrappers for the OKFgraph 0.19.0 `okf-ops/1` vocabulary.
//!
//! Every §5.3 operation has a method here; all go through the `OkfTransport`
//! seam (blocking HTTP in production, deterministic stub in tests). Errors
//! preserve OKFgraph's closed codes, fields and remedies, and discovery
//! failure is always `OKF_UNAVAILABLE` naming `okf serve` and the configured
//! database path.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::error::BridgeError;
use super::transport::{
    HttpTransport, OkfTransport, DEFAULT_DISCOVER_TIMEOUT, DEFAULT_REQUEST_TIMEOUT,
};

fn object() -> Map<String, Value> {
    Map::new()
}

fn insert_opt(map: &mut Map<String, Value>, key: &str, value: Option<&str>) {
    if let Some(value) = value {
        map.insert(key.to_string(), Value::String(value.to_string()));
    }
}

fn insert_opt_i64(map: &mut Map<String, Value>, key: &str, value: Option<i64>) {
    if let Some(value) = value {
        map.insert(key.to_string(), Value::from(value));
    }
}

fn decode<T: DeserializeOwned>(op: &str, value: Value) -> Result<T, BridgeError> {
    serde_json::from_value(value).map_err(|error| {
        BridgeError::new(
            "INTERNAL",
            format!("{op} returned an unexpected result shape: {error}"),
        )
        .with_op(op)
    })
}

fn with_op(mut error: BridgeError, op: &str) -> BridgeError {
    if error.op.is_none() {
        error.op = Some(op.to_string());
    }
    error
}

// ── Request/response shapes ────────────────────────────────────────────────

/// Git HEAD snapshot passed alongside a provenance batch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HeadSnapshot {
    pub sha: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub committed_at: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct RecordCommitResult {
    pub commit_key: String,
    #[serde(default)]
    pub closed_event_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct RecordEditResult {
    #[serde(default)]
    pub event_ids: Vec<String>,
    #[serde(default)]
    pub entry_hashes: Vec<String>,
    #[serde(default)]
    pub closed_event_ids: Vec<String>,
    #[serde(default)]
    pub commit_closed: bool,
    #[serde(default)]
    pub head_seq: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct VerifyChainError {
    pub seq: i64,
    pub event_id: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct VerifyChainResult {
    pub ok: bool,
    pub length: i64,
    #[serde(default)]
    pub head_event_id: Option<String>,
    #[serde(default)]
    pub head_entry_hash: Option<String>,
    #[serde(default)]
    pub errors: Vec<VerifyChainError>,
}

/// One `EditEvent` as returned by the provenance reads.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EditEventView {
    pub event_id: String,
    #[serde(default)]
    pub repo: String,
    #[serde(default)]
    pub seq: i64,
    #[serde(default)]
    pub session_id: String,
    #[serde(default)]
    pub based_on: String,
    #[serde(default)]
    pub op_kind: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub rationale: String,
    #[serde(default)]
    pub file_path: String,
    #[serde(default)]
    pub pre_hash: Option<String>,
    #[serde(default)]
    pub post_hash: Option<String>,
    #[serde(default)]
    pub diff_patch: String,
    #[serde(default)]
    pub recorded_at: i64,
    #[serde(default)]
    pub valid_from: i64,
    #[serde(default)]
    pub valid_to: Option<i64>,
    #[serde(default)]
    pub prev_event_id: String,
    #[serde(default)]
    pub prev_hash: Option<String>,
    #[serde(default)]
    pub entry_hash: Option<String>,
    #[serde(default)]
    pub targets: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct AgentBlameResult {
    #[serde(default)]
    pub repo: String,
    #[serde(default)]
    pub canonical_id: String,
    #[serde(default)]
    pub latest: Option<EditEventView>,
    #[serde(default)]
    pub latest_event: Option<EditEventView>,
    #[serde(default)]
    pub latest_by_file: BTreeMap<String, EditEventView>,
    #[serde(default)]
    pub chain: Value,
    #[serde(default)]
    pub events: Vec<EditEventView>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnnotationCreated {
    pub id: String,
    #[serde(default)]
    pub kind: String,
    pub about: String,
    pub n: u64,
    pub body: String,
    #[serde(default)]
    pub open: usize,
    #[serde(default)]
    pub repaired: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnnotationRevised {
    pub id: String,
    #[serde(default)]
    pub version: Option<u64>,
    #[serde(default)]
    pub body: Option<String>,
    #[serde(default)]
    pub revised: bool,
    #[serde(default)]
    pub repaired: bool,
    #[serde(default)]
    pub open: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct AnnotationRetired {
    pub id: String,
    pub retired: bool,
    #[serde(default)]
    pub existed: bool,
}

/// One live/latest annotation row (OKFgraph `annotations_on` shape).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnnotationRow {
    pub id: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub about: String,
    #[serde(default)]
    pub n: u64,
    #[serde(default)]
    pub version: u64,
    #[serde(default)]
    pub branch: String,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub open: usize,
    #[serde(default)]
    pub valid_from: String,
    #[serde(default)]
    pub valid_to: String,
    #[serde(default)]
    pub retired: bool,
    #[serde(default)]
    pub current: bool,
    #[serde(default)]
    pub recorded_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenItem {
    pub id: String,
    pub about: String,
    pub n: u64,
    pub line: usize,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportVersion {
    pub body: String,
    pub valid_from: String,
    pub valid_to: String,
    #[serde(default)]
    pub retired: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportRow {
    pub id: String,
    pub kind: String,
    pub about: String,
    pub n: u64,
    #[serde(default)]
    pub branch: String,
    pub versions: Vec<ExportVersion>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportFile {
    pub format: String,
    #[serde(default)]
    pub exported_at: String,
    pub rows: Vec<ExportRow>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportReport {
    pub rows: usize,
    pub versions: usize,
    pub imported: usize,
    #[serde(default)]
    pub skipped: Vec<String>,
    pub verified: usize,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Enrichment {
    #[serde(default)]
    pub annotations: Vec<Value>,
    #[serde(default)]
    pub comments: Vec<Value>,
    #[serde(default)]
    pub open_items: Vec<Value>,
    #[serde(default)]
    pub recent_edits: Vec<Value>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct EnrichResult {
    #[serde(default)]
    pub by_id: BTreeMap<String, Enrichment>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmbeddingPins {
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub preprocess_version: Option<i64>,
    #[serde(default)]
    pub dimension: Option<i64>,
    #[serde(default)]
    pub precision: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EmbeddingUpsertItem {
    pub canonical_id: String,
    #[serde(default)]
    pub kind: Option<String>,
    pub embedding_key: String,
    pub vector: Vec<f32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct UpsertEmbeddingsResult {
    pub upserted: i64,
    pub skipped: i64,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct CodeEntityHit {
    pub canonical_id: String,
    pub score: f64,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct CodeEntitiesSearchResult {
    #[serde(default)]
    pub hits: Vec<CodeEntityHit>,
}

// ── Bridge ─────────────────────────────────────────────────────────────────

/// The single-writer client for an OKFgraph repository scope.
#[derive(Clone)]
pub struct OkfBridge {
    repo: String,
    transport: Arc<dyn OkfTransport>,
    db_path: Option<std::path::PathBuf>,
}

impl std::fmt::Debug for OkfBridge {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OkfBridge")
            .field("repo", &self.repo)
            .finish()
    }
}

impl OkfBridge {
    /// A bridge scoped to `repo` over an injected transport.
    pub fn with_transport(repo: impl Into<String>, transport: Arc<dyn OkfTransport>) -> Self {
        Self {
            repo: repo.into(),
            transport,
            db_path: None,
        }
    }

    /// Record the configured database path for diagnostics/migration reports.
    pub fn with_db_path(mut self, db_path: impl Into<std::path::PathBuf>) -> Self {
        self.db_path = Some(db_path.into());
        self
    }

    pub fn db_path(&self) -> Option<&Path> {
        self.db_path.as_deref()
    }

    /// Connect using `okfgraph` discovery or an explicit configured URL.
    pub fn connect(
        config: &crate::graph::OkfgraphConfig,
        root: &Path,
        transport_override: Option<Arc<dyn OkfTransport>>,
    ) -> Result<Self, BridgeError> {
        let repo = super::runtime::resolved_repo_id(config, root);
        let db_path = super::runtime::resolved_db_path(config, root);
        if let Some(transport) = transport_override {
            return Ok(Self::with_transport(repo, transport).with_db_path(db_path));
        }
        let timeout = DEFAULT_REQUEST_TIMEOUT;
        let token_file = super::runtime::resolved_token_file(config, root);
        let transport: Arc<dyn OkfTransport> = if let Some(url) = &config.url {
            Arc::new(HttpTransport::at_url(url, token_file.as_deref(), timeout)?)
        } else {
            Arc::new(HttpTransport::discover(
                &db_path,
                DEFAULT_DISCOVER_TIMEOUT,
                timeout,
            )?)
        };
        Ok(Self::with_transport(repo, transport).with_db_path(db_path))
    }

    pub fn repo(&self) -> &str {
        &self.repo
    }

    pub fn transport(&self) -> &Arc<dyn OkfTransport> {
        &self.transport
    }

    /// Call an arbitrary op (the same gate the HTTP owner enforces).
    pub fn call(&self, op: &str, params: &Map<String, Value>) -> Result<Value, BridgeError> {
        self.transport
            .call(op, params)
            .map_err(|error| with_op(error, op))
    }

    /// `GET /health` through the transport.
    pub fn health(&self) -> Result<Value, BridgeError> {
        self.transport.health()
    }

    // ── Provenance ops ────────────────────────────────────────────────────

    pub fn provenance_record_commit(
        &self,
        sha: &str,
        committed_at: Option<i64>,
        message: Option<&str>,
        paths: Option<&[String]>,
    ) -> Result<RecordCommitResult, BridgeError> {
        const OP: &str = "provenance_record_commit";
        let mut params = object();
        params.insert("repo".into(), Value::String(self.repo.clone()));
        params.insert("sha".into(), Value::String(sha.to_string()));
        insert_opt_i64(&mut params, "committed_at", committed_at);
        insert_opt(&mut params, "message", message);
        if let Some(paths) = paths {
            params.insert(
                "paths".into(),
                Value::Array(paths.iter().cloned().map(Value::String).collect()),
            );
        }
        let value = self.call(OP, &params)?;
        decode(OP, value)
    }

    pub fn provenance_record_edit(
        &self,
        head: Option<&HeadSnapshot>,
        events: &[Value],
    ) -> Result<RecordEditResult, BridgeError> {
        const OP: &str = "provenance_record_edit";
        let mut params = object();
        params.insert("repo".into(), Value::String(self.repo.clone()));
        if let Some(head) = head {
            params.insert(
                "head".into(),
                serde_json::to_value(head).map_err(|error| {
                    BridgeError::new("BAD_VALUE", format!("cannot serialize head: {error}"))
                        .with_op(OP)
                })?,
            );
        }
        params.insert("events".into(), Value::Array(events.to_vec()));
        let value = self.call(OP, &params)?;
        decode(OP, value)
    }

    pub fn provenance_verify_chain(&self) -> Result<VerifyChainResult, BridgeError> {
        const OP: &str = "provenance_verify_chain";
        let mut params = object();
        params.insert("repo".into(), Value::String(self.repo.clone()));
        let value = self.call(OP, &params)?;
        decode(OP, value)
    }

    pub fn provenance_edit_history(
        &self,
        canonical_ids: Option<&[String]>,
        limit: Option<u32>,
        since: Option<i64>,
    ) -> Result<Vec<EditEventView>, BridgeError> {
        const OP: &str = "provenance_edit_history";
        let mut params = object();
        params.insert("repo".into(), Value::String(self.repo.clone()));
        if let Some(ids) = canonical_ids {
            params.insert(
                "canonical_ids".into(),
                Value::Array(ids.iter().cloned().map(Value::String).collect()),
            );
        }
        if let Some(limit) = limit {
            params.insert("limit".into(), Value::from(limit as i64));
        }
        insert_opt_i64(&mut params, "since", since);
        let value = self.call(OP, &params)?;
        decode(OP, value)
    }

    pub fn provenance_agent_blame(
        &self,
        canonical_id: &str,
    ) -> Result<AgentBlameResult, BridgeError> {
        const OP: &str = "provenance_agent_blame";
        let mut params = object();
        params.insert("repo".into(), Value::String(self.repo.clone()));
        params.insert(
            "canonical_id".into(),
            Value::String(canonical_id.to_string()),
        );
        let value = self.call(OP, &params)?;
        decode(OP, value)
    }

    // ── Annotation ops ────────────────────────────────────────────────────

    pub fn annotations_create(
        &self,
        kind: &str,
        about: &str,
        body: &str,
    ) -> Result<AnnotationCreated, BridgeError> {
        const OP: &str = "annotations_create";
        let mut params = object();
        params.insert("repo".into(), Value::String(self.repo.clone()));
        params.insert("kind".into(), Value::String(kind.to_string()));
        params.insert("about".into(), Value::String(about.to_string()));
        params.insert("body".into(), Value::String(body.to_string()));
        let value = self.call(OP, &params)?;
        decode(OP, value)
    }

    pub fn annotations_revise(
        &self,
        id: &str,
        body: &str,
    ) -> Result<AnnotationRevised, BridgeError> {
        const OP: &str = "annotations_revise";
        let mut params = object();
        params.insert("repo".into(), Value::String(self.repo.clone()));
        params.insert("id".into(), Value::String(id.to_string()));
        params.insert("body".into(), Value::String(body.to_string()));
        let value = self.call(OP, &params)?;
        decode(OP, value)
    }

    pub fn annotations_retire(&self, id: &str) -> Result<AnnotationRetired, BridgeError> {
        const OP: &str = "annotations_retire";
        let mut params = object();
        params.insert("repo".into(), Value::String(self.repo.clone()));
        params.insert("id".into(), Value::String(id.to_string()));
        let result: Value = self.call(OP, &params)?;
        let retired = result
            .get("retired")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let existed = result
            .get("existed")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let id = result
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or(id)
            .to_string();
        Ok(AnnotationRetired {
            id,
            retired,
            existed,
        })
    }

    pub fn annotations_on(
        &self,
        about: &str,
        include_retired: bool,
    ) -> Result<Vec<AnnotationRow>, BridgeError> {
        const OP: &str = "annotations_on";
        let mut params = object();
        params.insert("repo".into(), Value::String(self.repo.clone()));
        params.insert("about".into(), Value::String(about.to_string()));
        if include_retired {
            params.insert("include_retired".into(), Value::Bool(true));
        }
        let value = self.call(OP, &params)?;
        decode(OP, value)
    }

    pub fn annotations_comments_on(&self, about: &str) -> Result<Vec<AnnotationRow>, BridgeError> {
        const OP: &str = "annotations_comments_on";
        let mut params = object();
        params.insert("repo".into(), Value::String(self.repo.clone()));
        params.insert("about".into(), Value::String(about.to_string()));
        let value = self.call(OP, &params)?;
        decode(OP, value)
    }

    pub fn annotations_open_items(
        &self,
        scope: Option<&str>,
    ) -> Result<Vec<OpenItem>, BridgeError> {
        const OP: &str = "annotations_open_items";
        let mut params = object();
        params.insert("repo".into(), Value::String(self.repo.clone()));
        insert_opt(&mut params, "scope", scope);
        let value = self.call(OP, &params)?;
        decode(OP, value)
    }

    pub fn annotations_versions(&self, id: &str) -> Result<Vec<AnnotationRow>, BridgeError> {
        const OP: &str = "annotations_versions";
        let mut params = object();
        params.insert("repo".into(), Value::String(self.repo.clone()));
        params.insert("id".into(), Value::String(id.to_string()));
        let value = self.call(OP, &params)?;
        decode(OP, value)
    }

    pub fn annotations_export(&self) -> Result<ExportFile, BridgeError> {
        const OP: &str = "annotations_export";
        let mut params = object();
        params.insert("repo".into(), Value::String(self.repo.clone()));
        let value = self.call(OP, &params)?;
        decode(OP, value)
    }

    pub fn annotations_import(
        &self,
        document: &Value,
        on_conflict: &str,
    ) -> Result<ImportReport, BridgeError> {
        const OP: &str = "annotations_import";
        let mut params = object();
        params.insert("repo".into(), Value::String(self.repo.clone()));
        params.insert("document".into(), document.clone());
        params.insert("on_conflict".into(), Value::String(on_conflict.to_string()));
        let value = self.call(OP, &params)?;
        decode(OP, value)
    }

    pub fn annotations_enrich(
        &self,
        canonical_ids: &[String],
    ) -> Result<EnrichResult, BridgeError> {
        const OP: &str = "annotations_enrich";
        let mut params = object();
        params.insert("repo".into(), Value::String(self.repo.clone()));
        params.insert(
            "canonical_ids".into(),
            Value::Array(canonical_ids.iter().cloned().map(Value::String).collect()),
        );
        let value = self.call(OP, &params)?;
        decode(OP, value)
    }

    // ── Code-entity embeddings ops ────────────────────────────────────────

    pub fn code_entities_upsert_embeddings(
        &self,
        model: &str,
        preprocess_version: u32,
        precision: Option<&str>,
        items: &[EmbeddingUpsertItem],
    ) -> Result<UpsertEmbeddingsResult, BridgeError> {
        const OP: &str = "code_entities_upsert_embeddings";
        let mut params = object();
        params.insert("repo".into(), Value::String(self.repo.clone()));
        params.insert("model".into(), Value::String(model.to_string()));
        params.insert(
            "preprocess_version".into(),
            Value::from(preprocess_version as i64),
        );
        insert_opt(&mut params, "precision", precision);
        params.insert(
            "items".into(),
            serde_json::to_value(items).map_err(|error| {
                BridgeError::new("BAD_VALUE", format!("cannot serialize items: {error}"))
                    .with_op(OP)
            })?,
        );
        let value = self.call(OP, &params)?;
        decode(OP, value)
    }

    pub fn code_entities_search(
        &self,
        vector: &[f32],
        k: u32,
        model: Option<&str>,
        preprocess_version: Option<u32>,
        dimension: Option<u32>,
        precision: Option<&str>,
    ) -> Result<CodeEntitiesSearchResult, BridgeError> {
        const OP: &str = "code_entities_search";
        let mut params = object();
        params.insert("repo".into(), Value::String(self.repo.clone()));
        params.insert(
            "vector".into(),
            Value::Array(vector.iter().map(|v| Value::from(*v as f64)).collect()),
        );
        params.insert("k".into(), Value::from(k as i64));
        insert_opt(&mut params, "model", model);
        if let Some(version) = preprocess_version {
            params.insert("preprocess_version".into(), Value::from(version as i64));
        }
        if let Some(dim) = dimension {
            params.insert("dimension".into(), Value::from(dim as i64));
        }
        insert_opt(&mut params, "precision", precision);
        let value = self.call(OP, &params)?;
        decode(OP, value)
    }

    pub fn code_entities_embedding_pins(&self) -> Result<EmbeddingPins, BridgeError> {
        const OP: &str = "code_entities_embedding_pins";
        let mut params = object();
        params.insert("repo".into(), Value::String(self.repo.clone()));
        let value = self.call(OP, &params)?;
        decode(OP, value)
    }
}

/// Build a committed bridge directly from a transport (test helper).
pub fn bridge_for_tests(repo: &str, transport: Arc<dyn OkfTransport>) -> OkfBridge {
    OkfBridge::with_transport(repo, transport)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::okf::transport::StubTransport;

    #[test]
    fn all_section_5_3_ops_have_a_typed_method_and_params_shape() {
        let transport = StubTransport::new(|op, params| {
            assert_eq!(params.get("repo").and_then(Value::as_str), Some("repo-1"));
            let value = match op {
                "provenance_record_commit" => serde_json::json!({
                    "commit_key": "repo-1@abc", "closed_event_ids": []
                }),
                "provenance_record_edit" => serde_json::json!({
                    "event_ids": ["e1"], "entry_hashes": ["00".repeat(32)],
                    "closed_event_ids": [], "commit_closed": false, "head_seq": 1
                }),
                "provenance_verify_chain" => serde_json::json!({
                    "ok": true, "length": 1, "head_event_id": "e1",
                    "head_entry_hash": "00".repeat(32), "errors": []
                }),
                "provenance_edit_history" => serde_json::json!([]),
                "provenance_agent_blame" => serde_json::json!({
                    "repo": "repo-1", "canonical_id": "a.py::f", "latest": null,
                    "latest_event": null, "latest_by_file": {}, "chain": {}, "events": []
                }),
                "annotations_create" => serde_json::json!({
                    "id": "annotation:a.py::f:1", "kind": "annotation",
                    "about": "a.py::f", "n": 1, "body": "- [ ] x\n",
                    "open": 1, "repaired": false
                }),
                "annotations_revise" => serde_json::json!({
                    "id": "annotation:a.py::f:1", "version": 2,
                    "body": "- [x] x\n", "open": 0, "repaired": false, "revised": true
                }),
                "annotations_retire" => serde_json::json!({
                    "id": "annotation:a.py::f:1", "retired": true, "existed": true
                }),
                "annotations_on" | "annotations_comments_on" => serde_json::json!([{
                    "id": "annotation:a.py::f:1", "kind": "annotation",
                    "about": "a.py::f", "n": 1, "version": 1, "branch": "",
                    "body": "- [ ] x\n", "open": 1,
                    "valid_from": "2026-01-01T00:00:00.000000Z",
                    "valid_to": "9999-12-31T23:59:59.999999Z",
                    "retired": false, "current": true, "recorded_at": 1
                }]),
                "annotations_open_items" => serde_json::json!([{
                    "id": "annotation:a.py::f:1", "about": "a.py::f",
                    "n": 1, "line": 1, "text": "x"
                }]),
                "annotations_versions" => serde_json::json!([]),
                "annotations_export" => serde_json::json!({
                    "format": "coderadar.annotations.v1", "exported_at": "", "rows": []
                }),
                "annotations_import" => serde_json::json!({
                    "rows": 1, "versions": 1, "imported": 1, "skipped": [], "verified": 1
                }),
                "annotations_enrich" => serde_json::json!({"by_id": {}}),
                "code_entities_upsert_embeddings" => serde_json::json!({
                    "upserted": 1, "skipped": 0
                }),
                "code_entities_search" => serde_json::json!({"hits": []}),
                "code_entities_embedding_pins" => serde_json::json!({
                    "model": "google/embeddinggemma-2",
                    "preprocess_version": 2, "dimension": 512, "precision": "int8"
                }),
                other => panic!("unexpected op {other}"),
            };
            Ok(value)
        });
        let bridge = bridge_for_tests("repo-1", transport.clone());

        bridge
            .provenance_record_commit("abc", Some(1), Some("msg"), None)
            .unwrap();
        bridge
            .provenance_record_edit(
                Some(&HeadSnapshot {
                    sha: "abc".into(),
                    committed_at: None,
                    message: None,
                }),
                &[serde_json::json!({"event_id": "e1"})],
            )
            .unwrap();
        bridge.provenance_verify_chain().unwrap();
        bridge.provenance_edit_history(None, Some(5), None).unwrap();
        bridge.provenance_agent_blame("a.py::f").unwrap();
        bridge
            .annotations_create("annotation", "a.py::f", "- [ ] x\n")
            .unwrap();
        bridge
            .annotations_revise("annotation:a.py::f:1", "- [x] x\n")
            .unwrap();
        bridge.annotations_retire("annotation:a.py::f:1").unwrap();
        bridge.annotations_on("a.py::f", false).unwrap();
        bridge.annotations_comments_on("a.py::f").unwrap();
        bridge.annotations_open_items(Some("a.py")).unwrap();
        bridge.annotations_versions("annotation:a.py::f:1").unwrap();
        bridge.annotations_export().unwrap();
        bridge
            .annotations_import(
                &serde_json::json!({"format": "coderadar.annotations.v1", "rows": []}),
                "skip",
            )
            .unwrap();
        bridge.annotations_enrich(&["a.py::f".to_string()]).unwrap();
        bridge
            .code_entities_upsert_embeddings(
                "google/embeddinggemma-2",
                2,
                Some("int8"),
                &[EmbeddingUpsertItem {
                    canonical_id: "a.py::f".into(),
                    kind: Some("function".into()),
                    embedding_key: format!("google/embeddinggemma-2#pp2#{}", "00".repeat(32)),
                    vector: vec![0.0; 4],
                }],
            )
            .unwrap();
        bridge
            .code_entities_search(
                &[0.0; 4],
                3,
                Some("google/embeddinggemma-2"),
                Some(2),
                Some(4),
                Some("int8"),
            )
            .unwrap();
        bridge.code_entities_embedding_pins().unwrap();

        let names = transport.op_names();
        for expected in [
            "provenance_record_commit",
            "provenance_record_edit",
            "provenance_verify_chain",
            "provenance_edit_history",
            "provenance_agent_blame",
            "annotations_create",
            "annotations_revise",
            "annotations_retire",
            "annotations_on",
            "annotations_comments_on",
            "annotations_open_items",
            "annotations_versions",
            "annotations_export",
            "annotations_import",
            "annotations_enrich",
            "code_entities_upsert_embeddings",
            "code_entities_search",
            "code_entities_embedding_pins",
        ] {
            assert!(
                names.iter().any(|name| name == expected),
                "missing {expected}"
            );
        }
    }

    #[test]
    fn errors_preserve_fields_remedy_and_op() {
        let transport = StubTransport::new(|_op, _params| {
            Err(BridgeError::new("DIM_MISMATCH", "wrong width")
                .with_field("expected", Value::from(512))
                .with_remedy("use 512 dims"))
        });
        let bridge = bridge_for_tests("repo-1", transport);
        let error = bridge
            .code_entities_search(&[0.0; 4], 3, None, None, None, None)
            .unwrap_err();
        assert_eq!(error.code, "DIM_MISMATCH");
        assert_eq!(error.op.as_deref(), Some("code_entities_search"));
        assert_eq!(error.fields.get("expected"), Some(&Value::from(512)));
        assert_eq!(error.remedy.as_deref(), Some("use 512 dims"));
    }

    #[test]
    fn optional_params_are_omitted_when_absent() {
        let transport = StubTransport::new(|_op, _params| Ok(serde_json::json!({"hits": []})));
        let bridge = bridge_for_tests("repo-1", transport.clone());
        bridge
            .code_entities_search(&[1.0, 2.0], 5, None, None, None, None)
            .unwrap();
        let params = transport.last_params("code_entities_search").unwrap();
        assert_eq!(params.get("repo").and_then(Value::as_str), Some("repo-1"));
        assert_eq!(params.get("k").and_then(Value::as_i64), Some(5));
        assert!(!params.contains_key("model"));
        assert!(!params.contains_key("precision"));
    }
}

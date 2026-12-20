//! Phase 1 provenance event construction and one-call batching.
//!
//! Every mutating operation produces one or more `EditEvent`s with:
//! - UUIDv7 `event_id`s and a per-process/per-session `session_id`;
//! - `based_on` = `git:<HEAD sha>` when HEAD is known, else `event:<id>`;
//! - BLAKE3 `pre_hash`/`post_hash` using `coderadar.file.v1`;
//! - a unified diff for `diff_patch`;
//! - stale-file detection via `provenance_agent_blame`, prepending an
//!   `external_edit` event before the intended event when the current file
//!   hash disagrees with the latest active `post_hash`.
//!
//! All events produced by one logical operation are flushed synchronously in
//! one `provenance_record_edit` request.

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use serde::Serialize;
use serde_json::Value;
use uuid::Uuid;

use super::canonical::project_relative;
use super::client::{HeadSnapshot, OkfBridge, RecordEditResult};
use super::error::BridgeError;
use super::hash::{file_hash_bytes, file_hash_hex, hex_lower};
use super::runtime;
use super::transport::OkfTransport;

pub const STATUS_APPLIED: &str = "Applied";
pub const STATUS_ROLLED_BACK: &str = "RolledBack";
pub const STATUS_REJECTED_STALE: &str = "RejectedStale";
pub const STATUS_REJECTED_POLICY: &str = "RejectedPolicy";

pub const OP_REPLACE_BODY: &str = "replace_body";
pub const OP_RENAME: &str = "rename";
pub const OP_UPDATE_SIGNATURE: &str = "update_signature";
pub const OP_CREATE_ENTITY: &str = "create_entity";
pub const OP_UPDATE_FILE: &str = "update_file";
pub const OP_EXTERNAL_EDIT: &str = "external_edit";

/// Session id from `CODERADAR_SESSION_ID` or one UUIDv7 generated per process.
pub fn session_id() -> String {
    if let Ok(value) = std::env::var("CODERADAR_SESSION_ID") {
        let trimmed = value.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    static SESSION: OnceLock<String> = OnceLock::new();
    SESSION.get_or_init(|| Uuid::now_v7().to_string()).clone()
}

pub fn new_event_id() -> String {
    Uuid::now_v7().to_string()
}

/// Map CodeRadar's planner tool names to the closed OKFgraph `op_kind` set.
pub fn op_kind_for_tool(tool: &str) -> &'static str {
    match tool {
        "replace_body" | "replace_entity_body" => OP_REPLACE_BODY,
        "rename" | "rename_symbol" => OP_RENAME,
        "update_signature" => OP_UPDATE_SIGNATURE,
        "create_entity" => OP_CREATE_ENTITY,
        "update_file" => OP_UPDATE_FILE,
        "external_edit" => OP_EXTERNAL_EDIT,
        "delete_entity" => "delete_entity",
        "delete_file" => "delete_file",
        "create_file" => "create_file",
        "move_file" => "move_file",
        "format_file" => "format_file",
        _ => "other",
    }
}

/// Map the mutation engine's `DiskMutationStatus` spelling onto event status.
pub fn status_for_disk(disk_status: &str) -> &'static str {
    match disk_status {
        "Installed" => STATUS_APPLIED,
        "RejectedStale" => STATUS_REJECTED_STALE,
        "RejectedPolicy" => STATUS_REJECTED_POLICY,
        "Restored" | "DiskIncomplete" | "NotInstalled" => STATUS_ROLLED_BACK,
        _ => STATUS_ROLLED_BACK,
    }
}

/// HEAD snapshot from the existing `fs::git::head_info` helper, if the root
/// is a Git repository with a born HEAD.
pub fn head_snapshot(root: &Path) -> Option<HeadSnapshot> {
    let info = crate::fs::git::head_info(root.to_string_lossy().as_ref()).ok()?;
    info.sha.map(|sha| HeadSnapshot {
        sha,
        committed_at: None,
        message: None,
    })
}

/// `based_on` value for an operation: `git:<HEAD sha>` when available, else
/// `event:<previous_event_id>` when a prior chain event exists, else an
/// explicit `git:unborn` marker (valid `git:` shape; no commit exists yet).
pub fn based_on_value(root: &Path, previous_event_id: Option<&str>) -> String {
    if let Some(head) = head_snapshot(root) {
        return format!("git:{}", head.sha);
    }
    match previous_event_id {
        Some(id) if !id.is_empty() => format!("event:{id}"),
        _ => "git:unborn".to_string(),
    }
}

/// Unified diff for `diff_patch`. Returns an empty string when the bytes are
/// identical (or both empty).
pub fn unified_diff(file_path: &str, before: &[u8], after: &[u8]) -> String {
    if before == after {
        return String::new();
    }
    let old = String::from_utf8_lossy(before);
    let new = String::from_utf8_lossy(after);
    let diff = similar::TextDiff::from_lines(old.as_ref(), new.as_ref());
    diff.unified_diff()
        .context_radius(3)
        .header(&format!("a/{file_path}"), &format!("b/{file_path}"))
        .to_string()
}

/// One event request payload in OKFgraph's `provenance_record_edit` shape.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EventInput {
    pub event_id: String,
    pub session_id: String,
    pub based_on: String,
    pub op_kind: String,
    pub status: String,
    pub rationale: String,
    pub file_path: String,
    pub pre_hash: String,
    pub post_hash: Option<String>,
    pub diff_patch: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub targets: Vec<TargetInput>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub canonical_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub concept_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TargetInput {
    pub canonical_id: String,
    pub kind: String,
}

impl EventInput {
    pub fn to_value(&self) -> Value {
        serde_json::to_value(self).unwrap_or(Value::Null)
    }
}

/// Builder for one event; fills the UUIDv7/session id defaults.
#[derive(Debug, Clone)]
pub struct EventBuilder {
    pub event_id: String,
    pub session_id: String,
    pub based_on: String,
    pub op_kind: String,
    pub status: String,
    pub rationale: String,
    pub file_path: String,
    pub pre_hash: String,
    pub post_hash: Option<String>,
    pub diff_patch: String,
    pub targets: Vec<TargetInput>,
    pub concept_id: Option<String>,
}

impl EventBuilder {
    pub fn new(
        root: &Path,
        previous_event_id: Option<&str>,
        op_kind: &str,
        status: &str,
        file_path: &str,
        pre_hash: &str,
        post_hash: Option<&str>,
    ) -> Self {
        Self {
            event_id: new_event_id(),
            session_id: session_id(),
            based_on: based_on_value(root, previous_event_id),
            op_kind: op_kind.to_string(),
            status: status.to_string(),
            rationale: String::new(),
            file_path: file_path.to_string(),
            pre_hash: pre_hash.to_string(),
            post_hash: post_hash.map(str::to_string),
            diff_patch: String::new(),
            targets: Vec::new(),
            concept_id: None,
        }
    }

    pub fn rationale(mut self, rationale: impl Into<String>) -> Self {
        self.rationale = rationale.into();
        self
    }

    pub fn diff_patch(mut self, diff: impl Into<String>) -> Self {
        self.diff_patch = diff.into();
        self
    }

    pub fn target(mut self, canonical_id: impl Into<String>, kind: impl Into<String>) -> Self {
        let canonical_id = canonical_id.into();
        if !self.targets.iter().any(|t| t.canonical_id == canonical_id) {
            self.targets.push(TargetInput {
                canonical_id,
                kind: kind.into(),
            });
        }
        self
    }

    pub fn targets(mut self, targets: impl IntoIterator<Item = (String, String)>) -> Self {
        for (canonical_id, kind) in targets {
            if !canonical_id.is_empty() {
                self = self.target(canonical_id, kind);
            }
        }
        self
    }

    pub fn concept_id(mut self, concept_id: impl Into<String>) -> Self {
        self.concept_id = Some(concept_id.into());
        self
    }

    pub fn build(self) -> EventInput {
        let canonical_id = if self.targets.len() == 1 {
            Some(self.targets[0].canonical_id.clone())
        } else {
            None
        };
        EventInput {
            event_id: self.event_id,
            session_id: self.session_id,
            based_on: self.based_on,
            op_kind: self.op_kind,
            status: self.status,
            rationale: self.rationale,
            file_path: self.file_path,
            pre_hash: self.pre_hash,
            post_hash: self.post_hash,
            diff_patch: self.diff_patch,
            targets: self.targets,
            canonical_id,
            concept_id: self.concept_id,
        }
    }
}

/// Coalesces every event produced by one logical operation and flushes them
/// in one `provenance_record_edit` request.
pub struct ProvenanceWriter {
    bridge: OkfBridge,
    root: PathBuf,
    session_id: String,
    events: Vec<EventInput>,
}

impl ProvenanceWriter {
    pub fn new(bridge: OkfBridge, root: impl Into<PathBuf>) -> Self {
        Self {
            bridge,
            root: root.into(),
            session_id: session_id(),
            events: Vec::new(),
        }
    }

    pub fn from_transport(
        root: impl Into<PathBuf>,
        transport: std::sync::Arc<dyn OkfTransport>,
    ) -> Self {
        let root = root.into();
        let config = runtime::active_okfgraph_config();
        let repo = runtime::resolved_repo_id(&config, &root);
        Self::new(OkfBridge::with_transport(repo, transport), root)
    }

    pub fn bridge(&self) -> &OkfBridge {
        &self.bridge
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    /// Set the session id (tests or explicit per-call configuration).
    pub fn with_session_id(mut self, session_id: impl Into<String>) -> Self {
        self.session_id = session_id.into();
        self
    }

    pub fn push(&mut self, mut event: EventInput) {
        if event.session_id.is_empty() {
            event.session_id = self.session_id.clone();
        }
        self.events.push(event);
    }

    pub fn push_builder(&mut self, builder: EventBuilder) {
        let event_id = builder.event_id.clone();
        let mut event = builder.build();
        if event.event_id.is_empty() {
            event.event_id = event_id;
        }
        // The writer owns the session id for every event in its batch.
        event.session_id = self.session_id.clone();
        self.push(event);
    }

    pub fn len(&self) -> usize {
        self.events.len()
    }

    pub fn is_empty(&self) -> bool {
        self.events.is_empty()
    }

    pub fn events(&self) -> &[EventInput] {
        &self.events
    }

    /// Synchronously record the whole batch in one op call. The batch is
    /// cleared only after the server accepts it, so an error leaves the
    /// events available for inspection/retry.
    pub fn flush(&mut self) -> Result<RecordEditResult, BridgeError> {
        if self.events.is_empty() {
            return Ok(RecordEditResult {
                event_ids: Vec::new(),
                entry_hashes: Vec::new(),
                closed_event_ids: Vec::new(),
                commit_closed: false,
                head_seq: 0,
            });
        }
        let head = head_snapshot(&self.root);
        let values: Vec<Value> = self.events.iter().map(EventInput::to_value).collect();
        let result = self.bridge.provenance_record_edit(head.as_ref(), &values)?;
        self.events.clear();
        Ok(result)
    }
}

/// Outcome of recording one mutation operation.
#[derive(Debug, Clone, PartialEq)]
pub struct ProvenanceReport {
    pub event_ids: Vec<String>,
    pub entry_hashes: Vec<String>,
    pub closed_event_ids: Vec<String>,
    pub commit_closed: bool,
    pub head_seq: i64,
    pub batch_size: usize,
    pub external_edits: usize,
}

impl ProvenanceReport {
    pub fn to_json(&self) -> Value {
        serde_json::json!({
            "event_ids": self.event_ids,
            "entry_hashes": self.entry_hashes,
            "closed_event_ids": self.closed_event_ids,
            "commit_closed": self.commit_closed,
            "head_seq": self.head_seq,
            "batch_size": self.batch_size,
            "external_edits": self.external_edits,
        })
    }
}

/// Compare the current file hash with the latest active `post_hash` for each
/// target via `provenance_agent_blame`. Returns an `external_edit` event when
/// the latest active post hash disagrees with the bytes on disk now.
pub fn stale_external_event(
    bridge: &OkfBridge,
    root: &Path,
    session_id: &str,
    targets: &[(String, String)],
    file_path: &str,
    current_hash: &str,
) -> Result<Option<EventInput>, BridgeError> {
    let mut stale: Option<(String, String)> = None; // (pre_hash, based_on)
    for (canonical_id, _kind) in targets {
        let blame = bridge.provenance_agent_blame(canonical_id)?;
        let latest = blame.latest.or(blame.latest_event);
        let Some(latest) = latest else {
            continue;
        };
        let Some(post_hash) = latest.post_hash.as_deref() else {
            continue;
        };
        if post_hash.eq_ignore_ascii_case(current_hash) {
            continue;
        }
        let head_sha = head_snapshot(root).map(|h| format!("git:{}", h.sha));
        let based_on = head_sha.unwrap_or_else(|| format!("event:{}", latest.event_id));
        stale = Some((post_hash.to_string(), based_on));
        break;
    }
    let Some((pre_hash, based_on)) = stale else {
        return Ok(None);
    };
    let mut targets_input = Vec::new();
    for (canonical_id, kind) in targets {
        if canonical_id.is_empty() {
            continue;
        }
        targets_input.push(TargetInput {
            canonical_id: canonical_id.clone(),
            kind: if kind.is_empty() {
                "entity".to_string()
            } else {
                kind.clone()
            },
        });
    }
    let canonical_id = if targets_input.len() == 1 {
        Some(targets_input[0].canonical_id.clone())
    } else {
        None
    };
    Ok(Some(EventInput {
        event_id: new_event_id(),
        session_id: session_id.to_string(),
        based_on,
        op_kind: OP_EXTERNAL_EDIT.to_string(),
        status: STATUS_APPLIED.to_string(),
        rationale: "external edit detected before coderadar mutation".to_string(),
        file_path: file_path.to_string(),
        pre_hash,
        post_hash: Some(current_hash.to_string()),
        diff_patch: String::new(),
        targets: targets_input,
        canonical_id,
        concept_id: None,
    }))
}

/// Input describing one mutation outcome for provenance recording.
#[derive(Debug, Clone)]
pub struct MutationOutcome<'a> {
    pub tool: &'a str,
    /// Canonical targets (entity ids for symbol edits, file paths for file
    /// edits). Empty means the affected file paths themselves.
    pub targets: Vec<String>,
    /// File paths in the planner's id spelling (keys into the byte maps).
    pub affected_files: Vec<String>,
    /// Bytes observed before the attempt, keyed by `affected_files`.
    pub pre_bytes: BTreeMap<String, Vec<u8>>,
    /// Bytes observed after the attempt (`None` = not installed/absent).
    pub post_bytes: BTreeMap<String, Option<Vec<u8>>>,
    /// `DiskMutationStatus` spelling (`Installed`, `RejectedStale`, ...).
    pub disk_status: &'a str,
    pub rationale: Option<&'a str>,
    /// Caller-supplied provenance session id (Silk's conversation id). `None`
    /// falls back to the process/session default.
    pub session_id: Option<&'a str>,
}

/// One provenance batch whose synchronous flush failed. The events stay in
/// process memory for inspection and retry; they are never silently dropped
/// after the disk mutation already applied.
#[derive(Debug, Clone, PartialEq)]
pub struct PendingProvenanceBatch {
    pub root: PathBuf,
    pub session_id: String,
    pub events: Vec<EventInput>,
    pub error: BridgeError,
}

static PENDING_BATCHES: OnceLock<Mutex<Vec<PendingProvenanceBatch>>> = OnceLock::new();

fn pending_batches_lock() -> &'static Mutex<Vec<PendingProvenanceBatch>> {
    PENDING_BATCHES.get_or_init(|| Mutex::new(Vec::new()))
}

/// Snapshot of pending failed provenance batches in this process.
pub fn pending_batches() -> Vec<PendingProvenanceBatch> {
    pending_batches_lock()
        .lock()
        .expect("pending provenance batches lock")
        .clone()
}

/// Remove and return every pending failed provenance batch.
pub fn take_pending_batches() -> Vec<PendingProvenanceBatch> {
    std::mem::take(
        &mut *pending_batches_lock()
            .lock()
            .expect("pending provenance batches lock"),
    )
}

/// Clear pending failed provenance batches (tests/diagnostics).
pub fn clear_pending_batches() {
    pending_batches_lock()
        .lock()
        .expect("pending provenance batches lock")
        .clear();
}

fn remember_failed_batch(
    root: &Path,
    session_id: &str,
    events: Vec<EventInput>,
    error: BridgeError,
) {
    let mut queue = pending_batches_lock()
        .lock()
        .expect("pending provenance batches lock");
    queue.push(PendingProvenanceBatch {
        root: root.to_path_buf(),
        session_id: session_id.to_string(),
        events,
        error,
    });
}

/// Retry every pending failed batch once with the currently configured
/// bridge. Successful batches are removed; failed ones remain queued with
/// their latest error.
pub fn retry_pending_batches() -> Vec<Result<ProvenanceReport, BridgeError>> {
    let batches = take_pending_batches();
    let mut results = Vec::with_capacity(batches.len());
    for batch in batches {
        let outcome = (|| -> Result<ProvenanceReport, BridgeError> {
            let config = runtime::active_okfgraph_config();
            if !config.enabled {
                return Err(BridgeError::new(
                    "CONFIG_INVALID",
                    "cannot retry a provenance batch while [okfgraph] is disabled",
                ));
            }
            let root = runtime::resolve_root(Some(&batch.root));
            let resolved = runtime::resolve_config_paths(&config, &root);
            let bridge = OkfBridge::connect(&resolved, &root, None)?;
            let head = head_snapshot(&root);
            let values: Vec<Value> = batch.events.iter().map(EventInput::to_value).collect();
            let result = bridge.provenance_record_edit(head.as_ref(), &values)?;
            Ok(ProvenanceReport {
                event_ids: result.event_ids,
                entry_hashes: result.entry_hashes,
                closed_event_ids: result.closed_event_ids,
                commit_closed: result.commit_closed,
                head_seq: result.head_seq,
                batch_size: batch.events.len(),
                external_edits: batch
                    .events
                    .iter()
                    .filter(|event| event.op_kind == OP_EXTERNAL_EDIT)
                    .count(),
            })
        })();
        match outcome {
            Ok(report) => results.push(Ok(report)),
            Err(error) => {
                remember_failed_batch(&batch.root, &batch.session_id, batch.events, error.clone());
                results.push(Err(error));
            }
        }
    }
    results
}

/// Transport used only to route a connect-time failure through the normal
/// event builder so its intended event batch is still retained for retry.
struct ConnectFailureTransport {
    error: BridgeError,
}

impl OkfTransport for ConnectFailureTransport {
    fn call(
        &self,
        _op: &str,
        _params: &serde_json::Map<String, Value>,
    ) -> Result<Value, BridgeError> {
        Err(self.error.clone())
    }

    fn health(&self) -> Result<Value, BridgeError> {
        Err(self.error.clone())
    }
}

/// Record one mutation attempt. Returns `Ok(None)` when `[okfgraph]` is not
/// enabled. With `[okfgraph]` enabled, every event is flushed synchronously
/// in one `provenance_record_edit` request. A failed request keeps the
/// built event batch in [`pending_batches`] for inspection/retry.
pub fn record_mutation(
    root: &Path,
    outcome: &MutationOutcome<'_>,
) -> Result<Option<ProvenanceReport>, BridgeError> {
    let config = runtime::active_okfgraph_config();
    record_mutation_with_config(root, &config, outcome)
}

/// Record one mutation attempt using an explicit OKFgraph configuration.
pub fn record_mutation_with_config(
    root: &Path,
    config: &crate::graph::OkfgraphConfig,
    outcome: &MutationOutcome<'_>,
) -> Result<Option<ProvenanceReport>, BridgeError> {
    if !config.enabled {
        return Ok(None);
    }
    let root = runtime::resolve_root(Some(root));
    let resolved = runtime::resolve_config_paths(config, &root);
    let bridge = match OkfBridge::connect(&resolved, &root, None) {
        Ok(bridge) => bridge,
        Err(error) => {
            // Still build and retain the intended events so an unavailable
            // owner does not lose the batch. The same explicit error reaches
            // the caller and becomes a result warning field.
            let transport = Arc::new(ConnectFailureTransport {
                error: error.clone(),
            });
            let bridge =
                OkfBridge::with_transport(runtime::resolved_repo_id(config, &root), transport)
                    .with_db_path(runtime::resolved_db_path(config, &root));
            return record_mutation_with_bridge(&bridge, &root, outcome)
                .map(Some)
                .map_err(|reported| {
                    if reported.op.is_some() {
                        reported
                    } else {
                        error
                    }
                });
        }
    };
    record_mutation_with_bridge(&bridge, &root, outcome).map(Some)
}

/// Same as [`record_mutation`] with an injected bridge (tests/adapters).
pub fn record_mutation_with_bridge(
    bridge: &OkfBridge,
    root: &Path,
    outcome: &MutationOutcome<'_>,
) -> Result<ProvenanceReport, BridgeError> {
    let root = runtime::resolve_root(Some(root));
    let session = outcome
        .session_id
        .map(str::to_string)
        .unwrap_or_else(session_id);
    let status = status_for_disk(outcome.disk_status);
    let op_kind = op_kind_for_tool(outcome.tool);
    let rationale = outcome
        .rationale
        .map(str::to_string)
        .or_else(|| std::env::var("CODERADAR_RATIONALE").ok())
        .filter(|text| !text.trim().is_empty())
        .unwrap_or_else(|| outcome.tool.to_string());

    // Resolve target spelling and file paths once.
    let mut files: Vec<String> = Vec::new();
    for file in &outcome.affected_files {
        if let Ok(rel) = project_relative(&root, Path::new(file)) {
            if !files.contains(&rel) {
                files.push(rel);
            }
        } else if let Ok(rel) = super::canonical::normalize_file_path(file) {
            if !files.contains(&rel) {
                files.push(rel);
            }
        }
    }
    if files.is_empty() {
        for file in outcome.pre_bytes.keys().chain(outcome.post_bytes.keys()) {
            if let Ok(rel) = super::canonical::normalize_file_path(file) {
                if !files.contains(&rel) {
                    files.push(rel);
                }
            }
        }
    }

    // Caller targets normalized; for symbol mutations one target is used for
    // the event (and stale lookup); file mutations target the canonical file.
    let mut caller_targets: Vec<(String, String)> = Vec::new();
    for raw in &outcome.targets {
        if raw.trim().is_empty() {
            continue;
        }
        let normalized =
            super::canonical::normalize_canonical_id(raw).unwrap_or_else(|_| raw.clone());
        let kind = if normalized.contains("::") {
            "entity"
        } else {
            "file"
        };
        if !caller_targets.iter().any(|(id, _)| id == &normalized) {
            caller_targets.push((normalized, kind.to_string()));
        }
    }

    // Find the chain head for `event:` based_on values when HEAD is unborn.
    let head = head_snapshot(&root);
    let mut previous_event_id: Option<String> = if head.is_some() {
        None
    } else {
        chain_head_event_id(bridge, &caller_targets, &files)
    };

    let mut writer = ProvenanceWriter::new(bridge.clone(), &root);
    writer = writer.with_session_id(session.clone());
    let mut external_edits = 0usize;
    let mut seen_targets: HashSet<String> = HashSet::new();
    let mut lookup_error: Option<BridgeError> = None;

    for file in &files {
        let raw_matches: Vec<&String> = outcome
            .affected_files
            .iter()
            .filter(|raw| {
                super::canonical::normalize_file_path(raw)
                    .map(|rel| rel == *file)
                    .unwrap_or(false)
                    || project_relative(&root, Path::new(raw))
                        .map(|rel| rel == *file)
                        .unwrap_or(false)
            })
            .collect();
        let pre_bytes = raw_matches
            .iter()
            .find_map(|raw| outcome.pre_bytes.get(*raw))
            .cloned()
            .or_else(|| outcome.pre_bytes.get(file).cloned())
            .unwrap_or_default();
        let post_bytes_opt = raw_matches
            .iter()
            .find_map(|raw| outcome.post_bytes.get(*raw).cloned())
            .or_else(|| outcome.post_bytes.get(file).cloned());
        let pre_hash = file_hash_hex(&pre_bytes);
        let post_bytes = match post_bytes_opt {
            Some(Some(bytes)) => Some(bytes),
            Some(None) => None,
            None => std::fs::read(crate::graph::module_resolution::disk_path_for(file)).ok(),
        };

        let event_targets: Vec<(String, String)> = if caller_targets.is_empty() {
            vec![(file.clone(), "file".to_string())]
        } else {
            caller_targets.clone()
        };

        // Stale detection: only meaningful when there is a target to blame;
        // avoid duplicate lookups when the same target spans files.
        let needs_check = event_targets
            .iter()
            .any(|(id, _)| seen_targets.insert(id.clone()));
        if needs_check {
            match stale_external_event(bridge, &root, &session, &event_targets, file, &pre_hash) {
                Ok(Some(external)) => {
                    let external_id = external.event_id.clone();
                    writer.push(external);
                    external_edits += 1;
                    previous_event_id = Some(external_id);
                }
                Ok(None) => {}
                Err(error) => {
                    if lookup_error.is_none() {
                        lookup_error = Some(error);
                    }
                }
            }
        }

        let based_on = match &head {
            Some(head) => format!("git:{}", head.sha),
            None => based_on_value(&root, previous_event_id.as_deref()),
        };
        let post_hash = match status {
            STATUS_APPLIED => {
                let bytes = post_bytes.clone().unwrap_or_default();
                Some(file_hash_hex(&bytes))
            }
            _ => None,
        };
        let diff_patch = match (status, &post_bytes) {
            (STATUS_APPLIED, Some(bytes)) => unified_diff(file, &pre_bytes, bytes),
            _ => String::new(),
        };
        let mut builder = EventBuilder::new(
            &root,
            previous_event_id.as_deref(),
            op_kind,
            status,
            file,
            &pre_hash,
            post_hash.as_deref(),
        )
        .rationale(rationale.clone())
        .diff_patch(diff_patch)
        .targets(event_targets);
        builder.based_on = based_on;
        let mut event = builder.build();
        event.session_id = session.clone();
        previous_event_id = Some(event.event_id.clone());
        writer.push(event);
    }

    let batch_size = writer.len();
    if let Some(error) = lookup_error {
        remember_failed_batch(&root, &session, writer.events().to_vec(), error.clone());
        return Err(error);
    }
    let result = match writer.flush() {
        Ok(result) => result,
        Err(error) => {
            // The writer keeps its events on flush failure; retain a copy
            // in the process-wide queue before surfacing the explicit error.
            remember_failed_batch(&root, &session, writer.events().to_vec(), error.clone());
            return Err(error);
        }
    };
    Ok(ProvenanceReport {
        event_ids: result.event_ids,
        entry_hashes: result.entry_hashes,
        closed_event_ids: result.closed_event_ids,
        commit_closed: result.commit_closed,
        head_seq: result.head_seq,
        batch_size,
        external_edits,
    })
}

fn chain_head_event_id(
    bridge: &OkfBridge,
    targets: &[(String, String)],
    files: &[String],
) -> Option<String> {
    let candidates: Vec<&str> = targets
        .iter()
        .map(|(id, _)| id.as_str())
        .chain(files.iter().map(String::as_str))
        .collect();
    for candidate in candidates {
        if let Ok(blame) = bridge.provenance_agent_blame(candidate) {
            if let Some(head) = blame
                .chain
                .get("head_event_id")
                .and_then(Value::as_str)
                .filter(|id| !id.is_empty())
            {
                return Some(head.to_string());
            }
            if let Some(latest) = blame.latest.or(blame.latest_event) {
                if !latest.event_id.is_empty() {
                    return Some(latest.event_id);
                }
            }
        }
    }
    None
}

/// Record one `update_file` attempt. Reads the pre state from the supplied
/// bytes; post state from `post_bytes`/disk only when the outcome succeeded.
pub fn record_update_file(
    root: &Path,
    file_path: &str,
    pre_bytes: Vec<u8>,
    applied: bool,
) -> Result<Option<ProvenanceReport>, BridgeError> {
    let config = runtime::active_okfgraph_config();
    if !config.enabled {
        return Ok(None);
    }
    let mut pre = BTreeMap::new();
    pre.insert(file_path.to_string(), pre_bytes);
    let mut post = BTreeMap::new();
    if applied {
        let bytes = std::fs::read(crate::graph::module_resolution::disk_path_for(file_path)).ok();
        post.insert(file_path.to_string(), bytes);
    } else {
        post.insert(file_path.to_string(), None);
    }
    let outcome = MutationOutcome {
        tool: "update_file",
        targets: vec![file_path.to_string()],
        affected_files: vec![file_path.to_string()],
        pre_bytes: pre,
        post_bytes: post,
        disk_status: if applied { "Installed" } else { "Restored" },
        rationale: None,
        session_id: None,
    };
    record_mutation(root, &outcome)
}

/// Capture raw file bytes before a mutation attempt, keyed by the planner's
/// file spelling. Missing/unreadable files hash as empty bytes (new file).
pub fn capture_pre_files(files: &[String]) -> BTreeMap<String, Vec<u8>> {
    let root = crate::indexed_root();
    capture_pre_files_with_root(files, &root)
}

/// Capture raw file bytes before a mutation attempt against an explicit root.
pub fn capture_pre_files_with_root(files: &[String], root: &Path) -> BTreeMap<String, Vec<u8>> {
    files
        .iter()
        .map(|file| {
            let bytes = std::fs::read(crate::graph::module_resolution::disk_path_for_with_root(
                file, root,
            ))
            .unwrap_or_default();
            (file.clone(), bytes)
        })
        .collect()
}

/// Capture raw file bytes after a mutation attempt.
pub fn capture_post_files(files: &[String]) -> BTreeMap<String, Option<Vec<u8>>> {
    let root = crate::indexed_root();
    capture_post_files_with_root(files, &root)
}

/// Capture raw file bytes after a mutation attempt against an explicit root.
pub fn capture_post_files_with_root(
    files: &[String],
    root: &Path,
) -> BTreeMap<String, Option<Vec<u8>>> {
    files
        .iter()
        .map(|file| {
            let bytes = std::fs::read(crate::graph::module_resolution::disk_path_for_with_root(
                file, root,
            ))
            .ok();
            (file.clone(), bytes)
        })
        .collect()
}

/// Attach a provenance report to a result JSON object. With `[okfgraph]`
/// enabled, a failed recording never erases the applied mutation outcome:
/// both `provenance_warning` and `provenance_error` carry the explicit
/// failure string (and the batch remains inspectable via
/// [`pending_batches`]). With `[okfgraph]` disabled no field is added.
pub fn attach_report(
    result: &mut Value,
    outcome: Result<Option<ProvenanceReport>, BridgeError>,
) -> Result<(), String> {
    let enabled = runtime::active_okfgraph_config().enabled;
    attach_report_with_enabled(result, outcome, enabled)
}

/// Attach a provenance report using an explicit enabled flag.
pub fn attach_report_with_enabled(
    result: &mut Value,
    outcome: Result<Option<ProvenanceReport>, BridgeError>,
    enabled: bool,
) -> Result<(), String> {
    match outcome {
        Ok(None) => Ok(()),
        Ok(Some(report)) => {
            if let Some(object) = result.as_object_mut() {
                object.insert("provenance".into(), report.to_json());
            }
            Ok(())
        }
        Err(error) => {
            if enabled {
                if let Some(object) = result.as_object_mut() {
                    let text = error.to_error_string();
                    object.insert("provenance_warning".into(), Value::String(text.clone()));
                    object.insert("provenance_error".into(), Value::String(text));
                }
            }
            Ok(())
        }
    }
}

/// Hash helpers exposed for tests and adapters.
pub fn hash_hex(bytes: &[u8]) -> String {
    hex_lower(&file_hash_bytes(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::okf::transport::StubTransport;
    use serde_json::json;

    fn repo_root() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("coderadar-okf-prov-{}", Uuid::now_v7()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn event_ids_are_uuid_v7_and_session_from_env() {
        let id = new_event_id();
        let parsed = Uuid::parse_str(&id).unwrap();
        assert_eq!(parsed.get_version_num(), 7);
        assert!(!session_id().is_empty());
    }

    #[test]
    fn mutation_outcome_session_id_reaches_provenance_record_edit() {
        let root = repo_root();
        let pre = b"def f():\n    return 1\n".to_vec();
        let post = b"def f():\n    return 2\n".to_vec();
        let transport = StubTransport::new(|op, _params| match op {
            "provenance_agent_blame" => Ok(json!({
                "repo": "repo", "canonical_id": "a.py::f",
                "latest": null, "latest_event": null,
                "latest_by_file": {}, "chain": {"head_event_id": null}, "events": []
            })),
            "provenance_record_edit" => Ok(json!({
                "event_ids": ["e1"], "entry_hashes": ["00".repeat(32)],
                "closed_event_ids": [], "commit_closed": false, "head_seq": 1
            })),
            other => panic!("unexpected {other}"),
        });
        let bridge = OkfBridge::with_transport("repo", transport.clone());
        let mut pre_map = BTreeMap::new();
        pre_map.insert("a.py".into(), pre);
        let mut post_map = BTreeMap::new();
        post_map.insert("a.py".into(), Some(post));
        let outcome = MutationOutcome {
            tool: "replace_entity_body",
            targets: vec!["a.py::f".into()],
            affected_files: vec!["a.py".into()],
            pre_bytes: pre_map,
            post_bytes: post_map,
            disk_status: "Installed",
            rationale: None,
            session_id: Some("silk-conversation-42"),
        };
        record_mutation_with_bridge(&bridge, &root, &outcome).unwrap();
        let params = transport.last_params("provenance_record_edit").unwrap();
        assert_eq!(params["events"][0]["session_id"], "silk-conversation-42");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn unified_diff_has_headers_and_no_diff_for_equal() {
        assert_eq!(unified_diff("a.py", b"same\n", b"same\n"), "");
        let diff = unified_diff(
            "a.py",
            b"def a():\n    return 1\n",
            b"def a():\n    return 2\n",
        );
        assert!(diff.contains("--- a/a.py"), "{diff}");
        assert!(diff.contains("+++ b/a.py"), "{diff}");
        assert!(diff.contains("-    return 1"), "{diff}");
        assert!(diff.contains("+    return 2"), "{diff}");
    }

    #[test]
    fn writer_batches_multiple_events_into_one_record_edit_call() {
        let root = repo_root();
        let transport = StubTransport::new(|op, params| match op {
            "provenance_agent_blame" => Ok(json!({
                "repo": "repo", "canonical_id": "a.py::f",
                "latest": null, "latest_event": null,
                "latest_by_file": {}, "chain": {}, "events": []
            })),
            "provenance_record_edit" => {
                let events = params["events"].as_array().unwrap();
                Ok(json!({
                    "event_ids": events.iter().map(|e| e["event_id"].clone()).collect::<Vec<_>>(),
                    "entry_hashes": events.iter().map(|_| "00".repeat(32)).collect::<Vec<_>>(),
                    "closed_event_ids": [], "commit_closed": false, "head_seq": events.len()
                }))
            }
            other => panic!("unexpected {other}"),
        });
        let bridge = OkfBridge::with_transport("repo", transport.clone());
        let mut writer = ProvenanceWriter::new(bridge, &root).with_session_id("session-1");
        writer.push_builder(EventBuilder::new(
            &root,
            None,
            "replace_body",
            "Applied",
            "a.py",
            &"11".repeat(32),
            Some(&"22".repeat(32)),
        ));
        writer.push_builder(EventBuilder::new(
            &root,
            None,
            "replace_body",
            "Applied",
            "b.py",
            &"33".repeat(32),
            Some(&"44".repeat(32)),
        ));
        let result = writer.flush().unwrap();
        assert_eq!(result.event_ids.len(), 2);
        assert!(writer.is_empty());
        assert_eq!(transport.count("provenance_record_edit"), 1);
        let params = transport.last_params("provenance_record_edit").unwrap();
        assert_eq!(params["events"].as_array().unwrap().len(), 2);
        assert_eq!(params["events"][0]["session_id"], "session-1");
        assert_eq!(params["events"][0]["op_kind"], "replace_body");
        assert_eq!(params["events"][0]["status"], "Applied");
        assert_eq!(params["events"][1]["file_path"], "b.py");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn mutation_records_applied_with_blake3_and_diff_and_attaches_metadata() {
        let root = repo_root();
        let pre = b"def f():\n    return 1\n".to_vec();
        let post = b"def f():\n    return 2\n".to_vec();
        let pre_hash = file_hash_hex(&pre);
        let post_hash = file_hash_hex(&post);
        let transport = StubTransport::new(move |op, params| match op {
            "provenance_agent_blame" => Ok(json!({
                "repo": "repo", "canonical_id": "a.py::f",
                "latest": null, "latest_event": null,
                "latest_by_file": {}, "chain": {"head_event_id": null}, "events": []
            })),
            "provenance_record_edit" => {
                assert_eq!(params["events"][0]["pre_hash"], pre_hash);
                assert_eq!(params["events"][0]["post_hash"], post_hash);
                assert!(params["events"][0]["diff_patch"]
                    .as_str()
                    .unwrap()
                    .contains("-    return 1"));
                Ok(json!({
                    "event_ids": ["e1"], "entry_hashes": ["00".repeat(32)],
                    "closed_event_ids": [], "commit_closed": false, "head_seq": 1
                }))
            }
            other => panic!("unexpected {other}"),
        });
        let bridge = OkfBridge::with_transport("repo", transport.clone());
        let mut pre_map = BTreeMap::new();
        pre_map.insert("a.py".into(), pre);
        let mut post_map = BTreeMap::new();
        post_map.insert("a.py".into(), Some(post));
        let outcome = MutationOutcome {
            tool: "replace_entity_body",
            targets: vec!["a.py::f".into()],
            affected_files: vec!["a.py".into()],
            pre_bytes: pre_map,
            post_bytes: post_map,
            disk_status: "Installed",
            rationale: Some("update body"),
            session_id: None,
        };
        let report = record_mutation_with_bridge(&bridge, &root, &outcome).unwrap();
        assert_eq!(report.batch_size, 1);
        assert_eq!(report.external_edits, 0);
        assert_eq!(transport.count("provenance_record_edit"), 1);
        let params = transport.last_params("provenance_record_edit").unwrap();
        let event = &params["events"][0];
        assert_eq!(event["op_kind"], "replace_body");
        assert_eq!(event["status"], "Applied");
        assert_eq!(event["rationale"], "update body");
        assert_eq!(event["canonical_id"], "a.py::f");
        assert_eq!(event["file_path"], "a.py");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn stale_post_hash_prepends_external_edit_in_same_batch() {
        let root = repo_root();
        let pre = b"def f():\n    return 1\n".to_vec();
        let post = b"def f():\n    return 2\n".to_vec();
        let pre_hash = file_hash_hex(&pre);
        let stale_post = "ab".repeat(32);
        let transport = StubTransport::new(move |op, params| match op {
            "provenance_agent_blame" => Ok(json!({
                "repo": "repo", "canonical_id": "a.py::f",
                "latest": {
                    "event_id": "old-1", "post_hash": stale_post,
                    "pre_hash": "cd".repeat(32), "seq": 1
                },
                "latest_event": null,
                "latest_by_file": {}, "chain": {"head_event_id": "old-1"}, "events": []
            })),
            "provenance_record_edit" => {
                let events = params["events"].as_array().unwrap();
                assert_eq!(events.len(), 2, "{events:?}");
                assert_eq!(events[0]["op_kind"], "external_edit");
                assert_eq!(events[0]["pre_hash"], stale_post);
                assert_eq!(events[0]["post_hash"], pre_hash);
                assert_eq!(events[1]["op_kind"], "replace_body");
                assert_eq!(events[1]["pre_hash"], pre_hash);
                Ok(json!({
                    "event_ids": ["ext-1", "new-1"],
                    "entry_hashes": ["00".repeat(32), "11".repeat(32)],
                    "closed_event_ids": ["old-1"], "commit_closed": false, "head_seq": 3
                }))
            }
            other => panic!("unexpected {other}"),
        });
        let bridge = OkfBridge::with_transport("repo", transport.clone());
        let mut pre_map = BTreeMap::new();
        pre_map.insert("a.py".into(), pre);
        let mut post_map = BTreeMap::new();
        post_map.insert("a.py".into(), Some(post));
        let outcome = MutationOutcome {
            tool: "replace_entity_body",
            targets: vec!["a.py::f".into()],
            affected_files: vec!["a.py".into()],
            pre_bytes: pre_map,
            post_bytes: post_map,
            disk_status: "Installed",
            rationale: None,
            session_id: None,
        };
        let report = record_mutation_with_bridge(&bridge, &root, &outcome).unwrap();
        assert_eq!(report.batch_size, 2);
        assert_eq!(report.external_edits, 1);
        assert_eq!(transport.count("provenance_record_edit"), 1);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn rejection_statuses_carry_null_post_hash() {
        let root = repo_root();
        let transport = StubTransport::new(|op, params| match op {
            "provenance_agent_blame" => Ok(json!({
                "repo": "repo", "canonical_id": "a.py::f",
                "latest": null, "latest_event": null,
                "latest_by_file": {}, "chain": {}, "events": []
            })),
            "provenance_record_edit" => {
                let events = params["events"].as_array().unwrap();
                assert!(events[0]["post_hash"].is_null());
                Ok(json!({
                    "event_ids": ["e"], "entry_hashes": ["00".repeat(32)],
                    "closed_event_ids": [], "commit_closed": false, "head_seq": 1
                }))
            }
            other => panic!("unexpected {other}"),
        });
        let bridge = OkfBridge::with_transport("repo", transport.clone());
        for (disk_status, want) in [
            ("RejectedStale", "RejectedStale"),
            ("RejectedPolicy", "RejectedPolicy"),
            ("Restored", "RolledBack"),
        ] {
            let mut pre_map = BTreeMap::new();
            pre_map.insert("a.py".into(), b"x".to_vec());
            let outcome = MutationOutcome {
                tool: "update_signature",
                targets: vec!["a.py::f".into()],
                affected_files: vec!["a.py".into()],
                pre_bytes: pre_map,
                post_bytes: BTreeMap::new(),
                disk_status,
                rationale: None,
                session_id: None,
            };
            record_mutation_with_bridge(&bridge, &root, &outcome).unwrap();
            let params = transport.last_params("provenance_record_edit").unwrap();
            assert_eq!(params["events"][0]["status"], want);
            assert_eq!(params["events"][0]["op_kind"], "update_signature");
        }
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn unavailable_bridge_surfaces_explicit_provenance_error() {
        let root = repo_root();
        let db_path = root.join("okfgraph.db");
        let transport = StubTransport::new(move |_op, _params| {
            Err(BridgeError::unavailable(&db_path, "connection refused"))
        });
        let bridge = OkfBridge::with_transport("repo", transport);
        let outcome = MutationOutcome {
            tool: "replace_entity_body",
            targets: vec!["a.py::f".into()],
            affected_files: vec!["a.py".into()],
            pre_bytes: BTreeMap::new(),
            post_bytes: BTreeMap::new(),
            disk_status: "Installed",
            rationale: None,
            session_id: None,
        };
        let error = record_mutation_with_bridge(&bridge, &root, &outcome).unwrap_err();
        assert_eq!(error.code, "OKF_UNAVAILABLE");
        assert!(error.to_error_string().contains("okf --db-path"));
        // The failed batch is retained for inspection/retry instead of being
        // dropped with the local writer.
        let canonical = runtime::resolve_root(Some(&root));
        let pending: Vec<_> = pending_batches()
            .into_iter()
            .filter(|batch| batch.root == canonical)
            .collect();
        assert_eq!(pending.len(), 1, "{pending:?}");
        assert_eq!(pending[0].error.code, "OKF_UNAVAILABLE");
        assert!(!pending[0].events.is_empty());
        assert_eq!(pending[0].events[0].file_path, "a.py");
        clear_pending_batches();
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn writer_flush_failure_keeps_events_available() {
        let root = repo_root();
        let transport = StubTransport::new(|_op, _params| {
            Err(BridgeError::new("DB_LOCKED", "write transaction busy"))
        });
        let bridge = OkfBridge::with_transport("repo", transport);
        let mut writer = ProvenanceWriter::new(bridge, &root).with_session_id("session-1");
        writer.push_builder(EventBuilder::new(
            &root,
            None,
            "replace_body",
            "Applied",
            "a.py",
            &"11".repeat(32),
            Some(&"22".repeat(32)),
        ));
        let error = writer.flush().unwrap_err();
        assert_eq!(error.code, "DB_LOCKED");
        assert_eq!(writer.len(), 1, "failed flush must retain the batch");
        assert_eq!(writer.events()[0].file_path, "a.py");
        let _ = std::fs::remove_dir_all(root);
    }

    fn with_okfgraph_enabled<T>(run: impl FnOnce() -> T) -> T {
        struct Restore(std::sync::Arc<crate::graph::GraphConfig>);
        impl Drop for Restore {
            fn drop(&mut self) {
                *crate::ACTIVE_CONFIG.write() = self.0.clone();
            }
        }
        let previous = crate::active_config();
        let _restore = Restore(previous.clone());
        let mut enabled = (*previous).clone();
        enabled.okfgraph.enabled = true;
        enabled.okfgraph.allow_macrame_fallback = false;
        *crate::ACTIVE_CONFIG.write() = std::sync::Arc::new(enabled);
        run()
    }

    #[test]
    fn attach_report_returns_applied_outcome_with_explicit_warning_when_enabled() {
        with_okfgraph_enabled(|| {
            let mut result = json!({"disk_status": "Installed", "files_written": ["a.py"]});
            let error =
                BridgeError::new("OKF_UNAVAILABLE", "no live owner").with_remedy("start okf serve");
            attach_report(&mut result, Err(error)).unwrap();
            assert_eq!(result["disk_status"], "Installed");
            assert!(result["provenance_warning"]
                .as_str()
                .unwrap()
                .contains("OKF_UNAVAILABLE"));
            assert!(result["provenance_error"]
                .as_str()
                .unwrap()
                .contains("okf serve"));
            assert!(result.get("provenance").is_none());
        });
    }

    #[test]
    fn attach_report_keeps_legacy_no_field_when_disabled() {
        let mut result = json!({"disk_status": "Installed"});
        let error = BridgeError::new("OKF_UNAVAILABLE", "not configured");
        attach_report(&mut result, Err(error)).unwrap();
        assert_eq!(result, json!({"disk_status": "Installed"}));
    }

    #[test]
    fn disabled_config_makes_record_mutation_a_noop() {
        let root = repo_root();
        let outcome = MutationOutcome {
            tool: "replace_entity_body",
            targets: vec!["a.py::f".into()],
            affected_files: vec!["a.py".into()],
            pre_bytes: BTreeMap::new(),
            post_bytes: BTreeMap::new(),
            disk_status: "Installed",
            rationale: None,
            session_id: None,
        };
        let report = record_mutation(&root, &outcome).unwrap();
        assert!(report.is_none());
        let _ = std::fs::remove_dir_all(root);
    }
}

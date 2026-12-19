//! Annotation proxy over OKFgraph 0.19.0 ops, preserving CodeRadar's CLI,
//! MCP and Python response shapes.
//!
//! When `[okfgraph] enabled = true` the existing annotation surfaces delegate
//! to the OKFgraph owner (after a local write-boundary validation matched to
//! the legacy boundary for exact error parity). When OKFgraph is unreachable
//! the call returns `OKF_UNAVAILABLE` unless the explicit migration flag
//! `allow_macrame_fallback = true` is set, in which case writes/reads fall
//! back to the old Macrame store. `dual_read = true` compares remote reads
//! against the old Macrame store and fails closed on any mismatch.

use std::path::Path;

use serde_json::Value;

use crate::annotations as ann;
use crate::graph::OkfgraphConfig;
use crate::storage::CodeGraphStore;

use super::client::{ExportFile, ImportReport, OkfBridge};
use super::error::BridgeError;
use super::runtime;
use super::transport::OkfTransport;

/// Error surfaced by the annotation proxy. `Invalid` maps to Python
/// `ValueError` -> `InvalidRequest`; `Engine` maps to `RuntimeError` ->
/// `EngineError`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProxyError {
    Invalid(String),
    Unavailable(String),
    Engine(String),
}

impl ProxyError {
    pub fn invalid(message: impl Into<String>) -> Self {
        Self::Invalid(message.into())
    }

    pub fn engine(message: impl Into<String>) -> Self {
        Self::Engine(message.into())
    }

    pub fn from_ann(error: ann::AnnError) -> Self {
        match error {
            ann::AnnError::Store(message) => Self::Engine(format!("store error: {message}")),
            other => Self::Invalid(other.to_string()),
        }
    }

    pub fn from_bridge(error: &BridgeError) -> Self {
        if error.is_user_error() {
            Self::Invalid(error.message_text())
        } else if error.is_unavailable() {
            Self::Unavailable(
                error
                    .to_error_string()
                    .trim_start_matches("EngineError: ")
                    .to_string(),
            )
        } else {
            Self::Engine(
                error
                    .to_error_string()
                    .trim_start_matches("EngineError: ")
                    .to_string(),
            )
        }
    }

    /// Message as the Rust port/CLI surfaces expect (`InvalidRequest:` /
    /// `EngineError:` prefix).
    pub fn to_error_string(&self) -> String {
        match self {
            Self::Invalid(message) => format!("InvalidRequest: {message}"),
            Self::Unavailable(message) | Self::Engine(message) => {
                format!("EngineError: {message}")
            }
        }
    }

    pub fn message(&self) -> &str {
        match self {
            Self::Invalid(message) | Self::Unavailable(message) | Self::Engine(message) => message,
        }
    }
}

impl std::fmt::Display for ProxyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.to_error_string())
    }
}

impl std::error::Error for ProxyError {}

fn validate_about_local(about: &str) -> Result<(), ProxyError> {
    if about.trim().is_empty() || about.contains('\n') {
        return Err(ProxyError::invalid(format!(
            "cannot annotate {about:?}: about must be a non-empty concept id, never another annotation or comment (v1 is flat)"
        )));
    }
    if about.starts_with("annotation:") || about.starts_with("comment:") {
        return Err(ProxyError::invalid(format!(
            "cannot annotate {about:?}: about must be a non-empty concept id, never another annotation or comment (v1 is flat)"
        )));
    }
    Ok(())
}

fn validate_kind_local(kind: &str) -> Result<(), ProxyError> {
    if kind != ann::ANNOTATION_KIND && kind != ann::COMMENT_KIND {
        return Err(ProxyError::engine(format!(
            "store error: unknown annotation kind {kind:?}"
        )));
    }
    Ok(())
}

fn validate_id_local(id: &str) -> Result<(&str, &str, u64), ProxyError> {
    ann::split_id(id).ok_or_else(|| {
        ProxyError::invalid(format!(
            "not an annotation or comment id ({id:?}): expected annotation:{{about}}:{{n}} or comment:{{about}}:{{n}}"
        ))
    })
}

fn lint_local(kind: &str, raw_body: &str) -> Result<(), ProxyError> {
    ann::lint(kind, raw_body)
        .map(|_| ())
        .map_err(|fault| ProxyError::invalid(fault.to_string()))
}

fn row_to_note(row: &Value) -> Option<ann::Note> {
    let object = row.as_object()?;
    let text = |key: &str| object.get(key).and_then(Value::as_str).map(str::to_string);
    let id = text("id")?;
    let kind = text("kind")?;
    let about = text("about")?;
    let body = text("body").unwrap_or_default();
    let n = object.get("n").and_then(Value::as_u64).unwrap_or(0);
    let open = object
        .get("open")
        .and_then(Value::as_u64)
        .map(|value| value as usize)
        .unwrap_or_else(|| {
            body.lines()
                .filter(|l| l.trim_start().starts_with("- [ ]"))
                .count()
        });
    let valid_from = text("valid_from").unwrap_or_default();
    Some(ann::Note {
        id,
        kind,
        about,
        n,
        body,
        open,
        valid_from,
    })
}

// ── Remote (OKFgraph-only) mappings ───────────────────────────────────────

pub fn create_remote(
    bridge: &OkfBridge,
    kind: &str,
    about: &str,
    raw_body: &str,
) -> Result<ann::Created, ProxyError> {
    validate_kind_local(kind)?;
    validate_about_local(about)?;
    lint_local(kind, raw_body)?;
    let created = bridge
        .annotations_create(kind, about, raw_body)
        .map_err(|error| ProxyError::from_bridge(&error))?;
    Ok(ann::Created {
        id: created.id,
        about: created.about,
        n: created.n,
        body: created.body,
        open: created.open,
        repaired: created.repaired,
    })
}

pub fn revise_remote(
    bridge: &OkfBridge,
    id: &str,
    raw_body: &str,
) -> Result<ann::Revised, ProxyError> {
    let (kind, _, _) = validate_id_local(id)?;
    let kind = kind.to_string();
    lint_local(&kind, raw_body)?;
    let revised = bridge
        .annotations_revise(id, raw_body)
        .map_err(|error| ProxyError::from_bridge(&error))?;
    Ok(ann::Revised {
        id: revised.id,
        revised: revised.revised,
        repaired: revised.repaired,
        open: revised.open,
    })
}

pub fn retire_remote(bridge: &OkfBridge, id: &str) -> Result<bool, ProxyError> {
    validate_id_local(id)?;
    let result = bridge
        .annotations_retire(id)
        .map_err(|error| ProxyError::from_bridge(&error))?;
    if !result.existed {
        return Err(ProxyError::invalid(format!(
            "no annotation or comment row {id:?}"
        )));
    }
    Ok(result.retired)
}

fn versions_from_export(file: &ExportFile, kind: &str, about: &str) -> Vec<ann::AnnVersion> {
    let mut out: Vec<ann::AnnVersion> = Vec::new();
    for row in &file.rows {
        if row.kind != kind || row.about != about {
            continue;
        }
        let total = row.versions.len();
        for (index, version) in row.versions.iter().enumerate() {
            let last = index + 1 == total;
            out.push(ann::AnnVersion {
                id: row.id.clone(),
                n: row.n,
                body: version.body.clone(),
                open: version
                    .body
                    .lines()
                    .filter(|line| line.trim_start().starts_with("- [ ]"))
                    .count(),
                valid_from: version.valid_from.clone(),
                valid_to: version.valid_to.clone(),
                retired: version.retired,
                current: last && !version.retired,
                via_rename: None,
            });
        }
    }
    out.sort_by(|a, b| b.valid_from.cmp(&a.valid_from));
    out
}

pub fn versions_for_chain_remote(
    bridge: &OkfBridge,
    kind: &str,
    about: &str,
) -> Result<Vec<ann::AnnVersion>, ProxyError> {
    if kind != ann::ANNOTATION_KIND && kind != ann::COMMENT_KIND {
        return Err(ProxyError::engine(format!(
            "store error: unknown annotation kind {kind:?}"
        )));
    }
    validate_about_local(about)?;
    let file = bridge
        .annotations_export()
        .map_err(|error| ProxyError::from_bridge(&error))?;
    Ok(versions_from_export(&file, kind, about))
}

pub fn history_remote(bridge: &OkfBridge, id: &str) -> Result<Vec<ann::AnnVersion>, ProxyError> {
    let (kind, _, _) = validate_id_local(id)?;
    let kind = kind.to_string();
    let rows = bridge
        .annotations_versions(id)
        .map_err(|error| ProxyError::from_bridge(&error))?;
    let mut versions: Vec<ann::AnnVersion> = rows
        .into_iter()
        .map(|row| ann::AnnVersion {
            id: row.id,
            n: row.n,
            open: if kind == ann::ANNOTATION_KIND {
                row.open
            } else {
                0
            },
            body: row.body,
            valid_from: row.valid_from,
            valid_to: row.valid_to,
            retired: row.retired,
            current: row.current,
            via_rename: None,
        })
        .collect();
    // OKFgraph returns the chain oldest-first; CodeRadar's history contract is
    // newest-first.
    versions.reverse();
    Ok(versions)
}

pub fn open_items_remote(
    bridge: &OkfBridge,
    scope: Option<&str>,
) -> Result<Vec<ann::OpenItem>, ProxyError> {
    let rows = bridge
        .annotations_open_items(scope)
        .map_err(|error| ProxyError::from_bridge(&error))?;
    Ok(rows
        .into_iter()
        .map(|row| ann::OpenItem {
            id: row.id,
            about: row.about,
            n: row.n,
            line: row.line,
            text: row.text,
        })
        .collect())
}

pub fn notes_for_remote(
    bridge: &OkfBridge,
    abouts: &[String],
) -> Result<Vec<ann::Note>, ProxyError> {
    if abouts.is_empty() {
        return Ok(Vec::new());
    }
    let wanted: std::collections::HashSet<&str> = abouts.iter().map(String::as_str).collect();
    let enriched = bridge
        .annotations_enrich(abouts)
        .map_err(|error| ProxyError::from_bridge(&error))?;
    let mut notes = Vec::new();
    for (about, bucket) in &enriched.by_id {
        if !wanted.contains(about.as_str()) {
            continue;
        }
        for row in bucket.annotations.iter().chain(bucket.comments.iter()) {
            if let Some(note) = row_to_note(row) {
                if wanted.contains(note.about.as_str()) {
                    notes.push(note);
                }
            }
        }
    }
    notes.sort_by(|a, b| {
        a.about
            .cmp(&b.about)
            .then(b.valid_from.cmp(&a.valid_from))
            .then(b.n.cmp(&a.n))
    });
    Ok(notes)
}

pub fn export_remote(bridge: &OkfBridge) -> Result<ann::ExportFile, ProxyError> {
    let file = bridge
        .annotations_export()
        .map_err(|error| ProxyError::from_bridge(&error))?;
    Ok(ann::ExportFile {
        format: file.format,
        exported_at: file.exported_at,
        rows: file
            .rows
            .into_iter()
            .map(|row| ann::ExportedRow {
                id: row.id,
                kind: row.kind,
                about: row.about,
                n: row.n,
                branch: row.branch,
                versions: row
                    .versions
                    .into_iter()
                    .map(|version| ann::ExportedVersion {
                        body: version.body,
                        valid_from: version.valid_from,
                        valid_to: version.valid_to,
                        retired: version.retired,
                    })
                    .collect(),
            })
            .collect(),
    })
}

fn parse_export_document(payload: &str) -> Result<ann::ExportFile, ProxyError> {
    let file: ann::ExportFile = serde_json::from_str(payload).map_err(|error| {
        ProxyError::invalid(format!(
            "annotation export refused: the payload is not an annotation export ({error})"
        ))
    })?;
    if file.format != ann::EXPORT_FORMAT {
        return Err(ProxyError::invalid(format!(
            "annotation export refused: export format {:?} is not {:?}: refusing a document whose shape this reader was not written for",
            file.format, ann::EXPORT_FORMAT
        )));
    }
    let mut seen = std::collections::HashSet::new();
    for row in &file.rows {
        if !seen.insert(row.id.as_str()) {
            return Err(ProxyError::invalid(format!(
                "annotation export refused: row {:?} appears twice in the export",
                row.id
            )));
        }
    }
    Ok(file)
}

pub fn import_remote(
    bridge: &OkfBridge,
    payload: &str,
    on_conflict: &str,
) -> Result<ann::ImportReport, ProxyError> {
    if on_conflict != "error" && on_conflict != "skip" && on_conflict != "replace" {
        return Err(ProxyError::invalid(format!(
            "annotation export refused: unknown on_conflict {on_conflict:?}: expected \"error\", \"skip\", or \"replace\""
        )));
    }
    let file = parse_export_document(payload)?;
    let server_conflict = if on_conflict == "replace" {
        "replace"
    } else {
        "skip"
    };
    if on_conflict == "error" {
        let existing = bridge
            .annotations_export()
            .map_err(|error| ProxyError::from_bridge(&error))?;
        let existing_ids: std::collections::HashSet<&str> =
            existing.rows.iter().map(|row| row.id.as_str()).collect();
        let conflicts: Vec<String> = file
            .rows
            .iter()
            .filter(|row| existing_ids.contains(row.id.as_str()))
            .map(|row| row.id.clone())
            .collect();
        if !conflicts.is_empty() {
            let named: Vec<String> = conflicts.iter().take(5).cloned().collect();
            return Err(ProxyError::invalid(format!(
                "annotation export refused: {} id(s) already exist in the store ({}); a rebuild imports into a fresh store, and a merge passes on_conflict=\"skip\"",
                conflicts.len(),
                named.join(", ")
            )));
        }
    }
    let document: Value = serde_json::from_str(payload).map_err(|error| {
        ProxyError::invalid(format!(
            "annotation export refused: the payload is not an annotation export ({error})"
        ))
    })?;
    let report: ImportReport = bridge
        .annotations_import(&document, server_conflict)
        .map_err(|error| ProxyError::from_bridge(&error))?;
    Ok(ann::ImportReport {
        rows: report.rows,
        versions: report.versions,
        imported: report.imported,
        skipped: report.skipped,
        verified: report.verified,
    })
}

// ── Active configuration plumbing ─────────────────────────────────────────

fn magic_config() -> OkfgraphConfig {
    runtime::active_okfgraph_config()
}

fn active_bridge() -> Result<Option<OkfBridge>, BridgeError> {
    let config = magic_config();
    if !config.enabled {
        return Ok(None);
    }
    let root = runtime::resolve_root(None);
    let resolved = runtime::resolve_config_paths(&config, &root);
    Ok(Some(OkfBridge::connect(&resolved, &root, None)?))
}

fn compare_dual<T: serde::Serialize>(what: &str, remote: &T, local: &T) -> Result<(), ProxyError> {
    let remote_value = serde_json::to_value(remote)
        .map_err(|error| ProxyError::engine(format!("dual-read encode failed: {error}")))?;
    let local_value = serde_json::to_value(local)
        .map_err(|error| ProxyError::engine(format!("dual-read encode failed: {error}")))?;
    if remote_value != local_value {
        return Err(ProxyError::engine(format!(
            "dual-read mismatch for {what}: okfgraph={remote_value} macrame={local_value}"
        )));
    }
    Ok(())
}

fn remote_or_legacy<T, F, L>(store: &CodeGraphStore, remote: F, legacy: L) -> Result<T, ProxyError>
where
    F: FnOnce(&OkfBridge) -> Result<T, ProxyError>,
    L: FnOnce(&CodeGraphStore) -> Result<T, ann::AnnError>,
{
    let config = magic_config();
    if !config.enabled {
        return legacy(store).map_err(ProxyError::from_ann);
    }
    match active_bridge() {
        Ok(Some(bridge)) => match remote(&bridge) {
            Ok(value) => Ok(value),
            Err(ProxyError::Unavailable(_)) if config.allow_macrame_fallback => {
                legacy(store).map_err(ProxyError::from_ann)
            }
            Err(error) => Err(error),
        },
        Ok(None) => legacy(store).map_err(ProxyError::from_ann),
        Err(error) => {
            if error.is_unavailable() && config.allow_macrame_fallback {
                legacy(store).map_err(ProxyError::from_ann)
            } else {
                Err(ProxyError::from_bridge(&error))
            }
        }
    }
}

pub fn create(
    store: &CodeGraphStore,
    kind: &str,
    about: &str,
    raw_body: &str,
) -> Result<ann::Created, ProxyError> {
    remote_or_legacy(
        store,
        |bridge| create_remote(bridge, kind, about, raw_body),
        |store| ann::create(store, kind, about, raw_body),
    )
}

pub fn revise(
    store: &CodeGraphStore,
    id: &str,
    raw_body: &str,
) -> Result<ann::Revised, ProxyError> {
    remote_or_legacy(
        store,
        |bridge| revise_remote(bridge, id, raw_body),
        |store| ann::revise(store, id, raw_body),
    )
}

pub fn retire(store: &CodeGraphStore, id: &str) -> Result<bool, ProxyError> {
    remote_or_legacy(
        store,
        |bridge| retire_remote(bridge, id),
        |store| ann::retire(store, id),
    )
}

pub fn versions_for_chain(
    store: &CodeGraphStore,
    kind: &str,
    about: &str,
) -> Result<Vec<ann::AnnVersion>, ProxyError> {
    let config = magic_config();
    let result = remote_or_legacy(
        store,
        |bridge| versions_for_chain_remote(bridge, kind, about),
        |store| ann::versions_for_chain(store, kind, about),
    )?;
    if config.enabled && config.dual_read {
        let local = ann::versions_for_chain(store, kind, about).map_err(ProxyError::from_ann)?;
        compare_dual("versions_for_chain", &result, &local)?;
    }
    Ok(result)
}

pub fn history(store: &CodeGraphStore, id: &str) -> Result<Vec<ann::AnnVersion>, ProxyError> {
    let config = magic_config();
    let result = remote_or_legacy(
        store,
        |bridge| history_remote(bridge, id),
        |store| ann::history(store, id),
    )?;
    if config.enabled && config.dual_read {
        let local = ann::history(store, id).map_err(ProxyError::from_ann)?;
        compare_dual("history", &result, &local)?;
    }
    Ok(result)
}

pub fn open_items(
    store: &CodeGraphStore,
    scope: Option<&str>,
) -> Result<Vec<ann::OpenItem>, ProxyError> {
    let config = magic_config();
    let result = remote_or_legacy(
        store,
        |bridge| open_items_remote(bridge, scope),
        |store| ann::open_items(store, scope),
    )?;
    if config.enabled && config.dual_read {
        let local = ann::open_items(store, scope).map_err(ProxyError::from_ann)?;
        compare_dual("open_items", &result, &local)?;
    }
    Ok(result)
}

pub fn notes_for(store: &CodeGraphStore, abouts: &[String]) -> Result<Vec<ann::Note>, ProxyError> {
    let config = magic_config();
    let result = remote_or_legacy(
        store,
        |bridge| notes_for_remote(bridge, abouts),
        |store| ann::notes_for(store, abouts),
    )?;
    if config.enabled && config.dual_read {
        let local = ann::notes_for(store, abouts).map_err(ProxyError::from_ann)?;
        compare_dual("notes_for", &result, &local)?;
    }
    Ok(result)
}

pub fn export_all(store: &CodeGraphStore) -> Result<ann::ExportFile, ProxyError> {
    let config = magic_config();
    let result = remote_or_legacy(store, export_remote, ann::export_all)?;
    if config.enabled && config.dual_read {
        let local = ann::export_all(store).map_err(ProxyError::from_ann)?;
        compare_dual("export_all", &result, &local)?;
    }
    Ok(result)
}

pub fn import_all(
    store: &CodeGraphStore,
    payload: &str,
    on_conflict: &str,
) -> Result<ann::ImportReport, ProxyError> {
    remote_or_legacy(
        store,
        |bridge| import_remote(bridge, payload, on_conflict),
        |store| ann::import_all(store, payload, on_conflict),
    )
}

// ── Migration helper ──────────────────────────────────────────────────────

/// Result of the one-time Macrame -> OKFgraph annotation migration.
#[derive(Debug, Clone, PartialEq)]
pub struct MigrationReport {
    pub rows: usize,
    pub versions: usize,
    pub imported: usize,
    pub skipped: Vec<String>,
    pub verified: usize,
    pub exported: usize,
    pub verified_bodies: usize,
    pub backup: Option<std::path::PathBuf>,
    pub okfgraph_db: std::path::PathBuf,
    pub repo_id: String,
}

impl MigrationReport {
    pub fn to_json(&self) -> Value {
        serde_json::json!({
            "rows": self.rows,
            "versions": self.versions,
            "imported": self.imported,
            "skipped": self.skipped,
            "verified": self.verified,
            "exported": self.exported,
            "verified_bodies": self.verified_bodies,
            "backup": self.backup.as_ref().map(|p| p.to_string_lossy().into_owned()),
            "okfgraph_db": self.okfgraph_db.to_string_lossy(),
            "repo_id": self.repo_id,
        })
    }
}

/// Timestamp suffix safe for file names (`YYYYMMDDTHHMMSSffffffZ`).
fn backup_stamp() -> String {
    let now = crate::storage::now_iso8601();
    now.chars()
        .filter(|ch| ch.is_ascii_alphanumeric())
        .collect()
}

/// Move the old Macrame store aside to `<name>.pre-okf-<UTC>`, retaining it as
/// a backup (never deleting it). Returns the backup path, or `None` when the
/// source path did not exist.
pub fn backup_old_store(old_store: &Path) -> Result<Option<std::path::PathBuf>, String> {
    if !old_store.exists() {
        return Ok(None);
    }
    let name = old_store
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("coderadar.db");
    let stamp = backup_stamp();
    let mut backup = old_store.with_file_name(format!("{name}.pre-okf-{stamp}"));
    let mut suffix = 1u32;
    while backup.exists() {
        suffix += 1;
        backup = old_store.with_file_name(format!("{name}.pre-okf-{stamp}-{suffix}"));
    }
    std::fs::rename(old_store, &backup)
        .map_err(|error| format!("cannot move {} aside: {error}", old_store.display()))?;
    // Move sidecars the same way if present so the old store stays usable as
    // a backup.
    for sidecar in ["-wal", "-shm"] {
        let side = old_store.with_file_name(format!("{name}{sidecar}"));
        if side.exists() {
            let target = backup.with_file_name(format!(
                "{}{sidecar}",
                backup
                    .file_name()
                    .and_then(|value| value.to_str())
                    .unwrap_or("coderadar.db")
            ));
            let _ = std::fs::rename(side, target);
        }
    }
    Ok(Some(backup))
}

/// One-time migration: export the old Macrame store's `coderadar.annotations.v1`
/// document, import it into OKFgraph, verify read-back counts/bodies, and
/// retain the old store as `<name>.pre-okf-<UTC>`.
///
/// `on_conflict` is `"skip"` (default for repeat runs) or `"replace"`.
pub fn migrate_annotations(
    old_store: &Path,
    bridge: &OkfBridge,
    on_conflict: &str,
) -> Result<MigrationReport, String> {
    let old_opened =
        CodeGraphStore::open(old_store.to_string_lossy().as_ref()).map_err(|error| {
            format!(
                "EngineError: cannot open old store {}: {error:?}",
                old_store.display()
            )
        })?;
    let document = ann::export_all(&old_opened)
        .map_err(|error| format!("EngineError: export of old store failed: {error}"))?;
    drop(old_opened);
    // Release the process-wide handle so the move aside below works on
    // Windows as well as POSIX (the engine keeps the file open for the life
    // of the registry entry otherwise).
    crate::storage::forget_store(old_store);
    let exported = document.rows.len();
    let import_error = |error: ProxyError| -> String {
        format!(
            "EngineError: annotation migration failed: {}",
            error.message()
        )
    };
    if on_conflict == "error" {
        return Err("InvalidRequest: migration uses on_conflict 'skip' or 'replace'".to_string());
    }
    let payload = serde_json::to_string(&document)
        .map_err(|error| format!("EngineError: serialize export: {error}"))?;
    let report = import_remote(bridge, &payload, on_conflict).map_err(import_error)?;

    // Read back from OKFgraph and verify counts and every imported body
    // against the source export document.
    let readback = export_remote(bridge).map_err(import_error)?;
    let skipped: std::collections::HashSet<&str> =
        report.skipped.iter().map(String::as_str).collect();
    let mut verified_bodies = 0usize;
    for row in &document.rows {
        if skipped.contains(row.id.as_str()) {
            continue;
        }
        let got = readback
            .rows
            .iter()
            .find(|candidate| candidate.id == row.id)
            .ok_or_else(|| {
                format!(
                    "EngineError: annotation migration read-back missing row {:?}",
                    row.id
                )
            })?;
        if got.versions.len() != row.versions.len() {
            return Err(format!(
                "EngineError: annotation migration read-back row {:?} has {} version(s), expected {}",
                row.id,
                got.versions.len(),
                row.versions.len()
            ));
        }
        for (index, (want, have)) in row.versions.iter().zip(got.versions.iter()).enumerate() {
            if want.body != have.body {
                return Err(format!(
                    "EngineError: annotation migration read-back body mismatch for row {:?} version {}",
                    row.id,
                    index + 1
                ));
            }
            if want.valid_from != have.valid_from
                || want.valid_to != have.valid_to
                || want.retired != have.retired
            {
                return Err(format!(
                    "EngineError: annotation migration read-back interval/retired mismatch for row {:?} version {}",
                    row.id,
                    index + 1
                ));
            }
        }
        if got.kind != row.kind
            || got.about != row.about
            || got.n != row.n
            || got.branch != row.branch
        {
            return Err(format!(
                "EngineError: annotation migration read-back identity mismatch for row {:?}",
                row.id
            ));
        }
        verified_bodies += 1;
    }
    if skipped.is_empty() && report.verified != report.imported {
        return Err(format!(
            "EngineError: annotation migration verified {} row(s), imported {}",
            report.verified, report.imported
        ));
    }
    let backup = backup_old_store(old_store)?;
    Ok(MigrationReport {
        rows: report.rows,
        versions: report.versions,
        imported: report.imported,
        skipped: report.skipped,
        verified: report.verified,
        exported,
        verified_bodies,
        backup,
        okfgraph_db: bridge.db_path().map(Path::to_path_buf).unwrap_or_default(),
        repo_id: bridge.repo().to_string(),
    })
}

/// Build a bridge directly from an explicit OKFgraph DB/URL for the migrate
/// CLI command, independent of `.coderadar.toml`.
pub fn bridge_for_migration(
    root: &Path,
    db_path: &Path,
    url: Option<&str>,
    token_file: Option<&Path>,
    repo_id: Option<&str>,
) -> Result<OkfBridge, BridgeError> {
    let mut config = runtime::active_okfgraph_config();
    config.enabled = true;
    config.db_path = db_path.to_string_lossy().into_owned();
    config.url = url.map(str::to_string);
    config.token_file = token_file.map(|p| p.to_string_lossy().into_owned());
    if let Some(repo_id) = repo_id {
        config.repo_id = repo_id.to_string();
    }
    config.token_file =
        runtime::resolved_token_file(&config, root).map(|path| path.to_string_lossy().into_owned());
    let repo = runtime::resolved_repo_id(&config, root);
    let db_path = runtime::resolved_db_path(&config, root);
    let transport = bridge_transport_for(&config, root)?;
    Ok(OkfBridge::with_transport(repo, transport).with_db_path(db_path))
}

fn bridge_transport_for(
    config: &OkfgraphConfig,
    root: &Path,
) -> Result<std::sync::Arc<dyn OkfTransport>, BridgeError> {
    if let Some(url) = &config.url {
        let token_file = config.token_file.as_deref().map(Path::new);
        return Ok(std::sync::Arc::new(
            super::transport::HttpTransport::at_url(
                url,
                token_file,
                super::transport::DEFAULT_REQUEST_TIMEOUT,
            )?,
        ));
    }
    let db_path = runtime::resolved_db_path(config, root);
    Ok(std::sync::Arc::new(
        super::transport::HttpTransport::discover(
            &db_path,
            super::transport::DEFAULT_DISCOVER_TIMEOUT,
            super::transport::DEFAULT_REQUEST_TIMEOUT,
        )?,
    ))
}

/// For tests: a bridge over a stub transport with an explicit repo id.
pub fn bridge_with_stub(repo: &str, transport: std::sync::Arc<dyn OkfTransport>) -> OkfBridge {
    OkfBridge::with_transport(repo, transport)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::okf::transport::StubTransport;
    use serde_json::json;
    use std::sync::Arc;

    fn stub_bridge<F>(handler: F) -> (OkfBridge, Arc<StubTransport>)
    where
        F: Fn(&str, &serde_json::Map<String, Value>) -> Result<Value, BridgeError>
            + Send
            + Sync
            + 'static,
    {
        let transport = StubTransport::new(handler);
        let bridge = bridge_with_stub("repo-1", transport.clone());
        (bridge, transport)
    }

    #[test]
    fn create_maps_remote_shape_and_sends_params() {
        let (bridge, transport) = stub_bridge(|op, params| {
            assert_eq!(op, "annotations_create");
            assert_eq!(params["repo"], "repo-1");
            assert_eq!(params["kind"], "annotation");
            assert_eq!(params["about"], "a.py::f");
            assert_eq!(params["body"], "* sloppy\n+spacing\n");
            Ok(json!({
                "id": "annotation:a.py::f:1",
                "kind": "annotation",
                "about": "a.py::f",
                "n": 1,
                "body": "- sloppy\n- spacing\n",
                "open": 0,
                "repaired": true
            }))
        });
        let created = create_remote(
            &bridge,
            ann::ANNOTATION_KIND,
            "a.py::f",
            "* sloppy\n+spacing\n",
        )
        .unwrap();
        assert_eq!(created.id, "annotation:a.py::f:1");
        assert_eq!(created.about, "a.py::f");
        assert_eq!(created.n, 1);
        assert_eq!(created.body, "- sloppy\n- spacing\n");
        assert!(created.repaired);
        assert_eq!(transport.count("annotations_create"), 1);
    }

    #[test]
    fn local_boundary_errors_keep_legacy_messages_before_rpc() {
        let (bridge, transport) = stub_bridge(|_op, _params| Ok(Value::Null));
        let err = create_remote(
            &bridge,
            ann::ANNOTATION_KIND,
            "annotation:a.py::f:1",
            "- x\n",
        )
        .unwrap_err();
        assert!(matches!(err, ProxyError::Invalid(_)));
        assert!(err.message().contains("never another"), "{}", err.message());
        assert_eq!(transport.op_names().len(), 0);

        let err =
            create_remote(&bridge, ann::ANNOTATION_KIND, "a.py::f", "- ok\n\nprose\n").unwrap_err();
        assert!(err.message().contains("line 3"), "{}", err.message());
        assert_eq!(transport.op_names().len(), 0);

        let err = revise_remote(&bridge, "bogus", "- x\n").unwrap_err();
        assert!(err.message().contains("not an annotation or comment id"));
        assert_eq!(transport.op_names().len(), 0);
    }

    #[test]
    fn versions_for_chain_maps_export_rows_newest_first() {
        let (bridge, _transport) = stub_bridge(|op, params| {
            assert_eq!(op, "annotations_export");
            assert_eq!(params["repo"], "repo-1");
            Ok(json!({
                "format": "coderadar.annotations.v1",
                "exported_at": "2026-02-04T00:00:00.000000Z",
                "rows": [
                    {
                        "id": "annotation:a.py::f:1", "kind": "annotation",
                        "about": "a.py::f", "n": 1, "branch": "main",
                        "versions": [
                            {"body": "- [ ] one\n", "valid_from": "2026-02-01T10:00:00.000000Z", "valid_to": "2026-02-02T10:00:00.000000Z", "retired": false},
                            {"body": "- [x] one\n", "valid_from": "2026-02-02T10:00:00.000000Z", "valid_to": "9999-12-31T23:59:59.999999Z", "retired": false}
                        ]
                    },
                    {
                        "id": "annotation:a.py::f:2", "kind": "annotation",
                        "about": "a.py::f", "n": 2, "branch": "main",
                        "versions": [
                            {"body": "- [ ] retire\n", "valid_from": "2026-02-03T10:00:00.000000Z", "valid_to": "2026-02-03T10:01:00.000000Z", "retired": true}
                        ]
                    },
                    {
                        "id": "comment:a.py::f:1", "kind": "comment",
                        "about": "a.py::f", "n": 1, "branch": "main",
                        "versions": [
                            {"body": "why\n", "valid_from": "2026-02-04T10:00:00.000000Z", "valid_to": "9999-12-31T23:59:59.999999Z", "retired": false}
                        ]
                    }
                ]
            }))
        });
        let versions = versions_for_chain_remote(&bridge, ann::ANNOTATION_KIND, "a.py::f").unwrap();
        assert_eq!(versions.len(), 3);
        assert_eq!(versions[0].id, "annotation:a.py::f:2");
        assert!(versions[0].retired);
        assert!(!versions[0].current);
        assert_eq!(versions[1].id, "annotation:a.py::f:1");
        assert_eq!(versions[1].open, 0);
        assert!(versions[1].current);
        assert_eq!(versions[2].body, "- [ ] one\n");
        assert_eq!(versions[2].open, 1);
        assert!(!versions[2].current);
    }

    #[test]
    fn history_reverses_chain_newest_first() {
        let (bridge, _transport) = stub_bridge(|op, params| {
            assert_eq!(op, "annotations_versions");
            assert_eq!(params["id"], "annotation:a.py::f:1");
            Ok(json!([
                {"id":"annotation:a.py::f:1","kind":"annotation","about":"a.py::f","n":1,"version":1,"branch":"","body":"- [ ] one\n","open":1,"valid_from":"2026-02-01T10:00:00.000000Z","valid_to":"2026-02-02T10:00:00.000000Z","retired":false,"current":false,"recorded_at":1},
                {"id":"annotation:a.py::f:1","kind":"annotation","about":"a.py::f","n":1,"version":2,"branch":"","body":"- [x] one\n","open":0,"valid_from":"2026-02-02T10:00:00.000000Z","valid_to":"9999-12-31T23:59:59.999999Z","retired":false,"current":true,"recorded_at":2}
            ]))
        });
        let chain = history_remote(&bridge, "annotation:a.py::f:1").unwrap();
        assert_eq!(chain.len(), 2);
        assert_eq!(chain[0].valid_from, "2026-02-02T10:00:00.000000Z");
        assert!(chain[0].current);
        assert_eq!(chain[0].open, 0);
        assert_eq!(chain[1].valid_from, "2026-02-01T10:00:00.000000Z");
        assert!(!chain[1].current);
    }

    #[test]
    fn open_items_and_enrichment_map_shapes() {
        let (bridge, _transport) = stub_bridge(|op, params| match op {
            "annotations_open_items" => {
                assert_eq!(params["scope"], "a.py");
                Ok(json!([
                    {"id":"annotation:a.py::f:1","about":"a.py::f","n":1,"line":1,"text":"one"}
                ]))
            }
            "annotations_enrich" => {
                let ids = params["canonical_ids"].as_array().unwrap();
                assert_eq!(ids.len(), 2);
                Ok(json!({"by_id": {
                    "a.py::f": {
                        "annotations": [{"id":"annotation:a.py::f:1","kind":"annotation","about":"a.py::f","n":1,"body":"- [ ] one\n","open":1,"valid_from":"2026-02-01T10:00:00.000000Z"}],
                        "comments": [],
                        "open_items": [{"id":"annotation:a.py::f:1","about":"a.py::f","n":1,"line":1,"text":"one"}],
                        "recent_edits": []
                    }
                }}))
            }
            other => panic!("unexpected {other}"),
        });
        let items = open_items_remote(&bridge, Some("a.py")).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].text, "one");
        let notes =
            notes_for_remote(&bridge, &["a.py::f".to_string(), "a.py::g".to_string()]).unwrap();
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].id, "annotation:a.py::f:1");
        assert_eq!(notes[0].open, 1);
    }

    #[test]
    fn import_error_mode_prechecks_conflicts_and_maps_report() {
        let (bridge, transport) = stub_bridge(|op, params| match op {
            "annotations_export" => Ok(json!({
                "format": "coderadar.annotations.v1", "exported_at": "",
                "rows": [{"id":"annotation:a.py::f:1","kind":"annotation","about":"a.py::f","n":1,"branch":"","versions":[{"body":"- x\n","valid_from":"2026-01-01T00:00:00.000000Z","valid_to":"9999-12-31T23:59:59.999999Z","retired":false}]}]
            })),
            "annotations_import" => {
                assert_eq!(params["on_conflict"], "skip");
                Ok(json!({"rows":1,"versions":1,"imported":1,"skipped":[],"verified":1}))
            }
            other => panic!("unexpected {other}"),
        });
        let payload = r#"{"format":"coderadar.annotations.v1","exported_at":"","rows":[]}"#;
        let report = import_remote(&bridge, payload, "skip").unwrap();
        assert_eq!(report.imported, 1);
        assert_eq!(transport.count("annotations_import"), 1);
        let conflict_error = import_remote(
            &bridge,
            r#"{"format":"coderadar.annotations.v1","exported_at":"","rows":[{"id":"annotation:a.py::f:1","kind":"annotation","about":"a.py::f","n":1,"branch":"","versions":[{"body":"- x\n","valid_from":"2026-01-01T00:00:00.000000Z","valid_to":"9999-12-31T23:59:59.999999Z","retired":false}]}]}"#,
            "error",
        )
        .unwrap_err();
        assert!(
            conflict_error.message().contains("already exist"),
            "{}",
            conflict_error.message()
        );
        assert_eq!(transport.count("annotations_import"), 1);
    }

    #[test]
    fn import_replace_mode_is_forwarded_to_server() {
        let (bridge, transport) = stub_bridge(|op, params| match op {
            "annotations_import" => {
                assert_eq!(params["on_conflict"], "replace");
                Ok(json!({"rows":0,"versions":0,"imported":0,"skipped":[],"verified":0}))
            }
            other => panic!("unexpected {other}"),
        });
        let report = import_remote(
            &bridge,
            r#"{"format":"coderadar.annotations.v1","exported_at":"","rows":[]}"#,
            "replace",
        )
        .unwrap();
        assert_eq!(report.imported, 0);
        assert_eq!(transport.count("annotations_import"), 1);
    }

    #[test]
    fn unavailable_bridge_error_names_remedy_and_stays_typed() {
        let transport = StubTransport::new(|_op, _params| {
            Err(BridgeError::unavailable(
                std::path::Path::new("/tmp/project/okfgraph.db"),
                "connection refused",
            ))
        });
        let bridge = bridge_with_stub("repo-1", transport.clone());
        let error =
            create_remote(&bridge, ann::ANNOTATION_KIND, "a.py::f", "- [ ] x\n").unwrap_err();
        assert!(matches!(error, ProxyError::Unavailable(_)), "{error:?}");
        assert!(error.message().contains("OKF_UNAVAILABLE"));
        assert!(error
            .message()
            .contains("okf --db-path /tmp/project/okfgraph.db serve"));
        assert_eq!(transport.count("annotations_create"), 1);
    }

    #[test]
    fn migration_imports_verifies_and_backs_up_old_store() {
        let dir = tempfile::tempdir().unwrap();
        let old_path = dir.path().join("coderadar.db");
        {
            let store = CodeGraphStore::open(&old_path).unwrap();
            let created =
                ann::create(&store, ann::ANNOTATION_KIND, "a.py::f", "- [ ] one\n").unwrap();
            ann::revise(&store, &created.id, "- [x] one\n").unwrap();
            ann::create(&store, ann::COMMENT_KIND, "a.py::f", "why\n").unwrap();
            let retired =
                ann::create(&store, ann::ANNOTATION_KIND, "b.py::g", "- [ ] gone\n").unwrap();
            ann::retire(&store, &retired.id).unwrap();
        }
        // Release the fixture's registry handle so the migration can move
        // the old database aside even on Windows.
        crate::storage::forget_store(&old_path);

        let stored = std::sync::Arc::new(std::sync::Mutex::new(Value::Null));
        let captured = stored.clone();
        let transport = StubTransport::new(move |op, params| match op {
            "annotations_import" => {
                let document = params["document"].clone();
                assert_eq!(params["on_conflict"], "skip");
                let rows = document["rows"].as_array().unwrap().len();
                let versions: usize = document["rows"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|row| row["versions"].as_array().unwrap().len())
                    .sum();
                *captured.lock().unwrap() = document;
                Ok(json!({
                    "rows": rows, "versions": versions,
                    "imported": rows, "skipped": [], "verified": rows
                }))
            }
            "annotations_export" => Ok(captured.lock().unwrap().clone()),
            other => panic!("unexpected {other}"),
        });
        let bridge = bridge_with_stub("repo-1", transport).with_db_path("/tmp/okfgraph.db");
        let report = migrate_annotations(&old_path, &bridge, "skip").unwrap();
        assert_eq!(report.rows, 3);
        assert_eq!(report.versions, 4);
        assert_eq!(report.imported, 3);
        assert_eq!(report.verified, 3);
        assert_eq!(report.verified_bodies, 3);
        assert!(report.skipped.is_empty());
        assert_eq!(report.okfgraph_db.to_string_lossy(), "/tmp/okfgraph.db");
        assert_eq!(report.repo_id, "repo-1");
        let backup = report.backup.expect("backup path");
        assert!(backup.exists());
        let name = backup.file_name().unwrap().to_string_lossy();
        assert!(name.starts_with("coderadar.db.pre-okf-"), "{name}");
        assert!(!old_path.exists());
        // The backup still opens as a usable old store with all rows.
        let reopened = CodeGraphStore::open(&backup).unwrap();
        let exported = ann::export_all(&reopened).unwrap();
        assert_eq!(exported.rows.len(), 3);
        let stored_document = stored.lock().unwrap().clone();
        assert_eq!(stored_document["rows"].as_array().unwrap().len(), 3);
    }

    #[test]
    fn migration_failure_leaves_old_store_in_place() {
        let dir = tempfile::tempdir().unwrap();
        let old_path = dir.path().join("coderadar.db");
        {
            let store = CodeGraphStore::open(&old_path).unwrap();
            ann::create(&store, ann::ANNOTATION_KIND, "a.py::f", "- [ ] one\n").unwrap();
        }
        crate::storage::forget_store(&old_path);
        let transport = StubTransport::new(|op, _params| match op {
            "annotations_import" => Err(BridgeError::new("BAD_VALUE", "server refused import")),
            other => panic!("unexpected {other}"),
        });
        let bridge = bridge_with_stub("repo-1", transport);
        let error = migrate_annotations(&old_path, &bridge, "skip").unwrap_err();
        assert!(error.contains("server refused import"), "{error}");
        assert!(old_path.exists());
        let siblings: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .filter_map(Result::ok)
            .filter(|entry| entry.file_name().to_string_lossy().contains(".pre-okf-"))
            .collect();
        assert!(siblings.is_empty());
    }

    #[test]
    fn import_rejects_foreign_format_before_rpc() {
        let (bridge, transport) = stub_bridge(|_op, _params| Ok(Value::Null));
        let error = import_remote(
            &bridge,
            r#"{"format":"coderadar.annotations.v2","exported_at":"","rows":[]}"#,
            "skip",
        )
        .unwrap_err();
        assert!(
            error.message().contains("export format"),
            "{}",
            error.message()
        );
        assert_eq!(transport.op_names().len(), 0);
    }
}

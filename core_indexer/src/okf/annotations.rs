//! Annotation proxy over OKFgraph 0.19.0 ops, preserving CodeRadar's CLI,
//! MCP and Python response shapes.
//!
//! Phase 3 removed the Macrame/libSQL fallback and dual-read paths. Every
//! annotation read/write delegates to the OKFgraph owner after a local
//! write-boundary validation matched to the legacy boundary for exact error
//! parity. When `[okfgraph] enabled = false` or the owner cannot be reached
//! the call returns `OKF_UNAVAILABLE` naming the `okf serve` remedy and the
//! configured database path.

use std::path::Path;

use serde_json::Value;

use crate::annotations as ann;
use crate::graph::OkfgraphConfig;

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

fn active_bridge() -> Result<OkfBridge, ProxyError> {
    let config = magic_config();
    let root = runtime::resolve_root(None);
    bridge_with_okfgraph_config(&config, &root)
}

/// Connect the annotation proxy using an explicit project configuration/root.
pub fn bridge_with_okfgraph_config(
    config: &OkfgraphConfig,
    root: &Path,
) -> Result<OkfBridge, ProxyError> {
    let root = runtime::resolve_root(Some(root));
    let db_path = runtime::resolved_db_path(config, &root);
    if !config.enabled {
        return Err(ProxyError::from_bridge(&BridgeError::unavailable(
            &db_path,
            "the OKFgraph bridge is disabled ([okfgraph] enabled = false)",
        )));
    }
    let resolved = runtime::resolve_config_paths(config, &root);
    OkfBridge::connect(&resolved, &root, None).map_err(|error| ProxyError::from_bridge(&error))
}

pub fn create(kind: &str, about: &str, raw_body: &str) -> Result<ann::Created, ProxyError> {
    let bridge = active_bridge()?;
    create_remote(&bridge, kind, about, raw_body)
}

/// Explicit-config variant of [`create`].
pub fn create_with_config(
    config: &OkfgraphConfig,
    root: &Path,
    kind: &str,
    about: &str,
    raw_body: &str,
) -> Result<ann::Created, ProxyError> {
    let bridge = bridge_with_okfgraph_config(config, root)?;
    create_remote(&bridge, kind, about, raw_body)
}

pub fn revise(id: &str, raw_body: &str) -> Result<ann::Revised, ProxyError> {
    let bridge = active_bridge()?;
    revise_remote(&bridge, id, raw_body)
}

pub fn retire(id: &str) -> Result<bool, ProxyError> {
    let bridge = active_bridge()?;
    retire_remote(&bridge, id)
}

pub fn versions_for_chain(kind: &str, about: &str) -> Result<Vec<ann::AnnVersion>, ProxyError> {
    let bridge = active_bridge()?;
    versions_for_chain_remote(&bridge, kind, about)
}

/// Explicit-config variant of [`versions_for_chain`].
pub fn versions_for_chain_with_config(
    config: &OkfgraphConfig,
    root: &Path,
    kind: &str,
    about: &str,
) -> Result<Vec<ann::AnnVersion>, ProxyError> {
    let bridge = bridge_with_okfgraph_config(config, root)?;
    versions_for_chain_remote(&bridge, kind, about)
}

pub fn history(id: &str) -> Result<Vec<ann::AnnVersion>, ProxyError> {
    let bridge = active_bridge()?;
    history_remote(&bridge, id)
}

/// Explicit-config variant of [`history`].
pub fn history_with_config(
    config: &OkfgraphConfig,
    root: &Path,
    id: &str,
) -> Result<Vec<ann::AnnVersion>, ProxyError> {
    let bridge = bridge_with_okfgraph_config(config, root)?;
    history_remote(&bridge, id)
}

pub fn open_items(scope: Option<&str>) -> Result<Vec<ann::OpenItem>, ProxyError> {
    let bridge = active_bridge()?;
    open_items_remote(&bridge, scope)
}

/// Explicit-config variant of [`open_items`].
pub fn open_items_with_config(
    config: &OkfgraphConfig,
    root: &Path,
    scope: Option<&str>,
) -> Result<Vec<ann::OpenItem>, ProxyError> {
    let bridge = bridge_with_okfgraph_config(config, root)?;
    open_items_remote(&bridge, scope)
}

pub fn notes_for(abouts: &[String]) -> Result<Vec<ann::Note>, ProxyError> {
    let bridge = active_bridge()?;
    notes_for_remote(&bridge, abouts)
}

pub fn export_all() -> Result<ann::ExportFile, ProxyError> {
    let bridge = active_bridge()?;
    export_remote(&bridge)
}

pub fn import_all(payload: &str, on_conflict: &str) -> Result<ann::ImportReport, ProxyError> {
    let bridge = active_bridge()?;
    import_remote(&bridge, payload, on_conflict)
}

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
    /// Always `None`: migration reads the JSON export in place and never
    /// renames, moves, or deletes the input. Legacy SQLite backups are a
    /// manual pre-upgrade step documented in `docs/INSTALL.md`.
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

const LEGACY_SQLITE_REMEDY: &str =
    "EngineError: annotation migration source {path} is a legacy SQLite store; \
CodeRadar no longer opens old stores. In the previous v0.16 install, export annotations with \
`coderadar export-annotations --out annotations.json` (and keep a backup copy of the old \
`.coderadar/store/coderadar.db` plus its -wal/-shm sidecars if desired), then re-run \
`coderadar migrate annotations --export annotations.json --okfgraph <db>`";

/// One-time migration: read a pre-exported `coderadar.annotations.v1` JSON
/// document, import it into OKFgraph, verify read-back counts, bodies,
/// intervals and identities. The JSON source is read in place and is never
/// renamed, moved, or modified; legacy SQLite stores are refused explicitly
/// (back them up manually before upgrading, per `docs/INSTALL.md`).
///
/// `on_conflict` is `"skip"` (default for repeat runs) or `"replace"`.
pub fn migrate_annotations(
    source: &Path,
    bridge: &OkfBridge,
    on_conflict: &str,
) -> Result<MigrationReport, String> {
    if on_conflict == "error" {
        return Err("InvalidRequest: migration uses on_conflict 'skip' or 'replace'".to_string());
    }
    if !source.is_file() {
        return Err(format!(
            "EngineError: annotation export source {} does not exist (expected a pre-exported coderadar.annotations.v1 JSON document)",
            source.display()
        ));
    }
    let bytes = std::fs::read(source).map_err(|error| {
        format!(
            "EngineError: cannot read annotation export {}: {error}",
            source.display()
        )
    })?;
    if bytes.starts_with(b"SQLite format 3\0") {
        return Err(LEGACY_SQLITE_REMEDY.replace("{path}", &source.display().to_string()));
    }
    let text = std::str::from_utf8(&bytes).map_err(|_| {
        format!(
            "EngineError: annotation migration {} must be a pre-exported \
             coderadar.annotations.v1 JSON document (legacy SQLite stores are no \
             longer opened by the runtime)",
            source.display()
        )
    })?;
    let document: ann::ExportFile = serde_json::from_str(text).map_err(|error| {
        format!(
            "EngineError: annotation migration {} must be a pre-exported \
             coderadar.annotations.v1 JSON document (legacy SQLite stores are no longer \
             opened by the runtime; export from a v0.16 install with `coderadar \
             export-annotations --out annotations.json`): {error}",
            source.display()
        )
    })?;
    if document.format != ann::EXPORT_FORMAT {
        return Err(format!(
            "EngineError: annotation migration source {} is format {:?}, expected {:?}",
            source.display(),
            document.format,
            ann::EXPORT_FORMAT
        ));
    }
    let exported = document.rows.len();
    let import_error = |error: ProxyError| -> String {
        format!(
            "EngineError: annotation migration failed: {}",
            error.message()
        )
    };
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
    Ok(MigrationReport {
        rows: report.rows,
        versions: report.versions,
        imported: report.imported,
        skipped: report.skipped,
        verified: report.verified,
        exported,
        verified_bodies,
        // Input is read in place: never renamed, moved, or deleted.
        backup: None,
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
        assert_eq!(created.n, 1);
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
                    }
                ]
            }))
        });
        let versions = versions_for_chain_remote(&bridge, ann::ANNOTATION_KIND, "a.py::f").unwrap();
        assert_eq!(versions.len(), 2);
        assert_eq!(versions[0].id, "annotation:a.py::f:1");
        assert_eq!(versions[1].open, 1);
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
    fn migration_imports_json_export_verifies_and_imports_rows() {
        let dir = tempfile::tempdir().unwrap();
        let export_path = dir.path().join("annotations.json");
        let document = json!({
            "format": "coderadar.annotations.v1",
            "exported_at": "2026-02-04T00:00:00.000000Z",
            "rows": [
                {
                    "id": "annotation:a.py::f:1", "kind": "annotation",
                    "about": "a.py::f", "n": 1, "branch": "",
                    "versions": [
                        {"body": "- [ ] one\n", "valid_from": "2026-02-01T10:00:00.000000Z", "valid_to": "2026-02-02T10:00:00.000000Z", "retired": false},
                        {"body": "- [x] one\n", "valid_from": "2026-02-02T10:00:00.000000Z", "valid_to": "9999-12-31T23:59:59.999999Z", "retired": false}
                    ]
                }
            ]
        });
        std::fs::write(&export_path, serde_json::to_string(&document).unwrap()).unwrap();
        let stored = std::sync::Arc::new(std::sync::Mutex::new(Value::Null));
        let captured = stored.clone();
        let transport = StubTransport::new(move |op, params| match op {
            "annotations_import" => {
                let doc = params["document"].clone();
                assert_eq!(params["on_conflict"], "skip");
                let rows = doc["rows"].as_array().unwrap().len();
                let versions: usize = doc["rows"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|row| row["versions"].as_array().unwrap().len())
                    .sum();
                *captured.lock().unwrap() = doc;
                Ok(
                    json!({"rows": rows, "versions": versions, "imported": rows, "skipped": [], "verified": rows}),
                )
            }
            "annotations_export" => Ok(captured.lock().unwrap().clone()),
            other => panic!("unexpected {other}"),
        });
        let bridge = bridge_with_stub("repo-1", transport).with_db_path("/tmp/okfgraph.db");
        let original = std::fs::read(&export_path).unwrap();
        let report = migrate_annotations(&export_path, &bridge, "skip").unwrap();
        assert_eq!(report.rows, 1);
        assert_eq!(report.imported, 1);
        assert_eq!(report.verified_bodies, 1);
        assert_eq!(report.backup, None);
        assert_eq!(report.okfgraph_db.to_string_lossy(), "/tmp/okfgraph.db");
        assert_eq!(report.repo_id, "repo-1");
        // The JSON export is read in place and never renamed or moved.
        assert_eq!(std::fs::read(&export_path).unwrap(), original);
        assert_eq!(
            std::fs::read_dir(dir.path()).unwrap().count(),
            1,
            "migration must not leave backup files or move the export"
        );
    }

    #[test]
    fn migration_keeps_non_json_named_export_in_place() {
        let dir = tempfile::tempdir().unwrap();
        let export_path = dir.path().join("annotations.export");
        let document = json!({
            "format": "coderadar.annotations.v1",
            "exported_at": "2026-02-04T00:00:00.000000Z",
            "rows": []
        });
        std::fs::write(&export_path, serde_json::to_string(&document).unwrap()).unwrap();
        let transport = StubTransport::new(move |op, _params| match op {
            "annotations_import" => {
                Ok(json!({"rows": 0, "versions": 0, "imported": 0, "skipped": [], "verified": 0}))
            }
            "annotations_export" => Ok(document.clone()),
            other => panic!("unexpected {other}"),
        });
        let bridge = bridge_with_stub("repo-1", transport);
        let report = migrate_annotations(&export_path, &bridge, "skip").unwrap();
        assert_eq!(report.backup, None);
        assert!(
            export_path.exists(),
            "source must not be renamed as a backup"
        );
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn migration_refuses_legacy_sqlite_with_export_guidance() {
        let dir = tempfile::tempdir().unwrap();
        let old_path = dir.path().join("coderadar.db");
        std::fs::write(&old_path, b"SQLite format 3\0fixture").unwrap();
        let transport = StubTransport::new(|_op, _params| Ok(Value::Null));
        let bridge = bridge_with_stub("repo-1", transport);
        let error = migrate_annotations(&old_path, &bridge, "skip").unwrap_err();
        assert!(error.contains("legacy SQLite store"), "{error}");
        assert!(
            error.contains("export-annotations --out annotations.json"),
            "{error}"
        );
        assert!(error.contains("backup copy"), "{error}");
        assert!(error.contains("--export annotations.json"), "{error}");
        assert!(old_path.exists());
    }

    #[test]
    fn migration_requires_json_export_and_leaves_bad_input_in_place() {
        let dir = tempfile::tempdir().unwrap();
        let old_path = dir.path().join("coderadar.db");
        std::fs::write(&old_path, b"not json").unwrap();
        let transport = StubTransport::new(|_op, _params| Ok(Value::Null));
        let bridge = bridge_with_stub("repo-1", transport);
        let error = migrate_annotations(&old_path, &bridge, "skip").unwrap_err();
        assert!(error.contains("JSON document"), "{error}");
        assert!(error.contains("export-annotations"), "{error}");
        assert!(old_path.exists());
    }
}

//! Embedding vector persistence and search (Phase 3).
//!
//! Two explicit backends, selected by `[embedding] store` (or the legacy
//! `[okfgraph.embedding] store` pin):
//!
//! - `"okfgraph"` (default): vectors live in CodeRadar's OKFgraph database,
//!   written with `code_entities_upsert_embeddings` and queried with
//!   `code_entities_search` using CodeRadar's explicit model/dimension/
//!   precision/preprocess pins. Missing or mismatched pins fail loudly.
//! - `"local"`: a disposable `.coderadar/cache/vectors.bin` file keyed by
//!   the BLAKE3-based dedup key (`{model}#pp2#{blake3}`), with a checksum and
//!   pin header. Corrupt or pin-mismatched caches are never reused silently.
//!
//! There is no Macrame ledger table and no implicit fallback between stores.

use std::collections::BTreeMap;
use std::io::Write as _;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::graph::{EmbeddingConfig, GraphConfig, OkfgraphEmbeddingConfig};
use crate::okf::client::{EmbeddingUpsertItem, OkfBridge};
use crate::okf::runtime;

pub const VECTOR_CACHE_REL: &str = ".coderadar/cache/vectors.bin";
const MAGIC: &[u8; 8] = b"CRVEC1\0\0";
const FORMAT_VERSION: u32 = 1;
const CACHE_CHECKSUM_DOMAIN: &str = "coderadar.cache.v1";

/// Effective embedding pins after merging `[embedding]` and the legacy
/// `[okfgraph.embedding]` section. A field changed from its default in
/// either section wins; when both changed, `[embedding]` (the new canonical
/// section) wins.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmbeddingPins {
    pub model: String,
    pub dimension: usize,
    pub precision: String,
    pub device: String,
    pub preprocess_version: u32,
    pub store: String,
}

fn pick<T: PartialEq>(new: T, legacy: T, default: &T) -> T {
    if &new != default {
        new
    } else {
        legacy
    }
}

/// Resolve the effective pins from the active GraphConfig.
pub fn pins_from_config(config: &GraphConfig) -> EmbeddingPins {
    let def = EmbeddingConfig::default();
    let leg_def = OkfgraphEmbeddingConfig::default();
    let e = &config.embedding;
    let o = &config.okfgraph.embedding;
    EmbeddingPins {
        model: pick(e.model.clone(), o.model.clone(), &def.model),
        dimension: pick(e.dimension, o.dimension, &def.dimension),
        precision: pick(e.precision.clone(), o.precision.clone(), &def.precision),
        device: pick(e.device.clone(), o.device.clone(), &def.device),
        preprocess_version: if o.preprocess_version != leg_def.preprocess_version {
            o.preprocess_version
        } else {
            crate::api::EMBED_PREPROCESS_VERSION
        },
        store: pick(e.store.clone(), o.store.clone(), &def.store),
    }
}

/// Effective pins from the active process configuration.
pub fn active_pins() -> EmbeddingPins {
    pins_from_config(&crate::active_config())
}

impl EmbeddingPins {
    /// Validate a dedup key belongs to this pin space:
    /// `{model}#pp{preprocess_version}#{64 lowercase hex}`.
    pub fn validate_embedding_key(&self, key: &str) -> Result<(), String> {
        let expected_prefix = format!("{}#pp{}#", self.model, self.preprocess_version);
        let Some(digest) = key.strip_prefix(&expected_prefix) else {
            return Err(format!(
                "InvalidRequest: embedding key {key:?} does not match configured pins \
                 {expected_prefix:?} (refusing mixed embedding spaces)"
            ));
        };
        if !crate::okf::hash::is_digest_hex(digest) {
            return Err(format!(
                "InvalidRequest: embedding key {key:?} digest is not 64 lowercase hex characters \
                 (expected BLAKE3 embed-body digest)"
            ));
        }
        Ok(())
    }
}

/// Which backend is configured.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StoreKind {
    Okfgraph,
    Local,
}

pub fn store_kind(pins: &EmbeddingPins) -> Result<StoreKind, String> {
    match pins.store.trim() {
        "okfgraph" | "" => Ok(StoreKind::Okfgraph),
        "local" => Ok(StoreKind::Local),
        other => Err(format!(
            "InvalidRequest: unknown embedding.store {other:?}: expected \"okfgraph\" or \"local\""
        )),
    }
}

/// One vector row persisted in the local disposable cache.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct LocalRow {
    pub id: String,
    #[serde(default)]
    pub kind: String,
    pub embedding_key: String,
    pub vector: Vec<f32>,
}

/// Local cache file document (with pin header).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct LocalVectorFile {
    pub model: String,
    pub preprocess_version: u32,
    pub dimension: usize,
    pub precision: String,
    pub device: String,
    pub rows: Vec<LocalRow>,
}

/// Path of the disposable local vector cache for `root`.
pub fn local_cache_path(root: &Path) -> PathBuf {
    root.join(VECTOR_CACHE_REL)
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("EngineError: cannot create {}: {error}", parent.display()))?;
    }
    let stamp = format!(
        ".{}.tmp-{}",
        path.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("vectors.bin"),
        std::process::id()
    );
    let tmp = path.with_file_name(stamp);
    {
        let mut file = std::fs::File::create(&tmp)
            .map_err(|error| format!("EngineError: cannot create {}: {error}", tmp.display()))?;
        file.write_all(bytes)
            .map_err(|error| format!("EngineError: cannot write {}: {error}", tmp.display()))?;
        file.sync_all().ok();
    }
    if path.exists() {
        let _ = std::fs::remove_file(path);
    }
    std::fs::rename(&tmp, path).map_err(|error| {
        let _ = std::fs::remove_file(&tmp);
        format!("EngineError: cannot install {}: {error}", path.display())
    })
}

/// Serialize a local vector cache with magic, version, BLAKE3 checksum and JSON
/// payload. The checksum uses the cache domain over the payload bytes.
fn encode_local_file(file: &LocalVectorFile) -> Result<Vec<u8>, String> {
    let payload = serde_json::to_vec(file)
        .map_err(|error| format!("EngineError: cannot encode vectors: {error}"))?;
    let checksum = crate::okf::hash::derive_32(CACHE_CHECKSUM_DOMAIN, &payload);
    let mut out = Vec::with_capacity(8 + 4 + 32 + payload.len());
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&FORMAT_VERSION.to_le_bytes());
    out.extend_from_slice(&checksum);
    out.extend_from_slice(&payload);
    Ok(out)
}

fn decode_local_file(bytes: &[u8]) -> Option<LocalVectorFile> {
    if bytes.len() < 8 + 4 + 32 || &bytes[..8] != MAGIC {
        return None;
    }
    let version = u32::from_le_bytes(bytes[8..12].try_into().ok()?);
    if version != FORMAT_VERSION {
        return None;
    }
    let checksum = &bytes[12..44];
    let payload = &bytes[44..];
    let got = crate::okf::hash::derive_32(CACHE_CHECKSUM_DOMAIN, payload);
    if checksum != got.as_slice() {
        return None;
    }
    serde_json::from_slice(payload).ok()
}

/// Read the local cache if valid. A corrupt/truncated/version-mismatched file
/// is deleted and treated as absent (disposable cache; never fails the open).
pub fn load_local(root: &Path) -> Option<LocalVectorFile> {
    let path = local_cache_path(root);
    let bytes = std::fs::read(&path).ok()?;
    match decode_local_file(&bytes) {
        Some(file) => Some(file),
        None => {
            let _ = std::fs::remove_file(&path);
            None
        }
    }
}

/// Save the local cache atomically.
pub fn save_local(root: &Path, file: &LocalVectorFile) -> Result<(), String> {
    let bytes = encode_local_file(file)?;
    write_atomic(&local_cache_path(root), &bytes)
}

fn file_matches_pins(file: &LocalVectorFile, pins: &EmbeddingPins) -> bool {
    file.model == pins.model
        && file.preprocess_version == pins.preprocess_version
        && file.dimension == pins.dimension
        && (!file.precision.is_empty() && file.precision == pins.precision)
}

fn check_local_pins(file: &LocalVectorFile, pins: &EmbeddingPins) -> Result<(), String> {
    if file_matches_pins(file, pins) {
        return Ok(());
    }
    Err(format!(
        "InvalidRequest: local vector cache pins are model={:?} pp={} dim={} precision={:?}, \
         configured pins are model={:?} pp={} dim={} precision={:?}; refusing mixed vector \
         spaces (recompute from clean or remove {} to regenerate)",
        file.model,
        file.preprocess_version,
        file.dimension,
        file.precision,
        pins.model,
        pins.preprocess_version,
        pins.dimension,
        pins.precision,
        VECTOR_CACHE_REL
    ))
}

/// Collect `(id, kind, embedding_hash, vector)` from a projection snapshot.
pub fn projection_vectors(
    snap: &crate::types::ProjectedGraph,
) -> Vec<(String, String, String, Vec<f32>)> {
    let mut out = Vec::new();
    let mut push = |id: &String, kind: &str, emb: &crate::types::EmbeddingVec| {
        if !emb.vec.is_empty() {
            out.push((
                id.clone(),
                kind.to_string(),
                emb.hash.clone(),
                emb.vec.iter().map(|v| *v as f32).collect(),
            ));
        }
    };
    for (id, e) in &snap.functions {
        push(id, "function", &e.embedding);
    }
    for (id, e) in &snap.classes {
        push(id, "class", &e.embedding);
    }
    for (id, e) in &snap.modules {
        push(id, "module", &e.embedding);
    }
    for (id, e) in &snap.imports {
        push(id, "import", &e.embedding);
    }
    for (id, e) in &snap.constants {
        push(id, "constant", &e.embedding);
    }
    for (id, e) in &snap.type_aliases {
        push(id, "type_alias", &e.embedding);
    }
    out
}

fn uniform_dimension(rows: &[LocalRow]) -> Result<usize, String> {
    let mut dim = 0usize;
    for row in rows {
        if dim == 0 {
            dim = row.vector.len();
        } else if row.vector.len() != dim {
            return Err(format!(
                "InvalidRequest: embedding dimension mismatch for {}: got {}-dim, expected {dim}-dim",
                row.id,
                row.vector.len()
            ));
        }
    }
    Ok(dim)
}

// ── OKFgraph bridge helpers ────────────────────────────────────────────────

/// Connect to the configured OKFgraph owner, or return the explicit
/// `OKF_UNAVAILABLE` error naming `okf serve` and the configured DB path.
pub fn required_bridge(root: Option<&Path>) -> Result<OkfBridge, String> {
    let config = runtime::active_okfgraph_config();
    required_bridge_with_config(&config, root)
}

/// Connect using an explicit OKFgraph configuration.
pub fn required_bridge_with_config(
    config: &crate::graph::OkfgraphConfig,
    root: Option<&Path>,
) -> Result<OkfBridge, String> {
    let root = runtime::resolve_root(root);
    let resolved = runtime::resolve_config_paths(config, &root);
    let db_path = runtime::resolved_db_path(config, &root);
    if !config.enabled {
        return Err(crate::okf::error::BridgeError::unavailable(
            &db_path,
            "the OKFgraph bridge is disabled ([okfgraph] enabled = false)",
        )
        .to_error_string());
    }
    OkfBridge::connect(&resolved, &root, None).map_err(|error| error.to_error_string())
}

/// Refuse a remote repo whose pinned embedding space differs from ours.
pub fn check_remote_pins(bridge: &OkfBridge, pins: &EmbeddingPins) -> Result<(), String> {
    let remote = bridge
        .code_entities_embedding_pins()
        .map_err(|error| error.to_error_string())?;
    let mut mismatches = Vec::new();
    if let Some(model) = remote.model.as_deref() {
        if model != pins.model {
            mismatches.push(format!("model {model:?} != {:?}", pins.model));
        }
    }
    if let Some(pp) = remote.preprocess_version {
        if pp as u32 != pins.preprocess_version {
            mismatches.push(format!(
                "preprocess_version {pp} != {}",
                pins.preprocess_version
            ));
        }
    }
    if let Some(dim) = remote.dimension {
        if dim as usize != pins.dimension {
            mismatches.push(format!("dimension {dim} != {}", pins.dimension));
        }
    }
    if let Some(precision) = remote.precision.as_deref() {
        if precision != pins.precision {
            mismatches.push(format!("precision {precision:?} != {:?}", pins.precision));
        }
    }
    if mismatches.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "InvalidRequest: OKFgraph embedding pins differ from configured CodeRadar pins \
             ({}); refusing to mix vector spaces — fix [embedding]/[okfgraph.embedding] or \
             recompute from clean with one model",
            mismatches.join(", ")
        ))
    }
}

fn candidates_from_entries(
    snap: &crate::types::ProjectedGraph,
    entries: &[(String, String)],
    pins: &EmbeddingPins,
) -> Result<Vec<LocalRow>, String> {
    let all = projection_vectors(snap);
    let by_id: BTreeMap<&str, &(String, String, String, Vec<f32>)> =
        all.iter().map(|row| (row.0.as_str(), row)).collect();
    let mut out = Vec::with_capacity(entries.len());
    for (id, hash) in entries {
        pins.validate_embedding_key(hash)?;
        let Some(row) = by_id.get(id.as_str()) else {
            return Err(format!(
                "InvalidRequest: persist lists id {id:?} with no in-memory vector \
                 (cleared between set and persist?)"
            ));
        };
        if row.2 != *hash {
            return Err(format!(
                "InvalidRequest: persist key mismatch for {id:?}: projection hash {:?} != {:?}",
                row.2, hash
            ));
        }
        out.push(LocalRow {
            id: row.0.clone(),
            kind: row.1.clone(),
            embedding_key: hash.clone(),
            vector: row.3.clone(),
        });
    }
    Ok(out)
}

/// Persist vectors. Returns the JSON report shape the Python/Rust surfaces
/// expect: `{persisted, skipped, model, dimension, healed, store}`.
pub fn persist_vectors(
    model: &str,
    entries: &[(String, String)],
    snap: &crate::types::ProjectedGraph,
) -> Result<serde_json::Value, String> {
    let pins = active_pins();
    let config = crate::active_config();
    let root = crate::indexed_root();
    persist_vectors_with(&pins, &config.okfgraph, &root, model, entries, snap)
}

/// Persist vectors using explicit pins, OKFgraph config and project root.
pub fn persist_vectors_with(
    pins: &EmbeddingPins,
    okfgraph: &crate::graph::OkfgraphConfig,
    project_root: &Path,
    model: &str,
    entries: &[(String, String)],
    snap: &crate::types::ProjectedGraph,
) -> Result<serde_json::Value, String> {
    let pins = pins.clone();
    if model != pins.model {
        return Err(format!(
            "InvalidRequest: embedding model {model:?} differs from configured pin {:?}; \
             refusing mixed vector spaces",
            pins.model
        ));
    }
    let kind = store_kind(&pins)?;
    let mut rows = candidates_from_entries(snap, entries, &pins)?;
    let heal = entries.is_empty();
    if heal {
        // Crash-window heal: staged in-memory vectors whose keys are valid
        // for this pin space are written back (old `rehydrate/persist` law).
        rows = projection_vectors(snap)
            .into_iter()
            .filter_map(|(id, kind, hash, vector)| {
                if hash.is_empty() || pins.validate_embedding_key(&hash).is_err() {
                    return None;
                }
                Some(LocalRow {
                    id,
                    kind,
                    embedding_key: hash,
                    vector,
                })
            })
            .collect();
    }
    if rows.is_empty() {
        if kind == StoreKind::Okfgraph {
            // Still validate pins when the bridge is reachable; an empty
            // no-op must not fabricate persistence.
            if !entries.is_empty() {
                return Ok(serde_json::json!({
                    "persisted": 0, "skipped": 0, "model": model,
                    "dimension": pins.dimension, "healed": false, "store": "okfgraph"
                }));
            }
        }
        return Ok(serde_json::json!({
            "persisted": 0, "skipped": 0, "model": model,
            "dimension": pins.dimension, "healed": false,
            "store": if kind == StoreKind::Local { "local" } else { "okfgraph" }
        }));
    }
    let dim = uniform_dimension(&rows)?;
    if dim != pins.dimension {
        return Err(format!(
            "InvalidRequest: embedding dimension mismatch: vectors are {dim}-dim, configured \
             dimension is {} (model switch? recompute from clean)",
            pins.dimension
        ));
    }
    match kind {
        StoreKind::Okfgraph => {
            let bridge = required_bridge_with_config(okfgraph, Some(project_root))?;
            check_remote_pins(&bridge, &pins)?;
            let items: Vec<EmbeddingUpsertItem> = rows
                .iter()
                .map(|row| EmbeddingUpsertItem {
                    canonical_id: row.id.clone(),
                    kind: Some(row.kind.clone()),
                    embedding_key: row.embedding_key.clone(),
                    vector: row.vector.clone(),
                })
                .collect();
            let report = bridge
                .code_entities_upsert_embeddings(
                    &pins.model,
                    pins.preprocess_version,
                    Some(&pins.precision),
                    &items,
                )
                .map_err(|error| error.to_error_string())?;
            Ok(serde_json::json!({
                "persisted": report.upserted,
                "skipped": report.skipped,
                "model": model,
                "dimension": dim,
                "healed": heal,
                "store": "okfgraph",
            }))
        }
        StoreKind::Local => {
            let root = project_root.to_path_buf();
            let mut merged: BTreeMap<String, LocalRow> = BTreeMap::new();
            let mut skipped = 0usize;
            if let Some(existing) = load_local(&root) {
                check_local_pins(&existing, &pins)?;
                for row in existing.rows {
                    merged.insert(row.id.clone(), row);
                }
            }
            for row in rows {
                let same = merged
                    .get(&row.id)
                    .is_some_and(|old| old.embedding_key == row.embedding_key);
                if same {
                    skipped += 1;
                }
                merged.insert(row.id.clone(), row);
            }
            let file = LocalVectorFile {
                model: pins.model.clone(),
                preprocess_version: pins.preprocess_version,
                dimension: pins.dimension,
                precision: pins.precision.clone(),
                device: pins.device.clone(),
                rows: merged.into_values().collect(),
            };
            save_local(&root, &file)?;
            let persisted = if heal {
                file.rows.len()
            } else {
                entries.len().saturating_sub(skipped)
            };
            Ok(serde_json::json!({
                "persisted": persisted,
                "skipped": skipped,
                "model": model,
                "dimension": dim,
                "healed": heal,
                "store": "local",
            }))
        }
    }
}

/// Score `(id, vector)` rows by cosine similarity, returning `(id, score)`.
pub fn rank_local_rows(query: &[f64], rows: &[(String, Vec<f32>)]) -> Vec<(String, f64)> {
    rows.iter()
        .map(|(id, vector)| {
            let vector64: Vec<f64> = vector.iter().map(|v| *v as f64).collect();
            (id.clone(), crate::cosine_similarity(query, &vector64))
        })
        .collect()
}

/// Search a local vector cache by cosine similarity; returns `(id, similarity)`.
pub fn search_local(
    root: &Path,
    query: &[f64],
    top_k: usize,
) -> Result<Vec<(String, f64)>, String> {
    let pins = active_pins();
    search_local_with_pins(root, &pins, query, top_k)
}

/// Local vector search using explicit embedding pins.
pub fn search_local_with_pins(
    root: &Path,
    pins: &EmbeddingPins,
    query: &[f64],
    top_k: usize,
) -> Result<Vec<(String, f64)>, String> {
    let Some(file) = load_local(root) else {
        return Ok(Vec::new());
    };
    check_local_pins(&file, pins)?;
    if query.len() != file.dimension {
        return Err(format!(
            "InvalidRequest: embedding dimension mismatch: query is {}-dim but local cache \
             holds {}-dim vectors (model switch? recompute from clean)",
            query.len(),
            file.dimension
        ));
    }
    let pairs: Vec<(String, Vec<f32>)> = file
        .rows
        .iter()
        .map(|row| (row.id.clone(), row.vector.clone()))
        .collect();
    let mut scored = rank_local_rows(query, &pairs);
    scored.sort_by(|a, b| {
        b.1.partial_cmp(&a.1)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.0.cmp(&b.0))
    });
    scored.truncate(top_k);
    Ok(scored)
}

/// Search OKFgraph's shared vector space; returns `(canonical_id, similarity)`.
pub fn search_okfgraph(
    bridge: &OkfBridge,
    query: &[f64],
    top_k: usize,
) -> Result<Vec<(String, f64)>, String> {
    let pins = active_pins();
    search_okfgraph_with_pins(bridge, &pins, query, top_k)
}

/// OKFgraph vector search using explicit embedding pins.
pub fn search_okfgraph_with_pins(
    bridge: &OkfBridge,
    pins: &EmbeddingPins,
    query: &[f64],
    top_k: usize,
) -> Result<Vec<(String, f64)>, String> {
    if query.len() != pins.dimension {
        return Err(format!(
            "InvalidRequest: embedding dimension mismatch: query is {}-dim but configured \
             dimension is {} (model switch? recompute from clean)",
            query.len(),
            pins.dimension
        ));
    }
    check_remote_pins(bridge, pins)?;
    let vector: Vec<f32> = query.iter().map(|v| *v as f32).collect();
    let result = bridge
        .code_entities_search(
            &vector,
            top_k as u32,
            Some(&pins.model),
            Some(pins.preprocess_version),
            Some(pins.dimension as u32),
            Some(&pins.precision),
        )
        .map_err(|error| error.to_error_string())?;
    Ok(result
        .hits
        .into_iter()
        .map(|hit| (hit.canonical_id, hit.score))
        .collect())
}

/// Load local rehydrate entries for `set_embeddings_bulk` plus skip counters.
#[allow(clippy::type_complexity)]
pub fn local_rehydrate_entries(
    snap: &crate::types::ProjectedGraph,
    model: &str,
    root: &Path,
) -> Result<
    (
        Vec<(String, Vec<f64>, String)>,
        usize,
        usize,
        usize,
        usize,
        String,
        usize,
    ),
    String,
> {
    let pins = active_pins();
    if model != pins.model {
        return Err(format!(
            "InvalidRequest: embedding model {model:?} differs from configured pin {:?}",
            pins.model
        ));
    }
    if store_kind(&pins)? != StoreKind::Local {
        return Err(
            "InvalidRequest: rehydrate_embeddings is only meaningful for embedding.store = \"local\"; \
             OKFgraph search reads its shared vector space directly"
                .to_string(),
        );
    }
    let Some(file) = load_local(root) else {
        return Ok((Vec::new(), 0, 0, 0, 0, model.to_string(), pins.dimension));
    };
    check_local_pins(&file, &pins)?;
    let by_id: BTreeMap<&str, &LocalRow> =
        file.rows.iter().map(|row| (row.id.as_str(), row)).collect();
    let mut entries: Vec<(String, Vec<f64>, String)> = Vec::new();
    let mut skipped_no_hash = 0usize;
    let mut skipped_present = 0usize;
    let mut known = 0usize;
    let mut consider = |id: &String, kind: &str, vec: &[f64], hash: &str| {
        let Some(row) = by_id.get(id.as_str()) else {
            return;
        };
        known += 1;
        if !vec.is_empty() {
            skipped_present += 1;
            return;
        }
        let expected_key = if hash.is_empty() {
            let Some(entity) = crate::api::entity_json(snap, id) else {
                skipped_no_hash += 1;
                return;
            };
            let body = crate::api::embed_body(&entity, kind);
            let digest = crate::okf::hash::embed_body_hash_hex(&body);
            format!("{}#pp{}#{}", pins.model, pins.preprocess_version, digest)
        } else if pins.validate_embedding_key(hash).is_err() {
            skipped_no_hash += 1;
            return;
        } else {
            hash.to_string()
        };
        // A fresh projection rebuilt from Git/worktree carries no in-memory
        // hashes, so match the cached row to the entity's current BLAKE3 key
        // before restoring it. A changed body stays a miss and regenerates.
        if row.embedding_key != expected_key {
            skipped_no_hash += 1;
            return;
        }
        entries.push((
            id.clone(),
            row.vector.iter().map(|v| *v as f64).collect(),
            row.embedding_key.clone(),
        ));
    };
    for (id, e) in &snap.functions {
        consider(id, "function", &e.embedding.vec, &e.embedding.hash);
    }
    for (id, e) in &snap.classes {
        consider(id, "class", &e.embedding.vec, &e.embedding.hash);
    }
    for (id, e) in &snap.modules {
        consider(id, "module", &e.embedding.vec, &e.embedding.hash);
    }
    for (id, e) in &snap.imports {
        consider(id, "import", &e.embedding.vec, &e.embedding.hash);
    }
    for (id, e) in &snap.constants {
        consider(id, "constant", &e.embedding.vec, &e.embedding.hash);
    }
    for (id, e) in &snap.type_aliases {
        consider(id, "type_alias", &e.embedding.vec, &e.embedding.hash);
    }
    let skipped_unknown = file.rows.len().saturating_sub(known);
    Ok((
        entries,
        skipped_no_hash,
        skipped_present,
        skipped_unknown,
        file.rows.len(),
        model.to_string(),
        file.dimension,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pins_merge_legacy_and_new_sections() {
        let mut cfg = GraphConfig::default();
        cfg.okfgraph.embedding.store = "local".into();
        let pins = pins_from_config(&cfg);
        assert_eq!(pins.store, "local");
        assert_eq!(pins.model, "google/embeddinggemma-2");
        assert_eq!(pins.dimension, 512);
        // A field changed from its default in the new `[embedding]` section
        // wins over the legacy `[okfgraph.embedding]` field.
        cfg.embedding.store = "okfgraph".into();
        assert_eq!(pins_from_config(&cfg).store, "local");
        cfg.okfgraph.embedding.model = "legacy/model".into();
        cfg.embedding.model = "new/model".into();
        assert_eq!(pins_from_config(&cfg).model, "new/model");
        cfg.embedding.store = "local".into();
        assert_eq!(pins_from_config(&cfg).store, "local");
    }

    #[test]
    fn local_file_checksum_and_pin_validation() {
        let dir = tempfile::tempdir().unwrap();
        let file = LocalVectorFile {
            model: "google/embeddinggemma-2".into(),
            preprocess_version: 2,
            dimension: 4,
            precision: "int8".into(),
            device: "cpu".into(),
            rows: vec![LocalRow {
                id: "a.py::f".into(),
                kind: "function".into(),
                embedding_key: format!("google/embeddinggemma-2#pp2#{}", "00".repeat(32)),
                vector: vec![0.25; 4],
            }],
        };
        save_local(dir.path(), &file).unwrap();
        assert_eq!(load_local(dir.path()), Some(file));
        // Corrupt bytes are discarded as absent.
        let path = local_cache_path(dir.path());
        let mut bytes = std::fs::read(&path).unwrap();
        let last = bytes.len() - 1;
        bytes[last] ^= 0xff;
        std::fs::write(&path, bytes).unwrap();
        assert!(load_local(dir.path()).is_none());
        assert!(!path.exists());
    }

    #[test]
    fn key_validation_refuses_short_or_wrong_model_digest() {
        let pins = pins_from_config(&GraphConfig::default());
        assert!(pins
            .validate_embedding_key(&format!("google/embeddinggemma-2#pp2#{}", "ab".repeat(32)))
            .is_ok());
        assert!(pins
            .validate_embedding_key("google/embeddinggemma-2#pp1#abc")
            .is_err());
        assert!(pins
            .validate_embedding_key(&format!("other#pp2#{}", "AB".repeat(32)))
            .is_err());
    }
}

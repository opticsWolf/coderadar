//! Git-backed graph projection and history reads (OKFgraph migration Phase 2).
//!
//! Builds a full [`ProjectedGraph`] from a Git commit tree (or the working
//! tree) using the disposable `.coderadar/cache/graph.bin` cache, then runs
//! the existing resolution cascade. History proofs (`as_of`, `history_of`,
//! `changes_between`, committed-source bytes) use this path instead of the
//! Macrame ledger whenever the project is a Git repository.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};

use gix::bstr::BStr;
use serde_json::{json, Value};

use crate::cache::{self, CachePayload, CachedFile, ContentKey};
use crate::git_history::{sha256_hex, BlobRef, GitHistory, GitHistoryError, PathCommit};
use crate::graph::CodeGraph;
use crate::storage::{parse_rfc3339_epoch_micros, SourceRef, TS_OPEN};
use crate::types::*;

/// Metadata retained for every extracted file at a commit/tree.
#[derive(Clone, Debug)]
pub struct GitFileMeta {
    pub path: String,
    pub blob: BlobRef,
    pub digest: String,
    pub size_bytes: u64,
    pub line_count: u64,
}

/// A resolved projected graph plus per-file blob metadata.
#[derive(Clone)]
pub struct GitProjection {
    pub graph: Arc<ProjectedGraph>,
    pub files: BTreeMap<String, GitFileMeta>,
}

impl GitProjection {
    pub fn file_for(&self, path: &str) -> Option<&GitFileMeta> {
        self.files.get(&path.replace('\\', "/"))
    }
}

/// Process-local raw bytes index populated by Git-backed reads so
/// `blob_get(digest)` can serve historical bytes without Macrame.
static GIT_BLOBS: LazyLock<Mutex<HashMap<String, Vec<u8>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

const GIT_BLOB_CACHE_CAP: usize = 4096;

pub fn remember_blob(digest: String, bytes: Vec<u8>) {
    if let Ok(mut map) = GIT_BLOBS.lock() {
        if map.len() >= GIT_BLOB_CACHE_CAP && !map.contains_key(&digest) {
            map.clear();
        }
        map.insert(digest, bytes);
    }
}

pub fn cached_blob(digest: &str) -> Option<Vec<u8>> {
    GIT_BLOBS.lock().ok()?.get(digest).cloned()
}

/// Normalize a path for entity ids: forward slashes, no leading `./`.
pub fn normalize_rel(path: &Path) -> String {
    let text = path.to_string_lossy().replace('\\', "/");
    let mut parts = Vec::new();
    for part in text.split('/') {
        if part.is_empty() || part == "." {
            continue;
        }
        parts.push(part);
    }
    parts.join("/")
}

/// Mirror `analyze`'s indexable-language gate for a repo-relative path.
pub fn language_for_path(path: &Path) -> Option<Language> {
    let text = path.to_string_lossy();
    let mut language = path
        .extension()
        .and_then(|ext| ext.to_str())
        .map(Language::from_extension)
        .unwrap_or(Language::OtherTen);
    if language == Language::OtherTen {
        language = Language::from_filename(&text);
    }
    if language == Language::OtherTen || CodeGraph::ts_language(&language).is_none() {
        None
    } else {
        Some(language)
    }
}

/// Existing content-spine line-count rule: newlines + final unterminated line.
pub fn line_count_of(bytes: &[u8]) -> u64 {
    if bytes.is_empty() {
        0
    } else {
        let breaks = bytes.iter().filter(|b| **b == b'\n').count() as u64;
        breaks + u64::from(!bytes.ends_with(b"\n"))
    }
}

/// Canonical UTC stamp (`YYYY-MM-DDTHH:MM:SS.ffffffZ`) from a Git timestamp.
pub fn canonical_time_from_git(seconds: i64, offset_seconds: i32) -> String {
    // Git `time.seconds` is already the UTC epoch instant; the offset only
    // affects display spelling.
    let _ = offset_seconds;
    let micros = i128::from(seconds) * 1_000_000;
    format_micros_zulu(micros)
}

/// Format epoch microseconds as canonical Zulu (`...ffffffZ`).
pub fn format_micros_zulu(micros: i128) -> String {
    let secs = micros.div_euclid(1_000_000);
    let subsec = micros.rem_euclid(1_000_000);
    let days = secs.div_euclid(86_400);
    let rest = secs.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days.clamp(i64::MIN as i128, i64::MAX as i128) as i64);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{subsec:06}Z",
        rest / 3600,
        (rest % 3600) / 60,
        rest % 60
    )
}

fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u32;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    (y, m, d)
}

fn canonical_commit_time(commit: &gix::Commit<'_>) -> Result<(String, i128), String> {
    let committer = commit.committer().map_err(|e| e.to_string())?;
    let time = committer.time().map_err(|e| e.to_string())?;
    let micros = i128::from(time.seconds) * 1_000_000;
    Ok((format_micros_zulu(micros), micros))
}

/// Merge one per-file fragment into the global projection, mirroring
/// `analyze_inner`'s Phase 3 merge.
pub fn merge_fragment(into: &mut ProjectedGraph, fragment: ProjectedGraph) {
    into.modules.extend(fragment.modules);
    into.classes.extend(fragment.classes);
    into.functions.extend(fragment.functions);
    into.imports.extend(fragment.imports);
    into.constants.extend(fragment.constants);
    into.type_aliases.extend(fragment.type_aliases);
    into.routes.extend(fragment.routes);
    for (k, v) in fragment.file_to_modules {
        into.file_to_modules.entry(k).or_default().extend(v);
    }
    into.module_by_dotted_name
        .extend(fragment.module_by_dotted_name);
    for (k, v) in fragment.importers {
        into.importers.entry(k).or_default().extend(v);
    }
    for (k, v) in fragment.imports_by_importer {
        into.imports_by_importer.entry(k).or_default().extend(v);
    }
    for (k, v) in fragment.callers_by_callee {
        into.callers_by_callee.entry(k).or_default().extend(v);
    }
    for (k, v) in fragment.callees_by_caller {
        into.callees_by_caller.entry(k).or_default().extend(v);
    }
    into.call_evidence.extend(fragment.call_evidence);
    into.call_confidence.extend(fragment.call_confidence);
    for (k, v) in fragment.subclasses {
        into.subclasses.entry(k).or_default().extend(v);
    }
    for (k, v) in fragment.implementers {
        into.implementers.entry(k).or_default().extend(v);
    }
    for (k, v) in fragment.instantiated_by {
        into.instantiated_by.entry(k).or_default().extend(v);
    }
    for (k, v) in fragment.referenced_by {
        into.referenced_by.entry(k).or_default().extend(v);
    }
    for (k, v) in fragment.decorated_by {
        into.decorated_by.entry(k).or_default().extend(v);
    }
    into.overridden_by.extend(fragment.overridden_by);
    into.overrides_base.extend(fragment.overrides_base);
    into.ambiguous_bases.extend(fragment.ambiguous_bases);
    into.synthetic_edges.extend(fragment.synthetic_edges);
}

/// Run the existing resolution cascade over a merged projection.
pub fn resolve_projection(root: &Path, projection: ProjectedGraph) -> ProjectedGraph {
    let config = crate::active_config();
    resolve_projection_with_config(root, projection, &config)
}

/// Root/config-explicit resolution cascade over a merged projection.
pub fn resolve_projection_with_config(
    root: &Path,
    mut projection: ProjectedGraph,
    config: &crate::graph::GraphConfig,
) -> ProjectedGraph {
    let graph = CodeGraph::new_with_root(config.clone(), root.to_path_buf());
    crate::graph::ImportGraph::build_import_edges_from_projection(&graph.import_graph, &projection);
    crate::graph::rebuild_module_path_index(&mut projection);
    projection.path_maps =
        crate::graph::path_maps::PathMaps::discover(&root.to_string_lossy(), &config.project, &[]);
    graph.resolve_imports(&mut projection);
    graph.populate_class_methods(&mut projection);
    graph.compute_all_mro(&mut projection);
    graph.resolve_class_hierarchy(&mut projection);
    graph.resolve_overrides(&mut projection);
    graph.resolve_decorators(&mut projection);
    graph.resolve_all_calls(&mut projection);
    graph.resolve_instantiations(&mut projection);
    graph.resolve_references(&mut projection);
    projection
}

fn apply_cached_synthetic(
    projection: &mut ProjectedGraph,
    payload: &CachePayload,
    files: &BTreeMap<String, GitFileMeta>,
) {
    for (id, route) in &payload.routes {
        if !files.contains_key(&route.file_path) {
            continue;
        }
        projection.routes.insert(
            id.clone(),
            Arc::new(Route {
                id: route.id.clone(),
                pattern: route.pattern.clone(),
                file_path: route.file_path.clone(),
                handler_id: route.handler_id.clone(),
                methods: route.methods.clone(),
                framework: route.framework.clone(),
            }),
        );
    }
    for (source, target) in &payload.synthetic_edges {
        projection
            .callees_by_caller
            .entry(source.clone())
            .or_default()
            .insert(target.clone());
        projection
            .callers_by_callee
            .entry(target.clone())
            .or_default()
            .insert(source.clone());
        projection
            .synthetic_edges
            .insert((source.clone(), target.clone()));
    }
}

fn extract_fragment_bytes(bytes: &[u8], path: &str, language: &Language) -> Option<ProjectedGraph> {
    let source = std::str::from_utf8(bytes).ok()?;
    let units = CodeGraph::extract_only(source, path, language).ok()?;
    Some(CodeGraph::build_fragment(&units, path, language))
}

fn cache_file_for(
    payload: &mut CachePayload,
    key: &ContentKey,
    path: &str,
    language: &Language,
    bytes: &[u8],
    changed: &mut bool,
) -> CachedFile {
    if let Some(entry) = payload.get(key) {
        if entry.path == path {
            return entry.clone();
        }
    }
    let digest = sha256_hex(bytes);
    remember_blob(digest.clone(), bytes.to_vec());
    let fragment = extract_fragment_bytes(bytes, path, language).unwrap_or_else(|| {
        // Extraction failure leaves a module-less fragment; the file still
        // has a stable cache entry so a retry is deterministic.
        CodeGraph::build_fragment(&[], path, language)
    });
    let entry = CachedFile {
        path: path.to_string(),
        fragment,
        digest,
        size_bytes: bytes.len() as u64,
        line_count: line_count_of(bytes),
    };
    payload.insert(key.clone(), entry.clone());
    *changed = true;
    entry
}

/// Build the full projection for one commit tree using the disposable cache.
pub fn projection_for_commit(root: &Path, commit: gix::ObjectId) -> Result<GitProjection, String> {
    let config = crate::active_config();
    let fingerprint = crate::cache::config_fingerprint();
    projection_for_commit_with_config(root, commit, &config, fingerprint)
}

/// Build the projection for one commit tree using an explicit configuration
/// and cache fingerprint.
pub fn projection_for_commit_with_config(
    root: &Path,
    commit: gix::ObjectId,
    config: &crate::graph::GraphConfig,
    fingerprint: [u8; 32],
) -> Result<GitProjection, String> {
    let hist = GitHistory::open(root).map_err(|e| e.to_string())?;
    let tree = hist.tree(commit).map_err(|e| e.to_string())?;
    let mut payload = cache::load_with_fingerprint(root, fingerprint).unwrap_or_default();
    let mut changed = false;
    let mut projection = empty_projection_with_config(config);
    let mut files = BTreeMap::new();
    for (path, blob) in tree {
        let rel = normalize_rel(&path);
        let Some(language) = language_for_path(&path) else {
            continue;
        };
        let key = ContentKey::git(blob.oid.to_string(), &rel);
        let cached_bytes = if payload.get(&key).is_some_and(|e| e.path == rel) {
            None
        } else {
            let bytes = hist
                .blob(blob.oid)
                .map_err(|e| format!("read blob {}: {e}", blob.oid))?;
            Some(bytes)
        };
        let entry = match cached_bytes {
            Some(bytes) => {
                cache_file_for(&mut payload, &key, &rel, &language, &bytes, &mut changed)
            }
            None => payload.get(&key).cloned().expect("checked above"),
        };
        merge_fragment(&mut projection, entry.fragment);
        files.insert(
            rel.clone(),
            GitFileMeta {
                path: rel,
                blob,
                digest: entry.digest,
                size_bytes: entry.size_bytes,
                line_count: entry.line_count,
            },
        );
    }
    let mut projection = resolve_projection_with_config(root, projection, config);
    apply_cached_synthetic(&mut projection, &payload, &files);
    if changed {
        let _ = cache::write_with_fingerprint(root, &payload, fingerprint);
    }
    Ok(GitProjection {
        graph: Arc::new(projection),
        files,
    })
}

/// Build the projection for the current working tree, using Git blob ids as
/// keys when the project is a Git repository (and BLAKE3 content keys for
/// non-Git projects).
pub fn projection_for_worktree(root: &Path) -> Result<GitProjection, String> {
    let config = crate::active_config();
    let fingerprint = crate::cache::config_fingerprint();
    projection_for_worktree_with_config(root, &config, fingerprint)
}

/// Explicit-config variant of [`projection_for_worktree`].
pub fn projection_for_worktree_with_config(
    root: &Path,
    config: &crate::graph::GraphConfig,
    fingerprint: [u8; 32],
) -> Result<GitProjection, String> {
    let hist = GitHistory::open(root).ok();
    let mut payload = cache::load_with_fingerprint(root, fingerprint).unwrap_or_default();
    let mut changed = false;
    let mut projection = empty_projection_with_config(config);
    let mut files = BTreeMap::new();
    for entry in crate::project_walk(&root.to_string_lossy(), &config.project, &[]) {
        let Ok(entry) = entry else { continue };
        let path = entry.path();
        if !entry.file_type().is_some_and(|t| t.is_file()) {
            continue;
        }
        let Some(language) = language_for_path(path) else {
            continue;
        };
        let Ok(rel) = path.strip_prefix(root) else {
            continue;
        };
        let rel = normalize_rel(rel);
        let Ok(bytes) = std::fs::read(path) else {
            continue;
        };
        let key = match &hist {
            Some(hist) => {
                let oid = gix::objs::compute_hash(
                    hist.repo().object_hash(),
                    gix::objs::Kind::Blob,
                    &bytes,
                )
                .map_err(|e| e.to_string())?;
                ContentKey::git(oid.to_string(), &rel)
            }
            None => ContentKey::non_git(blake3_hex(&bytes), &rel),
        };
        let entry = cache_file_for(&mut payload, &key, &rel, &language, &bytes, &mut changed);
        merge_fragment(&mut projection, entry.fragment);
        let blob = crate::git_history::BlobRef {
            oid: hist
                .as_ref()
                .and_then(|_h| {
                    let key_oid = match &key {
                        ContentKey::Git { blob_oid, .. } => blob_oid,
                        _ => return None,
                    };
                    gix::ObjectId::from_hex(key_oid.as_bytes()).ok()
                })
                .unwrap_or_else(|| gix::ObjectId::null(gix::hash::Kind::Sha1)),
            mode: gix::object::tree::EntryKind::Blob,
            size: entry.size_bytes,
        };
        files.insert(
            rel.clone(),
            GitFileMeta {
                path: rel,
                blob,
                digest: entry.digest,
                size_bytes: entry.size_bytes,
                line_count: entry.line_count,
            },
        );
    }
    let mut projection = resolve_projection_with_config(root, projection, config);
    apply_cached_synthetic(&mut projection, &payload, &files);
    if changed && (hist.is_some() || root.join(".coderadar").exists()) {
        let _ = cache::write_with_fingerprint(root, &payload, fingerprint);
    }
    Ok(GitProjection {
        graph: Arc::new(projection),
        files,
    })
}

pub fn blake3_hex(bytes: &[u8]) -> String {
    crate::okf::hash::file_hash_hex(bytes)
}

fn empty_projection() -> ProjectedGraph {
    let config = crate::active_config();
    empty_projection_with_config(&config)
}

fn empty_projection_with_config(config: &crate::graph::GraphConfig) -> ProjectedGraph {
    CodeGraph::new(config.clone()).snapshot().as_ref().clone()
}

// ── Resolution helpers ───────────────────────────────────────────────────

#[derive(Debug)]
pub enum GitReadError {
    NotGit,
    BeforeHistory {
        lineage: String,
        instant: String,
        first_commit: Option<String>,
        horizon: String,
    },
    UnknownCommit {
        lineage: String,
        sha: String,
    },
    UnknownBranch {
        name: String,
        tip: Option<String>,
    },
    Git(String),
}

impl fmt::Display for GitReadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            GitReadError::NotGit => write!(f, "not a Git repository"),
            GitReadError::BeforeHistory {
                lineage,
                instant,
                first_commit,
                horizon,
            } => write!(
                f,
                "BeforeHistory: lineage {lineage:?} has no commit at or before {instant} \
                 (first commit {}; horizon {horizon}) — the store's history starts later",
                first_commit.as_deref().unwrap_or("unknown")
            ),
            GitReadError::UnknownCommit { lineage, sha } => write!(
                f,
                "unknown commit {sha:?} on lineage {lineage:?} — it names no commit concept"
            ),
            GitReadError::UnknownBranch { name, tip } => match tip {
                Some(tip) => write!(
                    f,
                    "UnknownBranch: {name:?} points at {tip}, which no lineage in this \
                     store holds — ingest it before reading the name"
                ),
                None => write!(
                    f,
                    "UnknownBranch: {name:?} is not a lineage in this store and records no \
                     tip (D-6 c) — ingest the branch, or read its commit by sha"
                ),
            },
            GitReadError::Git(message) => write!(f, "{message}"),
        }
    }
}

/// One historical read resolved directly against `.git`.
#[derive(Clone, Debug)]
pub struct GitRead {
    pub commit: Option<gix::ObjectId>,
    pub sha: Option<String>,
    pub fold_ts: String,
    pub basis: &'static str,
    pub address: bool,
    pub fold_branch: String,
}

fn peel_commit_id(repo: &gix::Repository, rev: &str) -> Result<gix::ObjectId, GitHistoryError> {
    let id = repo
        .rev_parse_single(BStr::new(rev))
        .map_err(|_| GitHistoryError::UnknownRevision(rev.to_string()))?;
    let object = id.object().map_err(GitHistoryError::Object)?;
    let commit = object
        .peel_to_commit()
        .map_err(|_| GitHistoryError::NotACommit(rev.to_string()))?;
    Ok(commit.id)
}

fn branch_tip_id(
    repo: &gix::Repository,
    branch: &str,
) -> Result<Option<gix::ObjectId>, GitReadError> {
    match peel_commit_id(repo, branch) {
        Ok(oid) => Ok(Some(oid)),
        Err(_) => {
            // `analyze`-only repos may sit on a non-main default branch.
            if branch == "main" {
                if let Ok(head) = repo.head() {
                    if !head.is_unborn() {
                        if let Some(id) = head.id() {
                            let commit = id
                                .object()
                                .ok()
                                .and_then(|o| o.peel_to_commit().ok())
                                .map(|c| c.id);
                            if commit.is_some() {
                                return Ok(commit);
                            }
                        }
                    }
                }
                Ok(None)
            } else {
                Err(GitReadError::UnknownBranch {
                    name: branch.to_string(),
                    tip: None,
                })
            }
        }
    }
}

fn is_oid_hex(text: &str) -> bool {
    (text.len() == 40 || text.len() == 64) && text.bytes().all(|b| b.is_ascii_hexdigit())
}

pub fn normalize_timestamp_or_err(timestamp: &str) -> Result<String, String> {
    crate::api::normalize_timestamp(timestamp)
}

/// Resolve a historical read directly through Git: `at=<sha|tag|branch>` or
/// the last first-parent commit at or before the timestamp.
pub fn resolve_git_read(
    root: &Path,
    branch: &str,
    timestamp: &str,
    strict: bool,
    at: Option<&str>,
    valid: bool,
) -> Result<GitRead, String> {
    let hist = GitHistory::open(root).map_err(|e| e.to_string())?;
    let repo = hist.repo();
    let basis = if valid { "valid" } else { "git-history" };
    if valid && branch != "main" {
        return Err(format!(
            "ValidBranchNeedsU2: the valid axis on {branch:?} needs Macrame's \
             lineage-resolved valid fold (U-2, 0.23.0) - folding the trunk would \
             answer with a different lineage's history, so nothing is answered"
        ));
    }
    let check_valid_trunk_commit = |oid: gix::ObjectId| -> Result<(), String> {
        if !valid {
            return Ok(());
        }
        let Some(tip) = branch_tip_id(repo, "main").ok().flatten() else {
            return Ok(());
        };
        let mut cursor = Some(tip);
        while let Some(current) = cursor {
            if current == oid {
                return Ok(());
            }
            let commit = repo.find_commit(current).map_err(|e| e.to_string())?;
            cursor = commit.parent_ids().next().map(|id| id.detach());
        }
        Err(format!(
            "ValidBranchNeedsU2: commit {oid} is outside the trunk's valid \
             history; folding the trunk would answer with another lineage's \
             history"
        ))
    };
    if let Some(address) = at {
        // Timestamp addresses restate the instant.
        if let Ok(normalized) = crate::api::normalize_timestamp(address) {
            return resolve_git_read(root, branch, &normalized, strict, None, valid);
        }
        if is_oid_hex(address) {
            let Some(commit) = gix::ObjectId::from_hex(address.as_bytes())
                .ok()
                .and_then(|oid| repo.find_commit(oid).ok())
            else {
                return Err(GitReadError::UnknownCommit {
                    lineage: branch.to_string(),
                    sha: address.to_string(),
                }
                .to_string());
            };
            let (fold_ts, _) = canonical_commit_time(&commit).map_err(internal)?;
            check_valid_trunk_commit(commit.id)?;
            return Ok(GitRead {
                commit: Some(commit.id),
                sha: Some(commit.id.to_string()),
                fold_ts,
                basis,
                address: false,
                fold_branch: branch.to_string(),
            });
        }
        match peel_commit_id(repo, address) {
            Ok(oid) => {
                let commit = repo.find_commit(oid).map_err(|e| e.to_string())?;
                let (fold_ts, _) = canonical_commit_time(&commit).map_err(internal)?;
                check_valid_trunk_commit(oid)?;
                let fold_branch = if repo.find_reference(address).is_ok() {
                    address.to_string()
                } else {
                    branch.to_string()
                };
                Ok(GitRead {
                    commit: Some(oid),
                    sha: Some(oid.to_string()),
                    fold_ts,
                    basis,
                    address: true,
                    fold_branch,
                })
            }
            Err(_) => {
                // Git-native marks and shadow checkpoints live under the
                // `refs/coderadar/*` namespace and resolve by their short
                // name in `at=` as well as by full ref name.
                let mut shadow = None;
                for prefix in [
                    crate::fs::git_write::MARKS_PREFIX,
                    crate::fs::git_write::CHECKPOINTS_PREFIX,
                ] {
                    let candidate = format!("{prefix}{address}");
                    if let Ok(oid) = peel_commit_id(repo, &candidate) {
                        shadow = Some(oid);
                        break;
                    }
                }
                if let Some(oid) = shadow {
                    let commit = repo.find_commit(oid).map_err(|e| e.to_string())?;
                    let (fold_ts, _) = canonical_commit_time(&commit).map_err(internal)?;
                    check_valid_trunk_commit(oid)?;
                    return Ok(GitRead {
                        commit: Some(oid),
                        sha: Some(oid.to_string()),
                        fold_ts,
                        basis,
                        address: true,
                        fold_branch: branch.to_string(),
                    });
                }
                Err(GitReadError::UnknownBranch {
                    name: address.to_string(),
                    tip: branch_tip_id(repo, branch)
                        .ok()
                        .flatten()
                        .map(|oid| oid.to_string()),
                }
                .to_string())
            }
        }
    } else {
        let target_micros = parse_rfc3339_epoch_micros(timestamp)
            .ok_or_else(|| format!("InvalidRequest: invalid timestamp {timestamp:?}"))?;
        let Some(tip) = branch_tip_id(repo, branch).map_err(|e| e.to_string())? else {
            // Unborn HEAD / no commit at all: empty history.
            return Ok(GitRead {
                commit: None,
                sha: None,
                fold_ts: timestamp.to_string(),
                basis,
                address: false,
                fold_branch: branch.to_string(),
            });
        };
        let mut chain: Vec<gix::Commit<'_>> = Vec::new();
        let mut cursor = Some(tip);
        while let Some(oid) = cursor {
            let commit = repo.find_commit(oid).map_err(|e| e.to_string())?;
            cursor = commit.parent_ids().next().map(|id| id.detach());
            chain.push(commit);
        }
        // Oldest first, matching commit_stamps ordering by timestamp; ties
        // keep parent order so the later commit wins at its own instant.
        chain.reverse();
        let mut stamps: Vec<(i128, usize, gix::ObjectId, String)> = Vec::new();
        for (index, commit) in chain.iter().enumerate() {
            let (stamp, micros) = canonical_commit_time(commit).map_err(internal)?;
            stamps.push((micros, index, commit.id, stamp));
        }
        stamps.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));
        let first_commit = stamps.first().map(|(_, _, id, _)| id.to_string());
        let picked = stamps
            .iter()
            .rfind(|(micros, _, _, _)| *micros <= target_micros);
        let Some((_, _, oid, _)) = picked else {
            return Err(GitReadError::BeforeHistory {
                lineage: branch.to_string(),
                instant: timestamp.to_string(),
                first_commit,
                horizon: "none".to_string(),
            }
            .to_string());
        };
        let commit = repo.find_commit(*oid).map_err(|e| e.to_string())?;
        let (fold_ts, _) = canonical_commit_time(&commit).map_err(internal)?;
        let _ = strict;
        Ok(GitRead {
            commit: Some(*oid),
            sha: Some(oid.to_string()),
            fold_ts,
            basis,
            address: false,
            fold_branch: branch.to_string(),
        })
    }
}

fn internal(message: String) -> String {
    message
}

/// Build a projection for a resolved historical read (unborn => empty).
pub fn projection_for_read(root: &Path, read: &GitRead) -> Result<GitProjection, String> {
    match read.commit {
        Some(oid) => projection_for_commit(root, oid),
        None => Ok(GitProjection {
            graph: Arc::new(resolve_projection(root, empty_projection())),
            files: BTreeMap::new(),
        }),
    }
}

/// Phase 3 removed the Macrame commit-history index; history reads always
/// take the Git-backed path when the project is a Git repository.
pub fn store_has_commit_history() -> bool {
    false
}

/// Projection for a commit sha string (from `ResolvedRead`).
pub fn projection_for_sha(root: &Path, sha: &str) -> Result<GitProjection, String> {
    let oid =
        gix::ObjectId::from_hex(sha.as_bytes()).map_err(|_| format!("unknown commit {sha:?}"))?;
    projection_for_commit(root, oid)
}

/// Batched `SourceRef`s over a Git projection, keyed by requested id.
pub fn source_refs_for_projection(
    root: &Path,
    projection: &GitProjection,
    entity_ids: &[String],
) -> HashMap<String, SourceRef> {
    let hist = GitHistory::open(root).ok();
    let mut out = HashMap::new();
    for requested in entity_ids {
        let Some(actual) = find_entity_id_in_projection(&projection.graph, requested) else {
            continue;
        };
        let Some(mut source) = source_ref_for_projection(hist.as_ref(), projection, &actual) else {
            continue;
        };
        source.id = actual;
        out.insert(requested.clone(), source);
    }
    out
}

/// Resolve the project root for history reads: indexed root, else cwd.
pub fn history_root() -> PathBuf {
    if let Some(root) = crate::INDEXED_ROOT.read().clone() {
        return root;
    }
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

/// Whether `root` is a Git worktree.
pub fn is_git_root(root: &Path) -> bool {
    root.join(".git").exists() && GitHistory::open(root).is_ok()
}

/// Ensure the blob bytes for `meta` are present in the process-local Git blob
/// cache so `blob_get(digest)` can serve them.
pub fn ensure_blob_cached(hist: &GitHistory, meta: &GitFileMeta) {
    let ok = GIT_BLOBS
        .lock()
        .ok()
        .is_some_and(|map| map.contains_key(&meta.digest));
    if ok {
        return;
    }
    if let Ok(bytes) = hist.blob(meta.blob.oid) {
        remember_blob(meta.digest.clone(), bytes);
    }
}

/// Build the `SourceRef` shape for one entity out of a Git projection.
pub fn source_ref_for_projection(
    hist: Option<&GitHistory>,
    projection: &GitProjection,
    entity_id: &str,
) -> Option<SourceRef> {
    let snap = &projection.graph;
    let (file_path, is_module, has_span, span, start_line, end_line, handler_id) =
        if let Some(m) = snap.modules.get(entity_id) {
            (
                normalize_rel(&m.path),
                true,
                false,
                ByteSpan::default(),
                0usize,
                0u64,
                None,
            )
        } else if let Some(f) = snap.functions.get(entity_id) {
            let file = file_path_for_entity(snap, entity_id, &f.parent_module);
            (file, false, true, f.span, f.line, f.exit_line as u64, None)
        } else if let Some(c) = snap.classes.get(entity_id) {
            let file = file_path_for_entity(snap, entity_id, &c.parent_module);
            (file, false, true, c.span, c.line, c.exit_line as u64, None)
        } else if let Some(i) = snap.imports.get(entity_id) {
            (
                file_path_from_entity_id(snap, entity_id),
                false,
                false,
                ByteSpan::default(),
                i.line,
                0u64,
                None,
            )
        } else if let Some(k) = snap.constants.get(entity_id) {
            (
                file_path_from_entity_id(snap, entity_id),
                false,
                true,
                k.span,
                0,
                0,
                None,
            )
        } else if let Some(t) = snap.type_aliases.get(entity_id) {
            (
                file_path_from_entity_id(snap, entity_id),
                false,
                true,
                t.span,
                0,
                0,
                None,
            )
        } else if snap.routes.contains_key(entity_id) {
            let r = snap.routes.get(entity_id)?;
            (
                r.file_path.clone(),
                false,
                false,
                ByteSpan::default(),
                0,
                0,
                Some(r.handler_id.clone()),
            )
        } else {
            return None;
        };
    let meta = projection.file_for(&file_path)?;
    if let Some(hist) = hist {
        ensure_blob_cached(hist, meta);
    }
    Some(SourceRef {
        id: entity_id.to_string(),
        file_path,
        digest: Some(meta.digest.clone()),
        span_start: span.start,
        span_end: span.end,
        has_span,
        full_file: is_module,
        start_line: start_line as u64,
        end_line,
        handler_id,
    })
}

fn file_path_from_entity_id(snap: &ProjectedGraph, entity_id: &str) -> String {
    snap.functions
        .get(entity_id)
        .map(|f| file_path_for_entity(snap, entity_id, &f.parent_module))
        .or_else(|| {
            snap.classes
                .get(entity_id)
                .map(|c| file_path_for_entity(snap, entity_id, &c.parent_module))
        })
        .unwrap_or_else(|| {
            entity_id
                .split("::")
                .next()
                .unwrap_or("")
                .replace('\\', "/")
        })
}

fn file_path_for_entity(snap: &ProjectedGraph, entity_id: &str, parent_module: &str) -> String {
    snap.modules
        .get(parent_module)
        .map(|m| normalize_rel(&m.path))
        .unwrap_or_else(|| {
            entity_id
                .split("::")
                .next()
                .unwrap_or("")
                .replace('\\', "/")
        })
}

/// Resolve an entity id in a projection using the same spelling/canonical
/// fallbacks as the live lookup path.
pub fn find_entity_id_in_projection(snap: &ProjectedGraph, id: &str) -> Option<String> {
    let canon = crate::canonical_lookup_id(id);
    if entity_exists_in(snap, id) {
        return Some(id.to_string());
    }
    if canon != id && entity_exists_in(snap, &canon) {
        return Some(canon);
    }
    crate::resolve_qualified_name(snap, &canon)
}

fn entity_exists_in(snap: &ProjectedGraph, id: &str) -> bool {
    snap.modules.contains_key(id)
        || snap.classes.contains_key(id)
        || snap.functions.contains_key(id)
        || snap.imports.contains_key(id)
        || snap.constants.contains_key(id)
        || snap.type_aliases.contains_key(id)
        || snap.routes.contains_key(id)
}

// ── History versions from Git path history ───────────────────────────────

#[derive(Clone, Debug)]
pub struct GitRenameHop {
    pub from: String,
    pub to: String,
    pub commit: String,
    pub similarity: Option<u16>,
}

#[derive(Clone, Debug)]
pub struct GitHistoryVersion {
    pub digest: String,
    pub valid_from: String,
    pub valid_to: String,
    pub open: bool,
    pub parent_digest: Option<String>,
    pub size_bytes: u64,
    pub line_count: u64,
    pub file: Option<String>,
    pub via_rename: Option<GitRenameHop>,
}

fn canonical_from_rfc3339(stamp: &str) -> Option<i128> {
    parse_rfc3339_epoch_micros(stamp)
}

/// Walk `.git` path history (following renames) and return the existing
/// `history_of` version shape, newest first.
pub fn git_history_of(root: &Path, file: &str) -> Result<Vec<GitHistoryVersion>, String> {
    let hist = GitHistory::open(root).map_err(|e| format!("{e}"))?;
    let path = file.strip_suffix("::module").unwrap_or(file);
    let path = PathBuf::from(path.replace('\\', "/"));
    let commits: Vec<PathCommit> = hist
        .path_history(&path, true)
        .map_err(|e| format!("history_of({file:?}) failed: {e}"))?;
    if commits.is_empty() {
        return Ok(Vec::new());
    }
    let head_tree = match hist.head().map_err(|e| e.to_string())? {
        Some(oid) => Some(hist.tree(oid).map_err(|e| e.to_string())?),
        None => None,
    };
    let final_present = head_tree
        .as_ref()
        .is_some_and(|tree| tree.contains_key(&path));
    // Deletion stamp: the first (newest) first-parent commit whose tree no
    // longer has the final path, when the file is gone from HEAD.
    let deleted_at = if final_present {
        None
    } else if let Some(head_oid) = hist.head().map_err(|e| e.to_string())? {
        let mut cursor = Some(head_oid);
        let mut deletion: Option<(String, i128)> = None;
        while let Some(oid) = cursor {
            let commit = hist.repo().find_commit(oid).map_err(|e| e.to_string())?;
            let tree = commit.tree().map_err(|e| e.to_string())?;
            let present = tree
                .lookup_entry_by_path(&path)
                .map_err(|e| e.to_string())?
                .is_some();
            cursor = commit.parent_ids().next().map(|id| id.detach());
            if present {
                break;
            }
            let (stamp, micros) = canonical_commit_time(&commit).map_err(internal)?;
            deletion = Some((stamp, micros));
        }
        deletion
    } else {
        None
    };

    struct RawVersion {
        pc_path: String,
        digest: String,
        stamp: String,
        micros: i128,
        size_bytes: u64,
        line_count: u64,
        via_rename: Option<GitRenameHop>,
    }
    let mut raw_newest: Vec<RawVersion> = Vec::new();
    let mut pending_hop: Option<GitRenameHop> = None;
    for pc in commits {
        let via_rename = pending_hop.take();
        let bytes = hist.blob(pc.oid).map_err(|e| e.to_string())?;
        remember_blob(pc.digest.clone(), bytes.clone());
        let stamp = canonical_from_rfc3339(&pc.committer_ts)
            .map(format_micros_zulu)
            .unwrap_or_else(|| pc.committer_ts.clone());
        let micros = parse_rfc3339_epoch_micros(&stamp).unwrap_or(0);
        let path_text = normalize_rel(&pc.path);
        if let Some(old) = &pc.old_path {
            pending_hop = Some(GitRenameHop {
                from: format!("{}::module", normalize_rel(old)),
                to: format!("{path_text}::module"),
                commit: pc.commit.clone(),
                similarity: pc.similarity,
            });
        }
        let line_count = line_count_of(&bytes);
        raw_newest.push(RawVersion {
            pc_path: path_text,
            digest: pc.digest,
            stamp,
            micros,
            size_bytes: bytes.len() as u64,
            line_count,
            via_rename,
        });
    }
    // Process oldest -> newest to assign nudged contiguous stamps.
    let mut raw: Vec<RawVersion> = raw_newest.into_iter().rev().collect();
    let mut prev_micros: Option<i128> = None;
    for version in &mut raw {
        let mut micros = version.micros;
        if let Some(prev) = prev_micros {
            if micros <= prev {
                micros = prev + 1;
            }
        }
        version.micros = micros;
        version.stamp = format_micros_zulu(micros);
        prev_micros = Some(micros);
    }
    // Newest first again for parents/intervals.
    raw.reverse();
    let mut out: Vec<GitHistoryVersion> = Vec::with_capacity(raw.len());
    for version in raw {
        out.push(GitHistoryVersion {
            digest: version.digest,
            valid_from: version.stamp,
            valid_to: TS_OPEN.to_string(),
            open: true,
            parent_digest: None,
            size_bytes: version.size_bytes,
            line_count: version.line_count,
            file: Some(version.pc_path),
            via_rename: version.via_rename,
        });
    }
    for i in 1..out.len() {
        let start = out[i - 1].valid_from.clone();
        out[i].valid_to = start;
        out[i].open = false;
        let parent = out[i].digest.clone();
        out[i - 1].parent_digest = Some(parent);
    }
    if !final_present {
        if let Some(head) = out.first_mut() {
            head.open = false;
            if let Some((stamp, _micros)) = &deleted_at {
                head.valid_to = stamp.clone();
            }
        }
    }
    Ok(out)
}

// ── changes_between directly over Git trees ──────────────────────────────

type SpanHash = (String, Option<u64>, Option<u64>, Option<u64>);

fn hash_span_in(snap: &ProjectedGraph, id: &str) -> Option<SpanHash> {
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

fn look_up_hash(snap: &ProjectedGraph, raw: &str) -> Option<SpanHash> {
    let canon = crate::canonical_lookup_id(raw);
    hash_span_in(snap, raw)
        .or_else(|| {
            if canon != raw {
                hash_span_in(snap, &canon)
            } else {
                None
            }
        })
        .or_else(|| {
            crate::resolve_qualified_name(snap, &canon)
                .and_then(|resolved| hash_span_in(snap, &resolved))
        })
}

fn all_ids(snap: &ProjectedGraph) -> Vec<String> {
    let mut ids: Vec<String> = Vec::new();
    ids.extend(snap.modules.keys().cloned());
    ids.extend(snap.classes.keys().cloned());
    ids.extend(snap.functions.keys().cloned());
    ids.extend(snap.imports.keys().cloned());
    ids.extend(snap.constants.keys().cloned());
    ids.extend(snap.type_aliases.keys().cloned());
    ids.extend(snap.routes.keys().cloned());
    ids
}

fn span_of_entry(entry: &Value) -> Option<Vec<u64>> {
    let start = entry.get("start_line")?.as_u64()?;
    let end = entry.get("end_line")?.as_u64()?;
    Some(vec![start, end])
}

fn hex_of(value: Option<u64>) -> Value {
    match value {
        Some(v) => Value::String(format!("{v:x}")),
        None => Value::Null,
    }
}

/// Git-tree implementation of `changes_between` with the existing report shape.
pub fn changes_between_git(
    root: &Path,
    t1: &str,
    t2: &str,
    scope: Option<&str>,
    branch: &str,
    valid: bool,
) -> Result<Value, String> {
    let start = crate::api::normalize_timestamp(t1)?;
    let end = crate::api::normalize_timestamp(t2)?;
    if start > end {
        return Err(format!(
            "InvalidRequest: empty window: t1 '{t1}' sorts after t2 '{t2}' once normalized."
        ));
    }
    let r1 = resolve_git_read(root, branch, &start, false, None, valid)?;
    let r2 = resolve_git_read(root, branch, &end, false, None, valid)?;
    let p1 = projection_for_read(root, &r1)?;
    let p2 = projection_for_read(root, &r2)?;
    let mut ever: BTreeSet<String> = BTreeSet::new();
    ever.extend(all_ids(&p1.graph));
    ever.extend(all_ids(&p2.graph));
    let mut groups: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for raw in &ever {
        groups
            .entry(crate::canonical_lookup_id(raw))
            .or_default()
            .push(raw.clone());
    }
    let normalized_groups = groups
        .values()
        .filter(|raws| {
            let set: BTreeSet<&String> = raws.iter().collect();
            set.len() > 1
        })
        .count();
    let normalized_ids = normalized_groups > 0;
    if let Some(scope) = scope {
        if scope.contains("::") {
            let cscope = crate::canonical_lookup_id(scope);
            groups.retain(|cid, _| cid == &cscope || cid.starts_with(&cscope));
        } else {
            let head = scope.replace('\\', "/");
            groups.retain(|cid, _| cid.split("::").next().unwrap_or("") == head);
        }
    }
    let side_entry = |raws: &[String], snap: &ProjectedGraph| -> Option<Value> {
        let found: Vec<(String, SpanHash)> = raws
            .iter()
            .filter_map(|raw| look_up_hash(snap, raw).map(|hit| (raw.clone(), hit)))
            .collect();
        if found.is_empty() {
            return None;
        }
        let chosen = found
            .iter()
            .find(|(raw, hit)| hit.0 == *raw)
            .or_else(|| found.first())?;
        let hit = &chosen.1;
        Some(json!({
            "id": hit.0,
            "content_hash": hit.1,
            "start_line": hit.2,
            "end_line": hit.3,
        }))
    };
    let mut added = Vec::new();
    let mut removed = Vec::new();
    let mut modified = Vec::new();
    let mut moved = Vec::new();
    let mut uncompared = Vec::new();
    let mut t1_only: BTreeMap<String, (String, Value)> = BTreeMap::new();
    let mut t2_only: BTreeMap<String, (String, Value)> = BTreeMap::new();
    let mut unmodified = 0u64;
    for (cid, raws) in &groups {
        let before = side_entry(raws, &p1.graph);
        let after = side_entry(raws, &p2.graph);
        match (before, after) {
            (Some(before), Some(after)) => {
                let hb = before.get("content_hash").and_then(Value::as_u64);
                let ha = after.get("content_hash").and_then(Value::as_u64);
                let display = after
                    .get("id")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                if hb.is_none() && ha.is_none() {
                    uncompared.push(json!({"id": display}));
                } else if hb.is_some() && ha == hb {
                    let sb = span_of_entry(&before);
                    let sa = span_of_entry(&after);
                    if sb.is_some() && sa.is_some() && sb != sa {
                        moved.push(json!({
                            "id": display,
                            "content_hash": hex_of(ha),
                            "span_before": sb,
                            "span_after": sa,
                        }));
                    } else {
                        unmodified += 1;
                    }
                } else {
                    modified.push(json!({
                        "id": display,
                        "hash_before": hex_of(hb),
                        "hash_after": hex_of(ha),
                        "span_before": span_of_entry(&before),
                        "span_after": span_of_entry(&after),
                    }));
                }
            }
            (Some(before), None) => {
                let display = before
                    .get("id")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                t1_only.insert(cid.clone(), (display, before));
            }
            (None, Some(after)) => {
                let display = after
                    .get("id")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                t2_only.insert(cid.clone(), (display, after));
            }
            (None, None) => {}
        }
    }
    let mut by_hash_before: BTreeMap<u64, Vec<String>> = BTreeMap::new();
    let mut by_hash_after: BTreeMap<u64, Vec<String>> = BTreeMap::new();
    for (cid, (_, entry)) in &t1_only {
        if let Some(hash) = entry.get("content_hash").and_then(Value::as_u64) {
            by_hash_before.entry(hash).or_default().push(cid.clone());
        }
    }
    for (cid, (_, entry)) in &t2_only {
        if let Some(hash) = entry.get("content_hash").and_then(Value::as_u64) {
            by_hash_after.entry(hash).or_default().push(cid.clone());
        }
    }
    let mut paired: BTreeSet<String> = BTreeSet::new();
    for (digest, cids) in &by_hash_before {
        let Some(others) = by_hash_after.get(digest) else {
            continue;
        };
        if cids.len() == 1 && others.len() == 1 && others[0] != cids[0] {
            let cid_b = &cids[0];
            let cid_a = &others[0];
            let (id_b, entry_b) = &t1_only[cid_b];
            let (id_a, entry_a) = &t2_only[cid_a];
            moved.push(json!({
                "id_before": id_b,
                "id_after": id_a,
                "content_hash": hex_of(Some(*digest)),
                "span_before": span_of_entry(entry_b),
                "span_after": span_of_entry(entry_a),
            }));
            paired.insert(cid_b.clone());
            paired.insert(cid_a.clone());
        }
    }
    for (cid, (display_id, entry)) in &t1_only {
        if paired.contains(cid) {
            continue;
        }
        removed.push(json!({
            "id": display_id,
            "content_hash": hex_of(entry.get("content_hash").and_then(Value::as_u64)),
            "span": span_of_entry(entry),
        }));
    }
    for (cid, (display_id, entry)) in &t2_only {
        if paired.contains(cid) {
            continue;
        }
        added.push(json!({
            "id": display_id,
            "content_hash": hex_of(entry.get("content_hash").and_then(Value::as_u64)),
            "span": span_of_entry(entry),
        }));
    }
    let store_path = crate::fs::strip_verbatim_prefix(crate::coldstart::store_db_path(root));
    let root_abs = crate::fs::strip_verbatim_prefix(
        root.canonicalize().unwrap_or_else(|_| root.to_path_buf()),
    );
    Ok(json!({
        "store": store_path.to_string_lossy(),
        "root": root_abs.to_string_lossy(),
        "branch": branch,
        "t1": start,
        "t2": end,
        "scope": scope,
        "normalized_ids": normalized_ids,
        "normalized_groups": normalized_groups,
        "added": added,
        "removed": removed,
        "modified": modified,
        "moved": moved,
        "uncompared": uncompared,
        "counts": {
            "added": added_len(&added),
            "removed": added_len(&removed),
            "modified": added_len(&modified),
            "moved": added_len(&moved),
            "uncompared": added_len(&uncompared),
        },
        "unmodified": unmodified,
        "predates": {"t1": false, "t2": false},
    }))
}

fn added_len(items: &[Value]) -> usize {
    items.len()
}

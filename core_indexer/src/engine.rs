//! Per-project engine instances, generation publication and writer permits.
//!
//! One `Engine` owns a canonical project root, its effective configuration,
//! a published `Generation` behind a short lock, a writer-owned `CodeGraph`
//! and a root-keyed write permit. Readers capture one generation and never
//! touch a long-lived lock; writers build privately and publish once.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock, Weak};

use parking_lot::{Mutex, RwLock};
use serde_json::{json, Value};

use crate::api;
use crate::graph::{CodeGraph, GraphConfig};
use crate::mutation::{MutationEngine, MutationPlan};
use crate::types::ProjectedGraph;

/// A published immutable generation: everything a read needs, captured once.
pub struct Generation {
    /// Canonical project root.
    pub root: PathBuf,
    /// The projected graph snapshot.
    pub projection: Arc<ProjectedGraph>,
    /// Effective configuration for this generation.
    pub config: Arc<GraphConfig>,
    /// Normalized effective configuration JSON.
    pub config_json: Value,
    /// BLAKE3 fingerprint of [`config_json`].
    pub config_fingerprint: [u8; 32],
    /// Ledger revision, when known.
    pub revision: Option<i64>,
    /// Unix seconds of the last commit.
    pub indexed_at: f64,
    /// Per-graph monotonic commit epoch.
    pub epoch: u64,
    /// Disposable cache path for this root.
    pub store_path: PathBuf,
    lexical: OnceLock<Arc<crate::lexical::LexicalIndex>>,
}

impl Generation {
    /// Lexical BM25 index for this generation, built lazily once.
    pub fn lexical_index(&self) -> Arc<crate::lexical::LexicalIndex> {
        Arc::clone(
            self.lexical
                .get_or_init(|| Arc::new(crate::lexical::LexicalIndex::build(&self.projection))),
        )
    }
}

struct WriterState {
    graph: CodeGraph,
    revision: Option<i64>,
}

/// One engine per project (effective configuration) with a shared root write
/// permit and atomic generation publication.
pub struct Engine {
    root: PathBuf,
    config: Arc<GraphConfig>,
    config_json: Value,
    fingerprint: [u8; 32],
    store_path: PathBuf,
    publication: RwLock<Option<Arc<Generation>>>,
    writer: Mutex<Option<WriterState>>,
    write_permit: Arc<Mutex<()>>,
    plans: Mutex<HashMap<String, MutationPlan>>,
    config_file: Option<PathBuf>,
}

type RootPermitMap = HashMap<String, Weak<Mutex<()>>>;
type EngineKey = (String, [u8; 32]);
type EngineMap = HashMap<EngineKey, Weak<Engine>>;

static ROOT_PERMITS: OnceLock<Mutex<RootPermitMap>> = OnceLock::new();
static ENGINES: OnceLock<Mutex<EngineMap>> = OnceLock::new();

fn root_key_registry() -> &'static Mutex<RootPermitMap> {
    ROOT_PERMITS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn engine_registry() -> &'static Mutex<EngineMap> {
    ENGINES.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Filesystem-normalized canonical root (Windows verbatim prefix stripped).
pub fn canonical_root(path: &Path) -> PathBuf {
    let stripped = crate::fs::strip_verbatim_prefix(path.to_path_buf());
    let canonical = std::fs::canonicalize(&stripped).unwrap_or(stripped);
    crate::fs::strip_verbatim_prefix(canonical)
}

/// Comparison key for canonical roots: Windows paths compare case-insensitively.
pub fn root_key(root: &Path) -> String {
    let canonical = canonical_root(root);
    let text = canonical.to_string_lossy();
    if cfg!(windows) {
        text.to_lowercase()
    } else {
        text.into_owned()
    }
}

fn root_write_permit(key: &str) -> Arc<Mutex<()>> {
    let mut map = root_key_registry().lock();
    map.retain(|_, weak| weak.strong_count() > 0);
    if let Some(existing) = map.get(key).and_then(Weak::upgrade) {
        return existing;
    }
    let permit = Arc::new(Mutex::new(()));
    map.insert(key.to_string(), Arc::downgrade(&permit));
    permit
}

/// One permit per canonical root shared by every engine for that root.
pub fn write_permit_for(root: &Path) -> Arc<Mutex<()>> {
    root_write_permit(&root_key(root))
}

fn find_engine(key: &EngineKey) -> Option<Arc<Engine>> {
    let map = engine_registry().lock();
    map.get(key).and_then(Weak::upgrade)
}

impl Engine {
    /// Open (or reuse) the resident engine for `root`.
    ///
    /// `config_file` overrides `<root>/.coderadar.toml` when present (a
    /// relative path resolves against `root`). Matching effective configs
    /// reuse the resident engine; different effective configs get their own
    /// engine that still shares the root's write permit.
    pub fn open(
        root: &Path,
        config_file: Option<&Path>,
        ensure_index: bool,
    ) -> Result<Arc<Engine>, String> {
        let root = canonical_root(root);
        let config_file = config_file.map(|file| {
            if file.is_relative() {
                root.join(file)
            } else {
                file.to_path_buf()
            }
        });
        let loaded = match &config_file {
            Some(path) => crate::config_activation::load_file_config(path)?,
            None => crate::config_activation::load_root_config(&root)?,
        };
        let key_root = root_key(&root);
        let key = (key_root.clone(), loaded.fingerprint);

        // Warm fast path: an engine that already published its generation
        // needs no root write permit, so opening a warm root does not queue
        // behind a running reindex or mutation on that root.
        if let Some(existing) = find_engine(&key) {
            if existing.capture().is_some() {
                return Ok(existing);
            }
        }

        let permit = root_write_permit(&key_root);
        let _permit_guard = permit.lock();
        if let Some(existing) = find_engine(&key) {
            existing.ensure_loaded_locked(ensure_index, &loaded)?;
            return Ok(existing);
        }

        let engine = Arc::new(Engine {
            root: root.clone(),
            config: Arc::clone(&loaded.config),
            config_json: loaded.effective_json.clone(),
            fingerprint: loaded.fingerprint,
            store_path: crate::cache::cache_path(&root),
            publication: RwLock::new(None),
            writer: Mutex::new(None),
            write_permit: Arc::clone(&permit),
            plans: Mutex::new(HashMap::new()),
            config_file,
        });
        {
            let mut map = engine_registry().lock();
            map.retain(|_, weak| weak.strong_count() > 0);
            map.insert(key, Arc::downgrade(&engine));
        }
        // The root permit is already held: load without re-locking it.
        engine.ensure_loaded_locked(ensure_index, &loaded)?;
        Ok(engine)
    }

    /// The canonical project root.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Effective configuration for this engine.
    pub fn config(&self) -> &Arc<GraphConfig> {
        &self.config
    }

    /// Normalized effective configuration JSON.
    pub fn config_json(&self) -> &Value {
        &self.config_json
    }

    /// Cache configuration fingerprint.
    pub fn config_fingerprint(&self) -> [u8; 32] {
        self.fingerprint
    }

    /// Explicit config override path, when one was supplied.
    pub fn config_file(&self) -> Option<&Path> {
        self.config_file.as_deref()
    }

    /// Disposable cache path for this root.
    pub fn store_path(&self) -> &Path {
        &self.store_path
    }

    /// Shared per-root write permit.
    pub fn write_permit(&self) -> Arc<Mutex<()>> {
        Arc::clone(&self.write_permit)
    }

    /// Whether the root writer is currently free (non-blocking probe).
    pub fn writer_idle(&self) -> bool {
        self.write_permit
            .try_lock()
            .map(|guard| {
                drop(guard);
                true
            })
            .unwrap_or(false)
    }

    /// Wait until the root writer permit is free (basic quiesce primitive;
    /// watcher/provenance drain joins this seam in milestone M4).
    pub fn quiesce_writer(&self) {
        let _permit = self.write_permit.lock();
    }

    /// Capture the current generation with one short publication read.
    pub fn capture(&self) -> Option<Arc<Generation>> {
        self.publication.read().clone()
    }

    fn ensure_loaded_locked(
        &self,
        _ensure_index: bool,
        _loaded: &crate::config_activation::LoadedConfig,
    ) -> Result<(), String> {
        if self.publication.read().is_some() {
            return Ok(());
        }
        let (graph, revision) = self.build_worktree_graph()?;
        let mut writer = self.writer.lock();
        *writer = Some(WriterState { graph, revision });
        self.publish_locked(writer.as_ref());
        Ok(())
    }

    fn build_worktree_graph(&self) -> Result<(CodeGraph, Option<i64>), String> {
        let projection = crate::git_graph::projection_for_worktree_with_config(
            &self.root,
            &self.config,
            self.fingerprint,
        )?;
        let graph = CodeGraph::new_with_root((*self.config).clone(), self.root.clone());
        graph.commit_projection((*projection.graph).clone());
        Ok((graph, None))
    }

    fn make_generation(&self, state: &WriterState) -> Arc<Generation> {
        Arc::new(Generation {
            root: self.root.clone(),
            projection: state.graph.snapshot(),
            config: Arc::clone(&self.config),
            config_json: self.config_json.clone(),
            config_fingerprint: self.fingerprint,
            revision: state.revision,
            indexed_at: state.graph.indexed_at(),
            epoch: state.graph.epoch(),
            store_path: self.store_path.clone(),
            lexical: OnceLock::new(),
        })
    }

    fn publish_locked(&self, state: Option<&WriterState>) {
        if let Some(state) = state {
            *self.publication.write() = Some(self.make_generation(state));
        }
    }

    fn require_state(guard: &mut Option<WriterState>) -> Result<&mut WriterState, String> {
        guard
            .as_mut()
            .ok_or_else(|| "No graph loaded — run coderadar init first".to_string())
    }

    fn analyze_reindex_report(
        &self,
        reuse_cache: bool,
        reason: &str,
        load_error: Option<String>,
    ) -> Result<(CodeGraph, Option<i64>, Value), String> {
        let root_text = self.root.to_string_lossy().to_string();
        let (graph, outcome) = crate::analyze_graph_with_options(
            &root_text,
            false,
            &[],
            &self.config,
            self.fingerprint,
            reuse_cache,
        )?;
        let mut report = json!({
            "path": "analyze",
            "reason": reason,
            "root": root_text,
            "store": self.store_path.to_string_lossy(),
            "files_indexed": outcome.files_indexed,
            "entities_extracted": outcome.total_entities,
            "extraction_failures": outcome.failures.clone(),
            "panicked_workers": outcome.panicked_workers,
            "blobs_stored": outcome.blobs_stored,
            "blobs_skipped_oversize": outcome.blobs_skipped_oversize,
            "blobs_skipped_excluded": outcome.blobs_skipped_excluded,
            "blobs_bytes": outcome.blobs_bytes,
        });
        if let Some(error) = load_error {
            report["load_error"] = json!(error);
        }
        Ok((graph, None, report))
    }

    fn warm_reindex_report(&self) -> Result<(CodeGraph, Option<i64>, Value), String> {
        let projection = crate::git_graph::projection_for_worktree_with_config(
            &self.root,
            &self.config,
            self.fingerprint,
        )?;
        let graph = CodeGraph::new_with_root((*self.config).clone(), self.root.clone());
        graph.commit_projection((*projection.graph).clone());

        let stale = match std::fs::metadata(&self.store_path).and_then(|meta| meta.modified()) {
            Ok(stamp) => {
                crate::api::stale_cold_files(&self.root, stamp, &self.config.project.exclude)
            }
            Err(_) => Vec::new(),
        };
        let mut updated = Vec::new();
        let mut failed = Vec::new();
        let mut failures = Vec::new();
        for path in &stale {
            match graph.update_file(path, None, None) {
                Ok(outcome) => {
                    let quality = match outcome.parse_quality {
                        crate::types::ParseQuality::Clean => "clean",
                        crate::types::ParseQuality::Partial => "partial",
                        crate::types::ParseQuality::Tainted => "tainted",
                        crate::types::ParseQuality::Deferred => "deferred",
                    };
                    updated.push(json!({
                        "path": path,
                        "fully_applied": outcome.parse_errors == 0,
                        "parse_quality": quality,
                    }));
                }
                Err(error) => {
                    failures.push(format!("{path}: {error}"));
                    failed.push(json!({"path": path, "error": error}));
                }
            }
        }
        let snap = graph.snapshot();
        let stats = api::stats(&snap);
        let count = |key: &str| stats.get(key).and_then(Value::as_u64).unwrap_or(0);
        let files_indexed = count("file_count");
        let entities_extracted = [
            "functions",
            "classes",
            "imports",
            "constants",
            "type_aliases",
        ]
        .iter()
        .map(|key| count(key))
        .sum::<u64>();
        let report = json!({
            "path": "load",
            "reason": "warm-cache",
            "root": self.root.to_string_lossy(),
            "store": self.store_path.to_string_lossy(),
            "fresh": stale.is_empty(),
            "stale": stale,
            "updated": updated,
            "failed": failed,
            "stats": stats,
            "files_indexed": files_indexed,
            "entities_extracted": entities_extracted,
            "extraction_failures": failures,
        });
        Ok((graph, None, report))
    }

    fn reindex_graph_report(&self, full: bool) -> Result<(CodeGraph, Option<i64>, Value), String> {
        if full {
            return self.analyze_reindex_report(false, "full", None);
        }
        if !self.store_path.is_file() {
            return self.analyze_reindex_report(true, "no-cache", None);
        }
        let bytes = match std::fs::read(&self.store_path) {
            Ok(bytes) => bytes,
            Err(error) => {
                return self.analyze_reindex_report(
                    true,
                    "cache-load-failed",
                    Some(error.to_string()),
                );
            }
        };
        match crate::cache::decode(&bytes, self.fingerprint, crate::cache::EXTRACTOR_VERSION) {
            Ok(_) => self.warm_reindex_report(),
            Err(crate::cache::CacheError::FingerprintMismatch) => {
                self.analyze_reindex_report(true, "config-changed", None)
            }
            Err(error) => {
                self.analyze_reindex_report(true, "cache-load-failed", Some(error.to_string()))
            }
        }
    }

    /// Replace the graph with a freshly built worktree projection. The build
    /// runs privately under the writer permit; readers keep serving the old
    /// generation until publication swaps once.
    pub fn reindex_with_hook(
        &self,
        with_embeddings: bool,
        full: bool,
        before_publish: impl FnOnce(),
    ) -> Result<Value, String> {
        let _permit = self.write_permit.lock();
        let (graph, revision, report) = self.reindex_graph_report(full)?;
        before_publish();
        let stats = api::stats(&graph.snapshot());
        {
            let mut writer = self.writer.lock();
            *writer = Some(WriterState { graph, revision });
            self.publish_locked(writer.as_ref());
        }
        drop(_permit);
        let mut value = json!({
            "files_indexed": report.get("files_indexed").cloned().unwrap_or(json!(0)),
            "entities_extracted": report.get("entities_extracted").cloned().unwrap_or(json!(0)),
            "extraction_failures": report.get("extraction_failures").cloned().unwrap_or(json!(0)),
            "stats": stats,
            "coldstart": report,
        });
        if with_embeddings {
            value["embeddings"] = self.compute_embeddings(None, 32, false)?;
        }
        Ok(value)
    }

    /// Rebuild or refresh this project's index.
    pub fn reindex(&self, with_embeddings: bool, full: bool) -> Result<Value, String> {
        self.reindex_with_hook(with_embeddings, full, || {})
    }

    /// Canonical entity id form for this engine's root.
    pub fn canonical_entity_id(&self, entity_id: &str) -> String {
        crate::canonical_entity_id_with_root(entity_id, &self.root)
    }

    /// Run `f` while holding this root's write permit.
    pub fn with_write_permit<T>(
        &self,
        f: impl FnOnce(&Engine) -> Result<T, String>,
    ) -> Result<T, String> {
        let _permit = self.write_permit.lock();
        f(self)
    }

    fn make_mutation_engine(&self) -> MutationEngine {
        MutationEngine::new(self.config.mutation.clone()).with_project_root(&self.root)
    }

    fn stash_plan(&self, plan: MutationPlan) -> (String, Value) {
        let id = plan.id.clone();
        let value = api::plan_json(&plan);
        self.plans.lock().insert(id.clone(), plan);
        (id, value)
    }

    /// Plan a body replacement on this engine without applying it.
    pub fn plan_replace_body(
        &self,
        entity_id: &str,
        new_body: &str,
        expected_hash: Option<String>,
        dry_run: bool,
        snap: &ProjectedGraph,
    ) -> Result<(String, Value), String> {
        let plan = self
            .make_mutation_engine()
            .plan_body_replacement(entity_id, new_body, expected_hash, dry_run, snap)
            .map_err(mutation_error)?;
        Ok(self.stash_plan(plan))
    }

    /// Plan a signature update on this engine without applying it.
    pub fn plan_update_signature(
        &self,
        entity_id: &str,
        new_signature: &str,
        inject_defaults: bool,
        dry_run: bool,
        snap: &ProjectedGraph,
    ) -> Result<(String, Value), String> {
        let plan = self
            .make_mutation_engine()
            .plan_signature_update(
                entity_id,
                new_signature,
                &HashMap::new(),
                inject_defaults,
                dry_run,
                snap,
            )
            .map_err(mutation_error)?;
        Ok(self.stash_plan(plan))
    }

    /// Plan a rename on this engine without applying it.
    pub fn plan_rename(
        &self,
        entity_id: &str,
        new_name: &str,
        dry_run: bool,
        snap: &ProjectedGraph,
    ) -> Result<(String, Value), String> {
        let plan = self
            .make_mutation_engine()
            .plan_rename(entity_id, new_name, false, dry_run, snap)
            .map_err(mutation_error)?;
        Ok(self.stash_plan(plan))
    }

    /// Plan entity creation on this engine without applying it.
    pub fn plan_create_entity(
        &self,
        target_file: &str,
        anchor: &str,
        code: &str,
        dry_run: bool,
        snap: &ProjectedGraph,
    ) -> Result<(String, Value), String> {
        let plan = self
            .make_mutation_engine()
            .plan_create_entity(target_file, anchor, code, dry_run, snap)
            .map_err(mutation_error)?;
        Ok(self.stash_plan(plan))
    }

    /// Apply a previously planned mutation from this engine's plan table.
    pub fn apply_plan_context_session(
        &self,
        id: &str,
        target: Option<&str>,
        session_id: Option<&str>,
    ) -> Result<Value, String> {
        let plan = self
            .plans
            .lock()
            .remove(id)
            .ok_or_else(|| format!("MutationFailed: unknown plan {id:?}"))?;
        let mut files: Vec<String> = plan.affected_files.clone();
        for edit in &plan.edits {
            if !files.contains(&edit.file) {
                files.push(edit.file.clone());
            }
        }
        let pre_bytes = crate::okf::provenance::capture_pre_files_with_root(&files, &self.root);
        let mut engine = self.make_mutation_engine();
        let result = engine.apply(&plan);
        let disk_status = format!("{:?}", result.disk_status);
        let mut value = serde_json::to_value(&result).map_err(|e| mutation_error(e.to_string()))?;
        let targets: Vec<String> = target.map(|id| vec![id.to_string()]).unwrap_or_default();
        let outcome = crate::okf::provenance::record_mutation_with_config(
            &self.root,
            &self.config.okfgraph,
            &crate::okf::provenance::MutationOutcome {
                tool: &plan.tool,
                targets,
                affected_files: files,
                pre_bytes,
                post_bytes: std::collections::BTreeMap::new(),
                disk_status: &disk_status,
                rationale: None,
                session_id,
            },
        );
        crate::okf::provenance::attach_report_with_enabled(
            &mut value,
            outcome,
            self.config.okfgraph.enabled,
        )?;
        Ok(value)
    }

    /// Sync one file into the graph, from `content` or from disk.
    pub fn update_file_session(
        &self,
        file_path: &str,
        content: Option<&str>,
        session_id: Option<&str>,
    ) -> Result<Value, String> {
        let files = vec![file_path.to_string()];
        let pre_bytes = crate::okf::provenance::capture_pre_files_with_root(&files, &self.root);
        let _permit = self.write_permit.lock();
        let outcome = {
            let mut writer = self.writer.lock();
            let state = Self::require_state(&mut writer)?;
            match state.graph.update_file(file_path, content, None) {
                Ok(outcome) => {
                    self.publish_locked(writer.as_ref());
                    Ok(outcome)
                }
                Err(error) => Err(format!("EngineError: {error}")),
            }
        };
        let outcome = match outcome {
            Ok(outcome) => outcome,
            Err(error) => {
                let mut scratch = Value::Null;
                let outcome = crate::okf::provenance::record_mutation_with_config(
                    &self.root,
                    &self.config.okfgraph,
                    &crate::okf::provenance::MutationOutcome {
                        tool: "update_file",
                        targets: Vec::new(),
                        affected_files: files,
                        pre_bytes,
                        post_bytes: std::collections::BTreeMap::new(),
                        disk_status: "Restored",
                        rationale: None,
                        session_id,
                    },
                );
                let _ = crate::okf::provenance::attach_report_with_enabled(
                    &mut scratch,
                    outcome,
                    self.config.okfgraph.enabled,
                );
                return Err(error);
            }
        };
        let applied = outcome.update_error.is_none();
        let quality = match outcome.parse_quality {
            crate::types::ParseQuality::Clean => "clean",
            crate::types::ParseQuality::Partial => "partial",
            crate::types::ParseQuality::Tainted => "tainted",
            crate::types::ParseQuality::Deferred => "deferred",
        };
        let mut value = json!({
            "fully_applied": outcome.parse_errors == 0,
            "entities_added": outcome.entities_added,
            "entities_removed": outcome.entities_removed,
            "affected_files": outcome.affected_files,
            "source_hash": outcome.source_hash,
            "update_error": outcome.update_error,
            "persistence_error": outcome.persistence_error,
            "blob_error": outcome.blob_error,
            "parse_quality": quality,
            "parse_errors": outcome.parse_errors,
            "elapsed_ms": outcome.elapsed_ms,
            "changed_symbols": outcome.changed_symbols.iter().map(|s| json!({
                "kind": s.kind,
                "operation": s.operation,
                "id": s.id,
                "name": s.name,
                "line": s.line,
            })).collect::<Vec<_>>(),
            "new_unresolved": outcome.new_unresolved,
            "newly_resolved": outcome.newly_resolved,
            "epoch_before": outcome.epoch_before,
            "epoch_after": outcome.epoch_after,
            "observed_at": outcome.observed_at,
            "source": outcome.source,
            "lineage": outcome.lineage,
            "blobs_stored": outcome.blobs_stored,
            "blobs_skipped_oversize": outcome.blobs_skipped_oversize,
            "blobs_skipped_excluded": outcome.blobs_skipped_excluded,
            "blobs_bytes": outcome.blobs_bytes,
        });
        let post_bytes = if applied {
            crate::okf::provenance::capture_post_files_with_root(&files, &self.root)
        } else {
            std::collections::BTreeMap::new()
        };
        let outcome = crate::okf::provenance::record_mutation_with_config(
            &self.root,
            &self.config.okfgraph,
            &crate::okf::provenance::MutationOutcome {
                tool: "update_file",
                targets: Vec::new(),
                affected_files: files,
                pre_bytes,
                post_bytes,
                disk_status: if applied { "Installed" } else { "Restored" },
                rationale: None,
                session_id,
            },
        );
        crate::okf::provenance::attach_report_with_enabled(
            &mut value,
            outcome,
            self.config.okfgraph.enabled,
        )?;
        Ok(value)
    }

    /// Sync one file as an observation write.
    pub fn update_file_observed(
        &self,
        file_path: &str,
        content: Option<&str>,
        source: &str,
        lineage: Option<&str>,
    ) -> Result<Value, String> {
        let observation = crate::storage::ObservationSource {
            source,
            tool: None,
            plan_id: None,
            attempt_id: None,
            lineage,
        };
        let _permit = self.write_permit.lock();
        let mut writer = self.writer.lock();
        let state = Self::require_state(&mut writer)?;
        let outcome = state
            .graph
            .update_file_observed(file_path, content, None, &observation)
            .map_err(|e| format!("EngineError: {e}"))?;
        self.publish_locked(writer.as_ref());
        let quality = match outcome.parse_quality {
            crate::types::ParseQuality::Clean => "clean",
            crate::types::ParseQuality::Partial => "partial",
            crate::types::ParseQuality::Tainted => "tainted",
            crate::types::ParseQuality::Deferred => "deferred",
        };
        Ok(json!({
            "fully_applied": outcome.parse_errors == 0,
            "source_hash": outcome.source_hash,
            "entities_added": outcome.entities_added,
            "entities_removed": outcome.entities_removed,
            "affected_files": outcome.affected_files,
            "parse_quality": quality,
            "parse_errors": outcome.parse_errors,
            "observed_at": outcome.observed_at,
        }))
    }

    /// Drop a file's entities. Returns the canonical file spelling and count.
    pub fn remove_file_observed(
        &self,
        file_path: &str,
        lineage: Option<&str>,
    ) -> Result<Value, String> {
        let canonical =
            crate::graph::module_resolution::canonical_file_form_with_root(file_path, &self.root);
        let _permit = self.write_permit.lock();
        let mut writer = self.writer.lock();
        let state = Self::require_state(&mut writer)?;
        let removed = state.graph.remove_file_on(&canonical, lineage);
        self.publish_locked(writer.as_ref());
        Ok(json!({"removed": removed.len(), "file": canonical}))
    }

    /// Register synthetic routes on this engine's graph.
    pub fn register_synthetic_routes(
        &self,
        nodes: Vec<(String, String, String, String, Vec<String>, String)>,
        edges: Vec<(String, String, String)>,
        scope: &str,
    ) -> Result<Value, String> {
        let _permit = self.write_permit.lock();
        let mut writer = self.writer.lock();
        let state = Self::require_state(&mut writer)?;
        let (routes_upserted, routes_retired, pairs_retired) =
            state.graph.register_synthetic_routes(nodes, edges, scope)?;
        self.publish_locked(writer.as_ref());
        Ok(json!({
            "ok": true,
            "routes_upserted": routes_upserted,
            "routes_retired": routes_retired,
            "pairs_retired": pairs_retired,
        }))
    }

    /// Compute and store embeddings for this engine's graph.
    pub fn compute_embeddings(
        &self,
        model_name: Option<String>,
        batch_size: i64,
        recompute: bool,
    ) -> Result<Value, String> {
        let pins = crate::vector_store::pins_from_config(&self.config);
        let model = model_name.unwrap_or_else(|| pins.model.clone());
        if model != pins.model {
            return Err(format!(
                "InvalidRequest: embedding model {model:?} differs from configured pin {:?}; \
                 refusing mixed vector spaces",
                pins.model
            ));
        }
        let _permit = self.write_permit.lock();
        let mut writer = self.writer.lock();
        let state = Self::require_state(&mut writer)?;
        let snap = state.graph.snapshot();
        let targets = embedding_targets_for(&snap, &pins.model);
        let ids: Vec<String> = targets.iter().map(|(id, _, _)| id.clone()).collect();
        let bodies: Vec<String> = targets.iter().map(|(_, body, _)| body.clone()).collect();
        let hashes: Vec<String> = targets.iter().map(|(_, _, hash)| hash.clone()).collect();
        let max_body_tokens = self.config.embedding.max_body_tokens;
        let limit = max_body_tokens.saturating_mul(4);
        let mut miss_indices = Vec::new();
        let mut cached = 0i64;
        for (index, id) in ids.iter().enumerate() {
            let hit = !recompute
                && api::entity_json(&snap, id).is_some_and(|entity| {
                    entity
                        .get("has_embedding")
                        .and_then(Value::as_bool)
                        .unwrap_or(false)
                        && entity.get("embedding_hash").and_then(Value::as_str)
                            == hashes.get(index).map(String::as_str)
                });
            if hit {
                cached += 1;
            } else {
                miss_indices.push(index);
            }
        }
        let texts: Vec<String> = miss_indices
            .iter()
            .map(|index| {
                bodies
                    .get(*index)
                    .map(|body| body.chars().take(limit).collect())
                    .unwrap_or_default()
            })
            .collect();
        let vectors = api::embed_texts_checked_for(
            &model,
            &texts,
            usize::try_from(batch_size.max(1)).unwrap_or(32),
            pins.dimension,
            api::deterministic_embeddings_enabled(),
            &self.config,
        )?;
        let mut entries: Vec<(String, Vec<f64>, String)> = Vec::new();
        for (slot, index) in miss_indices.iter().enumerate() {
            if let Some(vector) = vectors.get(slot) {
                entries.push((ids[*index].clone(), vector.clone(), hashes[*index].clone()));
            }
        }
        // Recompute clears old vectors only once the new batch is in hand; if
        // installing it fails, restore the previous embeddings so a later
        // unrelated write never publishes an accidentally cleared graph.
        let (applied, missing) = if recompute {
            let previous = embedding_entries_from_snapshot(&snap);
            state.graph.clear_all_embeddings();
            match state.graph.set_embeddings_bulk(entries.clone()) {
                Ok(result) => result,
                Err(error) => {
                    state.graph.clear_all_embeddings();
                    let _ = state.graph.set_embeddings_bulk(previous);
                    return Err(error.to_string());
                }
            }
        } else {
            state
                .graph
                .set_embeddings_bulk(entries.clone())
                .map_err(|error| error.to_string())?
        };
        let post_snap = state.graph.snapshot();
        self.publish_locked(writer.as_ref());
        let persist_entries: Vec<(String, String)> = entries
            .iter()
            .map(|(id, _, hash)| (id.clone(), hash.clone()))
            .collect();
        let persisted_value = crate::vector_store::persist_vectors_with(
            &pins,
            &self.config.okfgraph,
            &self.root,
            &model,
            &persist_entries,
            &post_snap,
        )?;
        let persisted = persisted_value
            .get("persisted")
            .and_then(Value::as_u64)
            .map(|n| n as i64)
            .ok_or_else(|| "persist_embeddings returned no count".to_string())?;
        Ok(json!({
            "generated": applied,
            "cached": cached,
            "total": targets.len(),
            "errors": missing.len(),
            "persisted": persisted,
        }))
    }

    /// Search the configured vector store with a ready query vector.
    pub fn search_similar_in(
        &self,
        snap: &ProjectedGraph,
        query: &[f64],
        top_k: usize,
    ) -> Result<Value, String> {
        let scored = self.search_similar_scored(query, top_k)?;
        Ok(api::materialize_scored_ids(
            snap,
            scored,
            top_k.clamp(1, 50),
        ))
    }

    fn search_similar_scored(
        &self,
        query: &[f64],
        top_k: usize,
    ) -> Result<Vec<(String, f64)>, String> {
        let pins = crate::vector_store::pins_from_config(&self.config);
        let kind = crate::vector_store::store_kind(&pins)?;
        let top_k = top_k.clamp(1, 50);
        match kind {
            crate::vector_store::StoreKind::Okfgraph => {
                let bridge = crate::vector_store::required_bridge_with_config(
                    &self.config.okfgraph,
                    Some(&self.root),
                )?;
                crate::vector_store::search_okfgraph_with_pins(&bridge, &pins, query, top_k)
            }
            crate::vector_store::StoreKind::Local => {
                crate::vector_store::search_local_with_pins(&self.root, &pins, query, top_k)
            }
        }
    }

    /// Hybrid lexical + vector search bound to one generation.
    pub fn search_hybrid_in(
        &self,
        generation: &Generation,
        model: &str,
        text: &str,
        query: &[f64],
        top_k: usize,
    ) -> Result<Value, String> {
        let pins = crate::vector_store::pins_from_config(&self.config);
        if model != pins.model {
            return Err(format!(
                "InvalidRequest: search_hybrid model {model:?} differs from configured pin {:?}; \
                 refusing mixed embedding spaces",
                pins.model
            ));
        }
        let top_k = top_k.clamp(1, 50);
        let depth = (top_k * 5).max(50);
        let keyword: Vec<String> = generation
            .lexical_index()
            .search(text, depth, false)
            .into_iter()
            .map(|(id, _)| id)
            .collect();
        let vector: Vec<String> = self
            .search_similar_scored(query, depth)?
            .into_iter()
            .map(|(id, _)| id)
            .collect();
        api::search_hybrid_fuse(&generation.projection, &keyword, &vector, top_k)
    }

    /// Status JSON shaped like the CLI/MCP/facade status payload.
    pub fn status_value(&self) -> Value {
        let config = self.root.join(".coderadar.toml");
        let store = self.store_path.clone();
        let loaded = self.capture();
        let (stats, store_fresh) = match &loaded {
            Some(generation) => {
                let fresh = std::fs::metadata(&store).ok().map(|_| true);
                (
                    Some(api::stats_full_in(
                        &generation.projection,
                        &generation.root,
                        generation.revision,
                        generation.indexed_at,
                    )),
                    fresh,
                )
            }
            None => (None, None),
        };
        let age_seconds = stats.as_ref().and_then(|stats| {
            let indexed_at = stats.get("indexed_at").and_then(Value::as_f64)?;
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .ok()?
                .as_secs_f64();
            Some((now - indexed_at).max(0.0))
        });
        json!({
            "root": self.root.to_string_lossy(),
            "config": if config.is_file() { json!(config.to_string_lossy()) } else { Value::Null },
            "store": if store.is_file() { json!(store.to_string_lossy()) } else { Value::Null },
            "loaded": loaded.is_some(),
            "store_fresh": store_fresh,
            "age_seconds": age_seconds,
            "stats": stats,
        })
    }
}

fn mutation_error(e: impl std::fmt::Debug) -> String {
    format!("MutationFailed: {e:?}")
}

/// Collect every currently stored embedding as `(id, vector, hash)` for
/// rollback after a failed recompute.
fn embedding_entries_from_snapshot(snap: &ProjectedGraph) -> Vec<(String, Vec<f64>, String)> {
    let mut out = Vec::new();
    let mut push = |id: &String, emb: &crate::types::EmbeddingVec| {
        if !emb.vec.is_empty() {
            out.push((id.clone(), emb.vec.clone(), emb.hash.clone()));
        }
    };
    for (id, entity) in &snap.functions {
        push(id, &entity.embedding);
    }
    for (id, entity) in &snap.classes {
        push(id, &entity.embedding);
    }
    for (id, entity) in &snap.modules {
        push(id, &entity.embedding);
    }
    for (id, entity) in &snap.imports {
        push(id, &entity.embedding);
    }
    for (id, entity) in &snap.constants {
        push(id, &entity.embedding);
    }
    for (id, entity) in &snap.type_aliases {
        push(id, &entity.embedding);
    }
    out
}

/// Collect `(id, embed_text, content_hash)` for every indexable entity.
pub fn embedding_targets_for(snap: &ProjectedGraph, model: &str) -> Vec<(String, String, String)> {
    let mut out = Vec::new();
    let mut collect = |id: &crate::types::EntityId, kind: &str| {
        let Some(value) = api::entity_json(snap, id) else {
            return;
        };
        let body = api::embed_body(&value, kind);
        let key = api::embed_cache_key(&crate::okf::hash::embed_body_hash_hex(&body), model);
        out.push((id.to_string(), body, key));
    };
    for id in snap.functions.keys() {
        collect(id, "function");
    }
    for id in snap.classes.keys() {
        collect(id, "class");
    }
    for id in snap.modules.keys() {
        collect(id, "module");
    }
    for id in snap.imports.keys() {
        collect(id, "import");
    }
    for id in snap.constants.keys() {
        collect(id, "constant");
    }
    for id in snap.type_aliases.keys() {
        collect(id, "type_alias");
    }
    out
}

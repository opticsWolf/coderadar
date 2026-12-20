//! PyO3 bindings for `core_indexer` (moved out of `lib.rs` so non-Python
//! builds compile the engine without pyo3).

use std::collections::HashMap;
use std::sync::Arc;

use crate::convert_pure::entity_exists;
use crate::ffi_convert::{
    class_to_dict, constant_to_dict, entity_ref_to_dict, function_to_dict, import_to_dict,
    module_to_dict, route_to_dict, type_alias_to_dict, unresolved_ref_to_dict,
};
use crate::types::{Class, Constant, Function, Import, Module, ProjectedGraph, Route, TypeAlias};
use parking_lot::RwLock;
use pyo3::prelude::*;
use pyo3::types::{PyDict, PyList};
use std::path::PathBuf;

use super::*;
use crate::graph::CodeGraph;
use crate::query::exec::{execute_query, QueryIterator};
use crate::query::grammar::parse_query;

// ── Python Module ──────────────────────────────────────────────────────────

#[pymodule]
fn _core(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add_function(wrap_pyfunction!(analyze, m)?)?;
    m.add_function(wrap_pyfunction!(query_graph, m)?)?;
    m.add_function(wrap_pyfunction!(embed_texts_py, m)?)?;
    m.add_function(wrap_pyfunction!(embed_query_text_py, m)?)?;
    m.add_function(wrap_pyfunction!(embed_preprocess_version_u32, m)?)?;
    m.add_function(wrap_pyfunction!(update_file, m)?)?;
    m.add_function(wrap_pyfunction!(remove_file, m)?)?;
    m.add_function(wrap_pyfunction!(record_checkout, m)?)?;
    m.add_function(wrap_pyfunction!(record_checkout_loaded, m)?)?;
    m.add_function(wrap_pyfunction!(git_head, m)?)?;
    m.add_function(wrap_pyfunction!(git_workdir_changes, m)?)?;
    m.add_function(wrap_pyfunction!(git_blob_text, m)?)?;
    m.add_function(wrap_pyfunction!(git_marks, m)?)?;
    m.add_function(wrap_pyfunction!(record_git_marks, m)?)?;
    {
        use crate::ffi_git::{git_blame, git_changed_files, git_worktree_clean};
        m.add_function(wrap_pyfunction!(git_worktree_clean, m)?)?;
        m.add_function(wrap_pyfunction!(git_blame, m)?)?;
        m.add_function(wrap_pyfunction!(git_changed_files, m)?)?;
    }
    m.add_function(wrap_pyfunction!(plan_body_replacement, m)?)?;
    m.add_function(wrap_pyfunction!(plan_signature_update, m)?)?;
    m.add_function(wrap_pyfunction!(plan_rename, m)?)?;
    m.add_function(wrap_pyfunction!(plan_create_entity, m)?)?;
    m.add_function(wrap_pyfunction!(apply_mutation, m)?)?;
    m.add_function(wrap_pyfunction!(callers_of, m)?)?;
    m.add_function(wrap_pyfunction!(callees_of, m)?)?;
    m.add_function(wrap_pyfunction!(traverse, m)?)?;
    m.add_function(wrap_pyfunction!(traverse_unresolved, m)?)?;
    m.add_function(wrap_pyfunction!(unresolved_targets, m)?)?;
    m.add_function(wrap_pyfunction!(call_sites, m)?)?;
    m.add_function(wrap_pyfunction!(lookup_entity, m)?)?;
    m.add_function(wrap_pyfunction!(normalize_timestamp, m)?)?;
    m.add_function(wrap_pyfunction!(branch_plan, m)?)?;
    m.add_function(wrap_pyfunction!(record_branch_addresses, m)?)?;
    m.add_function(wrap_pyfunction!(lookup_entity_at, m)?)?;
    m.add_function(wrap_pyfunction!(lookup_entities_at, m)?)?;
    m.add_function(wrap_pyfunction!(blob_stats, m)?)?;
    m.add_function(wrap_pyfunction!(edge_persist_error, m)?)?;
    m.add_function(wrap_pyfunction!(search_symbols, m)?)?;
    m.add_function(wrap_pyfunction!(blob_get, m)?)?;
    m.add_function(wrap_pyfunction!(entity_source_ref_at, m)?)?;
    m.add_function(wrap_pyfunction!(source_refs_at, m)?)?;
    m.add_function(wrap_pyfunction!(recorded_generations, m)?)?;
    m.add_function(wrap_pyfunction!(module_concept_ids, m)?)?;
    m.add_function(wrap_pyfunction!(all_concept_ids, m)?)?;
    m.add_function(wrap_pyfunction!(canonical_id, m)?)?;
    m.add_function(wrap_pyfunction!(content_hashes_at, m)?)?;
    m.add_function(wrap_pyfunction!(visible_module_concept_ids, m)?)?;
    m.add_function(wrap_pyfunction!(visible_all_concept_ids, m)?)?;
    m.add_function(wrap_pyfunction!(branches, m)?)?;
    m.add_function(wrap_pyfunction!(list_branches, m)?)?;
    m.add_function(wrap_pyfunction!(fork_branch, m)?)?;
    m.add_function(wrap_pyfunction!(write_branch_content, m)?)?;
    m.add_function(wrap_pyfunction!(history_of, m)?)?;
    m.add_function(wrap_pyfunction!(changes_between_git, m)?)?;
    m.add_function(wrap_pyfunction!(rename_chain, m)?)?;
    m.add_function(wrap_pyfunction!(reingest_merged_commits, m)?)?;
    m.add_function(wrap_pyfunction!(annotate, m)?)?;
    m.add_function(wrap_pyfunction!(comment, m)?)?;
    m.add_function(wrap_pyfunction!(revise_annotation, m)?)?;
    m.add_function(wrap_pyfunction!(retire_annotation, m)?)?;
    m.add_function(wrap_pyfunction!(annotations_on, m)?)?;
    m.add_function(wrap_pyfunction!(comments_on, m)?)?;
    m.add_function(wrap_pyfunction!(annotation_history, m)?)?;
    m.add_function(wrap_pyfunction!(comment_history, m)?)?;
    m.add_function(wrap_pyfunction!(open_items, m)?)?;
    m.add_function(wrap_pyfunction!(notes_for, m)?)?;
    m.add_function(wrap_pyfunction!(export_annotations, m)?)?;
    m.add_function(wrap_pyfunction!(import_annotations, m)?)?;
    m.add_function(wrap_pyfunction!(graph_is_loaded, m)?)?;
    m.add_function(wrap_pyfunction!(forget_store, m)?)?;
    m.add_function(wrap_pyfunction!(holds_store, m)?)?;
    m.add_function(wrap_pyfunction!(search_entities, m)?)?;
    m.add_function(wrap_pyfunction!(graph_stats, m)?)?;
    m.add_function(wrap_pyfunction!(index_edge_stats, m)?)?;
    m.add_function(wrap_pyfunction!(get_smells, m)?)?;
    m.add_function(wrap_pyfunction!(find_dead_code, m)?)?;
    m.add_function(wrap_pyfunction!(rank_by_centrality, m)?)?;
    m.add_function(wrap_pyfunction!(find_clones, m)?)?;
    m.add_function(wrap_pyfunction!(find_scaffolding, m)?)?;
    m.add_function(wrap_pyfunction!(load_snapshot, m)?)?;
    m.add_function(wrap_pyfunction!(default_excludes, m)?)?;
    m.add_function(wrap_pyfunction!(indexed_root_py, m)?)?;
    m.add_function(wrap_pyfunction!(is_path_excluded, m)?)?;
    m.add_function(wrap_pyfunction!(search_similar, m)?)?;
    m.add_function(wrap_pyfunction!(ffi_synthetic::register_synthetic_edge, m)?)?;
    m.add_function(wrap_pyfunction!(
        ffi_synthetic::register_synthetic_edges_bulk,
        m
    )?)?;
    m.add_function(wrap_pyfunction!(
        ffi_synthetic::register_synthetic_routes,
        m
    )?)?;
    m.add_function(wrap_pyfunction!(ffi_synthetic::set_embedding, m)?)?;
    m.add_function(wrap_pyfunction!(ffi_synthetic::set_embeddings_bulk, m)?)?;
    m.add_function(wrap_pyfunction!(
        ffi_synthetic::clear_embeddings_for_file,
        m
    )?)?;
    m.add_function(wrap_pyfunction!(ffi_synthetic::clear_all_embeddings, m)?)?;
    m.add_function(wrap_pyfunction!(persist_embeddings, m)?)?;
    m.add_function(wrap_pyfunction!(rehydrate_embeddings, m)?)?;
    m.add_function(wrap_pyfunction!(search_hybrid, m)?)?;
    m.add_function(wrap_pyfunction!(ffi_synthetic::module_children, m)?)?;
    m.add_function(wrap_pyfunction!(ffi_synthetic::set_module_star_exports, m)?)?;
    m.add_function(wrap_pyfunction!(
        ffi_synthetic::set_module_star_exports_bulk,
        m
    )?)?;
    m.add_function(wrap_pyfunction!(ffi_watcher::start_watcher, m)?)?;
    m.add_function(wrap_pyfunction!(ffi_watcher::next_watcher_batch, m)?)?;
    m.add_function(wrap_pyfunction!(
        ffi_watcher::next_watcher_batch_timeout,
        m
    )?)?;
    m.add_function(wrap_pyfunction!(ffi_watcher::stop_watcher, m)?)?;
    m.add_function(wrap_pyfunction!(ffi_config::set_config, m)?)?;
    m.add_function(wrap_pyfunction!(ffi_config::get_config, m)?)?;
    m.add_class::<PyCodeGraph>()?;
    m.add_class::<QueryIterator>()?;
    Ok(())
}

/// Build a MutationEngine confined to the indexed root.
fn mutation_engine() -> mutation::MutationEngine {
    let engine = mutation::MutationEngine::new(active_config().mutation.clone());
    match INDEXED_ROOT.read().clone() {
        Some(root) => engine.with_project_root(root),
        None => engine,
    }
}

pub(crate) fn with_graph<F, R>(f: F) -> PyResult<R>
where
    F: FnOnce(&CodeGraph, &Arc<ProjectedGraph>) -> PyResult<R>,
{
    let guard = GLOBAL_GRAPH.read();
    match guard.as_ref() {
        Some(g) => {
            let snap = g.snapshot();
            f(g, &snap)
        }
        None => Err(pyo3::exceptions::PyRuntimeError::new_err(
            "No graph loaded — run coderadar init first",
        )),
    }
}

/// Like `with_graph`, but the read lock is released BEFORE `f` runs — `f`
/// receives an owned `Arc<ProjectedGraph>` snapshot. For long-running reads
/// (the smell engine) that must not block a writer (`reindex`/`update_file`).
fn with_graph_snapshot<F, R>(f: F) -> PyResult<R>
where
    F: FnOnce(Arc<ProjectedGraph>) -> PyResult<R>,
{
    let snap = {
        let guard = GLOBAL_GRAPH.read();
        match guard.as_ref() {
            Some(g) => g.snapshot(),
            None => {
                return Err(pyo3::exceptions::PyRuntimeError::new_err(
                    "No graph loaded — run coderadar init first",
                ));
            }
        }
    };
    f(snap)
}

// ── PyO3-exposed Graph wrapper ─────────────────────────────────────────────

#[pyclass(name = "CodeGraph")]
pub struct PyCodeGraph {
    inner: Arc<RwLock<CodeGraph>>,
}

#[pymethods]
impl PyCodeGraph {
    #[new]
    fn new() -> Self {
        let config = (*active_config()).clone();
        // This used to take GLOBAL_GRAPH.write() into an unused guard under
        // a comment about seeding the global graph. It seeded nothing and
        // blocked every other writer for the length of the constructor.
        // PyCodeGraph holds its own instance; the global graph is separate.
        Self {
            inner: Arc::new(RwLock::new(CodeGraph::new(config))),
        }
    }

    fn query(&self, query_str: &str) -> PyResult<QueryIterator> {
        let graph = self.inner.read();
        let snapshot = graph.snapshot();
        let parsed = parse_query(query_str).map_err(pyo3::exceptions::PyValueError::new_err)?;
        let rows = execute_query(&snapshot, &parsed);
        Ok(QueryIterator::new(rows))
    }
}

/// The built-in walk-exclusion baseline (F7: one shared list). Python
/// passes (star exports, framework resolvers) read this instead of keeping
/// private skip-dir copies.
#[pyfunction]
fn default_excludes() -> Vec<String> {
    DEFAULT_EXCLUDES.iter().map(|s| s.to_string()).collect()
}

/// The indexed root `analyze`/`load_snapshot` recorded (F14): Python
/// readers resolve canonical relative ids against this, not the CWD.
/// Empty string when nothing has been indexed yet in this process.
#[pyfunction]
fn indexed_root_py() -> String {
    indexed_root().to_string_lossy().to_string()
}

/// One shared exclusion predicate for the Python passes (item 7): star
/// exports, framework resolvers and any library caller ask THIS whether a
/// path is excluded instead of keeping private skip lists. `path` is
/// project-root-relative (as `os.path.relpath` yields); absolute paths
/// only match unanchored (`name/`) patterns. `exclude` adds one-shot
/// patterns on top of config + baseline.
#[pyfunction]
#[pyo3(signature = (path, exclude = None))]
fn is_path_excluded(path: &str, exclude: Option<Vec<String>>) -> bool {
    let matcher = match exclusion_gitignore(&exclude.unwrap_or_default()) {
        Some(m) => m,
        None => return false,
    };
    let p = std::path::Path::new(path);
    // No filesystem access here (the path may be gone); assume files.
    // Directory callers pass the trailing-slash form implicitly via
    // ancestor matching of the files beneath — file-level is enough.
    path_excluded(&matcher, p, false)
}

/// Index a project from source and make it the loaded graph.
///
/// Walks `root` (honouring built-in excludes, `.gitignore`, `[project] exclude`
/// and the one-shot `exclude` patterns), parses and resolves every file with
/// the GIL released, and returns `{files_indexed, total_entities, failures,
/// panicked_workers}`. Runtime state lives only in the disposable cache;
/// only `coderadar init` should pass it.
#[pyfunction]
#[pyo3(signature = (root, create_store = false, exclude = None))]
fn analyze(
    py: Python<'_>,
    root: &str,
    create_store: bool,
    exclude: Option<Vec<String>>,
) -> PyResult<PyObject> {
    // The walk, the parse, the resolution cascade and the persist all run
    // with the GIL released. `analyze` used to hold it end to end — 3.3 s on
    // this project, minutes on a large repo — so any asyncio caller
    // (`asyncio.to_thread(analyze, ...)`, the MCP server's background init)
    // froze for the whole index instead of merely waiting on it.
    // `exclude` is the one-shot layer (CLI `--exclude`, library
    // `analyze(exclude=[…])`): merged with config + defaults for the run.
    let extra = exclude.unwrap_or_default();
    let outcome = py
        .allow_threads(|| analyze_inner(root, create_store, &extra))
        .map_err(pyo3::exceptions::PyValueError::new_err)?;

    let dict = PyDict::new(py);
    dict.set_item("files_indexed", outcome.files_indexed)?;
    dict.set_item("entities_extracted", outcome.total_entities)?;
    // Silence used to be indistinguishable from success here.
    dict.set_item("extraction_failures", outcome.failures)?;
    dict.set_item("panicked_workers", outcome.panicked_workers)?;
    // §1.9 notice: blob counts ride every analyze report (DR-30).
    dict.set_item("blobs_stored", outcome.blobs_stored)?;
    dict.set_item("blobs_skipped_oversize", outcome.blobs_skipped_oversize)?;
    dict.set_item("blobs_skipped_excluded", outcome.blobs_skipped_excluded)?;
    dict.set_item("blobs_bytes", outcome.blobs_bytes)?;
    Ok(dict.into())
}

// ── query_graph() ──────────────────────────────────────────────────────────

/// Run a query against the loaded graph and return a list of row dicts.
///
/// Shape: `<entity> [select ...] [where ...] [group by ...] [order by ...]
/// [limit N]`, with entity one of `modules | classes | functions | methods |
/// constants | entities | imports | calls | fields`, e.g.
/// `methods where is_async == true order by line desc limit 10`.
///
/// Operators: `==`, `!=`, `<`, `<=`, `>`, `>=`, `contains`, `matches`
/// (regex), `starts_with`, `ends_with`, `in`; predicates combine with `and`,
/// `or`, `not`. Every row carries `id`, `file_path`, `kind` and `parent_id`
/// whatever `select` narrows to, so a hit can be fed straight into
/// `callers_of` / `plan_rename`.
///
/// Unknown fields are rejected with the available list rather than silently
/// matching nothing. Raises `ValueError` on a parse error.
///
/// Full field reference: `coderadar docs query-language` (generated from the
/// grammar and schema, so it cannot drift).
#[pyfunction]
#[pyo3(name = "embed_texts", signature = (model, texts, batch_size=32, dimension=512))]
fn embed_texts_py(
    model: &str,
    texts: Vec<String>,
    batch_size: usize,
    dimension: usize,
) -> PyResult<Vec<Vec<f64>>> {
    crate::api::embed_texts_checked(
        model,
        &texts,
        batch_size,
        dimension,
        crate::api::deterministic_embeddings_enabled(),
    )
    .map_err(pyo3::exceptions::PyRuntimeError::new_err)
}

/// Embed one query text with the configured 512d model; the query-side twin
/// of `embed_texts`.
#[pyfunction]
#[pyo3(name = "embed_query_text", signature = (model, text, dimension=512))]
fn embed_query_text_py(model: &str, text: &str, dimension: usize) -> PyResult<Vec<f64>> {
    crate::api::embed_query_text(model, text, dimension)
        .map_err(pyo3::exceptions::PyRuntimeError::new_err)
}

/// Version of the embed-body preprocessing contract (dedup key segment).
#[pyfunction]
#[pyo3(name = "embed_preprocess_version")]
fn embed_preprocess_version_u32() -> u32 {
    crate::api::EMBED_PREPROCESS_VERSION
}

/// Execute one Pest query against the loaded projection and return its rows.
#[pyfunction]
fn query_graph(py: Python<'_>, query_str: &str) -> PyResult<PyObject> {
    with_graph(|_graph, snap| {
        let parsed = parse_query(query_str).map_err(pyo3::exceptions::PyValueError::new_err)?;
        let rows = execute_query(snap, &parsed);
        let results: Vec<PyObject> = rows
            .into_iter()
            .map(|r| stamp_py_row(py, r.to_pyobject(py)))
            .collect::<PyResult<_>>()?;
        Ok(results.into_pyobject(py).unwrap().into_any().unbind())
    })
}

// Git bindings live in ffi/git.rs (DR-28 split).

// ── update_file() ──────────────────────────────────────────────────────────

/// Re-index one file after it changed (`content=None` reads it from disk;
/// otherwise `content` is parsed instead, so an unsaved buffer can be indexed).
///
/// Returns `{fully_applied, entities_added, entities_removed, affected_files,
/// parse_quality, parse_errors, elapsed_ms, changed_symbols, new_unresolved,
/// newly_resolved, epoch_before, epoch_after}`. `changed_symbols` lists the
/// functions and classes of this file that were added, removed or changed
/// (`signature_changed` / `body_changed`); `new_unresolved` / `newly_resolved`
/// list `{entity_id, target}` call targets that appeared or went away.
#[pyfunction]
#[allow(clippy::too_many_arguments)]
#[pyo3(signature = (file_path, content=None, force=None, source=None, tool=None, plan_id=None, attempt_id=None, lineage=None))]
fn update_file(
    py: Python<'_>,
    file_path: &str,
    content: Option<&str>,
    force: Option<bool>,
    source: Option<&str>,
    tool: Option<&str>,
    plan_id: Option<&str>,
    attempt_id: Option<&str>,
    lineage: Option<&str>,
) -> PyResult<PyObject> {
    // Re-parse, re-resolve and persist without the GIL, like `analyze`. The
    // lock on the global graph is taken inside, so it is held for the work
    // and released before the dict is built.
    let outcome = py
        .allow_threads(|| {
            let guard = GLOBAL_GRAPH.read();
            match guard.as_ref() {
                Some(graph) => {
                    // P5d (INV-12 narrowed): a live update on a git-filled
                    // store is an *observation write* — it opens a start at
                    // the instant this writer saw the tree and says so in its
                    // rows. Refusing it would leave a successful edit
                    // invisible on the recorded axis (F5).
                    let observation = crate::storage::ObservationSource {
                        source: source.unwrap_or(crate::storage::ObservationSource::BARE),
                        tool,
                        plan_id,
                        attempt_id,
                        lineage,
                    };
                    graph.update_file_observed(file_path, content, force, &observation)
                }
                None => Err("No graph loaded — run coderadar init first".to_string()),
            }
        })
        .map_err(pyo3::exceptions::PyRuntimeError::new_err)?;

    let quality = match outcome.parse_quality {
        crate::types::ParseQuality::Clean => "clean",
        crate::types::ParseQuality::Partial => "partial",
        crate::types::ParseQuality::Tainted => "tainted",
        crate::types::ParseQuality::Deferred => "deferred",
    };
    let dict = PyDict::new(py);
    // "Fully applied" means the file parsed cleanly and the graph took
    // every entity in it; a recovered parse is a partial update.
    dict.set_item("fully_applied", outcome.parse_errors == 0)?;
    dict.set_item("source_hash", outcome.source_hash)?;
    dict.set_item("update_error", outcome.update_error.clone())?;
    dict.set_item("persistence_error", outcome.persistence_error.clone())?;
    dict.set_item("blob_error", outcome.blob_error.clone())?;
    dict.set_item("entities_added", outcome.entities_added)?;
    dict.set_item("entities_removed", outcome.entities_removed)?;
    dict.set_item("affected_files", outcome.affected_files)?;
    dict.set_item("parse_quality", quality)?;
    dict.set_item("parse_errors", outcome.parse_errors)?;
    dict.set_item("elapsed_ms", outcome.elapsed_ms)?;
    let symbols: Vec<PyObject> = outcome
        .changed_symbols
        .iter()
        .map(|s| {
            let d = PyDict::new(py);
            let _ = d.set_item("kind", s.kind);
            let _ = d.set_item("operation", s.operation);
            let _ = d.set_item("id", &s.id);
            let _ = d.set_item("name", &s.name);
            let _ = d.set_item("line", s.line);
            d.into()
        })
        .collect();
    dict.set_item("changed_symbols", symbols)?;
    let refs = |pairs: &[(String, String)]| -> Vec<PyObject> {
        pairs
            .iter()
            .map(|(id, target)| {
                let d = PyDict::new(py);
                let _ = d.set_item("entity_id", id);
                let _ = d.set_item("target", target);
                d.into()
            })
            .collect()
    };
    dict.set_item("new_unresolved", refs(&outcome.new_unresolved))?;
    dict.set_item("newly_resolved", refs(&outcome.newly_resolved))?;
    dict.set_item("epoch_before", outcome.epoch_before)?;
    dict.set_item("epoch_after", outcome.epoch_after)?;
    // P5d (INV-17): the observation this write made — its instant on both
    // axes and the writer it is attributed to.
    dict.set_item("observed_at", &outcome.observed_at)?;
    dict.set_item("source", &outcome.source)?;
    dict.set_item("lineage", &outcome.lineage)?;
    // §1.9 notice: per-file blob outcome rides the update report (DR-30).
    dict.set_item("blobs_stored", outcome.blobs_stored)?;
    dict.set_item("blobs_skipped_oversize", outcome.blobs_skipped_oversize)?;
    dict.set_item("blobs_skipped_excluded", outcome.blobs_skipped_excluded)?;
    dict.set_item("blobs_bytes", outcome.blobs_bytes)?;
    Ok(dict.into())
}

/// Drop a deleted file's entities from the graph and retire them (plan §1.3).
///
/// P5d slice B: `lineage` names the branch the deletion was observed on;
/// absent reads the store's recorded checkout, else `main`.
#[pyfunction]
#[pyo3(signature = (file_path, lineage=None))]
fn remove_file(file_path: &str, lineage: Option<&str>) -> PyResult<PyObject> {
    let py = unsafe { Python::assume_gil_acquired() };
    with_graph(|graph, _snap| {
        // P5d: a deletion observed on a git-filled store is an observation
        // too (the tombstone retires at this writer's instant). Retire rows
        // carry no `source`: an absence has no content provenance, and
        // `retired: true` plus the stamp already say what it is.
        let started = std::time::Instant::now();
        // F14: remove by the canonical form or the walk-form entry is
        // never found (forward-slash input vs `\` -joined stored ids).
        let canonical = crate::graph::module_resolution::canonical_file_form(file_path);
        // Step-4 surface: delete-drop reports real epochs (was 0/0).
        let epoch_before = graph.epoch();
        let on = lineage
            .map(str::to_string)
            .unwrap_or_else(|| "main".to_string());
        let removed = graph.remove_file_on(&canonical, Some(&on));
        let dict = PyDict::new(py);
        dict.set_item("entities_removed", removed.len())?;
        dict.set_item("removed_ids", removed)?;
        dict.set_item("elapsed_ms", started.elapsed().as_secs_f64() * 1000.0)?;
        dict.set_item("epoch_before", epoch_before)?;
        dict.set_item("epoch_after", graph.epoch())?;
        Ok(dict.into())
    })
}

/// The checkout pointer lived in the removed Macrame store; compatibility no-op.
#[pyfunction]
#[pyo3(signature = (store_path, branch=None))]
fn record_checkout(store_path: &str, branch: Option<&str>) -> PyResult<()> {
    let _ = (store_path, branch);
    Ok(())
}

/// Compatibility no-op (checkout state is not persisted in Phase 3).
#[pyfunction]
#[pyo3(signature = (branch=None))]
fn record_checkout_loaded(branch: Option<&str>) -> PyResult<()> {
    let _ = branch;
    Ok(())
}

/// Plan replacing a function/method body. Returns a mutation-plan dict
/// (`id`, `tool`, `edits`, `diff_preview`, `unverified_sites`, ...). Nothing is
/// written until the plan goes through `apply_mutation`; `expected_hash`
/// rejects the plan if the body changed since it was read.
#[pyfunction]
fn plan_body_replacement(
    entity_id: &str,
    new_body: &str,
    expected_hash: Option<String>,
    dry_run: Option<bool>,
) -> PyResult<PyObject> {
    let py = unsafe { Python::assume_gil_acquired() };
    with_graph(|_graph, snap| {
        let engine = mutation_engine();
        let entity_id = canonical_entity_id(entity_id);
        let plan = engine
            .plan_body_replacement(
                &entity_id,
                new_body,
                expected_hash,
                dry_run.unwrap_or(false),
                snap,
            )
            .map_err(|e| pyo3::exceptions::PyRuntimeError::new_err(format!("{:?}", e)))?;
        plan_to_dict(py, &plan)
    })
}

/// Plan changing a function's signature and updating its call sites
/// (`call_site_values` supplies values for new parameters; `inject_defaults`
/// fills them from defaults). Returns a mutation-plan dict; nothing is written
/// until `apply_mutation`.
#[pyfunction]
fn plan_signature_update(
    entity_id: &str,
    new_signature: &str,
    call_site_values: Option<HashMap<String, String>>,
    inject_defaults: Option<bool>,
    dry_run: Option<bool>,
) -> PyResult<PyObject> {
    let py = unsafe { Python::assume_gil_acquired() };
    with_graph(|_graph, snap| {
        let engine = mutation_engine();
        let entity_id = canonical_entity_id(entity_id);
        let plan = engine
            .plan_signature_update(
                &entity_id,
                new_signature,
                &call_site_values.unwrap_or_default(),
                inject_defaults.unwrap_or(true),
                dry_run.unwrap_or(false),
                snap,
            )
            .map_err(|e| pyo3::exceptions::PyRuntimeError::new_err(format!("{:?}", e)))?;
        plan_to_dict(py, &plan)
    })
}

/// Plan renaming a symbol and its resolved references. Call sites the resolver
/// cannot prove are returned in `unverified_sites` for manual review instead
/// of being edited. Returns a mutation-plan dict; nothing is written until
/// `apply_mutation`.
#[pyfunction]
fn plan_rename(
    entity_id: &str,
    new_name: &str,
    include_strings: Option<bool>,
    dry_run: Option<bool>,
) -> PyResult<PyObject> {
    let py = unsafe { Python::assume_gil_acquired() };
    with_graph(|_graph, snap| {
        let engine = mutation_engine();
        let entity_id = canonical_entity_id(entity_id);
        let plan = engine
            .plan_rename(
                &entity_id,
                new_name,
                include_strings.unwrap_or(false),
                dry_run.unwrap_or(false),
                snap,
            )
            .map_err(|e| pyo3::exceptions::PyRuntimeError::new_err(format!("{:?}", e)))?;
        plan_to_dict(py, &plan)
    })
}

/// Plan inserting `code` after `anchor` in `target_file`. Returns a
/// mutation-plan dict; nothing is written until `apply_mutation`.
#[pyfunction]
fn plan_create_entity(
    target_file: &str,
    anchor: &str,
    code: &str,
    dry_run: Option<bool>,
) -> PyResult<PyObject> {
    let py = unsafe { Python::assume_gil_acquired() };
    with_graph(|_graph, snap| {
        let engine = mutation_engine();
        let plan = engine
            .plan_create_entity(target_file, anchor, code, dry_run.unwrap_or(false), snap)
            .map_err(|e| pyo3::exceptions::PyRuntimeError::new_err(format!("{:?}", e)))?;
        plan_to_dict(py, &plan)
    })
}

/// Apply a mutation plan (the JSON form of a plan dict).
///
/// This boundary reports the honest disk outcome (`disk_status`), not a
/// premature public `Applied`. The Python facade performs synchronous graph
/// synchronization and only then constructs the final public status.
#[pyfunction]
fn apply_mutation(plan_json: &str) -> PyResult<PyObject> {
    let py = unsafe { Python::assume_gil_acquired() };
    // Deserialize just enough to call engine.apply()
    #[derive(serde::Deserialize)]
    struct ApplyRequest {
        #[allow(dead_code)]
        id: String,
        #[allow(dead_code)]
        tool: String,
        edits: Vec<EditRequest>,
        affected_files: Vec<String>,
    }
    #[derive(serde::Deserialize)]
    struct EditRequest {
        file: String,
        span_start: usize,
        span_end: usize,
        replacement: String,
        #[serde(default)]
        expected_hash: String,
    }

    let req: ApplyRequest = serde_json::from_str(plan_json).map_err(|e| {
        pyo3::exceptions::PyValueError::new_err(format!("Invalid plan JSON: {}", e))
    })?;

    // Build a MutationPlan from the request
    let plan = mutation::MutationPlan {
        id: req.id,
        tool: req.tool,
        edits: req
            .edits
            .iter()
            .map(|e| mutation::MutationEdit {
                file: e.file.clone(),
                span: crate::types::ByteSpan {
                    start: e.span_start,
                    end: e.span_end,
                },
                replacement: e.replacement.clone(),
                expected_hash: e.expected_hash.clone(),
            })
            .collect(),
        affected_files: req.affected_files,
        diff_preview: String::new(),
        unverified_sites: Vec::new(),
        warnings: Vec::new(),
    };

    let disk_lock_root = INDEXED_ROOT
        .read()
        .clone()
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
    let disk_lock = disk_attempt_lock_for(disk_lock_root);
    let _disk_attempt_guard = disk_lock.lock();
    let mut provenance_files: Vec<String> = plan.affected_files.clone();
    for edit in &plan.edits {
        if !provenance_files.contains(&edit.file) {
            provenance_files.push(edit.file.clone());
        }
    }
    let pre_bytes = crate::okf::provenance::capture_pre_files(&provenance_files);
    with_graph(|_graph, _snap| {
        let mut engine = mutation_engine();
        let result = engine.apply(&plan);
        let disk_status = format!("{:?}", result.disk_status);
        let dict = PyDict::new(py);
        dict.set_item("disk_status", &disk_status)?;
        dict.set_item("attempt_id", result.attempt_id)?;
        let failure = |failure: &Option<mutation::MutationFailure>| -> PyResult<PyObject> {
            match failure {
                Some(failure) => {
                    let detail = PyDict::new(py);
                    detail.set_item("stage", failure.stage)?;
                    detail.set_item("code", failure.code)?;
                    detail.set_item("message", &failure.message)?;
                    Ok(detail.into())
                }
                None => Ok(py.None()),
            }
        };
        dict.set_item("primary", failure(&result.primary)?)?;
        dict.set_item("failure", failure(&result.failure)?)?;
        let files: Vec<PyObject> = result
            .files
            .iter()
            .map(|file| {
                let detail = PyDict::new(py);
                let _ = detail.set_item("file", &file.file);
                let _ = detail.set_item("state", format!("{:?}", file.state));
                let _ = detail.set_item("pre_hash", &file.pre_hash);
                let _ = detail.set_item("installed_hash", file.installed_hash.clone());
                let _ = detail.set_item("final_hash", file.final_hash.clone());
                let _ = detail.set_item("expected_hash", file.expected_hash.clone());
                let _ = detail.set_item("recovery_path", file.recovery_path.clone());
                let error = match &file.error {
                    Some(error) => {
                        let detail = PyDict::new(py);
                        let _ = detail.set_item("code", error.code);
                        let _ = detail.set_item("message", &error.message);
                        detail.into()
                    }
                    None => py.None(),
                };
                let _ = detail.set_item("error", error);
                detail.into()
            })
            .collect();
        dict.set_item("files", files)?;
        dict.set_item("files_written", result.files_written)?;
        dict.set_item(
            "errors",
            result
                .syntax_errors
                .iter()
                .map(|e| format!("{}:{} — {}", e.file, e.line, e.message))
                .collect::<Vec<_>>(),
        )?;
        dict.set_item("backup_path", result.backup_path.clone())?;
        let sync = PyDict::new(py);
        sync.set_item("state", "NotAttempted")?;
        sync.set_item("attempted_files", Vec::<String>::new())?;
        sync.set_item("updated_files", Vec::<String>::new())?;
        sync.set_item("errors", Vec::<PyObject>::new())?;
        sync.set_item("warnings", Vec::<PyObject>::new())?;
        dict.set_item("sync", sync)?;
        match crate::okf::provenance::record_mutation(
            &crate::indexed_root(),
            &crate::okf::provenance::MutationOutcome {
                tool: &plan.tool,
                targets: Vec::new(),
                affected_files: provenance_files.clone(),
                pre_bytes: pre_bytes.clone(),
                post_bytes: std::collections::BTreeMap::new(),
                disk_status: &disk_status,
                rationale: None,
                session_id: None,
            },
        ) {
            Ok(None) => {}
            Ok(Some(report)) => {
                dict.set_item("provenance", json_to_py(py, &report.to_json())?)?;
            }
            Err(error) => {
                let config = crate::okf::runtime::active_okfgraph_config();
                if config.enabled {
                    // Part A semantics: the disk mutation already applied;
                    // return its outcome with explicit provenance failure
                    // fields instead of raising and losing the applied result.
                    let text = error.to_error_string();
                    dict.set_item("provenance_warning", &text)?;
                    dict.set_item("provenance_error", &text)?;
                } else {
                    return Err(pyo3::exceptions::PyRuntimeError::new_err(format!(
                        "EngineError: mutation applied but provenance recording failed: {}",
                        error.to_error_string()
                    )));
                }
            }
        }
        Ok(dict.into())
    })
}

/// Convert a JSON value into Python objects for the mutation result dict.
fn json_to_py(py: Python<'_>, value: &serde_json::Value) -> PyResult<PyObject> {
    use pyo3::types::{PyBool, PyList};
    match value {
        serde_json::Value::Null => Ok(py.None()),
        serde_json::Value::Bool(flag) => Ok(PyBool::new(py, *flag).to_owned().unbind().into()),
        serde_json::Value::Number(number) => {
            if let Some(value) = number.as_i64() {
                Ok(value.into_pyobject(py)?.unbind().into())
            } else if let Some(value) = number.as_u64() {
                Ok(value.into_pyobject(py)?.unbind().into())
            } else {
                let value = number.as_f64().unwrap_or(0.0);
                Ok(value.into_pyobject(py)?.unbind().into())
            }
        }
        serde_json::Value::String(text) => Ok(text.into_pyobject(py)?.unbind().into()),
        serde_json::Value::Array(rows) => {
            let list = PyList::empty(py);
            for row in rows {
                list.append(json_to_py(py, row)?)?;
            }
            Ok(list.into_any().unbind())
        }
        serde_json::Value::Object(map) => {
            let dict = PyDict::new(py);
            for (key, item) in map {
                dict.set_item(key, json_to_py(py, item)?)?;
            }
            Ok(dict.into_any().unbind())
        }
    }
}

/// Convert a MutationPlan to a Python dict.
fn plan_to_dict(py: Python<'_>, plan: &mutation::MutationPlan) -> PyResult<PyObject> {
    let dict = PyDict::new(py);
    dict.set_item("id", &plan.id)?;
    dict.set_item("tool", &plan.tool)?;
    dict.set_item("diff_preview", &plan.diff_preview)?;
    dict.set_item("affected_files", &plan.affected_files)?;
    dict.set_item("warnings", &plan.warnings)?;
    // Missing here, so the MCP layer's "N call sites could not be verified"
    // warning was always empty however many sites the planner had flagged.
    let unverified: Vec<PyObject> = plan
        .unverified_sites
        .iter()
        .map(|u| {
            let d = PyDict::new(py);
            let _ = d.set_item("file", &u.file);
            let _ = d.set_item("line", u.line);
            let _ = d.set_item("snippet", &u.snippet);
            let _ = d.set_item("reason", &u.reason);
            d.into()
        })
        .collect();
    dict.set_item("unverified_sites", unverified)?;
    // Serialize edits as list of {file, span_start, span_end, line, col,
    // end_line, end_col, replacement, expected_hash}. The line/column
    // companions exist because byte offsets are unreadable in a review
    // (plan §5.4) — consumers had to re-read the file and count newlines.
    let mut edit_sources: std::collections::HashMap<String, Vec<u8>> =
        std::collections::HashMap::new();
    let edits: Vec<PyObject> = plan
        .edits
        .iter()
        .map(|e| {
            let source = edit_sources.entry(e.file.clone()).or_insert_with(|| {
                crate::graph::module_resolution::read_project_file(&e.file).into_bytes()
            });
            let (line, col) = crate::types::line_col_at(source, e.span.start);
            let (end_line, end_col) = crate::types::line_col_at(source, e.span.end);
            let ed = PyDict::new(py);
            let _ = ed.set_item("file", &e.file);
            let _ = ed.set_item("span_start", e.span.start);
            let _ = ed.set_item("span_end", e.span.end);
            let _ = ed.set_item("line", line);
            let _ = ed.set_item("col", col);
            let _ = ed.set_item("end_line", end_line);
            let _ = ed.set_item("end_col", end_col);
            let _ = ed.set_item("replacement", &e.replacement);
            let _ = ed.set_item("expected_hash", &e.expected_hash);
            ed.into()
        })
        .collect();
    dict.set_item("edits", edits)?;
    Ok(dict.into())
}

// Config bindings live in ffi/config.rs (DR-28 split).

// ── Read Path ──────────────────────────────────────────────────────────────

/// Look up a single entity by ID. Returns a dict or None.
#[pyfunction]
fn lookup_entity(py: Python<'_>, entity_id: &str) -> PyResult<Option<PyObject>> {
    // R2-16: existence checks accept any id spelling too.
    let entity_id = canonical_lookup_id(entity_id);
    with_graph(|_graph, snap| {
        if let Some(found) = entity_ref_to_dict(py, &entity_id, snap) {
            return Ok(Some(found));
        }
        // §5.2: a dotted qualified name (`pkg.mod.Class.method`) is what
        // tracebacks and imports use; resolve it rather than returning None.
        match resolve_qualified_name(snap, &entity_id) {
            Some(resolved) => Ok(entity_ref_to_dict(py, &resolved, snap)),
            None => Ok(None),
        }
    })
}

/// Normalize `ts` to Macrame canonical UTC (`YYYY-MM-DDTHH:MM:SS.ffffffZ`;
/// legacy second-precision is widened). Garbage — `"now"`, offsets,
/// millisecond precision, naive stamps — is a `ValueError`, which the Python
/// layer maps to `InvalidRequest`. One source of truth for every temporal
/// entry point (`CodeGraph.as_of`, `ops.as_of`, MCP, CLI).
#[pyfunction]
fn normalize_timestamp(timestamp: &str) -> PyResult<String> {
    crate::api::normalize_timestamp(timestamp).map_err(pyo3::exceptions::PyValueError::new_err)
}

/// Shared fold for temporal lookups: resolve through Git + the disposable
/// cache and return per-id `entity | None` (Macrame ledger removed Phase 3).
fn entities_at(
    py: Python<'_>,
    entity_ids: &[String],
    timestamp: &str,
    branch: &str,
    strict: bool,
    at: Option<&str>,
    valid: bool,
) -> PyResult<(
    Vec<Option<PyObject>>,
    bool,
    crate::graph::ingest::ResolvedRead,
)> {
    let ts = if at.is_none() {
        normalize_timestamp(timestamp)?
    } else {
        timestamp.to_string()
    };
    let root = crate::git_graph::history_root();
    if !crate::git_graph::is_git_root(&root) {
        return Err(pyo3::exceptions::PyRuntimeError::new_err(
            "EngineError: temporal lookup needs a Git repository — the Macrame ledger was removed in Phase 3",
        ));
    }
    let read = py
        .allow_threads(|| crate::git_graph::resolve_git_read(&root, branch, &ts, strict, at, valid))
        .map_err(pyo3::exceptions::PyValueError::new_err)?;
    let projection = py
        .allow_threads(|| crate::git_graph::projection_for_read(&root, &read))
        .map_err(pyo3::exceptions::PyRuntimeError::new_err)?;
    let entity_dicts = |projection: &ProjectedGraph| -> Vec<Option<PyObject>> {
        entity_ids
            .iter()
            .map(|id| {
                let canon = canonical_lookup_id(id);
                if let Some(found) = entity_ref_to_dict(py, id, projection) {
                    return Some(found);
                }
                if canon != *id {
                    if let Some(found) = entity_ref_to_dict(py, &canon, projection) {
                        return Some(found);
                    }
                }
                match resolve_qualified_name(projection, &canon) {
                    Some(resolved) => entity_ref_to_dict(py, &resolved, projection),
                    None => None,
                }
            })
            .collect()
    };
    let entities = entity_dicts(&projection.graph);
    let resolved = crate::graph::ingest::ResolvedRead {
        fold_ts: read.fold_ts.clone(),
        basis: read.basis,
        sha: read.sha.clone(),
        horizon: None,
        dirty_at_commit: Vec::new(),
        address: read.address,
        parent_drift: 0,
        fold_branch: read.fold_branch.clone(),
    };
    Ok((entities, false, resolved))
}

/// Entity lookup as of a past timestamp — the §0.1(a) honest-`Snapshot`
/// primitive. Returns `{"entity": dict | None, "predates_recorded_history":
/// bool}`. A garbage timestamp is a `ValueError`; a missing graph or store
/// is a `RuntimeError`.
#[pyfunction]
#[pyo3(signature = (entity_id, timestamp, branch = "main", strict = false, at = None, valid = false))]
fn lookup_entity_at(
    py: Python<'_>,
    entity_id: &str,
    timestamp: &str,
    branch: &str,
    strict: bool,
    at: Option<String>,
    valid: bool,
) -> PyResult<PyObject> {
    let ids = vec![entity_id.to_string()];
    let (mut entities, predates, resolved) =
        entities_at(py, &ids, timestamp, branch, strict, at.as_deref(), valid)?;
    let out = PyDict::new(py);
    out.set_item("entity", entities.pop().flatten())?;
    out.set_item("predates_recorded_history", predates)?;
    out.set_item("fold_ts", resolved.fold_ts)?;
    out.set_item("basis", resolved.basis)?;
    out.set_item("sha", resolved.sha)?;
    out.set_item("horizon", resolved.horizon)?;
    out.set_item("dirty_at_commit", resolved.dirty_at_commit)?;
    out.set_item("address", resolved.address)?;
    out.set_item("parent_drift", resolved.parent_drift)?;
    out.set_item("lineage", resolved.fold_branch)?;
    Ok(out.into())
}

/// Batched `lookup_entity_at`: one fold serves every id. Returns
/// `{"entities": {id: dict | None}, "predates_recorded_history": bool}`.
/// `ops.as_of` funnels N symbols through here so a 20-symbol call costs
/// one reconstruct, not twenty.
#[pyfunction]
#[pyo3(signature = (entity_ids, timestamp, branch = "main", strict = false, at = None, valid = false))]
fn lookup_entities_at(
    py: Python<'_>,
    entity_ids: Vec<String>,
    timestamp: &str,
    branch: &str,
    strict: bool,
    at: Option<String>,
    valid: bool,
) -> PyResult<PyObject> {
    let (entities, predates, resolved) = entities_at(
        py,
        &entity_ids,
        timestamp,
        branch,
        strict,
        at.as_deref(),
        valid,
    )?;
    let by_id = PyDict::new(py);
    for (id, entity) in entity_ids.iter().zip(entities) {
        by_id.set_item(id, entity)?;
    }
    let out = PyDict::new(py);
    out.set_item("entities", by_id)?;
    out.set_item("predates_recorded_history", predates)?;
    out.set_item("fold_ts", resolved.fold_ts)?;
    out.set_item("basis", resolved.basis)?;
    out.set_item("sha", resolved.sha)?;
    out.set_item("horizon", resolved.horizon)?;
    out.set_item("dirty_at_commit", resolved.dirty_at_commit)?;
    out.set_item("address", resolved.address)?;
    out.set_item("parent_drift", resolved.parent_drift)?;
    out.set_item("lineage", resolved.fold_branch)?;
    Ok(out.into())
}

/// Cumulative blob activity backing the currently loaded graph generation
/// (§1.9, DR-30 notice): reset on `analyze`/`load_snapshot`, incremented
/// by every write-through put. `ops.reindex`, the watcher and status read
/// this — per-call threading would miss the cheap path's internal updates.
#[pyfunction]
fn blob_stats(py: Python<'_>) -> PyResult<PyObject> {
    let stats = crate::storage::blob_stats_snapshot();
    let out = PyDict::new(py);
    out.set_item("stored", stats.stored)?;
    out.set_item("skipped_oversize", stats.skipped_oversize)?;
    out.set_item("skipped_excluded", stats.skipped_excluded)?;
    out.set_item("bytes", stats.bytes)?;
    Ok(out.into())
}

/// H-12: the engine message from this generation's edge-persist failure, or
/// `None` when edges persisted cleanly.
///
/// Same lifetime as `blob_stats`: reset on `analyze`/`load_snapshot`, set by
/// a failing `persist_edges`. `Some(..)` means the store's edges are
/// incomplete for the loaded generation — concepts and blobs are unaffected,
/// and a re-analyze is the repair.
#[pyfunction]
fn edge_persist_error() -> Option<String> {
    crate::storage::edge_persist_error_snapshot()
}

/// In-memory BM25 keyword search over the loaded projection's entity text:
/// `{id, rank}` pairs, negative BM25 rank sorted ascending (best first), ties
/// broken by id. Escaped-by-default splits to implicit AND; `raw` accepts the
/// FTS5 expression subset. Works on storeless graphs (Phase 3 replaced FTS5).
#[pyfunction]
#[pyo3(signature = (query, top_k=10, raw=false))]
fn search_symbols(py: Python<'_>, query: &str, top_k: usize, raw: bool) -> PyResult<PyObject> {
    let hits = with_graph(|graph, _snap| Ok(graph.lexical_index().search(query, top_k, raw)))?;
    let out = PyList::empty(py);
    for (id, rank) in hits {
        let hit = PyDict::new(py);
        hit.set_item("id", id)?;
        hit.set_item("rank", rank)?;
        out.append(hit)?;
    }
    Ok(out.into())
}

/// Raw blob bytes by digest from the process-local Git byte cache:
/// `bytes | None`. A malformed digest raises `ValueError`.
#[pyfunction]
fn blob_get(py: Python<'_>, digest: &str) -> PyResult<PyObject> {
    if !crate::okf::hash::is_digest_hex(digest) {
        return Err(pyo3::exceptions::PyValueError::new_err(format!(
            "malformed blob digest {digest:?}: expected 64 lowercase hex characters"
        )));
    }
    match crate::git_graph::cached_blob(digest) {
        Some(bytes) => Ok(pyo3::types::PyBytes::new(py, &bytes).into()),
        None => Ok(py.None()),
    }
}

/// Dict shape for one `SourceRef`: the ten keys `entity_source_ref_at`
/// already emits, built in exactly one place (P0, DR-36) so the single
/// and batched paths cannot diverge in shape.
fn source_ref_to_dict(py: Python<'_>, r: &crate::storage::SourceRef) -> PyResult<PyObject> {
    let d = PyDict::new(py);
    d.set_item("id", &r.id)?;
    d.set_item("file_path", &r.file_path)?;
    d.set_item("digest", &r.digest)?;
    d.set_item("span_start", r.span_start)?;
    d.set_item("span_end", r.span_end)?;
    d.set_item("has_span", r.has_span)?;
    d.set_item("full_file", r.full_file)?;
    d.set_item("start_line", r.start_line)?;
    d.set_item("end_line", r.end_line)?;
    d.set_item("handler_id", &r.handler_id)?;
    Ok(d.into())
}

fn source_refs_at_inner(
    py: Python<'_>,
    entity_ids: &[String],
    timestamp: &str,
    branch: &str,
    strict: bool,
    at: Option<&str>,
    valid: bool,
) -> PyResult<(
    HashMap<String, crate::storage::SourceRef>,
    bool,
    crate::graph::ingest::ResolvedRead,
)> {
    let ts = if at.is_none() {
        normalize_timestamp(timestamp)?
    } else {
        timestamp.to_string()
    };
    let root = crate::git_graph::history_root();
    if !crate::git_graph::is_git_root(&root) {
        return Err(pyo3::exceptions::PyRuntimeError::new_err(
            "EngineError: source refs need a Git repository — the Macrame ledger was removed in Phase 3",
        ));
    }
    let read = py
        .allow_threads(|| crate::git_graph::resolve_git_read(&root, branch, &ts, strict, at, valid))
        .map_err(pyo3::exceptions::PyValueError::new_err)?;
    let projection = py
        .allow_threads(|| crate::git_graph::projection_for_read(&root, &read))
        .map_err(pyo3::exceptions::PyRuntimeError::new_err)?;
    let refs = py.allow_threads(|| {
        crate::git_graph::source_refs_for_projection(&root, &projection, entity_ids)
    });
    let resolved = crate::graph::ingest::ResolvedRead {
        fold_ts: read.fold_ts.clone(),
        basis: read.basis,
        sha: read.sha.clone(),
        horizon: None,
        dirty_at_commit: Vec::new(),
        address: read.address,
        parent_drift: 0,
        fold_branch: read.fold_branch.clone(),
    };
    Ok((refs, false, resolved))
}

/// Where one entity's bytes live at one timestamp (§3.0, DR-25):
/// `{id, file_path, digest | None, span_start, span_end, has_span,
/// full_file, start_line, end_line, handler_id | None} | None`. `None` = not in the
/// graph at T — the same answer as `lookup_entity_at`, never an error. A
/// garbage timestamp is a `ValueError`; a missing graph or store is a
/// `RuntimeError`. Takes the id as given: spelling resolution is the
/// caller's (`Snapshot` resolves via `find` first).
#[pyfunction]
#[pyo3(signature = (entity_id, timestamp, branch = "main", strict = false, at = None, valid = false))]
fn entity_source_ref_at(
    py: Python<'_>,
    entity_id: &str,
    timestamp: &str,
    branch: &str,
    strict: bool,
    at: Option<String>,
    valid: bool,
) -> PyResult<PyObject> {
    let (refs, _predates, _resolved) = source_refs_at_inner(
        py,
        &[entity_id.to_string()],
        timestamp,
        branch,
        strict,
        at.as_deref(),
        valid,
    )?;
    let found = refs.into_iter().next().map(|(_, r)| r);
    match found {
        Some(r) => source_ref_to_dict(py, &r),
        None => Ok(py.None()),
    }
}

/// Batched `entity_source_ref_at` (P0, DR-36): one `reconstruct` serves
/// every id, so a sweep over files × generations costs one fold per generation
/// instead of one per entity. Returns `{"refs": {id: ref_dict},
/// "predates_recorded_history": bool}` — ids absent at T are absent from
/// the map, never `None` entries. A garbage timestamp is a `ValueError`; a
/// missing graph or store is a `RuntimeError`. No Python surface: P1's
/// `verify_history` and P2's `changes_between` are the only callers.
#[pyfunction]
#[pyo3(signature = (entity_ids, timestamp, branch = "main", strict = false, at = None, valid = false))]
fn source_refs_at(
    py: Python<'_>,
    entity_ids: Vec<String>,
    timestamp: &str,
    branch: &str,
    strict: bool,
    at: Option<String>,
    valid: bool,
) -> PyResult<PyObject> {
    let (refs, predates, resolved) = source_refs_at_inner(
        py,
        &entity_ids,
        timestamp,
        branch,
        strict,
        at.as_deref(),
        valid,
    )?;
    let by_id = PyDict::new(py);
    for (id, r) in refs {
        by_id.set_item(id, source_ref_to_dict(py, &r)?)?;
    }
    let out = PyDict::new(py);
    out.set_item("refs", by_id)?;
    out.set_item("predates_recorded_history", predates)?;
    out.set_item("fold_ts", resolved.fold_ts)?;
    out.set_item("basis", resolved.basis)?;
    out.set_item("sha", resolved.sha)?;
    out.set_item("horizon", resolved.horizon)?;
    out.set_item("dirty_at_commit", resolved.dirty_at_commit)?;
    out.set_item("address", resolved.address)?;
    out.set_item("parent_drift", resolved.parent_drift)?;
    out.set_item("lineage", resolved.fold_branch)?;
    Ok(out.into())
}

fn ledger_removed(what: &str) -> PyErr {
    pyo3::exceptions::PyRuntimeError::new_err(format!(
        "EngineError: {what} is unavailable — the Macrame ledger was removed in Phase 3"
    ))
}

/// Legacy ledger generation listing (removed Phase 3).
#[pyfunction]
#[pyo3(signature = (from, to, branch))]
fn recorded_generations(
    _py: Python<'_>,
    from: Option<String>,
    to: Option<String>,
    branch: &str,
) -> PyResult<Vec<String>> {
    let _ = (from, to, branch);
    Err(ledger_removed("recorded_generations"))
}

/// Legacy ledger module listing (removed Phase 3).
#[pyfunction]
#[pyo3(signature = (branch,))]
fn module_concept_ids(_py: Python<'_>, branch: &str) -> PyResult<Vec<String>> {
    let _ = branch;
    Err(ledger_removed("module_concept_ids"))
}

/// Legacy ledger concept listing (removed Phase 3).
#[pyfunction]
#[pyo3(signature = (branch,))]
fn all_concept_ids(_py: Python<'_>, branch: &str) -> PyResult<Vec<String>> {
    let _ = branch;
    Err(ledger_removed("all_concept_ids"))
}

/// Short names of every local branch in a repository, sorted.
#[pyfunction]
#[pyo3(signature = (repo,))]
fn list_branches(repo: &str) -> PyResult<Vec<String>> {
    crate::fs::git::list_branches(repo).map_err(|e| {
        use crate::fs::git::GitError;
        match &e {
            GitError::Open(_) => {
                pyo3::exceptions::PyValueError::new_err(format!("list_branches: {e:?}"))
            }
            _ => pyo3::exceptions::PyRuntimeError::new_err(format!("list_branches: {e:?}")),
        }
    })
}

/// Legacy ledger lineages (removed Phase 3).
#[pyfunction]
#[pyo3(signature = ())]
fn branches(_py: Python<'_>) -> PyResult<PyObject> {
    Err(ledger_removed("branches"))
}

/// Legacy ledger fork (removed Phase 3).
#[pyfunction]
#[pyo3(signature = (name, from_branch = "main"))]
fn fork_branch(_py: Python<'_>, name: &str, from_branch: &str) -> PyResult<PyObject> {
    let _ = (name, from_branch);
    Err(ledger_removed("fork_branch"))
}

/// Legacy ledger branch content write (removed Phase 3).
#[pyfunction]
#[pyo3(signature = (path, bytes, branch))]
fn write_branch_content(
    _py: Python<'_>,
    path: &str,
    bytes: Vec<u8>,
    branch: &str,
) -> PyResult<String> {
    let _ = (path, bytes, branch);
    Err(ledger_removed("write_branch_content"))
}

/// Legacy ledger visible module set (removed Phase 3).
#[pyfunction]
#[pyo3(signature = (branch,))]
fn visible_module_concept_ids(_py: Python<'_>, branch: &str) -> PyResult<Vec<String>> {
    let _ = branch;
    Err(ledger_removed("visible_module_concept_ids"))
}

/// Legacy ledger visible concept set (removed Phase 3).
#[pyfunction]
#[pyo3(signature = (branch,))]
fn visible_all_concept_ids(_py: Python<'_>, branch: &str) -> PyResult<Vec<String>> {
    let _ = branch;
    Err(ledger_removed("visible_all_concept_ids"))
}

/// Canonical read-path form of one entity id (P2, DR-37): converges
/// legacy spellings (`.\\main.py::main`) to the live form so the diff
/// can join generations across the H-11 respelling. Thin wrapper over
/// `canonical_lookup_id` — see its docstring for the carve-outs
/// (`external::*`, bare names and symbolic spellings pass through).
#[pyfunction]
#[pyo3(signature = (entity_id,))]
fn canonical_id(entity_id: &str) -> String {
    canonical_lookup_id(entity_id)
}

/// Every branch name the repository offers, with the one fact selection
/// needs (P5b.6, D-6 c): `{name, tip, merged}`, local and remote-tracking,
/// sorted. `merged` means the tip already lies on the trunk's first-parent
/// chain, so the name is an address, not a lineage. Internal: the
/// migration's selection, and the fixture tests that pin it. A repo that
/// will not open or a missing trunk ref is a `ValueError`.
#[pyfunction]
#[pyo3(signature = (repo, parent_ref = "main"))]
fn branch_plan(py: Python<'_>, repo: &str, parent_ref: &str) -> PyResult<PyObject> {
    let entries = crate::fs::git::branch_plan(repo, parent_ref).map_err(|e| {
        pyo3::exceptions::PyValueError::new_err(format!("branch plan failed: {e:?}"))
    })?;
    let out = PyList::empty(py);
    for entry in entries {
        let d = PyDict::new(py);
        d.set_item("name", entry.name)?;
        d.set_item("tip", entry.tip)?;
        d.set_item("merged", entry.merged)?;
        out.append(d)?;
    }
    Ok(out.into())
}

/// HEAD's branch and commit (P5d slice B): `{branch, sha, detached}`.
/// `branch` is `None` on a detached HEAD or an unborn repository; `sha` is
/// `None` only when nothing is committed. Read-only; no checkout.
#[pyfunction]
fn git_head(py: Python<'_>, repo: &str) -> PyResult<PyObject> {
    let head = crate::fs::git::head_info(repo)
        .map_err(|e| pyo3::exceptions::PyValueError::new_err(format!("git head failed: {e:?}")))?;
    let detached = head.branch.is_none() && head.sha.is_some();
    let d = PyDict::new(py);
    d.set_item("branch", head.branch)?;
    d.set_item("sha", head.sha)?;
    d.set_item("detached", detached)?;
    Ok(d.into())
}

/// The indexable paths where the working tree differs from `sha`'s tree
/// (P5d slice B): `[{path, in_tree, in_workdir}]`. The checkout sweep calls
/// it twice — against the new head (what the tree carries) and the old one
/// (what was dirty when the old lineage was left).
#[pyfunction]
fn git_workdir_changes(py: Python<'_>, repo: &str, sha: &str) -> PyResult<PyObject> {
    let changes = crate::fs::git::workdir_changes(repo, sha).map_err(|e| {
        pyo3::exceptions::PyValueError::new_err(format!("git workdir changes failed: {e:?}"))
    })?;
    let out = PyList::empty(py);
    for change in changes {
        let d = PyDict::new(py);
        d.set_item("path", change.path)?;
        d.set_item("in_tree", change.in_tree)?;
        d.set_item("in_workdir", change.in_workdir)?;
        out.append(d)?;
    }
    Ok(out.into())
}

/// `path`'s text as committed in `sha` (P5d slice B): the committed side of
/// a checkout reset. Non-UTF-8 bytes are a `ValueError` — every path the
/// sweep asks about is indexable source, so a binary answer means the caller
/// asked about something else.
#[pyfunction]
fn git_blob_text(repo: &str, sha: &str, path: &str) -> PyResult<String> {
    let bytes = crate::fs::git::blob_bytes(repo, sha, std::path::Path::new(path))
        .map_err(|e| pyo3::exceptions::PyValueError::new_err(format!("git blob failed: {e:?}")))?;
    String::from_utf8(bytes).map_err(|_| {
        pyo3::exceptions::PyValueError::new_err(format!("{path} at {sha} is not UTF-8"))
    })
}

/// Sync marks compatibility surface (Macrame store removed Phase 3).
#[pyfunction]
fn git_marks(py: Python<'_>, store_path: &str) -> PyResult<PyObject> {
    let _ = store_path;
    let d = PyDict::new(py);
    d.set_item("checkout", py.None())?;
    d.set_item("head", py.None())?;
    d.set_item("dirty", "{}")?;
    Ok(d.into())
}

/// Write sync marks compatibility no-op.
#[pyfunction]
#[pyo3(signature = (store_path, checkout, head, dirty))]
fn record_git_marks(
    store_path: &str,
    checkout: Option<&str>,
    head: Option<&str>,
    dirty: &str,
) -> PyResult<()> {
    let _ = (store_path, checkout, head, dirty);
    Ok(())
}

/// Branch address compatibility no-op.
#[pyfunction]
fn record_branch_addresses(store_path: &str, entries: Vec<(String, String)>) -> PyResult<usize> {
    let _ = (store_path, entries);
    Ok(0)
}

/// The K8 heal (Amendment 2 §10 item 4): re-ingest the trunk's merge
/// commits whose files the original trunk walk skipped hollow, adopting
/// the entity concepts at the merge commits' own stamps. No MCP tool: a
/// long, writing, migration-grade op an agent must not call without
/// knowing that (the H-13 shape — the wrapper docstring carries the same
/// warning). Refusals (store missing, wrong store mode, non-trunk
/// branch) are `ValueError`; infrastructure failures are
/// `RuntimeError`; the report is the same `IngestReport` JSON the walk
/// returns (adoptions = healed files; `files_failed` carries the
/// `gone-by-head`, `no-mint` and flush-error audits). The healed set's
/// shape is scoped: every chain commit walks and a healed file's own
/// re-asserts land at their commits, but edges between a healed entity
/// and entities of files outside the heal set are not written (the
/// own-files projection cannot see the other side) — a healed file's
/// link to an unchanged trunk file arrives the next time that file's own
/// ingest re-asserts it.
#[pyfunction]
#[pyo3(signature = (store_path, repo, branch = "main", dry_run = false))]
fn reingest_merged_commits(
    py: Python<'_>,
    store_path: &str,
    repo: &str,
    branch: &str,
    dry_run: bool,
) -> PyResult<String> {
    use crate::graph::ingest::IngestError;
    let report = py
        .allow_threads(|| {
            crate::graph::ingest::reingest_merged_commits(store_path, repo, branch, dry_run)
        })
        .map_err(|e| {
            let msg = e.to_string();
            let user_error = match &e {
                IngestError::Git(ge) => {
                    matches!(
                        ge,
                        crate::fs::git::GitError::UnknownBranch(_)
                            | crate::fs::git::GitError::UnknownRevision(_)
                            | crate::fs::git::GitError::NotAncestor(_)
                            | crate::fs::git::GitError::NoCommonHistory { .. }
                            | crate::fs::git::GitError::PathNotFound { .. }
                    )
                }
                IngestError::IndexNowRefused { .. } | IngestError::TrunkBranchMismatch { .. } => {
                    true
                }
                IngestError::Store(_) => false,
                _ => false,
            };
            if user_error {
                pyo3::exceptions::PyValueError::new_err(msg)
            } else {
                pyo3::exceptions::PyRuntimeError::new_err(msg)
            }
        })?;
    serde_json::to_string(&report)
        .map_err(|e| pyo3::exceptions::PyRuntimeError::new_err(format!("report JSON: {e}")))
}

/// Mint `annotation:{about}:{n}` with a linted body through OKFgraph.
#[pyfunction]
#[pyo3(signature = (about, body))]
fn annotate(py: Python<'_>, about: &str, body: &str) -> PyResult<String> {
    let created = py
        .allow_threads(|| {
            crate::okf::annotations::create(crate::annotations::ANNOTATION_KIND, about, body)
        })
        .map_err(annotation_ffi_error)?;
    serde_json::to_string(&created)
        .map_err(|e| pyo3::exceptions::PyRuntimeError::new_err(format!("report JSON: {e}")))
}

/// Mint `comment:{about}:{n}` with a linted body through OKFgraph.
#[pyfunction]
#[pyo3(signature = (about, body))]
fn comment(py: Python<'_>, about: &str, body: &str) -> PyResult<String> {
    let created = py
        .allow_threads(|| {
            crate::okf::annotations::create(crate::annotations::COMMENT_KIND, about, body)
        })
        .map_err(annotation_ffi_error)?;
    serde_json::to_string(&created)
        .map_err(|e| pyo3::exceptions::PyRuntimeError::new_err(format!("report JSON: {e}")))
}

/// Supersede an annotation/comment row with a re-linted body.
#[pyfunction]
#[pyo3(signature = (id, body))]
fn revise_annotation(py: Python<'_>, id: &str, body: &str) -> PyResult<String> {
    let revised = py
        .allow_threads(|| crate::okf::annotations::revise(id, body))
        .map_err(annotation_ffi_error)?;
    serde_json::to_string(&revised)
        .map_err(|e| pyo3::exceptions::PyRuntimeError::new_err(format!("report JSON: {e}")))
}

/// Soft-retire an annotation/comment row.
#[pyfunction]
#[pyo3(signature = (id,))]
fn retire_annotation(py: Python<'_>, id: &str) -> PyResult<String> {
    let retired = py
        .allow_threads(|| crate::okf::annotations::retire(id))
        .map_err(annotation_ffi_error)?;
    serde_json::to_string(&serde_json::json!({ "id": id, "retired": retired }))
        .map_err(|e| pyo3::exceptions::PyRuntimeError::new_err(format!("report JSON: {e}")))
}

/// Rename links lived in the removed Macrame ledger (Phase 3).
#[pyfunction]
#[pyo3(signature = (id,))]
fn rename_chain(_py: Python<'_>, id: &str) -> PyResult<String> {
    let _ = id;
    Err(ledger_removed("rename_chain"))
}

/// Every version of every annotation on `about`, newest-first.
#[pyfunction]
#[pyo3(signature = (target,))]
fn annotations_on(py: Python<'_>, target: &str) -> PyResult<String> {
    let versions = py
        .allow_threads(|| {
            crate::okf::annotations::versions_for_chain(crate::annotations::ANNOTATION_KIND, target)
        })
        .map_err(annotation_ffi_error)?;
    serde_json::to_string(&versions)
        .map_err(|e| pyo3::exceptions::PyRuntimeError::new_err(format!("report JSON: {e}")))
}

/// Every version of every comment on `about`, newest-first.
#[pyfunction]
#[pyo3(signature = (target,))]
fn comments_on(py: Python<'_>, target: &str) -> PyResult<String> {
    let versions = py
        .allow_threads(|| {
            crate::okf::annotations::versions_for_chain(crate::annotations::COMMENT_KIND, target)
        })
        .map_err(annotation_ffi_error)?;
    serde_json::to_string(&versions)
        .map_err(|e| pyo3::exceptions::PyRuntimeError::new_err(format!("report JSON: {e}")))
}

/// Every version of one annotation row, newest-first.
#[pyfunction]
#[pyo3(signature = (id,))]
fn annotation_history(py: Python<'_>, id: &str) -> PyResult<String> {
    let versions = py
        .allow_threads(|| crate::okf::annotations::history(id))
        .map_err(annotation_ffi_error)?;
    serde_json::to_string(&versions)
        .map_err(|e| pyo3::exceptions::PyRuntimeError::new_err(format!("report JSON: {e}")))
}

/// Every version of one comment row, newest-first.
#[pyfunction]
#[pyo3(signature = (id,))]
fn comment_history(py: Python<'_>, id: &str) -> PyResult<String> {
    let versions = py
        .allow_threads(|| crate::okf::annotations::history(id))
        .map_err(annotation_ffi_error)?;
    serde_json::to_string(&versions)
        .map_err(|e| pyo3::exceptions::PyRuntimeError::new_err(format!("report JSON: {e}")))
}

/// Every unchecked task item under `scope`.
#[pyfunction]
#[pyo3(signature = (scope=None, store_path=None))]
fn open_items(py: Python<'_>, scope: Option<&str>, store_path: Option<&str>) -> PyResult<String> {
    let _ = store_path;
    let items = py
        .allow_threads(|| crate::okf::annotations::open_items(scope))
        .map_err(annotation_ffi_error)?;
    serde_json::to_string(&items)
        .map_err(|e| pyo3::exceptions::PyRuntimeError::new_err(format!("report JSON: {e}")))
}

/// The live notes anchored to any of `abouts` (OKFgraph join).
#[pyfunction]
fn notes_for(py: Python<'_>, abouts: Vec<String>) -> PyResult<String> {
    let notes = py
        .allow_threads(|| crate::okf::annotations::notes_for(&abouts))
        .map_err(annotation_ffi_error)?;
    serde_json::to_string(&notes)
        .map_err(|e| pyo3::exceptions::PyRuntimeError::new_err(format!("report JSON: {e}")))
}

/// Whether a graph is loaded in this process.
#[pyfunction]
fn graph_is_loaded() -> bool {
    GLOBAL_GRAPH.read().is_some()
}

/// Compatibility no-op (the store registry was removed in Phase 3).
#[pyfunction]
#[pyo3(signature = (store_path=None))]
fn forget_store(store_path: Option<&str>) {
    if let Some(path) = store_path {
        crate::storage::forget_store(path);
    }
}

/// Compatibility diagnostic: no process-wide database handles exist.
#[pyfunction]
fn holds_store(store_path: &str) -> bool {
    crate::storage::holds_store(store_path)
}

/// Export every annotation/comment row from OKFgraph as `coderadar.annotations.v1`.
#[pyfunction]
#[pyo3(signature = (store_path=None))]
fn export_annotations(py: Python<'_>, store_path: Option<&str>) -> PyResult<String> {
    let _ = store_path;
    let file = py
        .allow_threads(crate::okf::annotations::export_all)
        .map_err(annotation_ffi_error)?;
    serde_json::to_string_pretty(&file)
        .map_err(|e| pyo3::exceptions::PyRuntimeError::new_err(format!("report JSON: {e}")))
}

/// Import a `coderadar.annotations.v1` document into OKFgraph.
#[pyfunction]
#[pyo3(signature = (payload, store_path=None, on_conflict="error"))]
fn import_annotations(
    py: Python<'_>,
    payload: &str,
    store_path: Option<&str>,
    on_conflict: &str,
) -> PyResult<String> {
    let _ = store_path;
    let report = py
        .allow_threads(|| crate::okf::annotations::import_all(payload, on_conflict))
        .map_err(annotation_ffi_error)?;
    serde_json::to_string(&report)
        .map_err(|e| pyo3::exceptions::PyRuntimeError::new_err(format!("report JSON: {e}")))
}

/// Map an annotation write/read failure onto the Python error the
/// surface expects: user errors (bad id, bad target, lint refusal,
/// wrong kind, retired, a refused export) refuse as `ValueError`; ledger
/// failures surface as `RuntimeError`.
fn annotation_ffi_error(e: crate::okf::annotations::ProxyError) -> pyo3::PyErr {
    use crate::okf::annotations::ProxyError;
    match e {
        ProxyError::Invalid(message) => pyo3::exceptions::PyValueError::new_err(message),
        ProxyError::Unavailable(message) | ProxyError::Engine(message) => {
            pyo3::exceptions::PyRuntimeError::new_err(message)
        }
    }
}

/// Every content a file ever had, newest first (P3, DR-38).
///
/// Ledger-direct through `snapshot_store` (no fold, no projection): the
/// chain is one row per content change. `file_path` accepts any id
/// spelling (canonicalized like every other temporal read); the answer
/// is a list of `{digest, valid_from, valid_to, open, parent_digest,
/// size_bytes, line_count}` newest-first, `[]` for a file the spine
/// never saw (digest-less modules mint no spine).
#[pyfunction]
fn history_of(py: Python<'_>, file_path: &str) -> PyResult<PyObject> {
    let module_id = canonical_lookup_id(&format!("{file_path}::module"));
    let path = module_id
        .strip_suffix("::module")
        .unwrap_or(file_path)
        .to_string();
    let root = crate::git_graph::history_root();
    let git_enabled = crate::git_graph::is_git_root(&root);
    if git_enabled {
        let versions = py
            .allow_threads(|| crate::git_graph::git_history_of(&root, &path))
            .map_err(|e| {
                pyo3::exceptions::PyRuntimeError::new_err(format!(
                    "history_of({file_path:?}) failed: {e}"
                ))
            })?;
        let out = PyList::empty(py);
        for version in versions {
            let d = PyDict::new(py);
            d.set_item("digest", &version.digest)?;
            d.set_item("valid_from", &version.valid_from)?;
            d.set_item("valid_to", &version.valid_to)?;
            d.set_item("open", version.open)?;
            d.set_item("parent_digest", &version.parent_digest)?;
            d.set_item("size_bytes", version.size_bytes)?;
            d.set_item("line_count", version.line_count)?;
            if let Some(hop) = &version.via_rename {
                if let Some(file) = &version.file {
                    d.set_item("file", file)?;
                }
                let hop_dict = PyDict::new(py);
                hop_dict.set_item("from", &hop.from)?;
                hop_dict.set_item("to", &hop.to)?;
                hop_dict.set_item("commit", &hop.commit)?;
                hop_dict.set_item("similarity", hop.similarity)?;
                d.set_item("via_rename", hop_dict)?;
            }
            out.append(d)?;
        }
        return Ok(out.into());
    }
    Err(pyo3::exceptions::PyRuntimeError::new_err(
        "EngineError: history_of needs a Git repository — the Macrame ledger was removed in Phase 3",
    ))
}

/// `changes_between` directly over Git trees when the project is a Git
/// repository whose store has no Macrame commit-history index; `None`
/// means the caller should use the legacy store fold.
#[pyfunction]
#[pyo3(signature = (t1, t2, scope=None, branch="main", valid=false))]
fn changes_between_git(
    py: Python<'_>,
    t1: &str,
    t2: &str,
    scope: Option<&str>,
    branch: &str,
    valid: bool,
) -> PyResult<Option<PyObject>> {
    let root = crate::git_graph::history_root();
    if !crate::git_graph::is_git_root(&root) {
        return Ok(None);
    }
    let report = py
        .allow_threads(|| crate::api::changes_between_git(&root, t1, t2, scope, branch, valid))
        .map_err(pyo3::exceptions::PyValueError::new_err)?;
    Ok(Some(json_to_py(py, &report)?))
}

/// to, its `content_hash` (`None` for kinds the extractor never hashed —
/// imports, constants, type aliases, routes), and its line span (`None`
/// where the projection carries none: modules are the whole file, routes
/// are synthetic, byte-span kinds would need a blob read to line-map).
/// Same kind dispatch and dotted-name fallback as `entity_ref_to_dict`,
/// so the diff's universe agrees with `find`.
type HashSpanHit = (String, Option<u64>, Option<u64>, Option<u64>);

fn entity_hash_span(snap: &ProjectedGraph, entity_id: &str) -> Option<HashSpanHit> {
    if let Some(f) = snap.functions.get(entity_id) {
        return Some((
            f.id.clone(),
            Some(f.content_hash),
            Some(f.line as u64),
            Some(f.exit_line as u64),
        ));
    }
    if let Some(c) = snap.classes.get(entity_id) {
        return Some((
            c.id.clone(),
            Some(c.content_hash),
            Some(c.line as u64),
            Some(c.exit_line as u64),
        ));
    }
    if let Some(m) = snap.modules.get(entity_id) {
        return Some((m.id.clone(), Some(m.content_hash), None, None));
    }
    if let Some(i) = snap.imports.get(entity_id) {
        return Some((i.id.clone(), None, Some(i.line as u64), None));
    }
    if let Some(k) = snap.constants.get(entity_id) {
        return Some((k.id.clone(), None, None, None));
    }
    if let Some(t) = snap.type_aliases.get(entity_id) {
        return Some((t.id.clone(), None, None, None));
    }
    if let Some(r) = snap.routes.get(entity_id) {
        return Some((r.id.clone(), None, None, None));
    }
    None
}

/// Per-entity diff material at one timestamp (P2, DR-37): one fold
/// serves every id. Returns `{"hashes": {requested_id: entry | None},
/// "predates_recorded_history": bool}`; an entry is `{"id",
/// "content_hash", "start_line", "end_line"}` with `None` where the
/// projection carries nothing (see `entity_hash_span`). Keyed by
/// *requested* id — `ops.changes_between` groups by canonical form
/// itself, so a respelling never double-counts. Same
/// snapshot-then-release locking as `entities_at`: a slow reconstruct
/// must not block a writer. A garbage timestamp is a `ValueError`; a
/// missing graph or store is a `RuntimeError`.
#[pyfunction]
#[pyo3(signature = (entity_ids, timestamp, branch = "main", valid = false))]
fn content_hashes_at(
    py: Python<'_>,
    entity_ids: Vec<String>,
    timestamp: &str,
    branch: &str,
    valid: bool,
) -> PyResult<PyObject> {
    let ts = normalize_timestamp(timestamp)?;
    let root = crate::git_graph::history_root();
    if crate::git_graph::is_git_root(&root) {
        let read = py
            .allow_threads(|| {
                crate::git_graph::resolve_git_read(&root, branch, &ts, false, None, valid)
            })
            .map_err(pyo3::exceptions::PyValueError::new_err)?;
        let projection = py
            .allow_threads(|| crate::git_graph::projection_for_read(&root, &read))
            .map_err(pyo3::exceptions::PyRuntimeError::new_err)?;
        let by_id = PyDict::new(py);
        for id in &entity_ids {
            let found = crate::git_graph::find_entity_id_in_projection(&projection.graph, id)
                .and_then(|actual| entity_hash_span(&projection.graph, &actual));
            match found {
                Some((actual, hash, start, end)) => {
                    let entry = PyDict::new(py);
                    entry.set_item("id", actual)?;
                    entry.set_item("content_hash", hash)?;
                    entry.set_item("start_line", start)?;
                    entry.set_item("end_line", end)?;
                    by_id.set_item(id, entry)?;
                }
                None => by_id.set_item(id, py.None())?,
            }
        }
        let out = PyDict::new(py);
        out.set_item("hashes", by_id)?;
        out.set_item("predates_recorded_history", false)?;
        return Ok(out.into());
    }
    Err(pyo3::exceptions::PyRuntimeError::new_err(
        "EngineError: content_hashes_at needs a Git repository — the Macrame ledger was removed in Phase 3",
    ))
}

/// Search entities by per-token name match with OR semantics
/// (case-insensitive), ranked by summed per-token score.
///
/// Covers every entity kind the projection holds. `compute_embeddings` asks
/// for `import`, `constant` and `type_alias` as well as the big three, and
/// `coderadar_search_similar` advertises them; they used to come back empty,
/// so those three kinds were never embedded. A single-token query scores
/// exactly as the old whole-string matcher (the name tiers are unchanged);
/// the signature/docstring tiers are additive and can only promote matches
/// the old matcher would have missed.
#[pyfunction]
// `kind` is a filter, not a required argument: without an explicit signature
// PyO3 makes even an `Option` positional, so every caller had to pass None.
#[pyo3(signature = (query, top_k, kind = None))]
fn search_entities(
    py: Python<'_>,
    query: &str,
    top_k: usize,
    kind: Option<&str>,
) -> PyResult<Vec<PyObject>> {
    with_graph(|_graph, snap| {
        let tokens = search_tokens(query);
        let mut results: Vec<(usize, PyObject)> = Vec::new(); // (score, dict)
                                                              // Issue 5 (schema enums): a garbage kind used to match nothing and
                                                              // read as "no results". Refuse loudly like Strictness::parse.
        const KNOWN_KINDS: &[&str] = &[
            "function",
            "class",
            "type_alias",
            "constant",
            "module",
            "import",
            "route",
        ];
        let kind_filter = kind.map(|k| k.to_lowercase());
        if let Some(ref kf) = kind_filter {
            if !KNOWN_KINDS.contains(&kf.as_str()) {
                return Err(pyo3::exceptions::PyValueError::new_err(format!(
                    "unknown kind `{kf}` (expected: function | class | type_alias | \
                     constant | module | import | route)"
                )));
            }
        }
        let wants = |k: &str| kind_filter.is_none() || kind_filter.as_deref() == Some(k);

        // Per-kind signature/docstring accessors. Closures (not call-site
        // expressions) because of macro hygiene: an expression captured at the
        // call site cannot name the loop variable `e`, which is introduced in
        // the macro body.
        let sig_f = |f: &Function| function_signature_text(f);
        let doc_f = |f: &Function| f.docstring.clone();
        let doc_c = |c: &Class| c.docstring.clone();
        let none_c = |_e: &Class| None;
        let none_r = |_e: &Route| None;
        let none_t = |_e: &TypeAlias| None;
        let none_k = |_e: &Constant| None;
        let none_m = |_e: &Module| None;
        let none_i = |_e: &Import| None;

        // Weight 10 = full rank; the containers (module) and the leaf kinds
        // sit below the named definitions a search is usually after.
        macro_rules! scan {
            ($kind:literal, $map:expr, $field:ident, $to_dict:path, $weight:expr, $sig:expr, $doc:expr) => {
                if wants($kind) {
                    for (_id, e) in $map.iter() {
                        let name_lower = e.$field.to_lowercase();
                        let sig_lower: Option<String> = $sig(e);
                        let doc_lower: Option<String> = $doc(e);
                        let score = token_entity_score(
                            &name_lower,
                            sig_lower.as_deref(),
                            doc_lower.as_deref(),
                            &tokens,
                        );
                        if score > 0 {
                            if let Ok(d) = $to_dict(py, e) {
                                results.push((score * $weight, d));
                            }
                        }
                    }
                }
            };
        }

        scan!(
            "function",
            snap.functions,
            name,
            function_to_dict,
            10,
            sig_f,
            doc_f
        );
        scan!(
            "class",
            snap.classes,
            name,
            class_to_dict,
            10,
            none_c,
            doc_c
        );
        scan!(
            "type_alias",
            snap.type_aliases,
            name,
            type_alias_to_dict,
            10,
            none_t,
            none_t
        );
        scan!(
            "constant",
            snap.constants,
            name,
            constant_to_dict,
            9,
            none_k,
            none_k
        );
        scan!(
            "module",
            snap.modules,
            name,
            module_to_dict,
            9,
            none_m,
            none_m
        );
        // An import's "name" is its raw statement text, which is noisier than
        // a definition name, so it ranks last.
        scan!(
            "import",
            snap.imports,
            raw,
            import_to_dict,
            8,
            none_i,
            none_i
        );
        // §1.3: routes scan on the URL pattern — a path query is usually
        // after the route itself, so it ranks with the definitions.
        scan!(
            "route",
            snap.routes,
            pattern,
            route_to_dict,
            10,
            none_r,
            none_r
        );

        // Sort by score descending, take top_k
        results.sort_by_key(|a| std::cmp::Reverse(a.0));
        results.truncate(top_k);

        Ok(results.into_iter().map(|(_, d)| d).collect())
    })
}

/// Stamp one Python dict row with the report schema version.
fn stamp_py_row(py: Python<'_>, object: PyObject) -> PyResult<PyObject> {
    if let Ok(dict) = object.bind(py).downcast::<PyDict>() {
        dict.set_item("schema_version", crate::api::JSON_SCHEMA_VERSION)?;
    }
    Ok(object)
}

/// Get callers of an entity from the reverse call index.
#[pyfunction]
fn callers_of(py: Python<'_>, entity_id: &str) -> PyResult<Vec<PyObject>> {
    // R2-16: accept ids in any spelling (slash-form, bare head, ...).
    let entity_id = canonical_lookup_id(entity_id);
    with_graph(|_graph, snap| {
        let caller_ids: Vec<String> = snap
            .callers_by_callee
            .get(entity_id.as_str())
            .map(|s| s.iter().cloned().collect())
            .unwrap_or_default();

        let mut results = Vec::with_capacity(caller_ids.len());
        for cid in &caller_ids {
            // R2-1: materialize non-concept callers instead of dropping them.
            results.push(stamp_py_row(
                py,
                entity_ref_to_dict(py, cid, snap)
                    .unwrap_or_else(|| unresolved_ref_to_dict(py, cid)),
            )?);
        }
        Ok(results)
    })
}

/// Get callees of an entity from the forward call index.
#[pyfunction]
fn callees_of(py: Python<'_>, entity_id: &str) -> PyResult<Vec<PyObject>> {
    // R2-16: accept ids in any spelling (slash-form, bare head, ...).
    let entity_id = canonical_lookup_id(entity_id);
    with_graph(|_graph, snap| {
        let callee_ids: Vec<String> = snap
            .callees_by_caller
            .get(entity_id.as_str())
            .map(|s| s.iter().cloned().collect())
            .unwrap_or_default();

        let mut results = Vec::with_capacity(callee_ids.len());
        for cid in &callee_ids {
            // R2-1: materialize non-concept callees (external:: / builtins /
            // symbolic targets) instead of dropping them.
            results.push(stamp_py_row(
                py,
                entity_ref_to_dict(py, cid, snap)
                    .unwrap_or_else(|| unresolved_ref_to_dict(py, cid)),
            )?);
        }
        Ok(results)
    })
}

/// The temporal walk behind `Snapshot.traverse`, reusable from the facade
/// crate so there is one implementation of the as-of-T traversal.
///
/// # Errors
/// Returns the binding's refusals: an unknown direction or edge kind, or a
/// missing graph/store.
pub fn traverse_at_nodes(
    py: Python<'_>,
    start_id: &str,
    max_depth: usize,
    edge_kinds: &[String],
    direction: &str,
    as_of: &str,
    branch: &str,
) -> PyResult<Vec<PyObject>> {
    traverse(
        py,
        start_id,
        max_depth,
        edge_kinds.to_vec(),
        direction,
        Some(as_of.to_string()),
        branch,
        false,
        None,
        false,
    )
}

/// Context-carrying variant of [`traverse_at_nodes`] for `Snapshot`
/// snapshots opened with `at=`/`strict=`/`valid=`.
#[allow(clippy::too_many_arguments)]
pub fn traverse_at_nodes_ctx(
    py: Python<'_>,
    start_id: &str,
    max_depth: usize,
    edge_kinds: &[String],
    direction: &str,
    as_of: &str,
    branch: &str,
    strict: bool,
    at: Option<&str>,
    valid: bool,
) -> PyResult<Vec<PyObject>> {
    traverse(
        py,
        start_id,
        max_depth,
        edge_kinds.to_vec(),
        direction,
        Some(as_of.to_string()),
        branch,
        strict,
        at.map(str::to_string),
        valid,
    )
}

/// Breadth-first walk from `start_id` over `edge_kinds` (empty = all kinds:
/// calls, imports, extends, implements, overrides). `direction` is `in`/`upstream`,
/// `out`/`downstream` or `both`; `as_of` reads the graph as it was at a past
/// timestamp. Returns one dict per reached node.
#[pyfunction]
#[allow(clippy::too_many_arguments)]
#[pyo3(signature = (start_id, max_depth, edge_kinds, direction, as_of=None, branch="main", strict=false, at=None, valid=false))]
fn traverse(
    py: Python<'_>,
    start_id: &str,
    max_depth: usize,
    edge_kinds: Vec<String>,
    direction: &str,
    as_of: Option<String>,
    branch: &str,
    strict: bool,
    at: Option<String>,
    valid: bool,
) -> PyResult<Vec<PyObject>> {
    // ── Direction normalization ────────────────────────────────────
    let (up, down) = match direction.trim().to_ascii_lowercase().as_str() {
        "in" | "upstream" => (true, false),
        "out" | "downstream" => (false, true),
        "both" => (true, true),
        other => {
            return Err(pyo3::exceptions::PyValueError::new_err(format!(
                "Unknown direction `{other}` (expected upstream/in, downstream/out, both)"
            )));
        }
    };

    // ── Normalize + dedupe edge kinds (`inherits` → `extends`) ──────
    let kinds: Vec<String> = normalize_edge_kinds(&edge_kinds);

    // R2-9: unknown kinds error here (both legs) instead of yielding an
    // indistinguishable "No results".
    if let Err(msg) = validate_edge_kinds(&kinds) {
        return Err(pyo3::exceptions::PyValueError::new_err(msg));
    }

    // R2-16: the start id may arrive in any spelling; canonicalize before
    // the existence gate AND the Macrame leg (the ledger holds canonical
    // ids, so a slash-form start missed there too).
    let start_id_canon = canonical_lookup_id(start_id);
    let start_id: &str = &start_id_canon;

    // ── Temporal traversal: Git-backed full projection (Phase 3) ────────
    if let Some(ts) = as_of {
        let root = crate::git_graph::history_root();
        if !crate::git_graph::is_git_root(&root) {
            return Err(pyo3::exceptions::PyRuntimeError::new_err(
                "EngineError: as_of traversal needs a Git repository — the Macrame ledger was removed in Phase 3",
            ));
        }
        let resolved_ts = if at.is_none() {
            crate::api::normalize_timestamp(&ts).map_err(pyo3::exceptions::PyValueError::new_err)?
        } else {
            ts.clone()
        };
        let read = py
            .allow_threads(|| {
                crate::git_graph::resolve_git_read(
                    &root,
                    branch,
                    &resolved_ts,
                    strict,
                    at.as_deref(),
                    valid,
                )
            })
            .map_err(pyo3::exceptions::PyValueError::new_err)?;
        let projection = py
            .allow_threads(|| crate::git_graph::projection_for_read(&root, &read))
            .map_err(pyo3::exceptions::PyRuntimeError::new_err)?;
        let start_owned = start_id.to_string();
        let kinds_for_bfs = kinds.clone();
        let graph_for_bfs = projection.graph.clone();
        let reached: Vec<(String, usize, String)> = py.allow_threads(move || {
            crate::graph::CodeGraph::traverse_bfs(
                &graph_for_bfs,
                &start_owned,
                max_depth,
                &kinds_for_bfs,
                up,
                down,
            )
        });
        let mut results = Vec::with_capacity(reached.len());
        for (id, depth, ek) in reached {
            let d = entity_ref_to_dict(py, &id, &projection.graph)
                .unwrap_or_else(|| unresolved_ref_to_dict(py, &id));
            if let Ok(dd) = d.downcast_bound::<pyo3::types::PyDict>(py) {
                let _ = dd.set_item("depth", depth);
                let _ = dd.set_item("edge_type", &ek);
            }
            results.push(d);
        }
        return Ok(results);
    }

    // ── Current-state in-memory BFS ─────────────────────────────────
    with_graph(|_graph, snap| {
        if !entity_exists(snap, start_id) {
            return Ok(Vec::new());
        }
        let snap_owned: std::sync::Arc<ProjectedGraph> = snap.clone();
        let snap_for_bfs: std::sync::Arc<ProjectedGraph> = snap_owned.clone();
        let start = start_id.to_string();
        let kinds_for_bfs = kinds.clone();
        let reached: Vec<(String, usize, String)> = py.allow_threads(move || {
            crate::graph::CodeGraph::traverse_bfs(
                &snap_for_bfs,
                &start,
                max_depth,
                &kinds_for_bfs,
                up,
                down,
            )
        });
        let mut results = Vec::with_capacity(reached.len());
        for (id, depth, ek) in reached {
            // R2-1: materialize non-concept nodes instead of dropping them.
            let d = entity_ref_to_dict(py, &id, &snap_owned)
                .unwrap_or_else(|| unresolved_ref_to_dict(py, &id));
            if let Ok(dd) = d.downcast_bound::<pyo3::types::PyDict>(py) {
                let _ = dd.set_item("depth", depth);
                let _ = dd.set_item("edge_type", &ek);
            }
            results.push(d);
        }
        Ok(results)
    })
}

/// Every call site extracted from one function and how the resolver classified
/// it: a list of `{name, path, line, col, status, target, reason}` dicts, in
/// source order. `status` is `function | method | constructor | builtin |
/// external | unresolved | pending`; `target` is the bound entity id (or the
/// name, for builtin/external); `reason` is set for `unresolved`. Returns
/// `None` for an unknown entity. This is the ground for "was the call
/// extracted at all" — `unresolved_targets` only lists the failures.
#[pyfunction]
fn call_sites(py: Python<'_>, entity_id: &str) -> PyResult<Option<Vec<PyObject>>> {
    with_graph(|_graph, snap| {
        let entity_id = canonical_entity_id(entity_id);
        let Some(sites) = crate::graph::CodeGraph::list_call_sites(snap, &entity_id) else {
            return Ok(None);
        };
        Ok(Some(
            sites
                .iter()
                .map(|s| {
                    let d = PyDict::new(py);
                    let _ = d.set_item("name", &s.name);
                    let _ = d.set_item("path", &s.path);
                    let _ = d.set_item("line", s.line);
                    let _ = d.set_item("col", s.col);
                    let _ = d.set_item("status", s.status);
                    let _ = d.set_item("target", &s.target);
                    let _ = d.set_item("reason", &s.reason);
                    d.into()
                })
                .collect(),
        ))
    })
}

/// Names behind the `traverse_unresolved` count (R2-12): the unresolved
/// call-target spellings for one function, so `diagnose --unresolved`
/// shows WHICH targets the graph cannot follow.
///
/// Returns a sorted, de-duplicated list; `[]` when the entity is unknown or
/// every call resolved.
#[pyfunction]
fn unresolved_targets(entity_id: &str) -> PyResult<Vec<String>> {
    with_graph(|_graph, snap| {
        Ok(crate::graph::CodeGraph::list_unresolved_targets(
            snap, entity_id,
        ))
    })
}

/// Count unresolved outgoing targets across the traversal from `start_id`.
/// Mirrors `traverse` (same BFS, direction/kinds normalization) but returns
/// the number of targets the walk could NOT follow — surfaces silent
/// truncation (plan 2.3) without changing the `traverse` contract.
///
/// `edge_kinds=None` (or an empty list) means every kind, as for `traverse`.
/// `direction` is `in`/`upstream`, `out`/`downstream` or `both`.
#[pyfunction]
#[pyo3(signature = (start_id, max_depth, edge_kinds=None, direction="out"))]
fn traverse_unresolved(
    py: Python<'_>,
    start_id: &str,
    max_depth: usize,
    edge_kinds: Option<Vec<String>>,
    direction: &str,
) -> PyResult<usize> {
    let edge_kinds = edge_kinds.unwrap_or_default();
    let (up, down) = match direction.trim().to_ascii_lowercase().as_str() {
        "in" | "upstream" => (true, false),
        "out" | "downstream" => (false, true),
        "both" => (true, true),
        other => {
            return Err(pyo3::exceptions::PyValueError::new_err(format!(
                "Unknown direction `{other}` (expected upstream/in, downstream/out, both)"
            )));
        }
    };

    let kinds: Vec<String> = normalize_edge_kinds(&edge_kinds);

    with_graph(|_graph, snap| {
        if !entity_exists(snap, start_id) {
            return Ok(0);
        }
        let snap_owned: std::sync::Arc<ProjectedGraph> = snap.clone();
        let start = start_id.to_string();
        let snap_for_bfs = snap_owned.clone();
        let kinds_for_bfs = kinds.clone();
        let reached: Vec<(String, usize, String)> = py.allow_threads(move || {
            crate::graph::CodeGraph::traverse_bfs(
                &snap_for_bfs,
                &start,
                max_depth,
                &kinds_for_bfs,
                up,
                down,
            )
        });
        let total: usize = reached
            .iter()
            .map(|(id, _, _)| {
                crate::graph::CodeGraph::count_unresolved_targets(&snap_owned, id, &kinds, down)
            })
            .sum();
        Ok(total)
    })
}

/// Entity counts plus provenance of the loaded graph.
///
/// `revision` is the **ledger** revision the graph was materialized from. It is
/// `None` for an `analyze()` without a store (`create_store=False`): such a graph
/// is fresh from source and has no ledger, which says nothing about git.
/// `indexed_at` is Unix seconds of the last commit (0.0 = never) and
/// `indexed_root` the directory the graph was built from.
#[pyfunction]
fn graph_stats(py: Python<'_>) -> PyResult<PyObject> {
    with_graph(|graph, snap| {
        let dict = PyDict::new(py);
        dict.set_item("modules", snap.modules.len())?;
        dict.set_item("classes", snap.classes.len())?;
        dict.set_item("functions", snap.functions.len())?;
        dict.set_item("imports", snap.imports.len())?;
        dict.set_item("constants", snap.constants.len())?;
        dict.set_item("type_aliases", snap.type_aliases.len())?;
        // §1.3: framework routes + their handler edges (reindex stats and
        // the init report count them).
        dict.set_item("routes", snap.routes.len())?;
        // DR-32 counting truth: `call_edges` counts every index pair, but
        // the ledger only holds the asserted share. The projection follows
        // three populations the ledger never asserted — route→handler
        // follows (§1.3), `external::` halves (R2-1: builtins, third-party,
        // re-export targets), and symbolic unresolved targets — so the
        // invariant `call_edges == asserted + external + unresolved +
        // route_edges` closes the gap from the stats alone, with
        // `asserted_call_edges` equal to live ledger CALLS rows.
        let has_row = |id: &str| {
            snap.functions.contains_key(id)
                || snap.classes.contains_key(id)
                || snap.modules.contains_key(id)
                || snap.imports.contains_key(id)
                || snap.constants.contains_key(id)
                || snap.type_aliases.contains_key(id)
                || snap.routes.contains_key(id)
        };
        let mut asserted = 0usize;
        let mut external = 0usize;
        let mut unresolved = 0usize;
        let mut route_edges = 0usize;
        for (caller, callees) in snap.callees_by_caller.iter() {
            let is_route = snap.routes.contains_key(caller.as_str());
            for callee in callees {
                if is_route {
                    route_edges += 1;
                } else if callee.starts_with("external::") {
                    external += 1;
                } else if has_row(callee) {
                    asserted += 1;
                } else {
                    unresolved += 1;
                }
            }
        }
        dict.set_item("route_edges", route_edges)?;
        dict.set_item("file_count", snap.file_to_modules.len())?;
        // Total call edges
        let total_calls: usize = snap.callees_by_caller.values().map(|s| s.len()).sum();
        dict.set_item("call_edges", total_calls)?;
        dict.set_item("asserted_call_edges", asserted)?;
        dict.set_item("external_call_edges", external)?;
        dict.set_item("unresolved_call_edges", unresolved)?;
        // Ledger revision this graph was materialized from (Stage 0.3 cache
        // key); None for graphs produced by `analyze` (fresh, unrevisioned).
        dict.set_item("revision", *LEDGER_REVISION.read())?;
        // Unix seconds of the last projection commit; 0.0 means never indexed.
        // The MCP staleness banner reads this.
        dict.set_item("indexed_at", graph.indexed_at())?;
        // Where the loaded graph was walked from. Callers compare it against
        // their own cwd: a graph belongs to one directory, and reusing dir
        // A's graph to answer about dir B is how stale, wrong-tree answers
        // look exactly like fresh ones.
        dict.set_item(
            "indexed_root",
            indexed_root().to_string_lossy().into_owned(),
        )?;
        Ok(dict.into())
    })
}

/// Read-only diagnostic: counts of every reverse/forward edge index.
/// Observability for the Phase-D back-fill (subclasses / importers /
/// overridden_by / overrides_base) and the call indexes. Cheap — one snap.
#[pyfunction]
fn index_edge_stats(py: Python<'_>) -> PyResult<PyObject> {
    with_graph(|_graph, snap| {
        let dict = PyDict::new(py);
        let count = |m: &std::collections::HashMap<String, std::collections::BTreeSet<String>>| {
            m.values().map(|s| s.len()).sum::<usize>()
        };
        dict.set_item("callers_by_callee", count(&snap.callers_by_callee))?;
        dict.set_item("callees_by_caller", count(&snap.callees_by_caller))?;
        dict.set_item("importers", count(&snap.importers))?;
        dict.set_item("subclasses", count(&snap.subclasses))?;
        dict.set_item("overridden_by", count(&snap.overridden_by))?;
        dict.set_item("overrides_base", snap.overrides_base.len())?;
        // How many Import entities actually resolved (resolution != Unresolved).
        let resolved_imports = snap
            .imports
            .values()
            .filter(|i| !matches!(i.resolution, crate::types::ImportResolution::Unresolved))
            .count();
        dict.set_item("resolved_imports", resolved_imports)?;
        // Keys-with-entries — useful even when edge count is 0 (shows the
        // index is non-empty but targets may have 0 inbound).
        dict.set_item("importer_keys", snap.importers.len())?;
        dict.set_item("subclass_keys", snap.subclasses.len())?;
        dict.set_item("overridden_by_keys", snap.overridden_by.len())?;
        // Ambiguous base-resolution findings (2.1b): count + truncated details.
        dict.set_item("ambiguous_bases", snap.ambiguous_bases.len())?;
        let details: Vec<PyObject> = snap
            .ambiguous_bases
            .iter()
            .take(20)
            .map(|a| {
                let d = PyDict::new(py);
                d.set_item("class", &a.class_name)?;
                d.set_item("base", &a.base_name)?;
                d.set_item("candidates", a.candidates.clone())?;
                Ok(d.into())
            })
            .collect::<PyResult<_>>()?;
        dict.set_item("ambiguous_base_details", details)?;
        Ok(dict.into())
    })
}

/// Detect code smells (architectural issues) across the resolved graph.
///
/// Runs the native `SmellEngine` (see `smells/`) over the current snapshot
/// with the GIL released, then materializes findings as dicts. Findings can
/// be filtered by `entity_id` and/or `rule_id`; each carries its rule id,
/// entity id + name, severity, message, and the metric signals that triggered
/// it.
#[pyfunction]
#[pyo3(signature = (entity_id=None, rule_id=None, strictness="normal"))]
fn get_smells(
    py: Python<'_>,
    entity_id: Option<String>,
    rule_id: Option<String>,
    strictness: &str,
) -> PyResult<Vec<PyObject>> {
    // Unknown values are a loud typed error, never silently coerced (Stage 0.4).
    let strictness = crate::smells::profile::Strictness::parse(strictness)
        .map_err(pyo3::exceptions::PyValueError::new_err)?;
    with_graph_snapshot(|snap| {
        let engine = crate::smells::engine::SmellEngine::new();
        let snap_owned: Arc<ProjectedGraph> = snap.clone();
        let findings =
            py.allow_threads(move || engine.run_with_strictness(&snap_owned, strictness));

        let mut results = Vec::with_capacity(findings.len());
        for f in &findings {
            if let Some(ref eid) = entity_id {
                if &f.entity_id != eid {
                    continue;
                }
            }
            if let Some(ref rid) = rule_id {
                if &f.rule_id != rid {
                    continue;
                }
            }

            let dict = PyDict::new(py);
            dict.set_item("rule_id", &f.rule_id)?;
            dict.set_item("entity_id", &f.entity_id)?;
            dict.set_item("severity", f.severity.as_str())?;
            dict.set_item("message", &f.message)?;
            if let Some(name) = entity_name_of(&f.entity_id, &snap) {
                dict.set_item("entity_name", name)?;
            }

            let signals = PyDict::new(py);
            for (k, v) in &f.signals {
                signals.set_item(k, *v)?;
            }
            dict.set_item("signals", signals)?;
            dict.set_item("schema_version", crate::api::JSON_SCHEMA_VERSION)?;

            results.push(dict.into());
        }
        Ok(results)
    })
}

/// Look up a human-readable name for an entity id.
fn entity_name_of(entity_id: &str, snap: &ProjectedGraph) -> Option<String> {
    if let Some(f) = snap.functions.get(entity_id) {
        Some(f.name.clone())
    } else if let Some(c) = snap.classes.get(entity_id) {
        Some(c.name.clone())
    } else {
        snap.modules.get(entity_id).map(|m| m.name.clone())
    }
}

/// Ranked dead-code findings: functions unreachable from any entry point.
///
/// Stage 1 — the mirror image of `affected`. Parameters mirror fossil's
/// `analyze_dead_code` schema so agent prompts migrate trivially. Findings
/// below `min_confidence` are filtered; output is capped at `max_findings`,
/// ranked by confidence then removable lines.
#[pyfunction]
#[pyo3(signature = (min_confidence=0.6, include_test_reachable=false, max_findings=100))]
fn find_dead_code(
    py: Python<'_>,
    min_confidence: f32,
    include_test_reachable: bool,
    max_findings: usize,
) -> PyResult<Vec<PyObject>> {
    if !(0.0..=1.0).contains(&min_confidence) {
        return Err(pyo3::exceptions::PyValueError::new_err(
            "min_confidence must be in [0.0, 1.0]",
        ));
    }
    with_graph_snapshot(|snap| {
        let snap_owned: Arc<ProjectedGraph> = snap.clone();
        let options = crate::graph::deadcode::DeadCodeOptions {
            include_test_only: include_test_reachable,
            root: INDEXED_ROOT.read().clone(),
        };
        let findings =
            py.allow_threads(move || crate::graph::deadcode::detect_dead(&snap_owned, options));

        let mut results = Vec::new();
        for f in findings.iter().filter(|f| f.score >= min_confidence) {
            if results.len() >= max_findings {
                break;
            }
            let dict = PyDict::new(py);
            dict.set_item("entity_id", &f.entity_id)?;
            dict.set_item("kind", f.kind.as_str())?;
            dict.set_item("tier", f.tier.as_str())?;
            dict.set_item("score", f.score)?;
            dict.set_item("removable_lines", f.removable_lines)?;
            dict.set_item("schema_version", crate::api::JSON_SCHEMA_VERSION)?;
            // §2.6: reasons travel with the finding, so a 0.9 is checkable.
            dict.set_item("evidence", f.evidence.clone())?;
            if let Some(dist) = f.nearest_root_distance {
                dict.set_item("nearest_root_distance", dist as u32)?;
            }
            if let Some(name) = entity_name_of(&f.entity_id, &snap) {
                dict.set_item("entity_name", name)?;
            }
            // F7: every finding carries its location — an id without a
            // file cannot be acted on. Fall back to the id-embedded path
            // when the function record itself is gone.
            if let Some(func) = snap.functions.get(&f.entity_id) {
                let file = snap
                    .modules
                    .get(&func.parent_module)
                    .map(|m| m.path.to_string_lossy().to_string())
                    .unwrap_or_else(|| func.id.split("::").next().unwrap_or("").to_string());
                dict.set_item("file", file)?;
                dict.set_item("line", func.line as u32)?;
            } else {
                dict.set_item("file", f.entity_id.split("::").next().unwrap_or(""))?;
                dict.set_item("line", 0u32)?;
            }
            results.push(dict.into());
        }
        Ok(results)
    })
}

/// Rank entity ids by structural importance (Stage 5).
///
/// Harmonic centrality over transitive dependents (callers), normalized
/// 0..=1, computed once per graph revision and cached. Returns
/// `(entity_id, score)` pairs sorted descending; unknown ids score 0.0.
#[pyfunction]
fn rank_by_centrality(py: Python<'_>, entity_ids: Vec<String>) -> PyResult<Vec<(String, f64)>> {
    with_graph_snapshot(|snap| {
        let snap_owned: Arc<ProjectedGraph> = snap.clone();
        let map = py.allow_threads(move || {
            crate::graph::centrality::cached_harmonic_centrality(&snap_owned, 3)
        });
        let mut pairs: Vec<(String, f64)> = entity_ids
            .into_iter()
            .map(|id| {
                let raw = map.get(&id).copied().unwrap_or(0.0);
                (id, (raw * 1000.0).round() / 1000.0)
            })
            .collect();
        pairs.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        Ok(pairs)
    })
}

/// Token-level clone groups (Types 1–3) across the indexed codebase.
///
/// Stage 2 — parameter names mirror fossil's `detect_clones` so agent prompts
/// migrate trivially. Type-1 = identical bodies, Type-2 = renamed
/// identifiers/literals, Type-3 = true shingle Jaccard ≥ `min_similarity`
/// over LSH candidates only.
#[pyfunction]
#[pyo3(signature = (min_lines=10, min_similarity=0.8, max_groups=100))]
fn find_clones(
    py: Python<'_>,
    min_lines: usize,
    min_similarity: f64,
    max_groups: usize,
) -> PyResult<Vec<PyObject>> {
    if !(0.0..=1.0).contains(&min_similarity) {
        return Err(pyo3::exceptions::PyValueError::new_err(
            "min_similarity must be in [0.0, 1.0]",
        ));
    }
    with_graph_snapshot(|snap| {
        let snap_owned: Arc<ProjectedGraph> = snap.clone();
        let options = crate::clones::CloneOptions {
            min_lines,
            min_similarity,
        };
        // F1 defense-in-depth: a panic inside detection must become a tool
        // error, never a dead Tokio worker / hung stdio session.
        let groups = py.allow_threads(move || {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                crate::clones::detect_clones(&snap_owned, options)
            }))
        });
        let groups = groups.map_err(|_| {
            pyo3::exceptions::PyRuntimeError::new_err(
                "clone detection panicked internally (please report with min_lines/min_similarity); no results — not a clean scan",
            )
        })?;

        let mut results = Vec::new();
        for g in groups.iter().take(max_groups) {
            let dict = PyDict::new(py);
            dict.set_item("clone_type", g.clone_type.as_str())?;
            dict.set_item("similarity", g.similarity)?;
            dict.set_item("confidence_tier", g.confidence_tier.as_str())?;
            dict.set_item("schema_version", crate::api::JSON_SCHEMA_VERSION)?;
            // `reason` is null for ordinary clones; "literal-table" says the
            // shape matched but the bodies are key/value tables (§6.3).
            dict.set_item("reason", g.reason)?;

            // One read per file: instances repeat files, and the source is
            // only needed to turn the byte span into a line range (§5.4).
            let mut sources: std::collections::HashMap<String, Vec<u8>> =
                std::collections::HashMap::new();
            let instances: Vec<PyObject> = g
                .instances
                .iter()
                .map(|inst| {
                    let source = sources.entry(inst.file.clone()).or_insert_with(|| {
                        crate::graph::module_resolution::read_project_file(&inst.file).into_bytes()
                    });
                    let (start_line, start_col) =
                        crate::types::line_col_at(source, inst.span.start);
                    let (end_line, end_col) = crate::types::line_col_at(source, inst.span.end);
                    let d = PyDict::new(py);
                    let _ = d.set_item("entity_id", &inst.entity_id);
                    let _ = d.set_item("file", &inst.file);
                    let _ = d.set_item("span_start", inst.span.start);
                    let _ = d.set_item("span_end", inst.span.end);
                    let _ = d.set_item("start_line", start_line);
                    let _ = d.set_item("start_col", start_col);
                    let _ = d.set_item("end_line", end_line);
                    let _ = d.set_item("end_col", end_col);
                    d.into()
                })
                .collect();
            dict.set_item("instances", PyList::new(py, &instances)?)?;
            results.push(dict.into());
        }
        Ok(results)
    })
}

/// AI-scaffolding & secrets scan over the indexed project.
///
/// Stage 3 — parameter names mirror fossil's `fossil_detect_scaffolding`.
/// Walks the indexed root (gitignore-compliant) for comment markers, temp-
/// file names and (opt-in) redacted secrets; adds placeholder-body findings
/// from the resolved projection when a graph is loaded. Secrets are ALWAYS
/// redacted in output.
#[pyfunction]
#[pyo3(signature = (include_secrets=false, max_findings=100))]
fn find_scaffolding(
    py: Python<'_>,
    include_secrets: bool,
    max_findings: usize,
) -> PyResult<Vec<PyObject>> {
    let root: PathBuf = INDEXED_ROOT.read().clone().ok_or_else(|| {
        pyo3::exceptions::PyRuntimeError::new_err("No graph loaded — run coderadar init first")
    })?;
    let root = crate::fs::strip_verbatim_prefix(root);

    let cfg = crate::scaffold::ScaffoldConfig {
        include_secrets,
        ..Default::default()
    };
    let mut findings = py.allow_threads(|| crate::scaffold::scan_path(&root, &cfg));

    // Placeholder bodies ride the resolved projection when it is loaded;
    // a cold/no graph degrades to file-walk signals only (honest subset).
    // The stats travel as a trailing `scan-stats` dict so agents can tell
    // a clean scan from a degraded one (F13: skips were silent).
    let mut stats = crate::scaffold::PlaceholderStats::default();
    let mut placeholder_degraded = false;
    if let Ok((placeholders, ph_stats)) = with_graph_snapshot(
        |snap| -> PyResult<(
            Vec<crate::scaffold::ScaffoldFinding>,
            crate::scaffold::PlaceholderStats,
        )> {
            let snap_owned: Arc<ProjectedGraph> = snap.clone();
            let (placeholders, ph_stats) =
                py.allow_threads(move || crate::scaffold::scan_placeholder_bodies(&snap_owned));
            Ok((placeholders, ph_stats))
        },
    ) {
        stats = ph_stats;
        findings.extend(placeholders);
    } else {
        placeholder_degraded = true;
    }
    if stats.skipped_no_module + stats.skipped_unreadable + stats.skipped_span > 0 {
        eprintln!(
            "[coderadar] placeholder scan: {} functions, {} stubs, {} skipped (no-module: {}, unreadable: {}, span: {}; {} via id fallback)",
            stats.functions, stats.stubs,
            stats.skipped_no_module + stats.skipped_unreadable + stats.skipped_span,
            stats.skipped_no_module, stats.skipped_unreadable, stats.skipped_span,
            stats.resolved_via_id_fallback
        );
    }

    // F15: cap PER KIND, not over the raw list. File-walk signals (comment
    // markers) used to crowd secrets and stubs past a single global cap so
    // they vanished silently; each kind now keeps up to max_findings.
    let mut results = Vec::new();
    for kind_order in ["placeholder-body", "secret", "comment-marker", "temp-file"] {
        for f in findings
            .iter()
            .filter(|f| f.kind.as_str() == kind_order)
            .take(max_findings)
        {
            let dict = PyDict::new(py);
            dict.set_item("kind", f.kind.as_str())?;
            // Root-relative, forward slashes — the same spelling every other
            // finding type uses (plan §5.3).
            dict.set_item("file", crate::fs::display_path(&root, &f.file))?;
            dict.set_item("line", f.line as u32)?;
            dict.set_item("label", &f.label)?;
            dict.set_item("snippet", &f.snippet)?;
            dict.set_item("schema_version", crate::api::JSON_SCHEMA_VERSION)?;
            results.push(dict.into());
        }
    }
    // Trailing stats row for the renderer footer (F13 visibility).
    {
        let dict = PyDict::new(py);
        dict.set_item("kind", "scan-stats")?;
        dict.set_item("file", "")?;
        dict.set_item("line", 0u32)?;
        dict.set_item(
            "label",
            format!(
                "placeholder scan: {} functions, {} stubs, {} skipped (no-module {}, unreadable {}, span {}; {} via id fallback){}",
                stats.functions,
                stats.stubs,
                stats.skipped_no_module + stats.skipped_unreadable + stats.skipped_span,
                stats.skipped_no_module,
                stats.skipped_unreadable,
                stats.skipped_span,
                stats.resolved_via_id_fallback,
                if placeholder_degraded {
                    "; placeholder scan DEGRADED (no graph — file-walk signals only)"
                } else {
                    ""
                }
            ),
        )?;
        dict.set_item("snippet", "")?;
        dict.set_item("schema_version", crate::api::JSON_SCHEMA_VERSION)?;
        results.push(dict.into());
    }
    Ok(results)
}

/// Persist in-memory vectors to the configured store (OKFgraph default or
/// the local disposable `vectors.bin`): `{persisted, skipped, model,
/// dimension, healed, store}`.
#[pyfunction]
#[pyo3(signature = (model, entries))]
fn persist_embeddings(
    py: Python<'_>,
    model: &str,
    entries: Vec<(String, String)>,
) -> PyResult<PyObject> {
    let report = py
        .allow_threads(|| crate::api::persist_embeddings(model, entries))
        .map_err(pyo3::exceptions::PyRuntimeError::new_err)?;
    let out = PyDict::new(py);
    let field = |key: &str| report.get(key).cloned().unwrap_or(serde_json::Value::Null);
    out.set_item("persisted", json_to_py(py, &field("persisted"))?)?;
    out.set_item("skipped", json_to_py(py, &field("skipped"))?)?;
    out.set_item("model", json_to_py(py, &field("model"))?)?;
    out.set_item("dimension", json_to_py(py, &field("dimension"))?)?;
    out.set_item("healed", json_to_py(py, &field("healed"))?)?;
    out.set_item("store", json_to_py(py, &field("store"))?)?;
    Ok(out.into())
}

/// Refill in-memory vectors from the local disposable cache. For the
/// OKFgraph store this is an honest no-op (search reads the shared space
/// directly): zeros with the configured pins.
#[pyfunction]
fn rehydrate_embeddings(py: Python<'_>, model: &str) -> PyResult<PyObject> {
    let pins = crate::vector_store::active_pins();
    if model != pins.model {
        return Err(pyo3::exceptions::PyRuntimeError::new_err(format!(
            "InvalidRequest: embedding model {model:?} differs from configured pin {:?}",
            pins.model
        )));
    }
    let kind = crate::vector_store::store_kind(&pins)
        .map_err(pyo3::exceptions::PyRuntimeError::new_err)?;
    let (done, skipped_no_hash, skipped_present, skipped_unknown, table_rows) =
        with_graph(|graph, snap| match kind {
            crate::vector_store::StoreKind::Okfgraph => {
                Ok::<_, pyo3::PyErr>((0usize, 0usize, 0usize, 0usize, 0usize))
            }
            crate::vector_store::StoreKind::Local => {
                let root = crate::indexed_root();
                let (entries, no_hash, present, unknown, rows, _, _) =
                    crate::vector_store::local_rehydrate_entries(snap, model, &root)
                        .map_err(pyo3::exceptions::PyRuntimeError::new_err)?;
                let (done, missing) = graph
                    .set_embeddings_bulk(entries)
                    .map_err(pyo3::exceptions::PyRuntimeError::new_err)?;
                if !missing.is_empty() {
                    return Err(pyo3::exceptions::PyRuntimeError::new_err(format!(
                        "rehydrate race: {} entities vanished between snapshot and write — retry",
                        missing.len()
                    )));
                }
                Ok((done, no_hash, present, unknown, rows))
            }
        })?;
    let out = PyDict::new(py);
    out.set_item("rehydrated", done)?;
    out.set_item("skipped_no_hash", skipped_no_hash)?;
    out.set_item("skipped_present", skipped_present)?;
    out.set_item("skipped_unknown", skipped_unknown)?;
    out.set_item("table_rows", table_rows)?;
    out.set_item("model", &pins.model)?;
    out.set_item("dimension", pins.dimension)?;
    Ok(out.into())
}

/// Hybrid keyword+vector search: `{id, score, vector_rank, keyword_rank}`
/// fused by reciprocal rank fusion (RRF_K=60, depth max(5*top_k,50)).
#[pyfunction]
#[pyo3(signature = (model, query_text, query_vec, top_k = 10))]
fn search_hybrid(
    py: Python<'_>,
    model: &str,
    query_text: &str,
    query_vec: Vec<f64>,
    top_k: usize,
) -> PyResult<PyObject> {
    let value = py
        .allow_threads(|| crate::api::search_hybrid_vec(model, query_text, &query_vec, top_k))
        .map_err(pyo3::exceptions::PyRuntimeError::new_err)?;
    json_to_py(py, &value)
}

/// Vector similarity search against the configured vector store.
#[pyfunction]
fn search_similar(py: Python<'_>, query_vec: Vec<f64>, top_k: usize) -> PyResult<Vec<PyObject>> {
    let value = py
        .allow_threads(|| crate::api::search_similar_vec(&query_vec, top_k))
        .map_err(pyo3::exceptions::PyRuntimeError::new_err)?;
    let obj = json_to_py(py, &value)?;
    let bound = obj.bind(py);
    let list = bound
        .downcast::<PyList>()
        .map_err(|e| pyo3::exceptions::PyRuntimeError::new_err(format!("{e}")))?;
    let mut out = Vec::with_capacity(list.len());
    for item in list.iter() {
        out.push(item.unbind());
    }
    Ok(out)
}

/// Load a project projection from Git/worktree + the disposable cache.
///
/// `db_path` is a compatibility parameter only; the Macrame store is never
/// opened by the runtime in Phase 3. `root` names the project directory
/// (derived from a `.coderadar/cache/graph.bin` path when omitted).
#[pyfunction]
#[pyo3(signature = (db_path, root=None))]
fn load_snapshot(py: Python<'_>, db_path: &str, root: Option<&str>) -> PyResult<PyObject> {
    use crate::graph::cold_start::ColdStartStats;

    let root_owned = root.map(|r| r.to_string()).or_else(|| {
        let path = std::path::Path::new(db_path);
        if path.file_name().and_then(|n| n.to_str()) == Some("graph.bin") {
            path.parent()
                .and_then(|p| p.parent())
                .and_then(|p| p.parent())
                .map(|p| p.to_string_lossy().into_owned())
        } else {
            None
        }
    });
    let root_for_load = root_owned.clone().unwrap_or_else(|| {
        std::env::current_dir()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned()
    });
    let (snap, indexed_at): (Arc<ProjectedGraph>, f64) = py.allow_threads(|| -> PyResult<_> {
        let _ = crate::config_activation::activate_root(std::path::Path::new(&root_for_load));
        let snap = crate::api::load_projection(db_path, Some(&root_for_load))
            .map_err(pyo3::exceptions::PyRuntimeError::new_err)?;
        let indexed_at = crate::cache::cache_path(std::path::Path::new(&root_for_load))
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs_f64())
            .unwrap_or(0.0);
        Ok((snap, indexed_at))
    })?;
    let stats = ColdStartStats::from_projection(&snap);
    let revision = 0i64;
    *LEDGER_REVISION.write() = Some(revision);
    crate::storage::reset_blob_stats();
    crate::storage::reset_edge_persist_error();
    if let Some(r) = root_owned {
        *INDEXED_ROOT.write() =
            Some(std::fs::canonicalize(&r).unwrap_or_else(|_| std::path::PathBuf::from(r)));
    }

    let dict = PyDict::new(py);
    dict.set_item("revision", revision)?;
    dict.set_item("indexed_at", indexed_at)?;
    dict.set_item("modules", stats.modules)?;
    dict.set_item("classes", stats.classes)?;
    dict.set_item("functions", stats.functions)?;
    dict.set_item("imports", stats.imports)?;
    dict.set_item("constants", stats.constants)?;
    dict.set_item("type_aliases", stats.type_aliases)?;
    dict.set_item("resolved_call_pairs", stats.resolved_call_pairs)?;
    dict.set_item("synthetic_edges", stats.synthetic_edges)?;
    dict.set_item("skipped_field_concepts", stats.skipped_field_concepts)?;
    Ok(dict.into())
}

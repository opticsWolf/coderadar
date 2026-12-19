// CodeRadar v3.6 — Rust Core Library
// PyO3 bindings for the Python layer (MCP server, CLI, resolvers).

pub mod agent;
pub mod annotations;
pub mod api;
pub mod cache;
pub mod clones;
pub mod coldstart;
pub mod config_activation;
pub mod extract;
mod ffi_config;
mod ffi_convert;
mod ffi_git;
mod ffi_synthetic;
mod ffi_watcher;
pub mod frameworks;
pub mod fs;
pub mod git_graph;
pub mod git_history;
pub mod graph;
pub mod lsp;
pub mod mcp_catalogue;
pub mod mcp_runtime;
pub mod mutation;
pub mod okf;
pub mod query;
pub mod render_api;
pub mod render_data;
pub mod render_remaining;
pub mod render_support;
pub mod resolve;
pub mod scaffold;
pub mod scoring;
pub mod smells;
pub mod storage;
pub mod types;

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::ffi_convert::{
    class_to_dict, constant_to_dict, entity_exists, entity_ref_to_dict, function_to_dict,
    import_to_dict, module_to_dict, route_to_dict, type_alias_to_dict, unresolved_ref_to_dict,
};

use parking_lot::RwLock;
use pyo3::prelude::*;
use pyo3::types::{PyDict, PyList};
use std::path::PathBuf;

use crate::graph::CodeGraph;
use crate::graph::ImportGraph;
use crate::query::exec::{execute_query, QueryIterator};
use crate::query::grammar::parse_query;
use crate::types::{
    Class, Constant, EmbeddingVec, Function, Import, Module, ProjectedGraph, Route, TypeAlias,
};

// ── Python Module ──────────────────────────────────────────────────────────

#[pymodule]
fn _core(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add_function(wrap_pyfunction!(analyze, m)?)?;
    m.add_function(wrap_pyfunction!(query_graph, m)?)?;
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
    m.add_function(wrap_pyfunction!(ingest_history, m)?)?;
    m.add_function(wrap_pyfunction!(reingest_merged_commits, m)?)?;
    m.add_function(wrap_pyfunction!(backfill_commit_index, m)?)?;
    m.add_function(wrap_pyfunction!(store_status, m)?)?;
    m.add_function(wrap_pyfunction!(backfill_commit_messages, m)?)?;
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
    m.add_function(wrap_pyfunction!(archive, m)?)?;
    m.add_function(wrap_pyfunction!(search_entities, m)?)?;
    m.add_function(wrap_pyfunction!(graph_stats, m)?)?;
    m.add_function(wrap_pyfunction!(index_edge_stats, m)?)?;
    m.add_function(wrap_pyfunction!(get_smells, m)?)?;
    m.add_function(wrap_pyfunction!(find_dead_code, m)?)?;
    m.add_function(wrap_pyfunction!(rank_by_centrality, m)?)?;
    m.add_function(wrap_pyfunction!(find_clones, m)?)?;
    m.add_function(wrap_pyfunction!(find_scaffolding, m)?)?;
    m.add_function(wrap_pyfunction!(load_snapshot, m)?)?;
    m.add_function(wrap_pyfunction!(store_repair, m)?)?;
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

// ── Internal state ─────────────────────────────────────────────────────────

pub(crate) static GLOBAL_GRAPH: std::sync::LazyLock<RwLock<Option<CodeGraph>>> =
    std::sync::LazyLock::new(|| RwLock::new(None));

/// Root the current graph was indexed from.
///
/// The mutation policy confines writes to it, so a plan cannot reach outside
/// the project it was planned against. Set by `analyze`.
pub(crate) static INDEXED_ROOT: std::sync::LazyLock<RwLock<Option<std::path::PathBuf>>> =
    std::sync::LazyLock::new(|| RwLock::new(None));

/// The indexed root for write-path canonicalization (F14): `analyze` sets
/// it (canonicalized absolute); before any analyze, or when it cannot be
/// read, the process working directory stands in.
pub(crate) fn indexed_root() -> std::path::PathBuf {
    if let Some(root) = INDEXED_ROOT.read().clone() {
        return crate::fs::strip_verbatim_prefix(root);
    }
    std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."))
}

/// The configuration every consumer in this process reads.
///
/// `.coderadar.toml` is loaded and validated on the Python side, then pushed
/// here by `set_config`. Everything that used to call `GraphConfig::default()`
/// at its own construction site now reads this instead, so a project's
/// settings reach `analyze`, the mutation policy and the resolver alike.
/// Untouched, it *is* `GraphConfig::default()` — no config file means no
/// behaviour change.
pub(crate) static ACTIVE_CONFIG: std::sync::LazyLock<RwLock<Arc<graph::GraphConfig>>> =
    std::sync::LazyLock::new(|| RwLock::new(Arc::new(graph::GraphConfig::default())));

/// Ledger revision the current graph was materialized from — the
/// `MaterializedState.seq_anchor` from `load_snapshot` (v0.8 P1). This is
/// the Stage 0.3 analysis-cache key: a cache entry is only valid for the
/// revision it was computed on. `None` means the graph came from `analyze`
/// (no revision was observed) or nothing is loaded.
static LEDGER_REVISION: std::sync::LazyLock<RwLock<Option<i64>>> =
    std::sync::LazyLock::new(|| RwLock::new(None));

pub(crate) fn active_config() -> Arc<graph::GraphConfig> {
    ACTIVE_CONFIG.read().clone()
}

/// Build a MutationEngine confined to the indexed root.
fn mutation_engine() -> mutation::MutationEngine {
    let engine = mutation::MutationEngine::new(active_config().mutation.clone());
    match INDEXED_ROOT.read().clone() {
        Some(root) => engine.with_project_root(root),
        None => engine,
    }
}

/// Process-wide per-root disk-attempt mutexes.
///
/// `apply_mutation` may be called directly, bypassing the Python facade's
/// operation lock. Serializing disk phases here guarantees two
/// same-process attempts cannot share unique artifacts (their ids already
/// differ) or interleave read/prepare/backup/install/verify/compensation.
/// Lock ordering is deliberate: acquire this root lock BEFORE `with_graph`
/// takes the global graph read guard. Never acquire it while holding
/// `GLOBAL_GRAPH.write()`.
static DISK_ATTEMPT_LOCKS: std::sync::LazyLock<
    dashmap::DashMap<PathBuf, Arc<parking_lot::Mutex<()>>>,
> = std::sync::LazyLock::new(dashmap::DashMap::new);

fn disk_attempt_lock_for(root: PathBuf) -> Arc<parking_lot::Mutex<()>> {
    DISK_ATTEMPT_LOCKS
        .entry(root)
        .or_insert_with(|| Arc::new(parking_lot::Mutex::new(())))
        .clone()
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

/// Map a temporal-engine error onto the Python surface (P4, DR-40):
/// unknown/refused lineage names are caller errors (`ValueError` →
/// `InvalidRequest` upstairs), everything else is an engine failure
/// (`RuntimeError` → `EngineError`). A typo'd branch must refuse loudly,
/// never read as the trunk.
fn temporal_err(e: macrame::DbError) -> PyErr {
    match e {
        macrame::DbError::UnknownBranch(name) => pyo3::exceptions::PyValueError::new_err(format!(
            "unknown branch {name:?}: fork it first"
        )),
        macrame::DbError::InvalidBranchId(name) => {
            pyo3::exceptions::PyValueError::new_err(format!("invalid branch name {name:?}"))
        }
        other => pyo3::exceptions::PyRuntimeError::new_err(format!("{other:?}")),
    }
}

// INV-12 narrowed (P5d): the mode flag records how the store was *filled*
// — `index-now` by `analyze`, `commit-time` by `ingest-history` — and no
// longer decides what it may accept. The law is now per row: every row's
// axes mean what its `source` says (INV-17). A `commit-time` store accepts
// an observation write, and the rows it writes say so in
// `extra.coderadar.source`, stamped at the instant the writer saw the tree.

/// Map an ingest failure to the error the Python layer contracts on:
/// caller-caused refusals (bad branch, bad revision, ancestry, cursor,
/// mode) are `ValueError` → `InvalidRequest`; store and git-infrastructure
/// failures are `RuntimeError` → `EngineError`.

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

// Entity → dict converters live in ffi/convert.rs (DR-28 split).

/// Where the Macrame store file goes for `root`.
///
/// `[database] path` is taken relative to the project root unless it is
/// already absolute, so a config cannot silently scatter stores outside the
/// project it configures.
fn store_path_for(root: &str, db: &graph::DatabaseConfig) -> std::path::PathBuf {
    let configured = std::path::Path::new(&db.path);
    if configured.is_absolute() {
        configured.to_path_buf()
    } else {
        std::path::Path::new(root).join(configured)
    }
}

/// The file walk `analyze` runs, honouring `[project] roots` and `exclude`.
///
/// Empty `roots` walks the whole project — the behaviour every caller had
/// before the config was wired, and the one a project that does not set
/// Build directories excluded from the walk by default.
///
/// BUGS_QUIRKS closing note: a project whose build output wasn't gitignored
/// indexed 34 files where 13 were real, polluting counts and smells. These
/// are always applied on top of `[project] exclude`; they are defaults, not
/// configuration — pointing `roots` at `target/` explicitly still works.
///
/// F7 follow-up: the dotted/hidden entries (`.venv/`, `.git/`, …) duplicate
/// what the `ignore` crate's hidden-file filter already skips, deliberately:
/// explicit defaults are visible (`stats` prints them, `default_excludes()`
/// exposes them to the Python passes) instead of implicit walker behavior.
/// Keep this list in sync with the fallback copy in
/// `py_agent/src/coderadar/excludes.py`.
pub(crate) const DEFAULT_EXCLUDES: &[&str] = &[
    ".venv/",
    "venv/",
    "node_modules/",
    "site-packages/",
    "target/",
    "dist/",
    "build/",
    "__pycache__/",
    ".mypy_cache/",
    ".tox/",
    ".git/",
    ".hg/",
    ".svn/",
    ".coderadar/",
    ".pytest_cache/",
];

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

/// `roots` keeps. `exclude` patterns are gitignore-syntax globs applied on
/// top of the `.gitignore` rules `ignore` already reads. `extra` is the
/// one-shot `--exclude` / `analyze(exclude=[…])` layer for the run.
pub(crate) fn project_walk(
    root: &str,
    project: &graph::ProjectConfig,
    extra: &[String],
) -> ignore::Walk {
    let root_path = std::path::Path::new(root);
    let mut builder = match project.roots.first() {
        Some(first) => ignore::WalkBuilder::new(root_path.join(first)),
        None => ignore::WalkBuilder::new(root_path),
    };
    for extra_root in project.roots.iter().skip(1) {
        builder.add(root_path.join(extra_root));
    }

    // User patterns, then one-shot extras, then the built-in build-dir
    // defaults — always, regardless of whether the user configured any.
    let owned: Vec<String> = extra.to_vec();
    let all_excludes: Vec<&str> = project
        .exclude
        .iter()
        .map(String::as_str)
        .chain(owned.iter().map(String::as_str))
        .chain(DEFAULT_EXCLUDES.iter().copied())
        .collect();
    if let Some(o) = build_exclude_overrides(root_path, &all_excludes) {
        builder.overrides(o);
    }

    builder.build()
}

/// Shared exclusion matcher (item 7): config `exclude` + one-shot extras +
/// built-in defaults, in gitignore grammar. The walk consumes the patterns
/// through `build_exclude_overrides` (WalkBuilder needs `Override`);
/// retraction and the watcher consume them through `path_excluded` — one
/// pattern source, one grammar, every pass.
///
/// An override without "!" is a whitelist; negating it makes it a skip,
/// which is what `exclude` means.
fn build_exclude_overrides(
    root_path: &std::path::Path,
    patterns: &[&str],
) -> Option<ignore::overrides::Override> {
    if patterns.is_empty() {
        return None;
    }
    let mut overrides = ignore::overrides::OverrideBuilder::new(root_path);
    for pattern in patterns {
        if let Err(e) = overrides.add(&format!("!{}", pattern)) {
            eprintln!("Warning: ignoring bad exclude pattern {:?}: {}", pattern, e);
        }
    }
    match overrides.build() {
        Ok(o) => Some(o),
        Err(e) => {
            eprintln!("Warning: exclude patterns not applied: {}", e);
            None
        }
    }
}

pub(crate) fn exclusion_gitignore(extra: &[String]) -> Option<ignore::gitignore::Gitignore> {
    let config = active_config();
    let owned: Vec<String> = extra.to_vec();
    let patterns: Vec<&str> = config
        .project
        .exclude
        .iter()
        .map(String::as_str)
        .chain(owned.iter().map(String::as_str))
        .chain(DEFAULT_EXCLUDES.iter().copied())
        .collect();
    if patterns.is_empty() {
        return None;
    }
    let mut builder = ignore::gitignore::GitignoreBuilder::new(".");
    for pattern in &patterns {
        if let Err(e) = builder.add_line(None, pattern) {
            eprintln!("Warning: ignoring bad exclude pattern {:?}: {}", pattern, e);
        }
    }
    match builder.build() {
        Ok(g) => Some(g),
        Err(e) => {
            eprintln!("Warning: exclude matcher not built: {}", e);
            None
        }
    }
}

/// One shared `path_excluded(rel)` (item 7): the path itself (with caller-
/// supplied `is_dir` — dir-only patterns like `.venv/` need it), then each
/// ancestor dir — files inherit their directories' exclusion. `rel` is
/// project-root-relative; absolute paths only match unanchored (`name/`)
/// patterns.
pub(crate) fn path_excluded(
    matcher: &ignore::gitignore::Gitignore,
    rel: &std::path::Path,
    is_dir: bool,
) -> bool {
    use ignore::Match;
    if matches!(matcher.matched(rel, is_dir), Match::Ignore(_)) {
        return true;
    }
    let mut anc = rel.parent();
    while let Some(a) = anc {
        if a.as_os_str().is_empty() {
            break;
        }
        if matches!(matcher.matched(a, true), Match::Ignore(_)) {
            return true;
        }
        anc = a.parent();
    }
    false
}

/// Retire live concepts whose file head is not the canonical form (F14
/// migration): forward-slash `update_file` ids (`tests/x.py::f`), bare
/// names and absolute paths from absolute-root analyzes. Fresh writes are
/// canonical since the fix, so anything else is an orphan no write path
/// will ever touch again — the same reasoning as F6's v1 retirement.
fn retire_noncanonical_concepts(store: &crate::storage::CodeGraphStore) -> macrame::Result<usize> {
    use crate::graph::module_resolution::is_canonical_file_head;
    let doomed: Vec<String> = store
        .live_concept_ids()?
        .into_iter()
        .filter(|id| {
            let head = id.split("::").next().unwrap_or("");
            !head.is_empty() && !is_canonical_file_head(head)
        })
        .collect();
    if doomed.is_empty() {
        return Ok(0);
    }
    let (n, _) = store.retire_entities(&doomed)?;
    Ok(n)
}
/// Files inherit their directories' exclusion, so every ancestor dir is
/// checked too — patterns like `.venv/` only match directories.
/// Concept ids are `relpath::Qualified.name` (v1 absolute ids never match
/// the relative matcher and are F6's job).
fn retire_excluded_concepts(
    store: &crate::storage::CodeGraphStore,
    extra: &[String],
) -> macrame::Result<usize> {
    // Pattern supply comes from `exclusion_gitignore`, which reads the same
    // active config the walk just used — the caller's config/project would
    // be a second source of truth.
    let matcher = match exclusion_gitignore(extra) {
        Some(m) => m,
        None => return Ok(0),
    };
    let mut doomed = Vec::new();
    for id in store.live_concept_ids()? {
        // The file part never contains `::`; the qualified name may.
        let file = id.split("::").next().unwrap_or("");
        if file.is_empty() {
            continue;
        }
        if path_excluded(&matcher, std::path::Path::new(file), false) {
            doomed.push(id);
        }
    }
    if doomed.is_empty() {
        return Ok(0);
    }
    let (n, _) = store.retire_entities(&doomed)?;
    Ok(n)
}

/// The fresh projection's structural triples, for R2-2 edge retraction.
///
/// Pure constructor (unit-tested below): every (source, target, kind) the
/// full index still believes for CALLS / IMPORTS / EXTENDS / OVERRIDES.
/// CALLS pairs registered as synthetic are EXCLUDED — their ledger life is
/// under the synthetic kind, so a CALLS-kind row for the same pair is
/// pre-R2-2 pollution and must be retracted, not kept.
///
/// `pub(crate)` for the persistence round-trip test (§2.6): the same
/// keep set must cover IMPLEMENTS triples.
pub(crate) fn stale_edge_keep_set(
    projection: &ProjectedGraph,
) -> std::collections::HashSet<(String, String, String)> {
    let mut keep = std::collections::HashSet::new();
    for (caller, callees) in projection.callees_by_caller.iter() {
        for callee in callees.iter() {
            if !projection
                .synthetic_edges
                .contains(&(caller.clone(), callee.clone()))
            {
                keep.insert((caller.clone(), callee.clone(), "CALLS".to_string()));
            }
        }
    }
    for (target_mod, importer_mods) in projection.importers.iter() {
        for importer in importer_mods.iter() {
            keep.insert((importer.clone(), target_mod.clone(), "IMPORTS".to_string()));
        }
    }
    for (cid, class) in projection.classes.iter() {
        for base_id in class.resolved_bases.iter() {
            keep.insert((cid.clone(), base_id.clone(), "EXTENDS".to_string()));
        }
        // §2.6: IMPLEMENTS pairs are structural too — without this the
        // reconciler would retract the edges `persist_edges_scoped`
        // just asserted.
        for iface_id in class.resolved_interfaces.iter() {
            keep.insert((cid.clone(), iface_id.clone(), "IMPLEMENTS".to_string()));
        }
    }
    for (override_fid, base_fid) in projection.overrides_base.iter() {
        keep.insert((
            override_fid.clone(),
            base_fid.clone(),
            "OVERRIDES".to_string(),
        ));
    }
    // §2.6 slice C: DECORATES pairs are structural too.
    for (fid, f) in projection.functions.iter() {
        for dec_id in f.resolved_decorators.iter() {
            keep.insert((fid.clone(), dec_id.clone(), "DECORATES".to_string()));
        }
        // §2.6 slice D: INSTANTIATES pairs are structural too —
        // Constructor targets read off resolved_calls.
        for rc in f.resolved_calls.iter() {
            if let crate::types::ResolvedCall::Constructor(class_id) = rc {
                keep.insert((fid.clone(), class_id.clone(), "INSTANTIATES".to_string()));
            }
        }
        // §2.6 slice E: REFERENCES pairs are structural too.
        for target in f.resolved_refs.iter() {
            keep.insert((fid.clone(), target.clone(), "REFERENCES".to_string()));
        }
    }
    for (cid, class) in projection.classes.iter() {
        for dec_id in class.resolved_decorators.iter() {
            keep.insert((cid.clone(), dec_id.clone(), "DECORATES".to_string()));
        }
    }
    keep
}

// ── analyze() ──────────────────────────────────────────────────────────────

/// What `analyze_inner` has to say once it is done.
struct AnalyzeOutcome {
    files_indexed: usize,
    total_entities: usize,
    failures: Vec<String>,
    panicked_workers: usize,
    blobs_stored: u64,
    blobs_skipped_oversize: u64,
    blobs_skipped_excluded: u64,
    blobs_bytes: u64,
}

/// Index a project from source and make it the loaded graph.
///
/// Walks `root` (honouring built-in excludes, `.gitignore`, `[project] exclude`
/// and the one-shot `exclude` patterns), parses and resolves every file with
/// the GIL released, and returns `{files_indexed, total_entities, failures,
/// panicked_workers}`. `create_store=True` also creates `.coderadar/store/`;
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

pub(crate) fn analyze_inner(
    root: &str,
    create_store: bool,
    extra_excludes: &[String],
) -> Result<AnalyzeOutcome, String> {
    use crate::types::{Language, ParseQuality};
    use std::fs;

    // §1.9: cumulative blob counters describe the generation this analyze
    // produces — reset here, incremented by every write-through put.
    crate::storage::reset_blob_stats();
    // H-12: likewise, an edge-persist failure describes THIS generation and
    // must not be inherited from the last one.
    crate::storage::reset_edge_persist_error();
    let config = active_config();
    let mut graph = CodeGraph::new((*config).clone());
    // F14: the write-time canonical form strips THIS root — it must be
    // visible before the walk mints the first id, not after the flush.
    // (Previously set at the end; every FileTask fell back to unrooted
    // spelling and update/remove could never match analyze's ids.)
    *INDEXED_ROOT.write() = std::fs::canonicalize(root)
        .ok()
        .or_else(|| Some(std::path::PathBuf::from(root)));

    // Attach Macrame persistent store — Macrame/libSQL needs a file path, not
    // a directory.
    //
    // The store directory used to be created unconditionally, which made
    // `analyze` plant the `.coderadar/` marker that root discovery walks up
    // looking for: guess a root wrongly once, and the next walk-up finds the
    // marker analyze just left there and re-confirms the wrong root. So the
    // directory is only created when the caller says to — `coderadar init`
    // does, nothing else. Without it, an un-initialised project indexes into
    // memory and persists nothing, which is recoverable; a mis-planted marker
    // is not.
    let store_path = store_path_for(root, &config.database);
    let parent_exists = store_path.parent().map(|p| p.exists()).unwrap_or(false);
    if create_store && !parent_exists {
        if let Some(parent) = store_path.parent() {
            if let Err(e) = std::fs::create_dir_all(parent) {
                eprintln!(
                    "Warning: Could not create store directory {:?}: {}",
                    parent, e
                );
            }
        }
    }
    if create_store || parent_exists {
        match crate::storage::CodeGraphStore::open(&store_path) {
            Ok(store) => {
                graph = graph.with_store(store);
            }
            Err(e) => {
                eprintln!("Warning: Macrame store not attached: {:?}", e);
            }
        }
        // P5d slice B: `analyze` reindexes the whole tree as the TRUNK's
        // observation (its flush, sweep and edge pass are trunk-shaped). On
        // a branch checkout that tree is the branch's, so writing the
        // trunk's rows would assert branch content on `main` — the exact
        // wrong answer A-6 exists to prevent. The checkout sweep is not
        // built yet, so the act refuses rather than guessing.
        if let Some(store) = graph.store.as_ref() {
            let checkout = store.observation_lineage(None);
            if checkout != "main" {
                return Err(format!(
                    "the working tree is checked out on {checkout:?}, and analyze reindexes the whole tree on the trunk; check out the trunk, or ingest that lineage with ingest_history (P5d's checkout sweep is not built yet)"
                ));
            }
        }
    }
    let root_path = std::path::Path::new(root);
    let mut total_entities = 0usize;
    let mut files_indexed = 0usize;
    // Files that would not extract, and workers that died taking a whole
    // bucket of files with them. Both were `Err(_) => {}`, so an arbitrary
    // slice of the project could be missing from the index while analyze
    // reported plain success.
    let mut failures: Vec<String> = Vec::new();
    let mut panicked_workers: usize = 0;
    // Reconcile absent ledger concepts only after a complete, clean scan. A
    // walk, file-read, extraction, worker, or recovered-parse failure must
    // never make good concepts look stale merely because source was missed.
    let mut reconciliation_safe = root_path.is_dir();
    let mut all_concepts: Vec<macrame::ConceptUpsert> = Vec::new();
    // §1.9: file path → source_blob digest, filled while task sources are
    // alive (end of the walk scope) and read at the v2 flush below.
    let mut blob_digests = crate::storage::SourceBlobDigests::new();

    // Phase 2 disposable extraction cache. Loaded only when `.coderadar`
    // already exists or the project is a Git repository: a bare non-Git
    // `analyze(create_store=False)` must not plant the `.coderadar` marker.
    let git_hist = if root_path.is_dir() {
        crate::git_history::GitHistory::open(root_path).ok()
    } else {
        None
    };
    let cache_allowed =
        root_path.is_dir() && (git_hist.is_some() || root_path.join(".coderadar").exists());
    let mut cache_payload = if cache_allowed {
        crate::cache::load(root_path).unwrap_or_default()
    } else {
        crate::cache::CachePayload::default()
    };
    let mut cache_changed = false;

    if root_path.is_dir() {
        // Phase 1: Collect file paths + source content for all indexable files.
        // Read into memory upfront to avoid I/O contention in parallel phase.
        #[derive(Clone)]
        struct CacheMeta {
            key: crate::cache::ContentKey,
            path: String,
            digest: String,
            size_bytes: u64,
            line_count: u64,
            hit: bool,
        }
        struct FileTask {
            path: String,
            source: String,
            language: Language,
            cache_meta: Option<CacheMeta>,
            cached_fragment: Option<ProjectedGraph>,
        }
        let mut tasks: Vec<FileTask> = Vec::new();
        for entry in project_walk(root, &config.project, extra_excludes) {
            match entry {
                Ok(entry) => {
                    let file_type = match entry.file_type() {
                        Some(file_type) => file_type,
                        None => {
                            reconciliation_safe = false;
                            continue;
                        }
                    };
                    if !file_type.is_file() {
                        continue;
                    }
                    let path = entry.path();
                    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
                        let mut language = Language::from_extension(ext);
                        // Fallback: filename-based detection (Dockerfile, CMake)
                        if language == Language::OtherTen {
                            language = Language::from_filename(&path.to_string_lossy());
                        }
                        if language == Language::OtherTen {
                            continue;
                        }
                        if CodeGraph::ts_language(&language).is_none() {
                            continue;
                        }
                        match fs::read_to_string(path) {
                            Ok(source) => {
                                // F14: mint the canonical id form at write time —
                                // the walk's spelling embeds the root used (`.`
                                // vs absolute), so it is normalized here.
                                let canon = crate::graph::module_resolution::canonical_file_form(
                                    &path.to_string_lossy(),
                                );
                                tasks.push(FileTask {
                                    path: canon,
                                    source,
                                    language,
                                    cache_meta: None,
                                    cached_fragment: None,
                                });
                            }
                            Err(e) => {
                                reconciliation_safe = false;
                                failures.push(format!("{}: {e}", path.display()));
                            }
                        }
                    } else {
                        // Files without extension (Dockerfile, CMakeLists.txt)
                        let language = Language::from_filename(&path.to_string_lossy());
                        if language != Language::OtherTen
                            && CodeGraph::ts_language(&language).is_some()
                        {
                            match fs::read_to_string(path) {
                                Ok(source) => {
                                    let canon =
                                        crate::graph::module_resolution::canonical_file_form(
                                            &path.to_string_lossy(),
                                        );
                                    tasks.push(FileTask {
                                        path: canon,
                                        source,
                                        language,
                                        cache_meta: None,
                                        cached_fragment: None,
                                    });
                                }
                                Err(e) => {
                                    reconciliation_safe = false;
                                    failures.push(format!("{}: {e}", path.display()));
                                }
                            }
                        }
                    }
                }
                Err(e) => {
                    reconciliation_safe = false;
                    failures.push(format!("project walk: {e}"));
                }
            }
        }

        // Key every task in the cache key space and pick up reusable
        // fragments. Git repositories hash bytes to the Git blob object id
        // (dirty files share the key space with commits); non-Git projects
        // use an explicitly tagged BLAKE3 content-hash key.
        if cache_allowed {
            for task in &mut tasks {
                let rel = crate::git_graph::normalize_rel(std::path::Path::new(&task.path));
                let key = if let Some(hist) = &git_hist {
                    match gix::objs::compute_hash(
                        hist.repo().object_hash(),
                        gix::objs::Kind::Blob,
                        task.source.as_bytes(),
                    ) {
                        Ok(oid) => crate::cache::ContentKey::git(oid.to_string(), rel.clone()),
                        Err(_) => continue,
                    }
                } else {
                    crate::cache::ContentKey::non_git(
                        crate::git_graph::blake3_hex(task.source.as_bytes()),
                        rel.clone(),
                    )
                };
                let hit_entry = cache_payload
                    .get(&key)
                    .filter(|entry| entry.path == rel)
                    .cloned();
                if let Some(entry) = &hit_entry {
                    task.cached_fragment = Some(entry.fragment.clone());
                }
                task.cache_meta = Some(CacheMeta {
                    key,
                    path: rel,
                    digest: crate::git_history::sha256_hex(task.source.as_bytes()),
                    size_bytes: task.source.len() as u64,
                    line_count: crate::git_graph::line_count_of(task.source.as_bytes()),
                    hit: hit_entry.is_some(),
                });
            }
        }

        // Phase 2: Parallel parse + extract. Each thread creates its own
        // tree-sitter Parser (not Send). Also builds import graph edges
        // in parallel (ImportGraph uses parking_lot::RwLock).
        // Technique: adopted from CodeGraph's ParseWorkerPool. MIT license.
        // https://github.com/opticsWolf/codegraph
        // Benchmarking (N=7, 200 files) shows near-linear parse scaling through
        // 16 threads. No cap needed — available_parallelism() is sufficient.
        let num_threads = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4);

        if tasks.is_empty() {
            // No files to index — skip parallel phase entirely
        } else {
            // Sort by source size descending, then round-robin across threads
            // so large files (e.g. 300KB+ TypeScript) don't all land on one thread.
            tasks.sort_by_key(|a| std::cmp::Reverse(a.source.len()));
            let import_graph_ref = &graph.import_graph;

            type ChunkResult = Vec<(
                ProjectedGraph,              // local fragment
                Vec<macrame::ConceptUpsert>, // concepts
                Option<CacheMeta>,           // cache metadata for writes
            )>;

            let mut all_results: Vec<ChunkResult> = Vec::new();

            // Bucket assignment: thread i gets tasks[i], tasks[i+N], tasks[i+2N], ...
            let mut buckets: Vec<Vec<&FileTask>> = (0..num_threads).map(|_| Vec::new()).collect();
            for (i, task) in tasks.iter().enumerate() {
                buckets[i % num_threads].push(task);
            }

            std::thread::scope(|s| {
                let mut handles = Vec::new();
                for bucket in buckets {
                    if bucket.is_empty() {
                        continue;
                    }
                    handles.push(s.spawn(move || {
                        let mut results = Vec::new();
                        let mut errors: Vec<String> = Vec::new();
                        for task in &bucket {
                            if let Some(fragment) = &task.cached_fragment {
                                let module_id = format!("{}::module", task.path);
                                ImportGraph::build_import_edges_from_fragment(
                                    import_graph_ref,
                                    fragment,
                                    &task.path,
                                    task.language,
                                    &module_id,
                                );
                                results.push((
                                    fragment.clone(),
                                    Vec::new(),
                                    task.cache_meta.clone(),
                                ));
                                continue;
                            }
                            match CodeGraph::extract_only(&task.source, &task.path, &task.language)
                            {
                                Ok((units, concepts)) => {
                                    let module_id = format!("{}::module", task.path);
                                    ImportGraph::build_import_edges(
                                        import_graph_ref,
                                        &units,
                                        &task.path,
                                        task.language,
                                        &module_id,
                                    );
                                    let fragment = CodeGraph::build_fragment(
                                        &units,
                                        &task.path,
                                        &task.language,
                                    );
                                    results.push((fragment, concepts, task.cache_meta.clone()));
                                }
                                Err(e) => errors.push(format!("{}: {:?}", task.path, e)),
                            }
                        }
                        (results, errors)
                    }));
                }
                for h in handles {
                    match h.join() {
                        Ok((chunk_results, chunk_errors)) => {
                            all_results.push(chunk_results);
                            failures.extend(chunk_errors);
                        }
                        Err(_) => panicked_workers += 1,
                    }
                }
            });

            // Phase 3: Merge all local fragments into the main projection.
            // Fragment keys are unique per file, so HashMap::extend is safe.
            // This replaces the old sequential projection-clone + insert_extracted
            // pattern, which was O(n²) in files (cloning the growing projection n times).
            {
                let mut proj = (*graph.snapshot()).clone();
                for chunk_results in all_results {
                    for (fragment, concepts, cache_meta) in chunk_results {
                        let mut pending_cache: Option<(CacheMeta, ProjectedGraph)> = None;
                        if cache_allowed {
                            if let Some(meta) = cache_meta {
                                if !meta.hit {
                                    cache_changed = true;
                                    pending_cache = Some((meta, fragment.clone()));
                                }
                            }
                        }
                        // Tree-sitter can recover a partial projection from
                        // malformed source without returning an extraction
                        // error. Keep old ledger concepts until every file is
                        // cleanly parsed; absence from a recovered AST is not
                        // reliable evidence of deletion.
                        if fragment
                            .modules
                            .values()
                            .any(|module| module.parse_quality != ParseQuality::Clean)
                        {
                            reconciliation_safe = false;
                        }
                        let entity_count = fragment.functions.len()
                            + fragment.classes.len()
                            + fragment.imports.len()
                            + fragment.constants.len()
                            + fragment.type_aliases.len();
                        proj.modules.extend(fragment.modules);
                        proj.classes.extend(fragment.classes);
                        proj.functions.extend(fragment.functions);
                        proj.imports.extend(fragment.imports);
                        proj.constants.extend(fragment.constants);
                        proj.type_aliases.extend(fragment.type_aliases);
                        for (k, v) in fragment.file_to_modules {
                            proj.file_to_modules.entry(k).or_default().extend(v);
                        }
                        proj.module_by_dotted_name
                            .extend(fragment.module_by_dotted_name);
                        for (k, v) in fragment.importers {
                            proj.importers.entry(k).or_default().extend(v);
                        }
                        for (k, v) in fragment.callers_by_callee {
                            proj.callers_by_callee.entry(k).or_default().extend(v);
                        }
                        for (k, v) in fragment.callees_by_caller {
                            proj.callees_by_caller.entry(k).or_default().extend(v);
                        }
                        for (k, v) in fragment.subclasses {
                            proj.subclasses.entry(k).or_default().extend(v);
                        }
                        for (k, v) in fragment.overridden_by {
                            proj.overridden_by.entry(k).or_default().extend(v);
                        }
                        if let Some((meta, cached_fragment)) = pending_cache {
                            cache_payload.insert(
                                meta.key,
                                crate::cache::CachedFile {
                                    path: meta.path,
                                    fragment: cached_fragment,
                                    digest: meta.digest,
                                    size_bytes: meta.size_bytes,
                                    line_count: meta.line_count,
                                },
                            );
                        }
                        total_entities += entity_count;
                        files_indexed += 1;
                        all_concepts.extend(concepts);
                    }
                }
                graph.commit_projection(proj);
            }
            if cache_allowed && cache_changed {
                let _ = crate::cache::write(root_path, &cache_payload);
            }
        } // if !tasks.is_empty()
          // §1.9 put-then-assert, part 1: every file's bytes hit the blob
          // store while sources are still in memory. Digests are asserted
          // into module concepts at the v2 flush below — a crash between
          // leaves orphan blobs at worst (bounded, documented), never a
          // live digest pointing at absent bytes; retry converges.
        if let Some(ref store) = graph.store {
            for task in &tasks {
                match store.put_source_blob(&task.path, task.source.as_bytes()) {
                    Ok(crate::storage::BlobOutcome::Stored { digest, .. }) => {
                        blob_digests.insert(task.path.clone(), digest);
                    }
                    Ok(_) => {}
                    Err(e) => {
                        eprintln!(
                            "[diag] blob put failed for {}: {e:?} — continuing without blob",
                            task.path
                        );
                    }
                }
            }
        }
    }

    // Compute MRO and run resolution cascade on all calls.
    //
    // v0.8 P1: the concept flush moved INSIDE this block, after the
    // cascade. v2 concept JSON (built from the FINAL projection) must
    // commit before edges (FK REFERENCES constraints) yet carry
    // post-resolution state — notably `Function.resolved_calls` — which
    // cold start (`load_snapshot`) parses back. The pre-cascade v1 flush
    // (`upsert_concepts_bulk(&all_concepts)`) is gone; v2 replaces it
    // entirely (the v1 `all_concepts` collected during extraction are now
    // discarded — a known, deliberate waste until extraction stops
    // building them).
    {
        let mut projection = (*graph.snapshot()).clone();
        let mut current_concept_ids = HashSet::new();
        let mut concept_flush_succeeded = true;
        // Dotted-name resolution (resolve_imports, resolve_all_calls) is O(1)
        // per lookup once this suffix index is built; without it the cascade
        // scans every module per import (v0.8 P1: 8.3s of the 46s benchmark).
        crate::graph::rebuild_module_path_index(&mut projection);
        // §2.5: project path maps (tsconfig/pyproject) precede import
        // resolution — aliases rewrite specifiers before suffix matching.
        // Slice B: every nested config is discovered, each anchored to
        // its own dir; nearest-scope-wins at query time.
        projection.path_maps =
            crate::graph::path_maps::PathMaps::discover(root, &config.project, extra_excludes);
        graph.resolve_imports(&mut projection);
        graph.populate_class_methods(&mut projection);
        graph.compute_all_mro(&mut projection);
        graph.resolve_class_hierarchy(&mut projection);
        graph.resolve_overrides(&mut projection);
        graph.resolve_decorators(&mut projection);
        graph.resolve_all_calls(&mut projection);
        graph.resolve_instantiations(&mut projection);
        graph.resolve_references(&mut projection);
        // Concept JSON v2 flush — post-cascade, pre-edge (FK order).
        // Part 2 of put-then-assert: digests computed above are asserted
        // here. A degraded put (no digest) keeps graph coverage and
        // self-heals next run (missing digest ⇒ extra mismatch ⇒
        // re-persist); a failed index for a blob problem would invert the
        // priority (graph primary, bytes secondary).
        if let Some(ref store) = graph.store {
            let mut v2 = crate::storage::build_v2_concepts_all(&projection, &blob_digests);
            current_concept_ids = v2.iter().map(|concept| concept.id.clone()).collect();
            // P3 (DR-38): content-version spine — computed here and
            // appended to the SAME bulk: one flush, one commit, one
            // generation (P1 `recorded_generations` counts DISTINCT
            // `recorded_at` per commit). Digest-less modules (degraded
            // puts) mint no spine; the next successful put starts
            // their chain.
            let spine_inputs: Vec<(String, String)> = projection
                .modules
                .keys()
                .filter_map(|id| {
                    id.strip_suffix("::module").and_then(|file| {
                        blob_digests
                            .get(file)
                            .map(|digest| (id.clone(), digest.clone()))
                    })
                })
                .collect();
            let analyzed_at = crate::storage::now_iso8601();
            if !spine_inputs.is_empty() {
                match store.spine_upserts_for(&spine_inputs, &analyzed_at) {
                    Ok(extra) => v2.extend(extra),
                    Err(e) => eprintln!("[diag] spine computation failed: {e:?}"),
                }
            }
            // P5d (INV-17): an analyze over a git-filled store is a
            // whole-tree observation. Its rows say so, and the store records
            // how far ahead the recorded axis now sits.
            crate::storage::tag_observation_rows(
                &mut v2,
                &crate::storage::ObservationSource::new("analyze"),
            );
            if let Err(e) = store.upsert_concepts_bulk(&v2) {
                concept_flush_succeeded = false;
                eprintln!("[diag] v2 concept flush failed: {e:?}");
            } else if let Err(e) = store.record_observation_instant("main", &analyzed_at) {
                eprintln!("[diag] observation mark failed: {e:?}");
            }
        }
        // Persist resolved edges to Macrame store
        // H-12: assert-only and batch-flushed, so a failure here leaves the
        // batches before it committed. That is a partial edge write, not a
        // failed one, and the index around it is sound — so it must not fail
        // the analyze, and must not be a quiet `[diag]` line either. Recorded
        // for `edge_persist_error()` (which `ops.reindex` reports) and said
        // plainly, naming the consequence rather than only the error.
        if let Err(e) = graph.persist_edges(&projection) {
            crate::storage::record_edge_persist_error(format!("{e:?}"));
            eprintln!(
                "[coderadar] WARNING edge persistence failed part way through: {e:?}\n\
                 [coderadar] the store's edges are INCOMPLETE for this generation \
                 (concepts and blobs are not affected); re-run the analyze"
            );
        }
        // F6: a re-analyze must actually upgrade a v1 store. v1 ids are
        // absolute paths while v2 ids are relative, so the v2 flush above
        // writes *alongside* the v1 rows; without this the loader keeps
        // hard-failing on the orphans. Retired rows stay in the log for
        // `as_of` but leave the current state, so cold load succeeds.
        if let Some(ref store) = graph.store {
            match store.retire_v1_leftovers() {
                Ok((n, _)) if n > 0 => eprintln!(
                    "[coderadar] retired {n} v1 concept(s) left over from a pre-v2 store; cold start will now load"
                ),
                Ok(_) => {}
                Err(e) => eprintln!("[diag] v1-leftover retirement failed: {e:?}"),
            }
        }
        // Item 7: store retraction. The flush above is upsert-only, so
        // concepts indexed before a path became excluded would keep
        // answering queries forever. Retire every live concept whose file
        // the CURRENT exclusion set skips — same matcher as the walk, so
        // no pass disagrees about what "excluded" means. Skipped while
        // workers panicked: a partial walk must never mass-retire.
        // F14: same guarded block retires non-canonical id forms
        // (forward-slash update_file ids, absolute ids) — fresh writes
        // are canonical, so the rest are orphans no path will touch.
        if panicked_workers == 0 {
            if let Some(ref store) = graph.store {
                match retire_excluded_concepts(store, extra_excludes) {
                    Ok(n) if n > 0 => {
                        eprintln!("[coderadar] retired {n} concept(s) under newly-excluded paths")
                    }
                    Ok(_) => {}
                    Err(e) => eprintln!("[diag] excluded-path retraction failed: {e:?}"),
                }
                match retire_noncanonical_concepts(store) {
                    Ok(n) if n > 0 => eprintln!(
                        "[coderadar] retired {n} non-canonical concept(s) from pre-fix id forms"
                    ),
                    Ok(_) => {}
                    Err(e) => eprintln!("[diag] non-canonical retraction failed: {e:?}"),
                }
                // Retire stale canonical rows (notably line-addressed imports)
                // only when every source was walked/read/extracted and the v2
                // projection flush succeeded. Otherwise missing data in this
                // run is not evidence that a ledger concept was deleted.
                if reconciliation_safe && failures.is_empty() && concept_flush_succeeded {
                    match store.retire_stale_file_concepts(&current_concept_ids) {
                        Ok(n) if n > 0 => eprintln!(
                            "[coderadar] retired {n} stale file concept(s) absent from the fresh index"
                        ),
                        Ok(_) => {}
                        Err(e) => eprintln!("[diag] stale concept retraction failed: {e:?}"),
                    }
                }
                // R2-2: edge retraction. The persist above is assert-only
                // and the concept retractions only close edges of removed
                // entities, so an edge whose endpoints both survive but
                // whose fact is gone (deleted call, pre-R2-2
                // synthetic-as-CALLS row) stayed open forever. Close every
                // open structural edge absent from the fresh projection
                // (bitemporal close, history preserved). Same
                // panicked-workers guard as the concept retractions: a
                // partial walk must never mass-retire.
                match store.retire_stale_edges(&stale_edge_keep_set(&projection)) {
                    Ok(n) if n > 0 => eprintln!(
                        "[coderadar] retired {n} stale edge(s) absent from the fresh index"
                    ),
                    Ok(_) => {}
                    Err(e) => eprintln!("[diag] stale-edge retraction failed: {e:?}"),
                }
            }
        }
        // Planner statistics for the rows just flushed (macrame 0.13+):
        // best-effort, never fails the index.
        if let Some(ref store) = graph.store {
            if let Err(e) = store.analyze() {
                eprintln!("[diag] macrame analyze failed: {e:?}");
            }
        }
        graph.commit_projection(projection);
    }

    // v0.8 P2: stamp the ledger revision for a freshly-analyzed store. A
    // cold `analyze` used to leave `LEDGER_REVISION` at whatever the
    // process's last `load_snapshot` set (or None), so `graph_stats()
    // ["revision"]` reported a stale or absent revision after a fresh
    // analyze. Read the store's high-water mark directly — a full
    // `reconstruct(now)` fold just for one integer costs seconds on a
    // large log (macrame 0.15: 1.7s on a 300MB fixture db). The concept +
    // edge flushes above already advanced the anchor.
    if let Some(ref store) = graph.store {
        if let Ok(anchor) = store.current_seq_anchor() {
            *LEDGER_REVISION.write() = Some(anchor);
        }
    }

    let mut guard = GLOBAL_GRAPH.write();
    *guard = Some(graph);

    let blob_totals = crate::storage::blob_stats_snapshot();
    Ok(AnalyzeOutcome {
        files_indexed,
        total_entities,
        failures,
        panicked_workers,
        blobs_stored: blob_totals.stored,
        blobs_skipped_oversize: blob_totals.skipped_oversize,
        blobs_skipped_excluded: blob_totals.skipped_excluded,
        blobs_bytes: blob_totals.bytes,
    })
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
fn query_graph(py: Python<'_>, query_str: &str) -> PyResult<PyObject> {
    with_graph(|_graph, snap| {
        let parsed = parse_query(query_str).map_err(pyo3::exceptions::PyValueError::new_err)?;
        let rows = execute_query(snap, &parsed);
        let results: Vec<PyObject> = rows.into_iter().map(|r| r.to_pyobject(py)).collect();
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
        // P5d slice B: a bare deletion is an observation on the store's
        // recorded checkout, exactly like a bare update.
        let on = lineage.map(str::to_string).unwrap_or_else(|| {
            graph
                .store
                .as_ref()
                .map(|store| store.observation_lineage(None))
                .unwrap_or_else(|| "main".to_string())
        });
        let mut removed = graph.remove_file_on(&canonical, Some(&on));
        // The in-memory projection may have lost track of concepts written by
        // an interrupted or older indexer. Use the indexed `extra.file_path`
        // metadata to retire any such current rows as part of file deletion.
        if let Some(store) = graph.store.as_ref() {
            match store.live_concept_ids_for_file(&canonical) {
                Ok(ledger_ids) => {
                    let known: std::collections::HashSet<&str> =
                        removed.iter().map(String::as_str).collect();
                    let stale: Vec<String> = ledger_ids
                        .into_iter()
                        .filter(|id| !known.contains(id.as_str()))
                        .collect();
                    if !stale.is_empty() {
                        match store.retire_entities_for_lineage_at(
                            &stale,
                            &on,
                            &crate::storage::now_iso8601(),
                        ) {
                            Ok(_) => removed.extend(stale),
                            Err(e) => eprintln!(
                                "[diag] failed to retire stale concepts for {canonical}: {e:?}"
                            ),
                        }
                    }
                }
                Err(e) => eprintln!("[diag] indexed concept lookup failed for {canonical}: {e:?}"),
            }
        }
        let dict = PyDict::new(py);
        dict.set_item("entities_removed", removed.len())?;
        dict.set_item("removed_ids", removed)?;
        dict.set_item("elapsed_ms", started.elapsed().as_secs_f64() * 1000.0)?;
        dict.set_item("epoch_before", epoch_before)?;
        dict.set_item("epoch_after", graph.epoch())?;
        Ok(dict.into())
    })
}

/// Record the branch the working tree is checked out on (P5d slice B), which
/// is what tells a bare observation write which lineage it belongs to. `None`
/// or an empty name clears it back to the trunk. Written by `sync_git`, and
/// by the tests that pin the routing without a checkout.
#[pyfunction]
#[pyo3(signature = (store_path, branch=None))]
fn record_checkout(store_path: &str, branch: Option<&str>) -> PyResult<()> {
    let store =
        crate::storage::CodeGraphStore::open(std::path::Path::new(store_path)).map_err(|e| {
            pyo3::exceptions::PyValueError::new_err(format!(
                "record_checkout cannot open {store_path:?}: {e:?}"
            ))
        })?;
    store
        .kv_put_sync(
            crate::graph::ingest::CHECKOUT_KEY,
            branch.unwrap_or("").trim(),
        )
        .map_err(|e| {
            pyo3::exceptions::PyRuntimeError::new_err(format!("cannot record checkout: {e:?}"))
        })
}

/// Record the checkout on the **loaded** graph's store (P5d slice B). A
/// loaded graph already holds the store's single writer connection, so a
/// second `open` on the same file refuses; this is the surface a caller with
/// a graph in hand uses (the tests, and the daemon's sync).
#[pyfunction]
#[pyo3(signature = (branch=None))]
fn record_checkout_loaded(branch: Option<&str>) -> PyResult<()> {
    with_graph(|graph, _snap| {
        let store = graph.store.as_ref().ok_or_else(|| {
            pyo3::exceptions::PyRuntimeError::new_err("no store behind the loaded graph")
        })?;
        store
            .kv_put_sync(
                crate::graph::ingest::CHECKOUT_KEY,
                branch.unwrap_or("").trim(),
            )
            .map_err(|e| {
                pyo3::exceptions::PyRuntimeError::new_err(format!("cannot record checkout: {e:?}"))
            })?;
        Ok(())
    })
}

// ── Mutation planning ──────────────────────────────────────────────────────

/// Canonicalize an entity id's file head at the mutation boundary (F14):
/// agents hold ids in whatever spelling they were minted under (absolute,
/// walk-form, update-form) while the projection is canonical. The `::`-tail
/// (qualified name) never contains a path, so the head is everything
/// before the first `::`. Ids without `::` pass through untouched.
pub(crate) fn canonical_entity_id(entity_id: &str) -> String {
    match entity_id.split_once("::") {
        Some((head, tail)) => format!(
            "{}::{}",
            crate::graph::module_resolution::canonical_file_form(head),
            tail
        ),
        None => entity_id.to_string(),
    }
}

/// Canonicalize a READ-path entity id (R2-16): the F14 mutation-boundary
/// treatment, with carve-outs. `external::*` pseudo-targets are not
/// file-backed -- canonicalizing their heads would mangle live patterns
/// like `callers_of("external::len")` into `.\external::len`. Symbolic
/// resolver spellings (`Date::now`) and bare names pass through for the
/// same reason: their heads are names, not paths. Only heads containing a
/// path separator or a dot (i.e. plausibly a file) go through the global
/// root resolution; everything else keeps exact-match behavior.
pub(crate) fn canonical_lookup_id(entity_id: &str) -> String {
    match entity_id.split_once("::") {
        Some((head, _))
            if head != "external"
                && (head.contains('/') || head.contains('\\') || head.contains('.')) =>
        {
            canonical_entity_id(entity_id)
        }
        _ => entity_id.to_string(),
    }
}

/// Resolve a dotted qualified name to an entity id (plan §5.2).
///
/// `lace.dock_manager.DockManager.save_state` — the spelling every Python
/// traceback, import and stack frame uses — used to miss silently. The
/// longest module prefix wins: with `lace/dock_manager.py` in the graph it
/// resolves to `lace/dock_manager.py::DockManager.save_state`; a mixed
/// `lace.dock_manager::DockManager.save_state` works too.
///
/// `None` when no module prefix matches or the remaining symbol does not
/// exist — callers turn that into "did you mean" candidates.
pub(crate) fn resolve_qualified_name(projection: &ProjectedGraph, name: &str) -> Option<String> {
    use crate::graph::find_module_by_dotted_name;

    let (module_id, symbol) = match name.split_once("::") {
        Some((head, tail)) => (
            find_module_by_dotted_name(projection, head, "")?,
            tail.to_string(),
        ),
        None => {
            let segments: Vec<&str> = name.split('.').collect();
            // A bare name is not a qualified name.
            if segments.len() < 2 {
                return None;
            }
            // Longest prefix first: the whole name may itself be a module
            // (`pkg.model`), in which case there is no symbol left over.
            let mut found = None;
            for len in (1..=segments.len()).rev() {
                let dotted = segments[..len].join(".");
                if let Some(id) = find_module_by_dotted_name(projection, &dotted, "") {
                    found = Some((id, segments[len..].join(".")));
                    break;
                }
            }
            found?
        }
    };

    let file_head = module_id
        .rsplit_once("::")
        .map(|(head, _)| head.to_string())?;
    if symbol.is_empty() {
        return Some(module_id);
    }
    let candidate = format!("{file_head}::{symbol}");
    if entity_exists(projection, &candidate) {
        return Some(candidate);
    }
    // `pkg.mod.Outer.Inner` — the class segment may itself be dotted, so try
    // dropping leading segments of the symbol before giving up.
    let mut parts: Vec<&str> = symbol.split('.').collect();
    while parts.len() > 1 {
        parts.remove(0);
        let candidate = format!("{file_head}::{}", parts.join("."));
        if entity_exists(projection, &candidate) {
            return Some(candidate);
        }
    }
    None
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
    macrame::util::timestamp::normalize(timestamp).map_err(|e| {
        pyo3::exceptions::PyValueError::new_err(format!(
            "invalid timestamp {timestamp:?}: expected Macrame canonical UTC \
             (YYYY-MM-DDTHH:MM:SS.ffffffZ); {e:?}"
        ))
    })
}

/// The git-history arm's refusals (P5b.3a, §3.1.1) surface as `ValueError`:
/// they are reasons (BeforeHistory, BeforeHorizon, unknown commit, ref
/// needs P5b.4), never blanks. A lost index is infrastructure
/// (`RuntimeError`).
fn arm_err(e: crate::graph::ingest::ReadArmError) -> PyErr {
    match e {
        crate::graph::ingest::ReadArmError::Store(detail) => {
            pyo3::exceptions::PyRuntimeError::new_err(detail)
        }
        other => pyo3::exceptions::PyValueError::new_err(other.to_string()),
    }
}

/// `branch` routes to its lineage for the commit index (P5b.3a): the
/// trunk reads `main`, anything else its own lineage — the same routing
/// `ingest_history` writes under.
fn read_lineage(branch: &str) -> &str {
    if branch == "main" {
        "main"
    } else {
        branch
    }
}

/// Shared fold for the temporal lookups: one `reconstruct(ts)` + one
/// throwaway projection, then per-id extraction in live-`lookup_entity`
/// shape (including the dotted-name fallback). Returns the per-id
/// `entity | None` list plus `predates_recorded_history`: `None` means
/// "not in the graph at T" (never asserted, not yet asserted, or already
/// retired then) — a data answer, distinct from the errors below.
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
    use crate::graph::cold_start::projection_from_state;
    // `at=` is the address when given (sha, timestamp, or — with P5b.4 —
    // a ref); the positional is the default the caller passes when `at`
    // is absent, and only then is it normalized here.
    let ts = if at.is_none() {
        normalize_timestamp(timestamp)?
    } else {
        timestamp.to_string()
    };
    let root = crate::git_graph::history_root();
    let git_enabled = crate::git_graph::is_git_root(&root);
    // Snapshot the store handle under the read lock, then release BEFORE
    // the DB fold — a slow reconstruct must not block a writer.
    let store = {
        let guard = GLOBAL_GRAPH.read();
        match guard.as_ref() {
            Some(graph) => graph.store.clone(),
            None if git_enabled => None,
            None => {
                return Err(pyo3::exceptions::PyRuntimeError::new_err(
                    "No graph loaded — run coderadar init first",
                ));
            }
        }
    };
    let git_only = git_enabled && !crate::git_graph::store_has_commit_history(store.as_deref());

    let entity_dicts = |projection: &ProjectedGraph| -> Vec<Option<PyObject>> {
        entity_ids
            .iter()
            .map(|id| {
                // R2-16: existence checks accept any id spelling too. Raw
                // first: the requested spelling resolves when IT is the one
                // live at T (an old spelling at an old T — H-11); canonical
                // covers the reverse (an old spelling at a new T). When both
                // spellings are live under one canonical form they are the
                // same concept, so order cannot double-count.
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

    if git_only {
        let read = py
            .allow_threads(|| {
                crate::git_graph::resolve_git_read(&root, branch, &ts, strict, at, valid)
            })
            .map_err(pyo3::exceptions::PyValueError::new_err)?;
        let projection = py
            .allow_threads(|| crate::git_graph::projection_for_read(&root, &read))
            .map_err(pyo3::exceptions::PyRuntimeError::new_err)?;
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
        let entities = entity_dicts(&projection.graph);
        return Ok((entities, false, resolved));
    }

    let store = store.ok_or_else(|| {
        pyo3::exceptions::PyRuntimeError::new_err(
            "No persistent store — temporal lookup needs a .coderadar store",
        )
    })?;
    // P5b.3a: the arm resolves the fold instant (recorded past the
    // horizon, the commit's completion before it) and names the basis.
    let resolved_result = if valid {
        crate::graph::ingest::resolve_valid_read(&store, branch, &ts, at)
    } else {
        crate::graph::ingest::resolve_temporal_read(&store, read_lineage(branch), &ts, strict, at)
    };
    let mut used_git_resolution = false;
    let resolved = match resolved_result {
        Ok(resolved) => resolved,
        Err(error) if git_enabled && at.is_some() && !valid => {
            // A tag/branch address the Macrame address map never recorded
            // can still resolve directly through `.git`.
            match py
                .allow_threads(|| {
                    crate::git_graph::resolve_git_read(&root, branch, &ts, strict, at, valid)
                })
                .ok()
            {
                Some(read) => {
                    used_git_resolution = true;
                    crate::graph::ingest::ResolvedRead {
                        fold_ts: read.fold_ts.clone(),
                        basis: read.basis,
                        sha: read.sha.clone(),
                        horizon: None,
                        dirty_at_commit: Vec::new(),
                        address: read.address,
                        parent_drift: 0,
                        fold_branch: read.fold_branch.clone(),
                    }
                }
                None => return Err(arm_err(error)),
            }
        }
        Err(error) => return Err(arm_err(error)),
    };

    // Historical reads on Git repositories build the full graph from the
    // commit tree + disposable cache instead of folding Macrame.
    if git_enabled && (used_git_resolution || resolved.basis == "git-history") {
        if let Some(sha) = resolved.sha.as_deref() {
            if let Ok(projection) =
                py.allow_threads(|| crate::git_graph::projection_for_sha(&root, sha))
            {
                let entities = entity_dicts(&projection.graph);
                return Ok((entities, false, resolved));
            }
        }
    }

    let state = py
        .allow_threads(|| {
            if valid {
                store.reconstruct_valid(&resolved.fold_ts)
            } else {
                store.reconstruct_on(&resolved.fold_ts, &resolved.fold_branch)
            }
        })
        .map_err(temporal_err)?;
    let predates = state.predates_recorded_history;
    let (projection, _stats) = projection_from_state(&state).map_err(|e| {
        pyo3::exceptions::PyRuntimeError::new_err(format!(
            "projection at {:?} failed: {e}",
            resolved.fold_ts
        ))
    })?;
    let entities = entity_dicts(&projection);
    Ok((entities, predates, resolved))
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

/// FTS5 keyword search over concept text (§1.10, DR-34): `{id, rank}`
/// pairs, bm25 rank ascending (best-first). Escaped-by-default; `raw`
/// passes MATCH through. Empty query → `[]` (the engine short-circuits
/// before touching the store). Storeless graphs get the honest error —
/// FTS lives in the ledger, and there is no ledger to read.
#[pyfunction]
#[pyo3(signature = (query, top_k=10, raw=false))]
fn search_symbols(py: Python<'_>, query: &str, top_k: usize, raw: bool) -> PyResult<PyObject> {
    let hits = with_graph(|graph, _snap| {
        let store = graph.store.as_ref().ok_or_else(|| {
            pyo3::exceptions::PyRuntimeError::new_err(
                "search_symbols needs a stored graph (analyze with create_store=True): \
                 keyword search reads the ledger's FTS index, and a storeless graph has none",
            )
        })?;
        store
            .search_symbols(query, top_k, raw)
            .map_err(|e| pyo3::exceptions::PyRuntimeError::new_err(format!("{:?}", e)))
    })?;
    let out = PyList::empty(py);
    for (id, rank) in hits {
        let hit = PyDict::new(py);
        hit.set_item("id", id)?;
        hit.set_item("rank", rank)?;
        out.append(hit)?;
    }
    Ok(out.into())
}

/// Raw blob bytes by digest (§3.0, DR-25): `bytes | None`. `None` = valid
/// address, no bytes (never put, or gone) — the at-T layer maps that to
/// `ContentUnavailable` with timestamp context. A malformed digest is a
/// `ValueError`; a storeless graph is the honest error (blobs live in the
/// ledger, and there is no ledger to read).
#[pyfunction]
fn blob_get(py: Python<'_>, digest: &str) -> PyResult<PyObject> {
    // Validate before touching the store so a malformed address is
    // deterministically a ValueError (→ `InvalidRequest`), not whatever
    // the engine would report.
    if macrame::blob::validate_digest(digest).is_err() {
        return Err(pyo3::exceptions::PyValueError::new_err(format!(
            "malformed blob digest {digest:?}: expected 64 lowercase hex characters"
        )));
    }
    let mut store_error: Option<PyErr> = None;
    {
        let guard = GLOBAL_GRAPH.read();
        if let Some(graph) = guard.as_ref() {
            if let Some(store) = graph.store.as_ref() {
                match store.blob_get(digest) {
                    Ok(Some(bytes)) => {
                        return Ok(pyo3::types::PyBytes::new(py, &bytes).into());
                    }
                    Ok(None) => {}
                    Err(e) => {
                        store_error =
                            Some(pyo3::exceptions::PyRuntimeError::new_err(format!("{e:?}")));
                    }
                }
            }
        }
    }
    // Historical Git reads keep their raw bytes in a process-local cache
    // keyed by the same SHA-256 digest shape, so a storeless/Git-backed
    // snapshot never needs the ledger to serve committed bytes.
    if let Some(bytes) = crate::git_graph::cached_blob(digest) {
        return Ok(pyo3::types::PyBytes::new(py, &bytes).into());
    }
    if let Some(error) = store_error {
        return Err(error);
    }
    let (loaded, has_store) = {
        let guard = GLOBAL_GRAPH.read();
        (
            guard.is_some(),
            guard.as_ref().is_some_and(|graph| graph.store.is_some()),
        )
    };
    if !loaded || (!has_store && !crate::git_graph::is_git_root(&crate::git_graph::history_root()))
    {
        return Err(pyo3::exceptions::PyRuntimeError::new_err(
            "blob_get needs a stored graph (analyze with create_store=True): \
             blobs live in the ledger, and a storeless graph has none",
        ));
    }
    Ok(py.None())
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
    let git_enabled = crate::git_graph::is_git_root(&root);
    let store = {
        let guard = GLOBAL_GRAPH.read();
        match guard.as_ref() {
            Some(graph) => graph.store.clone(),
            None if git_enabled => None,
            None => {
                return Err(pyo3::exceptions::PyRuntimeError::new_err(
                    "No graph loaded — run coderadar init first",
                ));
            }
        }
    };
    let git_only = git_enabled && !crate::git_graph::store_has_commit_history(store.as_deref());
    if git_only {
        let read = py
            .allow_threads(|| {
                crate::git_graph::resolve_git_read(&root, branch, &ts, strict, at, valid)
            })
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
        return Ok((refs, false, resolved));
    }
    let store = store.ok_or_else(|| {
        pyo3::exceptions::PyRuntimeError::new_err(
            "No persistent store — temporal lookup needs a .coderadar store",
        )
    })?;
    let resolved_result = if valid {
        crate::graph::ingest::resolve_valid_read(&store, branch, &ts, at)
    } else {
        crate::graph::ingest::resolve_temporal_read(&store, read_lineage(branch), &ts, strict, at)
    };
    let mut used_git_resolution = false;
    let resolved = match resolved_result {
        Ok(resolved) => resolved,
        Err(error) if git_enabled && at.is_some() && !valid => {
            match py
                .allow_threads(|| {
                    crate::git_graph::resolve_git_read(&root, branch, &ts, strict, at, valid)
                })
                .ok()
            {
                Some(read) => {
                    used_git_resolution = true;
                    crate::graph::ingest::ResolvedRead {
                        fold_ts: read.fold_ts.clone(),
                        basis: read.basis,
                        sha: read.sha.clone(),
                        horizon: None,
                        dirty_at_commit: Vec::new(),
                        address: read.address,
                        parent_drift: 0,
                        fold_branch: read.fold_branch.clone(),
                    }
                }
                None => return Err(arm_err(error)),
            }
        }
        Err(error) => return Err(arm_err(error)),
    };
    if git_enabled && (used_git_resolution || resolved.basis == "git-history") {
        if let Some(sha) = resolved.sha.as_deref() {
            if let Ok(projection) =
                py.allow_threads(|| crate::git_graph::projection_for_sha(&root, sha))
            {
                let refs = py.allow_threads(|| {
                    crate::git_graph::source_refs_for_projection(&root, &projection, entity_ids)
                });
                return Ok((refs, false, resolved));
            }
        }
    }
    // Store/Macrame path (recorded/valid/analyze-only stores).
    let (refs, predates) = py.allow_threads(|| {
        if valid && !git_enabled {
            let state = store
                .reconstruct_valid(&resolved.fold_ts)
                .map_err(temporal_err)?;
            crate::storage::CodeGraphStore::source_refs_from_state(
                &state,
                entity_ids,
                &resolved.fold_ts,
                "main",
            )
            .map_err(temporal_err)
        } else if valid {
            // Existing valid behavior on a Git repo with a history
            // store: resolve_valid_read is trunk-only and folds valid.
            let state = store
                .reconstruct_valid(&resolved.fold_ts)
                .map_err(temporal_err)?;
            crate::storage::CodeGraphStore::source_refs_from_state(
                &state,
                entity_ids,
                &resolved.fold_ts,
                "main",
            )
            .map_err(temporal_err)
        } else {
            store
                .source_refs_at(entity_ids, &resolved.fold_ts, &resolved.fold_branch)
                .map_err(temporal_err)
        }
    })?;
    Ok((refs, predates, resolved))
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

/// Snapshot the store behind `GLOBAL_GRAPH` for a diagnostic-conn read.
///
/// The P1 listings (`recorded_generations`, `module_concept_ids`) run their
/// own SQL through `open_diagnostic_conn`, so they need the store handle
/// but must not hold the graph lock while the query runs.
fn snapshot_store() -> PyResult<std::sync::Arc<crate::storage::CodeGraphStore>> {
    let guard = GLOBAL_GRAPH.read();
    let graph = guard.as_ref().ok_or_else(|| {
        pyo3::exceptions::PyRuntimeError::new_err("No graph loaded — run coderadar init first")
    })?;
    graph.store.clone().ok_or_else(|| {
        pyo3::exceptions::PyRuntimeError::new_err(
            "No persistent store — temporal reads need a .coderadar store",
        )
    })
}

/// Every recorded generation in a window, oldest first (P1, DR-36).
///
/// `from`/`to` are Macrame-canonical UTC stamps or `None` for open ends;
/// garbage is a `ValueError` via `normalize_timestamp`, a missing graph or
/// store a `RuntimeError`. Pure listing, no fold — safe to call in a sweep.
#[pyfunction]
#[pyo3(signature = (from, to, branch))]
fn recorded_generations(
    py: Python<'_>,
    from: Option<String>,
    to: Option<String>,
    branch: &str,
) -> PyResult<Vec<String>> {
    let lo = from.map(|s| normalize_timestamp(&s)).transpose()?;
    let hi = to.map(|s| normalize_timestamp(&s)).transpose()?;
    let store = snapshot_store()?;
    py.allow_threads(|| {
        store
            .recorded_generations(lo.as_deref(), hi.as_deref(), branch)
            .map_err(|e| {
                pyo3::exceptions::PyRuntimeError::new_err(format!(
                    "recorded_generations({lo:?}..{hi:?}, {branch:?}) failed: {e:?}"
                ))
            })
    })
}

/// Ids of every module concept the ledger ever described on `branch`
/// (P1, DR-36): the input universe for a per-generation sweep. See
/// `CodeGraphStore::module_concept_ids` for why ever-ids, not live ones.
#[pyfunction]
#[pyo3(signature = (branch,))]
fn module_concept_ids(py: Python<'_>, branch: &str) -> PyResult<Vec<String>> {
    let store = snapshot_store()?;
    py.allow_threads(|| {
        store.module_concept_ids(branch).map_err(|e| {
            pyo3::exceptions::PyRuntimeError::new_err(format!(
                "module_concept_ids({branch:?}) failed: {e:?}"
            ))
        })
    })
}

/// Ids of every concept the ledger ever described on `branch` (P2,
/// DR-37): the input universe for the entity diff. See
/// `CodeGraphStore::all_concept_ids` for the ever-not-live contract.
#[pyfunction]
#[pyo3(signature = (branch,))]
fn all_concept_ids(py: Python<'_>, branch: &str) -> PyResult<Vec<String>> {
    let store = snapshot_store()?;
    py.allow_threads(|| {
        store.all_concept_ids(branch).map_err(|e| {
            pyo3::exceptions::PyRuntimeError::new_err(format!(
                "all_concept_ids({branch:?}) failed: {e:?}"
            ))
        })
    })
}

/// Short names of every local branch in a repository, sorted (P5a.5, DR-41):
/// the migration's default branch set. A read, not a write — no store is
/// touched, so there is no mode to refuse on. Unknown repositories refuse
/// as `ValueError`; a corrupt ref mid-walk is a `RuntimeError`.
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

/// Every lineage the ledger knows, trunk first (P4, DR-40):
/// `[{"name", "parent" | None, "forked_at" | None, "created_at"}]`.
/// A listing, not a fold — one tiny table read under `snapshot_store`
/// discipline. An unforked database answers exactly the trunk.
#[pyfunction]
#[pyo3(signature = ())]
fn branches(py: Python<'_>) -> PyResult<PyObject> {
    let store = snapshot_store()?;
    let infos = py.allow_threads(|| store.branches()).map_err(|e| {
        pyo3::exceptions::PyRuntimeError::new_err(format!("branches() failed: {e:?}"))
    })?;
    let out = PyList::empty(py);
    for b in infos {
        let d = PyDict::new(py);
        d.set_item("name", b.name)?;
        d.set_item("parent", b.parent)?;
        d.set_item("forked_at", b.forked_at)?;
        d.set_item("created_at", b.created_at)?;
        out.append(d)?;
    }
    Ok(out.into())
}

/// Cut a lineage `name` from `from_branch` ("main" by default; P4,
/// DR-40): the write half of branch reads, and the setup P5's
/// per-git-branch ingestion stands on. An unknown parent or a bad name
/// is a `ValueError` (refused, never trunk-fallback). Returns the cut
/// lineage as a `branches()`-shaped dict.
#[pyfunction]
#[pyo3(signature = (name, from_branch = "main"))]
fn fork_branch(py: Python<'_>, name: &str, from_branch: &str) -> PyResult<PyObject> {
    let store = snapshot_store()?;
    let b = py
        .allow_threads(|| store.fork_branch(name, from_branch))
        .map_err(temporal_err)?;
    let d = PyDict::new(py);
    d.set_item("name", b.name)?;
    d.set_item("parent", b.parent)?;
    d.set_item("forked_at", b.forked_at)?;
    d.set_item("created_at", b.created_at)?;
    Ok(d.into())
}

/// Record divergent content for `path` on `branch` (P4, DR-40): blob put
/// (policy-honoring) plus content-addressed spine mint and same-id
/// branch-pointer turnover in one bulk. Multi-commit by construction
/// (blob, then spine + pointer); a re-point to identical bytes is a
/// gate no-op. Returns the spine id, so callers can assert chain
/// continuity. Refuses with `ValueError`
/// for unknown branches and `RuntimeError` when no blob is recorded
/// (disabled, excluded, oversize — a pointer without bytes would lie).
#[pyfunction]
#[pyo3(signature = (path, bytes, branch))]
fn write_branch_content(
    py: Python<'_>,
    path: &str,
    bytes: Vec<u8>,
    branch: &str,
) -> PyResult<String> {
    let store = snapshot_store()?;
    py.allow_threads(|| store.write_branch_content(path, &bytes, branch))
        .map_err(temporal_err)
}

/// Ids of every module concept visible on `branch` (P4, DR-40): own
/// rows UNION ancestors' — what a branch sweep iterates. Unknown branches
/// refuse (never trunk-fallback).
#[pyfunction]
#[pyo3(signature = (branch,))]
fn visible_module_concept_ids(py: Python<'_>, branch: &str) -> PyResult<Vec<String>> {
    let store = snapshot_store()?;
    py.allow_threads(|| {
        store
            .visible_module_concept_ids(branch)
            .map_err(temporal_err)
    })
}

/// Ids of every concept visible on `branch` (P4, DR-40): the ancestry
/// union — what P2's diff sweeps on a lineage.
#[pyfunction]
#[pyo3(signature = (branch,))]
fn visible_all_concept_ids(py: Python<'_>, branch: &str) -> PyResult<Vec<String>> {
    let store = snapshot_store()?;
    py.allow_threads(|| store.visible_all_concept_ids(branch).map_err(temporal_err))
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

/// Ingest one git branch's first-parent history (P5a.3/P5a.4, DR-41): the
/// trunk lineage for `branch = "main"` (no lineage), a forked branch
/// lineage otherwise — per commit, blob puts, one stamped flush, and a
/// lineage-scoped sweep, then the `kv` cursor advance. `from` is an
/// exclusive window start (a sha; `None` resumes from the cursor, starts
/// at the root on the trunk, or starts at the fork on a branch); `dry_run`
/// plans without writing anything. `parent_ref` (default `"main"`) is
/// the trunk ref the fork point is computed against. Returns the report
/// as JSON.
///
/// No MCP tool in the first release: a long, writing, migration-grade op
/// an agent must not call without knowing that (the H-13 shape).
/// Refusals (bad branch/revision, out-of-order, legacy store) are
/// `ValueError`; infrastructure failures are `RuntimeError`.
#[pyfunction]
#[allow(clippy::too_many_arguments)]
#[pyo3(signature = (store_path, repo, branch = "main", from = None, dry_run = false, lineage = None, parent_ref = "main", to = None))]
fn ingest_history(
    py: Python<'_>,
    store_path: &str,
    repo: &str,
    branch: &str,
    from: Option<&str>,
    dry_run: bool,
    lineage: Option<&str>,
    parent_ref: &str,
    to: Option<&str>,
) -> PyResult<String> {
    use crate::graph::ingest::IngestError;
    // P5a.4 (DR-41): the lineage routes. No lineage (or the trunk's
    // name) on the main branch is the trunk ingest; anything else forks
    // or resumes a branch lineage (`lineage` defaults to the git branch
    // name, so a bare non-main branch ingests onto its own lineage).
    let effective = lineage
        .map(str::to_string)
        .unwrap_or_else(|| branch.to_string());
    let report = py
        .allow_threads(|| {
            if effective == "main" {
                if branch != "main" {
                    return Err(IngestError::TrunkBranchMismatch {
                        branch: branch.to_string(),
                    });
                }
                crate::graph::ingest::ingest_history(store_path, repo, branch, from, to, dry_run)
            } else {
                // P5b.6/D-5: a branch that moved gets a new generation;
                // an explicit `lineage` keeps the typed refusal instead.
                crate::graph::ingest::ingest_branch_evolving(
                    store_path, repo, branch, lineage, parent_ref, from, dry_run,
                )
            }
        })
        .map_err(|e| {
            let msg = e.to_string();
            let user_error = match &e {
                IngestError::Git(ge) => matches!(
                    ge,
                    crate::fs::git::GitError::UnknownBranch(_)
                        | crate::fs::git::GitError::UnknownRevision(_)
                        | crate::fs::git::GitError::NotAncestor(_)
                        | crate::fs::git::GitError::NoCommonHistory { .. }
                        | crate::fs::git::GitError::PathNotFound { .. }
                ),
                IngestError::UnknownHighWater { .. }
                | IngestError::OutOfOrder { .. }
                | IngestError::NotDescendant { .. }
                | IngestError::IndexNowRefused { .. }
                | IngestError::TrunkBranchMismatch { .. }
                | IngestError::ForkMismatch { .. }
                | IngestError::LineageExists { .. }
                | IngestError::InvalidLineage { .. }
                | IngestError::TrunkRewritten { .. }
                | IngestError::BranchNowMerged { .. }
                | IngestError::WindowNeedsBelief { .. }
                | IngestError::WindowEndMismatch { .. }
                | IngestError::WindowOffChain { .. }
                | IngestError::WindowEmpty { .. }
                | IngestError::WindowStampsOverlap { .. } => true,
                IngestError::Store(_) => false,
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

/// The sync marks a store carries (P5d slice B): `{checkout, head, dirty}`.
/// `dirty` is the JSON object recorded by the last sync (`{path: sha256}`),
/// which is how the sweep knows which files the left lineage was holding.
#[pyfunction]
fn git_marks(py: Python<'_>, store_path: &str) -> PyResult<PyObject> {
    let store =
        crate::storage::CodeGraphStore::open(std::path::Path::new(store_path)).map_err(|e| {
            pyo3::exceptions::PyValueError::new_err(format!(
                "git_marks cannot open {store_path:?}: {e:?} — ingest_history builds stores"
            ))
        })?;
    let marks = store.git_marks().map_err(|e| {
        pyo3::exceptions::PyRuntimeError::new_err(format!("cannot read sync marks: {e:?}"))
    })?;
    let d = PyDict::new(py);
    d.set_item("checkout", marks.0)?;
    d.set_item("head", marks.1)?;
    d.set_item("dirty", marks.2)?;
    Ok(d.into())
}

/// Write the sync marks (P5d slice B): the checked-out branch (`None`
/// clears), the head commit, and the dirty set as JSON.
#[pyfunction]
#[pyo3(signature = (store_path, checkout, head, dirty))]
fn record_git_marks(
    store_path: &str,
    checkout: Option<&str>,
    head: Option<&str>,
    dirty: &str,
) -> PyResult<()> {
    let store =
        crate::storage::CodeGraphStore::open(std::path::Path::new(store_path)).map_err(|e| {
            pyo3::exceptions::PyValueError::new_err(format!(
                "record_git_marks cannot open {store_path:?}: {e:?}"
            ))
        })?;
    store.record_git_marks(checkout, head, dirty).map_err(|e| {
        pyo3::exceptions::PyRuntimeError::new_err(format!("cannot write sync marks: {e:?}"))
    })
}

/// Record branch names that are only addresses (P5b.6, D-6 c): `(name,
/// tip)` pairs whose tip a lineage already holds. Writes
/// `coderadar.branch.tip.{name}`, which is what a read resolves through —
/// one lookup, no git at read time. Returns the number written. A pair
/// whose tip no lineage holds is skipped: the name would resolve nowhere,
/// and guessing is worse than a refusal.
#[pyfunction]
fn record_branch_addresses(store_path: &str, entries: Vec<(String, String)>) -> PyResult<usize> {
    let store =
        crate::storage::CodeGraphStore::open(std::path::Path::new(store_path)).map_err(|e| {
            pyo3::exceptions::PyValueError::new_err(format!(
                "cannot open store {store_path:?}: {e:?}"
            ))
        })?;
    let mut written = 0usize;
    for (name, tip) in entries {
        match store.kv_get_sync(&crate::graph::ingest::commit_lineage_key(&tip)) {
            Ok(Some(_)) => {}
            _ => continue,
        }
        store
            .kv_put_sync(&crate::graph::ingest::branch_tip_key(&name), &tip)
            .map_err(|e| {
                pyo3::exceptions::PyRuntimeError::new_err(format!("cannot write {name:?}: {e:?}"))
            })?;
        written += 1;
    }
    Ok(written)
}

/// The store's ingest state, read-only (P9, Q-10): per name and per
/// lineage the cursor, stamp, horizon, tip, generation, and the counts of
/// recorded commits and completion marks. This is the ingest *report* an
/// agent may see without the writer — Q-10's answer is "the report, never
/// the write" — and it names what the store holds rather than what one run
/// did (ghosts are run-local; coverage is `verify_history`'s question).
/// Refusals (store missing) are `ValueError`; the JSON is `StoreStatus`.
#[pyfunction]
fn store_status(store_path: &str) -> PyResult<String> {
    let store = crate::storage::CodeGraphStore::open(store_path).map_err(|e| {
        pyo3::exceptions::PyValueError::new_err(format!(
            "store_status cannot open {store_path:?}: {e:?}"
        ))
    })?;
    let report = crate::graph::ingest::store_status(&store).map_err(|e| {
        pyo3::exceptions::PyRuntimeError::new_err(format!("store_status failed: {e}"))
    })?;
    serde_json::to_string(&report)
        .map_err(|e| pyo3::exceptions::PyRuntimeError::new_err(format!("report JSON: {e}")))
}

/// Rebuild one lineage's horizon + commit index from the ledger (P5b.3a,
/// §3.1.1–3.1.2): the pre-phase store's repair, also the first import's
/// inline finish. `branch` routes like `ingest_history` (anything but
/// `main` is its own lineage). No MCP tool: a writing, migration-grade
/// op an agent must not call without knowing that. Refusals (store
/// missing) are `ValueError`; the report is the auditable
/// `CommitIndexReport` JSON (`lineage`, `horizon`, `commits_indexed`).
#[pyfunction]
#[pyo3(signature = (store_path, branch = "main"))]
fn backfill_commit_index(store_path: &str, branch: &str) -> PyResult<String> {
    let store = crate::storage::CodeGraphStore::open(store_path).map_err(|e| {
        pyo3::exceptions::PyValueError::new_err(format!(
            "backfill_commit_index cannot open {store_path:?}: {e:?} — ingest_history builds stores"
        ))
    })?;
    let lineage = if branch == "main" { "main" } else { branch };
    // Explicit migration op: rebuild, do not just fill — a pre-phase store
    // has no keys, and a store whose completions were derived wants the
    // ledger's newest answer.
    let report =
        crate::graph::ingest::backfill_commit_index(&store, lineage, true).map_err(|e| {
            pyo3::exceptions::PyRuntimeError::new_err(format!("backfill_commit_index failed: {e}"))
        })?;
    serde_json::to_string(&report)
        .map_err(|e| pyo3::exceptions::PyRuntimeError::new_err(format!("report JSON: {e}")))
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

/// Message bodies for commit rows minted before the body field existed
/// (P6c slice, DR-45): subject-only rows get healed from `git log`, on
/// each row's own mint lineage, idempotently. Explicit-op only — never
/// automatic, never lazy on read. Refusals (bad repo, index-now store)
/// are `ValueError`; infrastructure failures are `RuntimeError`.
#[pyfunction]
#[pyo3(signature = (store_path, repo))]
fn backfill_commit_messages(py: Python<'_>, store_path: &str, repo: &str) -> PyResult<String> {
    use crate::graph::ingest::BackfillError;
    let report = py
        .allow_threads(|| crate::graph::ingest::backfill_commit_messages(store_path, repo))
        .map_err(|e| {
            let msg = e.to_string();
            match &e {
                BackfillError::Repo(_) | BackfillError::Refused(_) => {
                    pyo3::exceptions::PyValueError::new_err(msg)
                }
                BackfillError::Store(_) => pyo3::exceptions::PyRuntimeError::new_err(msg),
            }
        })?;
    serde_json::to_string(&report)
        .map_err(|e| pyo3::exceptions::PyRuntimeError::new_err(format!("report JSON: {e}")))
}

/// Mint `annotation:{about}:{n}` with a linted body (P6a, DR-44).
///
/// Writes go through the loaded graph's store (`snapshot_store`, the
/// mutation precedent) and always stamp the clock on the trunk —
/// present-tense, mode-independent (INV-14's clock rule). Returns the
/// report as JSON: `{id, about, n, body, open, repaired}`.
#[pyfunction]
#[pyo3(signature = (about, body))]
fn annotate(py: Python<'_>, about: &str, body: &str) -> PyResult<String> {
    let store = snapshot_store()?;
    let created = py
        .allow_threads(|| {
            crate::okf::annotations::create(
                &store,
                crate::annotations::ANNOTATION_KIND,
                about,
                body,
            )
        })
        .map_err(annotation_ffi_error)?;
    serde_json::to_string(&created)
        .map_err(|e| pyo3::exceptions::PyRuntimeError::new_err(format!("report JSON: {e}")))
}

/// Mint `comment:{about}:{n}` with a linted body (P6a, DR-44). Same
/// write path and report shape as [`annotate`].
#[pyfunction]
#[pyo3(signature = (about, body))]
fn comment(py: Python<'_>, about: &str, body: &str) -> PyResult<String> {
    let store = snapshot_store()?;
    let created = py
        .allow_threads(|| {
            crate::okf::annotations::create(&store, crate::annotations::COMMENT_KIND, about, body)
        })
        .map_err(annotation_ffi_error)?;
    serde_json::to_string(&created)
        .map_err(|e| pyo3::exceptions::PyRuntimeError::new_err(format!("report JSON: {e}")))
}

/// Supersede an annotation/comment row with a re-linted body (P6a).
/// The row's kind picks the gates. Returns `{id, revised, repaired,
/// open}` — `revised: false` when the body is byte-identical (the
/// ledger absorbs the no-op, no version minted).
#[pyfunction]
#[pyo3(signature = (id, body))]
fn revise_annotation(py: Python<'_>, id: &str, body: &str) -> PyResult<String> {
    let store = snapshot_store()?;
    let revised = py
        .allow_threads(|| crate::okf::annotations::revise(&store, id, body))
        .map_err(annotation_ffi_error)?;
    serde_json::to_string(&revised)
        .map_err(|e| pyo3::exceptions::PyRuntimeError::new_err(format!("report JSON: {e}")))
}

/// Soft-retire an annotation/comment row (P6a, retire-first). Returns
/// `{id, retired}` — `retired: false` when the row was already retired
/// (idempotent no-op, not an error).
#[pyfunction]
#[pyo3(signature = (id,))]
fn retire_annotation(py: Python<'_>, id: &str) -> PyResult<String> {
    let store = snapshot_store()?;
    let retired = py
        .allow_threads(|| crate::okf::annotations::retire(&store, id))
        .map_err(annotation_ffi_error)?;
    serde_json::to_string(&serde_json::json!({ "id": id, "retired": retired }))
        .map_err(|e| pyo3::exceptions::PyRuntimeError::new_err(format!("report JSON: {e}")))
}

/// Where an id points after its renames (P5b.7, A-11): `{"id": "...",
/// "hops": [{"from", "to", "commit", "similarity"}]}`. An id that was
/// never renamed reads back itself with no hops — a missing link is not
/// an error, it is the ordinary case.
#[pyfunction]
#[pyo3(signature = (id,))]
fn rename_chain(py: Python<'_>, id: &str) -> PyResult<String> {
    let store = snapshot_store()?;
    let (resolved, hops) = py.allow_threads(|| store.rename_chain(id)).map_err(|e| {
        pyo3::exceptions::PyRuntimeError::new_err(format!("rename_chain({id:?}) failed: {e:?}"))
    })?;
    let hops: Vec<serde_json::Value> = hops
        .iter()
        .map(|link| {
            serde_json::json!({
                "from": link.old_id,
                "to": link.new_id,
                "commit": link.commit,
                "similarity": link.similarity,
            })
        })
        .collect();
    serde_json::to_string(&serde_json::json!({ "id": resolved, "hops": hops }))
        .map_err(|e| pyo3::exceptions::PyRuntimeError::new_err(format!("report JSON: {e}")))
}

/// Every version of every annotation on `about`, newest-first (P6a).
/// Dangling targets (retired or never-indexed) read their rows anyway —
/// annotations outlive their target by design. Returns the version list
/// as JSON: `[{id, n, body, open, valid_from, valid_to, retired,
/// current}]`.
#[pyfunction]
#[pyo3(signature = (target,))]
fn annotations_on(py: Python<'_>, target: &str) -> PyResult<String> {
    let store = snapshot_store()?;
    let versions = py
        .allow_threads(|| {
            crate::okf::annotations::versions_for_chain(
                &store,
                crate::annotations::ANNOTATION_KIND,
                target,
            )
        })
        .map_err(annotation_ffi_error)?;
    serde_json::to_string(&versions)
        .map_err(|e| pyo3::exceptions::PyRuntimeError::new_err(format!("report JSON: {e}")))
}

/// Every version of every comment on `about`, newest-first (P6a). Same
/// shape as [`annotations_on`].
#[pyfunction]
#[pyo3(signature = (target,))]
fn comments_on(py: Python<'_>, target: &str) -> PyResult<String> {
    let store = snapshot_store()?;
    let versions = py
        .allow_threads(|| {
            crate::okf::annotations::versions_for_chain(
                &store,
                crate::annotations::COMMENT_KIND,
                target,
            )
        })
        .map_err(annotation_ffi_error)?;
    serde_json::to_string(&versions)
        .map_err(|e| pyo3::exceptions::PyRuntimeError::new_err(format!("report JSON: {e}")))
}

/// Every version of one annotation row, newest-first (P6a). Unknown ids
/// read `[]` — the `history_of` honesty, not an error.
#[pyfunction]
#[pyo3(signature = (id,))]
fn annotation_history(py: Python<'_>, id: &str) -> PyResult<String> {
    let store = snapshot_store()?;
    let versions = py
        .allow_threads(|| crate::okf::annotations::history(&store, id))
        .map_err(annotation_ffi_error)?;
    serde_json::to_string(&versions)
        .map_err(|e| pyo3::exceptions::PyRuntimeError::new_err(format!("report JSON: {e}")))
}

/// Every version of one comment row, newest-first (P6a). Same shape as
/// [`annotation_history`].
#[pyfunction]
#[pyo3(signature = (id,))]
fn comment_history(py: Python<'_>, id: &str) -> PyResult<String> {
    let store = snapshot_store()?;
    let versions = py
        .allow_threads(|| crate::okf::annotations::history(&store, id))
        .map_err(annotation_ffi_error)?;
    serde_json::to_string(&versions)
        .map_err(|e| pyo3::exceptions::PyRuntimeError::new_err(format!("report JSON: {e}")))
}

/// Every unchecked task item under `scope` (P6b): a prefix on each row's
/// `about` id, or `None`/`""` for the whole store. Annotations only — the
/// list grammar is what makes an aggregate possible.
#[pyfunction]
#[pyo3(signature = (scope=None, store_path=None))]
fn open_items(py: Python<'_>, scope: Option<&str>, store_path: Option<&str>) -> PyResult<String> {
    let store = annotation_store(store_path)?;
    let items = py
        .allow_threads(|| crate::okf::annotations::open_items(&store, scope))
        .map_err(annotation_ffi_error)?;
    serde_json::to_string(&items)
        .map_err(|e| pyo3::exceptions::PyRuntimeError::new_err(format!("report JSON: {e}")))
}

/// The live notes anchored to any of `abouts` (P6b's "why" join).
///
/// A storeless graph answers `[]` honestly: there is no ledger to hold
/// notes, and the search it accompanies already worked memory-only.
#[pyfunction]
fn notes_for(py: Python<'_>, abouts: Vec<String>) -> PyResult<String> {
    let store = match snapshot_store() {
        Ok(store) => store,
        Err(_) => return Ok("[]".to_string()),
    };
    let notes = py
        .allow_threads(|| crate::okf::annotations::notes_for(&store, &abouts))
        .map_err(annotation_ffi_error)?;
    serde_json::to_string(&notes)
        .map_err(|e| pyo3::exceptions::PyRuntimeError::new_err(format!("report JSON: {e}")))
}

/// Whether a graph is loaded in this process. P8's rebuild precondition:
/// it moves the store file, and a loaded graph would keep reading the
/// moved copy (on Windows the move is refused outright; on POSIX it
/// would succeed and silently diverge).
#[pyfunction]
fn graph_is_loaded() -> bool {
    GLOBAL_GRAPH.read().is_some()
}

/// Drop this process's engine for a store path (P8's rebuild, before the
/// move).
///
/// The engine cannot be shut down mid-process — a close leaves later reads
/// in the process losing the rows the close folded into its snapshot (see
/// `storage::StoreInner`). What this does is narrower and sufficient for a
/// rebuild: the path's registry entry goes, so the opens that follow the
/// move mint an engine for the *new* file instead of joining the one whose
/// descriptor still points at the moved backup.
///
/// `store_path=None` means the loaded graph's store, which a rebuild cannot
/// have (it refuses a loaded graph first) — a `None` here is a no-op.
#[pyfunction]
#[pyo3(signature = (store_path=None))]
fn forget_store(store_path: Option<&str>) {
    if let Some(path) = store_path {
        crate::storage::forget_store(path);
    }
}

/// Whether this process holds an engine for `store_path` (rebuild's
/// diagnostic; the op's own guard is `graph_is_loaded`).
#[pyfunction]
fn holds_store(store_path: &str) -> bool {
    crate::storage::holds_store(store_path)
}

/// Every annotation and comment row, with its whole version chain, as one
/// JSON document (P8, A-9/INV-18).
///
/// `store_path=None` exports from the loaded graph's store; a path opens
/// that store instead (the rebuild path, which runs with no graph loaded).
/// The document is the store's own data — everything else is derived from
/// git, so this plus the repository is the whole rebuild input.
#[pyfunction]
#[pyo3(signature = (store_path=None))]
fn export_annotations(py: Python<'_>, store_path: Option<&str>) -> PyResult<String> {
    let store = annotation_store(store_path)?;
    let file = py
        .allow_threads(|| crate::okf::annotations::export_all(&store))
        .map_err(annotation_ffi_error)?;
    serde_json::to_string_pretty(&file)
        .map_err(|e| pyo3::exceptions::PyRuntimeError::new_err(format!("report JSON: {e}")))
}

/// Import a document `export_annotations` wrote (P8, A-9/INV-18).
///
/// `on_conflict` is `"error"` (an id that already exists refuses) or
/// `"skip"` (existing ids are reported and left alone). Returns
/// `{rows, versions, imported, skipped, verified}`.
#[pyfunction]
#[pyo3(signature = (payload, store_path=None, on_conflict="error"))]
fn import_annotations(
    py: Python<'_>,
    payload: &str,
    store_path: Option<&str>,
    on_conflict: &str,
) -> PyResult<String> {
    let store = annotation_store(store_path)?;
    let report = py
        .allow_threads(|| crate::okf::annotations::import_all(&store, payload, on_conflict))
        .map_err(annotation_ffi_error)?;
    serde_json::to_string(&report)
        .map_err(|e| pyo3::exceptions::PyRuntimeError::new_err(format!("report JSON: {e}")))
}

/// The store an annotation op reads: the loaded graph's, or the file at
/// `store_path` (P8's import writes with no graph loaded).
fn annotation_store(
    store_path: Option<&str>,
) -> PyResult<std::sync::Arc<crate::storage::CodeGraphStore>> {
    match store_path {
        None => snapshot_store(),
        Some(path) => crate::storage::CodeGraphStore::open(path)
            .map(std::sync::Arc::new)
            .map_err(|e| pyo3::exceptions::PyRuntimeError::new_err(format!("open {path:?}: {e}"))),
    }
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
    let loaded_store = {
        let guard = GLOBAL_GRAPH.read();
        guard.as_ref().and_then(|graph| graph.store.clone())
    };
    if git_enabled && !crate::git_graph::store_has_commit_history(loaded_store.as_deref()) {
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
    let store = snapshot_store()?;
    let chain = py.allow_threads(|| store.history_of(&path)).map_err(|e| {
        pyo3::exceptions::PyRuntimeError::new_err(format!(
            "history_of({file_path:?}) failed: {e:?}"
        ))
    })?;
    // P5b.7 (A-11): history continues across a rename. Walk the links
    // backwards to the oldest name the file had, and append each older
    // file's chain below the newer one — newest-first overall — marking
    // the versions reached through a link with the hop that led to them
    // and the path they belong to. A file that was never renamed keeps
    // exactly the shape it had.
    let predecessors = py
        .allow_threads(|| store.rename_predecessors(&module_id))
        .map_err(|e| {
            pyo3::exceptions::PyRuntimeError::new_err(format!(
                "history_of({file_path:?}) rename chain failed: {e:?}"
            ))
        })?;
    let mut older: Vec<(
        crate::storage::RenameLink,
        Vec<crate::storage::SpineVersion>,
    )> = Vec::new();
    for link in predecessors.iter().rev() {
        let old_path = link
            .old_id
            .strip_suffix("::module")
            .unwrap_or(&link.old_path)
            .to_string();
        let chain = py
            .allow_threads(|| store.history_of(&old_path))
            .map_err(|e| {
                pyo3::exceptions::PyRuntimeError::new_err(format!(
                    "history_of({old_path:?}) failed: {e:?}"
                ))
            })?;
        older.push((link.clone(), chain));
    }
    let out = PyList::empty(py);
    let push_version = |py: Python<'_>,
                        d: &pyo3::Bound<'_, PyDict>,
                        v: &crate::storage::SpineVersion,
                        file: &str,
                        via: Option<&crate::storage::RenameLink>|
     -> PyResult<()> {
        d.set_item("digest", &v.digest)?;
        d.set_item("valid_from", &v.valid_from)?;
        d.set_item("valid_to", &v.valid_to)?;
        d.set_item("open", v.open)?;
        d.set_item("parent_digest", &v.parent_digest)?;
        d.set_item("size_bytes", v.size_bytes)?;
        d.set_item("line_count", v.line_count)?;
        if let Some(link) = via {
            d.set_item("file", file)?;
            let hop = PyDict::new(py);
            hop.set_item("from", &link.old_id)?;
            hop.set_item("to", &link.new_id)?;
            hop.set_item("commit", &link.commit)?;
            hop.set_item("similarity", link.similarity)?;
            d.set_item("via_rename", hop)?;
        }
        Ok(())
    };
    for v in &chain {
        let d = PyDict::new(py);
        push_version(py, &d, v, &path, None)?;
        out.append(d)?;
    }
    for (link, old_chain) in &older {
        let old_path = link
            .old_id
            .strip_suffix("::module")
            .unwrap_or(&link.old_path)
            .to_string();
        for v in old_chain {
            let d = PyDict::new(py);
            push_version(py, &d, v, &old_path, Some(link))?;
            out.append(d)?;
        }
    }
    Ok(out.into())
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
    let git_enabled = crate::git_graph::is_git_root(&root);
    let store = {
        let guard = GLOBAL_GRAPH.read();
        guard.as_ref().and_then(|graph| graph.store.clone())
    };
    if !(git_enabled && !crate::git_graph::store_has_commit_history(store.as_deref())) {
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
    use crate::graph::cold_start::projection_from_state;
    let ts = normalize_timestamp(timestamp)?;
    let root = crate::git_graph::history_root();
    let git_enabled = crate::git_graph::is_git_root(&root);
    let loaded_store = {
        let guard = GLOBAL_GRAPH.read();
        match guard.as_ref() {
            Some(graph) => graph.store.clone(),
            None if git_enabled => None,
            None => {
                return Err(pyo3::exceptions::PyRuntimeError::new_err(
                    "No graph loaded — run coderadar init first",
                ));
            }
        }
    };
    if git_enabled && !crate::git_graph::store_has_commit_history(loaded_store.as_deref()) {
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
    let store = loaded_store.ok_or_else(|| {
        pyo3::exceptions::PyRuntimeError::new_err(
            "No persistent store — temporal lookup needs a .coderadar store",
        )
    })?;
    // P5b.3: the valid axis folds its own state (trunk-only, refused by
    // name for a branch before the fold).
    if valid && branch != "main" {
        return Err(arm_err(
            crate::graph::ingest::ReadArmError::ValidBranchNeedsU2 {
                branch: branch.to_string(),
            },
        ));
    }
    let state = py
        .allow_threads(|| {
            if valid {
                store.reconstruct_valid(&ts)
            } else {
                store.reconstruct_on(&ts, branch)
            }
        })
        .map_err(temporal_err)?;
    let predates = state.predates_recorded_history;
    let (projection, _stats) = projection_from_state(&state).map_err(|e| {
        pyo3::exceptions::PyRuntimeError::new_err(format!("projection at {ts:?} failed: {e}"))
    })?;
    let by_id = PyDict::new(py);
    for id in &entity_ids {
        // R2-16, H-11: raw first, then canonical — same discipline as
        // `entities_at`, so the diff's universe agrees with `find` at
        // every T (an old spelling resolves at an old T raw, at a new
        // T via canonical).
        let canon = canonical_lookup_id(id);
        let found = entity_hash_span(&projection, id)
            .or_else(|| {
                if canon != *id {
                    entity_hash_span(&projection, &canon)
                } else {
                    None
                }
            })
            .or_else(|| {
                resolve_qualified_name(&projection, &canon)
                    .and_then(|resolved| entity_hash_span(&projection, &resolved))
            });
        match found {
            Some((actual, hash, start, end)) => {
                let entry = PyDict::new(py);
                entry.set_item("id", actual)?;
                entry.set_item("content_hash", hash)?;
                entry.set_item("start_line", start)?;
                entry.set_item("end_line", end)?;
                by_id.set_item(id, entry)?;
            }
            None => {
                by_id.set_item(id, py.None())?;
            }
        }
    }
    let out = PyDict::new(py);
    out.set_item("hashes", by_id)?;
    out.set_item("predates_recorded_history", predates)?;
    Ok(out.into())
}

/// One archive session at `cutoff` (§3.4, DR-25): `{links_archived,
/// concepts_archived, log_entries_archived, horizon | None,
/// blobs_archived, blobs_restored, blob_scan_bytes, cutoff}`. A garbage
/// cutoff is a `ValueError`; a storeless graph is the honest error (there
/// is no ledger to archive).
#[pyfunction]
#[pyo3(signature = (cutoff,))]
fn archive(py: Python<'_>, cutoff: &str) -> PyResult<PyObject> {
    let ts = normalize_timestamp(cutoff)?;
    let (report, effective) = with_graph(|graph, _snap| {
        let store = graph.store.as_ref().ok_or_else(|| {
            pyo3::exceptions::PyRuntimeError::new_err(
                "archive needs a stored graph (analyze with create_store=True): \
                 there is no ledger to archive",
            )
        })?;
        let report = store
            .archive(&ts)
            .map_err(|e| pyo3::exceptions::PyRuntimeError::new_err(format!("{e:?}")))?;
        Ok((report, ts.clone()))
    })?;
    let d = PyDict::new(py);
    d.set_item("links_archived", report.links_archived)?;
    d.set_item("concepts_archived", report.concepts_archived)?;
    d.set_item("log_entries_archived", report.log_entries_archived)?;
    d.set_item("horizon", report.horizon)?;
    d.set_item("blobs_archived", report.blobs_archived)?;
    d.set_item("blobs_restored", report.blobs_restored)?;
    d.set_item("blob_scan_bytes", report.blob_scan_bytes)?;
    d.set_item("cutoff", effective)?;
    Ok(d.into())
}

/// Search tokens from a free-text query: whitespace-split, surrounding
/// punctuation stripped, lowercased, deduped (first occurrence wins).
///
/// Multi-word queries used to be matched as one string — no identifier
/// contains "syncnode exchange_with", so every ≥2-token query was
/// structurally empty. Tokens are the unit of matching now; an entity's score
/// is the sum of its per-token scores, so an entity matching several tokens
/// outranks one matching a single one.
pub(crate) fn search_tokens(query: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for tok in query.split_whitespace() {
        let t = tok
            .trim_matches(|c: char| "({})[]<>,;:\"'.`".contains(c))
            .to_lowercase();
        if !t.is_empty() && !out.contains(&t) {
            out.push(t);
        }
    }
    out
}

/// Per-token score for one entity: the name tiers (exact 100 / prefix 50 /
/// contains 25) plus low additive tiers for the signature (10) and
/// docstring (5).
///
/// An *empty* token list scores every entity 1: the old whole-string scorer
/// gave `""` a prefix hit on every name, and callers lean on that as an
/// enumeration contract — `search_entities("", top_k, kind)` means "give me
/// all the entities of this kind" (the visualizers' `_entities_of_kind`
/// is built on it). Dropping it broke every DOT/mermaid diagram.
///
/// The signature/docstring tiers are gated on token length ≥ 3: a one- or
/// two-character token would otherwise light up the whole project through
/// docstring `contains`.
pub(crate) fn token_entity_score(
    name_lower: &str,
    sig_lower: Option<&str>,
    doc_lower: Option<&str>,
    tokens: &[String],
) -> usize {
    if tokens.is_empty() {
        return 1;
    }
    let mut s = 0usize;
    for token in tokens {
        s += if name_lower == token {
            100
        } else if name_lower.starts_with(token) {
            50
        } else if name_lower.contains(token) {
            25
        } else {
            0
        };
        if token.len() >= 3 {
            if let Some(sig) = sig_lower {
                if sig.contains(token) {
                    s += 10;
                }
            }
            if let Some(doc) = doc_lower {
                if doc.contains(token) {
                    s += 5;
                }
            }
        }
    }
    s
}

/// The searchable signature text of a function: parameter names and
/// annotations plus the return type. None when the function carries no
/// parameter or return information at all.
pub(crate) fn function_signature_text(f: &Function) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();
    for p in &f.parameters {
        match &p.annotation {
            Some(a) => parts.push(format!("{}: {}", p.name, a)),
            None => parts.push(p.name.clone()),
        }
    }
    if let Some(r) = &f.return_type {
        parts.push(r.clone());
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join(", "))
    }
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
            results.push(
                entity_ref_to_dict(py, cid, snap)
                    .unwrap_or_else(|| unresolved_ref_to_dict(py, cid)),
            );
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
            results.push(
                entity_ref_to_dict(py, cid, snap)
                    .unwrap_or_else(|| unresolved_ref_to_dict(py, cid)),
            );
        }
        Ok(results)
    })
}

/// Generalized edge-kind traversal over the in-memory `ProjectedGraph`.
///
/// Thin PyO3 wrapper around `CodeGraph::traverse_bfs` (graph.rs): validates
/// direction + the `as_of` honesty guard, acquires the snapshot via
/// `with_graph`, releases the GIL for the BFS, and re-acquires it only to
/// materialize result dicts. The BFS itself is pure Rust and unit-tested in
/// graph.rs (no GLOBAL_GRAPH needed there).
///
/// Edge kinds (case-insensitive; `inherits` is an alias for `extends`):
///   - `calls`    → callers_by_callee / callees_by_caller
///   - `imports`  → importers (upstream) / imports_by_importer (downstream)
///   - `extends`  → subclasses (upstream) / Class.resolved_bases (downstream)
///   - `implements` → implementers (upstream) / Class.resolved_interfaces (downstream)
///   - `overrides`→ overridden_by (upstream) / overrides_base (downstream)
///
/// Direction accepts both vocabularies: `in`/`upstream`, `out`/`downstream`,
/// `both`. Upstream = dependents (who calls/imports/extends me).
///
/// The start entity is included at depth 0; each reached neighbor is tagged
/// with its BFS depth and the edge kind that first reached it. Entities not
/// present in the graph (e.g. `external::` targets) are naturally filtered —
/// `entity_ref_to_dict` returns `None` for them, and the bindings below
/// materialize those as minimal external/builtin/unresolved dicts (R2-1)
/// instead of dropping them.
/// Every edge kind `neighbors_of` knows how to walk.
///
/// Named here because an empty `edge_kinds` from Python means "all of them",
/// not "none of them" — every docstring above this boundary says so, and the
/// BFS loops over the kinds it is given, so an empty list used to walk
/// nowhere and return only the start node.
const ALL_EDGE_KINDS: [&str; 8] = [
    "calls",
    "decorates",
    "extends",
    "implements",
    "imports",
    "instantiates",
    "overrides",
    "references",
];

/// R2-9: reject unknown edge kinds with a naming-names error instead of
/// walking nowhere and reporting "No results". Pure; unit-tested below.
fn validate_edge_kinds(kinds: &[String]) -> Result<(), String> {
    for k in kinds {
        if !ALL_EDGE_KINDS.contains(&k.as_str()) {
            return Err(format!(
                "Unknown edge kind `{k}` (expected calls, imports, extends, implements, decorates, \
                 instantiates, overrides, references; `inherits` is an alias for `extends`)"
            ));
        }
    }
    Ok(())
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

/// Lower-case, dedupe, alias `inherits` → `extends`, and read empty as all.
fn normalize_edge_kinds(edge_kinds: &[String]) -> Vec<String> {
    let mut v: Vec<String> = edge_kinds
        .iter()
        .map(|k| {
            let k = k.trim().to_ascii_lowercase();
            if k == "inherits" {
                "extends".to_string()
            } else {
                k
            }
        })
        .filter(|k| !k.is_empty())
        .collect();
    if v.is_empty() {
        return ALL_EDGE_KINDS.iter().map(|k| k.to_string()).collect();
    }
    v.sort();
    v.dedup();
    v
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

    // ── Temporal traversal: route `as_of` to Macrame (downstream only) ──
    if let Some(ts) = as_of {
        let root = crate::git_graph::history_root();
        let git_enabled = crate::git_graph::is_git_root(&root);
        let git_only = if git_enabled {
            let store = {
                let guard = GLOBAL_GRAPH.read();
                guard.as_ref().and_then(|g| g.store.clone())
            };
            !crate::git_graph::store_has_commit_history(store.as_deref())
        } else {
            false
        };
        if git_only {
            let resolved_ts = if at.is_none() {
                crate::api::normalize_timestamp(&ts)
                    .map_err(pyo3::exceptions::PyValueError::new_err)?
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
        if up {
            return Err(pyo3::exceptions::PyNotImplementedError::new_err(
                "as_of traversal supports downstream ('out') only — Macrame's \
                 TraversalBuilder follows outgoing edges",
            ));
        }
        let edge_types: Vec<String> = kinds
            .iter()
            .filter_map(|k| match k.as_str() {
                "calls" => Some("CALLS".to_string()),
                "imports" => Some("IMPORTS".to_string()),
                "extends" => Some("EXTENDS".to_string()),
                "overrides" => Some("OVERRIDES".to_string()),
                _ => None,
            })
            .collect();
        let start_owned = start_id.to_string();
        let ts_owned = ts.to_string();
        // Snapshot the store under the read lock, then release the lock
        // BEFORE the DB work — a slow fold must not block a writer
        // (`reindex`/`update_file`). Mirrors the 2.6 fix.
        let store = {
            let guard = GLOBAL_GRAPH.read();
            match guard.as_ref() {
                Some(g) => g.store.clone(),
                None => {
                    return Err(pyo3::exceptions::PyRuntimeError::new_err(
                        "No graph loaded — run coderadar init first",
                    ));
                }
            }
        };
        let store = match store {
            Some(s) => s,
            None => {
                return Err(pyo3::exceptions::PyRuntimeError::new_err(
                    "No persistent store — temporal traversal needs a .coderadar store",
                ));
            }
        };
        // §0.1(a): ONE fold serves topology AND bodies. `reconstruct(ts)`
        // is the recorded-time truth; the BFS below runs over the state's
        // edges (valid interval checked at T) and nodes materialize from
        // the at-T projection — never the live graph.
        //
        // Two earlier shapes lied here, both fixed: (1) reachability came
        // from Macrame's walk under CURRENT belief while bodies came from
        // the live projection (a rename walked at its old timestamp wore
        // its CURRENT name); (2) Macrame's `load_subgraph_with` at a
        // historical instant STILL missed the retired edge — root-caused
        // with a pure-macrame reproducer (no CodeRadar layers): the walk
        // FINDS the edge, but `hydrate` read node attributes from live
        // `concepts WHERE retired = 0` and `drop_dangling_adjacency` then
        // enforced present-tense closure, pruning edges whose endpoint
        // retired AFTER the instant. Fixed upstream in macrame-db 0.19.1
        // (opticsWolf/Macrame#3 via D-289/D-290 `hydrate_historical` +
        // `AttributeMode`); re-proven on the rename fixture and pinned by
        // `repro_walk_retired` (un-ignored). Topology still reads the state
        // fold — the primitive the plan blesses ("entity lookup via
        // reconstruct(T)") — by decision, not necessity; do not route
        // temporal walks back through the loader without a reason beyond
        // parity.
        use crate::graph::cold_start::projection_from_state;
        let ts_for_state = ts_owned.clone();
        let branch_owned = branch.to_string();
        let state = py
            .allow_threads(move || store.reconstruct_on(&ts_for_state, &branch_owned))
            .map_err(temporal_err)?;
        let (projection, _stats) = projection_from_state(&state).map_err(|e| {
            pyo3::exceptions::PyRuntimeError::new_err(format!(
                "as_of projection at {ts_owned:?} failed: {e}"
            ))
        })?;
        let reached = bfs_over_state(&state, &start_owned, max_depth, &edge_types, &ts_owned);
        let mut results = Vec::with_capacity(reached.len());
        for (id, depth, ek) in reached {
            // R2-1: materialize non-concept nodes instead of dropping them.
            let d = entity_ref_to_dict(py, &id, &projection)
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

/// Downstream BFS over a reconstructed state's edges — the §0.1(a) temporal
/// topology (the `traverse(as_of=)` leg documents why Macrame's loader is
/// not read here: its walk finds the retired edge, but present-tense node
/// closure — `hydrate` on live `retired = 0` rows plus
/// `drop_dangling_adjacency` — prunes edges whose endpoint retired after
/// the instant).
///
/// Same contract as `subgraph_bfs`: the start id at depth 0, each reached
/// neighbor tagged with BFS depth + the edge kind that first reached it.
/// `edge_types` holds UPPER-CASE kinds (`CALLS`…); empty means all kinds.
/// An edge counts only while `valid_from <= ts < valid_to` — string order
/// is chronological for canonical UTC, same predicate as the ledger SQL.
fn bfs_over_state(
    state: &macrame::temporal::MaterializedState,
    start: &str,
    max_depth: usize,
    edge_types: &[String],
    ts: &str,
) -> Vec<(String, usize, String)> {
    let mut visited: HashSet<String> = HashSet::new();
    visited.insert(start.to_string());
    let mut out = vec![(start.to_string(), 0usize, String::new())];
    let mut queue = vec![(start.to_string(), 0usize)];
    let mut head = 0usize;
    while head < queue.len() {
        let (cur, depth) = queue[head].clone();
        head += 1;
        if depth >= max_depth {
            continue;
        }
        for e in state.edges.iter().filter(|e| {
            e.source_id == cur
                && (edge_types.is_empty() || edge_types.iter().any(|k| k == &e.edge_type))
                && e.valid_from.as_str() <= ts
                && ts < e.valid_to.as_str()
        }) {
            if visited.insert(e.target_id.clone()) {
                out.push((e.target_id.clone(), depth + 1, e.edge_type.clone()));
                queue.push((e.target_id.clone(), depth + 1));
            }
        }
    }
    out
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
        results.push(dict.into());
    }
    Ok(results)
}

/// Persist in-memory embedding vectors to the ledger's per-model table
/// (DR-11 slice 2): `{persisted, model, dimension, healed}`. `entries`
/// are `(id, hash)` pairs for vectors set this run — the vectors are read
/// from the projection, not passed back. Storeless graphs get the honest
/// error (vectors stay memory-only without a ledger). Empty entries +
/// agreeing table = no-op; empty entries + missing/divergent table = heal.
#[pyfunction]
#[pyo3(signature = (model, entries))]
fn persist_embeddings(
    py: Python<'_>,
    model: &str,
    entries: Vec<(String, String)>,
) -> PyResult<PyObject> {
    let report = with_graph(|graph, snap| {
        let store = graph.store.as_ref().ok_or_else(|| {
            pyo3::exceptions::PyRuntimeError::new_err(
                "persist_embeddings needs a stored graph (analyze with create_store=True): \
                 vectors are memory-only without a ledger to persist them to",
            )
        })?;
        store
            .persist_projection_embeddings(model, snap, &entries)
            .map_err(|e| pyo3::exceptions::PyRuntimeError::new_err(format!("{e:?}")))
    })?;
    let out = PyDict::new(py);
    out.set_item("persisted", report.persisted)?;
    out.set_item("model", report.model_table)?;
    out.set_item("dimension", report.dimension)?;
    out.set_item("healed", report.healed)?;
    Ok(out.into())
}

/// Refill in-memory vectors from the ledger's per-model table (DR-11
/// slice 3): `{rehydrated, skipped_no_hash, skipped_present,
/// skipped_unknown, table_rows, model, dimension}`. Only entities whose
/// ledger hash is present but whose memory vector is empty are filled —
/// hashes are the provenance, and pre-S1 rows (hash empty) stay out
/// rather than load unverifiable vectors. Missing table = honest zeros.
/// Storeless graphs get the honest error.
#[pyfunction]
fn rehydrate_embeddings(py: Python<'_>, model: &str) -> PyResult<PyObject> {
    let (done, skipped_no_hash, skipped_present, skipped_unknown, table_rows, model_table, dim) =
        with_graph(|graph, snap| {
            let store = graph.store.as_ref().ok_or_else(|| {
                pyo3::exceptions::PyRuntimeError::new_err(
                    "rehydrate_embeddings needs a stored graph (analyze with create_store=True): \
                     there is no ledger to read vectors back from",
                )
            })?;
            let mv = store
                .read_model_vectors(model)
                .map_err(|e| pyo3::exceptions::PyRuntimeError::new_err(format!("{e:?}")))?;
            let by_id: std::collections::HashMap<&str, &[f32]> = mv
                .rows
                .iter()
                .map(|(id, v)| (id.as_str(), v.as_slice()))
                .collect();
            let mut entries: Vec<(String, Vec<f64>, String)> = Vec::new();
            let mut skipped_no_hash = 0usize;
            let mut skipped_present = 0usize;
            let mut consider = |id: &String, vec: &[f64], hash: &str| {
                if let Some(table_vec) = by_id.get(id.as_str()) {
                    if !vec.is_empty() {
                        skipped_present += 1;
                    } else if hash.is_empty() {
                        skipped_no_hash += 1;
                    } else {
                        entries.push((
                            id.clone(),
                            table_vec.iter().map(|x| *x as f64).collect(),
                            hash.to_string(),
                        ));
                    }
                }
            };
            for (id, e) in &snap.functions {
                consider(id, &e.embedding.vec, &e.embedding.hash);
            }
            for (id, e) in &snap.classes {
                consider(id, &e.embedding.vec, &e.embedding.hash);
            }
            for (id, e) in &snap.modules {
                consider(id, &e.embedding.vec, &e.embedding.hash);
            }
            for (id, e) in &snap.imports {
                consider(id, &e.embedding.vec, &e.embedding.hash);
            }
            for (id, e) in &snap.constants {
                consider(id, &e.embedding.vec, &e.embedding.hash);
            }
            for (id, e) in &snap.type_aliases {
                consider(id, &e.embedding.vec, &e.embedding.hash);
            }
            let found = entries.len() + skipped_no_hash + skipped_present;
            let skipped_unknown = mv.rows.len().saturating_sub(found);
            let (done, missing) = graph
                .set_embeddings_bulk(entries)
                .map_err(pyo3::exceptions::PyRuntimeError::new_err)?;
            if !missing.is_empty() {
                return Err(pyo3::exceptions::PyRuntimeError::new_err(format!(
                    "rehydrate race: {} entities vanished between snapshot and write — retry",
                    missing.len()
                )));
            }
            Ok((
                done,
                skipped_no_hash,
                skipped_present,
                skipped_unknown,
                mv.rows.len(),
                mv.model_table,
                mv.dimension,
            ))
        })?;
    let out = PyDict::new(py);
    out.set_item("rehydrated", done)?;
    out.set_item("skipped_no_hash", skipped_no_hash)?;
    out.set_item("skipped_present", skipped_present)?;
    out.set_item("skipped_unknown", skipped_unknown)?;
    out.set_item("table_rows", table_rows)?;
    out.set_item("model", model_table)?;
    out.set_item("dimension", dim)?;
    Ok(out.into())
}

/// Hybrid keyword+vector search (DR-11 slice 4 / §2.10): `{id, score,
/// vector_rank, keyword_rank}` fused by macrame's `HybridSearch` (RRF_K=60,
/// depth `max(5×top_k,50)`), `top_k` clamped to [1, 50]. Storeless graphs
/// and missing vector tables get honest errors naming the repair.
#[pyfunction]
#[pyo3(signature = (model, query_text, query_vec, top_k = 10))]
fn search_hybrid(
    py: Python<'_>,
    model: &str,
    query_text: &str,
    query_vec: Vec<f64>,
    top_k: usize,
) -> PyResult<PyObject> {
    let hits = with_graph(|graph, _snap| {
        let store = graph.store.as_ref().ok_or_else(|| {
            pyo3::exceptions::PyRuntimeError::new_err(
                "search_hybrid needs a stored graph (analyze with create_store=True): \
                 hybrid search reads the ledger's FTS index and vector tables",
            )
        })?;
        store
            .search_hybrid(model, query_text, &query_vec, top_k)
            .map_err(|e| pyo3::exceptions::PyRuntimeError::new_err(format!("{e:?}")))
    })?;
    let out = PyList::empty(py);
    for h in hits {
        let hit = PyDict::new(py);
        hit.set_item("id", h.concept_id)?;
        hit.set_item("score", h.score)?;
        hit.set_item("vector_rank", h.vector_rank)?;
        hit.set_item("keyword_rank", h.keyword_rank)?;
        out.append(hit)?;
    }
    Ok(out.into())
}

/// Vector similarity search against entity embeddings.
///
/// DR-11 epilogue: the persisted per-model table is the source of truth,
/// not the in-memory vecs. After `analyze()` memory vecs are empty by
/// design (vectors live in the ledger tables) — the old memory-only scan
/// came back empty and forced a recompute. The single registered model
/// table at the query width is scanned instead; no table at this width
/// (or no store) falls back to the legacy memory scan, which preserves
/// `set_embeddings_bulk`-without-persist flows and honest emptiness
/// (Python auto-computes on `[]`).
/// Scans ALL entity types (functions, classes, modules, imports, constants, type aliases).
#[pyfunction]
fn search_similar(py: Python<'_>, query_vec: Vec<f64>, top_k: usize) -> PyResult<Vec<PyObject>> {
    with_graph(|graph, snap| {
        if let Some(store) = graph.store.as_ref() {
            match store
                .model_tables_at_dim(query_vec.len())
                .map_err(|e| pyo3::exceptions::PyRuntimeError::new_err(format!("{e:?}")))
            {
                Ok(hits) if hits.len() == 1 => {
                    return table_search_similar(py, store, snap, &hits[0], &query_vec, top_k);
                }
                Ok(hits) if hits.len() > 1 => {
                    let tables: Vec<String> =
                        hits.iter().map(|m| format!("embeddings_{m}")).collect();
                    return Err(pyo3::exceptions::PyRuntimeError::new_err(format!(
                        "embedding dimension {} matches {} model tables ({}) — one model per store is the contract. \
                         Recompute from clean with a single model: compute_embeddings(recompute=True).",
                        query_vec.len(),
                        tables.len(),
                        tables.join(", ")
                    )));
                }
                // No table at this width, or the diagnostic read failed:
                // the memory scan below is the old behavior exactly.
                Ok(_) | Err(_) => {}
            }
        }
        memory_search_similar(py, snap, &query_vec, top_k)
    })
}

/// Score one persisted model table's rows against the query (DR-11 epilogue).
///
/// The finder already matched the declared dimension; re-check against the
/// rows read (cheap race-proofing — a concurrent recompute with another
/// model between the two reads must error, never score across widths).
fn table_search_similar(
    py: Python<'_>,
    store: &crate::storage::CodeGraphStore,
    snap: &ProjectedGraph,
    model_inner: &str,
    query_vec: &[f64],
    top_k: usize,
) -> PyResult<Vec<PyObject>> {
    let mv = store
        .read_model_vectors(model_inner)
        .map_err(|e| pyo3::exceptions::PyRuntimeError::new_err(format!("{e:?}")))?;
    if mv.rows.is_empty() {
        return Ok(Vec::new());
    }
    if mv.dimension != query_vec.len() {
        return Err(pyo3::exceptions::PyRuntimeError::new_err(format!(
            "embedding dimension mismatch: query is {}-dim but {} holds {}-dim vectors \
             (model switch at query time?). Recompute from clean: compute_embeddings(recompute=True).",
            query_vec.len(),
            mv.model_table,
            mv.dimension
        )));
    }
    let scored = rank_table_rows(query_vec, &mv.rows);
    Ok(materialize_scored(py, snap, scored, top_k))
}

/// Pure cosine ranking over one model table's rows (DR-11 epilogue).
/// Kept interpreter-free so lib tests can pin the ordering without
/// a Python interpreter; the FFI arms only materialize its output.
pub(crate) fn rank_table_rows(
    query_vec: &[f64],
    rows: &[(String, Vec<f32>)],
) -> Vec<(f64, String)> {
    rows.iter()
        .map(|(id, v)| {
            let v64: Vec<f64> = v.iter().map(|x| *x as f64).collect();
            (cosine_similarity(query_vec, &v64), id.clone())
        })
        .collect()
}

/// Legacy in-memory scan: the pre-epilogue `search_similar` body, kept as
/// the no-table fallback (storeless graphs, `set_embeddings_bulk` flows
/// that never persisted, honest emptiness for Python's auto-compute).
fn memory_search_similar(
    py: Python<'_>,
    snap: &ProjectedGraph,
    query_vec: &[f64],
    top_k: usize,
) -> PyResult<Vec<PyObject>> {
    {
        // DR-11 dimension gate (query side): mixed store widths or a query
        // width the store never saw used to score 0.0 everywhere — ranked
        // nonsense. Fail explicitly with the recompute remedy instead.
        let mut dims: std::collections::BTreeSet<usize> = std::collections::BTreeSet::new();
        for e in snap.functions.values() {
            if !e.embedding.vec.is_empty() {
                dims.insert(e.embedding.vec.len());
            }
        }
        for e in snap.classes.values() {
            if !e.embedding.vec.is_empty() {
                dims.insert(e.embedding.vec.len());
            }
        }
        for e in snap.modules.values() {
            if !e.embedding.vec.is_empty() {
                dims.insert(e.embedding.vec.len());
            }
        }
        for e in snap.imports.values() {
            if !e.embedding.vec.is_empty() {
                dims.insert(e.embedding.vec.len());
            }
        }
        for e in snap.constants.values() {
            if !e.embedding.vec.is_empty() {
                dims.insert(e.embedding.vec.len());
            }
        }
        for e in snap.type_aliases.values() {
            if !e.embedding.vec.is_empty() {
                dims.insert(e.embedding.vec.len());
            }
        }
        if dims.len() > 1 {
            let widths: Vec<String> = dims.iter().map(|d| d.to_string()).collect();
            return Err(pyo3::exceptions::PyRuntimeError::new_err(format!(
                "embedding dimension mismatch: store holds mixed widths {} — \
                 recompute from clean: compute_embeddings(recompute=True).",
                widths.join(", ")
            )));
        }
        if let Some(&stored) = dims.iter().next() {
            if stored != query_vec.len() {
                return Err(pyo3::exceptions::PyRuntimeError::new_err(format!(
                    "embedding dimension mismatch: query is {}-dim but the store holds \
                     {stored}-dim vectors (model switch at query time?). Recompute from clean: \
                     compute_embeddings(recompute=True).",
                    query_vec.len()
                )));
            }
        }
        let mut scored: Vec<(f64, String)> = Vec::new();

        // Scan all entity maps for non-empty embeddings
        let collect = |scored: &mut Vec<(f64, String)>, id: &str, emb: &EmbeddingVec| {
            if !emb.vec.is_empty() {
                let sim = cosine_similarity(query_vec, &emb.vec);
                scored.push((sim, id.to_string()));
            }
        };

        for (id, f) in &snap.functions {
            collect(&mut scored, id, &f.embedding);
        }
        for (id, c) in &snap.classes {
            collect(&mut scored, id, &c.embedding);
        }
        for (id, m) in &snap.modules {
            collect(&mut scored, id, &m.embedding);
        }
        for (id, i) in &snap.imports {
            collect(&mut scored, id, &i.embedding);
        }
        for (id, c) in &snap.constants {
            collect(&mut scored, id, &c.embedding);
        }
        for (id, ta) in &snap.type_aliases {
            collect(&mut scored, id, &ta.embedding);
        }

        Ok(materialize_scored(py, snap, scored, top_k))
    }
}

/// Rank, truncate and materialize scored ids (shared tail of the table
/// and memory arms). Ids missing from the snapshot are dropped: a table
/// row for a pruned entity scores but cannot display.
fn materialize_scored(
    py: Python<'_>,
    snap: &ProjectedGraph,
    scored: Vec<(f64, String)>,
    top_k: usize,
) -> Vec<PyObject> {
    let mut scored = scored;
    scored.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
    scored.truncate(top_k);
    scored
        .into_iter()
        .filter_map(|(sim, id)| {
            let dict: Option<PyObject> = snap
                .functions
                .get(&id)
                .and_then(|f| function_to_dict(py, f).ok())
                .or_else(|| {
                    snap.classes
                        .get(&id)
                        .and_then(|c| class_to_dict(py, c).ok())
                })
                .or_else(|| {
                    snap.modules
                        .get(&id)
                        .and_then(|m| module_to_dict(py, m).ok())
                })
                .or_else(|| {
                    snap.imports
                        .get(&id)
                        .and_then(|i| import_to_dict(py, i).ok())
                })
                .or_else(|| {
                    snap.constants
                        .get(&id)
                        .and_then(|c| constant_to_dict(py, c).ok())
                })
                .or_else(|| {
                    snap.type_aliases
                        .get(&id)
                        .and_then(|ta| type_alias_to_dict(py, ta).ok())
                });
            dict.inspect(|d| {
                if let Ok(dict) = d.downcast_bound::<PyDict>(py) {
                    let _ = dict.set_item("similarity", sim);
                }
            })
        })
        .collect()
}

/// Cosine similarity between two vectors.
pub(crate) fn cosine_similarity(a: &[f64], b: &[f64]) -> f64 {
    // The 0.0-on-mismatch guard is now unreachable defense-in-depth: both
    // writers (`set_embeddings_bulk`) and readers (`search_similar`)
    // enforce one dimension explicitly (DR-11).
    if a.len() != b.len() {
        return 0.0;
    }
    let dot: f64 = a.iter().zip(b.iter()).map(|(x, y)| x * y).sum();
    let norm_a: f64 = a.iter().map(|x| x * x).sum::<f64>().sqrt();
    let norm_b: f64 = b.iter().map(|x| x * x).sum::<f64>().sqrt();
    if norm_a == 0.0 || norm_b == 0.0 {
        return 0.0;
    }
    dot / (norm_a * norm_b)
}

// ── Snapshot I/O ───────────────────────────────────────────────────────────
//
// Cold start (v0.8 P1): rebuild the in-memory graph from the Macrame
// ledger instead of re-analyzing. `export_snapshot` is gone — the ledger
// itself is the snapshot; there is no separate export surface.

/// Live ids spelled the pre-plan-5.1 way (dot prefix or native backslashes).
///
/// A store holding them cannot be loaded honestly: ids are canonical
/// (forward slashes, no dot prefix) since the migration, so every id lookup
/// would miss while search and queries kept working — a half-broken graph.
/// The caller re-analyzes instead, which re-keys the store.
fn legacy_spelled_concept_ids(
    store: &crate::storage::CodeGraphStore,
) -> macrame::Result<Vec<String>> {
    Ok(store
        .live_concept_ids()?
        .into_iter()
        .filter(|id| is_legacy_spelled_id(id))
        .collect())
}

/// Whether a concept id's file head is a pre-plan-5.1 spelling.
///
/// One rule, shared with the re-index migration
/// ([`crate::retire_noncanonical_concepts`]): the head is not the canonical
/// form — dot-prefixed (`./x.py`, `.\x.py`), backslashed (`.\pkg\x.py`),
/// absolute (`D:\proj\x.py`, `/home/proj/x.py`). Name-like heads
/// (`external::len`, `Date::now`) are canonical and never flagged.
fn is_legacy_spelled_id(id: &str) -> bool {
    let head = id.split("::").next().unwrap_or("");
    !head.is_empty() && !crate::graph::module_resolution::is_canonical_file_head(head)
}

/// Cold-start a project from the Macrame ledger (v0.8 P1).
///
/// Reads the ledger snapshot (`reconstruct(now)`), parses the concept
/// JSON v2 into a `ProjectedGraph` (`graph::cold_start`), re-runs the
/// cheap resolution cascade (imports → methods → MRO → hierarchy →
/// overrides) on it, and commits the result into the process global.
/// Call indices come from `Function.resolved_calls` plus the ledger's
/// synthetic-kind edges — see `cold_start` module docs.
///
/// `root` should be the same project root passed to `analyze` (entity ids
/// are keyed by file path); it becomes `INDEXED_ROOT` for mutation policy
/// and staleness checks.
///
/// `indexed_at` is set from the store file's mtime (last ledger write),
/// not from "now".
///
/// Returns a dict: `revision` (ledger seq anchor — the Stage 0.3 cache
/// key, also surfaced in `graph_stats`), `indexed_at`, and
/// reconstruction counts.
#[pyfunction]
#[pyo3(signature = (db_path, root=None))]
fn load_snapshot(py: Python<'_>, db_path: &str, root: Option<&str>) -> PyResult<PyObject> {
    use crate::graph::cold_start::{projection_from_state, ColdStartStats};
    use crate::storage::{now_iso8601, CodeGraphStore};

    let db = db_path.to_string();
    let root_owned = root.map(|r| r.to_string());
    let (revision, stats, indexed_at): (i64, ColdStartStats, f64) =
        py.allow_threads(|| -> PyResult<(i64, ColdStartStats, f64)> {
            // Canonical timestamp: macrame's `timestamp::normalize`
            // rejects "now" — the same helper every persistence path uses.
            let store = CodeGraphStore::open(&db).map_err(|e| {
                pyo3::exceptions::PyRuntimeError::new_err(format!(
                    "failed to open Macrame store {db}: {e:?}"
                ))
            })?;
            let legacy = legacy_spelled_concept_ids(&store).map_err(|e| {
                pyo3::exceptions::PyRuntimeError::new_err(format!(
                    "failed to inspect Macrame store {db}: {e:?}"
                ))
            })?;
            if !legacy.is_empty() {
                return Err(pyo3::exceptions::PyRuntimeError::new_err(format!(
                    "store {db} predates the 0.10 canonical id format: {} live id(s) \
                     are spelled with a dot prefix or native separators (e.g. {:?}). \
                     Re-analyze to migrate it — `coderadar analyze` (cold start does \
                     this automatically), or `coderadar store-repair` to inspect it.",
                    legacy.len(),
                    legacy.first().cloned().unwrap_or_default(),
                )));
            }
            let now = now_iso8601();
            let state = store.reconstruct(&now).map_err(|e| {
                pyo3::exceptions::PyRuntimeError::new_err(format!(
                    "ledger reconstruct failed for {db}: {e:?}"
                ))
            })?;
            // §0.1(a) (DR-9): keep the store on the loaded graph. Dropping
            // it here left `store: None`, which made EVERY temporal read —
            // `_core.traverse(as_of=)` included — fail with "No persistent
            // store" on exactly the cold-start path MCP/CLI always use.
            // The analyze path already holds its store open; load matches it.
            let (mut projection, stats) =
                projection_from_state(&state).map_err(pyo3::exceptions::PyValueError::new_err)?;

            // Same cascade as `analyze_inner`, minus `resolve_all_calls`
            // (resolved_calls already restored from v2 concepts) and
            // `persist_edges` (the ledger already is the truth).
            let config = active_config();
            let graph = CodeGraph::new((*config).clone()).with_store(store);
            // §2.5: re-discover path maps at load so an edited tsconfig /
            // pyproject takes effect on the next cold start without a
            // re-analyze. `root` absent ⇒ empty maps (old behaviour).
            if let Some(r) = root {
                projection.path_maps =
                    crate::graph::path_maps::PathMaps::discover(r, &config.project, &[]);
            }
            graph.resolve_imports(&mut projection);
            graph.populate_class_methods(&mut projection);
            graph.compute_all_mro(&mut projection);
            graph.resolve_class_hierarchy(&mut projection);
            graph.resolve_overrides(&mut projection);
            graph.resolve_decorators(&mut projection);
            graph.resolve_instantiations(&mut projection);
            graph.resolve_references(&mut projection);
            graph.commit_projection(projection);

            // `commit_projection` stamped "now"; the honest value is the
            // last write to the store.
            let indexed_at = std::fs::metadata(&db)
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs_f64())
                .unwrap_or(0.0);
            *graph.indexed_at.write() = indexed_at;

            let revision = state.seq_anchor;
            *LEDGER_REVISION.write() = Some(revision);
            // §1.9: a loaded generation has no blob activity backing it yet.
            crate::storage::reset_blob_stats();
            // H-12: nor any edge write of its own to have failed.
            crate::storage::reset_edge_persist_error();
            *GLOBAL_GRAPH.write() = Some(graph);
            // F14: canonicalized absolute, exactly like analyze_inner — a
            // relative root here made every later strip_prefix fail and
            // every update fall back to unrooted spelling.
            if let Some(r) = root_owned {
                *INDEXED_ROOT.write() =
                    Some(std::fs::canonicalize(&r).unwrap_or_else(|_| std::path::PathBuf::from(r)));
            }
            Ok((revision, stats, indexed_at))
        })?;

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

/// Inspect a Macrame store for load-blocking rows and retire what's safely
/// retireable (F6: backs `coderadar store-repair`).
///
/// Reports live v1 leftovers (retired by this call), live unreadable rows
/// (reported only — the content is corrupt, not merely old), and edges
/// closed by the retirement. Never deletes: `--delete` on the CLI drops a
/// store that repair cannot save.
#[pyfunction]
fn store_repair(py: Python<'_>, db_path: &str) -> PyResult<PyObject> {
    use crate::storage::{classify_v2_concept, CodeGraphStore, V2ConceptClass};
    let db = db_path.to_string();
    let outcome = py.allow_threads(
        move || -> std::result::Result<(usize, usize, usize, usize, usize), String> {
            let store = CodeGraphStore::open(&db).map_err(|e| format!("{e:?}"))?;
            let live = store
                .live_concept_contents()
                .map_err(|e| format!("{e:?}"))?;
            let mut v1 = 0usize;
            let mut unreadable = 0usize;
            for (_, content) in &live {
                match classify_v2_concept(content) {
                    V2ConceptClass::V1Leftover => v1 += 1,
                    V2ConceptClass::Unreadable => unreadable += 1,
                    _ => {}
                }
            }
            let (retired, edges) = store.retire_v1_leftovers().map_err(|e| format!("{e:?}"))?;
            let legacy_ids = legacy_spelled_concept_ids(&store)
                .map_err(|e| format!("{e:?}"))?
                .len();
            Ok((v1, unreadable, retired, edges, legacy_ids))
        },
    );
    let (v1_live, unreadable_live, v1_retired, edges_retired, legacy_live) =
        outcome.map_err(|e| {
            pyo3::exceptions::PyRuntimeError::new_err(format!(
                "store repair failed for {db_path}: {e}"
            ))
        })?;
    let dict = PyDict::new(py);
    dict.set_item("v1_found", v1_live)?;
    dict.set_item("v1_retired", v1_retired)?;
    dict.set_item("edges_retired", edges_retired)?;
    dict.set_item("unreadable_live", unreadable_live)?;
    dict.set_item("legacy_ids", legacy_live)?;
    Ok(dict.into())
}

// File watcher bindings live in ffi/watcher.rs (DR-28 split).

// Synthetic registration bindings live in ffi/synthetic.rs (DR-28 split).

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ffi_convert::unresolved_ref_kind;
    use crate::graph::ProjectConfig;
    use crate::types::{
        ByteSpan, FunctionKind, FunctionMetrics, Parameter, ParseQuality, SourceType,
    };

    #[test]
    fn validate_edge_kinds_rejects_unknowns() {
        // R2-9: pure validation matrix (no interpreter needed).
        assert!(validate_edge_kinds(&[]).is_ok());
        assert!(validate_edge_kinds(&["calls".to_string()]).is_ok());
        let err = validate_edge_kinds(&["bogus_edge_kind".to_string()])
            .expect_err("unknown kind must fail");
        assert!(err.contains("bogus_edge_kind"), "names the kind: {err}");
        assert!(err.contains("calls"), "lists supported kinds: {err}");
    }

    /// Plan 5.1: only the two spellings the old canonical form minted count
    /// as migration candidates — a name-like head or an outside-root path is
    /// odd, not legacy, and must not trigger a re-analyze.
    #[test]
    fn legacy_spelled_ids_are_the_noncanonical_heads() {
        assert!(is_legacy_spelled_id(r".\pkg\x.py::f"));
        assert!(is_legacy_spelled_id("./pkg/x.py::f"));
        assert!(is_legacy_spelled_id(r".\x.py::module"));
        assert!(!is_legacy_spelled_id("pkg/x.py::f"));
        assert!(!is_legacy_spelled_id("external::len"));
        assert!(!is_legacy_spelled_id("Date::now"));
        assert!(!is_legacy_spelled_id("main"));
        assert!(is_legacy_spelled_id(r"D:\outside\x.py::f"));
        assert!(is_legacy_spelled_id("/outside/x.py::f"));
    }

    #[test]
    fn canonical_lookup_id_matrix() {
        // R2-16: file-backed heads converge to canonical form; names and
        // pseudo-targets pass through untouched (no global-root dependence
        // in the passthrough legs, so these hold under parallel tests).
        assert_eq!(
            canonical_lookup_id("external::combine"),
            "external::combine"
        );
        assert_eq!(canonical_lookup_id("external::len"), "external::len");
        assert_eq!(canonical_lookup_id("Date::now"), "Date::now");
        assert_eq!(canonical_lookup_id("main"), "main");
        assert_eq!(canonical_lookup_id("main.py::main"), "main.py::main");
        // Legacy spellings from stores written before the plan-5.1 migration
        // still resolve to the canonical id.
        assert_eq!(canonical_lookup_id(".\\main.py::main"), "main.py::main");
        assert_eq!(canonical_lookup_id("./main.py::main"), "main.py::main");
    }

    #[test]
    fn unresolved_ref_kind_classifies_non_concept_targets() {
        // R2-1: the presentation fallback must agree with the resolver's
        // own classification -- builtins stay builtins, everything else
        // outside the project is external, resolver-invented shapes are
        // unresolved. Pure function, no interpreter needed.
        assert_eq!(unresolved_ref_kind("external::len"), "builtin");
        assert_eq!(unresolved_ref_kind("external::isinstance"), "builtin");
        assert_eq!(unresolved_ref_kind("external::combine"), "external");
        assert_eq!(unresolved_ref_kind("external::requests.get"), "external");
        assert_eq!(unresolved_ref_kind("Date::now"), "unresolved");
        assert_eq!(unresolved_ref_kind("C::run"), "unresolved");
    }

    #[test]
    fn default_excludes_skip_build_dirs() {
        // CODERADAR_BUGS_QUIRKS.md closing note: a project whose build output
        // was not gitignored indexed 34 files where 13 were real. The walk
        // must skip target/, node_modules/ and dist/ without being told.
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("target/debug")).unwrap();
        std::fs::create_dir_all(dir.path().join("node_modules/left-pad")).unwrap();
        std::fs::create_dir_all(dir.path().join("src")).unwrap();
        std::fs::write(dir.path().join("src/a.py"), "def f():\n    pass\n").unwrap();
        std::fs::write(dir.path().join("target/gen.rs"), "x = 1;\n").unwrap();
        std::fs::write(
            dir.path().join("node_modules/p.js"),
            "module.exports = 1;\n",
        )
        .unwrap();

        let proj = ProjectConfig::default();
        let seen: Vec<String> = project_walk(dir.path().to_str().unwrap(), &proj, &[])
            .filter_map(Result::ok)
            .filter(|e| e.file_type().map(|t| t.is_file()).unwrap_or(false))
            .map(|e| e.path().to_string_lossy().to_string())
            .collect();

        assert!(
            seen.iter().any(|p| p.ends_with("a.py")),
            "source must be walked: {:?}",
            seen
        );
        assert!(
            !seen.iter().any(|p| p.contains("gen.rs")),
            "target/ must be excluded by default: {:?}",
            seen
        );
        assert!(
            !seen.iter().any(|p| p.contains("p.js")),
            "node_modules/ must be excluded by default: {:?}",
            seen
        );
    }

    #[test]
    fn user_exclude_patterns_still_apply_on_top() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("vendor")).unwrap();
        std::fs::create_dir_all(dir.path().join("src")).unwrap();
        std::fs::write(dir.path().join("src/a.py"), "def f():\n    pass\n").unwrap();
        std::fs::write(dir.path().join("vendor/v.py"), "x = 1\n").unwrap();

        let proj = ProjectConfig {
            exclude: vec!["vendor/".to_string()],
            ..ProjectConfig::default()
        };
        let seen: Vec<String> = project_walk(dir.path().to_str().unwrap(), &proj, &[])
            .filter_map(Result::ok)
            .filter(|e| e.file_type().map(|t| t.is_file()).unwrap_or(false))
            .map(|e| e.path().to_string_lossy().to_string())
            .collect();

        assert!(seen.iter().any(|p| p.ends_with("a.py")));
        assert!(!seen.iter().any(|p| p.contains("v.py")), "{:?}", seen);
    }

    #[test]
    fn oneshot_extra_excludes_narrow_the_walk_item7() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("src")).unwrap();
        std::fs::create_dir_all(dir.path().join("scratch")).unwrap();
        std::fs::write(dir.path().join("src/a.py"), "def f():\n    pass\n").unwrap();
        std::fs::write(dir.path().join("scratch/b.py"), "x = 1\n").unwrap();

        let proj = ProjectConfig::default();
        let extra = vec!["scratch/".to_string()];
        let seen: Vec<String> = project_walk(dir.path().to_str().unwrap(), &proj, &extra)
            .filter_map(Result::ok)
            .filter(|e| e.file_type().map(|t| t.is_file()).unwrap_or(false))
            .map(|e| e.path().to_string_lossy().to_string())
            .collect();
        assert!(seen.iter().any(|p| p.ends_with("a.py")), "{:?}", seen);
        assert!(!seen.iter().any(|p| p.contains("b.py")), "{:?}", seen);
    }

    #[test]
    fn path_excluded_matches_files_and_dir_ancestors_item7() {
        let mut builder = ignore::gitignore::GitignoreBuilder::new(".");
        builder.add_line(None, ".venv/").unwrap();
        builder.add_line(None, "*.lock").unwrap();
        builder.add_line(None, "src/").unwrap();
        let matcher = builder.build().unwrap();
        // Files inherit their directory's exclusion.
        assert!(path_excluded(
            &matcher,
            std::path::Path::new(".venv/lib/x.py"),
            false
        ));
        assert!(path_excluded(&matcher, std::path::Path::new(".venv"), true));
        // …but a FILE that merely shares the name is not a directory.
        assert!(!path_excluded(
            &matcher,
            std::path::Path::new(".venv"),
            false
        ));
        assert!(path_excluded(
            &matcher,
            std::path::Path::new("poetry.lock"),
            false
        ));
        // Bare `name/` floats to any depth — the same semantics the walk's
        // Override matcher has (deliberately NOT the F2 allow-side
        // anchoring: allows fail closed, excludes fail toward exclusion).
        assert!(path_excluded(
            &matcher,
            std::path::Path::new("src/a.py"),
            false
        ));
        assert!(path_excluded(
            &matcher,
            std::path::Path::new("lib/src/a.py"),
            false
        ));
        assert!(!path_excluded(
            &matcher,
            std::path::Path::new("py_agent/b.py"),
            false
        ));
        // Interior-slash patterns anchor to the root.
        let mut b2 = ignore::gitignore::GitignoreBuilder::new(".");
        b2.add_line(None, "tests/cr_edit_tests/").unwrap();
        let m2 = b2.build().unwrap();
        assert!(path_excluded(
            &m2,
            std::path::Path::new("tests/cr_edit_tests/d.py"),
            false
        ));
        assert!(!path_excluded(
            &m2,
            std::path::Path::new("lib/tests/cr_edit_tests/d.py"),
            false
        ));
    }

    // ── P2-1: multi-token search scoring ─────────────────────────────────

    #[test]
    fn search_tokens_splits_dedupes_and_strips_punctuation() {
        assert_eq!(search_tokens(""), Vec::<String>::new());
        assert_eq!(search_tokens("   "), Vec::<String>::new());
        assert_eq!(
            search_tokens("SyncNode exchange_with"),
            vec!["syncnode".to_string(), "exchange_with".to_string()]
        );
        // Punctuation is stripped from token edges; inner dots survive.
        assert_eq!(
            search_tokens("(t), f()"),
            vec!["t".to_string(), "f".to_string()]
        );
        assert_eq!(
            search_tokens("Date.now() Date.now"),
            vec!["date.now".to_string()]
        );
        // Duplicates collapse, first order wins.
        assert_eq!(
            search_tokens("a b a"),
            vec!["a".to_string(), "b".to_string()]
        );
        // Case folds.
        assert_eq!(search_tokens("ABC abc"), vec!["abc".to_string()]);
    }

    #[test]
    fn token_entity_score_tiers_and_additive_low_tiers() {
        let tok = |t: &str| vec![t.to_string()];
        // Name tiers: exact > prefix > contains > miss.
        assert_eq!(
            token_entity_score("parser", None, None, &tok("parser")),
            100
        );
        assert_eq!(token_entity_score("parser", None, None, &tok("pars")), 50);
        assert_eq!(
            token_entity_score("my_parser_x", None, None, &tok("parser")),
            25
        );
        assert_eq!(token_entity_score("other", None, None, &tok("parser")), 0);

        // Signature and docstring tiers are additive (3-char gate).
        assert_eq!(
            token_entity_score("f", Some("store: &Store, x: i32"), None, &tok("store")),
            10
        );
        assert_eq!(
            token_entity_score(
                "f",
                Some("a: b"),
                Some("writes to the ledger"),
                &tok("ledger")
            ),
            5
        );
        assert_eq!(
            token_entity_score(
                "f",
                Some("ledger: &Ledger"),
                Some("the ledger"),
                &tok("ledger")
            ),
            15
        );
        // Short tokens skip the low tiers (a 1-char token would light up
        // every docstring).
        assert_eq!(
            token_entity_score("f", Some("ab"), Some("ab"), &tok("ab")),
            0
        );

        // A name hit is never demoted by the additive tiers.
        assert!(token_entity_score("ledger", Some("ledger"), Some("ledger"), &tok("ledger")) > 100);

        // The enumeration contract: an empty query scores every entity 1
        // (see the doc comment — the visualizers enumerate on it).
        assert_eq!(token_entity_score("anything", None, None, &[]), 1);
    }

    #[test]
    fn function_signature_text_joins_params_and_return() {
        let mut f = Function {
            id: "f".into(),
            name: "f".into(),
            parent_module: "m".into(),
            parent_class: None,
            parameters: vec![
                Parameter {
                    name: "store".into(),
                    annotation: Some("&Store".into()),
                    default_value: None,
                    is_varargs: false,
                    is_kwargs: false,
                    is_positional_only: false,
                    is_keyword_only: false,
                },
                Parameter {
                    name: "x".into(),
                    annotation: None,
                    default_value: None,
                    is_varargs: false,
                    is_kwargs: false,
                    is_positional_only: false,
                    is_keyword_only: false,
                },
            ],
            return_type: Some("String".into()),
            calls: vec![],
            resolved_calls: vec![],
            decorators: vec![],
            setter_of: None,
            bindings: Vec::new(),
            refs: Vec::new(),
            resolved_refs: Vec::new(),
            resolved_decorators: vec![],
            line: 1,
            exit_line: 2,
            docstring: None,
            kind: FunctionKind::Free,
            is_async: false,
            is_generator: false,
            source: SourceType::Impl,
            signature_hash: 0,
            body_hash: 0,
            metrics: FunctionMetrics::default(),
            is_type_checking_only: false,
            parse_quality: ParseQuality::Clean,
            content_hash: 0,
            span: ByteSpan { start: 0, end: 0 },
            name_span: ByteSpan { start: 0, end: 0 },
            params_span: ByteSpan { start: 0, end: 0 },
            body_span: ByteSpan { start: 0, end: 0 },
            decorators_span: None,
            embedding: EmbeddingVec::default(),
        };
        assert_eq!(
            function_signature_text(&f).as_deref(),
            Some("store: &Store, x, String")
        );
        f.parameters.clear();
        f.return_type = None;
        assert_eq!(function_signature_text(&f), None);
    }
}

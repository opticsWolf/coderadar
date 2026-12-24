// CodeRadar v3.6 — Rust Core Library
// PyO3 bindings live in `python.rs` behind the `python` feature; this
// module keeps the pure engine surface (walk, analyze, search helpers) so
// non-Python builds link no pyo3.

pub mod agent;
pub mod annotations;
pub mod api;
pub mod cache;
pub mod clones;
pub mod coldstart;
pub mod config_activation;
pub(crate) mod convert_pure;
pub mod engine;
pub mod extract;
#[cfg(feature = "python")]
mod ffi_config;
#[cfg(feature = "python")]
mod ffi_convert;
#[cfg(feature = "python")]
mod ffi_git;
#[cfg(feature = "python")]
mod ffi_synthetic;
#[cfg(all(feature = "python", feature = "watcher"))]
mod ffi_watcher;
pub mod frameworks;
pub mod fs;
pub mod git_graph;
pub mod git_history;
pub mod graph;
mod http_embed;
pub mod lexical;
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
pub mod vector_store;
pub mod workflow;

#[cfg(feature = "python")]
mod python;
#[cfg(feature = "python")]
pub use python::*;

use std::sync::Arc;

use parking_lot::RwLock;
#[cfg(any(feature = "python", test))]
use std::path::PathBuf;

use crate::graph::CodeGraph;
use crate::graph::ImportGraph;
use crate::types::{Function, ProjectedGraph};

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

thread_local! {
    /// Configuration in force for the current [`with_scoped_config`] call.
    static SCOPED_CONFIG: std::cell::RefCell<Option<Arc<graph::GraphConfig>>> =
        const { std::cell::RefCell::new(None) };
}

/// The configuration for the current call: the scoped one inside
/// [`with_scoped_config`], otherwise the process-wide active one.
pub(crate) fn active_config() -> Arc<graph::GraphConfig> {
    if let Some(config) = SCOPED_CONFIG.with(|slot| slot.borrow().clone()) {
        return config;
    }
    ACTIVE_CONFIG.read().clone()
}

/// Run `operation` with `config` in force on this thread.
///
/// Project handles use this so one project's settings never decide what
/// happens in another. The previous scope comes back on return and on unwind.
/// The scope is per thread: `operation` must read its configuration on the
/// calling thread, not on threads it spawns.
pub(crate) fn with_scoped_config<T>(
    config: Arc<graph::GraphConfig>,
    operation: impl FnOnce() -> T,
) -> T {
    struct Restore(Option<Arc<graph::GraphConfig>>);
    impl Drop for Restore {
        fn drop(&mut self) {
            let previous = self.0.take();
            SCOPED_CONFIG.with(|slot| *slot.borrow_mut() = previous);
        }
    }
    let _restore = Restore(SCOPED_CONFIG.with(|slot| slot.borrow_mut().replace(config)));
    operation()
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
#[cfg(any(feature = "python", test))]
static DISK_ATTEMPT_LOCKS: std::sync::LazyLock<
    dashmap::DashMap<PathBuf, Arc<parking_lot::Mutex<()>>>,
> = std::sync::LazyLock::new(dashmap::DashMap::new);

#[cfg(any(feature = "python", test))]
pub(crate) fn disk_attempt_lock_for(root: PathBuf) -> Arc<parking_lot::Mutex<()>> {
    DISK_ATTEMPT_LOCKS
        .entry(root)
        .or_insert_with(|| Arc::new(parking_lot::Mutex::new(())))
        .clone()
}

// Entity → dict converters live in ffi/convert.rs (DR-28 split).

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

// ── analyze() ──────────────────────────────────────────────────────────────

/// What `analyze_inner` has to say once it is done.
pub(crate) struct AnalyzeOutcome {
    pub(crate) files_indexed: usize,
    pub(crate) total_entities: usize,
    pub(crate) failures: Vec<String>,
    pub(crate) panicked_workers: usize,
    pub(crate) blobs_stored: u64,
    pub(crate) blobs_skipped_oversize: u64,
    pub(crate) blobs_skipped_excluded: u64,
    pub(crate) blobs_bytes: u64,
}

pub(crate) fn analyze_inner(
    root: &str,
    create_store: bool,
    extra_excludes: &[String],
) -> Result<AnalyzeOutcome, String> {
    // §1.9: cumulative blob counters describe the generation this analyze
    // produces — reset here, incremented by every write-through put.
    crate::storage::reset_blob_stats();
    // H-12: likewise, an edge-persist failure describes THIS generation and
    // must not be inherited from the last one.
    crate::storage::reset_edge_persist_error();
    let config = active_config();
    let fingerprint = crate::cache::config_fingerprint();
    // F14: the write-time canonical form strips THIS root — it must be
    // visible before the walk mints the first id, not after the flush.
    // (Previously set at the end; every FileTask fell back to unrooted
    // spelling and update/remove could never match analyze's ids.)
    *INDEXED_ROOT.write() = std::fs::canonicalize(root)
        .ok()
        .or_else(|| Some(std::path::PathBuf::from(root)));
    let (graph, mut outcome) =
        analyze_graph(root, create_store, extra_excludes, &config, fingerprint)?;
    let blob_totals = crate::storage::blob_stats_snapshot();
    outcome.blobs_stored = blob_totals.stored;
    outcome.blobs_skipped_oversize = blob_totals.skipped_oversize;
    outcome.blobs_skipped_excluded = blob_totals.skipped_excluded;
    outcome.blobs_bytes = blob_totals.bytes;
    let mut guard = GLOBAL_GRAPH.write();
    *guard = Some(graph);
    Ok(outcome)
}

/// Analyze a project against an explicit configuration and cache fingerprint
/// without touching process-global graph/config state.
pub(crate) fn analyze_graph(
    root: &str,
    create_store: bool,
    extra_excludes: &[String],
    config: &graph::GraphConfig,
    fingerprint: [u8; 32],
) -> Result<(CodeGraph, AnalyzeOutcome), String> {
    analyze_graph_with_options(
        root,
        create_store,
        extra_excludes,
        config,
        fingerprint,
        true,
    )
}

/// Like [`analyze_graph`], with an explicit choice whether to reuse the
/// disposable per-file extraction cache. `reuse_cache = false` re-extracts
/// every file and rewrites the cache with the freshly parsed fragments.
pub(crate) fn analyze_graph_with_options(
    root: &str,
    create_store: bool,
    extra_excludes: &[String],
    config: &graph::GraphConfig,
    fingerprint: [u8; 32],
    reuse_cache: bool,
) -> Result<(CodeGraph, AnalyzeOutcome), String> {
    use crate::types::Language;
    use std::fs;

    let graph_root = std::fs::canonicalize(root)
        .map(crate::fs::strip_verbatim_prefix)
        .unwrap_or_else(|_| crate::fs::strip_verbatim_prefix(std::path::PathBuf::from(root)));
    let graph = CodeGraph::new_with_root(config.clone(), graph_root.clone());

    // Phase 3: no persistent database is opened or created. Live analysis
    // writes only the in-memory ProjectedGraph and the disposable cache.
    let _ = create_store;

    let root_path = std::path::Path::new(root);
    let mut total_entities = 0usize;
    let mut files_indexed = 0usize;
    // Files that would not extract, and workers that died taking a whole
    // bucket of files with them. Both were `Err(_) => {}`, so an arbitrary
    // slice of the project could be missing from the index while analyze
    // reported plain success.
    let mut failures: Vec<String> = Vec::new();
    let mut panicked_workers: usize = 0;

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
    let loaded_payload = if cache_allowed {
        crate::cache::load_with_fingerprint(root_path, fingerprint).unwrap_or_default()
    } else {
        crate::cache::CachePayload::default()
    };
    let mut cache_payload = if reuse_cache {
        loaded_payload
    } else {
        // Full analyze bypasses per-file fragments while keeping synthetic
        // framework routes/edges (they are not extraction cache entries).
        crate::cache::CachePayload {
            files: std::collections::BTreeMap::new(),
            routes: loaded_payload.routes,
            synthetic_edges: loaded_payload.synthetic_edges,
        }
    };
    let mut cache_changed = !reuse_cache;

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
                                let canon =
                                    crate::graph::module_resolution::canonical_file_form_with_root(
                                        &path.to_string_lossy(),
                                        &graph_root,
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
                                        crate::graph::module_resolution::canonical_file_form_with_root(
                                            &path.to_string_lossy(),
                                            &graph_root,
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
                                    failures.push(format!("{}: {e}", path.display()));
                                }
                            }
                        }
                    }
                }
                Err(e) => {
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
                ProjectedGraph,    // local fragment
                Vec<()>,           // legacy concepts slot (empty)
                Option<CacheMeta>, // cache metadata for writes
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
                                Ok(units) => {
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
                                    results.push((fragment, Vec::new(), task.cache_meta.clone()));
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
                        let _ = concepts;
                        total_entities += entity_count;
                        files_indexed += 1;
                    }
                }
                graph.commit_projection(proj);
            }
            if cache_allowed && cache_changed {
                let _ =
                    crate::cache::write_with_fingerprint(root_path, &cache_payload, fingerprint);
            }
        } // if !tasks.is_empty()
    }

    // Compute MRO and run the resolution cascade on all calls. Live writes
    // now only mutate the in-memory projection; the cache was written above.
    {
        let mut projection = (*graph.snapshot()).clone();
        crate::graph::rebuild_module_path_index(&mut projection);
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
        graph.commit_projection(projection);
    }

    Ok((
        graph,
        AnalyzeOutcome {
            files_indexed,
            total_entities,
            failures,
            panicked_workers,
            blobs_stored: 0,
            blobs_skipped_oversize: 0,
            blobs_skipped_excluded: 0,
            blobs_bytes: 0,
        },
    ))
}

// ── Mutation planning ──────────────────────────────────────────────────────

/// Canonicalize an entity id's file head at the mutation boundary (F14):
/// agents hold ids in whatever spelling they were minted under (absolute,
/// walk-form, update-form) while the projection is canonical. The `::`-tail
/// (qualified name) never contains a path, so the head is everything
/// before the first `::`. Ids without `::` pass through untouched.
pub(crate) fn canonical_entity_id(entity_id: &str) -> String {
    let root = crate::indexed_root();
    canonical_entity_id_with_root(entity_id, &root)
}

/// Canonicalize an entity id's file head against an explicit project root.
pub(crate) fn canonical_entity_id_with_root(entity_id: &str, root: &std::path::Path) -> String {
    match entity_id.split_once("::") {
        Some((head, tail)) => format!(
            "{}::{}",
            crate::graph::module_resolution::canonical_file_form_with_root(head, root),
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
    if crate::convert_pure::entity_exists(projection, &candidate) {
        return Some(candidate);
    }
    // `pkg.mod.Outer.Inner` — the class segment may itself be dotted, so try
    // dropping leading segments of the symbol before giving up.
    let mut parts: Vec<&str> = symbol.split('.').collect();
    while parts.len() > 1 {
        parts.remove(0);
        let candidate = format!("{file_head}::{}", parts.join("."));
        if crate::convert_pure::entity_exists(projection, &candidate) {
            return Some(candidate);
        }
    }
    None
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

/// Whether a concept id's file head is a pre-plan-5.1 spelling.
///
/// One rule, shared with the re-index migration
/// ([`crate::retire_noncanonical_concepts`]): the head is not the canonical
/// form — dot-prefixed (`./x.py`, `.\x.py`), backslashed (`.\pkg\x.py`),
/// absolute (`D:\proj\x.py`, `/home/proj/x.py`). Name-like heads
/// (`external::len`, `Date::now`) are canonical and never flagged.
#[cfg(test)]
fn is_legacy_spelled_id(id: &str) -> bool {
    let head = id.split("::").next().unwrap_or("");
    !head.is_empty() && !crate::graph::module_resolution::is_canonical_file_head(head)
}

// File watcher bindings live in ffi/watcher.rs (DR-28 split).

// Synthetic registration bindings live in ffi/synthetic.rs (DR-28 split).

#[cfg(test)]
mod tests {
    use super::*;
    use crate::convert_pure::unresolved_ref_kind;
    use crate::graph::ProjectConfig;
    use crate::types::{
        ByteSpan, EmbeddingVec, FunctionKind, FunctionMetrics, Parameter, ParseQuality, SourceType,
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
            trait_impl: None,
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

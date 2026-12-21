// CodeRadar v3.6 — CodeGraph Container (§3.4, §9.1)
// In-memory projected graph with a disposable extraction cache.
// Live writes mutate the projection; Git history reads rebuild projections
// from Git + `.coderadar/cache/graph.bin` (OKFgraph migration Phase 3).

use std::collections::HashMap;
use std::sync::Arc;

use parking_lot::RwLock;

use crate::resolve::cache::ResolutionCache;
use crate::types::*;

/// Temporal read metadata returned alongside a historical projection. Git
/// history reads fill these fields; the Macrame ledger that first produced
/// this shape is gone.
#[derive(Debug, Clone)]
pub struct ResolvedRead {
    pub fold_ts: String,
    pub basis: &'static str,
    pub sha: Option<String>,
    pub horizon: Option<String>,
    pub dirty_at_commit: Vec<String>,
    pub address: bool,
    pub parent_drift: usize,
    pub fold_branch: String,
}

pub mod cfg;
pub mod config;
pub use config::*;

pub mod deadcode;

pub mod import_graph;

pub use import_graph::{ImportGraph, ImportNode};

pub mod call_graph;
pub mod centrality;
pub mod cycles;
pub mod rta_lite;

pub use call_graph::{CallEdge, CallGraph, CallNode};

pub mod module_resolution;
pub mod path_maps;

// Re-exported for crate-internal callers (and the test module); production
// code imports directly from `module_resolution`, so this is only used under
// cfg(test).
#[allow(unused_imports)]
pub(crate) use module_resolution::{find_module_by_dotted_name, rebuild_module_path_index};

pub mod mro;

pub mod inheritance;

pub mod traversal;

pub mod receiver_types;
pub mod resolve_calls;

pub mod persistence;

pub mod embeddings;

pub mod indexing;

pub mod projection_ops;

pub mod update_diff;

pub mod cold_start;

// ── CodeGraph (§3.4, §9.1) — v3.6 Hybrid Architecture ──────────────────────

pub struct CodeGraph {
    /// The current projected graph, behind an RwLock.
    /// Reads clone the Arc (one atomic increment); writes build a new
    /// ProjectedGraph and swap the Arc.
    pub projection: RwLock<Arc<ProjectedGraph>>,

    // Graph structures (separate locks — not part of projection)
    pub import_graph: RwLock<ImportGraph>,
    pub call_graph: RwLock<CallGraph>,

    // Resolution cache
    pub resolution_cache: RwLock<ResolutionCache>,

    // Configuration (immutable after construction)
    pub config: GraphConfig,
    /// Canonical project root this graph belongs to. Path normalization and
    /// disposable cache writes use it instead of the process-global root.
    pub root: std::path::PathBuf,
    /// Fingerprint of the graph's effective configuration for cache headers.
    pub config_fingerprint: [u8; 32],

    /// Unix seconds of the last committed projection. See `commit_projection`.
    pub indexed_at: RwLock<f64>,

    /// Number of projections committed since this graph object was created.
    /// Process-local and monotonic — a cheap "did anything change between
    /// these two points" token for `UpdateReport.epoch_before/after`.
    epoch: std::sync::atomic::AtomicU64,

    /// In-memory lexical (BM25) index for the current projection snapshot.
    /// Rebuilt lazily on the first search after a projection commit; never
    /// persisted (Phase 3 replaces the FTS5 ledger table).
    lexical_cache: parking_lot::Mutex<Option<(u64, Arc<crate::lexical::LexicalIndex>)>>,
}

impl CodeGraph {
    pub fn new(config: GraphConfig) -> Self {
        let root = crate::indexed_root();
        Self::new_with_root(config, root)
    }

    /// Construct a graph bound to an explicit project root instead of the
    /// process-global indexed root.
    pub fn new_with_root(config: GraphConfig, root: std::path::PathBuf) -> Self {
        let root = crate::fs::strip_verbatim_prefix(root);
        let config_json = crate::config_activation::json_for_config(&config);
        let config_fingerprint = crate::cache::config_fingerprint_for(&config_json);
        let projection = ProjectedGraph {
            modules: HashMap::new(),
            classes: HashMap::new(),
            functions: HashMap::new(),
            imports: HashMap::new(),
            constants: HashMap::new(),
            type_aliases: HashMap::new(),
            routes: HashMap::new(),
            file_to_modules: HashMap::new(),
            module_by_dotted_name: HashMap::new(),
            module_path_index: HashMap::new(),
            importers: HashMap::new(),
            imports_by_importer: HashMap::new(),
            callers_by_callee: HashMap::new(),
            callees_by_caller: HashMap::new(),
            call_evidence: HashMap::new(),
            call_confidence: HashMap::new(),
            subclasses: HashMap::new(),
            implementers: HashMap::new(),
            instantiated_by: HashMap::new(),
            referenced_by: HashMap::new(),
            path_maps: crate::graph::path_maps::PathMaps::default(),
            decorated_by: HashMap::new(),
            overridden_by: HashMap::new(),
            overrides_base: HashMap::new(),
            ambiguous_bases: Vec::new(),
            synthetic_edges: Default::default(),
        };

        Self {
            projection: RwLock::new(Arc::new(projection)),
            import_graph: RwLock::new(ImportGraph::new()),
            call_graph: RwLock::new(CallGraph::new()),
            resolution_cache: RwLock::new(ResolutionCache::new()),
            config,
            root,
            config_fingerprint,
            indexed_at: RwLock::new(0.0),
            epoch: std::sync::atomic::AtomicU64::new(0),
            lexical_cache: parking_lot::Mutex::new(None),
        }
    }

    /// The lexical index for the current projection, rebuilt only after a
    /// projection commit (lazy; no work at analyze/update time when nothing
    /// searches).
    pub fn lexical_index(&self) -> Arc<crate::lexical::LexicalIndex> {
        let epoch = self.epoch();
        if let Some((cached, index)) = self.lexical_cache.lock().as_ref() {
            if *cached == epoch {
                return Arc::clone(index);
            }
        }
        let snapshot = self.snapshot();
        let index = Arc::new(crate::lexical::LexicalIndex::build(&snapshot));
        *self.lexical_cache.lock() = Some((epoch, Arc::clone(&index)));
        index
    }

    /// Take an O(1) read snapshot — one Arc clone, one atomic increment on RwLock read.
    pub fn snapshot(&self) -> Arc<ProjectedGraph> {
        self.projection.read().clone()
    }

    /// Atomically swap the projection with a new version (caller holds write lock).
    pub fn commit_projection(&self, new_projection: ProjectedGraph) {
        *self.projection.write() = Arc::new(new_projection);
        self.epoch
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        // Unix seconds of the last commit. `graph_stats()` hands this to the
        // MCP layer, whose staleness banner compares it against file mtimes;
        // it used to read a key named "epoch" that nothing ever set, so every
        // banner in the server was unreachable.
        *self.indexed_at.write() = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs_f64())
            .unwrap_or(0.0);
    }

    /// Count of projections committed by this process (see the `epoch` field).
    pub fn epoch(&self) -> u64 {
        self.epoch.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Unix seconds of the last `commit_projection`, or 0.0 before the first.
    pub fn indexed_at(&self) -> f64 {
        *self.indexed_at.read()
    }

    // ── Entity access helpers ──────────────────────────────────────────

    /// Look up a function by entity ID in the current snapshot.
    pub fn get_function(&self, id: &str) -> Option<Arc<Function>> {
        self.snapshot().functions.get(id).cloned()
    }

    /// Look up a class by entity ID.
    pub fn get_class(&self, id: &str) -> Option<Arc<Class>> {
        self.snapshot().classes.get(id).cloned()
    }

    /// Look up a module by entity ID.
    pub fn get_module(&self, id: &str) -> Option<Arc<Module>> {
        self.snapshot().modules.get(id).cloned()
    }

    /// List callers of a function from the reverse index.
    pub fn callers_of(&self, id: &str) -> Vec<EntityId> {
        self.snapshot()
            .callers_by_callee
            .get(id)
            .map(|s| s.iter().cloned().collect())
            .unwrap_or_default()
    }

    /// List callees from the reverse index.
    pub fn callees_of(&self, id: &str) -> Vec<EntityId> {
        self.snapshot()
            .callees_by_caller
            .get(id)
            .map(|s| s.iter().cloned().collect())
            .unwrap_or_default()
    }
}

// ── Tests ──────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests;

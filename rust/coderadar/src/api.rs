//! Typed Rust library API for CodeRadar.
//!
//! `Project::open(root, config)` opens a project; every shared operation is a
//! method on `Project`. Every parameter and row type derives `Serialize` and
//! `Deserialize`, so an RPC layer can put these types straight on the wire.
//! Rows wrap the exact JSON values the CLI, MCP and Python front ends produce
//! (preserving key order and `schema_version`).
//!
//! Reads run concurrently. Mutations and reindexes take a per-project lock
//! keyed by the project's canonical root, serializing writes to one project
//! without blocking concurrent reads.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, RwLock};

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// One API result row (or report object), carrying the JSON shape emitted by
/// the existing front ends. Serializes transparently as that JSON value.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Row(pub Value);

impl Row {
    /// Wrap a JSON value.
    pub fn new(value: Value) -> Self {
        Row(value)
    }

    /// Borrow the underlying JSON value.
    pub fn value(&self) -> &Value {
        &self.0
    }

    /// Consume the row, returning its JSON value.
    pub fn into_value(self) -> Value {
        self.0
    }
}

impl std::ops::Deref for Row {
    type Target = Value;

    fn deref(&self) -> &Value {
        &self.0
    }
}

impl From<Value> for Row {
    fn from(value: Value) -> Self {
        Row(value)
    }
}

impl From<Row> for Value {
    fn from(row: Row) -> Value {
        row.0
    }
}

fn row(value: Value) -> Row {
    Row(value)
}

fn rows(values: Vec<Value>) -> Vec<Row> {
    values.into_iter().map(Row).collect()
}

/// Options for [`Project::open`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ProjectConfig {
    /// Explicit config file to activate instead of `<root>/.coderadar.toml`.
    /// A relative path is resolved against the project root.
    pub config_file: Option<PathBuf>,
    /// Build or refresh the disposable index during open (default `true`).
    pub ensure_index: bool,
}

impl Default for ProjectConfig {
    fn default() -> Self {
        Self {
            config_file: None,
            ensure_index: true,
        }
    }
}

fn engine_gate() -> &'static RwLock<()> {
    static ENGINE_GATE: OnceLock<RwLock<()>> = OnceLock::new();
    ENGINE_GATE.get_or_init(|| RwLock::new(()))
}

fn project_locks() -> &'static Mutex<HashMap<PathBuf, Arc<Mutex<()>>>> {
    static LOCKS: OnceLock<Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>> = OnceLock::new();
    LOCKS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn canonical_root(path: &Path) -> PathBuf {
    let stripped = core_indexer::fs::strip_verbatim_prefix(path.to_path_buf());
    std::fs::canonicalize(&stripped).unwrap_or(stripped)
}

fn same_root(left: &Path, right: &Path) -> bool {
    canonical_root(left) == canonical_root(right)
}

fn project_lock(root: &Path) -> Arc<Mutex<()>> {
    let key = canonical_root(root);
    let mut map = project_locks()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    Arc::clone(map.entry(key).or_insert_with(|| Arc::new(Mutex::new(()))))
}

fn lock_error(what: &str) -> String {
    format!("EngineError: {what} lock poisoned")
}

fn load_project_root(root: &Path, config: &ProjectConfig) -> Result<(), String> {
    if !root.is_dir() {
        return Err(format!(
            "InvalidRequest: `{}` is not a readable project directory",
            root.display()
        ));
    }
    if let Some(file) = &config.config_file {
        core_indexer::config_activation::activate_file(file)?;
    }
    if config.ensure_index {
        crate::state::coldstart(root.to_path_buf())?;
        let active = crate::state::root()
            .as_deref()
            .is_some_and(|active| same_root(active, root));
        if !active || crate::state::projection().is_none() {
            crate::state::load(root)?;
        }
    } else {
        crate::state::load(root)?;
    }
    if let Some(file) = &config.config_file {
        core_indexer::config_activation::activate_file(file)?;
    }
    Ok(())
}

/// Ensure the process engine holds `root` (switching if needed), then run `f`
/// while holding the shared engine gate so another project cannot swap the
/// active graph underneath `f`. Calls on the same project keep the read gate
/// and run concurrently.
fn with_engine<T>(root: &Path, f: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    loop {
        let gate = engine_gate();
        {
            let _read = gate.read().map_err(|_| lock_error("engine"))?;
            let active = crate::state::root()
                .as_deref()
                .is_some_and(|active| same_root(active, root))
                && crate::state::projection().is_some();
            if active {
                return f();
            }
        }
        {
            let _write = gate.write().map_err(|_| lock_error("engine"))?;
            let active = crate::state::root()
                .as_deref()
                .is_some_and(|active| same_root(active, root))
                && crate::state::projection().is_some();
            if !active {
                crate::state::load(root)?;
            }
        }
    }
}

/// Run `f` under the shared engine gate without loading or switching the
/// active project (front-end attached handles).
fn with_engine_attached<T>(
    _root: &Path,
    f: impl FnOnce() -> Result<T, String>,
) -> Result<T, String> {
    let gate = engine_gate();
    let _read = gate.read().map_err(|_| lock_error("engine"))?;
    f()
}

/// Like [`with_engine`], but takes the exclusive engine gate for the whole
/// operation (reindex / project switch).
fn with_engine_exclusive<T>(
    root: &Path,
    f: impl FnOnce() -> Result<T, String>,
) -> Result<T, String> {
    let gate = engine_gate();
    let _write = gate.write().map_err(|_| lock_error("engine"))?;
    let active = crate::state::root()
        .as_deref()
        .is_some_and(|active| same_root(active, root))
        && crate::state::projection().is_some();
    if !active {
        crate::state::load(root)?;
    }
    f()
}

/// An opened CodeRadar project. `Project` is `Send + Sync`: share it across
/// threads (usually behind an `Arc`).
pub struct Project {
    root: RwLock<PathBuf>,
    config: ProjectConfig,
    write_lock: RwLock<Arc<Mutex<()>>>,
    /// `false` for front-end handles cached against the already-loaded
    /// process state: never load or swap the engine behind their back.
    auto_load: bool,
}

impl Project {
    /// Open `root` with `config`, activating its configuration and (by
    /// default) building or refreshing the disposable index.
    pub fn open(root: impl AsRef<Path>, config: ProjectConfig) -> Result<Project, String> {
        let raw = root.as_ref();
        if !raw.is_dir() {
            return Err(format!(
                "InvalidRequest: `{}` is not a readable project directory",
                raw.display()
            ));
        }
        let root = canonical_root(raw);
        let mut config = config;
        if let Some(file) = &config.config_file
            && file.is_relative()
        {
            config.config_file = Some(root.join(file));
        }
        let gate = engine_gate();
        let _write = gate.write().map_err(|_| lock_error("engine"))?;
        load_project_root(&root, &config)?;
        let lock = project_lock(&root);
        Ok(Project {
            root: RwLock::new(root),
            config,
            write_lock: RwLock::new(lock),
            auto_load: true,
        })
    }

    /// Attach to the process's already-loaded state for `root` (used by the
    /// CLI, MCP and Python front ends that keep their own load lifecycle).
    /// Calls never load a graph; port errors such as `NoIndex` still surface
    /// exactly as before.
    #[cfg_attr(
        not(any(feature = "python", feature = "mcp", feature = "cli")),
        allow(dead_code)
    )]
    pub(crate) fn attached(root: &Path) -> Project {
        let root = root.to_path_buf();
        let lock = project_lock(&root);
        Project {
            root: RwLock::new(root),
            config: ProjectConfig {
                config_file: None,
                ensure_index: false,
            },
            write_lock: RwLock::new(lock),
            auto_load: false,
        }
    }

    /// The canonical project root this handle currently points at.
    pub fn root(&self) -> PathBuf {
        self.root
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    fn lock_handle(&self) -> Arc<Mutex<()>> {
        Arc::clone(
            &self
                .write_lock
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        )
    }

    fn read<T>(&self, f: impl FnOnce(&Path) -> Result<T, String>) -> Result<T, String> {
        let root = self.root();
        if self.auto_load {
            with_engine(&root, || f(&root))
        } else {
            with_engine_attached(&root, || f(&root))
        }
    }

    fn mutate<T>(&self, f: impl FnOnce(&Path) -> Result<T, String>) -> Result<T, String> {
        let root = self.root();
        let lock = self.lock_handle();
        let _guard = lock.lock().map_err(|_| lock_error("project mutation"))?;
        if self.auto_load {
            with_engine(&root, || f(&root))
        } else {
            with_engine_attached(&root, || f(&root))
        }
    }

    // ── Shared read operations ───────────────────────────────────────────

    /// Explore the code graph for symbols or a question.
    pub fn explore(&self, params: ExploreParams) -> Result<Row, String> {
        self.read(|_| {
            crate::port::explore(
                params.query,
                params.symbols,
                params.direction,
                params.max_files,
            )
        })
        .map(row)
    }

    /// Full details for one entity.
    pub fn node(&self, params: NodeParams) -> Result<Row, String> {
        self.read(|_| crate::port::node(params.entity_id, params.include_neighbors))
            .map(row)
    }

    /// Keyword search over symbols.
    pub fn search(&self, params: SearchParams) -> Result<Vec<Row>, String> {
        self.read(|_| crate::port::search(params.query, params.kind, params.top_k))
            .map(rows)
    }

    /// Blast radius of an entity (transitive callers).
    pub fn affected(&self, params: AffectedParams) -> Result<Row, String> {
        self.read(|_| crate::port::affected(params.entity_id, params.max_depth))
            .map(row)
    }

    /// Resolve a name against indexed entities.
    pub fn resolve(&self, params: ResolveParams) -> Result<Row, String> {
        self.read(|_| crate::port::resolve(params.name, params.limit))
            .map(row)
    }

    /// Run a structured query.
    pub fn query(&self, params: QueryParams) -> Result<Vec<Row>, String> {
        self.read(|_| crate::port::query(params.query)).map(rows)
    }

    /// Semantic (embedding) search.
    pub fn search_similar(&self, params: SearchSimilarParams) -> Result<Vec<Row>, String> {
        let query = serde_json::to_value(params.query)
            .map_err(|error| format!("InvalidRequest: {error}"))?;
        self.read(|_| crate::port::search_similar_op(query, params.top_k))
            .map(|value| rows(value.as_array().cloned().unwrap_or_default()))
    }

    /// Hybrid keyword + vector search.
    pub fn search_hybrid(&self, params: SearchHybridParams) -> Result<Vec<Row>, String> {
        let query = serde_json::to_value(params.query)
            .map_err(|error| format!("InvalidRequest: {error}"))?;
        self.read(|_| crate::port::search_hybrid_op(query, params.top_k, params.query_text))
            .map(|value| rows(value.as_array().cloned().unwrap_or_default()))
    }

    /// Compute and store embeddings for the indexed entities.
    pub fn compute_embeddings(&self, params: ComputeEmbeddingsParams) -> Result<Row, String> {
        self.mutate(|_| {
            crate::port::compute_embeddings_op(
                params.model_name,
                params.batch_size,
                params.recompute,
            )
        })
        .map(row)
    }

    /// Children of a module.
    pub fn module_children(&self, params: ModuleChildrenParams) -> Result<Row, String> {
        self.read(|_| crate::port::module_children(params.module_id))
            .map(row)
    }

    /// Direct callers of an entity.
    pub fn callers(&self, params: CallersParams) -> Result<Vec<Row>, String> {
        self.read(|_| crate::port::callers(params.entity_id))
            .map(rows)
    }

    /// Direct callees of an entity.
    pub fn callees(&self, params: CalleesParams) -> Result<Vec<Row>, String> {
        self.read(|_| crate::port::callees(params.entity_id))
            .map(rows)
    }

    /// Unresolved calls and ambiguous bases.
    pub fn diagnose(&self, params: DiagnoseParams) -> Result<Row, String> {
        self.read(|_| crate::port::diagnose(params.unresolved, params.low_confidence))
            .map(row)
    }

    /// Entity lookup as of a point in history.
    pub fn as_of(&self, params: AsOfParams) -> Result<Row, String> {
        self.read(|_| {
            crate::port::as_of(
                params.timestamp,
                params.query,
                params.symbols,
                params.branch,
                params.strict,
                params.at,
                params.valid,
                None,
            )
        })
        .map(row)
    }

    /// Changes between two timestamps.
    pub fn changes_between(&self, params: ChangesBetweenParams) -> Result<Row, String> {
        self.read(|_| {
            crate::port::changes_between(
                params.t1,
                params.t2,
                params.scope,
                params.branch,
                params.valid,
                None,
            )
        })
        .map(row)
    }

    /// Annotations on a target concept.
    pub fn annotations_on(&self, params: AnnotationsOnParams) -> Result<Row, String> {
        self.read(|_| crate::annotations_ops::annotations_on(&params.target))
            .map(row)
    }

    /// Comments on a target concept.
    pub fn comments_on(&self, params: CommentsOnParams) -> Result<Row, String> {
        self.read(|_| crate::annotations_ops::comments_on(&params.target))
            .map(row)
    }

    /// Version history of one annotation.
    pub fn annotation_history(&self, params: AnnotationHistoryParams) -> Result<Row, String> {
        self.read(|_| crate::annotations_ops::annotation_history(&params.id))
            .map(row)
    }

    /// Version history of one comment.
    pub fn comment_history(&self, params: CommentHistoryParams) -> Result<Row, String> {
        self.read(|_| crate::annotations_ops::comment_history(&params.id))
            .map(row)
    }

    /// Unchecked annotation/comment task items.
    pub fn open_items(&self, params: OpenItemsParams) -> Result<Row, String> {
        self.read(|_| crate::annotations_ops::open_items(params.scope.as_deref()))
            .map(row)
    }

    /// Breadth-first traversal over call/import edges.
    pub fn traverse(&self, params: TraverseParams) -> Result<Row, String> {
        self.read(|_| {
            crate::port::traverse(
                params.entity_id,
                params.direction,
                params.edge_kinds,
                params.max_depth,
            )
        })
        .map(row)
    }

    /// Code smell findings.
    pub fn get_smells(&self, params: GetSmellsParams) -> Result<Vec<Row>, String> {
        self.read(|_| crate::port::get_smells(params.entity_id, params.rule_id, params.strictness))
            .map(rows)
    }

    /// Dead-code findings.
    pub fn dead_code(&self, params: DeadCodeParams) -> Result<Vec<Row>, String> {
        self.read(|_| {
            crate::port::dead_code(
                params.min_confidence,
                params.include_test_reachable,
                params.max_findings,
            )
        })
        .map(rows)
    }

    /// Clone groups.
    pub fn find_clones(&self, params: FindClonesParams) -> Result<Vec<Row>, String> {
        self.read(|_| {
            crate::port::find_clones(params.min_lines, params.min_similarity, params.max_groups)
        })
        .map(rows)
    }

    /// Scaffolding debt (and optional secrets).
    pub fn find_scaffolding(&self, params: FindScaffoldingParams) -> Result<Vec<Row>, String> {
        self.read(|_| crate::port::find_scaffolding(params.include_secrets, params.max_findings))
            .map(rows)
    }

    // ── Shared mutations ─────────────────────────────────────────────────

    /// Replace one function/method body (plan or apply).
    pub fn replace_body(&self, params: ReplaceBodyParams) -> Result<Row, String> {
        self.mutate(|_| {
            crate::port::replace_body_session(
                params.entity_id,
                params.new_body,
                params.expected_hash,
                params.dry_run,
                None,
                params.session_id.as_deref(),
            )
        })
        .map(row)
    }

    /// Update one function/method signature (plan or apply).
    pub fn update_signature(&self, params: UpdateSignatureParams) -> Result<Row, String> {
        self.mutate(|_| {
            crate::port::update_signature_session(
                params.entity_id,
                params.new_signature,
                params.inject_defaults,
                params.dry_run,
                None,
                params.session_id.as_deref(),
            )
        })
        .map(row)
    }

    /// Rename one entity (plan or apply).
    pub fn rename(&self, params: RenameParams) -> Result<Row, String> {
        self.mutate(|_| {
            crate::port::rename_session(
                params.entity_id,
                params.new_name,
                params.dry_run,
                None,
                params.session_id.as_deref(),
            )
        })
        .map(row)
    }

    /// Create a new entity in a file (plan or apply).
    pub fn create_entity(&self, params: CreateEntityParams) -> Result<Row, String> {
        self.mutate(|_| {
            crate::port::create_entity_session(
                params.file_path,
                params.language,
                params.kind,
                params.name,
                params.body,
                params.decorators,
                params.anchor,
                params.signature,
                params.dry_run,
                None,
                params.session_id.as_deref(),
            )
        })
        .map(row)
    }

    /// Rebuild or refresh this project's index.
    pub fn reindex(&self, params: ReindexParams) -> Result<Row, String> {
        let root = self.root();
        let lock = self.lock_handle();
        let _guard = lock.lock().map_err(|_| lock_error("project mutation"))?;
        if self.auto_load {
            with_engine_exclusive(&root, || {
                crate::port::reindex_with_op(&root, params.with_embeddings, params.full)
            })
            .map(row)
        } else {
            let gate = engine_gate();
            let _write = gate.write().map_err(|_| lock_error("engine"))?;
            crate::port::reindex_with_op(&root, params.with_embeddings, params.full).map(row)
        }
    }

    /// Sync one file into the graph (or drop it when absent/deleted).
    pub fn update_file(&self, params: UpdateFileParams) -> Result<Row, String> {
        self.mutate(|_| {
            crate::port::update_file_session(
                params.file_path,
                params.content,
                None,
                params.session_id.as_deref(),
            )
        })
        .map(row)
    }

    /// Switch this handle (and the process engine) to another project root.
    pub fn set_project(&self, params: SetProjectParams) -> Result<Row, String> {
        let lock = self.lock_handle();
        let _guard = lock.lock().map_err(|_| lock_error("project mutation"))?;
        let gate = engine_gate();
        let _write = gate.write().map_err(|_| lock_error("engine"))?;
        let opened = core_indexer::api::open_project(&params.project_path, params.confirm, false)?;
        if opened.get("source").and_then(Value::as_str) == Some("already") {
            return Ok(Row(opened));
        }
        let root_text = opened
            .get("root")
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| "EngineError: open_project returned no root".to_string())?;
        let new_root = canonical_root(Path::new(&root_text));
        let mut config = self.config.clone();
        if let Some(file) = &config.config_file
            && file.is_relative()
        {
            config.config_file = Some(new_root.join(file));
        }
        load_project_root(&new_root, &config)?;
        *self.root.write().map_err(|_| lock_error("project root"))? = new_root.clone();
        *self
            .write_lock
            .write()
            .map_err(|_| lock_error("project mutation"))? = project_lock(&new_root);
        Ok(Row(opened))
    }

    /// Index and store status for this project.
    pub fn status(&self, _params: StatusParams) -> Result<Row, String> {
        self.read(|root| Ok(crate::state::status_value(root)))
            .map(row)
    }

    // ── Additional structural reports ────────────────────────────────────

    /// Call-edge strongly connected components (`file`, `function`, `type`).
    pub fn cycles(&self, params: CyclesParams) -> Result<Vec<Row>, String> {
        self.read(|_| crate::port::cycles(params.level, params.min_size))
            .map(rows)
    }

    /// Function hubs and per-type coupling.
    pub fn coupling(&self, params: CouplingParams) -> Result<Vec<Row>, String> {
        self.read(|_| crate::port::coupling(params.min_fanout, params.min_complexity, params.types))
            .map(rows)
    }
}

// ── Parameter types ──────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ExploreParams {
    pub query: String,
    pub symbols: Option<Vec<String>>,
    pub direction: String,
    pub max_files: i64,
}

impl Default for ExploreParams {
    fn default() -> Self {
        Self {
            query: String::new(),
            symbols: None,
            direction: "both".to_string(),
            max_files: 8,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct NodeParams {
    pub entity_id: String,
    pub include_neighbors: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SearchParams {
    pub query: String,
    pub kind: Option<String>,
    pub top_k: i64,
}

impl Default for SearchParams {
    fn default() -> Self {
        Self {
            query: String::new(),
            kind: None,
            top_k: 10,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AffectedParams {
    pub entity_id: String,
    pub max_depth: i64,
}

impl Default for AffectedParams {
    fn default() -> Self {
        Self {
            entity_id: String::new(),
            max_depth: 5,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ResolveParams {
    pub name: String,
    pub limit: i64,
}

impl Default for ResolveParams {
    fn default() -> Self {
        Self {
            name: String::new(),
            limit: 5,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct QueryParams {
    pub query: String,
}

/// Query input for semantic/hybrid search: natural language or a raw vector.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum EmbeddingQuery {
    Text(String),
    Vector(Vec<f64>),
}

impl Default for EmbeddingQuery {
    fn default() -> Self {
        EmbeddingQuery::Text(String::new())
    }
}

impl EmbeddingQuery {
    /// Convert a raw JSON query argument to the typed enum with the same
    /// validation messages the front ends historically returned.
    #[cfg_attr(not(any(feature = "python", feature = "mcp")), allow(dead_code))]
    pub(crate) fn from_value(value: Value) -> Result<Self, String> {
        match value {
            Value::String(text) => Ok(EmbeddingQuery::Text(text)),
            Value::Array(rows) => {
                let mut out = Vec::with_capacity(rows.len());
                for row in rows {
                    let number = row.as_f64().ok_or_else(|| {
                        "InvalidRequest: embedding vectors must contain numbers".to_string()
                    })?;
                    out.push(number);
                }
                if out.is_empty() {
                    Err("InvalidRequest: Please provide a query vector.".to_string())
                } else {
                    Ok(EmbeddingQuery::Vector(out))
                }
            }
            _ => Err("InvalidRequest: query must be text or a vector".to_string()),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SearchSimilarParams {
    pub query: EmbeddingQuery,
    pub top_k: i64,
}

impl Default for SearchSimilarParams {
    fn default() -> Self {
        Self {
            query: EmbeddingQuery::default(),
            top_k: 10,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SearchHybridParams {
    pub query: EmbeddingQuery,
    pub top_k: i64,
    pub query_text: String,
}

impl Default for SearchHybridParams {
    fn default() -> Self {
        Self {
            query: EmbeddingQuery::default(),
            top_k: 10,
            query_text: String::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ComputeEmbeddingsParams {
    pub model_name: Option<String>,
    pub recompute: bool,
    pub batch_size: i64,
}

impl Default for ComputeEmbeddingsParams {
    fn default() -> Self {
        Self {
            model_name: None,
            recompute: false,
            batch_size: 32,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ModuleChildrenParams {
    pub module_id: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct CallersParams {
    pub entity_id: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct CalleesParams {
    pub entity_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct DiagnoseParams {
    pub unresolved: bool,
    pub low_confidence: bool,
}

impl Default for DiagnoseParams {
    fn default() -> Self {
        Self {
            unresolved: true,
            low_confidence: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AsOfParams {
    pub timestamp: String,
    pub query: String,
    pub symbols: Option<Vec<String>>,
    pub branch: String,
    pub strict: bool,
    pub at: Option<String>,
    pub valid: bool,
}

impl Default for AsOfParams {
    fn default() -> Self {
        Self {
            timestamp: String::new(),
            query: String::new(),
            symbols: None,
            branch: "main".to_string(),
            strict: false,
            at: None,
            valid: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ChangesBetweenParams {
    pub t1: String,
    pub t2: String,
    pub scope: Option<String>,
    pub branch: String,
    pub valid: bool,
}

impl Default for ChangesBetweenParams {
    fn default() -> Self {
        Self {
            t1: String::new(),
            t2: String::new(),
            scope: None,
            branch: "main".to_string(),
            valid: false,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct AnnotationsOnParams {
    pub target: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct CommentsOnParams {
    pub target: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct AnnotationHistoryParams {
    pub id: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct CommentHistoryParams {
    pub id: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct OpenItemsParams {
    pub scope: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct TraverseParams {
    pub entity_id: String,
    pub direction: String,
    pub edge_kinds: Option<Vec<String>>,
    pub max_depth: i64,
}

impl Default for TraverseParams {
    fn default() -> Self {
        Self {
            entity_id: String::new(),
            direction: "both".to_string(),
            edge_kinds: None,
            max_depth: 3,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct GetSmellsParams {
    pub entity_id: Option<String>,
    pub rule_id: Option<String>,
    pub strictness: String,
}

impl Default for GetSmellsParams {
    fn default() -> Self {
        Self {
            entity_id: None,
            rule_id: None,
            strictness: "normal".to_string(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct DeadCodeParams {
    pub min_confidence: f64,
    pub include_test_reachable: bool,
    pub max_findings: i64,
}

impl Default for DeadCodeParams {
    fn default() -> Self {
        Self {
            min_confidence: 0.6,
            include_test_reachable: false,
            max_findings: 100,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct FindClonesParams {
    pub min_lines: i64,
    pub min_similarity: f64,
    pub max_groups: i64,
}

impl Default for FindClonesParams {
    fn default() -> Self {
        Self {
            min_lines: 10,
            min_similarity: 0.8,
            max_groups: 100,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct FindScaffoldingParams {
    pub include_secrets: bool,
    pub max_findings: i64,
}

impl Default for FindScaffoldingParams {
    fn default() -> Self {
        Self {
            include_secrets: false,
            max_findings: 100,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ReplaceBodyParams {
    pub entity_id: String,
    pub new_body: String,
    pub expected_hash: Option<String>,
    pub dry_run: bool,
    pub session_id: Option<String>,
}

impl Default for ReplaceBodyParams {
    fn default() -> Self {
        Self {
            entity_id: String::new(),
            new_body: String::new(),
            expected_hash: None,
            dry_run: true,
            session_id: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct UpdateSignatureParams {
    pub entity_id: String,
    pub new_signature: String,
    pub inject_defaults: bool,
    pub dry_run: bool,
    pub session_id: Option<String>,
}

impl Default for UpdateSignatureParams {
    fn default() -> Self {
        Self {
            entity_id: String::new(),
            new_signature: String::new(),
            inject_defaults: false,
            dry_run: true,
            session_id: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct RenameParams {
    pub entity_id: String,
    pub new_name: String,
    pub dry_run: bool,
    pub session_id: Option<String>,
}

impl Default for RenameParams {
    fn default() -> Self {
        Self {
            entity_id: String::new(),
            new_name: String::new(),
            dry_run: true,
            session_id: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct CreateEntityParams {
    pub file_path: String,
    pub language: String,
    pub kind: String,
    pub name: String,
    pub body: String,
    pub decorators: Option<Vec<String>>,
    pub anchor: String,
    pub signature: Option<String>,
    pub dry_run: bool,
    pub session_id: Option<String>,
}

impl Default for CreateEntityParams {
    fn default() -> Self {
        Self {
            file_path: String::new(),
            language: String::new(),
            kind: String::new(),
            name: String::new(),
            body: String::new(),
            decorators: None,
            anchor: "end".to_string(),
            signature: None,
            dry_run: true,
            session_id: None,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ReindexParams {
    pub with_embeddings: bool,
    pub full: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct UpdateFileParams {
    pub file_path: String,
    pub content: Option<String>,
    pub session_id: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SetProjectParams {
    pub project_path: String,
    pub confirm: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct StatusParams {}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct CyclesParams {
    pub level: String,
    pub min_size: i64,
}

impl Default for CyclesParams {
    fn default() -> Self {
        Self {
            level: "file".to_string(),
            min_size: 2,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct CouplingParams {
    pub min_fanout: i64,
    pub min_complexity: i64,
    pub types: Option<String>,
}

impl Default for CouplingParams {
    fn default() -> Self {
        Self {
            min_fanout: 12,
            min_complexity: 8,
            types: None,
        }
    }
}

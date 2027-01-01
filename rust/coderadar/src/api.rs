//! Typed Rust library API for CodeRadar.
//!
//! `Project::open(root, config)` opens a project and owns a per-project
//! engine; every shared operation is a method on `Project`. Every parameter
//! and row type derives `Serialize` and `Deserialize`, so an RPC layer can
//! put these types straight on the wire. Rows wrap the exact JSON values the
//! CLI, MCP and Python front ends produce (preserving key order and
//! `schema_version`).
//!
//! Reads capture one published generation and run concurrently across roots
//! and during a same-root reindex. Writers build privately and publish once
//! under a per-root write permit.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};

use core_indexer::engine::{Engine, Generation};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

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

fn canonical_root(path: &Path) -> PathBuf {
    core_indexer::engine::canonical_root(path)
}

fn same_root(left: &Path, right: &Path) -> bool {
    core_indexer::engine::root_key(left) == core_indexer::engine::root_key(right)
}

fn lock_error(what: &str) -> String {
    format!("EngineError: {what} lock poisoned")
}

fn no_graph_error() -> String {
    "RuntimeError: No graph loaded — run coderadar init first".to_string()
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

/// The configuration one project was opened with.
///
/// Kept next to the engine rather than read from it: engines are shared by
/// cache fingerprint, which leaves out `[pr.check]`, so two projects with
/// different policies can legitimately share one engine.
#[derive(Clone)]
struct Settings {
    config: Arc<core_indexer::graph::GraphConfig>,
    fingerprint: [u8; 32],
}

impl From<&core_indexer::config_activation::LoadedConfig> for Settings {
    fn from(loaded: &core_indexer::config_activation::LoadedConfig) -> Self {
        Settings {
            config: Arc::clone(&loaded.config),
            fingerprint: loaded.fingerprint,
        }
    }
}

#[derive(Clone)]
enum Target {
    Owned(Arc<Engine>, Settings),
    Attached(PathBuf),
}

enum Captured {
    Owned {
        engine: Arc<Engine>,
        generation: Arc<Generation>,
    },
    Attached,
}

/// An opened CodeRadar project. `Project` is `Send + Sync`: share it across
/// threads (usually behind an `Arc`).
pub struct Project {
    target: RwLock<Target>,
    config: ProjectConfig,
    lsp: Mutex<
        Option<(
            PathBuf,
            core_indexer::graph::LSPConfig,
            Arc<core_indexer::lsp::LspContext>,
        )>,
    >,
}

impl Project {
    /// Open `root` with `config`, activating its configuration and (by
    /// default) building or refreshing the disposable index. Matching
    /// effective configurations reuse the resident engine for the root.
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
        let loaded = match &config.config_file {
            Some(file) => core_indexer::config_activation::load_file_config(file)?,
            None => core_indexer::config_activation::load_root_config(&root)?,
        };
        let engine = Engine::open(&root, config.config_file.as_deref(), config.ensure_index)?;
        // This handle keeps its own settings. The process-wide configuration
        // is still published for callers that use `core_indexer::api` directly.
        match &config.config_file {
            Some(file) => {
                core_indexer::config_activation::activate_file(file)?;
            }
            None => {
                core_indexer::config_activation::activate_root(&root)?;
            }
        }
        Ok(Project {
            target: RwLock::new(Target::Owned(engine, Settings::from(&loaded))),
            config,
            lsp: Mutex::new(None),
        })
    }

    /// Attach to the process's already-loaded state for `root` (used by the
    /// CLI, MCP and Python front ends that keep their own load lifecycle).
    /// Calls never load a graph; port errors such as `NoIndex` still surface
    /// exactly as before. Attached handles read through the default adapter.
    #[cfg_attr(
        not(any(feature = "python", feature = "mcp", feature = "cli")),
        allow(dead_code)
    )]
    pub(crate) fn attached(root: &Path) -> Project {
        Project {
            target: RwLock::new(Target::Attached(root.to_path_buf())),
            config: ProjectConfig {
                config_file: None,
                ensure_index: false,
            },
            lsp: Mutex::new(None),
        }
    }

    /// The canonical project root this handle currently points at.
    pub fn root(&self) -> PathBuf {
        match &*self
            .target
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
        {
            Target::Owned(engine, _) => engine.root().to_path_buf(),
            Target::Attached(root) => root.clone(),
        }
    }

    pub(crate) fn engine_arc(&self) -> Option<Arc<Engine>> {
        match &*self
            .target
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
        {
            Target::Owned(engine, _) => Some(Arc::clone(engine)),
            Target::Attached(_) => None,
        }
    }

    fn lsp_target(&self) -> (PathBuf, core_indexer::graph::LSPConfig) {
        match &*self
            .target
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
        {
            Target::Owned(engine, _) => (
                engine.root().to_path_buf(),
                engine.config().resolution.lsp.clone(),
            ),
            Target::Attached(root) => (
                root.clone(),
                core_indexer::api::active_config_arc()
                    .resolution
                    .lsp
                    .clone(),
            ),
        }
    }

    /// This project's root and the configuration it was opened with.
    /// Attached handles follow the process-wide default adapter.
    fn settings(&self) -> (PathBuf, Settings) {
        match &*self
            .target
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
        {
            Target::Owned(engine, settings) => (engine.root().to_path_buf(), settings.clone()),
            Target::Attached(root) => (
                root.clone(),
                Settings {
                    config: core_indexer::api::active_config_arc(),
                    fingerprint: core_indexer::cache::config_fingerprint(),
                },
            ),
        }
    }

    /// The project-owned LSP context for its current root/config snapshot.
    ///
    /// Switching projects or dropping the handle closes the context's server
    /// pool; in-flight calls keep their own `Arc` until they finish.
    fn lsp_context(&self) -> Arc<core_indexer::lsp::LspContext> {
        let (root, config) = self.lsp_target();
        let mut guard = self
            .lsp
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some((cached_root, cached_config, context)) = guard.as_ref()
            && cached_root == &root
            && cached_config == &config
        {
            return Arc::clone(context);
        }
        let context = Arc::new(core_indexer::lsp::LspContext::new(
            root.clone(),
            config.clone(),
        ));
        *guard = Some((root, config, Arc::clone(&context)));
        context
    }

    fn clear_lsp_context(&self) {
        self.lsp
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
    }

    fn capture(&self) -> Result<Captured, String> {
        let target = self
            .target
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        match target {
            Target::Owned(engine, _) => {
                let generation = engine.capture().ok_or_else(no_graph_error)?;
                Ok(Captured::Owned { engine, generation })
            }
            Target::Attached(_) => Ok(Captured::Attached),
        }
    }

    fn read<T>(
        &self,
        f: impl FnOnce(&crate::port::PortCtx) -> Result<T, String>,
    ) -> Result<T, String> {
        let ctx = match self.capture()? {
            Captured::Owned { generation, .. } => {
                crate::port::PortCtx::from_generation(&generation)
            }
            Captured::Attached => crate::port::PortCtx::default_adapter(),
        };
        crate::test_hooks::read_hook(&ctx.root);
        f(&ctx)
    }

    fn attached_write<T>(&self, f: impl FnOnce(&Path) -> Result<T, String>) -> Result<T, String> {
        let root = self.root();
        let permit = core_indexer::engine::write_permit_for(&root);
        let _guard = permit.lock();
        f(&root)
    }

    // ── Shared read operations ───────────────────────────────────────────

    /// Explore the code graph for symbols or a question.
    pub fn explore(&self, params: ExploreParams) -> Result<Row, String> {
        self.read(|ctx| {
            crate::port::explore_ctx(
                ctx,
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
        self.read(|ctx| crate::port::node_ctx(ctx, params.entity_id, params.include_neighbors))
            .map(row)
    }

    /// Keyword search over symbols.
    pub fn search(&self, params: SearchParams) -> Result<Vec<Row>, String> {
        self.read(|ctx| crate::port::search_ctx(ctx, params.query, params.kind, params.top_k))
            .map(rows)
    }

    /// Blast radius of an entity (transitive callers).
    pub fn affected(&self, params: AffectedParams) -> Result<Row, String> {
        self.read(|ctx| crate::port::affected_ctx(ctx, params.entity_id, params.max_depth))
            .map(row)
    }

    /// Resolve a name against indexed entities.
    pub fn resolve(&self, params: ResolveParams) -> Result<Row, String> {
        self.read(|ctx| crate::port::resolve_ctx(ctx, params.name, params.limit))
            .map(row)
    }

    /// Run a structured query.
    pub fn query(&self, params: QueryParams) -> Result<Vec<Row>, String> {
        self.read(|ctx| crate::port::query_ctx(ctx, params.query))
            .map(rows)
    }

    /// Semantic (embedding) search.
    pub fn search_similar(&self, params: SearchSimilarParams) -> Result<Vec<Row>, String> {
        let query = serde_json::to_value(params.query)
            .map_err(|error| format!("InvalidRequest: {error}"))?;
        match self.capture()? {
            Captured::Owned { engine, generation } => {
                let ctx = crate::port::PortCtx::from_generation(&generation);
                crate::port::search_similar_engine(&engine, &ctx, query, params.top_k)
                    .map(|value| rows(value.as_array().cloned().unwrap_or_default()))
            }
            Captured::Attached => crate::port::search_similar_op(query, params.top_k)
                .map(|value| rows(value.as_array().cloned().unwrap_or_default())),
        }
    }

    /// Hybrid keyword + vector search.
    pub fn search_hybrid(&self, params: SearchHybridParams) -> Result<Vec<Row>, String> {
        let query = serde_json::to_value(params.query)
            .map_err(|error| format!("InvalidRequest: {error}"))?;
        match self.capture()? {
            Captured::Owned { engine, generation } => crate::port::search_hybrid_engine(
                &engine,
                &generation,
                query,
                params.top_k,
                params.query_text,
            )
            .map(|value| rows(value.as_array().cloned().unwrap_or_default())),
            Captured::Attached => {
                crate::port::search_hybrid_op(query, params.top_k, params.query_text)
                    .map(|value| rows(value.as_array().cloned().unwrap_or_default()))
            }
        }
    }

    /// Compute and store embeddings for the indexed entities.
    pub fn compute_embeddings(&self, params: ComputeEmbeddingsParams) -> Result<Row, String> {
        match self.capture()? {
            Captured::Owned { engine, .. } => engine
                .compute_embeddings(params.model_name, params.batch_size, params.recompute)
                .map(row),
            Captured::Attached => self
                .attached_write(|_| {
                    crate::port::compute_embeddings_op(
                        params.model_name,
                        params.batch_size,
                        params.recompute,
                    )
                })
                .map(row),
        }
    }

    /// Children of a module.
    pub fn module_children(&self, params: ModuleChildrenParams) -> Result<Row, String> {
        self.read(|ctx| crate::port::module_children_ctx(ctx, params.module_id))
            .map(row)
    }

    /// Direct callers of an entity.
    pub fn callers(&self, params: CallersParams) -> Result<Vec<Row>, String> {
        self.read(|ctx| {
            let snap = ctx.snap.clone().ok_or_else(|| {
                "RuntimeError: No graph loaded — run coderadar init first".to_string()
            })?;
            Ok(core_indexer::api::callers(&snap, &params.entity_id))
        })
        .map(rows)
    }

    /// Direct callees of an entity.
    pub fn callees(&self, params: CalleesParams) -> Result<Vec<Row>, String> {
        self.read(|ctx| {
            let snap = ctx.snap.clone().ok_or_else(|| {
                "RuntimeError: No graph loaded — run coderadar init first".to_string()
            })?;
            Ok(core_indexer::api::callees(&snap, &params.entity_id))
        })
        .map(rows)
    }

    /// Unresolved calls and ambiguous bases.
    pub fn diagnose(&self, params: DiagnoseParams) -> Result<Row, String> {
        self.read(|ctx| crate::port::diagnose_ctx(ctx, params.unresolved, params.low_confidence))
            .map(row)
    }

    /// Entity lookup as of a point in history.
    pub fn as_of(&self, params: AsOfParams) -> Result<Row, String> {
        self.read(|ctx| {
            crate::port::as_of_ctx(
                ctx,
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
        self.read(|ctx| {
            crate::port::changes_between_ctx(
                ctx,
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
        self.read(|ctx| {
            crate::annotations_ops::annotations_on_in(
                &ctx.config.okfgraph,
                &ctx.root,
                &params.target,
            )
        })
        .map(row)
    }

    /// Comments on a target concept.
    pub fn comments_on(&self, params: CommentsOnParams) -> Result<Row, String> {
        self.read(|ctx| {
            crate::annotations_ops::comments_on_in(&ctx.config.okfgraph, &ctx.root, &params.target)
        })
        .map(row)
    }

    /// Version history of one annotation.
    pub fn annotation_history(&self, params: AnnotationHistoryParams) -> Result<Row, String> {
        self.read(|ctx| {
            crate::annotations_ops::annotation_history_in(
                &ctx.config.okfgraph,
                &ctx.root,
                &params.id,
            )
        })
        .map(row)
    }

    /// Version history of one comment.
    pub fn comment_history(&self, params: CommentHistoryParams) -> Result<Row, String> {
        self.read(|ctx| {
            crate::annotations_ops::comment_history_in(&ctx.config.okfgraph, &ctx.root, &params.id)
        })
        .map(row)
    }

    /// Unchecked annotation/comment task items.
    pub fn open_items(&self, params: OpenItemsParams) -> Result<Row, String> {
        self.read(|ctx| {
            crate::annotations_ops::open_items_in(
                &ctx.config.okfgraph,
                &ctx.root,
                params.scope.as_deref(),
            )
        })
        .map(row)
    }

    /// Breadth-first traversal over call/import edges.
    pub fn traverse(&self, params: TraverseParams) -> Result<Row, String> {
        self.read(|ctx| {
            crate::port::traverse_ctx(
                ctx,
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
        self.read(|ctx| {
            crate::port::get_smells_ctx(ctx, params.entity_id, params.rule_id, params.strictness)
        })
        .map(rows)
    }

    /// Dead-code findings.
    pub fn dead_code(&self, params: DeadCodeParams) -> Result<Vec<Row>, String> {
        self.read(|ctx| {
            crate::port::dead_code_ctx(
                ctx,
                params.min_confidence,
                params.include_test_reachable,
                params.max_findings,
            )
        })
        .map(rows)
    }

    /// Clone groups.
    pub fn find_clones(&self, params: FindClonesParams) -> Result<Vec<Row>, String> {
        self.read(|ctx| {
            crate::port::find_clones_ctx(
                ctx,
                params.min_lines,
                params.min_similarity,
                params.max_groups,
            )
        })
        .map(rows)
    }

    /// Scaffolding debt (and optional secrets).
    pub fn find_scaffolding(&self, params: FindScaffoldingParams) -> Result<Vec<Row>, String> {
        self.read(|ctx| {
            crate::port::find_scaffolding_ctx(ctx, params.include_secrets, params.max_findings)
        })
        .map(rows)
    }

    // ── Shared mutations ─────────────────────────────────────────────────

    /// Replace one function/method body (plan or apply).
    pub fn replace_body(&self, params: ReplaceBodyParams) -> Result<Row, String> {
        match self.capture()? {
            Captured::Owned { engine, .. } => crate::port::replace_body_engine(
                &engine,
                params.entity_id,
                params.new_body,
                params.expected_hash,
                params.dry_run,
                params.session_id.as_deref(),
            ),
            Captured::Attached => self.attached_write(|_| {
                crate::port::replace_body_session(
                    params.entity_id,
                    params.new_body,
                    params.expected_hash,
                    params.dry_run,
                    None,
                    params.session_id.as_deref(),
                )
            }),
        }
        .map(row)
    }

    /// Update one function/method signature (plan or apply).
    pub fn update_signature(&self, params: UpdateSignatureParams) -> Result<Row, String> {
        match self.capture()? {
            Captured::Owned { engine, .. } => crate::port::update_signature_engine(
                &engine,
                params.entity_id,
                params.new_signature,
                params.inject_defaults,
                params.dry_run,
                params.session_id.as_deref(),
            ),
            Captured::Attached => self.attached_write(|_| {
                crate::port::update_signature_session(
                    params.entity_id,
                    params.new_signature,
                    params.inject_defaults,
                    params.dry_run,
                    None,
                    params.session_id.as_deref(),
                )
            }),
        }
        .map(row)
    }

    /// Rename one entity (plan or apply).
    pub fn rename(&self, params: RenameParams) -> Result<Row, String> {
        match self.capture()? {
            Captured::Owned { engine, .. } => crate::port::rename_engine(
                &engine,
                params.entity_id,
                params.new_name,
                params.dry_run,
                params.session_id.as_deref(),
            ),
            Captured::Attached => self.attached_write(|_| {
                crate::port::rename_session(
                    params.entity_id,
                    params.new_name,
                    params.dry_run,
                    None,
                    params.session_id.as_deref(),
                )
            }),
        }
        .map(row)
    }

    /// Create a new entity in a file (plan or apply).
    pub fn create_entity(&self, params: CreateEntityParams) -> Result<Row, String> {
        match self.capture()? {
            Captured::Owned { engine, .. } => crate::port::create_entity_engine(
                &engine,
                params.file_path,
                params.language,
                params.kind,
                params.name,
                params.body,
                params.decorators,
                params.anchor,
                params.signature,
                params.dry_run,
                params.session_id.as_deref(),
            ),
            Captured::Attached => self.attached_write(|_| {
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
            }),
        }
        .map(row)
    }

    /// Rebuild or refresh this project's index.
    pub fn reindex(&self, params: ReindexParams) -> Result<Row, String> {
        match self.capture()? {
            Captured::Owned { engine, .. } => {
                let root = engine.root().to_path_buf();
                engine.reindex_with_hook(params.with_embeddings, params.full, || {
                    crate::test_hooks::reindex_hook(&root);
                })
            }
            Captured::Attached => self.attached_write(|root| {
                crate::port::reindex_with_op(root, params.with_embeddings, params.full)
            }),
        }
        .map(row)
    }

    /// Sync one file into the graph (or drop it when absent/deleted).
    pub fn update_file(&self, params: UpdateFileParams) -> Result<Row, String> {
        match self.capture()? {
            Captured::Owned { engine, .. } => crate::port::update_file_engine(
                &engine,
                params.file_path,
                params.content,
                params.session_id.as_deref(),
            ),
            Captured::Attached => self.attached_write(|_| {
                crate::port::update_file_session(
                    params.file_path,
                    params.content,
                    None,
                    params.session_id.as_deref(),
                )
            }),
        }
        .map(row)
    }

    /// Switch this handle to another project root and its engine.
    pub fn set_project(&self, params: SetProjectParams) -> Result<Row, String> {
        let selected = core_indexer::mcp_runtime::resolve_selector(&params.project_path)
            .ok_or_else(|| {
                format!(
                    "InvalidRequest: `{}` names no readable directory, so no project can be              selected from it. Pass a directory (or any file inside one) and retry.",
                    params.project_path
                )
            })?;
        if !selected.confirmed() && !params.confirm {
            return Err(format!(
                "InvalidRequest: No `.coderadar/` or `.coderadar.toml` was found at or above              `{}`, so nothing confirms that directory as a project root. Run `coderadar init`              there if it should be one, or re-call with confirm=true to serve it anyway.",
                selected.path.display()
            ));
        }
        let marker = [".coderadar", ".coderadar.toml"]
            .iter()
            .find(|name| selected.path.join(name).exists())
            .map(|name| name.to_string());
        let new_root = canonical_root(&selected.path);
        let target = self
            .target
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        match &target {
            Target::Attached(current) => {
                let opened =
                    core_indexer::api::open_project(&params.project_path, params.confirm, false)?;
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
                *self
                    .target
                    .write()
                    .map_err(|_| lock_error("project target"))? = Target::Attached(new_root);
                self.clear_lsp_context();
                let _ = current;
                Ok(Row(opened))
            }
            Target::Owned(engine, _) => {
                if same_root(engine.root(), &new_root) {
                    let stats = engine
                        .capture()
                        .map(|generation| core_indexer::api::stats(&generation.projection))
                        .unwrap_or_else(|| json!({}));
                    return Ok(Row(json!({
                        "root": selected.path.to_string_lossy(),
                        "marker": marker,
                        "confirmed": selected.confirmed(),
                        "source": "already",
                        "config_ignored": [],
                        "config_error": Value::Null,
                        "stats": stats,
                    })));
                }
                let mut config = self.config.clone();
                if let Some(file) = &config.config_file
                    && file.is_relative()
                {
                    config.config_file = Some(new_root.join(file));
                }
                let loaded = match &config.config_file {
                    Some(file) => core_indexer::config_activation::load_file_config(file)?,
                    None => core_indexer::config_activation::load_root_config(&new_root)?,
                };
                let new_engine = Engine::open(
                    &new_root,
                    config.config_file.as_deref(),
                    config.ensure_index,
                )?;
                let stats = new_engine
                    .capture()
                    .map(|generation| core_indexer::api::stats(&generation.projection))
                    .unwrap_or_else(|| json!({}));
                *self
                    .target
                    .write()
                    .map_err(|_| lock_error("project target"))? =
                    Target::Owned(new_engine, Settings::from(&loaded));
                self.clear_lsp_context();
                Ok(Row(json!({
                    "root": selected.path.to_string_lossy(),
                    "marker": marker,
                    "confirmed": selected.confirmed(),
                    "source": selected.source,
                    "config_ignored": loaded.report_json.get("ignored").cloned().unwrap_or_else(|| json!([])),
                    "config_error": loaded.error.clone().map(Value::String).unwrap_or(Value::Null),
                    "stats": stats,
                })))
            }
        }
    }

    /// Index and store status for this project.
    pub fn status(&self, _params: StatusParams) -> Result<Row, String> {
        match self.capture()? {
            Captured::Owned { engine, .. } => Ok(Row(engine.status_value())),
            Captured::Attached => {
                let root = self.root();
                Ok(Row(crate::state::status_value(&root)))
            }
        }
    }

    /// Report this project's configured LSP surface without starting a server.
    pub fn lsp_status(&self, _params: LspStatusParams) -> Result<Row, String> {
        Ok(Row(self.lsp_context().status()))
    }

    /// Ask this project's configured language server for a definition.
    pub fn lsp_definition(&self, params: LspDefinitionParams) -> Result<Row, String> {
        self.lsp_context()
            .definition(
                &params.language,
                Path::new(&params.path),
                params.line,
                params.column,
            )
            .map(|value| Row(value.unwrap_or(Value::Null)))
    }

    // ── Additional structural reports ────────────────────────────────────

    /// Call-edge strongly connected components (`file`, `function`, `type`).
    pub fn cycles(&self, params: CyclesParams) -> Result<Vec<Row>, String> {
        self.read(|ctx| crate::port::cycles_ctx(ctx, params.level, params.min_size))
            .map(rows)
    }

    /// Function hubs and per-type coupling.
    pub fn coupling(&self, params: CouplingParams) -> Result<Vec<Row>, String> {
        self.read(|ctx| {
            crate::port::coupling_ctx(ctx, params.min_fanout, params.min_complexity, params.types)
        })
        .map(rows)
    }

    // ── Git read parity (plan phase 1) ──────────────────────────────────

    fn git_root(&self) -> String {
        self.root().to_string_lossy().into_owned()
    }

    /// Run a Git operation under this project's own `[git].allow_write` and
    /// `[project].exclude`, whatever else is open in the process.
    fn with_git<T>(&self, operation: impl FnOnce(&str) -> T) -> T {
        let (root, settings) = self.settings();
        core_indexer::api::with_config(settings.config, || operation(&root.to_string_lossy()))
    }

    /// HEAD branch/OID, detached and unborn state.
    pub fn head(&self, _params: GitHeadParams) -> Result<Row, String> {
        core_indexer::api::git_head(&self.git_root()).map(Row)
    }

    /// Whether the worktree is clean, with the dirty file list.
    pub fn is_clean(&self, _params: GitIsCleanParams) -> Result<Row, String> {
        let root = self.git_root();
        let dirty = core_indexer::api::git_dirty_paths(&root)?;
        Ok(Row(json!({"clean": dirty.is_empty(), "dirty": dirty})))
    }

    /// Blame rows for one file (`{line, count, author, commit}`).
    pub fn blame(&self, params: GitBlameParams) -> Result<Vec<Row>, String> {
        let value = core_indexer::api::git_blame(&self.git_root(), &params.file)?;
        Ok(value
            .as_array()
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .map(Row)
            .collect())
    }

    /// Files changed between two revisions (or workspace defaults).
    pub fn diff(&self, params: GitDiffParams) -> Result<Row, String> {
        core_indexer::api::git_diff(
            &self.git_root(),
            params.old.as_deref(),
            params.new.as_deref(),
        )
        .map(Row)
    }

    /// Live local and remote-tracking branches with planning metadata.
    pub fn branches(&self, params: GitBranchesParams) -> Result<Vec<Row>, String> {
        let rows = core_indexer::api::branches(&self.git_root(), params.parent_ref.as_deref())?;
        Ok(rows.into_iter().map(Row).collect())
    }

    /// Historical content spine for one file.
    pub fn history_of(&self, params: GitHistoryOfParams) -> Result<Row, String> {
        let root = self.root();
        if !core_indexer::git_graph::is_git_root(&root) {
            return Err(
                "EngineError: history_of needs a Git repository — the Macrame ledger was removed in Phase 3"
                    .to_string(),
            );
        }
        core_indexer::api::history_of_git(&root, &params.file).map(Row)
    }

    // ── Git writes (plan phases 2 and 4) ───────────────────────────────

    /// Rich Git diagnostics: branch, dirty set, marks/checkpoints, gate.
    pub fn git_status(&self, _params: GitStatusParams) -> Result<Row, String> {
        self.with_git(core_indexer::api::git_status).map(Row)
    }

    /// Initialize a repository at a path (defaults to this project root).
    pub fn git_init(&self, params: GitInitParams) -> Result<Row, String> {
        let path = params.path.unwrap_or_else(|| self.git_root());
        self.with_git(|_| {
            core_indexer::api::git_init(&path, params.default_branch.as_deref(), params.dry_run)
        })
        .map(Row)
    }

    pub fn git_branch_create(&self, params: GitBranchCreateParams) -> Result<Row, String> {
        self.with_git(|root| {
            core_indexer::api::git_branch_create(
                root,
                &params.name,
                params.start_point.as_deref(),
                params.force,
                params.dry_run,
            )
        })
        .map(Row)
    }

    pub fn git_branch_rename(&self, params: GitBranchRenameParams) -> Result<Row, String> {
        self.with_git(|root| {
            core_indexer::api::git_branch_rename(
                root,
                &params.old,
                &params.new,
                params.force,
                params.dry_run,
            )
        })
        .map(Row)
    }

    pub fn git_branch_delete(&self, params: GitBranchDeleteParams) -> Result<Row, String> {
        self.with_git(|root| {
            core_indexer::api::git_branch_delete(root, &params.name, params.force, params.dry_run)
        })
        .map(Row)
    }

    pub fn git_tags(&self, _params: GitListParams) -> Result<Vec<Row>, String> {
        let rows = core_indexer::api::git_tag_list(&self.git_root())?;
        Ok(rows.into_iter().map(Row).collect())
    }

    pub fn git_tag_create(&self, params: GitTagCreateParams) -> Result<Row, String> {
        self.with_git(|root| {
            core_indexer::api::git_tag_create(
                root,
                &params.name,
                params.target.as_deref(),
                params.message.as_deref(),
                params.force,
                params.dry_run,
            )
        })
        .map(Row)
    }

    pub fn git_tag_delete(&self, params: GitNamedDeleteParams) -> Result<Row, String> {
        self.with_git(|root| core_indexer::api::git_tag_delete(root, &params.name, params.dry_run))
            .map(Row)
    }

    pub fn git_marks(&self, _params: GitListParams) -> Result<Vec<Row>, String> {
        let rows = core_indexer::api::git_mark_list(&self.git_root())?;
        Ok(rows.into_iter().map(Row).collect())
    }

    pub fn git_mark_create(&self, params: GitMarkCreateParams) -> Result<Row, String> {
        self.with_git(|root| {
            core_indexer::api::git_mark_create(
                root,
                &params.name,
                params.target.as_deref(),
                params.message.as_deref(),
                params.force,
                params.dry_run,
            )
        })
        .map(Row)
    }

    pub fn git_mark_resolve(&self, params: GitNamedParams) -> Result<Row, String> {
        core_indexer::api::git_mark_resolve(&self.git_root(), &params.name).map(Row)
    }

    pub fn git_mark_delete(&self, params: GitNamedDeleteParams) -> Result<Row, String> {
        self.with_git(|root| core_indexer::api::git_mark_delete(root, &params.name, params.dry_run))
            .map(Row)
    }

    pub fn git_checkpoints(&self, _params: GitListParams) -> Result<Vec<Row>, String> {
        let rows = core_indexer::api::git_checkpoint_list(&self.git_root())?;
        Ok(rows.into_iter().map(Row).collect())
    }

    pub fn git_checkpoint_create(&self, params: GitCheckpointCreateParams) -> Result<Row, String> {
        self.with_git(|root| {
            core_indexer::api::git_checkpoint_create(
                root,
                params.id.as_deref(),
                params.message.as_deref(),
                params.dry_run,
            )
        })
        .map(Row)
    }

    pub fn git_checkpoint_delete(&self, params: GitCheckpointDeleteParams) -> Result<Row, String> {
        self.with_git(|root| {
            core_indexer::api::git_checkpoint_delete(root, &params.id, params.dry_run)
        })
        .map(Row)
    }

    pub fn git_checkpoint_prune(&self, params: GitCheckpointPruneParams) -> Result<Row, String> {
        self.with_git(|root| {
            core_indexer::api::git_checkpoint_prune(root, params.keep, params.dry_run)
        })
        .map(Row)
    }

    pub fn git_commit(&self, params: GitCommitParams) -> Result<Row, String> {
        self.with_git(|root| {
            core_indexer::api::git_commit(root, &params.message, params.paths, params.dry_run)
        })
        .map(Row)
    }

    pub fn git_switch(&self, params: GitSwitchParams) -> Result<Row, String> {
        self.with_git(|root| {
            core_indexer::api::git_switch(
                root,
                &params.branch,
                params.keep_dirty,
                params.create,
                params.start_point.as_deref(),
                params.dry_run,
            )
        })
        .map(Row)
    }

    pub fn git_merge(&self, params: GitMergeParams) -> Result<Row, String> {
        self.with_git(|root| {
            core_indexer::api::git_merge(
                root,
                &params.target,
                params.message.as_deref(),
                params.dry_run,
            )
        })
        .map(Row)
    }

    pub fn git_reset_soft(&self, params: GitResetSoftParams) -> Result<Row, String> {
        self.with_git(|root| {
            core_indexer::api::git_reset_soft(root, &params.target, params.dry_run)
        })
        .map(Row)
    }

    pub fn git_cherry_pick(&self, params: GitCherryPickParams) -> Result<Row, String> {
        self.with_git(|root| core_indexer::api::git_cherry_pick(root, &params.rev, params.dry_run))
            .map(Row)
    }

    pub fn git_revert(&self, params: GitRevertParams) -> Result<Row, String> {
        self.with_git(|root| core_indexer::api::git_revert(root, &params.rev, params.dry_run))
            .map(Row)
    }

    pub fn git_rebase(&self, params: GitRebaseParams) -> Result<Row, String> {
        self.with_git(|root| {
            core_indexer::api::git_rebase(root, &params.onto, params.flatten, params.dry_run)
        })
        .map(Row)
    }

    pub fn git_reset_hard(&self, params: GitResetHardParams) -> Result<Row, String> {
        self.with_git(|root| {
            core_indexer::api::git_reset_hard(root, &params.target, params.dry_run)
        })
        .map(Row)
    }

    pub fn git_clean(&self, params: GitCleanParams) -> Result<Row, String> {
        self.with_git(|root| {
            core_indexer::api::git_clean(root, params.include_ignored, params.force, params.dry_run)
        })
        .map(Row)
    }

    pub fn git_checkpoint_restore(
        &self,
        params: GitCheckpointRestoreParams,
    ) -> Result<Row, String> {
        self.with_git(|root| {
            core_indexer::api::git_checkpoint_restore(root, &params.id, params.dry_run)
        })
        .map(Row)
    }

    pub fn git_stashes(&self, _params: GitListParams) -> Result<Vec<Row>, String> {
        let rows = core_indexer::api::git_stash_list(&self.git_root())?;
        Ok(rows.into_iter().map(Row).collect())
    }

    pub fn git_stash_push(&self, params: GitStashPushParams) -> Result<Row, String> {
        self.with_git(|root| {
            core_indexer::api::git_stash_push(root, params.message.as_deref(), params.dry_run)
        })
        .map(Row)
    }

    pub fn git_stash_apply(&self, params: GitStashRefParams) -> Result<Row, String> {
        self.with_git(|root| {
            core_indexer::api::git_stash_apply(root, params.id.as_deref(), params.dry_run)
        })
        .map(Row)
    }

    pub fn git_stash_pop(&self, params: GitStashRefParams) -> Result<Row, String> {
        self.with_git(|root| {
            core_indexer::api::git_stash_pop(root, params.id.as_deref(), params.dry_run)
        })
        .map(Row)
    }

    pub fn git_stash_drop(&self, params: GitStashRefParams) -> Result<Row, String> {
        self.with_git(|root| {
            core_indexer::api::git_stash_drop(root, params.id.as_deref(), params.dry_run)
        })
        .map(Row)
    }

    /// Typed semantic PR brief for this project.
    pub fn pr_brief_typed(
        &self,
        params: PrBriefParams,
    ) -> Result<core_indexer::workflow::PrBrief, String> {
        let (root, settings) = self.settings();
        core_indexer::workflow::build_pr_brief_with_config(
            &root,
            &params,
            &settings.config,
            settings.fingerprint,
        )
    }

    /// Semantic PR brief for this project (`schema_version = 1`).
    pub fn pr_brief(&self, params: PrBriefParams) -> Result<Row, String> {
        self.pr_brief_typed(params)?.to_json().map(Row)
    }

    /// Deterministic Markdown rendering of the semantic PR brief.
    pub fn pr_brief_markdown(&self, params: PrBriefParams) -> Result<String, String> {
        Ok(self.pr_brief_typed(params)?.to_markdown())
    }

    /// Typed pre-PR policy gate for this project.
    pub fn pr_check_typed(
        &self,
        params: PrCheckParams,
    ) -> Result<core_indexer::workflow::PrCheckReport, String> {
        let (root, settings) = self.settings();
        core_indexer::workflow::build_pr_check_with_config(
            &root,
            &params,
            &settings.config,
            settings.fingerprint,
        )
    }

    /// Pre-PR policy gate as a JSON row (`schema_version = 1`).
    pub fn pr_check(&self, params: PrCheckParams) -> Result<Row, String> {
        self.pr_check_typed(params)?.to_json().map(Row)
    }

    /// Plain-text pre-PR policy gate.
    pub fn pr_check_text(&self, params: PrCheckParams) -> Result<String, String> {
        Ok(self.pr_check_typed(params)?.to_text())
    }

    /// Typed symbol-anchored issue draft for this project.
    pub fn issue_draft_typed(
        &self,
        params: IssueDraftParams,
    ) -> Result<core_indexer::workflow::IssueDraft, String> {
        let (root, settings) = self.settings();
        core_indexer::workflow::build_issue_draft_with_config(
            &root,
            &params,
            &settings.config,
            settings.fingerprint,
        )
    }

    /// Issue draft as a JSON row (`schema_version = 1`).
    pub fn issue_draft(&self, params: IssueDraftParams) -> Result<Row, String> {
        self.issue_draft_typed(params)?.to_json().map(Row)
    }

    /// Deterministic Markdown rendering of the issue draft.
    pub fn issue_draft_markdown(&self, params: IssueDraftParams) -> Result<String, String> {
        let compact = params.compact;
        let draft = self.issue_draft_typed(params)?;
        Ok(if compact {
            draft.to_markdown_compact()
        } else {
            draft.to_markdown()
        })
    }

    /// File a symbol-anchored issue on GitHub through the `gh` CLI.
    ///
    /// Only reports what it would file unless `params.dry_run` is `false`,
    /// which needs `[github].allow_create` in this project's settings.
    pub fn issue_create_typed(
        &self,
        params: IssueCreateParams,
    ) -> Result<core_indexer::workflow::FilingReport, String> {
        let (root, settings) = self.settings();
        core_indexer::workflow::create_issue_with_config(
            &root,
            &params,
            &settings.config,
            settings.fingerprint,
        )
    }

    /// [`Project::issue_create_typed`] as a JSON row (`schema_version = 1`).
    pub fn issue_create(&self, params: IssueCreateParams) -> Result<Row, String> {
        self.issue_create_typed(params)?.to_json().map(Row)
    }

    /// Open a pull request on GitHub through the `gh` CLI, with the semantic
    /// brief as its description.
    ///
    /// Only reports what it would open unless `params.dry_run` is `false`,
    /// which needs `[github].allow_create` in this project's settings and a
    /// branch that is already pushed.
    pub fn pr_create_typed(
        &self,
        params: PrCreateParams,
    ) -> Result<core_indexer::workflow::FilingReport, String> {
        let (root, settings) = self.settings();
        core_indexer::workflow::create_pr_with_config(
            &root,
            &params,
            &settings.config,
            settings.fingerprint,
        )
    }

    /// [`Project::pr_create_typed`] as a JSON row (`schema_version = 1`).
    pub fn pr_create(&self, params: PrCreateParams) -> Result<Row, String> {
        self.pr_create_typed(params)?.to_json().map(Row)
    }

    /// Typed findings-to-issue export for this project.
    pub fn issue_from_diff_typed(
        &self,
        params: IssueFromDiffParams,
    ) -> Result<core_indexer::workflow::IssueFromDiffReport, String> {
        let (root, settings) = self.settings();
        core_indexer::workflow::build_issue_from_diff_with_config(
            &root,
            &params,
            &settings.config,
            settings.fingerprint,
        )
    }

    /// Findings-to-issue export as a JSON row (`schema_version = 1`).
    pub fn issue_from_diff(&self, params: IssueFromDiffParams) -> Result<Row, String> {
        self.issue_from_diff_typed(params)?.to_json().map(Row)
    }

    /// Deterministic Markdown rendering of the findings-to-issue export.
    pub fn issue_from_diff_markdown(&self, params: IssueFromDiffParams) -> Result<String, String> {
        let compact = params.draft.compact;
        let report = self.issue_from_diff_typed(params)?;
        Ok(if compact {
            report.to_markdown_compact()
        } else {
            report.to_markdown()
        })
    }

    /// Observe Git state and invalidate the disposable cache on movement.
    pub fn git_sync_state(&self, _params: GitSyncParams) -> Result<Row, String> {
        core_indexer::api::git_sync_state(&self.git_root()).map(Row)
    }
}

/// Options for [`Project::pr_brief`] (re-exported from the workflow core).
pub type PrBriefParams = core_indexer::workflow::PrBriefOptions;

/// Options for [`Project::pr_check`].
pub type PrCheckParams = core_indexer::workflow::PrCheckOptions;

/// Options for [`Project::issue_draft`].
pub type IssueDraftParams = core_indexer::workflow::IssueDraftOptions;

/// Options for [`Project::issue_create`].
pub type IssueCreateParams = core_indexer::workflow::IssueCreateOptions;

/// Options for [`Project::pr_create`].
pub type PrCreateParams = core_indexer::workflow::PrCreateOptions;

/// Options for [`Project::issue_from_diff`].
pub type IssueFromDiffParams = core_indexer::workflow::IssueFromDiffOptions;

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

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct LspStatusParams {}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct LspDefinitionParams {
    pub language: String,
    pub path: String,
    pub line: u32,
    pub column: u32,
}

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

// ── Git read/write parameter types ──────────────────────────────────────

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct GitHeadParams {}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct GitIsCleanParams {}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct GitBlameParams {
    pub file: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct GitDiffParams {
    pub old: Option<String>,
    pub new: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct GitBranchesParams {
    pub parent_ref: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct GitHistoryOfParams {
    pub file: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct GitStatusParams {}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct GitInitParams {
    pub path: Option<String>,
    pub default_branch: Option<String>,
    pub dry_run: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct GitBranchCreateParams {
    pub name: String,
    pub start_point: Option<String>,
    pub force: bool,
    pub dry_run: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct GitBranchRenameParams {
    pub old: String,
    pub new: String,
    pub force: bool,
    pub dry_run: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct GitBranchDeleteParams {
    pub name: String,
    pub force: bool,
    pub dry_run: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct GitListParams {}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct GitTagCreateParams {
    pub name: String,
    pub target: Option<String>,
    pub message: Option<String>,
    pub force: bool,
    pub dry_run: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct GitNamedDeleteParams {
    pub name: String,
    pub dry_run: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct GitNamedParams {
    pub name: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct GitMarkCreateParams {
    pub name: String,
    pub target: Option<String>,
    pub message: Option<String>,
    pub force: bool,
    pub dry_run: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct GitCheckpointCreateParams {
    pub id: Option<String>,
    pub message: Option<String>,
    pub dry_run: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct GitCheckpointDeleteParams {
    pub id: String,
    pub dry_run: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct GitCheckpointPruneParams {
    pub keep: usize,
    pub dry_run: bool,
}

impl Default for GitCheckpointPruneParams {
    fn default() -> Self {
        Self {
            keep: 5,
            dry_run: false,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct GitCommitParams {
    pub message: String,
    pub paths: Option<Vec<String>>,
    pub dry_run: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct GitSwitchParams {
    pub branch: String,
    pub keep_dirty: bool,
    pub create: bool,
    pub start_point: Option<String>,
    pub dry_run: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct GitMergeParams {
    pub target: String,
    pub message: Option<String>,
    pub dry_run: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct GitResetSoftParams {
    pub target: String,
    pub dry_run: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct GitCherryPickParams {
    pub rev: String,
    pub dry_run: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct GitRevertParams {
    pub rev: String,
    pub dry_run: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct GitRebaseParams {
    pub onto: String,
    pub flatten: bool,
    pub dry_run: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct GitResetHardParams {
    pub target: String,
    pub dry_run: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct GitCleanParams {
    pub include_ignored: bool,
    pub force: bool,
    pub dry_run: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct GitCheckpointRestoreParams {
    pub id: String,
    pub dry_run: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct GitStashPushParams {
    pub message: Option<String>,
    pub dry_run: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct GitStashRefParams {
    pub id: Option<String>,
    pub dry_run: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct GitSyncParams {}

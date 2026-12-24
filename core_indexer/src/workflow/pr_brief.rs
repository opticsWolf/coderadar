//! Semantic PR brief: graph delta, public-surface changes, blast-radius
//! ranking, call-graph delta and entity-scoped reviewer suggestions.
//!
//! The output is offline and forge-agnostic. Every list is sorted
//! deterministically before serialization; Markdown is rendered from the
//! same typed struct the JSON contract serializes.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::git_graph::GitProjection;
use crate::git_history::GitHistory;
use crate::types::{
    Class, Constant, Function, Language, ProjectedGraph, ResolvedCall, Route, TypeAlias,
    UnresolvedRef,
};
use crate::workflow::WORKFLOW_SCHEMA_VERSION;

/// Options controlling [`build_pr_brief`].
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct PrBriefOptions {
    /// Base revision; defaults to the repository default branch (main/master,
    /// then the checked-out branch, then the first local branch).
    pub base: Option<String>,
    /// Head revision; defaults to `HEAD`. Cannot be combined with `worktree`.
    pub head: Option<String>,
    /// Diff the working tree (including uncommitted edits and untracked
    /// non-ignored files) against the base merge-base.
    pub worktree: bool,
    /// Per-collection cap; sorted lists are truncated and `truncated=true`
    /// when anything is omitted.
    pub max_items: usize,
    /// Maximum number of reviewers returned (default 3).
    pub reviewer_limit: usize,
    /// Number of recent file-history commits considered per touched file.
    pub history_limit: usize,
    /// Include author emails in reviewer suggestions (default false: names
    /// only, so bodies are safe to paste into public issues/PRs).
    pub include_emails: bool,
    /// Author names or emails to omit (case-insensitive).
    pub exclude_authors: Vec<String>,
    /// Include bot-looking authors (default false).
    pub include_bots: bool,
}

impl Default for PrBriefOptions {
    fn default() -> Self {
        Self {
            base: None,
            head: None,
            worktree: false,
            max_items: 200,
            reviewer_limit: 3,
            history_limit: 10,
            include_emails: false,
            exclude_authors: Vec::new(),
            include_bots: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PrBrief {
    pub schema_version: u32,
    pub base_ref: String,
    pub head_ref: String,
    /// Merge-base commit actually used as the base tree.
    pub base_commit: String,
    /// Head commit (HEAD's commit when `worktree` is true).
    pub head_commit: String,
    pub worktree: bool,
    pub summary: PrBriefSummary,
    pub entity_delta: EntityDelta,
    pub public_surface: Vec<PublicSurfaceChange>,
    pub blast_radius: Vec<BlastRadiusEntry>,
    pub graph_delta: GraphDelta,
    pub reviewers: Vec<ReviewerSuggestion>,
    pub truncated: bool,
    pub truncation: PrBriefTruncation,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PrBriefSummary {
    pub entity_counts: EntityDeltaCounts,
    pub public_surface_count: usize,
    pub blast_radius_count: usize,
    pub reviewer_count: usize,
    pub changed_files: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct EntityDeltaCounts {
    pub added: usize,
    pub modified: usize,
    pub removed: usize,
    pub renamed: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct EntityDelta {
    pub added: Vec<EntityDeltaEntry>,
    pub modified: Vec<EntityDeltaEntry>,
    pub removed: Vec<EntityDeltaEntry>,
    pub renamed: Vec<RenamedEntityEntry>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EntityDeltaEntry {
    pub id: String,
    pub kind: String,
    pub name: String,
    pub file: String,
    pub module: String,
    pub package: String,
    pub line: usize,
    pub end_line: usize,
    pub public: bool,
    pub signature: Option<String>,
    pub signature_changed: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RenamedEntityEntry {
    pub before_id: String,
    pub after_id: String,
    pub kind: String,
    pub name: String,
    pub file_before: String,
    pub file_after: String,
    pub module: String,
    pub package: String,
    pub line: usize,
    pub end_line: usize,
    pub public: bool,
    pub signature: Option<String>,
    pub signature_changed: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PublicSurfaceChange {
    pub change: String,
    pub id: String,
    pub before_id: Option<String>,
    pub kind: String,
    pub name: String,
    pub file: String,
    pub line: usize,
    pub before_signature: Option<String>,
    pub after_signature: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BlastRadiusEntry {
    pub id: String,
    pub kind: String,
    pub name: String,
    pub file: String,
    pub line: usize,
    pub end_line: usize,
    pub public: bool,
    pub fan_in: usize,
    pub lsp_verified_callers: usize,
    pub heuristic_callers: usize,
    pub score: f64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct GraphDelta {
    pub new_cross_module_edges: Vec<GraphEdge>,
    pub new_cycles: Vec<Vec<String>>,
    pub confidence_drops: Vec<ConfidenceDrop>,
    pub new_unresolved_calls: Vec<UnresolvedCallChange>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GraphEdge {
    pub caller_id: String,
    pub caller_name: String,
    pub caller_file: String,
    pub callee_id: String,
    pub callee_name: String,
    pub callee_file: String,
    pub confidence: f64,
    pub provenance: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConfidenceDrop {
    pub caller_id: String,
    pub caller_file: String,
    pub callee_id: String,
    pub callee_name: String,
    pub from_confidence: f64,
    pub to_confidence: f64,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UnresolvedCallChange {
    pub caller_id: String,
    pub caller_file: String,
    pub name: String,
    pub path: Vec<String>,
    pub line: usize,
    pub col: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReviewerSuggestion {
    pub author: String,
    pub email: Option<String>,
    pub score: f64,
    pub commits: usize,
    pub lines: usize,
    pub entities: Vec<String>,
    pub last_active: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PrBriefTruncation {
    pub max_items: usize,
    pub entities_total: usize,
    pub entities_shown: usize,
    pub public_surface_total: usize,
    pub public_surface_shown: usize,
    pub blast_radius_total: usize,
    pub blast_radius_shown: usize,
    pub graph_items_total: usize,
    pub graph_items_shown: usize,
    pub reviewers_total: usize,
    pub reviewers_shown: usize,
}

impl PrBrief {
    /// The stable JSON value all programmatic fronts return.
    pub fn to_json(&self) -> Result<Value, String> {
        serde_json::to_value(self).map_err(|error| format!("EngineError: pr brief JSON: {error}"))
    }

    /// Deterministic Markdown suitable for a PR body or `gh`/`glab` piping.
    pub fn to_markdown(&self) -> String {
        render_markdown(self)
    }
}

/// Build a PR brief using the process's active configuration.
pub fn build_pr_brief(root: &Path, options: &PrBriefOptions) -> Result<PrBrief, String> {
    let config = crate::active_config();
    let fingerprint = crate::cache::config_fingerprint();
    build_pr_brief_with_config(root, options, &config, fingerprint)
}

/// Build a PR brief with an explicit configuration and cache fingerprint.
pub fn build_pr_brief_with_config(
    root: &Path,
    options: &PrBriefOptions,
    config: &crate::graph::GraphConfig,
    fingerprint: [u8; 32],
) -> Result<PrBrief, String> {
    if options.max_items == 0 {
        return Err("InvalidRequest: max_items must be at least 1".to_string());
    }
    let head_option = options
        .head
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    if options.worktree && head_option.is_some() {
        return Err(
            "InvalidRequest: --worktree cannot be combined with an explicit head revision"
                .to_string(),
        );
    }
    let hist = GitHistory::open(root)
        .map_err(|error| format!("InvalidRequest: pr brief needs a Git repository: {error}"))?;
    let repo = hist.repo();
    let head_spec = head_option.unwrap_or("HEAD");
    let head_oid = resolve_commit(repo, head_spec)?;
    let base_ref = match options
        .base
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        Some(explicit) => explicit.to_string(),
        None => default_base_ref(root, repo)?,
    };
    let base_oid = resolve_commit(repo, &base_ref)?;
    let merge_base = repo
        .merge_base(base_oid, head_oid)
        .ok()
        .flatten()
        .map(|id| id.detach())
        .unwrap_or(base_oid);
    let base_projection =
        crate::git_graph::projection_for_commit_with_config(root, merge_base, config, fingerprint)?;
    let head_projection = if options.worktree {
        crate::git_graph::projection_for_worktree_with_config(root, config, fingerprint)?
    } else {
        crate::git_graph::projection_for_commit_with_config(root, head_oid, config, fingerprint)?
    };

    let mut base_reader = SourceReader::new(root, &hist, &base_projection, false);
    let mut head_reader = SourceReader::new(root, &hist, &head_projection, options.worktree);
    let base_records = collect_entity_records(&base_projection.graph, &mut base_reader);
    let head_records = collect_entity_records(&head_projection.graph, &mut head_reader);

    let delta = diff_entity_records(&base_records, &head_records);
    let public_surface = public_surface_changes(&base_records, &head_records, &delta);
    let blast_radius = blast_radius_entries(&head_projection.graph, &delta);
    let (graph_delta, graph_items_total) = graph_delta(
        &base_projection.graph,
        &head_projection.graph,
        options.max_items,
    );
    let reviewed_entities = reviewer_entities(&delta);
    let (reviewers, reviewers_total) = reviewer_suggestions(
        root,
        repo,
        &hist,
        &head_projection,
        head_oid,
        &reviewed_entities,
        options,
    )?;

    let entity_totals = EntityDeltaCounts {
        added: delta.added.len(),
        modified: delta.modified.len(),
        removed: delta.removed.len(),
        renamed: delta.renamed.len(),
    };
    let mut changed_files: BTreeSet<String> = BTreeSet::new();
    for entry in delta
        .added
        .iter()
        .chain(&delta.modified)
        .chain(&delta.removed)
    {
        changed_files.insert(entry.file.clone());
    }
    for entry in &delta.renamed {
        changed_files.insert(entry.file_after.clone());
        changed_files.insert(entry.file_before.clone());
    }
    let changed_files: Vec<String> = changed_files.into_iter().collect();

    let cap = options.max_items;
    let mut entity_delta = delta;
    sort_entity_delta(&mut entity_delta);
    let entities_total = entity_delta.added.len()
        + entity_delta.modified.len()
        + entity_delta.removed.len()
        + entity_delta.renamed.len();
    entity_delta.added.truncate(cap);
    entity_delta.modified.truncate(cap);
    entity_delta.removed.truncate(cap);
    entity_delta.renamed.truncate(cap);
    let entities_shown = entity_delta.added.len()
        + entity_delta.modified.len()
        + entity_delta.removed.len()
        + entity_delta.renamed.len();

    let mut public_surface = public_surface;
    public_surface.sort_by(|a, b| {
        (&a.file, a.line, &a.change, &a.id).cmp(&(&b.file, b.line, &b.change, &b.id))
    });
    let public_surface_total = public_surface.len();
    public_surface.truncate(cap);
    let public_surface_shown = public_surface.len();

    let mut blast_radius = blast_radius;
    blast_radius.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| b.fan_in.cmp(&a.fan_in))
            .then_with(|| a.id.cmp(&b.id))
    });
    let blast_radius_total = blast_radius.len();
    blast_radius.truncate(cap);
    let blast_radius_shown = blast_radius.len();

    let graph_items_shown = graph_delta.new_cross_module_edges.len()
        + graph_delta.new_cycles.len()
        + graph_delta.confidence_drops.len()
        + graph_delta.new_unresolved_calls.len();

    let reviewers_shown = reviewers.len();
    let truncated = entities_shown < entities_total
        || public_surface_shown < public_surface_total
        || blast_radius_shown < blast_radius_total
        || graph_items_shown < graph_items_total
        || reviewers_shown < reviewers_total;

    Ok(PrBrief {
        schema_version: WORKFLOW_SCHEMA_VERSION,
        base_ref: base_ref.clone(),
        head_ref: if options.worktree {
            "worktree".to_string()
        } else {
            head_spec.to_string()
        },
        base_commit: merge_base.to_string(),
        head_commit: head_oid.to_string(),
        worktree: options.worktree,
        summary: PrBriefSummary {
            entity_counts: entity_totals,
            public_surface_count: public_surface_total,
            blast_radius_count: blast_radius_total,
            reviewer_count: reviewers_total,
            changed_files,
        },
        entity_delta,
        public_surface,
        blast_radius,
        graph_delta,
        reviewers,
        truncated,
        truncation: PrBriefTruncation {
            max_items: cap,
            entities_total,
            entities_shown,
            public_surface_total,
            public_surface_shown,
            blast_radius_total,
            blast_radius_shown,
            graph_items_total,
            graph_items_shown,
            reviewers_total,
            reviewers_shown,
        },
    })
}

pub(crate) fn resolve_commit(repo: &gix::Repository, rev: &str) -> Result<gix::ObjectId, String> {
    let id = repo
        .rev_parse_single(gix::bstr::BStr::new(rev))
        .map_err(|_| format!("InvalidRequest: unknown revision {rev:?}"))?;
    let object = id
        .object()
        .map_err(|error| format!("EngineError: cannot read revision {rev:?}: {error}"))?;
    let commit = object
        .peel_to_commit()
        .map_err(|_| format!("InvalidRequest: revision {rev:?} does not name a commit"))?;
    Ok(commit.id)
}

pub(crate) fn default_base_ref(root: &Path, repo: &gix::Repository) -> Result<String, String> {
    let branches = crate::fs::git::list_branches(&root.to_string_lossy()).unwrap_or_default();
    for candidate in ["main", "master"] {
        if branches.iter().any(|name| name == candidate) {
            return Ok(candidate.to_string());
        }
    }
    if let Ok(head) = crate::fs::git::head_info(&root.to_string_lossy()) {
        if let Some(branch) = head.branch {
            if !branch.is_empty() {
                return Ok(branch);
            }
        }
    }
    if let Some(first) = branches.into_iter().next() {
        return Ok(first);
    }
    if repo.head().is_ok() {
        // Detached/unborn edge: HEAD still names a valid revision when born.
        if repo.rev_parse_single("HEAD").is_ok() {
            return Ok("HEAD".to_string());
        }
    }
    Err("InvalidRequest: cannot determine a default base branch; pass base explicitly".to_string())
}

pub(crate) struct SourceReader<'a> {
    pub(crate) root: &'a Path,
    pub(crate) hist: &'a GitHistory,
    pub(crate) projection: &'a GitProjection,
    pub(crate) worktree: bool,
    pub(crate) cache: HashMap<String, Option<Vec<u8>>>,
}

impl<'a> SourceReader<'a> {
    pub(crate) fn new(
        root: &'a Path,
        hist: &'a GitHistory,
        projection: &'a GitProjection,
        worktree: bool,
    ) -> Self {
        Self {
            root,
            hist,
            projection,
            worktree,
            cache: HashMap::new(),
        }
    }

    pub(crate) fn read(&mut self, path: &str) -> Option<Vec<u8>> {
        let key = path.replace('\\', "/");
        if let Some(cached) = self.cache.get(&key) {
            return cached.clone();
        }
        let value = if self.worktree {
            std::fs::read(self.root.join(&key)).ok()
        } else {
            self.projection
                .file_for(&key)
                .and_then(|meta| self.hist.blob(meta.blob.oid).ok())
        };
        self.cache.insert(key, value.clone());
        value
    }
}

#[derive(Debug, Clone)]
pub(crate) struct EntityRecord {
    pub(crate) id: String,
    pub(crate) kind: String,
    pub(crate) name: String,
    pub(crate) file: String,
    pub(crate) module: String,
    pub(crate) package: String,
    pub(crate) line: usize,
    pub(crate) end_line: usize,
    pub(crate) public: bool,
    pub(crate) signature: Option<String>,
    pub(crate) shape: Option<String>,
    pub(crate) content_key: String,
    pub(crate) body_key: Option<String>,
}

pub(crate) fn file_for_entity(graph: &ProjectedGraph, id: &str) -> String {
    if let Some(function) = graph.functions.get(id) {
        if let Some(module) = graph.modules.get(&function.parent_module) {
            return module
                .path
                .to_string_lossy()
                .replace('\\', "/")
                .trim_start_matches("./")
                .to_string();
        }
    }
    if let Some(class) = graph.classes.get(id) {
        if let Some(module) = graph.modules.get(&class.parent_module) {
            return module
                .path
                .to_string_lossy()
                .replace('\\', "/")
                .trim_start_matches("./")
                .to_string();
        }
    }
    if let Some(module) = graph.modules.get(id) {
        return module
            .path
            .to_string_lossy()
            .replace('\\', "/")
            .trim_start_matches("./")
            .to_string();
    }
    if let Some(route) = graph.routes.get(id) {
        return route.file_path.replace('\\', "/");
    }
    id.split("::")
        .next()
        .unwrap_or(id)
        .replace('\\', "/")
        .trim_start_matches("./")
        .to_string()
}

fn package_for_file(file: &str) -> String {
    match file.rsplit_once('/') {
        Some((parent, _)) if !parent.is_empty() => parent.to_string(),
        _ => ".".to_string(),
    }
}

fn module_for_file(file: &str) -> String {
    format!("{file}::module")
}

fn function_signature(function: &Function) -> String {
    format!("{}{}", function.name, function_shape(function))
}

fn function_shape(function: &Function) -> String {
    let params: Vec<String> = function
        .parameters
        .iter()
        .map(|param| {
            let mut text = param.name.clone();
            if let Some(annotation) = &param.annotation {
                text.push_str(": ");
                text.push_str(annotation);
            }
            if let Some(default) = &param.default_value {
                text.push_str(" = ");
                text.push_str(default);
            }
            text
        })
        .collect();
    let mut shape = format!("({})", params.join(", "));
    if let Some(ret) = &function.return_type {
        shape.push_str(" -> ");
        shape.push_str(ret);
    }
    shape
}

fn class_signature(class: &Class) -> String {
    format!("class {}{}", class.name, class_shape(class))
}

fn class_shape(class: &Class) -> String {
    let bases: Vec<String> = class
        .bases
        .iter()
        .map(|base| {
            let path = if base.path.is_empty() {
                String::new()
            } else {
                format!("{}.", base.path.join("."))
            };
            format!("{path}{}", base.name)
        })
        .collect();
    let fields: Vec<String> = class
        .fields
        .iter()
        .map(|field| match &field.annotation {
            Some(annotation) => format!("{}: {annotation}", field.name),
            None => field.name.clone(),
        })
        .collect();
    format!(
        "({}) fields [{}] decorators [{}]",
        bases.join(", "),
        fields.join(", "),
        class.decorators.join(", ")
    )
}

fn route_signature(route: &Route) -> String {
    format!(
        "{} {} -> {} ({})",
        route.methods.join(","),
        route.pattern,
        route.handler_id,
        route.framework
    )
}

fn constant_signature(constant: &Constant) -> String {
    format!("{}{}", constant.name, constant_shape(constant))
}

fn constant_shape(constant: &Constant) -> String {
    format!(
        "{}{}",
        constant
            .annotation
            .as_ref()
            .map(|annotation| format!(": {annotation}"))
            .unwrap_or_default(),
        constant
            .default_value
            .as_ref()
            .map(|value| format!(" = {value}"))
            .unwrap_or_default()
    )
}

fn type_alias_signature(alias: &TypeAlias) -> String {
    format!("type {} = {}", alias.name, alias.target)
}

fn type_alias_shape(alias: &TypeAlias) -> String {
    format!("= {}", alias.target)
}

pub(crate) fn collect_entity_records(
    graph: &ProjectedGraph,
    reader: &mut SourceReader<'_>,
) -> BTreeMap<String, EntityRecord> {
    let mut records = BTreeMap::new();
    let mut public_cache: HashMap<String, bool> = HashMap::new();
    for (id, function) in &graph.functions {
        let file = file_for_entity(graph, id);
        let kind = if function.parent_class.is_some() {
            "method"
        } else {
            "function"
        };
        let body_key = Some(format!("{:x}", function.body_hash));
        let content_key = format!(
            "function:{:x}:{:x}",
            function.signature_hash, function.body_hash
        );
        let line = function.line;
        let end_line = function.exit_line;
        let public = is_public_entity(graph, id, reader, &mut public_cache);
        records.insert(
            id.clone(),
            EntityRecord {
                id: id.clone(),
                kind: kind.to_string(),
                name: function.name.clone(),
                package: package_for_file(&file),
                module: module_for_file(&file),
                file,
                line,
                end_line,
                public,
                signature: Some(function_signature(function)),
                shape: Some(function_shape(function)),
                content_key,
                body_key,
            },
        );
    }
    for (id, class) in &graph.classes {
        let file = file_for_entity(graph, id);
        let shape = class_shape(class);
        let content_key = format!("class:{}:{shape}", class.name);
        let body_key = reader.read(&file).and_then(|bytes| {
            let start = class.body_span.start.min(bytes.len());
            let end = class.body_span.end.min(bytes.len());
            if end > start {
                Some(crate::git_graph::blake3_hex(&bytes[start..end]))
            } else {
                None
            }
        });
        let public = is_public_entity(graph, id, reader, &mut public_cache);
        records.insert(
            id.clone(),
            EntityRecord {
                id: id.clone(),
                kind: "class".to_string(),
                name: class.name.clone(),
                package: package_for_file(&file),
                module: module_for_file(&file),
                file,
                line: class.line,
                end_line: class.exit_line,
                public,
                signature: Some(class_signature(class)),
                shape: Some(shape),
                content_key,
                body_key,
            },
        );
    }
    for (id, constant) in &graph.constants {
        let file = file_for_entity(graph, id);
        let line = reader
            .read(&file)
            .and_then(|bytes| {
                if constant.span.start <= bytes.len() {
                    Some(crate::types::line_col_at(&bytes, constant.span.start).0)
                } else {
                    None
                }
            })
            .unwrap_or(0);
        let public = is_public_entity(graph, id, reader, &mut public_cache);
        let signature = constant_signature(constant);
        let shape = constant_shape(constant);
        records.insert(
            id.clone(),
            EntityRecord {
                id: id.clone(),
                kind: "constant".to_string(),
                name: constant.name.clone(),
                package: package_for_file(&file),
                module: module_for_file(&file),
                file,
                line,
                end_line: line,
                public,
                signature: Some(signature.clone()),
                shape: Some(shape.clone()),
                content_key: format!("constant:{signature}"),
                body_key: None,
            },
        );
    }
    for (id, alias) in &graph.type_aliases {
        let file = file_for_entity(graph, id);
        let line = reader
            .read(&file)
            .and_then(|bytes| {
                if alias.span.start <= bytes.len() {
                    Some(crate::types::line_col_at(&bytes, alias.span.start).0)
                } else {
                    None
                }
            })
            .unwrap_or(0);
        let public = is_public_entity(graph, id, reader, &mut public_cache);
        let signature = type_alias_signature(alias);
        let shape = type_alias_shape(alias);
        records.insert(
            id.clone(),
            EntityRecord {
                id: id.clone(),
                kind: "type_alias".to_string(),
                name: alias.name.clone(),
                package: package_for_file(&file),
                module: module_for_file(&file),
                file,
                line,
                end_line: line,
                public,
                signature: Some(signature.clone()),
                shape: Some(shape),
                content_key: format!("type_alias:{signature}"),
                body_key: None,
            },
        );
    }
    for (id, route) in &graph.routes {
        let file = route.file_path.replace('\\', "/");
        let line = graph
            .functions
            .get(&route.handler_id)
            .map(|function| function.line)
            .unwrap_or(0);
        let signature = route_signature(route);
        let shape = format!(
            "{} -> {} ({})",
            route.methods.join(","),
            route.handler_id,
            route.framework
        );
        records.insert(
            id.clone(),
            EntityRecord {
                id: id.clone(),
                kind: "route".to_string(),
                name: route.pattern.clone(),
                package: package_for_file(&file),
                module: module_for_file(&file),
                file,
                line,
                end_line: line,
                public: true,
                signature: Some(signature.clone()),
                shape: Some(shape),
                content_key: format!("route:{signature}"),
                body_key: None,
            },
        );
    }
    records
}

fn module_of<'a>(graph: &'a ProjectedGraph, id: &str) -> Option<&'a crate::types::Module> {
    if let Some(function) = graph.functions.get(id) {
        return graph
            .modules
            .get(&function.parent_module)
            .map(|m| m.as_ref());
    }
    if let Some(class) = graph.classes.get(id) {
        return graph.modules.get(&class.parent_module).map(|m| m.as_ref());
    }
    None
}

fn declaration_prefix(
    reader: &mut SourceReader<'_>,
    file: &str,
    line: usize,
    span_start: usize,
    name_start: usize,
) -> String {
    let Some(bytes) = reader.read(file) else {
        return String::new();
    };
    let mut slice = String::new();
    if span_start < name_start && name_start <= bytes.len() {
        slice = String::from_utf8_lossy(&bytes[span_start..name_start]).into_owned();
    } else if line > 0 {
        let mut current_line = 1usize;
        let mut start = 0usize;
        for (index, byte) in bytes.iter().enumerate() {
            if *byte == b'\n' {
                if current_line == line {
                    break;
                }
                current_line += 1;
                start = index + 1;
            }
        }
        let end = bytes[start.min(bytes.len())..]
            .iter()
            .position(|byte| *byte == b'\n')
            .map(|offset| start + offset)
            .unwrap_or(bytes.len());
        let start = start.min(bytes.len());
        slice = String::from_utf8_lossy(&bytes[start..end.min(bytes.len())]).into_owned();
    }
    slice
}

fn has_word(text: &str, word: &str) -> bool {
    text.split(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '_'))
        .any(|token| token == word)
}

fn contains_rust_pub(prefix: &str) -> bool {
    let bytes = prefix.as_bytes();
    for (index, _) in prefix.match_indices("pub") {
        let before_ok =
            index == 0 || !(bytes[index - 1].is_ascii_alphanumeric() || bytes[index - 1] == b'_');
        let after = index + 3;
        let after_ok =
            after >= bytes.len() || !(bytes[after].is_ascii_alphanumeric() || bytes[after] == b'_');
        if !before_ok || !after_ok {
            continue;
        }
        let mut cursor = after;
        while cursor < bytes.len() && bytes[cursor].is_ascii_whitespace() {
            cursor += 1;
        }
        if cursor < bytes.len() && bytes[cursor] == b'(' {
            // `pub(crate)` / `pub(super)` is not the external public surface.
            continue;
        }
        return true;
    }
    false
}

fn is_public_entity(
    graph: &ProjectedGraph,
    id: &str,
    reader: &mut SourceReader<'_>,
    cache: &mut HashMap<String, bool>,
) -> bool {
    if let Some(value) = cache.get(id) {
        return *value;
    }
    let result = compute_public_entity(graph, id, reader, cache);
    cache.insert(id.to_string(), result);
    result
}

fn compute_public_entity(
    graph: &ProjectedGraph,
    id: &str,
    reader: &mut SourceReader<'_>,
    cache: &mut HashMap<String, bool>,
) -> bool {
    if let Some(route) = graph.routes.get(id) {
        let _ = route;
        return true;
    }
    let Some(module) = module_of(graph, id) else {
        return false;
    };
    let language = module.language;
    if let Some(function) = graph.functions.get(id) {
        let parent_class_public = match &function.parent_class {
            Some(class_id) => is_public_entity(graph, class_id, reader, cache),
            None => true,
        };
        if !parent_class_public {
            return false;
        }
        let is_method = function.parent_class.is_some();
        let file = file_for_entity(graph, id);
        if !is_method {
            if let Some(star) = &module.star_exports {
                if matches!(
                    language,
                    Language::Python | Language::JavaScript | Language::TypeScript
                ) {
                    return star.iter().any(|name| name == &function.name);
                }
            }
        }
        return match language {
            Language::Python => !function.name.starts_with('_') || function.name.starts_with("__"),
            Language::Rust => {
                let prefix = declaration_prefix(
                    reader,
                    &file,
                    function.line,
                    function.span.start,
                    function.name_span.start,
                );
                contains_rust_pub(&prefix)
            }
            Language::JavaScript | Language::TypeScript => {
                if is_method {
                    let prefix = declaration_prefix(
                        reader,
                        &file,
                        function.line,
                        function.span.start,
                        function.name_span.start,
                    );
                    !(prefix.contains("private")
                        || prefix.contains("protected")
                        || function.name.starts_with('#'))
                } else {
                    let prefix = declaration_prefix(
                        reader,
                        &file,
                        function.line,
                        function.span.start,
                        function.name_span.start,
                    );
                    has_word(&prefix, "export")
                }
            }
            Language::Go => function
                .name
                .chars()
                .next()
                .is_some_and(|ch| ch.is_uppercase()),
            Language::Java
            | Language::CSharp
            | Language::C
            | Language::Cpp
            | Language::Dart
            | Language::Php => {
                let prefix = declaration_prefix(
                    reader,
                    &file,
                    function.line,
                    function.span.start,
                    function.name_span.start,
                );
                has_word(&prefix, "public")
                    || (matches!(language, Language::Php)
                        && function.parent_class.is_none()
                        && !function.name.starts_with('_'))
            }
            Language::Kotlin => {
                let prefix = declaration_prefix(
                    reader,
                    &file,
                    function.line,
                    function.span.start,
                    function.name_span.start,
                );
                !(prefix.contains("private")
                    || prefix.contains("internal")
                    || prefix.contains("protected"))
            }
            Language::Swift => {
                let prefix = declaration_prefix(
                    reader,
                    &file,
                    function.line,
                    function.span.start,
                    function.name_span.start,
                );
                has_word(&prefix, "public") || has_word(&prefix, "open")
            }
            Language::Ruby => !function.name.starts_with('_'),
            _ => !function.name.starts_with('_'),
        };
    }
    if let Some(class) = graph.classes.get(id) {
        let file = file_for_entity(graph, id);
        if class.parent_class.is_none() {
            if let Some(star) = &module.star_exports {
                if matches!(
                    language,
                    Language::Python | Language::JavaScript | Language::TypeScript
                ) {
                    return star.iter().any(|name| name == &class.name);
                }
            }
        }
        return match language {
            Language::Python => !class.name.starts_with('_') || class.name.starts_with("__"),
            Language::Rust => {
                let prefix = declaration_prefix(
                    reader,
                    &file,
                    class.line,
                    class.span.start,
                    class.name_span.start,
                );
                contains_rust_pub(&prefix)
            }
            Language::JavaScript | Language::TypeScript => {
                let prefix = declaration_prefix(
                    reader,
                    &file,
                    class.line,
                    class.span.start,
                    class.name_span.start,
                );
                has_word(&prefix, "export")
            }
            Language::Go => class
                .name
                .chars()
                .next()
                .is_some_and(|ch| ch.is_uppercase()),
            Language::Java
            | Language::CSharp
            | Language::C
            | Language::Cpp
            | Language::Dart
            | Language::Php => {
                let prefix = declaration_prefix(
                    reader,
                    &file,
                    class.line,
                    class.span.start,
                    class.name_span.start,
                );
                has_word(&prefix, "public") || matches!(language, Language::Php)
            }
            Language::Kotlin => {
                let prefix = declaration_prefix(
                    reader,
                    &file,
                    class.line,
                    class.span.start,
                    class.name_span.start,
                );
                !(prefix.contains("private")
                    || prefix.contains("internal")
                    || prefix.contains("protected"))
            }
            Language::Swift => {
                let prefix = declaration_prefix(
                    reader,
                    &file,
                    class.line,
                    class.span.start,
                    class.name_span.start,
                );
                has_word(&prefix, "public") || has_word(&prefix, "open")
            }
            Language::Ruby => !class.name.starts_with('_'),
            _ => !class.name.starts_with('_'),
        };
    }
    if let Some(constant) = graph.constants.get(id) {
        let file = file_for_entity(graph, id);
        let prefix = declaration_prefix(
            reader,
            &file,
            0,
            constant.span.start,
            constant.name_span.start,
        );
        return match language {
            Language::Python => !constant.name.starts_with('_'),
            Language::Rust => contains_rust_pub(&prefix),
            Language::JavaScript | Language::TypeScript => has_word(&prefix, "export"),
            Language::Go => constant
                .name
                .chars()
                .next()
                .is_some_and(|ch| ch.is_uppercase()),
            _ => !constant.name.starts_with('_'),
        };
    }
    if let Some(alias) = graph.type_aliases.get(id) {
        let file = file_for_entity(graph, id);
        let prefix = declaration_prefix(reader, &file, 0, alias.span.start, alias.name_span.start);
        return match language {
            Language::Python => !alias.name.starts_with('_'),
            Language::Rust => contains_rust_pub(&prefix),
            Language::JavaScript | Language::TypeScript => has_word(&prefix, "export"),
            Language::Go => alias
                .name
                .chars()
                .next()
                .is_some_and(|ch| ch.is_uppercase()),
            _ => !alias.name.starts_with('_'),
        };
    }
    false
}

fn diff_entity_records(
    base: &BTreeMap<String, EntityRecord>,
    head: &BTreeMap<String, EntityRecord>,
) -> EntityDelta {
    let mut delta = EntityDelta::default();
    let base_only: BTreeMap<String, EntityRecord> = base
        .iter()
        .filter(|(id, _)| !head.contains_key(*id))
        .map(|(id, record)| (id.clone(), record.clone()))
        .collect();
    let head_only: BTreeMap<String, EntityRecord> = head
        .iter()
        .filter(|(id, _)| !base.contains_key(*id))
        .map(|(id, record)| (id.clone(), record.clone()))
        .collect();

    let paired = pair_renamed(&base_only, &head_only);
    let mut paired_base = BTreeSet::new();
    let mut paired_head = BTreeSet::new();
    for (before, after) in paired {
        paired_base.insert(before.id.clone());
        paired_head.insert(after.id.clone());
        let signature_changed = before.shape != after.shape;
        delta.renamed.push(RenamedEntityEntry {
            before_id: before.id,
            after_id: after.id.clone(),
            kind: after.kind.clone(),
            name: after.name.clone(),
            file_before: before.file.clone(),
            file_after: after.file.clone(),
            module: after.module.clone(),
            package: after.package.clone(),
            line: after.line,
            end_line: after.end_line,
            public: after.public,
            signature: after.signature.clone(),
            signature_changed,
        });
    }
    for (id, after) in head {
        if let Some(before) = base.get(id) {
            if before.content_key != after.content_key || before.shape != after.shape {
                delta.modified.push(EntityDeltaEntry {
                    id: after.id.clone(),
                    kind: after.kind.clone(),
                    name: after.name.clone(),
                    file: after.file.clone(),
                    module: after.module.clone(),
                    package: after.package.clone(),
                    line: after.line,
                    end_line: after.end_line,
                    public: after.public,
                    signature: after.signature.clone(),
                    signature_changed: before.shape != after.shape,
                });
            }
        } else if !paired_head.contains(id) {
            delta.added.push(EntityDeltaEntry {
                id: after.id.clone(),
                kind: after.kind.clone(),
                name: after.name.clone(),
                file: after.file.clone(),
                module: after.module.clone(),
                package: after.package.clone(),
                line: after.line,
                end_line: after.end_line,
                public: after.public,
                signature: after.signature.clone(),
                signature_changed: false,
            });
        }
    }
    for (id, before) in base {
        if !head.contains_key(id) && !paired_base.contains(id) {
            delta.removed.push(EntityDeltaEntry {
                id: before.id.clone(),
                kind: before.kind.clone(),
                name: before.name.clone(),
                file: before.file.clone(),
                module: before.module.clone(),
                package: before.package.clone(),
                line: before.line,
                end_line: before.end_line,
                public: before.public,
                signature: before.signature.clone(),
                signature_changed: false,
            });
        }
    }
    delta
}

fn pair_renamed(
    base_only: &BTreeMap<String, EntityRecord>,
    head_only: &BTreeMap<String, EntityRecord>,
) -> Vec<(EntityRecord, EntityRecord)> {
    let mut paired = Vec::new();
    let mut used_base = BTreeSet::new();
    let mut used_head = BTreeSet::new();
    let mut pair_by = |key_of: &dyn Fn(&EntityRecord) -> Option<String>| {
        let mut left: BTreeMap<String, Vec<&EntityRecord>> = BTreeMap::new();
        for record in base_only.values() {
            if used_base.contains(&record.id) {
                continue;
            }
            if let Some(key) = key_of(record) {
                left.entry(key).or_default().push(record);
            }
        }
        let mut right: BTreeMap<String, Vec<&EntityRecord>> = BTreeMap::new();
        for record in head_only.values() {
            if used_head.contains(&record.id) {
                continue;
            }
            if let Some(key) = key_of(record) {
                right.entry(key).or_default().push(record);
            }
        }
        for (key, left_rows) in left {
            let Some(right_rows) = right.get(&key) else {
                continue;
            };
            if left_rows.len() == 1 && right_rows.len() == 1 {
                let before = left_rows[0];
                let after = right_rows[0];
                if before.kind == after.kind
                    && !used_base.contains(&before.id)
                    && !used_head.contains(&after.id)
                {
                    used_base.insert(before.id.clone());
                    used_head.insert(after.id.clone());
                    paired.push((before.clone(), after.clone()));
                }
            }
        }
    };
    pair_by(&|record| Some(record.content_key.clone()));
    pair_by(&|record| record.body_key.clone());
    paired.sort_by(|a, b| a.1.id.cmp(&b.1.id));
    paired
}

fn public_surface_changes(
    base: &BTreeMap<String, EntityRecord>,
    head: &BTreeMap<String, EntityRecord>,
    delta: &EntityDelta,
) -> Vec<PublicSurfaceChange> {
    let mut changes = Vec::new();
    for entry in &delta.added {
        if entry.public {
            changes.push(PublicSurfaceChange {
                change: "added".to_string(),
                id: entry.id.clone(),
                before_id: None,
                kind: entry.kind.clone(),
                name: entry.name.clone(),
                file: entry.file.clone(),
                line: entry.line,
                before_signature: None,
                after_signature: entry.signature.clone(),
            });
        }
    }
    for entry in &delta.removed {
        if entry.public {
            changes.push(PublicSurfaceChange {
                change: "removed".to_string(),
                id: entry.id.clone(),
                before_id: None,
                kind: entry.kind.clone(),
                name: entry.name.clone(),
                file: entry.file.clone(),
                line: entry.line,
                before_signature: entry.signature.clone(),
                after_signature: None,
            });
        }
    }
    for entry in &delta.modified {
        let Some(before) = base.get(&entry.id) else {
            continue;
        };
        let Some(after) = head.get(&entry.id) else {
            continue;
        };
        if before.public && !after.public {
            changes.push(PublicSurfaceChange {
                change: "removed".to_string(),
                id: entry.id.clone(),
                before_id: None,
                kind: entry.kind.clone(),
                name: entry.name.clone(),
                file: entry.file.clone(),
                line: entry.line,
                before_signature: before.signature.clone(),
                after_signature: after.signature.clone(),
            });
        } else if !before.public && after.public {
            changes.push(PublicSurfaceChange {
                change: "added".to_string(),
                id: entry.id.clone(),
                before_id: None,
                kind: entry.kind.clone(),
                name: entry.name.clone(),
                file: entry.file.clone(),
                line: entry.line,
                before_signature: before.signature.clone(),
                after_signature: after.signature.clone(),
            });
        } else if before.public && after.public && before.shape != after.shape {
            changes.push(PublicSurfaceChange {
                change: "signature_changed".to_string(),
                id: entry.id.clone(),
                before_id: None,
                kind: entry.kind.clone(),
                name: entry.name.clone(),
                file: entry.file.clone(),
                line: entry.line,
                before_signature: before.signature.clone(),
                after_signature: after.signature.clone(),
            });
        }
    }
    for entry in &delta.renamed {
        let Some(before) = base.get(&entry.before_id) else {
            continue;
        };
        let Some(after) = head.get(&entry.after_id) else {
            continue;
        };
        if before.public && !after.public {
            changes.push(PublicSurfaceChange {
                change: "removed".to_string(),
                id: entry.after_id.clone(),
                before_id: Some(entry.before_id.clone()),
                kind: entry.kind.clone(),
                name: entry.name.clone(),
                file: entry.file_after.clone(),
                line: entry.line,
                before_signature: before.signature.clone(),
                after_signature: after.signature.clone(),
            });
        } else if before.public && after.public && entry.signature_changed {
            changes.push(PublicSurfaceChange {
                change: "signature_changed".to_string(),
                id: entry.after_id.clone(),
                before_id: Some(entry.before_id.clone()),
                kind: entry.kind.clone(),
                name: entry.name.clone(),
                file: entry.file_after.clone(),
                line: entry.line,
                before_signature: before.signature.clone(),
                after_signature: after.signature.clone(),
            });
        } else if after.public {
            changes.push(PublicSurfaceChange {
                change: if before.public { "renamed" } else { "added" }.to_string(),
                id: entry.after_id.clone(),
                before_id: Some(entry.before_id.clone()),
                kind: entry.kind.clone(),
                name: entry.name.clone(),
                file: entry.file_after.clone(),
                line: entry.line,
                before_signature: before.signature.clone(),
                after_signature: after.signature.clone(),
            });
        }
    }
    changes
}

fn entity_from_id<'a>(
    graph: &'a ProjectedGraph,
    id: &str,
) -> Option<(&'a str, &'a str, String, usize, usize)> {
    if let Some(function) = graph.functions.get(id) {
        let kind = if function.parent_class.is_some() {
            "method"
        } else {
            "function"
        };
        return Some((
            kind,
            function.name.as_str(),
            file_for_entity(graph, id),
            function.line,
            function.exit_line,
        ));
    }
    if let Some(class) = graph.classes.get(id) {
        return Some((
            "class",
            class.name.as_str(),
            file_for_entity(graph, id),
            class.line,
            class.exit_line,
        ));
    }
    None
}

pub(crate) fn entity_name(graph: &ProjectedGraph, id: &str) -> String {
    if let Some(function) = graph.functions.get(id) {
        return function.name.clone();
    }
    if let Some(class) = graph.classes.get(id) {
        return class.name.clone();
    }
    if let Some(route) = graph.routes.get(id) {
        return route.pattern.clone();
    }
    id.split("::").last().unwrap_or(id).to_string()
}

fn blast_radius_entries(graph: &ProjectedGraph, delta: &EntityDelta) -> Vec<BlastRadiusEntry> {
    let mut ids: BTreeMap<String, bool> = BTreeMap::new();
    for entry in &delta.modified {
        ids.insert(entry.id.clone(), entry.public);
    }
    for entry in &delta.renamed {
        ids.insert(entry.after_id.clone(), entry.public);
    }
    let mut rows = Vec::new();
    for (id, public) in ids {
        let Some((kind, name, file, line, end_line)) = entity_from_id(graph, &id) else {
            continue;
        };
        let callers: Vec<String> = graph
            .callers_by_callee
            .get(&id)
            .map(|set| set.iter().cloned().collect())
            .unwrap_or_default();
        let fan_in = callers.len();
        let mut lsp_verified = 0usize;
        for caller in &callers {
            let confidence = graph
                .call_confidence
                .get(&(caller.clone(), id.clone()))
                .copied()
                .unwrap_or(0.85);
            if confidence >= 0.999 {
                lsp_verified += 1;
            }
        }
        let heuristic = fan_in.saturating_sub(lsp_verified);
        let score = round4(lsp_verified as f64 + heuristic as f64 * 0.5);
        rows.push(BlastRadiusEntry {
            id,
            kind: kind.to_string(),
            name: name.to_string(),
            file,
            line,
            end_line,
            public,
            fan_in,
            lsp_verified_callers: lsp_verified,
            heuristic_callers: heuristic,
            score,
        });
    }
    rows
}

fn edge_provenance(confidence: f64) -> &'static str {
    if confidence >= 0.999 {
        "lsp"
    } else {
        "heuristic"
    }
}

#[derive(Clone)]
struct InternalEdge {
    caller_file: String,
    callee_file: String,
    confidence: f64,
}

fn internal_edges(graph: &ProjectedGraph) -> BTreeMap<(String, String), InternalEdge> {
    let mut edges = BTreeMap::new();
    for (caller, targets) in &graph.callees_by_caller {
        if graph.routes.contains_key(caller) {
            continue;
        }
        let Some(caller_file) = entity_file_opt(graph, caller) else {
            continue;
        };
        for callee in targets {
            if callee.starts_with("external::") {
                continue;
            }
            let Some(callee_file) = entity_file_opt(graph, callee) else {
                continue;
            };
            let confidence = graph
                .call_confidence
                .get(&(caller.clone(), callee.clone()))
                .copied()
                .unwrap_or(0.85) as f64;
            edges.insert(
                (caller.clone(), callee.clone()),
                InternalEdge {
                    caller_file: caller_file.clone(),
                    callee_file: callee_file.clone(),
                    confidence,
                },
            );
        }
    }
    edges
}

fn entity_file_opt(graph: &ProjectedGraph, id: &str) -> Option<String> {
    if graph.functions.contains_key(id) || graph.classes.contains_key(id) {
        return Some(file_for_entity(graph, id));
    }
    if let Some(route) = graph.routes.get(id) {
        return Some(route.file_path.replace('\\', "/"));
    }
    None
}

fn file_cycles(edges: &BTreeMap<(String, String), InternalEdge>) -> BTreeSet<Vec<String>> {
    let mut adjacency: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for edge in edges.values() {
        if edge.caller_file == edge.callee_file {
            continue;
        }
        adjacency
            .entry(edge.caller_file.clone())
            .or_default()
            .insert(edge.callee_file.clone());
    }
    crate::graph::cycles::strongly_connected(&adjacency, 2)
        .into_iter()
        .collect()
}

fn unresolved_calls(function: &Function) -> Vec<(String, UnresolvedRef)> {
    let mut out = Vec::new();
    for (index, call) in function.calls.iter().enumerate() {
        let unresolved = match function.resolved_calls.get(index) {
            Some(ResolvedCall::Unresolved { .. } | ResolvedCall::External(_)) => true,
            Some(_) => false,
            None => true,
        };
        if unresolved {
            out.push((unresolved_key(call), call.clone()));
        }
    }
    out
}

fn unresolved_key(call: &UnresolvedRef) -> String {
    let mut key = call.name.clone();
    if !call.path.is_empty() {
        key.push('|');
        key.push_str(&call.path.join("."));
    }
    key
}

fn graph_delta(base: &ProjectedGraph, head: &ProjectedGraph, cap: usize) -> (GraphDelta, usize) {
    let base_edges = internal_edges(base);
    let head_edges = internal_edges(head);
    let mut new_edges = Vec::new();
    for ((caller, callee), edge) in &head_edges {
        if base_edges.contains_key(&(caller.clone(), callee.clone())) {
            continue;
        }
        if edge.caller_file == edge.callee_file {
            continue;
        }
        new_edges.push(GraphEdge {
            caller_id: caller.clone(),
            caller_name: entity_name(head, caller),
            caller_file: edge.caller_file.clone(),
            callee_id: callee.clone(),
            callee_name: entity_name(head, callee),
            callee_file: edge.callee_file.clone(),
            confidence: round4(edge.confidence),
            provenance: edge_provenance(edge.confidence).to_string(),
        });
    }
    new_edges.sort_by(|a, b| (&a.caller_id, &a.callee_id).cmp(&(&b.caller_id, &b.callee_id)));
    let new_edges_total = new_edges.len();
    new_edges.truncate(cap);

    let base_cycles = file_cycles(&base_edges);
    let head_cycles = file_cycles(&head_edges);
    let mut new_cycles: Vec<Vec<String>> = head_cycles.difference(&base_cycles).cloned().collect();
    new_cycles.sort();
    let new_cycles_total = new_cycles.len();
    new_cycles.truncate(cap);

    let mut confidence_drops = Vec::new();
    for ((caller, callee), base_edge) in &base_edges {
        if !head.functions.contains_key(caller) && !head.classes.contains_key(caller) {
            continue;
        }
        let caller_file =
            entity_file_opt(head, caller).unwrap_or_else(|| base_edge.caller_file.clone());
        if let Some(head_edge) = head_edges.get(&(caller.clone(), callee.clone())) {
            if head_edge.confidence + 1e-6 < base_edge.confidence {
                confidence_drops.push(ConfidenceDrop {
                    caller_id: caller.clone(),
                    caller_file,
                    callee_id: callee.clone(),
                    callee_name: entity_name(head, callee),
                    from_confidence: round4(base_edge.confidence),
                    to_confidence: round4(head_edge.confidence),
                    reason: "confidence_decreased".to_string(),
                });
            }
        } else if let Some(caller_fn) = head.functions.get(caller) {
            let callee_name =
                if head.functions.contains_key(callee) || head.classes.contains_key(callee) {
                    entity_name(head, callee)
                } else {
                    entity_name(base, callee)
                };
            let unresolved_names: BTreeSet<String> = unresolved_calls(caller_fn)
                .into_iter()
                .map(|(_, call)| call.name)
                .collect();
            if unresolved_names.contains(&callee_name) {
                confidence_drops.push(ConfidenceDrop {
                    caller_id: caller.clone(),
                    caller_file,
                    callee_id: callee.clone(),
                    callee_name,
                    from_confidence: round4(base_edge.confidence),
                    to_confidence: 0.0,
                    reason: "resolved_to_unresolved".to_string(),
                });
            }
        }
    }
    confidence_drops.sort_by(|a, b| {
        (&a.caller_id, &a.callee_id, &a.reason).cmp(&(&b.caller_id, &b.callee_id, &b.reason))
    });
    let confidence_drops_total = confidence_drops.len();
    confidence_drops.truncate(cap);

    let mut new_unresolved = Vec::new();
    for (caller, function) in &head.functions {
        if !base.functions.contains_key(caller) {
            for (_, call) in unresolved_calls(function) {
                new_unresolved.push(unresolved_change(head, caller, &call));
            }
            continue;
        }
        let base_function = &base.functions[caller];
        let mut before: HashMap<String, usize> = HashMap::new();
        for (key, _) in unresolved_calls(base_function) {
            *before.entry(key).or_default() += 1;
        }
        let mut after: Vec<(String, UnresolvedRef)> = unresolved_calls(function);
        after.sort_by(|a, b| {
            (a.1.line, a.1.col, &a.1.name, &a.1.path)
                .cmp(&(b.1.line, b.1.col, &b.1.name, &b.1.path))
        });
        for (key, call) in after {
            if let Some(count) = before.get_mut(&key) {
                if *count > 0 {
                    *count -= 1;
                    continue;
                }
            }
            new_unresolved.push(unresolved_change(head, caller, &call));
        }
    }
    new_unresolved.sort_by(|a, b| {
        (&a.caller_id, a.line, a.col, &a.name, &a.path).cmp(&(
            &b.caller_id,
            b.line,
            b.col,
            &b.name,
            &b.path,
        ))
    });
    let new_unresolved_total = new_unresolved.len();
    new_unresolved.truncate(cap);

    let total = new_edges_total + new_cycles_total + confidence_drops_total + new_unresolved_total;
    (
        GraphDelta {
            new_cross_module_edges: new_edges,
            new_cycles,
            confidence_drops,
            new_unresolved_calls: new_unresolved,
        },
        total,
    )
}

fn unresolved_change(
    graph: &ProjectedGraph,
    caller: &str,
    call: &UnresolvedRef,
) -> UnresolvedCallChange {
    UnresolvedCallChange {
        caller_id: caller.to_string(),
        caller_file: entity_file_opt(graph, caller).unwrap_or_default(),
        name: call.name.clone(),
        path: call.path.clone(),
        line: call.line,
        col: call.col,
    }
}

fn reviewer_entities(delta: &EntityDelta) -> BTreeMap<String, f64> {
    let mut weights: BTreeMap<String, f64> = BTreeMap::new();
    for entry in &delta.modified {
        weights.insert(entry.id.clone(), 1.0);
    }
    for entry in &delta.renamed {
        weights.insert(entry.after_id.clone(), 1.0);
    }
    weights
}

pub(crate) fn round4(value: f64) -> f64 {
    (value * 10_000.0).round() / 10_000.0
}

pub(crate) fn recency_weight(timestamp_secs: i64, reference_secs: i64) -> f64 {
    let age_days = ((reference_secs - timestamp_secs).max(0) as f64) / 86_400.0;
    0.5_f64.powf(age_days / 30.0)
}

pub(crate) fn author_seconds(stamp: &str) -> i64 {
    crate::storage::parse_rfc3339_epoch_micros(stamp)
        .map(|micros| (micros / 1_000_000) as i64)
        .unwrap_or(0)
}

pub(crate) fn canonical_stamp(seconds: i64) -> String {
    crate::git_graph::format_micros_zulu(i128::from(seconds) * 1_000_000)
}

pub(crate) fn is_bot_author(name: &str, email: &str) -> bool {
    let name = name.trim().to_ascii_lowercase();
    let email = email.trim().to_ascii_lowercase();
    name.ends_with("[bot]")
        || name.ends_with(" bot")
        || name.starts_with("dependabot")
        || name.starts_with("renovate")
        || name.contains("github-actions")
        || name.contains("semantic-release")
        || email.contains("[bot]")
        || email.starts_with("dependabot")
        || email.starts_with("renovate")
}

pub(crate) fn author_excluded(
    name: &str,
    email: &str,
    options: &PrBriefOptions,
    excluded: &BTreeSet<String>,
) -> bool {
    let name_lower = name.trim().to_ascii_lowercase();
    let email_lower = email.trim().to_ascii_lowercase();
    if !excluded.is_empty() && (excluded.contains(&name_lower) || excluded.contains(&email_lower)) {
        return true;
    }
    !options.include_bots && is_bot_author(name, email)
}

#[derive(Default)]
pub(crate) struct AuthorAccum {
    pub(crate) email: Option<String>,
    pub(crate) score: f64,
    pub(crate) commits: BTreeSet<String>,
    pub(crate) lines: usize,
    pub(crate) entities: BTreeSet<String>,
    pub(crate) last_active: Option<String>,
    pub(crate) last_secs: i64,
}

impl AuthorAccum {
    pub(crate) fn touch(&mut self, commit: Option<&str>, secs: i64, stamp: String) {
        if let Some(commit) = commit {
            self.commits.insert(commit.to_string());
        }
        if self.last_active.is_none() || secs >= self.last_secs {
            self.last_secs = secs;
            self.last_active = Some(stamp);
        }
    }
}

#[derive(Clone)]
pub(crate) struct CommitMeta {
    pub(crate) email: String,
    pub(crate) seconds: i64,
    pub(crate) stamp: String,
}

pub(crate) fn commit_meta(
    repo: &gix::Repository,
    sha: &str,
    fallback_stamp: Option<&str>,
) -> CommitMeta {
    if let Ok(oid) = gix::ObjectId::from_hex(sha.as_bytes()) {
        if let Ok(commit) = repo.find_commit(oid) {
            if let Ok(author) = commit.author() {
                let seconds = author
                    .time()
                    .map(|time| time.seconds)
                    .unwrap_or_else(|_| fallback_stamp.map(author_seconds).unwrap_or(0));
                return CommitMeta {
                    email: author.email.to_string(),
                    seconds,
                    stamp: canonical_stamp(seconds),
                };
            }
        }
    }
    let seconds = fallback_stamp.map(author_seconds).unwrap_or(0);
    CommitMeta {
        email: String::new(),
        seconds,
        stamp: canonical_stamp(seconds),
    }
}

fn reviewer_suggestions(
    root: &Path,
    repo: &gix::Repository,
    hist: &GitHistory,
    head_projection: &GitProjection,
    head_oid: gix::ObjectId,
    reviewed: &BTreeMap<String, f64>,
    options: &PrBriefOptions,
) -> Result<(Vec<ReviewerSuggestion>, usize), String> {
    if options.reviewer_limit == 0 || reviewed.is_empty() {
        return Ok((Vec::new(), 0));
    }
    let graph = &head_projection.graph;
    // Extend modified entities with their direct callers at half weight.
    let mut weights = reviewed.clone();
    for id in reviewed.keys() {
        if let Some(callers) = graph.callers_by_callee.get(id) {
            for caller in callers {
                weights.entry(caller.clone()).or_insert(0.5);
            }
        }
    }
    let head_seconds = repo
        .find_commit(head_oid)
        .ok()
        .and_then(|commit| commit.author().ok().and_then(|author| author.time().ok()))
        .map(|time| time.seconds)
        .unwrap_or(0);
    let excluded: BTreeSet<String> = options
        .exclude_authors
        .iter()
        .map(|value| value.trim().to_ascii_lowercase())
        .filter(|value| !value.is_empty())
        .collect();
    let mut accum: BTreeMap<String, AuthorAccum> = BTreeMap::new();
    let mut blame_cache: HashMap<String, Vec<crate::fs::git::BlameLine>> = HashMap::new();
    let mut meta_cache: HashMap<String, CommitMeta> = HashMap::new();
    let head_oid_text = head_oid.to_string();
    let root_text = root.to_string_lossy().into_owned();

    // Entity-scoped blame over each weighted entity's exact line span.
    let mut file_weights: BTreeMap<String, f64> = BTreeMap::new();
    let mut file_entities: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (id, weight) in &weights {
        let Some(file) = entity_file_opt(graph, id) else {
            continue;
        };
        file_weights
            .entry(file.clone())
            .and_modify(|existing| *existing = existing.max(*weight))
            .or_insert(*weight);
        file_entities
            .entry(file.clone())
            .or_default()
            .insert(id.clone());
        let Some((_, _, _, line, end_line)) = entity_from_id(graph, id) else {
            continue;
        };
        if line == 0 {
            continue;
        }
        if !blame_cache.contains_key(&file) {
            let rows =
                crate::fs::git::blame_file_at(&root_text, &file, Some(head_oid_text.as_str()))
                    .unwrap_or_default();
            blame_cache.insert(file.clone(), rows);
        }
        let rows = &blame_cache[&file];
        let mut by_commit: BTreeMap<(String, String), usize> = BTreeMap::new();
        let end_line = end_line.max(line);
        for row in rows {
            let start = row.line_number;
            let finish = row.line_number + row.line_count.saturating_sub(1);
            if finish < line || start > end_line {
                continue;
            }
            let overlap = finish.min(end_line) - start.max(line) + 1;
            *by_commit
                .entry((row.commit.clone(), row.author.clone()))
                .or_default() += overlap;
        }
        for ((commit, author), overlap) in by_commit {
            let meta = meta_cache
                .entry(commit.clone())
                .or_insert_with(|| commit_meta(repo, &commit, None));
            if author_excluded(&author, &meta.email, options, &excluded) {
                continue;
            }
            let recency = recency_weight(meta.seconds, head_seconds);
            let entry = accum.entry(author.clone()).or_default();
            if entry.email.is_none() && !meta.email.is_empty() {
                entry.email = Some(meta.email.clone());
            }
            entry.score += overlap as f64 * weight * recency;
            entry.lines += overlap;
            entry.entities.insert(id.clone());
            entry.touch(Some(&commit), meta.seconds, meta.stamp.clone());
        }
    }

    // Rename-aware recent file history, weighted toward recent commits.
    let history_limit = options.history_limit;
    for (file, weight) in &file_weights {
        if history_limit == 0 {
            break;
        }
        let Ok(history) = hist.path_history_at(Path::new(file), true, Some(&head_oid_text)) else {
            continue;
        };
        for path_commit in history.into_iter().take(history_limit) {
            if author_excluded(
                &path_commit.author,
                &path_commit.author_email,
                options,
                &excluded,
            ) {
                continue;
            }
            let secs = author_seconds(&path_commit.author_ts);
            let recency = recency_weight(secs, head_seconds);
            let entry = accum.entry(path_commit.author.clone()).or_default();
            if entry.email.is_none() && !path_commit.author_email.is_empty() {
                entry.email = Some(path_commit.author_email.clone());
            }
            entry.score += 0.5 * weight * recency;
            if let Some(ids) = file_entities.get(file) {
                entry.entities.extend(ids.iter().cloned());
            }
            entry.touch(Some(&path_commit.commit), secs, canonical_stamp(secs));
        }
    }

    let total = accum.len();
    let mut suggestions: Vec<ReviewerSuggestion> = accum
        .into_iter()
        .filter(|(_, row)| row.score > 0.0)
        .map(|(author, row)| ReviewerSuggestion {
            author,
            email: if options.include_emails {
                row.email.filter(|email| !email.is_empty())
            } else {
                None
            },
            score: round4(row.score),
            commits: row.commits.len(),
            lines: row.lines,
            entities: row.entities.into_iter().collect(),
            last_active: row.last_active,
        })
        .collect();
    suggestions.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.author.cmp(&b.author))
    });
    let shown = if options.reviewer_limit == 0 {
        0
    } else {
        options.reviewer_limit
    };
    suggestions.truncate(shown);
    Ok((suggestions, total))
}

fn sort_entity_delta(delta: &mut EntityDelta) {
    delta
        .added
        .sort_by(|a, b| (&a.file, a.line, &a.id).cmp(&(&b.file, b.line, &b.id)));
    delta
        .modified
        .sort_by(|a, b| (&a.file, a.line, &a.id).cmp(&(&b.file, b.line, &b.id)));
    delta
        .removed
        .sort_by(|a, b| (&a.file, a.line, &a.id).cmp(&(&b.file, b.line, &b.id)));
    delta.renamed.sort_by(|a, b| {
        (&a.file_after, a.line, &a.after_id).cmp(&(&b.file_after, b.line, &b.after_id))
    });
}

fn md_cell(text: &str) -> String {
    text.replace('|', "\\|").replace('\n', " ")
}

fn render_markdown(brief: &PrBrief) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "# PR Brief: `{}` → `{}`\n\n",
        brief.base_ref, brief.head_ref
    ));
    out.push_str(&format!(
        "- **Base tree:** `{}` (merge-base)\n- **Head:** `{}`{}\n",
        brief.base_commit,
        brief.head_commit,
        if brief.worktree {
            " (working tree)"
        } else {
            ""
        }
    ));
    let counts = &brief.summary.entity_counts;
    out.push_str(&format!(
        "- **Entities:** {} added, {} modified, {} renamed, {} removed\n",
        counts.added, counts.modified, counts.renamed, counts.removed
    ));
    out.push_str(&format!(
        "- **Public surface changes:** {} · **High-impact symbols:** {} · **Reviewers:** {}\n",
        brief.summary.public_surface_count,
        brief.summary.blast_radius_count,
        brief.summary.reviewer_count
    ));
    if !brief.summary.changed_files.is_empty() {
        out.push_str(&format!(
            "- **Changed files:** {}\n",
            brief.summary.changed_files.len()
        ));
    }
    if brief.truncated {
        out.push_str(&format!(
            "\n> Truncated to `max_items={}`: entities {}/{} · public surface {}/{} · blast radius {}/{} · graph items {}/{} · reviewers {}/{}\n",
            brief.truncation.max_items,
            brief.truncation.entities_shown,
            brief.truncation.entities_total,
            brief.truncation.public_surface_shown,
            brief.truncation.public_surface_total,
            brief.truncation.blast_radius_shown,
            brief.truncation.blast_radius_total,
            brief.truncation.graph_items_shown,
            brief.truncation.graph_items_total,
            brief.truncation.reviewers_shown,
            brief.truncation.reviewers_total
        ));
    }
    out.push('\n');

    if !brief.blast_radius.is_empty() {
        out.push_str("## High-impact symbols\n\n");
        out.push_str("| Score | Fan-in (LSP/other) | Entity | Kind | Location | Public |\n");
        out.push_str("|---:|---|---|---|---|---|\n");
        for row in brief.blast_radius.iter().take(5) {
            out.push_str(&format!(
                "| {:.2} | {} ({}/{} ) | `{}` | {} | `{}:{}` | {} |\n",
                row.score,
                row.fan_in,
                row.lsp_verified_callers,
                row.heuristic_callers,
                md_cell(&row.id),
                md_cell(&row.kind),
                md_cell(&row.file),
                row.line,
                if row.public { "yes" } else { "no" }
            ));
        }
        if brief.blast_radius.len() > 5 {
            out.push_str(&format!(
                "\nTop 5 shown; {} more in `blast_radius`.\n",
                brief.blast_radius.len() - 5
            ));
        }
        out.push('\n');
    }

    if !brief.public_surface.is_empty() {
        out.push_str("## Public surface changes\n\n");
        out.push_str("| Change | Entity | Before → After | Location |\n");
        out.push_str("|---|---|---|---|\n");
        for row in &brief.public_surface {
            let before = row.before_signature.as_deref().unwrap_or("—");
            let after = row.after_signature.as_deref().unwrap_or("—");
            out.push_str(&format!(
                "| {} | `{}` | `{}` → `{}` | `{}:{}` |\n",
                md_cell(&row.change),
                md_cell(&row.id),
                md_cell(before),
                md_cell(after),
                md_cell(&row.file),
                row.line
            ));
        }
        out.push('\n');
    }

    let has_delta = !brief.entity_delta.added.is_empty()
        || !brief.entity_delta.modified.is_empty()
        || !brief.entity_delta.removed.is_empty()
        || !brief.entity_delta.renamed.is_empty();
    if has_delta {
        out.push_str("## Entity delta\n\n");
        let mut packages: BTreeMap<&str, Vec<(&str, &EntityDeltaEntry)>> = BTreeMap::new();
        for entry in &brief.entity_delta.added {
            packages
                .entry(entry.package.as_str())
                .or_default()
                .push(("added", entry));
        }
        for entry in &brief.entity_delta.modified {
            packages
                .entry(entry.package.as_str())
                .or_default()
                .push(("modified", entry));
        }
        for entry in &brief.entity_delta.removed {
            packages
                .entry(entry.package.as_str())
                .or_default()
                .push(("removed", entry));
        }
        let renamed_by_package: BTreeMap<&str, Vec<&RenamedEntityEntry>> = {
            let mut map: BTreeMap<&str, Vec<&RenamedEntityEntry>> = BTreeMap::new();
            for entry in &brief.entity_delta.renamed {
                map.entry(entry.package.as_str()).or_default().push(entry);
            }
            map
        };
        let mut package_names: BTreeSet<&str> = packages.keys().copied().collect();
        package_names.extend(renamed_by_package.keys().copied());
        if brief.truncated {
            out.push_str("<details>\n<summary>Per-package entity changes</summary>\n\n");
        }
        for package in package_names {
            out.push_str(&format!("### `{package}`\n\n"));
            if let Some(rows) = packages.get(package) {
                out.push_str(
                    "| Change | Entity | Kind | Location | Public | Signature changed |\n",
                );
                out.push_str("|---|---|---|---|---|---|\n");
                for (change, entry) in rows {
                    out.push_str(&format!(
                        "| {} | `{}` | {} | `{}:{}` | {} | {} |\n",
                        change,
                        md_cell(&entry.id),
                        md_cell(&entry.kind),
                        md_cell(&entry.file),
                        entry.line,
                        if entry.public { "yes" } else { "no" },
                        if entry.signature_changed { "yes" } else { "no" }
                    ));
                }
                out.push('\n');
            }
            if let Some(rows) = renamed_by_package.get(package) {
                out.push_str("| Renamed | Kind | Location | Public | Signature changed |\n");
                out.push_str("|---|---|---|---|---|\n");
                for entry in rows {
                    out.push_str(&format!(
                        "| `{}` → `{}` | {} | `{}:{}` | {} | {} |\n",
                        md_cell(&entry.before_id),
                        md_cell(&entry.after_id),
                        md_cell(&entry.kind),
                        md_cell(&entry.file_after),
                        entry.line,
                        if entry.public { "yes" } else { "no" },
                        if entry.signature_changed { "yes" } else { "no" }
                    ));
                }
                out.push('\n');
            }
        }
        if brief.truncated {
            out.push_str("</details>\n\n");
        }
    } else {
        out.push_str("No semantic entity changes.\n\n");
    }

    let graph = &brief.graph_delta;
    if !graph.new_cross_module_edges.is_empty()
        || !graph.new_cycles.is_empty()
        || !graph.confidence_drops.is_empty()
        || !graph.new_unresolved_calls.is_empty()
    {
        out.push_str("## Call-graph delta\n\n");
        if !graph.new_cross_module_edges.is_empty() {
            out.push_str("### New cross-module edges\n\n");
            out.push_str("| Caller | Callee | Confidence | Provenance |\n");
            out.push_str("|---|---|---:|---|\n");
            for edge in &graph.new_cross_module_edges {
                out.push_str(&format!(
                    "| `{}` | `{}` | {:.2} | {} |\n",
                    md_cell(&edge.caller_id),
                    md_cell(&edge.callee_id),
                    edge.confidence,
                    md_cell(&edge.provenance)
                ));
            }
            out.push('\n');
        }
        if !graph.new_cycles.is_empty() {
            out.push_str("### New call cycles\n\n");
            for cycle in &graph.new_cycles {
                let files: Vec<String> = cycle.iter().map(|file| format!("`{file}`")).collect();
                out.push_str(&format!("- {}\n", files.join(" → ")));
            }
            out.push('\n');
        }
        if !graph.confidence_drops.is_empty() {
            out.push_str("### Resolution confidence drops\n\n");
            out.push_str("| Caller | Callee | From → To | Reason |\n");
            out.push_str("|---|---|---|---|\n");
            for drop in &graph.confidence_drops {
                out.push_str(&format!(
                    "| `{}` | `{}` | {:.2} → {:.2} | {} |\n",
                    md_cell(&drop.caller_id),
                    md_cell(&drop.callee_id),
                    drop.from_confidence,
                    drop.to_confidence,
                    md_cell(&drop.reason)
                ));
            }
            out.push('\n');
        }
        if !graph.new_unresolved_calls.is_empty() {
            out.push_str("### New unresolved calls\n\n");
            out.push_str("| Caller | Call | Location |\n");
            out.push_str("|---|---|---|\n");
            for call in &graph.new_unresolved_calls {
                let name = if call.path.is_empty() {
                    call.name.clone()
                } else {
                    format!("{}.{}", call.path.join("."), call.name)
                };
                out.push_str(&format!(
                    "| `{}` | `{}` | `{}:{}:{}` |\n",
                    md_cell(&call.caller_id),
                    md_cell(&name),
                    md_cell(&call.caller_file),
                    call.line,
                    call.col
                ));
            }
            out.push('\n');
        }
    }

    if !brief.reviewers.is_empty() {
        out.push_str("## Suggested reviewers\n\n");
        out.push_str("| Reviewer | Score | Commits | Lines | Last active |\n");
        out.push_str("|---|---:|---:|---:|---|\n");
        for row in &brief.reviewers {
            let name = match (&row.email, brief.worktree) {
                (Some(email), _) if !email.is_empty() => format!("{} <{}>", row.author, email),
                _ => row.author.clone(),
            };
            out.push_str(&format!(
                "| {} | {:.2} | {} | {} | {} |\n",
                md_cell(&name),
                row.score,
                row.commits,
                row.lines,
                md_cell(row.last_active.as_deref().unwrap_or("—"))
            ));
        }
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs::git_test_support as ts;
    use crate::graph::GraphConfig;

    fn commit_as(dir: &Path, author: &str, email: &str, date: &str, message: &str) -> String {
        ts::stage_all(dir);
        ts::git_with(
            dir,
            &["commit", "-q", "-m", message],
            &[
                ("GIT_AUTHOR_NAME", author),
                ("GIT_AUTHOR_EMAIL", email),
                ("GIT_COMMITTER_NAME", author),
                ("GIT_COMMITTER_EMAIL", email),
            ],
            date,
            None,
        );
        ts::rev_parse(dir, "HEAD")
    }

    fn build(root: &Path, options: &PrBriefOptions) -> Result<PrBrief, String> {
        build_pr_brief_with_config(root, options, &GraphConfig::default(), [7u8; 32])
    }

    /// Deterministic three-author repository exercising added, modified,
    /// renamed, removed, public-surface, blast-radius, call-graph and
    /// reviewer cases. Returns `(dir, base_sha, head_sha)`.
    fn fixture_repo() -> (tempfile::TempDir, String, String) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        ts::init(root);
        ts::write_files(
            root,
            &[
                (
                    "core.py",
                    "def public_api(value):\n    return value + 1\n\n\
                     def legacy_fn():\n    return \"legacy\"\n\n\
                     def gone_fn():\n    return 0\n\n\
                     def _private_helper():\n    return 42\n",
                ),
                (
                    "app.py",
                    "from core import public_api\nfrom core import gone_fn\n\n\
                     def handler():\n    return public_api(2)\n\n\
                     def uses_gone():\n    return gone_fn()\n",
                ),
                (
                    "other.py",
                    "from core import public_api\n\n\
                     def other_entry():\n    return public_api(5)\n",
                ),
            ],
        );
        let base = commit_as(
            root,
            "Alice",
            "alice@example.com",
            "2026-01-01T10:00:00+00:00",
            "base",
        );
        ts::write_files(
            root,
            &[
                (
                    "core.py",
                    "def public_api(value, scale=1):\n    return value * scale + 1\n\n\
                     def modern_fn():\n    return \"legacy\"\n\n\
                     def new_public(item):\n    return item\n\n\
                     def _private_helper():\n    return 42\n",
                ),
                (
                    "app.py",
                    "from core import public_api\nfrom core import gone_fn\n\
                     from other import other_entry\n\n\
                     def handler():\n    return public_api(2)\n\n\
                     def uses_gone():\n    return gone_fn()\n\n\
                     def bridge():\n    return other_entry()\n",
                ),
                (
                    "other.py",
                    "from core import public_api\nfrom app import handler\n\n\
                     def other_entry():\n    return public_api(5)\n\n\
                     def call_handler():\n    return handler()\n",
                ),
            ],
        );
        commit_as(
            root,
            "Bob",
            "bob@example.com",
            "2026-02-01T10:00:00+00:00",
            "feature",
        );
        ts::write_files(
            root,
            &[(
                "core.py",
                "def public_api(value, scale=1):\n    return value * scale + 2\n\n\
                 def modern_fn():\n    return \"legacy\"\n\n\
                 def new_public(item):\n    return item\n\n\
                 def _private_helper():\n    return 42\n",
            )],
        );
        let head = commit_as(
            root,
            "Carol",
            "carol@example.com",
            "2026-03-01T10:00:00+00:00",
            "polish",
        );
        (dir, base, head)
    }

    #[test]
    fn brief_classifies_entity_public_and_graph_deltas() {
        let (dir, base, _head) = fixture_repo();
        let options = PrBriefOptions {
            base: Some(base),
            ..PrBriefOptions::default()
        };
        let brief = build(dir.path(), &options).unwrap();
        assert_eq!(brief.schema_version, 1);
        assert_eq!(brief.summary.entity_counts.added, 3);
        assert_eq!(brief.summary.entity_counts.modified, 1);
        assert_eq!(brief.summary.entity_counts.removed, 1);
        assert_eq!(brief.summary.entity_counts.renamed, 1);

        assert!(brief
            .entity_delta
            .added
            .iter()
            .any(|entry| entry.id == "core.py::new_public"));
        assert!(brief
            .entity_delta
            .modified
            .iter()
            .any(|entry| entry.id == "core.py::public_api" && entry.signature_changed));
        assert!(brief
            .entity_delta
            .removed
            .iter()
            .any(|entry| entry.id == "core.py::gone_fn"));
        let renamed = &brief.entity_delta.renamed;
        assert_eq!(renamed.len(), 1, "{renamed:?}");
        assert_eq!(renamed[0].before_id, "core.py::legacy_fn");
        assert_eq!(renamed[0].after_id, "core.py::modern_fn");

        assert!(brief.public_surface.iter().any(|change| {
            change.id == "core.py::public_api" && change.change == "signature_changed"
        }));
        assert!(brief
            .public_surface
            .iter()
            .any(|change| change.id == "core.py::new_public" && change.change == "added"));
        assert!(brief
            .public_surface
            .iter()
            .any(|change| change.id == "core.py::modern_fn" && change.change == "renamed"));

        assert_eq!(brief.blast_radius[0].id, "core.py::public_api");
        assert_eq!(brief.blast_radius[0].fan_in, 2);

        let graph = &brief.graph_delta;
        assert!(graph
            .new_cross_module_edges
            .iter()
            .any(|edge| edge.caller_id == "other.py::call_handler"
                && edge.callee_id == "app.py::handler"));
        assert!(graph
            .new_cycles
            .iter()
            .any(|cycle| cycle.contains(&"app.py".to_string())
                && cycle.contains(&"other.py".to_string())));
        assert!(graph.confidence_drops.iter().any(|drop| {
            drop.caller_id == "app.py::uses_gone"
                && drop.callee_id == "core.py::gone_fn"
                && drop.reason == "resolved_to_unresolved"
        }));
        assert!(graph
            .new_unresolved_calls
            .iter()
            .any(|call| call.caller_id == "app.py::uses_gone" && call.name == "gone_fn"));

        let reviewers = &brief.reviewers;
        assert!(reviewers.len() <= 3);
        assert_eq!(reviewers[0].author, "Carol", "{reviewers:?}");
        assert!(reviewers.iter().any(|row| row.author == "Bob"));
        assert!(reviewers.iter().any(|row| row.author == "Alice"));
        assert!(reviewers.iter().all(|row| row.email.is_none()));
        assert!(reviewers
            .iter()
            .any(|row| row.entities.contains(&"core.py::public_api".to_string())));
    }

    #[test]
    fn brief_honours_reviewer_filters_emails_and_truncation() {
        let (dir, base, _head) = fixture_repo();
        let options = PrBriefOptions {
            base: Some(base),
            max_items: 1,
            reviewer_limit: 1,
            include_emails: true,
            exclude_authors: vec!["carol".to_string()],
            include_bots: false,
            ..PrBriefOptions::default()
        };
        let brief = build(dir.path(), &options).unwrap();
        assert!(brief.truncated);
        assert_eq!(brief.entity_delta.added.len(), 1);
        assert_eq!(brief.truncation.entities_total, 6);
        assert_eq!(brief.truncation.entities_shown, 4);
        assert_eq!(brief.truncation.max_items, 1);
        assert_eq!(brief.truncation.reviewers_total, 2);
        assert_eq!(brief.truncation.reviewers_shown, 1);
        assert_eq!(brief.reviewers.len(), 1);
        assert_eq!(brief.reviewers[0].author, "Bob");
        assert_eq!(brief.reviewers[0].email.as_deref(), Some("bob@example.com"));
        assert!(brief.graph_delta.new_cross_module_edges.len() <= 1);
    }

    #[test]
    fn brief_worktree_includes_uncommitted_edits_and_reports_validation() {
        let (dir, base, _head) = fixture_repo();
        let root = dir.path();
        ts::write_files(
            root,
            &[(
                "core.py",
                "def public_api(value, scale=1):\n    return value * scale + 2\n\n\
                 def modern_fn():\n    return \"legacy\"\n\n\
                 def new_public(item):\n    return item\n\n\
                 def worktree_only(x):\n    return x\n\n\
                 def _private_helper():\n    return 42\n",
            )],
        );
        let options = PrBriefOptions {
            base: Some(base),
            worktree: true,
            ..PrBriefOptions::default()
        };
        let brief = build(root, &options).unwrap();
        assert!(brief.worktree);
        assert_eq!(brief.head_ref, "worktree");
        assert!(brief
            .entity_delta
            .added
            .iter()
            .any(|entry| entry.id == "core.py::worktree_only"));

        let both = PrBriefOptions {
            head: Some("HEAD".to_string()),
            worktree: true,
            ..PrBriefOptions::default()
        };
        assert!(build(root, &both).unwrap_err().contains("--worktree"));
        let zero = PrBriefOptions {
            max_items: 0,
            ..PrBriefOptions::default()
        };
        assert!(build(root, &zero).unwrap_err().contains("max_items"));
    }

    fn golden_dir() -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("golden")
    }

    fn assert_golden(name: &str, actual: &str) {
        let path = golden_dir().join(name);
        if std::env::var_os("UPDATE_GOLDEN").is_some() {
            std::fs::write(&path, actual).unwrap();
            return;
        }
        let expected = std::fs::read_to_string(&path).unwrap_or_else(|_| {
            panic!(
                "missing golden {}; run with UPDATE_GOLDEN=1",
                path.display()
            )
        });
        assert_eq!(actual, expected, "golden drift in {}", path.display());
    }

    #[test]
    fn brief_matches_golden_json_and_markdown() {
        let (dir, base, _head) = fixture_repo();
        let options = PrBriefOptions {
            base: Some(base),
            ..PrBriefOptions::default()
        };
        let brief = build(dir.path(), &options).unwrap();
        let json = serde_json::to_string_pretty(&brief.to_json().unwrap()).unwrap() + "\n";
        assert_golden("pr_brief.json", &json);
        assert_golden("pr_brief.md", &brief.to_markdown());
    }
}

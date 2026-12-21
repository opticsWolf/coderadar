//! Symbol-anchored issue drafts: target resolution from entity ids,
//! `file:line[:col]`, paths and pasted stack traces, plus call-graph
//! neighborhood, rename-aware churn, entity-scoped ownership and a pure
//! environment snapshot.
//!
//! Deterministic, offline, and forge-agnostic. Markdown is rendered from the
//! exact typed struct serialized as JSON.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::git_history::GitHistory;
use crate::graph::GraphConfig;
use crate::types::ProjectedGraph;
use crate::workflow::pr_brief::{
    author_excluded, author_seconds, canonical_stamp, collect_entity_records, commit_meta,
    recency_weight, round4, AuthorAccum, EntityRecord, PrBriefOptions, SourceReader,
};
use crate::workflow::pr_check::{format_finding_location, PrCheckFinding};
use crate::workflow::WORKFLOW_SCHEMA_VERSION;

/// Options controlling [`build_issue_draft`].
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct IssueDraftOptions {
    /// Canonical entity ids (or unique entity names) to anchor.
    pub symbols: Vec<String>,
    /// `file:line` or `file:line:col` coordinates to anchor.
    pub at: Vec<String>,
    /// Repository-relative file paths whose top-level entities to anchor.
    pub paths: Vec<String>,
    /// A pasted stack trace; project frames are mapped to canonical entities.
    pub trace: Option<String>,
    /// Call-graph neighborhood depth (1-10, default 2).
    pub depth: usize,
    /// Maximum recent file-history commits to include per draft.
    pub history_limit: usize,
    /// Maximum top contributors to include.
    pub owner_limit: usize,
    /// Maximum direct/indirect callers included.
    pub max_callers: usize,
    /// Maximum direct/indirect callees included.
    pub max_callees: usize,
    /// Maximum resolved targets included.
    pub max_targets: usize,
    /// Include author emails (names only by default).
    pub include_emails: bool,
    /// Author names or emails to omit (case-insensitive).
    pub exclude_authors: Vec<String>,
    /// Include bot-looking authors (default false).
    pub include_bots: bool,
    /// Compact Markdown (omit long tables) for tight context windows.
    pub compact: bool,
}

impl Default for IssueDraftOptions {
    fn default() -> Self {
        Self {
            symbols: Vec::new(),
            at: Vec::new(),
            paths: Vec::new(),
            trace: None,
            depth: 2,
            history_limit: 10,
            owner_limit: 3,
            max_callers: 50,
            max_callees: 50,
            max_targets: 50,
            include_emails: false,
            exclude_authors: Vec::new(),
            include_bots: false,
            compact: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IssueDraft {
    pub schema_version: u32,
    pub title: String,
    pub summary: String,
    pub targets: Vec<IssueTarget>,
    pub call_graph: IssueCallGraph,
    pub recent_changes: Vec<IssueChurnCommit>,
    pub ownership: Vec<IssueOwner>,
    pub environment: IssueEnvironment,
    pub related_files: Vec<String>,
    pub policy_finding: Option<PrCheckFinding>,
    pub truncated: bool,
    pub truncation: IssueDraftTruncation,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IssueTarget {
    pub entity_id: String,
    pub kind: String,
    pub name: String,
    pub file: String,
    pub line: usize,
    pub end_line: usize,
    pub signature: Option<String>,
    /// How the anchor was supplied: `symbol`, `file_line`, `path`, `trace`.
    pub source: String,
    /// The original anchor text (entity id, `file:line`, path or frame).
    pub query: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct IssueCallGraph {
    pub max_depth: usize,
    pub callers: Vec<CallGraphNeighbor>,
    pub callees: Vec<CallGraphNeighbor>,
    pub callers_total: usize,
    pub callees_total: usize,
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CallGraphNeighbor {
    pub entity_id: String,
    pub kind: String,
    pub name: String,
    pub file: String,
    pub line: usize,
    pub end_line: usize,
    pub depth: usize,
    pub confidence: f64,
    pub provenance: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IssueChurnCommit {
    pub commit: String,
    pub author: String,
    pub email: Option<String>,
    pub timestamp: String,
    pub message: String,
    pub file: String,
    pub files: Vec<String>,
    pub previous_path: Option<String>,
    pub similarity: Option<u16>,
    pub targets: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IssueOwner {
    pub author: String,
    pub email: Option<String>,
    pub score: f64,
    pub lines: usize,
    pub commits: usize,
    pub entities: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IssueEnvironment {
    pub branch: Option<String>,
    pub head_sha: Option<String>,
    pub detached: bool,
    pub unborn: bool,
    pub is_clean: bool,
    pub dirty_files: Vec<String>,
    pub os: String,
    pub arch: String,
    pub lsp: IssueLspEnvironment,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IssueLspEnvironment {
    pub enabled: bool,
    pub override_threshold: f64,
    pub configured_servers: Vec<String>,
    pub configured_plugins: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IssueDraftTruncation {
    pub targets_total: usize,
    pub targets_shown: usize,
    pub callers_total: usize,
    pub callers_shown: usize,
    pub callees_total: usize,
    pub callees_shown: usize,
    pub churn_total: usize,
    pub churn_shown: usize,
    pub ownership_total: usize,
    pub ownership_shown: usize,
}

impl IssueDraft {
    /// Stable JSON value shared by Project, CLI, MCP and Python.
    pub fn to_json(&self) -> Result<Value, String> {
        serde_json::to_value(self)
            .map_err(|error| format!("EngineError: issue draft JSON: {error}"))
    }

    /// Deterministic Markdown suitable for `gh issue create --body-file -`.
    pub fn to_markdown(&self) -> String {
        render_issue_markdown(self, false)
    }

    /// Compact Markdown that collapses call-graph and churn tables.
    pub fn to_markdown_compact(&self) -> String {
        render_issue_markdown(self, true)
    }
}

/// Build an issue draft using the process's active configuration.
pub fn build_issue_draft(root: &Path, options: &IssueDraftOptions) -> Result<IssueDraft, String> {
    let config = crate::active_config();
    let fingerprint = crate::cache::config_fingerprint();
    build_issue_draft_with_config(root, options, &config, fingerprint)
}

/// Build an issue draft with an explicit graph config and cache fingerprint.
pub fn build_issue_draft_with_config(
    root: &Path,
    options: &IssueDraftOptions,
    config: &GraphConfig,
    fingerprint: [u8; 32],
) -> Result<IssueDraft, String> {
    build_issue_draft_internal(root, options, config, fingerprint, Vec::new(), None)
}

pub(crate) fn build_issue_draft_internal(
    root: &Path,
    options: &IssueDraftOptions,
    config: &GraphConfig,
    fingerprint: [u8; 32],
    extra_related_files: Vec<String>,
    policy_finding: Option<PrCheckFinding>,
) -> Result<IssueDraft, String> {
    if options.max_targets == 0 {
        return Err("InvalidRequest: max_targets must be at least 1".to_string());
    }
    if options.depth == 0 || options.depth > 10 {
        return Err("InvalidRequest: depth must be between 1 and 10".to_string());
    }
    let trace_present = options
        .trace
        .as_deref()
        .map(str::trim)
        .is_some_and(|text| !text.is_empty());
    if options.symbols.is_empty()
        && options.at.is_empty()
        && options.paths.is_empty()
        && !trace_present
        && policy_finding.is_none()
    {
        return Err(
            "InvalidRequest: issue draft needs at least one target: --symbol ID, --at FILE:LINE[:COL], --path FILE, or --trace TEXT"
                .to_string(),
        );
    }
    let hist = GitHistory::open(root)
        .map_err(|error| format!("InvalidRequest: issue draft needs a Git repository: {error}"))?;
    let projection =
        crate::git_graph::projection_for_worktree_with_config(root, config, fingerprint)?;
    let mut reader = SourceReader::new(root, &hist, &projection, true);
    let records = collect_entity_records(&projection.graph, &mut reader);
    let graph = &projection.graph;

    let mut graph_files: BTreeSet<String> = projection.files.keys().cloned().collect();
    for record in records.values() {
        graph_files.insert(record.file.clone());
    }
    let root_norm =
        normalize_slashes(&crate::fs::strip_verbatim_prefix(root.to_path_buf()).to_string_lossy());
    let root_canon = std::fs::canonicalize(root)
        .ok()
        .map(|path| normalize_slashes(&crate::fs::strip_verbatim_prefix(path).to_string_lossy()))
        .unwrap_or_else(|| root_norm.clone());

    let mut targets: Vec<IssueTarget> = Vec::new();
    let mut seen = BTreeSet::new();
    for raw in &options.symbols {
        let id = resolve_symbol(raw, &records)?;
        push_target(
            &mut targets,
            &mut seen,
            &records,
            &id,
            "symbol",
            raw.clone(),
        );
    }
    for raw in &options.at {
        let (file, line, col) = parse_file_line_col(raw)
            .ok_or_else(|| format!("InvalidRequest: --at expects FILE:LINE[:COL], got {raw:?}"))?;
        let file = resolve_file(&file, &graph_files, &root_norm, &root_canon)
            .ok_or_else(|| format!("NotFound: file `{file}` from `{raw}` is not indexed."))?;
        let record = entity_at_line(&records, &file, line, col).ok_or_else(|| {
            format!("NotFound: no indexed entity at `{raw}` (file {file}, line {line}).")
        })?;
        push_target(
            &mut targets,
            &mut seen,
            &records,
            &record.id,
            "file_line",
            raw.clone(),
        );
    }
    for raw in &options.paths {
        let file = resolve_file(raw, &graph_files, &root_norm, &root_canon)
            .ok_or_else(|| format!("NotFound: file `{raw}` is not indexed."))?;
        let mut file_records: Vec<&EntityRecord> = records
            .values()
            .filter(|record| record.file == file && record.kind != "method")
            .collect();
        if file_records.is_empty() {
            file_records = records
                .values()
                .filter(|record| record.file == file)
                .collect();
        }
        if file_records.is_empty() {
            return Err(format!(
                "NotFound: file `{file}` has no indexed entities to anchor."
            ));
        }
        file_records.sort_by(|a, b| (a.line, &a.id).cmp(&(b.line, &b.id)));
        for record in file_records {
            push_target(
                &mut targets,
                &mut seen,
                &records,
                &record.id,
                "path",
                raw.clone(),
            );
        }
    }
    if let Some(trace) = options
        .trace
        .as_deref()
        .filter(|text| !text.trim().is_empty())
    {
        let frames = parse_trace_frames(trace);
        let before = targets.len();
        for frame in frames {
            let Some(file) = resolve_file(&frame.file, &graph_files, &root_norm, &root_canon)
            else {
                continue;
            };
            let Some(record) = entity_at_line(&records, &file, frame.line, frame.col) else {
                continue;
            };
            let query = match frame.col {
                Some(col) => format!("{}:{}:{}", frame.file, frame.line, col),
                None => format!("{}:{}", frame.file, frame.line),
            };
            push_target(
                &mut targets,
                &mut seen,
                &records,
                &record.id,
                "trace",
                query,
            );
        }
        if targets.len() == before && targets.is_empty() {
            return Err("NotFound: no stack-trace frame matched an indexed entity.".to_string());
        }
    }
    if targets.is_empty() && policy_finding.is_none() {
        return Err("NotFound: no targets resolved to indexed entities.".to_string());
    }
    let targets_total = targets.len();
    targets.truncate(options.max_targets);

    let roots: Vec<String> = targets
        .iter()
        .map(|target| target.entity_id.clone())
        .collect();
    let (callers, callers_total) = call_neighbors(
        graph,
        &records,
        &roots,
        true,
        options.depth,
        options.max_callers,
    );
    let (callees, callees_total) = call_neighbors(
        graph,
        &records,
        &roots,
        false,
        options.depth,
        options.max_callees,
    );
    let call_graph = IssueCallGraph {
        max_depth: options.depth,
        callers,
        callees,
        callers_total,
        callees_total,
        truncated: callers_total > options.max_callers || callees_total > options.max_callees,
    };

    let compat = compatibility_options(options);
    let excluded: BTreeSet<String> = options
        .exclude_authors
        .iter()
        .map(|value| value.trim().to_ascii_lowercase())
        .filter(|value| !value.is_empty())
        .collect();

    let file_targets = targets_by_file(&targets);
    let (recent_changes, recent_changes_total) =
        recent_changes(&hist, &file_targets, options, &compat, &excluded)?;
    let root_text = root.to_string_lossy().into_owned();
    let (ownership, ownership_total) = ownership(
        &hist, &root_text, &targets, &records, options, &compat, &excluded,
    )?;

    let head = crate::fs::git::head_info(&root_text).unwrap_or(crate::fs::git::HeadInfo {
        branch: None,
        sha: None,
        head_ref: None,
    });
    let unborn = head.sha.is_none() && head.branch.is_none();
    let detached = head.branch.is_none() && head.sha.is_some();
    let is_clean = crate::fs::git::is_worktree_clean(&root_text).unwrap_or(true);
    let dirty_files = if is_clean {
        Vec::new()
    } else {
        let mut dirty = crate::fs::git::dirty_paths(&root_text).unwrap_or_default();
        dirty.sort();
        dirty
    };
    let lsp_cfg = &config.resolution.lsp;
    let mut configured_servers: Vec<String> = lsp_cfg.servers.keys().cloned().collect();
    configured_servers.sort();
    let mut configured_plugins: Vec<String> = lsp_cfg.plugins.keys().cloned().collect();
    configured_plugins.sort();
    let environment = IssueEnvironment {
        branch: head.branch.clone(),
        head_sha: head.sha.clone(),
        detached,
        unborn,
        is_clean,
        dirty_files,
        os: std::env::consts::OS.to_string(),
        arch: std::env::consts::ARCH.to_string(),
        lsp: IssueLspEnvironment {
            enabled: lsp_cfg.enabled,
            override_threshold: round4(lsp_cfg.override_threshold as f64),
            configured_servers,
            configured_plugins,
        },
    };

    let mut related: BTreeSet<String> = targets.iter().map(|target| target.file.clone()).collect();
    related.extend(extra_related_files);
    for neighbor in call_graph.callers.iter().chain(&call_graph.callees) {
        related.insert(neighbor.file.clone());
    }
    let related_files: Vec<String> = related.into_iter().collect();

    let (title, summary) = if let Some(finding) = &policy_finding {
        (
            format!("[{}] {}", finding.rule, finding.message),
            format!(
                "Finding from `pr check` ({}): {}. Anchored to {} target(s) across {} file(s).",
                finding.severity,
                finding.message,
                targets.len(),
                related_files.len()
            ),
        )
    } else if targets.len() == 1 {
        let primary = &targets[0];
        (
            format!(
                "Investigate `{}` in `{}`:{}",
                primary.name, primary.file, primary.line
            ),
            format!(
                "Symbol-anchored issue draft for `{}` ({}) at `{}:{}`. {} caller(s), {} callee(s); {} recent change(s); {} owner(s).",
                primary.entity_id,
                primary.kind,
                primary.file,
                primary.line,
                call_graph.callers_total,
                call_graph.callees_total,
                recent_changes_total,
                ownership_total
            ),
        )
    } else {
        (
            format!("Investigate {} related targets", targets.len()),
            format!(
                "Symbol-anchored issue draft for {} targets across {} file(s). {} caller(s), {} callee(s); {} recent change(s); {} owner(s).",
                targets.len(),
                related_files.len(),
                call_graph.callers_total,
                call_graph.callees_total,
                recent_changes_total,
                ownership_total
            ),
        )
    };

    let truncated = targets_total > targets.len()
        || call_graph.truncated
        || recent_changes_total > recent_changes.len()
        || ownership_total > ownership.len();
    let truncation = IssueDraftTruncation {
        targets_total,
        targets_shown: targets.len(),
        callers_total,
        callers_shown: call_graph.callers.len(),
        callees_total,
        callees_shown: call_graph.callees.len(),
        churn_total: recent_changes_total,
        churn_shown: recent_changes.len(),
        ownership_total,
        ownership_shown: ownership.len(),
    };

    Ok(IssueDraft {
        schema_version: WORKFLOW_SCHEMA_VERSION,
        title,
        summary,
        targets,
        call_graph,
        recent_changes,
        ownership,
        environment,
        related_files,
        policy_finding,
        truncated,
        truncation,
    })
}

fn compatibility_options(options: &IssueDraftOptions) -> PrBriefOptions {
    PrBriefOptions {
        include_emails: options.include_emails,
        exclude_authors: options.exclude_authors.clone(),
        include_bots: options.include_bots,
        ..PrBriefOptions::default()
    }
}

fn normalize_slashes(text: &str) -> String {
    text.replace('\\', "/")
}

fn resolve_symbol(raw: &str, records: &BTreeMap<String, EntityRecord>) -> Result<String, String> {
    let trimmed = raw.trim();
    let normalized = normalize_slashes(trimmed)
        .trim_start_matches("./")
        .to_string();
    if records.contains_key(&normalized) {
        return Ok(normalized);
    }
    let canonical = normalize_slashes(&crate::canonical_lookup_id(trimmed))
        .trim_start_matches("./")
        .to_string();
    if records.contains_key(&canonical) {
        return Ok(canonical);
    }
    let mut matches: Vec<&String> = records
        .iter()
        .filter(|(id, record)| {
            record.name == normalized
                || record.name == trimmed
                || id.ends_with(&format!("::{normalized}"))
                || id.ends_with(&format!("::{trimmed}"))
        })
        .map(|(id, _)| id)
        .collect();
    matches.sort();
    matches.dedup();
    match matches.as_slice() {
        [only] => Ok((*only).clone()),
        [] => Err(format!("NotFound: entity `{raw}` not found.")),
        many => Err(format!(
            "InvalidRequest: entity `{raw}` is ambiguous ({} matches: {}); pass a canonical id.",
            many.len(),
            many.iter()
                .take(5)
                .map(|id| id.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        )),
    }
}

fn resolve_file(
    raw: &str,
    graph_files: &BTreeSet<String>,
    root_norm: &str,
    root_canon: &str,
) -> Option<String> {
    let cleaned = raw.trim().trim_matches('"').trim_matches('\'');
    let normalized = normalize_slashes(
        &crate::fs::strip_verbatim_prefix(PathBuf::from(cleaned)).to_string_lossy(),
    );
    let mut candidates = Vec::new();
    candidates.push(normalized.trim_start_matches("./").to_string());
    for root in [root_norm, root_canon] {
        let prefix = format!("{}/", root.trim_end_matches('/'));
        if let Some(rel) = normalized.strip_prefix(&prefix) {
            candidates.push(rel.trim_start_matches("./").to_string());
        }
    }
    for candidate in &candidates {
        if graph_files.contains(candidate) {
            return Some(candidate.clone());
        }
    }
    // Suffix match: stack traces often carry absolute or package-prefixed paths.
    for candidate in &candidates {
        let suffix = format!("/{}", candidate.trim_start_matches('/'));
        let found: Vec<&String> = graph_files
            .iter()
            .filter(|file| {
                candidate.ends_with(file.as_str())
                    || file.ends_with(&suffix)
                    || file.as_str() == candidate.trim_start_matches('/')
            })
            .collect();
        if found.len() == 1 {
            return Some(found[0].clone());
        }
    }
    // Unique basename match (Java/C# traces carry only the file name).
    if !cleaned.contains('/') && !cleaned.contains('\\') {
        let found: Vec<&String> = graph_files
            .iter()
            .filter(|file| file.rsplit('/').next() == Some(cleaned))
            .collect();
        if found.len() == 1 {
            return Some(found[0].clone());
        }
    }
    None
}

fn parse_file_line_col(raw: &str) -> Option<(String, usize, Option<usize>)> {
    let tokens: Vec<&str> = raw.trim().split(':').collect();
    if tokens.len() < 2 {
        return None;
    }
    let last = tokens[tokens.len() - 1].parse::<usize>().ok()?;
    let (path_end, line, col) = if tokens.len() >= 3 {
        if let Ok(previous) = tokens[tokens.len() - 2].parse::<usize>() {
            (tokens.len() - 2, previous, Some(last))
        } else {
            (tokens.len() - 1, last, None)
        }
    } else {
        (tokens.len() - 1, last, None)
    };
    let file = tokens[..path_end].join(":");
    if file.is_empty() || line == 0 {
        return None;
    }
    Some((file, line, col))
}

fn entity_at_line<'a>(
    records: &'a BTreeMap<String, EntityRecord>,
    file: &str,
    line: usize,
    col: Option<usize>,
) -> Option<&'a EntityRecord> {
    let mut matches: Vec<&EntityRecord> = records
        .values()
        .filter(|record| {
            record.file == file
                && record.line > 0
                && line >= record.line
                && line <= record.end_line.max(record.line)
        })
        .collect();
    if col.is_some() && matches.len() > 1 {
        // Prefer a declaration whose line contains the column when the
        // caller supplied one; otherwise fall back to the innermost span.
        if let Some(narrowed) = matches.iter().find(|record| record.line == line) {
            matches = vec![*narrowed];
        }
    }
    matches.sort_by(|a, b| {
        let a_rank = entity_kind_rank(&a.kind);
        let b_rank = entity_kind_rank(&b.kind);
        let a_span = a.end_line.max(a.line).saturating_sub(a.line);
        let b_span = b.end_line.max(b.line).saturating_sub(b.line);
        (a_span, a_rank, &a.id).cmp(&(b_span, b_rank, &b.id))
    });
    matches.first().copied()
}

fn entity_kind_rank(kind: &str) -> u8 {
    match kind {
        "method" | "function" => 0,
        "class" => 1,
        "route" => 2,
        "constant" | "type_alias" => 3,
        _ => 4,
    }
}

fn push_target(
    targets: &mut Vec<IssueTarget>,
    seen: &mut BTreeSet<String>,
    records: &BTreeMap<String, EntityRecord>,
    id: &str,
    source: &str,
    query: String,
) {
    if !seen.insert(id.to_string()) {
        return;
    }
    let Some(record) = records.get(id) else {
        return;
    };
    targets.push(IssueTarget {
        entity_id: record.id.clone(),
        kind: record.kind.clone(),
        name: record.name.clone(),
        file: record.file.clone(),
        line: record.line,
        end_line: record.end_line.max(record.line),
        signature: record.signature.clone(),
        source: source.to_string(),
        query,
    });
}

#[derive(Debug, Clone)]
struct TraceFrame {
    file: String,
    line: usize,
    col: Option<usize>,
}

fn parse_trace_frames(trace: &str) -> Vec<TraceFrame> {
    let mut frames: Vec<(usize, TraceFrame)> = Vec::new();
    let py_re = Regex::new(r#"File "([^"]+)", line (\d+)"#).expect("python frame regex");
    for captures in py_re.captures_iter(trace) {
        let file = captures.get(1).map(|m| m.as_str()).unwrap_or("");
        let line = captures
            .get(2)
            .and_then(|m| m.as_str().parse::<usize>().ok())
            .unwrap_or(0);
        if !file.is_empty() && line > 0 {
            frames.push((
                captures.get(0).map(|m| m.start()).unwrap_or(0),
                TraceFrame {
                    file: file.to_string(),
                    line,
                    col: None,
                },
            ));
        }
    }
    let generic = Regex::new(
        r"(?:(?:[A-Za-z]:[\\/])|[A-Za-z0-9_./\\-]+)(?:[A-Za-z0-9_./\\-]*\.[A-Za-z][A-Za-z0-9_+-]*):(\d+)(?::(\d+))?",
    )
    .expect("generic frame regex");
    for captures in generic.captures_iter(trace) {
        let whole = captures.get(0).map(|m| m.as_str()).unwrap_or("");
        let line_text = captures.get(1).map(|m| m.as_str()).unwrap_or("");
        let col_text = captures.get(2).map(|m| m.as_str());
        let file_part = whole
            .strip_suffix(&format!(":{}", line_text))
            .unwrap_or(whole);
        let file_part = match col_text {
            Some(col) => file_part
                .strip_suffix(&format!(":{}:{}", line_text, col))
                .unwrap_or(whole),
            None => file_part,
        };
        let Ok(line) = line_text.parse::<usize>() else {
            continue;
        };
        let col = col_text.and_then(|value| value.parse::<usize>().ok());
        if file_part.is_empty() || line == 0 {
            continue;
        }
        let start = captures.get(0).map(|m| m.start()).unwrap_or(0);
        if frames.iter().any(|(at, frame)| {
            *at == start
                && frame.line == line
                && normalize_slashes(&frame.file) == normalize_slashes(file_part)
        }) {
            continue;
        }
        frames.push((
            start,
            TraceFrame {
                file: file_part.to_string(),
                line,
                col,
            },
        ));
    }
    frames.sort_by_key(|(at, _)| *at);
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for (_, frame) in frames {
        let key = (
            normalize_slashes(&frame.file),
            frame.line,
            frame.col.unwrap_or(0),
        );
        if seen.insert(key) {
            out.push(frame);
        }
    }
    out
}

fn neighbor_from_record(record: &EntityRecord, depth: usize, confidence: f64) -> CallGraphNeighbor {
    CallGraphNeighbor {
        entity_id: record.id.clone(),
        kind: record.kind.clone(),
        name: record.name.clone(),
        file: record.file.clone(),
        line: record.line,
        end_line: record.end_line.max(record.line),
        depth,
        confidence: round4(confidence),
        provenance: if confidence >= 0.999 {
            "lsp".to_string()
        } else {
            "heuristic".to_string()
        },
    }
}

fn call_neighbors(
    graph: &ProjectedGraph,
    records: &BTreeMap<String, EntityRecord>,
    roots: &[String],
    callers: bool,
    max_depth: usize,
    limit: usize,
) -> (Vec<CallGraphNeighbor>, usize) {
    let mut visited: BTreeSet<String> = roots.iter().cloned().collect();
    let mut frontier: Vec<String> = roots.to_vec();
    let mut rows = Vec::new();
    for depth in 1..=max_depth {
        if frontier.is_empty() {
            break;
        }
        let mut next = Vec::new();
        for current in &frontier {
            let targets: Vec<String> = if callers {
                graph
                    .callers_by_callee
                    .get(current)
                    .map(|set| set.iter().cloned().collect())
                    .unwrap_or_default()
            } else {
                graph
                    .callees_by_caller
                    .get(current)
                    .map(|set| set.iter().cloned().collect())
                    .unwrap_or_default()
            };
            for other in targets {
                if other.starts_with("external::") {
                    continue;
                }
                let Some(record) = records.get(&other) else {
                    continue;
                };
                if !visited.insert(other.clone()) {
                    continue;
                }
                let confidence = if callers {
                    graph
                        .call_confidence
                        .get(&(other.clone(), current.clone()))
                        .copied()
                        .unwrap_or(0.85) as f64
                } else {
                    graph
                        .call_confidence
                        .get(&(current.clone(), other.clone()))
                        .copied()
                        .unwrap_or(0.85) as f64
                };
                rows.push(neighbor_from_record(record, depth, confidence));
                next.push(other);
            }
        }
        frontier = next;
    }
    rows.sort_by(|a, b| {
        a.depth
            .cmp(&b.depth)
            .then_with(|| {
                b.confidence
                    .partial_cmp(&a.confidence)
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .then_with(|| a.entity_id.cmp(&b.entity_id))
    });
    let total = rows.len();
    rows.truncate(limit);
    (rows, total)
}

fn targets_by_file(targets: &[IssueTarget]) -> BTreeMap<String, Vec<String>> {
    let mut map: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for target in targets {
        map.entry(target.file.clone())
            .or_default()
            .push(target.entity_id.clone());
    }
    for ids in map.values_mut() {
        ids.sort();
        ids.dedup();
    }
    map
}

fn recent_changes(
    hist: &GitHistory,
    file_targets: &BTreeMap<String, Vec<String>>,
    options: &IssueDraftOptions,
    compat: &PrBriefOptions,
    excluded: &BTreeSet<String>,
) -> Result<(Vec<IssueChurnCommit>, usize), String> {
    if options.history_limit == 0 {
        return Ok((Vec::new(), 0));
    }
    let mut by_commit: BTreeMap<String, IssueChurnCommit> = BTreeMap::new();
    for (file, entity_ids) in file_targets {
        let Ok(history) = hist.path_history_at(Path::new(file), true, None) else {
            continue;
        };
        for path_commit in history {
            if author_excluded(
                &path_commit.author,
                &path_commit.author_email,
                compat,
                excluded,
            ) {
                continue;
            }
            if let Some(existing) = by_commit.get_mut(&path_commit.commit) {
                if !existing.files.contains(file) {
                    existing.files.push(file.clone());
                    existing.files.sort();
                    existing.file = existing.files[0].clone();
                }
                for id in entity_ids {
                    if !existing.targets.contains(id) {
                        existing.targets.push(id.clone());
                    }
                }
                existing.targets.sort();
                if existing.previous_path.is_none() {
                    existing.previous_path = path_commit
                        .old_path
                        .as_ref()
                        .map(|path| normalize_slashes(&path.to_string_lossy()));
                    existing.similarity = path_commit.similarity;
                }
                continue;
            }
            let secs = author_seconds(&path_commit.author_ts);
            let previous_path = path_commit
                .old_path
                .as_ref()
                .map(|path| normalize_slashes(&path.to_string_lossy()));
            by_commit.insert(
                path_commit.commit.clone(),
                IssueChurnCommit {
                    commit: path_commit.commit.clone(),
                    author: path_commit.author.clone(),
                    email: if options.include_emails && !path_commit.author_email.is_empty() {
                        Some(path_commit.author_email.clone())
                    } else {
                        None
                    },
                    timestamp: canonical_stamp(secs),
                    message: path_commit.message.lines().next().unwrap_or("").to_string(),
                    file: file.clone(),
                    files: vec![file.clone()],
                    previous_path,
                    similarity: path_commit.similarity,
                    targets: entity_ids.clone(),
                },
            );
        }
    }
    let mut rows: Vec<IssueChurnCommit> = by_commit.into_values().collect();
    rows.sort_by(|a, b| {
        b.timestamp
            .cmp(&a.timestamp)
            .then_with(|| a.commit.cmp(&b.commit))
    });
    let total = rows.len();
    rows.truncate(options.history_limit);
    Ok((rows, total))
}

fn ownership(
    hist: &GitHistory,
    root_text: &str,
    targets: &[IssueTarget],
    records: &BTreeMap<String, EntityRecord>,
    options: &IssueDraftOptions,
    compat: &PrBriefOptions,
    excluded: &BTreeSet<String>,
) -> Result<(Vec<IssueOwner>, usize), String> {
    let repo = hist.repo();
    let head_oid = hist.head().ok().flatten();
    let head_seconds = head_oid
        .and_then(|oid| repo.find_commit(oid).ok())
        .and_then(|commit| commit.author().ok().and_then(|author| author.time().ok()))
        .map(|time| time.seconds)
        .unwrap_or(0);
    let head_text = head_oid.map(|oid| oid.to_string());
    let mut accum: BTreeMap<String, AuthorAccum> = BTreeMap::new();
    let mut blame_cache: HashMap<String, Vec<crate::fs::git::BlameLine>> = HashMap::new();
    let mut meta_cache: HashMap<String, crate::workflow::pr_brief::CommitMeta> = HashMap::new();
    for target in targets {
        let record = records.get(&target.entity_id);
        let span = record
            .map(|record| (record.line, record.end_line.max(record.line)))
            .unwrap_or((target.line, target.end_line.max(target.line)));
        if span.0 == 0 {
            continue;
        }
        let file = record
            .map(|record| record.file.clone())
            .unwrap_or_else(|| target.file.clone());
        if !blame_cache.contains_key(&file) {
            let rows = crate::fs::git::blame_file_at(root_text, &file, head_text.as_deref())
                .unwrap_or_default();
            blame_cache.insert(file.clone(), rows);
        }
        let rows = &blame_cache[&file];
        let mut by_commit: BTreeMap<(String, String), usize> = BTreeMap::new();
        for row in rows {
            let start = row.line_number;
            let finish = row.line_number + row.line_count.saturating_sub(1);
            if finish < span.0 || start > span.1 {
                continue;
            }
            let overlap = finish.min(span.1) - start.max(span.0) + 1;
            *by_commit
                .entry((row.commit.clone(), row.author.clone()))
                .or_default() += overlap;
        }
        for ((commit, author), overlap) in by_commit {
            let meta = meta_cache
                .entry(commit.clone())
                .or_insert_with(|| commit_meta(repo, &commit, None));
            if author_excluded(&author, &meta.email, compat, excluded) {
                continue;
            }
            let entry = accum.entry(author.clone()).or_default();
            if entry.email.is_none() && !meta.email.is_empty() {
                entry.email = Some(meta.email.clone());
            }
            let recency = recency_weight(meta.seconds, head_seconds);
            entry.score += overlap as f64 * recency;
            entry.lines += overlap;
            entry.entities.insert(target.entity_id.clone());
            entry.touch(Some(&commit), meta.seconds, meta.stamp.clone());
        }
    }
    let total = accum.len();
    let mut rows: Vec<IssueOwner> = accum
        .into_iter()
        .map(|(author, row)| IssueOwner {
            author,
            email: if options.include_emails {
                row.email.filter(|email| !email.is_empty())
            } else {
                None
            },
            score: round4(row.score),
            lines: row.lines,
            commits: row.commits.len(),
            entities: row.entities.into_iter().collect(),
        })
        .collect();
    rows.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.author.cmp(&b.author))
    });
    rows.truncate(options.owner_limit);
    Ok((rows, total))
}

fn md_cell(text: &str) -> String {
    text.replace('|', "\\|").replace('\n', " ")
}

fn render_issue_markdown(draft: &IssueDraft, compact: bool) -> String {
    let mut out = String::new();
    out.push_str(&format!("# {}\n\n{}\n\n", draft.title, draft.summary));
    if draft.truncated {
        let t = &draft.truncation;
        out.push_str(&format!(
            "> Truncated: targets {}/{} · callers {}/{} · callees {}/{} · changes {}/{} · owners {}/{}\n\n",
            t.targets_shown,
            t.targets_total,
            t.callers_shown,
            t.callers_total,
            t.callees_shown,
            t.callees_total,
            t.churn_shown,
            t.churn_total,
            t.ownership_shown,
            t.ownership_total
        ));
    }
    if let Some(finding) = &draft.policy_finding {
        out.push_str("## Policy finding\n\n");
        out.push_str(&format!(
            "- **Rule:** `{}` ({})\n- **Message:** {}\n",
            finding.rule, finding.severity, finding.message
        ));
        if let Some(location) = format_finding_location(finding) {
            out.push_str(&format!("- **Location:** `{location}`\n"));
        }
        if let Some(entity) = &finding.entity_id {
            out.push_str(&format!("- **Entity:** `{entity}`\n"));
        }
        out.push('\n');
    }
    out.push_str("## Targets\n\n");
    out.push_str("| Entity | Kind | Location | Source |\n|---|---|---|---|\n");
    for target in &draft.targets {
        out.push_str(&format!(
            "| `{}` | {} | `{}:{}` | {} |\n",
            md_cell(&target.entity_id),
            md_cell(&target.kind),
            md_cell(&target.file),
            target.line,
            md_cell(&target.source)
        ));
    }
    out.push('\n');

    let call_graph = &draft.call_graph;
    if !call_graph.callers.is_empty() || !call_graph.callees.is_empty() {
        out.push_str("## Call-graph neighborhood\n\n");
        if compact {
            out.push_str(&format!(
                "- {} caller(s) within depth {}\n- {} callee(s) within depth {}\n\n",
                call_graph.callers_total,
                call_graph.max_depth,
                call_graph.callees_total,
                call_graph.max_depth
            ));
        } else {
            for (label, rows) in [
                ("Callers", &call_graph.callers),
                ("Callees", &call_graph.callees),
            ] {
                if rows.is_empty() {
                    continue;
                }
                out.push_str(&format!("### {label}\n\n"));
                out.push_str("| Entity | Depth | Confidence | Provenance | Location |\n|---|---:|---:|---|---|\n");
                for row in rows {
                    out.push_str(&format!(
                        "| `{}` | {} | {:.2} | {} | `{}:{}` |\n",
                        md_cell(&row.entity_id),
                        row.depth,
                        row.confidence,
                        md_cell(&row.provenance),
                        md_cell(&row.file),
                        row.line
                    ));
                }
                out.push('\n');
            }
        }
    }

    if !draft.recent_changes.is_empty() {
        out.push_str("## Recent changes\n\n");
        if compact {
            for row in draft.recent_changes.iter().take(5) {
                out.push_str(&format!(
                    "- `{}` {} — {}\n",
                    &row.commit[..row.commit.len().min(8)],
                    row.author,
                    row.message
                ));
            }
            out.push('\n');
        } else {
            out.push_str("| Commit | Author | When | Message | Files |\n|---|---|---|---|---|\n");
            for row in &draft.recent_changes {
                let files = row
                    .files
                    .iter()
                    .map(|file| format!("`{file}`"))
                    .collect::<Vec<_>>()
                    .join(", ");
                out.push_str(&format!(
                    "| `{}` | {} | {} | {} | {} |\n",
                    &row.commit[..row.commit.len().min(8)],
                    md_cell(&row.author),
                    md_cell(&row.timestamp),
                    md_cell(&row.message),
                    md_cell(&files)
                ));
            }
            out.push('\n');
        }
    }

    if !draft.ownership.is_empty() {
        out.push_str("## Ownership\n\n");
        out.push_str("| Author | Score | Lines | Commits | Entities |\n|---|---:|---:|---:|---|\n");
        for row in &draft.ownership {
            let name = match &row.email {
                Some(email) if !email.is_empty() => format!("{} <{}>", row.author, email),
                _ => row.author.clone(),
            };
            let entities = row
                .entities
                .iter()
                .map(|id| format!("`{id}`"))
                .collect::<Vec<_>>()
                .join(", ");
            out.push_str(&format!(
                "| {} | {:.2} | {} | {} | {} |\n",
                md_cell(&name),
                row.score,
                row.lines,
                row.commits,
                md_cell(&entities)
            ));
        }
        out.push('\n');
    }

    out.push_str("## Environment\n\n");
    let env = &draft.environment;
    out.push_str(&format!(
        "- **Branch:** {}\n- **HEAD:** `{}`\n- **Worktree clean:** {}\n",
        env.branch.as_deref().unwrap_or("(detached)"),
        env.head_sha.as_deref().unwrap_or("(unborn)"),
        if env.is_clean { "yes" } else { "no" }
    ));
    if !env.dirty_files.is_empty() {
        out.push_str(&format!(
            "- **Dirty files:** {}\n",
            env.dirty_files
                .iter()
                .map(|file| format!("`{file}`"))
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    out.push_str(&format!(
        "- **Platform:** {} ({})\n- **LSP:** {} (servers: {})\n",
        env.os,
        env.arch,
        if env.lsp.enabled {
            "enabled"
        } else {
            "disabled"
        },
        if env.lsp.configured_servers.is_empty() {
            "none".to_string()
        } else {
            env.lsp.configured_servers.join(", ")
        }
    ));
    if !draft.related_files.is_empty() {
        out.push_str("\n## Related files\n\n");
        for file in &draft.related_files {
            out.push_str(&format!("- `{file}`\n"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::GraphConfig;
    use crate::workflow::test_support::{assert_golden, fixture_repo};

    fn build(root: &Path, options: &IssueDraftOptions) -> Result<IssueDraft, String> {
        build_issue_draft_with_config(root, options, &GraphConfig::default(), [9u8; 32])
    }

    #[test]
    fn draft_resolves_targets_and_assembles_context() {
        let fixture = fixture_repo();
        let root = fixture.dir.path();
        let options = IssueDraftOptions {
            symbols: vec!["core.py::public_api".to_string()],
            ..IssueDraftOptions::default()
        };
        let draft = build(root, &options).unwrap();
        assert_eq!(draft.schema_version, 1);
        assert!(draft.title.contains("public_api"), "{}", draft.title);
        assert_eq!(draft.targets.len(), 1);
        let target = &draft.targets[0];
        assert_eq!(target.entity_id, "core.py::public_api");
        assert_eq!(target.source, "symbol");
        assert_eq!(target.file, "core.py");
        assert_eq!(target.line, 1);
        assert_eq!(target.end_line, 2);

        let callers: Vec<(&str, usize)> = draft
            .call_graph
            .callers
            .iter()
            .map(|row| (row.entity_id.as_str(), row.depth))
            .collect();
        assert!(callers.contains(&("app.py::handler", 1)), "{callers:?}");
        assert!(
            callers.contains(&("other.py::other_entry", 1)),
            "{callers:?}"
        );
        assert!(callers.contains(&("app.py::bridge", 2)), "{callers:?}");
        assert!(
            callers.contains(&("other.py::call_handler", 2)),
            "{callers:?}"
        );
        assert!(draft.call_graph.callees.is_empty());

        let authors: Vec<&str> = draft
            .recent_changes
            .iter()
            .map(|row| row.author.as_str())
            .collect();
        assert_eq!(authors, vec!["Carol", "Bob", "Alice"]);
        assert_eq!(draft.recent_changes[0].message, "polish");

        let owners: Vec<&str> = draft
            .ownership
            .iter()
            .map(|row| row.author.as_str())
            .collect();
        assert_eq!(owners, vec!["Carol", "Bob"]);
        assert!(draft.ownership.iter().all(|owner| owner.email.is_none()));
        assert!(draft
            .ownership
            .iter()
            .all(|owner| owner.entities == vec!["core.py::public_api".to_string()]));
        assert_eq!(draft.environment.branch.as_deref(), Some("main"));
        assert!(!draft.environment.unborn);
        assert!(draft.environment.is_clean);
        assert!(draft
            .environment
            .lsp
            .configured_servers
            .contains(&"python".to_string()));
        assert!(!draft.truncated);
    }

    #[test]
    fn draft_depth_one_limits_neighborhood_and_depth_two_expands_it() {
        let fixture = fixture_repo();
        let one = IssueDraftOptions {
            symbols: vec!["core.py::public_api".to_string()],
            depth: 1,
            ..IssueDraftOptions::default()
        };
        let draft = build(fixture.dir.path(), &one).unwrap();
        let callers: Vec<&str> = draft
            .call_graph
            .callers
            .iter()
            .map(|row| row.entity_id.as_str())
            .collect();
        assert_eq!(callers.len(), 2);
        assert!(callers.contains(&"app.py::handler"));
        assert!(callers.contains(&"other.py::other_entry"));
        assert!(draft
            .call_graph
            .callers
            .iter()
            .all(|row| row.provenance == "heuristic" || row.provenance == "lsp"));
    }

    #[test]
    fn draft_resolves_at_path_and_stack_trace_targets() {
        let fixture = fixture_repo();
        let root = fixture.dir.path();
        let at = IssueDraftOptions {
            at: vec!["app.py:5".to_string(), "core.py:2:5".to_string()],
            ..IssueDraftOptions::default()
        };
        let draft = build(root, &at).unwrap();
        let ids: Vec<&str> = draft
            .targets
            .iter()
            .map(|target| target.entity_id.as_str())
            .collect();
        assert_eq!(ids, vec!["app.py::handler", "core.py::public_api"]);

        let path = IssueDraftOptions {
            paths: vec!["other.py".to_string()],
            ..IssueDraftOptions::default()
        };
        let draft = build(root, &path).unwrap();
        let ids: Vec<&str> = draft
            .targets
            .iter()
            .map(|target| target.entity_id.as_str())
            .collect();
        assert_eq!(ids, vec!["other.py::other_entry", "other.py::call_handler"]);

        let trace = IssueDraftOptions {
            trace: Some(
                "Traceback (most recent call last):\n  File \"app.py\", line 6, in handler\n    return public_api(2)\n  at other_entry (other.py:5:12)\n  File \"/site-packages/requests/api.py\", line 10, in get\n"
                    .to_string(),
            ),
            ..IssueDraftOptions::default()
        };
        let draft = build(root, &trace).unwrap();
        let ids: Vec<&str> = draft
            .targets
            .iter()
            .map(|target| target.entity_id.as_str())
            .collect();
        assert_eq!(ids, vec!["app.py::handler", "other.py::other_entry"]);
        assert!(draft.targets.iter().all(|target| target.source == "trace"));

        let missing = IssueDraftOptions {
            trace: Some("File \"/external/only.py\", line 3, in f\n".to_string()),
            ..IssueDraftOptions::default()
        };
        assert!(build(root, &missing).is_err());
    }

    #[test]
    fn trace_parser_covers_common_languages() {
        let frames = parse_trace_frames(
            "thread 'main' panicked at src/lib.rs:12:5\n\
             at handler (src/app.ts:34:7)\n\
             at src/app.js:40\n\
             main.go:18 +0x1d\n\
             at com.example.Foo.bar(Foo.java:77)\n\
             File \"pkg/mod.py\", line 9, in f\n",
        );
        let pairs: Vec<(String, usize, Option<usize>)> = frames
            .into_iter()
            .map(|frame| (normalize_slashes(&frame.file), frame.line, frame.col))
            .collect();
        assert!(
            pairs.contains(&("src/lib.rs".to_string(), 12, Some(5))),
            "{pairs:?}"
        );
        assert!(
            pairs.contains(&("src/app.ts".to_string(), 34, Some(7))),
            "{pairs:?}"
        );
        assert!(
            pairs.contains(&("src/app.js".to_string(), 40, None)),
            "{pairs:?}"
        );
        assert!(
            pairs.contains(&("main.go".to_string(), 18, None)),
            "{pairs:?}"
        );
        assert!(
            pairs.contains(&("Foo.java".to_string(), 77, None)),
            "{pairs:?}"
        );
        assert!(
            pairs.contains(&("pkg/mod.py".to_string(), 9, None)),
            "{pairs:?}"
        );
    }

    #[test]
    fn draft_filters_and_truncates_with_metadata() {
        let fixture = fixture_repo();
        let options = IssueDraftOptions {
            symbols: vec!["core.py::public_api".to_string()],
            history_limit: 1,
            owner_limit: 1,
            max_callers: 1,
            max_callees: 1,
            max_targets: 1,
            include_emails: true,
            ..IssueDraftOptions::default()
        };
        let draft = build(fixture.dir.path(), &options).unwrap();
        assert!(draft.truncated);
        assert_eq!(draft.truncation.callers_total, 4);
        assert_eq!(draft.truncation.callers_shown, 1);
        assert_eq!(draft.truncation.churn_total, 3);
        assert_eq!(draft.truncation.churn_shown, 1);
        assert_eq!(draft.truncation.ownership_total, 2);
        assert_eq!(draft.truncation.ownership_shown, 1);
        assert_eq!(draft.ownership.len(), 1);
        assert_eq!(draft.ownership[0].author, "Carol");
        assert_eq!(
            draft.ownership[0].email.as_deref(),
            Some("carol@example.com")
        );
        assert_eq!(draft.recent_changes.len(), 1);
        assert_eq!(draft.recent_changes[0].author, "Carol");
        assert_eq!(
            draft.recent_changes[0].email.as_deref(),
            Some("carol@example.com")
        );

        let excluded = IssueDraftOptions {
            symbols: vec!["core.py::public_api".to_string()],
            exclude_authors: vec!["carol".to_string()],
            ..IssueDraftOptions::default()
        };
        let draft = build(fixture.dir.path(), &excluded).unwrap();
        assert!(draft.ownership.iter().all(|row| row.author != "Carol"));
        assert!(draft.recent_changes.iter().all(|row| row.author != "Carol"));
        assert_eq!(draft.ownership[0].author, "Bob");
    }

    #[test]
    fn draft_validates_targets_and_limits() {
        let fixture = fixture_repo();
        let root = fixture.dir.path();
        assert!(build(root, &IssueDraftOptions::default())
            .unwrap_err()
            .contains("needs at least one target"));
        let missing = IssueDraftOptions {
            symbols: vec!["core.py::does_not_exist".to_string()],
            ..IssueDraftOptions::default()
        };
        assert!(build(root, &missing).unwrap_err().contains("not found"));
        let bad_at = IssueDraftOptions {
            at: vec!["app.py".to_string()],
            ..IssueDraftOptions::default()
        };
        assert!(build(root, &bad_at).unwrap_err().contains("FILE:LINE"));
        let far_at = IssueDraftOptions {
            at: vec!["app.py:999".to_string()],
            ..IssueDraftOptions::default()
        };
        assert!(build(root, &far_at)
            .unwrap_err()
            .contains("no indexed entity"));
        let bad_depth = IssueDraftOptions {
            symbols: vec!["core.py::public_api".to_string()],
            depth: 0,
            ..IssueDraftOptions::default()
        };
        assert!(build(root, &bad_depth)
            .unwrap_err()
            .contains("depth must be between 1 and 10"));
        let no_targets = IssueDraftOptions {
            symbols: vec!["core.py::public_api".to_string()],
            max_targets: 0,
            ..IssueDraftOptions::default()
        };
        assert!(build(root, &no_targets)
            .unwrap_err()
            .contains("max_targets"));
    }

    #[test]
    fn draft_matches_golden_json_and_markdown() {
        let fixture = fixture_repo();
        let options = IssueDraftOptions {
            symbols: vec!["core.py::public_api".to_string()],
            depth: 1,
            ..IssueDraftOptions::default()
        };
        let draft = build(fixture.dir.path(), &options).unwrap();
        let json = serde_json::to_string_pretty(&draft.to_json().unwrap()).unwrap() + "\n";
        assert_golden("issue_draft.json", &json);
        assert_golden("issue_draft.md", &draft.to_markdown());
    }
}

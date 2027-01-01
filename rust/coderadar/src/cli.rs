//! Unit 4: the Rust CLI front door.

use std::path::{Path, PathBuf};

use clap::{Parser, Subcommand};

/// A CLI failure that carries its own exit code.
///
/// `DisplayHelp` and `DisplayVersion` are successes (code 0, message on
/// stdout); usage errors exit 2; runtime errors exit 1 — the same contract as
/// the Python CLI.
#[derive(Debug)]
pub struct Failure {
    /// The text to print.
    pub message: String,
    /// Process exit code.
    pub code: u8,
}

impl Failure {
    fn usage(message: String) -> Self {
        Self { message, code: 2 }
    }

    fn display(message: String) -> Self {
        Self { message, code: 0 }
    }
}

impl From<String> for Failure {
    fn from(message: String) -> Self {
        classify_error(message)
    }
}

/// Translate the port's typed error strings into the CLI contract the
/// Python reference exposes through `_fail`/`_edit`: usage and invalid
/// input exit 2, not-found and engine failures exit 1, and mutation
/// policy/stale refusals render as mutation prose and exit 2.
fn classify_error(message: String) -> Failure {
    if let Some(detail) = message.strip_prefix("InvalidRequest: ") {
        return Failure {
            message: detail.to_string(),
            code: 2,
        };
    }
    if let Some(detail) = message.strip_prefix("NotFound: ") {
        let rendered = if detail.starts_with("Entity `")
            && detail.ends_with("not found.")
            && !detail.contains("Try ")
            && !detail.contains("Did you mean")
        {
            format!("{detail}\nTry `coderadar search` to locate it.")
        } else {
            detail.to_string()
        };
        return Failure {
            message: rendered,
            code: 1,
        };
    }
    if let Some(raw) = message.strip_prefix("MutationFailed: ") {
        let rendered = crate::render_remaining::mutation_error(
            raw.to_string(),
            "`coderadar_update_file`".to_string(),
        )
        .unwrap_or_else(|_| message.clone());
        let lower = raw.to_lowercase();
        let refusal = raw.contains("PolicyViolation")
            || raw.contains("RejectedPolicy")
            || lower.contains("policy")
            || lower.contains("allow list")
            || raw.contains("StaleIndex")
            || raw.contains("HashMismatch")
            || raw.contains("RejectedStale")
            || lower.contains("stale edit rejected")
            || lower.contains("content changed since planning");
        return Failure {
            message: rendered,
            code: if refusal { 2 } else { 1 },
        };
    }
    if let Some(detail) = message.strip_prefix("EngineError: ") {
        return Failure {
            message: detail.to_string(),
            code: 1,
        };
    }
    if let Some(detail) = message.strip_prefix("ContentUnavailable: ") {
        return Failure {
            message: detail.to_string(),
            code: 1,
        };
    }
    if let Some(detail) = message.strip_prefix("TemporalUnsupported: ") {
        return Failure {
            message: detail.to_string(),
            code: 2,
        };
    }
    if message.starts_with("NoIndex:") {
        return Failure {
            message: "No index for this project. Run `coderadar init` to create one.".to_string(),
            code: 1,
        };
    }
    if message.starts_with("usage: ") || message.starts_with("missing ") {
        return Failure { message, code: 2 };
    }
    Failure { message, code: 1 }
}
use serde_json::Value;

use crate::{annotations_ops as notes, port, render, state};

#[derive(Parser)]
#[command(
    name = "coderadar",
    version = concat!(env!("CARGO_PKG_VERSION"), " (spec v3.6)"),
    about = "Live semantic graph of your codebase"
)]
struct Cli {
    /// Project root (defaults to the nearest `.coderadar` marker)
    #[arg(short = 'C', long)]
    project: Option<PathBuf>,
    /// Output format: text for people, json for scripts
    #[arg(long, global = true, default_value = "text", value_parser = ["text", "json"])]
    format: String,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Create a store and index the project
    Init {
        path: Option<PathBuf>,
        #[arg(long)]
        force: bool,
    },
    /// Index freshness and graph statistics
    Status {
        #[arg(long, default_value = "text", value_parser = ["text", "json"])]
        format: String,
    },
    /// Keyword search over names, signatures and docstrings
    Search {
        query: String,
        #[arg(long)]
        kind: Option<String>,
        #[arg(long, default_value_t = 10, allow_hyphen_values = true)]
        top_k: i64,
        #[arg(long, default_value = "text", value_parser = ["text", "json"])]
        format: String,
    },
    /// One entity's full record
    Node {
        id: String,
        #[arg(long)]
        neighbors: bool,
    },
    /// Direct callers of an entity
    Callers { id: String },
    /// Direct callees of an entity
    Callees { id: String },
    /// Transitive callers (blast radius)
    Affected {
        id: String,
        #[arg(long, default_value_t = 5, allow_hyphen_values = true)]
        max_depth: i64,
    },
    /// Source and call paths for named symbols
    Explore {
        /// Symbols to explore
        symbols: Vec<String>,
        /// Free text naming the symbols
        #[arg(short = 'q', long)]
        query: Option<String>,
        #[arg(long, default_value = "both", value_parser = ["downstream", "upstream", "both"])]
        direction: String,
        #[arg(long, default_value_t = 8, allow_hyphen_values = true)]
        max_files: i64,
    },
    /// Breadth-first graph traversal
    Traverse {
        id: String,
        #[arg(long, default_value = "both", value_parser = ["downstream", "upstream", "both"])]
        direction: String,
        /// Comma-separated edge kinds: calls, imports, extends
        #[arg(long, value_delimiter = ',')]
        edge_kinds: Vec<String>,
        #[arg(long, default_value_t = 3, allow_hyphen_values = true)]
        max_depth: i64,
    },
    /// Run a Pest query over the projection
    Query {
        text: String,
        #[arg(long, default_value = "text", value_parser = ["text", "table", "json"])]
        format: String,
    },
    /// Functions unreachable from any entry point
    DeadCode {
        #[arg(long, default_value_t = 0.6, allow_hyphen_values = true)]
        min_confidence: f64,
        #[arg(long)]
        include_test_reachable: bool,
        #[arg(long, default_value_t = 100, allow_hyphen_values = true)]
        max_findings: i64,
        #[arg(long, default_value = "text", value_parser = ["text", "json"])]
        format: String,
    },
    /// Code-smell findings
    Smells {
        #[arg(long)]
        entity_id: Option<String>,
        #[arg(long)]
        rule_id: Option<String>,
        #[arg(long, default_value = "normal")]
        strictness: String,
        #[arg(long, default_value = "text", value_parser = ["text", "json"])]
        format: String,
    },
    /// Duplicate-code groups
    Clones {
        #[arg(long, default_value_t = 10, allow_hyphen_values = true)]
        min_lines: i64,
        #[arg(long, default_value_t = 0.8, allow_hyphen_values = true)]
        min_similarity: f64,
        #[arg(long, default_value_t = 100, allow_hyphen_values = true)]
        max_groups: i64,
        #[arg(long, default_value = "text", value_parser = ["text", "json"])]
        format: String,
    },
    /// Call cycles (strongly connected components) across files, functions or types
    Cycles {
        #[arg(long, default_value = "file", value_parser = ["file", "function", "type"])]
        level: String,
        #[arg(long, default_value_t = 2, allow_hyphen_values = true)]
        min_size: i64,
        #[arg(long, default_value = "text", value_parser = ["text", "json"])]
        format: String,
    },
    /// Coupling report: function hubs and per-type fan-in/fan-out
    Coupling {
        #[arg(long, default_value_t = 12, allow_hyphen_values = true)]
        min_fanout: i64,
        #[arg(long, default_value_t = 8, allow_hyphen_values = true)]
        min_complexity: i64,
        #[arg(long)]
        types: Option<String>,
        #[arg(long, default_value = "text", value_parser = ["text", "json"])]
        format: String,
    },
    /// Scaffolding debt and (optionally) secrets
    Scaffolding {
        #[arg(long)]
        include_secrets: bool,
        #[arg(long, default_value_t = 100, allow_hyphen_values = true)]
        max_findings: i64,
        #[arg(long, default_value = "text", value_parser = ["text", "json"])]
        format: String,
    },
    /// Raw blob bytes by content digest
    BlobGet { digest: String },
    /// Files modified after the index was built
    StaleFiles { paths: Vec<String> },
    /// Line-numbered source for one entity
    ReadSource { id: String },
    /// Entities as they were at a recorded instant
    AsOf {
        /// Timestamp (omit when addressing a commit with `--at`)
        timestamp: Option<String>,
        /// Symbols to look up as of that instant
        symbols: Vec<String>,
        /// Free text naming the symbols
        #[arg(short = 'q', long)]
        query: Option<String>,
        #[arg(long, default_value = "main")]
        branch: String,
        #[arg(long)]
        strict: bool,
        #[arg(long)]
        at: Option<String>,
        #[arg(long)]
        valid: bool,
    },
    /// Every content version of a file
    #[command(name = "history", alias = "history-of")]
    History { file: String },
    /// Entity changes between two instants
    ChangesBetween {
        #[arg(long)]
        t1: Option<String>,
        #[arg(long)]
        t2: Option<String>,
        /// Deprecated positional t1/t2
        positional: Vec<String>,
        #[arg(long)]
        scope: Option<String>,
        #[arg(long, default_value = "main")]
        branch: String,
        #[arg(long)]
        valid: bool,
    },
    /// Ledger lineages
    Branches,
    /// Compute embeddings for every indexed entity
    ComputeEmbeddings {
        #[arg(long)]
        model: Option<String>,
        #[arg(long, default_value_t = 32, allow_hyphen_values = true)]
        batch_size: i64,
        #[arg(long)]
        recompute: bool,
    },
    /// Semantic search over entity embeddings
    SearchSimilar {
        query: String,
        #[arg(long, default_value_t = 10, allow_hyphen_values = true)]
        top_k: i64,
    },
    /// Hybrid keyword + vector search
    SearchHybrid {
        query: String,
        #[arg(long, default_value_t = 10, allow_hyphen_values = true)]
        top_k: i64,
        #[arg(long, default_value = "")]
        query_text: String,
    },
    /// Replace a function/method body (dry-run by default)
    ReplaceBody {
        id: String,
        body: String,
        #[arg(long)]
        expected_hash: Option<String>,
        #[arg(long)]
        apply: bool,
    },
    /// Update a signature (dry-run by default)
    UpdateSignature {
        id: String,
        signature: String,
        #[arg(long)]
        inject_defaults: bool,
        #[arg(long)]
        apply: bool,
    },
    /// Rename an entity and its references (dry-run by default)
    Rename {
        id: String,
        new_name: String,
        #[arg(long)]
        apply: bool,
    },
    /// Insert a new entity (dry-run by default)
    CreateEntity {
        file: PathBuf,
        language: String,
        kind: String,
        name: String,
        body: String,
        #[arg(long)]
        decorator: Vec<String>,
        #[arg(long, default_value = "end")]
        anchor: String,
        #[arg(long)]
        signature: Option<String>,
        #[arg(long)]
        apply: bool,
    },
    /// Sync one file into the graph
    UpdateFile {
        file: PathBuf,
        #[arg(long)]
        content: Option<String>,
    },
    /// Mint a checklist annotation
    Annotate { about: String, body: String },
    /// Mint a freeform comment
    Comment { about: String, body: String },
    /// Annotations anchored to a concept
    AnnotationsOn { target: String },
    /// Comments anchored to a concept
    CommentsOn { target: String },
    /// Unchecked checklist items
    OpenItems {
        /// Prefix on the annotated id (`a.py` covers `a.py::f`)
        #[arg(long)]
        scope: Option<String>,
        /// Deprecated positional scope
        scope_pos: Option<String>,
    },
    /// Export all note rows as JSON
    ExportAnnotations {
        /// File to write (default: print the JSON document)
        #[arg(long)]
        out: Option<PathBuf>,
        /// Store file to read (default: the loaded project's store)
        #[arg(long)]
        store: Option<PathBuf>,
    },
    /// Replay an annotation export
    ImportAnnotations {
        path: PathBuf,
        /// Store file to write (default: the loaded project's store)
        #[arg(long)]
        store: Option<PathBuf>,
        /// An id that already exists refuses, or is skipped
        #[arg(long, default_value = "skip", value_parser = ["error", "skip"])]
        on_conflict: String,
    },
    /// Additional parity commands (captured verbatim)
    #[command(external_subcommand)]
    External(Vec<String>),
    /// Model Context Protocol server
    #[cfg(feature = "mcp")]
    Mcp {
        #[command(subcommand)]
        action: McpCommand,
    },
}

#[cfg(feature = "mcp")]
#[derive(Subcommand)]
enum McpCommand {
    /// Serve JSON-RPC on stdin/stdout
    Serve {
        #[arg(long)]
        path: Option<PathBuf>,
    },
}

fn flag_value(args: &[String], index: &mut usize, flag: &str) -> Result<String, String> {
    *index += 1;
    args.get(*index)
        .cloned()
        .ok_or_else(|| format!("usage: {flag} requires a value"))
}

fn run_pr_command(tail: &[String], project: &Path) -> Result<(), String> {
    let Some(sub) = tail.first().map(String::as_str) else {
        return Err("usage: pr brief|check|create".to_string());
    };
    match sub {
        "brief" => run_pr_brief(&tail[1..], project),
        "check" => run_pr_check(&tail[1..], project),
        "create" => run_pr_create(&tail[1..], project),
        other => Err(format!("usage: No such command 'pr {other}'.")),
    }
}

fn run_pr_check(args: &[String], project: &Path) -> Result<(), String> {
    let mut base: Option<String> = None;
    let mut head: Option<String> = None;
    let mut worktree = false;
    let mut strict = false;
    let mut max_items: i64 = 200;
    let mut format = "text".to_string();
    let mut index = 0usize;
    while index < args.len() {
        match args[index].as_str() {
            "--base" => base = Some(flag_value(args, &mut index, "--base")?),
            "--head" => head = Some(flag_value(args, &mut index, "--head")?),
            "--worktree" => worktree = true,
            "--strict" => strict = true,
            "--max-items" => {
                max_items = flag_value(args, &mut index, "--max-items")?
                    .parse::<i64>()
                    .map_err(|_| "usage: --max-items expects an integer".to_string())?;
            }
            "--format" => {
                let value = flag_value(args, &mut index, "--format")?;
                match value.as_str() {
                    "text" | "json" => format = value,
                    other => {
                        return Err(format!(
                            "usage: Invalid value for '--format': '{other}' is not one of 'text', 'json'."
                        ));
                    }
                }
            }
            other if other.starts_with('-') => {
                return Err(format!("usage: No such option: {other}"));
            }
            other => {
                return Err(format!("usage: Got unexpected extra argument ({other})"));
            }
        }
        index += 1;
    }
    if max_items <= 0 {
        return Err("InvalidRequest: max_items must be at least 1".to_string());
    }
    let params = crate::api::PrCheckParams {
        base,
        head,
        worktree,
        max_items: max_items as usize,
        strict,
    };
    let report = api_project(project).pr_check_typed(params)?;
    let failed = report.status == "fail";
    if format == "json" {
        println!("{}", pretty(&report.to_json()?)?);
    } else {
        println!("{}", report.to_text());
    }
    if failed {
        return Err(String::new());
    }
    Ok(())
}

fn run_issue_command(tail: &[String], project: &Path) -> Result<(), String> {
    let Some(sub) = tail.first().map(String::as_str) else {
        return Err("usage: issue draft|create|from-diff".to_string());
    };
    match sub {
        "draft" => run_issue_draft(&tail[1..], project),
        "create" => run_issue_create(&tail[1..], project),
        "from-diff" => run_issue_from_diff(&tail[1..], project),
        other => Err(format!("usage: No such command 'issue {other}'.")),
    }
}

fn parse_md_json_format(value: &str) -> Result<String, String> {
    match value {
        "md" | "markdown" | "json" => Ok(value.to_string()),
        other => Err(format!(
            "usage: Invalid value for '--format': '{other}' is not one of 'md', 'json'."
        )),
    }
}

fn run_issue_draft(args: &[String], project: &Path) -> Result<(), String> {
    let (params, format) = parse_issue_draft(args, &mut |_, _| Ok(false))?;
    if format == "json" {
        let value: Value = api_project(project).issue_draft(params)?.into();
        println!("{}", pretty(&value)?);
    } else {
        println!("{}", api_project(project).issue_draft_markdown(params)?);
    }
    Ok(())
}

/// Reads one option the shared parsers do not know. Returns whether it did.
type ExtraFlag<'a> = &'a mut dyn FnMut(&[String], &mut usize) -> Result<bool, String>;

fn parse_issue_draft(
    args: &[String],
    extra: ExtraFlag<'_>,
) -> Result<(crate::api::IssueDraftParams, String), String> {
    let mut symbols = Vec::new();
    let mut at = Vec::new();
    let mut paths = Vec::new();
    let mut trace: Option<String> = None;
    let mut depth: i64 = 2;
    let mut history_limit: i64 = 10;
    let mut owner_limit: i64 = 3;
    let mut max_callers: i64 = 50;
    let mut max_callees: i64 = 50;
    let mut max_targets: i64 = 50;
    let mut include_emails = false;
    let mut include_bots = false;
    let mut compact = false;
    let mut exclude_authors = Vec::new();
    let mut format = "md".to_string();
    let mut index = 0usize;
    while index < args.len() {
        if extra(args, &mut index)? {
            index += 1;
            continue;
        }
        match args[index].as_str() {
            "--symbol" => symbols.push(flag_value(args, &mut index, "--symbol")?),
            "--at" => at.push(flag_value(args, &mut index, "--at")?),
            "--path" => paths.push(flag_value(args, &mut index, "--path")?),
            "--trace" => {
                let raw = flag_value(args, &mut index, "--trace")?;
                let text = if raw == "-" {
                    read_stdin()?
                } else {
                    std::fs::read_to_string(&raw).unwrap_or(raw)
                };
                trace = Some(text);
            }
            "--depth" => {
                depth = flag_value(args, &mut index, "--depth")?
                    .parse::<i64>()
                    .map_err(|_| "usage: --depth expects an integer".to_string())?;
            }
            "--history-limit" => {
                history_limit = flag_value(args, &mut index, "--history-limit")?
                    .parse::<i64>()
                    .map_err(|_| "usage: --history-limit expects an integer".to_string())?;
            }
            "--owner-limit" => {
                owner_limit = flag_value(args, &mut index, "--owner-limit")?
                    .parse::<i64>()
                    .map_err(|_| "usage: --owner-limit expects an integer".to_string())?;
            }
            "--max-callers" => {
                max_callers = flag_value(args, &mut index, "--max-callers")?
                    .parse::<i64>()
                    .map_err(|_| "usage: --max-callers expects an integer".to_string())?;
            }
            "--max-callees" => {
                max_callees = flag_value(args, &mut index, "--max-callees")?
                    .parse::<i64>()
                    .map_err(|_| "usage: --max-callees expects an integer".to_string())?;
            }
            "--max-targets" => {
                max_targets = flag_value(args, &mut index, "--max-targets")?
                    .parse::<i64>()
                    .map_err(|_| "usage: --max-targets expects an integer".to_string())?;
            }
            "--exclude-author" => {
                exclude_authors.push(flag_value(args, &mut index, "--exclude-author")?);
            }
            "--include-emails" => include_emails = true,
            "--include-bots" => include_bots = true,
            "--compact" => compact = true,
            "--format" => {
                let value = flag_value(args, &mut index, "--format")?;
                format = parse_md_json_format(&value)?;
            }
            other if other.starts_with('-') => {
                return Err(format!("usage: No such option: {other}"));
            }
            other => {
                return Err(format!("usage: Got unexpected extra argument ({other})"));
            }
        }
        index += 1;
    }
    if !(1..=10).contains(&depth) {
        return Err("InvalidRequest: depth must be between 1 and 10".to_string());
    }
    if history_limit < 0 || owner_limit < 0 || max_callers < 0 || max_callees < 0 || max_targets < 1
    {
        return Err(
            "InvalidRequest: limits must be non-negative and max_targets must be at least 1"
                .to_string(),
        );
    }
    Ok((
        crate::api::IssueDraftParams {
            symbols,
            at,
            paths,
            trace,
            depth: depth as usize,
            history_limit: history_limit as usize,
            owner_limit: owner_limit as usize,
            max_callers: max_callers as usize,
            max_callees: max_callees as usize,
            max_targets: max_targets as usize,
            include_emails,
            exclude_authors,
            include_bots,
            compact,
        },
        format,
    ))
}

fn run_issue_from_diff(args: &[String], project: &Path) -> Result<(), String> {
    let mut base: Option<String> = None;
    let mut head: Option<String> = None;
    let mut worktree = false;
    let mut strict = false;
    let mut max_drafts: i64 = 50;
    let mut max_items: i64 = 200;
    let mut compact = false;
    let mut format = "md".to_string();
    let mut index = 0usize;
    while index < args.len() {
        match args[index].as_str() {
            "--base" => base = Some(flag_value(args, &mut index, "--base")?),
            "--head" => head = Some(flag_value(args, &mut index, "--head")?),
            "--worktree" => worktree = true,
            "--strict" => strict = true,
            "--compact" => compact = true,
            "--max-drafts" => {
                max_drafts = flag_value(args, &mut index, "--max-drafts")?
                    .parse::<i64>()
                    .map_err(|_| "usage: --max-drafts expects an integer".to_string())?;
            }
            "--max-items" => {
                max_items = flag_value(args, &mut index, "--max-items")?
                    .parse::<i64>()
                    .map_err(|_| "usage: --max-items expects an integer".to_string())?;
            }
            "--format" => {
                let value = flag_value(args, &mut index, "--format")?;
                format = parse_md_json_format(&value)?;
            }
            other if other.starts_with('-') => {
                return Err(format!("usage: No such option: {other}"));
            }
            other => {
                return Err(format!("usage: Got unexpected extra argument ({other})"));
            }
        }
        index += 1;
    }
    if max_drafts <= 0 || max_items <= 0 {
        return Err("InvalidRequest: max_drafts and max_items must be at least 1".to_string());
    }
    let draft = crate::api::IssueDraftParams {
        compact,
        ..Default::default()
    };
    let params = crate::api::IssueFromDiffParams {
        base,
        head,
        worktree,
        strict,
        max_drafts: max_drafts as usize,
        max_items: max_items as usize,
        draft,
    };
    if format == "json" {
        let value: Value = api_project(project).issue_from_diff(params)?.into();
        println!("{}", pretty(&value)?);
    } else {
        println!("{}", api_project(project).issue_from_diff_markdown(params)?);
    }
    Ok(())
}

fn run_pr_brief(args: &[String], project: &Path) -> Result<(), String> {
    let (params, format) = parse_pr_brief(args, &mut |_, _| Ok(false))?;
    if format == "json" {
        let value: Value = api_project(project).pr_brief(params)?.into();
        println!("{}", pretty(&value)?);
    } else {
        println!("{}", api_project(project).pr_brief_markdown(params)?);
    }
    Ok(())
}

fn parse_pr_brief(
    args: &[String],
    extra: ExtraFlag<'_>,
) -> Result<(crate::api::PrBriefParams, String), String> {
    let mut base: Option<String> = None;
    let mut head: Option<String> = None;
    let mut worktree = false;
    let mut max_items: i64 = 200;
    let mut reviewer_limit: i64 = 3;
    let mut history_limit: i64 = 10;
    let mut include_emails = false;
    let mut include_bots = false;
    let mut exclude_authors: Vec<String> = Vec::new();
    let mut format = "md".to_string();
    let mut index = 0usize;
    while index < args.len() {
        if extra(args, &mut index)? {
            index += 1;
            continue;
        }
        let arg = args[index].as_str();
        match arg {
            "--base" => base = Some(flag_value(args, &mut index, "--base")?),
            "--head" => head = Some(flag_value(args, &mut index, "--head")?),
            "--format" => {
                let value = flag_value(args, &mut index, "--format")?;
                match value.as_str() {
                    "md" | "markdown" | "json" => format = value,
                    other => {
                        return Err(format!(
                            "usage: Invalid value for '--format': '{other}' is not one of 'md', 'json'."
                        ));
                    }
                }
            }
            "--max-items" => {
                max_items = flag_value(args, &mut index, "--max-items")?
                    .parse::<i64>()
                    .map_err(|_| "usage: --max-items expects an integer".to_string())?;
            }
            "--reviewer-limit" => {
                reviewer_limit = flag_value(args, &mut index, "--reviewer-limit")?
                    .parse::<i64>()
                    .map_err(|_| "usage: --reviewer-limit expects an integer".to_string())?;
            }
            "--history-limit" => {
                history_limit = flag_value(args, &mut index, "--history-limit")?
                    .parse::<i64>()
                    .map_err(|_| "usage: --history-limit expects an integer".to_string())?;
            }
            "--exclude-author" => {
                exclude_authors.push(flag_value(args, &mut index, "--exclude-author")?);
            }
            "--worktree" => worktree = true,
            "--include-emails" => include_emails = true,
            "--include-bots" => include_bots = true,
            other if other.starts_with('-') => {
                return Err(format!("usage: No such option: {other}"));
            }
            other => {
                return Err(format!("usage: Got unexpected extra argument ({other})"));
            }
        }
        index += 1;
    }
    if max_items <= 0 {
        return Err("InvalidRequest: max_items must be at least 1".to_string());
    }
    if reviewer_limit < 0 || history_limit < 0 {
        return Err(
            "InvalidRequest: reviewer_limit and history_limit must not be negative".to_string(),
        );
    }
    Ok((
        crate::api::PrBriefParams {
            base,
            head,
            worktree,
            max_items: max_items as usize,
            reviewer_limit: reviewer_limit as usize,
            history_limit: history_limit as usize,
            include_emails,
            exclude_authors,
            include_bots,
        },
        format,
    ))
}

/// Options that `issue create` and `pr create` add to `draft` and `brief`.
#[derive(Default)]
struct FilingFlags {
    title: Option<String>,
    body: Option<String>,
    body_file: Option<String>,
    labels: Vec<String>,
    repo: Option<String>,
    draft: bool,
    allow_duplicate: bool,
    apply: bool,
    json: bool,
}

impl FilingFlags {
    fn take(&mut self, issue: bool, args: &[String], index: &mut usize) -> Result<bool, String> {
        match args[*index].as_str() {
            "--title" => self.title = Some(flag_value(args, index, "--title")?),
            "--body" => self.body = Some(flag_value(args, index, "--body")?),
            "--body-file" => self.body_file = Some(flag_value(args, index, "--body-file")?),
            "--label" => self.labels.push(flag_value(args, index, "--label")?),
            "--repo" => self.repo = Some(flag_value(args, index, "--repo")?),
            "--apply" => self.apply = true,
            "--allow-duplicate" if issue => self.allow_duplicate = true,
            "--draft" if !issue => self.draft = true,
            "--format" => {
                let value = flag_value(args, index, "--format")?;
                self.json = match value.as_str() {
                    "text" => false,
                    "json" => true,
                    other => {
                        return Err(format!(
                            "usage: Invalid value for '--format': '{other}' is not one of 'text', 'json'."
                        ));
                    }
                };
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    fn own_text(&mut self) -> Result<Option<String>, String> {
        match (self.body.take(), self.body_file.take()) {
            (Some(_), Some(_)) => {
                Err("usage: pass either --body or --body-file, not both".to_string())
            }
            (None, Some(path)) if path == "-" => read_stdin().map(Some),
            (None, Some(path)) => std::fs::read_to_string(&path)
                .map(Some)
                .map_err(|error| format!("InvalidRequest: cannot read {path}: {error}")),
            (body, None) => Ok(body),
        }
    }
}

fn print_filing(report: &core_indexer::workflow::FilingReport, json: bool) -> Result<(), String> {
    if json {
        println!("{}", pretty(&report.to_json()?)?);
        return Ok(());
    }
    println!("{}", report.to_text());
    if report.dry_run {
        eprintln!("\nNothing was sent. Pass --apply to file it.");
    }
    Ok(())
}

fn run_issue_create(args: &[String], project: &Path) -> Result<(), String> {
    let reads_stdin = |flag: &str| {
        args.windows(2)
            .any(|pair| pair[0] == flag && pair[1] == "-")
    };
    if reads_stdin("--trace") && reads_stdin("--body-file") {
        return Err("usage: only one of --trace and --body-file can read stdin".to_string());
    }
    let mut flags = FilingFlags::default();
    let (draft, _) = parse_issue_draft(args, &mut |args, index| flags.take(true, args, index))?;
    let report = api_project(project).issue_create_typed(crate::api::IssueCreateParams {
        draft,
        body: flags.own_text()?,
        title: flags.title,
        labels: flags.labels,
        repo: flags.repo,
        allow_duplicate: flags.allow_duplicate,
        dry_run: !flags.apply,
    })?;
    print_filing(&report, flags.json)
}

fn run_pr_create(args: &[String], project: &Path) -> Result<(), String> {
    let mut flags = FilingFlags::default();
    let (brief, _) = parse_pr_brief(args, &mut |args, index| flags.take(false, args, index))?;
    let report = api_project(project).pr_create_typed(crate::api::PrCreateParams {
        brief,
        body: flags.own_text()?,
        title: flags.title,
        labels: flags.labels,
        repo: flags.repo,
        draft: flags.draft,
        dry_run: !flags.apply,
    })?;
    print_filing(&report, flags.json)
}

fn run_external(args: Vec<String>, project: &Path) -> Result<(), String> {
    let Some(name) = args.first().cloned() else {
        return Err("missing parity command".to_string());
    };
    let tail = &args[1..];
    if tail.iter().any(|value| value == "-h" || value == "--help") {
        let nested = matches!(name.as_str(), "pr" | "issue")
            .then(|| {
                tail.first()
                    .filter(|value| !value.starts_with('-'))
                    .cloned()
            })
            .flatten();
        if let Some(usage) = nested
            .as_deref()
            .and_then(|sub| crate::usage::for_command(&format!("{name} {sub}")))
            .or_else(|| crate::usage::for_command(&name))
        {
            println!("{usage}");
            return Ok(());
        }
    }
    let external_flag = |name: &str| -> Option<String> {
        tail.iter()
            .position(|value| value == name)
            .and_then(|index| tail.get(index + 1))
            .cloned()
    };
    let external_flags = |name: &str| -> Vec<String> {
        tail.iter()
            .enumerate()
            .filter(|(_, value)| *value == name)
            .filter_map(|(index, _)| tail.get(index + 1).cloned())
            .collect()
    };
    match name.as_str() {
        "pr" => {
            run_pr_command(tail, project)?;
        }
        "issue" => {
            run_issue_command(tail, project)?;
        }
        "migrate" => {
            const MIGRATE_USAGE: &str = "Usage: coderadar migrate annotations --export annotations.json --okfgraph DB [OPTIONS]";
            if tail.iter().any(|value| value == "-h" || value == "--help") {
                println!(
                    "{MIGRATE_USAGE}\n\n\
                     Import a pre-exported `coderadar.annotations.v1` JSON document into the\n\
                     OKFgraph 0.19.0 owner (via `okf serve`), then verify read-back counts,\n\
                     bodies, intervals and identities. The JSON export is read in place and is\n\
                     never renamed, moved or deleted. Legacy SQLite stores are not opened;\n\
                     back up the old `.coderadar/store/coderadar.db` (and -wal/-shm sidecars)\n\
                     before upgrading, then export annotations from the previous v0.16\n\
                     install with `coderadar export-annotations --out annotations.json`.\n\n\
                     Options:\n  \
                     --export PATH         Pre-exported `coderadar.annotations.v1` JSON file [required]\n  \
                     --store PATH          Deprecated alias for --export PATH\n  \
                     --okfgraph PATH       OKFgraph database path (default: [okfgraph] db_path)\n  \
                     --url URL             Explicit `okf serve` URL\n  \
                     --token-file PATH     Bearer token file for --url\n  \
                     --repo-id ID          Override [okfgraph] repo_id\n  \
                     --on-conflict MODE    skip | replace  [default: skip]\n  \
                     --format FORMAT       text | json  [default: text]"
                );
                return Ok(());
            }
            let sub = tail.first().ok_or_else(|| {
                "usage: coderadar migrate annotations --export annotations.json --okfgraph DB [OPTIONS]"
                    .to_string()
            })?;
            if sub != "annotations" {
                return Err(format!(
                    "usage: unknown migrate target {sub:?} (expected: annotations)"
                ));
            }
            let export_value = external_flag("--export").or_else(|| external_flag("--store"));
            if export_value.is_none()
                && tail
                    .iter()
                    .any(|value| value == "--export" || value == "--store")
            {
                return Err(
                    "usage: coderadar migrate annotations --export annotations.json --okfgraph DB [OPTIONS]\n--export requires a PATH"
                        .to_string(),
                );
            }
            let export = std::path::PathBuf::from(export_value.ok_or_else(|| {
                "usage: coderadar migrate annotations --export annotations.json --okfgraph DB [OPTIONS]\nmissing --export PATH (pre-exported coderadar.annotations.v1 JSON file; \
                     in a previous v0.16 install run `coderadar export-annotations --out annotations.json`)"
                    .to_string()
            })?);
            let okf_config = core_indexer::okf::active_okfgraph_config();
            let okfgraph = external_flag("--okfgraph")
                .map(std::path::PathBuf::from)
                .unwrap_or_else(|| {
                    core_indexer::okf::runtime::resolved_db_path(&okf_config, project)
                });
            let url = external_flag("--url");
            let token_file = external_flag("--token-file").map(std::path::PathBuf::from);
            let repo_id = external_flag("--repo-id");
            let on_conflict = external_flag("--on-conflict").unwrap_or_else(|| "skip".to_string());
            let format = external_format(tail)?;
            let bridge = core_indexer::okf::annotations::bridge_for_migration(
                project,
                &okfgraph,
                url.as_deref(),
                token_file.as_deref(),
                repo_id.as_deref(),
            )
            .map_err(|error| error.to_error_string())?;
            let report = core_indexer::okf::annotations::migrate_annotations(
                &export,
                &bridge,
                &on_conflict,
            )?;
            if format == "json" {
                println!("{}", pretty(&report.to_json())?);
            } else {
                println!(
                    "Migrated {} row(s) / {} version(s) from {} into {} (repo {})",
                    report.imported,
                    report.versions,
                    export.display(),
                    report.okfgraph_db.display(),
                    report.repo_id
                );
                println!(
                    "  Verified: {} row(s), {} body check(s); skipped {}",
                    report.verified,
                    report.verified_bodies,
                    report.skipped.len()
                );
                println!("  Source export left in place: {}", export.display());
            }
        }
        "shell" => {
            ensure_loaded(project)?;
            println!("CodeRadar Shell");
            println!("Type 'help' for commands, 'exit' to quit.");
            flush_stdout();
            use std::io::BufRead;
            for line in std::io::stdin().lock().lines() {
                let line = line.map_err(|e| e.to_string())?;
                let trimmed = line.trim();
                match trimmed {
                    "exit" | "quit" => break,
                    "help" => {
                        println!("Commands: query <pest>, traverse <id>, callers <id>, stats, exit")
                    }
                    "stats" => {
                        let snap =
                            state::projection().ok_or_else(|| "no graph loaded".to_string())?;
                        println!("{}", pretty(&core_indexer::api::stats_full(&snap))?);
                    }
                    _ if trimmed.starts_with("query ") => {
                        let rows =
                            api_rows(api_project(project).query(crate::api::QueryParams {
                                query: trimmed[6..].to_string(),
                            })?);
                        if rows.is_empty() {
                            println!("No results");
                        }
                        for row in rows {
                            println!("{}", pretty(&row)?);
                        }
                    }
                    _ if trimmed.starts_with("traverse ") => {
                        let value: Value = api_project(project)
                            .traverse(crate::api::TraverseParams {
                                entity_id: trimmed[9..].trim().to_string(),
                                direction: "both".to_string(),
                                edge_kinds: None,
                                max_depth: 3,
                            })?
                            .into();
                        println!("{}", pretty(&value)?);
                    }
                    _ if trimmed.starts_with("callers ") => {
                        let rows =
                            api_rows(api_project(project).callers(crate::api::CallersParams {
                                entity_id: trimmed[8..].trim().to_string(),
                            })?);
                        if rows.is_empty() {
                            println!("No callers found for {}", trimmed[8..].trim());
                        }
                        for row in rows {
                            println!("{}", pretty(&row)?);
                        }
                    }
                    "" => {}
                    other => println!("Unknown command: {other}"),
                }
            }
        }
        "watch" => {
            ensure_loaded(project)?;
            let root = find_root(project);
            let (config_debounce, max_bytes) = watch_config();
            let debounce = external_flag("--debounce")
                .and_then(|value| value.parse::<u64>().ok())
                .unwrap_or(config_debounce);
            if tail.iter().any(|value| value == "--git") {
                let repo = root.to_string_lossy().into_owned();
                println!("Watching git refs (commits, checkouts, merges)");
                println!("Press Ctrl+C to stop");
                flush_stdout();
                let mut last = core_indexer::api::git_head(&repo).ok();
                loop {
                    std::thread::sleep(std::time::Duration::from_millis(500.max(debounce * 5)));
                    let head = core_indexer::api::git_head(&repo).ok();
                    if head != last {
                        match port::sync_git(
                            repo.clone(),
                            None,
                            "main".to_string(),
                            true,
                            "watch".to_string(),
                        ) {
                            Ok(report) => println!("{}", pretty(&report)?),
                            Err(error) => println!("sync failed: {error}"),
                        }
                        last = head;
                    }
                }
            }
            let mut paths: Vec<std::path::PathBuf> = Vec::new();
            let mut skip_next = false;
            for value in tail.iter() {
                if skip_next {
                    skip_next = false;
                    continue;
                }
                if value == "--debounce" {
                    skip_next = true;
                    continue;
                }
                if !value.starts_with('-') && value != "--git" {
                    paths.push(root.join(value));
                }
            }
            let paths = if paths.is_empty() {
                vec![root.join("src"), root.join("tests")]
            } else {
                paths
            };
            println!(
                "Watching: {}",
                paths
                    .iter()
                    .map(|p| p.display().to_string())
                    .collect::<Vec<_>>()
                    .join(", ")
            );
            flush_stdout();
            println!("Press Ctrl+C to stop");
            flush_stdout();
            let mut seen = watch_mtimes(&paths, max_bytes);
            loop {
                std::thread::sleep(std::time::Duration::from_millis(debounce.max(50)));
                let current = watch_mtimes(&paths, max_bytes);
                let mut changed: Vec<String> = current
                    .iter()
                    .filter(|(path, stamp)| seen.get(*path) != Some(stamp))
                    .map(|(path, _)| path.clone())
                    .collect();
                changed.sort();
                for path in changed {
                    let rel = std::path::Path::new(&path)
                        .strip_prefix(&root)
                        .unwrap_or(std::path::Path::new(&path))
                        .to_string_lossy()
                        .replace('\\', "/");
                    match api_project(project).update_file(crate::api::UpdateFileParams {
                        file_path: rel.clone(),
                        content: None,
                        session_id: None,
                    }) {
                        Ok(report) => {
                            let report: Value = report.into();
                            println!("updated {rel}: {}", pretty(&report)?);
                            flush_stdout();
                            let _ = port::refresh_framework_file(
                                serde_json::json!(root.to_string_lossy()),
                                rel,
                                None,
                            );
                        }
                        Err(error) => println!("update failed for {rel}: {error}"),
                    }
                }
                seen = current;
            }
        }
        "lsp" => {
            let value = core_indexer::api::lsp_cli(tail, &project.to_string_lossy())?;
            let format = external_format(tail)?;
            let subcommand = tail.first().map(String::as_str).unwrap_or("");
            if format == "text" && matches!(subcommand, "status" | "doctor") {
                print!("{}", core_indexer::lsp::render_cli_text(subcommand, &value));
            } else {
                println!("{}", pretty(&value)?);
            }
        }
        "context" => {
            ensure_loaded(project)?;
            let value = core_indexer::api::graphrag_cli(tail)?;
            println!("{}", pretty(&value)?);
        }
        "visualize" => {
            ensure_loaded(project)?;
            let viz_type = tail
                .first()
                .ok_or_else(|| "missing visualization type".to_string())?
                .clone();
            let format = external_flag("--format").unwrap_or_else(|| "mermaid".to_string());
            if !matches!(format.as_str(), "mermaid" | "graphviz" | "dot") {
                return Err(format!(
                    "Unknown format: {format} (supported: mermaid, graphviz, dot)"
                ));
            }
            let output = external_flag("--output").or_else(|| external_flag("-o"));
            let mut args = Vec::new();
            let mut skip = false;
            for value in tail.iter().skip(1) {
                if skip {
                    skip = false;
                    continue;
                }
                if matches!(value.as_str(), "--format" | "--output" | "-o") {
                    skip = true;
                    continue;
                }
                if !value.starts_with('-') {
                    args.push(value.clone());
                }
            }
            let snap = state::projection().ok_or_else(|| "no graph loaded".to_string())?;
            let text = crate::visualize::render(&viz_type, &format, &args, &snap)?;
            if let Some(path) = output {
                std::fs::write(&path, &text).map_err(|e| e.to_string())?;
                println!("Written to {path}");
            } else {
                println!("{text}");
            }
        }
        "docs" => match tail.first().map(String::as_str) {
            None => {
                for (name, description) in crate::assets::DOC_NAMES
                    .iter()
                    .zip(crate::assets::DOC_DESCRIPTIONS)
                {
                    println!("{name}  {description}");
                }
            }
            Some(name) => {
                let text = crate::assets::doc_text(name).ok_or_else(|| {
                    format!(
                        "unknown document {name:?}; available: {}",
                        crate::assets::DOC_NAMES.join(", ")
                    )
                })?;
                print!("{text}");
            }
        },
        "git" => {
            let sub = tail
                .first()
                .map(String::as_str)
                .ok_or_else(|| "usage: git head|status|is-clean|blame|diff|branches|init|branch|tag|mark|checkpoint|stash|commit|switch|merge|reset-soft|reset-hard|clean|cherry-pick|revert|rebase".to_string())?;
            let nested = matches!(sub, "branch" | "tag" | "mark" | "checkpoint" | "stash");
            let action = if nested {
                tail.get(1).map(String::as_str).ok_or_else(|| {
                    format!("usage: git {sub} create|rename|delete|list|resolve|prune")
                })?
            } else {
                sub
            };
            let skip = if nested { 2 } else { 1 };
            const VALUE_FLAGS: &[&str] = &[
                "--repo",
                "--format",
                "--old",
                "--new",
                "--parent-ref",
                "--default-branch",
                "--start-point",
                "--target",
                "--message",
                "--id",
                "--keep",
                "--path",
            ];
            let mut args: Vec<String> = Vec::new();
            let mut index = skip;
            while index < tail.len() {
                let value = &tail[index];
                if VALUE_FLAGS.contains(&value.as_str()) {
                    index += 2;
                    continue;
                }
                if value.starts_with('-') {
                    index += 1;
                    continue;
                }
                args.push(value.clone());
                index += 1;
            }
            let format = external_format(tail)?;
            let dry_run = tail.iter().any(|value| value == "--dry-run");
            let force = tail.iter().any(|value| value == "--force");
            let create = tail.iter().any(|value| value == "--create");
            let keep_dirty = tail.iter().any(|value| value == "--keep-dirty");
            let flatten = tail.iter().any(|value| value == "--flatten");
            let include_ignored = tail.iter().any(|value| value == "--include-ignored");
            let flag_repo = || external_flag("--repo").unwrap_or_else(|| ".".to_string());
            let repo_or_positional = |positional: Option<&String>| {
                positional
                    .cloned()
                    .or_else(|| external_flag("--repo"))
                    .unwrap_or_else(|| ".".to_string())
            };
            let write_output =
                |result: Value| -> Result<(), String> { emit(&result, &format, git_write_text) };
            let (sub, action) = if nested {
                (sub, action)
            } else {
                (action, action)
            };
            match (sub, action) {
                ("head", _) => {
                    let repo = flag_repo();
                    core_indexer::api::activate_config(&repo);
                    let head = core_indexer::api::git_head(&repo)?;
                    emit(&head, &format, |value| {
                        if value
                            .get("unborn")
                            .and_then(Value::as_bool)
                            .unwrap_or(false)
                        {
                            return "unborn HEAD".to_string();
                        }
                        if value
                            .get("detached")
                            .and_then(Value::as_bool)
                            .unwrap_or(false)
                        {
                            return format!(
                                "detached at {}",
                                value.get("sha").and_then(Value::as_str).unwrap_or("")
                            );
                        }
                        format!(
                            "{} at {}",
                            value.get("branch").and_then(Value::as_str).unwrap_or(""),
                            value.get("sha").and_then(Value::as_str).unwrap_or("")
                        )
                    })?;
                }
                ("status", _) => {
                    let repo = flag_repo();
                    core_indexer::api::activate_config(&repo);
                    let status = core_indexer::api::git_status(&repo)?;
                    emit(&status, &format, |value| {
                        let state = if value.get("clean").and_then(Value::as_bool).unwrap_or(false)
                        {
                            "clean".to_string()
                        } else {
                            format!(
                                "{} dirty",
                                value
                                    .get("dirty_count")
                                    .and_then(Value::as_u64)
                                    .unwrap_or(0)
                            )
                        };
                        let branch = value
                            .get("branch")
                            .and_then(Value::as_str)
                            .map(str::to_string)
                            .unwrap_or_else(|| {
                                if value
                                    .get("unborn")
                                    .and_then(Value::as_bool)
                                    .unwrap_or(false)
                                {
                                    "unborn".to_string()
                                } else {
                                    "detached".to_string()
                                }
                            });
                        let sha = value.get("sha").and_then(Value::as_str).unwrap_or("");
                        let gate = if value
                            .get("allow_write")
                            .and_then(Value::as_bool)
                            .unwrap_or(false)
                        {
                            "enabled"
                        } else {
                            "disabled"
                        };
                        format!(
                            "{branch}@{} {state}; writes {gate}; marks {}; checkpoints {}",
                            &sha[..sha.len().min(8)],
                            value
                                .get("marks_count")
                                .and_then(Value::as_u64)
                                .unwrap_or(0),
                            value
                                .get("checkpoints_count")
                                .and_then(Value::as_u64)
                                .unwrap_or(0)
                        )
                    })?;
                }
                ("is-clean", _) => {
                    let repo = repo_or_positional(args.first());
                    core_indexer::api::activate_config(&repo);
                    let clean = core_indexer::api::git_worktree_clean(&repo)?;
                    emit(&Value::Bool(clean), &format, |value| {
                        if value.as_bool().unwrap_or(false) {
                            "Worktree clean".to_string()
                        } else {
                            "Worktree has uncommitted changes".to_string()
                        }
                    })?;
                }
                ("blame", _) => {
                    let file = args
                        .first()
                        .cloned()
                        .ok_or_else(|| "usage: git blame FILE [--repo PATH]".to_string())?;
                    let repo = flag_repo();
                    core_indexer::api::activate_config(&repo);
                    let rows = core_indexer::api::git_blame(&repo, &file)?;
                    emit(&rows, &format, |value| {
                        let rows = value.as_array().cloned().unwrap_or_default();
                        if rows.is_empty() {
                            return "No blame data (git feature may be disabled)".to_string();
                        }
                        let mut lines = vec![
                            format!("Blame: {file}"),
                            "  Line  Count  Author  Commit".to_string(),
                        ];
                        for row in rows {
                            let line = row.get("line").and_then(Value::as_u64).unwrap_or(0);
                            let count = row.get("count").and_then(Value::as_u64).unwrap_or(1);
                            let author = row.get("author").and_then(Value::as_str).unwrap_or("");
                            let commit = row.get("commit").and_then(Value::as_str).unwrap_or("");
                            lines.push(format!(
                                "  {line:>4}  {count:>5}  {author}  {}",
                                &commit[..commit.len().min(8)]
                            ));
                        }
                        lines.join("\n")
                    })?;
                }
                ("diff", _) => {
                    let repo = repo_or_positional(args.first());
                    core_indexer::api::activate_config(&repo);
                    let old = external_flag("--old");
                    let new = external_flag("--new");
                    let result =
                        core_indexer::api::git_diff(&repo, old.as_deref(), new.as_deref())?;
                    emit(&result, &format, |value| {
                        let files = value
                            .get("files")
                            .and_then(Value::as_array)
                            .cloned()
                            .unwrap_or_default();
                        if files.is_empty() {
                            return "No changed files (or git feature disabled)".to_string();
                        }
                        let mut lines = vec![format!("{} changed files:", files.len())];
                        for file in files {
                            lines.push(format!("  {}", file.as_str().unwrap_or_default()));
                        }
                        lines.join("\n")
                    })?;
                }
                ("branches", _) => {
                    let repo = flag_repo();
                    core_indexer::api::activate_config(&repo);
                    let parent_ref = external_flag("--parent-ref");
                    let rows = core_indexer::api::branches(&repo, parent_ref.as_deref())?;
                    emit(&Value::Array(rows), &format, |value| {
                        let rows = value.as_array().cloned().unwrap_or_default();
                        if rows.is_empty() {
                            return "No branches".to_string();
                        }
                        let mut lines = vec!["  Name  Tip  Ahead  Behind  Merged".to_string()];
                        for row in rows {
                            let name = row.get("name").and_then(Value::as_str).unwrap_or("");
                            let tip = row.get("tip").and_then(Value::as_str).unwrap_or("");
                            let ahead = row.get("ahead").and_then(Value::as_i64).unwrap_or(0);
                            let behind = row.get("behind").and_then(Value::as_i64).unwrap_or(0);
                            let merged =
                                row.get("merged").and_then(Value::as_bool).unwrap_or(false);
                            lines.push(format!(
                                "  {name}  {}  {ahead}  {behind}  {merged}",
                                &tip[..tip.len().min(8)]
                            ));
                        }
                        lines.join("\n")
                    })?;
                }
                ("init", _) => {
                    let path = args.first().cloned().unwrap_or_else(|| ".".to_string());
                    let default_branch = external_flag("--default-branch");
                    core_indexer::api::activate_config(&path);
                    let result =
                        core_indexer::api::git_init(&path, default_branch.as_deref(), dry_run)?;
                    write_output(result)?;
                }
                ("branch", "create") => {
                    let name = args
                        .first()
                        .cloned()
                        .ok_or_else(|| "usage: git branch create NAME".to_string())?;
                    let repo = flag_repo();
                    core_indexer::api::activate_config(&repo);
                    let start = external_flag("--start-point");
                    let result = core_indexer::api::git_branch_create(
                        &repo,
                        &name,
                        start.as_deref(),
                        force,
                        dry_run,
                    )?;
                    write_output(result)?;
                }
                ("branch", "rename") => {
                    let old = args
                        .first()
                        .cloned()
                        .ok_or_else(|| "usage: git branch rename OLD NEW".to_string())?;
                    let new = args
                        .get(1)
                        .cloned()
                        .ok_or_else(|| "usage: git branch rename OLD NEW".to_string())?;
                    let repo = flag_repo();
                    core_indexer::api::activate_config(&repo);
                    let result =
                        core_indexer::api::git_branch_rename(&repo, &old, &new, force, dry_run)?;
                    write_output(result)?;
                }
                ("branch", "delete") => {
                    let name = args
                        .first()
                        .cloned()
                        .ok_or_else(|| "usage: git branch delete NAME".to_string())?;
                    let repo = flag_repo();
                    core_indexer::api::activate_config(&repo);
                    let result =
                        core_indexer::api::git_branch_delete(&repo, &name, force, dry_run)?;
                    write_output(result)?;
                }
                ("tag", "list") => {
                    let repo = flag_repo();
                    core_indexer::api::activate_config(&repo);
                    let rows = core_indexer::api::git_tag_list(&repo)?;
                    emit(&Value::Array(rows), &format, |value| {
                        let rows = value.as_array().cloned().unwrap_or_default();
                        if rows.is_empty() {
                            return "No tags".to_string();
                        }
                        rows.iter()
                            .map(|row| {
                                let name = row.get("name").and_then(Value::as_str).unwrap_or("");
                                let target =
                                    row.get("target").and_then(Value::as_str).unwrap_or("");
                                format!("{name}  {}", &target[..target.len().min(8)])
                            })
                            .collect::<Vec<_>>()
                            .join("\n")
                    })?;
                }
                ("tag", "create") => {
                    let name = args
                        .first()
                        .cloned()
                        .ok_or_else(|| "usage: git tag create NAME".to_string())?;
                    let repo = flag_repo();
                    core_indexer::api::activate_config(&repo);
                    let target = external_flag("--target");
                    let message = external_flag("--message");
                    let result = core_indexer::api::git_tag_create(
                        &repo,
                        &name,
                        target.as_deref(),
                        message.as_deref(),
                        force,
                        dry_run,
                    )?;
                    write_output(result)?;
                }
                ("tag", "delete") => {
                    let name = args
                        .first()
                        .cloned()
                        .ok_or_else(|| "usage: git tag delete NAME".to_string())?;
                    let repo = flag_repo();
                    core_indexer::api::activate_config(&repo);
                    let result = core_indexer::api::git_tag_delete(&repo, &name, dry_run)?;
                    write_output(result)?;
                }
                ("mark", "list") => {
                    let repo = flag_repo();
                    core_indexer::api::activate_config(&repo);
                    let rows = core_indexer::api::git_mark_list(&repo)?;
                    emit(&Value::Array(rows), &format, |value| {
                        let rows = value.as_array().cloned().unwrap_or_default();
                        if rows.is_empty() {
                            return "No marks".to_string();
                        }
                        rows.iter()
                            .map(|row| {
                                let name = row.get("name").and_then(Value::as_str).unwrap_or("");
                                let commit =
                                    row.get("commit").and_then(Value::as_str).unwrap_or("");
                                format!("{name}  {}", &commit[..commit.len().min(8)])
                            })
                            .collect::<Vec<_>>()
                            .join("\n")
                    })?;
                }
                ("mark", "create") => {
                    let name = args
                        .first()
                        .cloned()
                        .ok_or_else(|| "usage: git mark create NAME".to_string())?;
                    let repo = flag_repo();
                    core_indexer::api::activate_config(&repo);
                    let target = external_flag("--target");
                    let message = external_flag("--message");
                    let result = core_indexer::api::git_mark_create(
                        &repo,
                        &name,
                        target.as_deref(),
                        message.as_deref(),
                        force,
                        dry_run,
                    )?;
                    write_output(result)?;
                }
                ("mark", "resolve") => {
                    let name = args
                        .first()
                        .cloned()
                        .ok_or_else(|| "usage: git mark resolve NAME".to_string())?;
                    let repo = flag_repo();
                    core_indexer::api::activate_config(&repo);
                    let row = core_indexer::api::git_mark_resolve(&repo, &name)?;
                    emit(&row, &format, |value| {
                        format!(
                            "{} -> {}",
                            value.get("name").and_then(Value::as_str).unwrap_or(&name),
                            value.get("commit").and_then(Value::as_str).unwrap_or("")
                        )
                    })?;
                }
                ("mark", "delete") => {
                    let name = args
                        .first()
                        .cloned()
                        .ok_or_else(|| "usage: git mark delete NAME".to_string())?;
                    let repo = flag_repo();
                    core_indexer::api::activate_config(&repo);
                    let result = core_indexer::api::git_mark_delete(&repo, &name, dry_run)?;
                    write_output(result)?;
                }
                ("checkpoint", "create") => {
                    let repo = flag_repo();
                    core_indexer::api::activate_config(&repo);
                    let id = external_flag("--id");
                    let message = external_flag("--message");
                    let result = core_indexer::api::git_checkpoint_create(
                        &repo,
                        id.as_deref(),
                        message.as_deref(),
                        dry_run,
                    )?;
                    write_output(result)?;
                }
                ("checkpoint", "list") => {
                    let repo = flag_repo();
                    core_indexer::api::activate_config(&repo);
                    let rows = core_indexer::api::git_checkpoint_list(&repo)?;
                    emit(&Value::Array(rows), &format, |value| {
                        let rows = value.as_array().cloned().unwrap_or_default();
                        if rows.is_empty() {
                            return "No checkpoints".to_string();
                        }
                        rows.iter()
                            .map(|row| {
                                let id = row.get("id").and_then(Value::as_str).unwrap_or("");
                                let commit =
                                    row.get("commit").and_then(Value::as_str).unwrap_or("");
                                let files =
                                    row.get("file_count").and_then(Value::as_u64).unwrap_or(0);
                                format!("{id}  {}  {files} files", &commit[..commit.len().min(8)])
                            })
                            .collect::<Vec<_>>()
                            .join("\n")
                    })?;
                }
                ("checkpoint", "delete") => {
                    let id = args
                        .first()
                        .cloned()
                        .ok_or_else(|| "usage: git checkpoint delete ID".to_string())?;
                    let repo = flag_repo();
                    core_indexer::api::activate_config(&repo);
                    let result = core_indexer::api::git_checkpoint_delete(&repo, &id, dry_run)?;
                    write_output(result)?;
                }
                ("checkpoint", "restore") => {
                    let id = args
                        .first()
                        .cloned()
                        .or_else(|| external_flag("--id"))
                        .ok_or_else(|| "usage: git checkpoint restore ID".to_string())?;
                    let repo = flag_repo();
                    core_indexer::api::activate_config(&repo);
                    let result = core_indexer::api::git_checkpoint_restore(&repo, &id, dry_run)?;
                    write_output(result)?;
                }
                ("checkpoint", "prune") => {
                    let repo = flag_repo();
                    core_indexer::api::activate_config(&repo);
                    let keep = external_flag("--keep")
                        .and_then(|value| value.parse::<usize>().ok())
                        .unwrap_or(5);
                    let result = core_indexer::api::git_checkpoint_prune(&repo, keep, dry_run)?;
                    write_output(result)?;
                }
                ("commit", _) => {
                    let message = args
                        .first()
                        .cloned()
                        .ok_or_else(|| "usage: git commit MESSAGE".to_string())?;
                    let repo = flag_repo();
                    core_indexer::api::activate_config(&repo);
                    let paths = {
                        let collected = external_flags("--path");
                        if collected.is_empty() {
                            None
                        } else {
                            Some(collected)
                        }
                    };
                    let result = core_indexer::api::git_commit(&repo, &message, paths, dry_run)?;
                    write_output(result)?;
                }
                ("switch", _) => {
                    let branch = args.first().cloned().ok_or_else(|| {
                        "usage: git switch BRANCH [--create] [--start-point REV] [--keep-dirty]"
                            .to_string()
                    })?;
                    let repo = flag_repo();
                    core_indexer::api::activate_config(&repo);
                    let start_point = external_flag("--start-point");
                    let result = core_indexer::api::git_switch(
                        &repo,
                        &branch,
                        keep_dirty,
                        create,
                        start_point.as_deref(),
                        dry_run,
                    )?;
                    write_output(result)?;
                }
                ("merge", _) => {
                    let target = args
                        .first()
                        .cloned()
                        .ok_or_else(|| "usage: git merge TARGET".to_string())?;
                    let repo = flag_repo();
                    core_indexer::api::activate_config(&repo);
                    let message = external_flag("--message");
                    let result =
                        core_indexer::api::git_merge(&repo, &target, message.as_deref(), dry_run)?;
                    write_output(result)?;
                }
                ("reset-soft", _) => {
                    let target = args
                        .first()
                        .cloned()
                        .ok_or_else(|| "usage: git reset-soft TARGET".to_string())?;
                    let repo = flag_repo();
                    core_indexer::api::activate_config(&repo);
                    let result = core_indexer::api::git_reset_soft(&repo, &target, dry_run)?;
                    write_output(result)?;
                }
                ("reset-hard", _) => {
                    let target = args
                        .first()
                        .cloned()
                        .ok_or_else(|| "usage: git reset-hard TARGET".to_string())?;
                    let repo = flag_repo();
                    core_indexer::api::activate_config(&repo);
                    let result = core_indexer::api::git_reset_hard(&repo, &target, dry_run)?;
                    write_output(result)?;
                }
                ("clean", _) => {
                    let repo = flag_repo();
                    core_indexer::api::activate_config(&repo);
                    let result =
                        core_indexer::api::git_clean(&repo, include_ignored, force, dry_run)?;
                    write_output(result)?;
                }
                ("cherry-pick", _) => {
                    let rev = args
                        .first()
                        .cloned()
                        .ok_or_else(|| "usage: git cherry-pick REV".to_string())?;
                    let repo = flag_repo();
                    core_indexer::api::activate_config(&repo);
                    let result = core_indexer::api::git_cherry_pick(&repo, &rev, dry_run)?;
                    write_output(result)?;
                }
                ("revert", _) => {
                    let rev = args
                        .first()
                        .cloned()
                        .ok_or_else(|| "usage: git revert REV".to_string())?;
                    let repo = flag_repo();
                    core_indexer::api::activate_config(&repo);
                    let result = core_indexer::api::git_revert(&repo, &rev, dry_run)?;
                    write_output(result)?;
                }
                ("rebase", _) => {
                    let onto = args
                        .first()
                        .cloned()
                        .ok_or_else(|| "usage: git rebase ONTO".to_string())?;
                    let repo = flag_repo();
                    core_indexer::api::activate_config(&repo);
                    let result = core_indexer::api::git_rebase(&repo, &onto, flatten, dry_run)?;
                    write_output(result)?;
                }
                ("stash", "push") => {
                    let repo = flag_repo();
                    core_indexer::api::activate_config(&repo);
                    let message = external_flag("--message");
                    let result =
                        core_indexer::api::git_stash_push(&repo, message.as_deref(), dry_run)?;
                    write_output(result)?;
                }
                ("stash", "list") => {
                    let repo = flag_repo();
                    core_indexer::api::activate_config(&repo);
                    let rows = core_indexer::api::git_stash_list(&repo)?;
                    emit(&Value::Array(rows), &format, |value| {
                        let rows = value.as_array().cloned().unwrap_or_default();
                        if rows.is_empty() {
                            return "No stashes".to_string();
                        }
                        rows.iter()
                            .map(|row| {
                                let id = row.get("id").and_then(Value::as_str).unwrap_or("");
                                let commit =
                                    row.get("commit").and_then(Value::as_str).unwrap_or("");
                                let message =
                                    row.get("message").and_then(Value::as_str).unwrap_or("");
                                format!("{id}  {}  {message}", &commit[..commit.len().min(8)])
                            })
                            .collect::<Vec<_>>()
                            .join("\n")
                    })?;
                }
                ("stash", "apply") => {
                    let id = args.first().cloned();
                    let repo = flag_repo();
                    core_indexer::api::activate_config(&repo);
                    let result = core_indexer::api::git_stash_apply(&repo, id.as_deref(), dry_run)?;
                    write_output(result)?;
                }
                ("stash", "pop") => {
                    let id = args.first().cloned();
                    let repo = flag_repo();
                    core_indexer::api::activate_config(&repo);
                    let result = core_indexer::api::git_stash_pop(&repo, id.as_deref(), dry_run)?;
                    write_output(result)?;
                }
                ("stash", "drop") => {
                    let id = args.first().cloned();
                    let repo = flag_repo();
                    core_indexer::api::activate_config(&repo);
                    let result = core_indexer::api::git_stash_drop(&repo, id.as_deref(), dry_run)?;
                    write_output(result)?;
                }
                ("branch", _) => {
                    return Err("usage: git branch create|rename|delete".to_string());
                }
                ("tag", _) => {
                    return Err("usage: git tag list|create|delete".to_string());
                }
                ("mark", _) => {
                    return Err("usage: git mark list|create|resolve|delete".to_string());
                }
                ("checkpoint", _) => {
                    return Err(
                        "usage: git checkpoint create|list|restore|delete|prune".to_string()
                    );
                }
                ("stash", _) => {
                    return Err("usage: git stash push|list|apply|pop|drop".to_string());
                }
                _ => {
                    return Err(
                        "usage: git head|status|is-clean|blame|diff|branches|init|branch|tag|mark|checkpoint|stash|commit|switch|merge|reset-soft|reset-hard|clean|cherry-pick|revert|rebase"
                            .to_string(),
                    );
                }
            }
        }
        "skills" => match tail.first().map(String::as_str) {
            Some("list") => {
                println!("Bundled skills");
                for name in crate::assets::SKILL_NAMES {
                    let description = crate::assets::skill_description(name).unwrap_or("");
                    println!("{name}  {description}");
                }
                println!("Install with `coderadar skills install`.");
            }
            Some("show") => {
                let name = tail
                    .get(1)
                    .ok_or_else(|| "missing skill name".to_string())?;
                let text = crate::assets::skill_text(name).ok_or_else(|| {
                    format!(
                        "unknown skill {name:?}; available: {}",
                        crate::assets::SKILL_NAMES.join(", ")
                    )
                })?;
                print!("{text}");
            }
            Some("install") => {
                let project = tail.iter().any(|value| value == "--project");
                let force = tail.iter().any(|value| value == "--force");
                let destinations = external_flags("--dest");
                let selected = external_flags("--skill");
                if !destinations.is_empty() && project {
                    return Err("--dest and --project are mutually exclusive".to_string());
                }
                let home = std::env::var("HOME").unwrap_or_default();
                let defaults = if project {
                    vec![
                        std::path::PathBuf::from(".claude/skills"),
                        std::path::PathBuf::from(".opencode/skills"),
                    ]
                } else {
                    vec![
                        std::path::PathBuf::from(&home).join(".claude/skills"),
                        std::path::PathBuf::from(&home).join(".config/opencode/skills"),
                    ]
                };
                let targets: Vec<std::path::PathBuf> = if destinations.is_empty() {
                    defaults
                } else {
                    destinations
                        .into_iter()
                        .map(std::path::PathBuf::from)
                        .collect()
                };
                let names: Vec<String> = if selected.is_empty() {
                    crate::assets::SKILL_NAMES
                        .iter()
                        .map(|name| (*name).to_string())
                        .collect()
                } else {
                    selected
                };
                let mut skipped = 0;
                for target in targets {
                    for name in &names {
                        let text = crate::assets::skill_text(name).ok_or_else(|| {
                            format!(
                                "unknown skill {name:?}; available: {}",
                                crate::assets::SKILL_NAMES.join(", ")
                            )
                        })?;
                        let dir = target.join(name);
                        let marker = dir.join("SKILL.md");
                        let existed = marker.is_file();
                        if existed && !force {
                            skipped += 1;
                            println!("skipped    {}", dir.display());
                            continue;
                        }
                        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
                        std::fs::write(&marker, text).map_err(|e| e.to_string())?;
                        println!(
                            "{:<9} {}",
                            if existed { "updated" } else { "installed" },
                            dir.display()
                        );
                    }
                }
                if skipped > 0 {
                    println!("{skipped} skill(s) already present; use --force to overwrite.");
                }
            }
            _ => return Err("usage: skills list|show NAME|install".to_string()),
        },
        "get-smells" => {
            ensure_loaded(project)?;
            let rows = api_rows(
                api_project(project).get_smells(crate::api::GetSmellsParams {
                    entity_id: external_flag("--entity-id"),
                    rule_id: external_flag("--rule-id"),
                    strictness: external_flag("--strictness")
                        .unwrap_or_else(|| "normal".to_string()),
                })?,
            );
            let entity_id = external_flag("--entity-id");
            let rule_id = external_flag("--rule-id");
            let format = external_format(tail)?;
            emit_result(&Value::Array(rows.clone()), &format, |_| {
                crate::render_data::get_smells(&rows, entity_id.as_deref(), rule_id.as_deref())
            })?;
        }
        "find-clones" => {
            ensure_loaded(project)?;
            let rows = api_rows(
                api_project(project).find_clones(crate::api::FindClonesParams {
                    min_lines: external_flag("--min-lines")
                        .and_then(|value| value.parse::<i64>().ok())
                        .unwrap_or(10),
                    min_similarity: external_flag("--min-similarity")
                        .and_then(|value| value.parse::<f64>().ok())
                        .unwrap_or(0.8),
                    max_groups: external_flag("--max-groups")
                        .and_then(|value| value.parse::<i64>().ok())
                        .unwrap_or(100),
                })?,
            );
            let min_lines = external_flag("--min-lines")
                .and_then(|value| value.parse::<i64>().ok())
                .unwrap_or(10);
            let min_similarity = external_flag("--min-similarity")
                .and_then(|value| value.parse::<f64>().ok())
                .unwrap_or(0.8);
            let format = external_format(tail)?;
            emit_result(&Value::Array(rows.clone()), &format, |_| {
                crate::render_data::find_clones(&rows, min_lines, min_similarity)
            })?;
        }
        "find-scaffolding" => {
            ensure_loaded(project)?;
            let rows = api_rows(
                api_project(project).find_scaffolding(crate::api::FindScaffoldingParams {
                    include_secrets: tail.iter().any(|value| value == "--include-secrets"),
                    max_findings: external_flag("--max-findings")
                        .and_then(|value| value.parse::<i64>().ok())
                        .unwrap_or(100),
                })?,
            );
            let include_secrets = tail.iter().any(|value| value == "--include-secrets");
            let format = external_format(tail)?;
            emit_result(&Value::Array(rows.clone()), &format, |_| {
                crate::render_data::find_scaffolding(&rows, include_secrets)
            })?;
        }
        "exclude" => {
            let root = find_root(project);
            match tail.first().map(String::as_str) {
                Some("list") => print_effective_excludes(&root),
                Some("add") => {
                    let pattern = tail
                        .get(1)
                        .ok_or_else(|| "missing exclude pattern".to_string())?;
                    let mut patterns = config_excludes(&root);
                    if patterns.contains(pattern) {
                        println!("Already excluded: {pattern}");
                    } else {
                        patterns.push(pattern.clone());
                        rewrite_excludes(&root, patterns)?;
                        println!("OK  Excluded {pattern} — re-analyze to apply.");
                    }
                }
                Some("remove") => {
                    let pattern = tail
                        .get(1)
                        .ok_or_else(|| "missing exclude pattern".to_string())?;
                    let current = config_excludes(&root);
                    if !current.contains(pattern) {
                        println!("Not excluded: {pattern}");
                    } else {
                        let patterns: Vec<String> = current
                            .into_iter()
                            .filter(|value| value != pattern)
                            .collect();
                        rewrite_excludes(&root, patterns)?;
                        println!("OK  No longer excluded: {pattern}.");
                    }
                }
                _ => return Err("usage: exclude list|add PATTERN|remove PATTERN".to_string()),
            }
        }
        "load-snapshot" => {
            let snapshot = tail
                .first()
                .ok_or_else(|| "missing snapshot path".to_string())?;
            let root = external_flag("--root")
                .map(PathBuf::from)
                .unwrap_or_else(|| find_root(project));
            state::load_from(std::path::Path::new(snapshot), &root)?;
            let snap = state::projection()
                .ok_or_else(|| "snapshot did not produce a graph".to_string())?;
            println!(
                "Snapshot loaded: {}",
                render::json_text(&core_indexer::api::stats_full(&snap))
            );
        }
        "history" => {
            ensure_loaded(project)?;
            let file = tail.first().ok_or_else(|| "missing file".to_string())?;
            let result = port::history_of(file.clone(), None)?;
            let format = external_format(tail)?;
            emit_result(&result, &format, crate::render_data::history_of)?;
        }
        "revise-annotation" => {
            ensure_loaded(project)?;
            let id = tail
                .first()
                .ok_or_else(|| "missing annotation id".to_string())?;
            let body = tail
                .get(1)
                .ok_or_else(|| "missing revision body".to_string())?;
            let body = if body == "-" {
                read_stdin()?
            } else {
                body.clone()
            };
            let value = notes::revise_annotation(id, &body)?;
            let format = external_format(tail)?;
            emit_result(&value, &format, |value| {
                port::annotation_stored(value.clone())
            })?;
        }
        "retire-annotation" => {
            ensure_loaded(project)?;
            let id = tail
                .first()
                .ok_or_else(|| "missing annotation id".to_string())?;
            let value = notes::retire_annotation(id)?;
            let format = external_format(tail)?;
            emit_result(&value, &format, |value| {
                port::annotation_stored(value.clone())
            })?;
        }
        "comments-on" => {
            ensure_loaded(project)?;
            let target = tail
                .first()
                .ok_or_else(|| "missing target id".to_string())?;
            let value: Value = api_project(project)
                .comments_on(crate::api::CommentsOnParams {
                    target: target.clone(),
                })?
                .into();
            let format = external_format(tail)?;
            emit_result(&value, &format, |value| {
                port::annotation_versions(value.clone())
            })?;
        }
        "annotation-history" => {
            ensure_loaded(project)?;
            let id = tail
                .first()
                .ok_or_else(|| "missing annotation id".to_string())?;
            let value: Value = api_project(project)
                .annotation_history(crate::api::AnnotationHistoryParams { id: id.clone() })?
                .into();
            let format = external_format(tail)?;
            emit_result(&value, &format, |value| {
                port::annotation_versions(value.clone())
            })?;
        }
        "comment-history" => {
            ensure_loaded(project)?;
            let id = tail
                .first()
                .ok_or_else(|| "missing comment id".to_string())?;
            let value: Value = api_project(project)
                .comment_history(crate::api::CommentHistoryParams { id: id.clone() })?
                .into();
            let format = external_format(tail)?;
            emit_result(&value, &format, |value| {
                port::annotation_versions(value.clone())
            })?;
        }
        "module-children" => {
            ensure_loaded(project)?;
            let id = tail
                .first()
                .ok_or_else(|| "missing module id".to_string())?;
            let value: Value = api_project(project)
                .module_children(crate::api::ModuleChildrenParams {
                    module_id: id.clone(),
                })?
                .into();
            let format = external_format(tail)?;
            emit_result(&value, &format, crate::render_data::module_children)?;
        }
        "resolve" => {
            ensure_loaded(project)?;
            let name = tail.first().ok_or_else(|| "missing name".to_string())?;
            let limit = tail
                .iter()
                .position(|v| v == "--limit")
                .and_then(|i| tail.get(i + 1))
                .and_then(|v| v.parse::<i64>().ok())
                .unwrap_or(5);
            let value: Value = api_project(project)
                .resolve(crate::api::ResolveParams {
                    name: name.clone(),
                    limit,
                })?
                .into();
            let format = external_format(tail)?;
            emit_result(&value, &format, |value| {
                crate::render_data::resolve(value, "`coderadar search`")
            })?;
        }
        "diagnose" => {
            ensure_loaded(project)?;
            let mut unresolved = tail.iter().any(|v| v == "--unresolved");
            let mut low_confidence = tail.iter().any(|v| v == "--low-confidence");
            if !unresolved && !low_confidence {
                unresolved = true;
                low_confidence = true;
            }
            let result: Value = api_project(project)
                .diagnose(crate::api::DiagnoseParams {
                    unresolved,
                    low_confidence,
                })?
                .into();
            let format = external_format(tail)?;
            emit(&result, &format, |_| {
                port::render_diagnose(result.clone()).unwrap_or_default()
            })?;
        }
        "resolve-framework" => {
            ensure_loaded(project)?;
            let name = tail
                .first()
                .ok_or_else(|| "missing reference name".to_string())?;
            let limit = tail
                .get(1)
                .and_then(|value| value.parse::<i64>().ok())
                .unwrap_or(5);
            let candidates = port::framework_candidates_op(name.clone(), limit)?;
            let result = port::framework_resolve_reference(name.clone(), candidates, limit)?;
            println!("{}", pretty(&result)?);
        }
        "reindex" => {
            let root = find_root(project);
            let result: Value = api_project(&root)
                .reindex(crate::api::ReindexParams {
                    with_embeddings: false,
                    full: false,
                })?
                .into();
            if external_flag("--format").as_deref() == Some("json") {
                println!("{}", pretty(&result)?);
            } else {
                println!("{}", render::reindex(&result));
            }
        }
        "sync-git" => {
            ensure_loaded(project)?;
            let repo = tail
                .first()
                .ok_or_else(|| "missing repository path".to_string())?
                .clone();
            let flag = |name: &str| -> Option<String> {
                tail.iter()
                    .position(|v| v == name)
                    .and_then(|i| tail.get(i + 1))
                    .cloned()
            };
            let result = port::sync_git(
                repo,
                flag("--store"),
                flag("--parent-ref").unwrap_or_else(|| "main".to_string()),
                !tail.iter().any(|v| v == "--no-catch-up"),
                flag("--source").unwrap_or_else(|| "watch".to_string()),
            )?;
            let format = external_format(tail)?;
            emit(&result, &format, render::json_text)?;
        }
        "migrate-to-commit-time" => {
            let flag = |name: &str| -> Option<String> {
                tail.iter()
                    .position(|value| value == name)
                    .and_then(|index| tail.get(index + 1))
                    .cloned()
            };
            let positional: Vec<&String> = tail
                .iter()
                .enumerate()
                .filter(|(index, value)| {
                    !value.starts_with('-')
                        && !matches!(
                            index
                                .checked_sub(1)
                                .and_then(|i| tail.get(i))
                                .map(String::as_str),
                            Some("--repo" | "--store" | "--branches" | "--parent-ref" | "--format")
                        )
                })
                .map(|(_, value)| value)
                .collect();
            let repo = flag("--repo")
                .or_else(|| positional.first().map(|value| (*value).clone()))
                .ok_or_else(|| "missing repository path".to_string())?;
            let store = flag("--store")
                .or_else(|| positional.get(1).map(|value| (*value).clone()))
                .ok_or_else(|| "missing destination store path".to_string())?;
            let branches = flag("--branches").map(|value| {
                value
                    .split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .collect::<Vec<_>>()
            });
            let result = port::migrate_to_commit_time_op(
                repo,
                store,
                branches,
                flag("--parent-ref").unwrap_or_else(|| "main".to_string()),
                !tail.iter().any(|v| v == "--no-embed"),
                !tail.iter().any(|v| v == "--no-verify"),
            )?;
            let format = external_format(tail)?;
            emit(&result, &format, render::json_text)?;
        }
        other => return Err(format!("usage: No such command '{other}'.")),
    }
    Ok(())
}

fn config_path(root: &Path) -> PathBuf {
    root.join(".coderadar.toml")
}

fn config_excludes(root: &Path) -> Vec<String> {
    let Ok(text) = std::fs::read_to_string(config_path(root)) else {
        return Vec::new();
    };
    let mut in_project = false;
    for line in text.lines() {
        let stripped = line.trim();
        if stripped.starts_with('[') {
            in_project = stripped == "[project]";
            continue;
        }
        if in_project
            && stripped.starts_with("exclude")
            && let Some((_, value)) = stripped.split_once('=')
            && let Ok(rows) = serde_json::from_str::<Vec<String>>(value.trim())
        {
            return rows;
        }
    }
    Vec::new()
}

fn rewrite_excludes(root: &Path, patterns: Vec<String>) -> Result<(), String> {
    let path = config_path(root);
    let text = std::fs::read_to_string(&path).unwrap_or_default();
    let mut unique: Vec<String> = patterns.into_iter().collect();
    unique.sort();
    unique.dedup();
    let mut parts = Vec::new();
    for pattern in &unique {
        parts.push(serde_json::to_string(pattern).map_err(|e| e.to_string())?);
    }
    let value = format!("[{}]", parts.join(", "));
    let mut in_project = false;
    let mut done = false;
    let mut out: Vec<String> = Vec::new();
    for line in text.lines() {
        let stripped = line.trim();
        if stripped.starts_with('[') {
            if in_project && !done {
                out.push(format!("exclude = {value}"));
                done = true;
            }
            in_project = stripped == "[project]";
            out.push(line.to_string());
            continue;
        }
        if in_project && stripped.starts_with("exclude") && stripped.contains('=') {
            if !done {
                out.push(format!("exclude = {value}"));
                done = true;
            }
            continue;
        }
        out.push(line.to_string());
    }
    if in_project && !done {
        out.push(format!("exclude = {value}"));
        done = true;
    }
    if !done {
        out.push("[project]".to_string());
        out.push(format!("exclude = {value}"));
    }
    std::fs::write(
        &path,
        format!(
            "{}
",
            out.join(
                "
"
            )
        ),
    )
    .map_err(|e| e.to_string())
}

fn watch_config() -> (u64, u64) {
    core_indexer::api::watch_settings()
}

fn watch_mtimes(
    roots: &[std::path::PathBuf],
    max_bytes: u64,
) -> std::collections::BTreeMap<String, std::time::SystemTime> {
    fn walk(
        path: &std::path::Path,
        max_bytes: u64,
        found: &mut std::collections::BTreeMap<String, std::time::SystemTime>,
    ) {
        let Ok(entries) = std::fs::read_dir(path) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = path
                .file_name()
                .and_then(|value| value.to_str())
                .unwrap_or("");
            if path.is_dir() {
                if matches!(name, ".git" | ".coderadar" | "target" | "__pycache__") {
                    continue;
                }
                walk(&path, max_bytes, found);
            } else if path.is_file()
                && let Ok(meta) = path.metadata()
                && meta.len() <= max_bytes
                && let Ok(modified) = meta.modified()
            {
                found.insert(path.to_string_lossy().into_owned(), modified);
            }
        }
    }
    let mut found = std::collections::BTreeMap::new();
    for root in roots {
        walk(root, max_bytes, &mut found);
    }
    found
}

fn flush_stdout() {
    use std::io::Write;
    let _ = std::io::stdout().flush();
}

fn read_stdin() -> Result<String, String> {
    use std::io::Read;
    let mut text = String::new();
    std::io::stdin()
        .read_to_string(&mut text)
        .map_err(|e| e.to_string())?;
    Ok(text)
}

fn external_format(tail: &[String]) -> Result<String, String> {
    let Some(value) = tail
        .iter()
        .position(|v| v == "--format")
        .and_then(|i| tail.get(i + 1))
        .cloned()
    else {
        return Ok("text".to_string());
    };
    if value == "text" || value == "json" {
        Ok(value)
    } else {
        Err(format!(
            "usage: Invalid value for '--format': '{value}' is not one of 'text', 'json'."
        ))
    }
}

fn git_write_text(value: &Value) -> String {
    let action = value.get("action").and_then(Value::as_str).unwrap_or("git");
    let state = if value
        .get("dry_run")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        "dry-run"
    } else {
        "done"
    };
    let mut lines = vec![format!("{action}: {state}")];
    for key in [
        "branch",
        "name",
        "id",
        "commit",
        "tree",
        "ref",
        "source",
        "onto",
        "target",
        "from",
        "to",
        "checkpoint_ref",
        "backup",
        "path",
    ] {
        if let Some(field) = value.get(key)
            && !field.is_null()
            && field.as_str() != Some("")
        {
            let rendered = field
                .as_str()
                .map(str::to_string)
                .unwrap_or_else(|| field.to_string());
            lines.push(format!("  {key}: {rendered}"));
        }
    }
    if let Some(message) = value.get("message").and_then(Value::as_str)
        && !message.is_empty()
    {
        lines.push(format!("  message: {message}"));
    }
    lines.join("\n")
}

fn finish_edit(outcome: &Value, format: &str) -> Result<(), Failure> {
    if format == "json" {
        println!("{}", pretty(outcome).map_err(Failure::from)?);
    } else {
        let text =
            crate::render_remaining::edit(outcome.clone(), "re-run with `--apply`".to_string())
                .map_err(Failure::from)?;
        println!("{text}");
    }
    let status = outcome
        .get("result")
        .and_then(|result| result.get("status"))
        .and_then(Value::as_str);
    let code = match status {
        None | Some("Applied") => 0,
        Some("RejectedStale") | Some("RejectedPolicy") => 2,
        _ => 1,
    };
    if code != 0 {
        return Err(Failure {
            message: String::new(),
            code,
        });
    }
    Ok(())
}

fn print_effective_excludes(root: &Path) {
    println!("Effective excludes (baseline +  exclude + .gitignore):");
    println!(
        "Effect counts use the baseline+config matcher; .gitignore is honored at walk level and listed, not counted."
    );
    for pattern in core_indexer::api::default_excludes() {
        println!("  baseline  {pattern}");
    }
    for pattern in config_excludes(root) {
        println!("  config    {pattern}");
    }
    let gitignore = std::fs::read_to_string(root.join(".gitignore")).unwrap_or_default();
    let mut ignored = 0usize;
    for line in gitignore.lines() {
        let trimmed = line.trim();
        if !trimmed.is_empty() && !trimmed.starts_with('#') {
            println!("  gitignore {trimmed}");
            ignored += 1;
        }
    }
    if ignored == 0 {
        println!("  gitignore  (no .gitignore)");
    }
    let baseline = core_indexer::api::default_excludes();
    let config = config_excludes(root);
    if baseline.is_empty() && config.is_empty() && ignored == 0 {
        println!("  (none)");
    }
    fn count_files(dir: &Path, root: &Path, total: &mut usize, excluded: &mut usize) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                count_files(&path, root, total, excluded);
            } else if path.is_file() {
                *total += 1;
                if core_indexer::api::is_excluded(
                    &root.to_string_lossy(),
                    &path.to_string_lossy(),
                    false,
                    &[],
                ) {
                    *excluded += 1;
                }
            }
        }
    }
    let mut total = 0usize;
    let mut excluded = 0usize;
    count_files(root, root, &mut total, &mut excluded);
    println!(
        "Effect on .: {total} file(s), {excluded} excluded, {} indexed",
        total.saturating_sub(excluded)
    );
}

fn find_root(start: &Path) -> PathBuf {
    core_indexer::mcp_runtime::find_marker(start).unwrap_or_else(|| start.to_path_buf())
}

fn root(cli: &Cli) -> PathBuf {
    let start = cli
        .project
        .clone()
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_default());
    find_root(&start)
}

fn api_project(root: &Path) -> crate::api::Project {
    crate::api::Project::attached(root)
}

fn api_rows(rows: Vec<crate::api::Row>) -> Vec<Value> {
    rows.into_iter().map(Into::into).collect()
}

fn ensure_loaded(root: &Path) -> Result<(), String> {
    if state::projection().is_none() {
        state::load(root)?;
    }
    Ok(())
}

/// Print one result as text or as pretty JSON.
fn render_cycles(value: &Value) -> String {
    let rows = value.as_array().map(Vec::as_slice).unwrap_or(&[]);
    if rows.is_empty() {
        return "No cycles found.".to_string();
    }
    let mut out = format!("Cycles ({} component(s)):\n", rows.len());
    for row in rows {
        let level = row.get("level").and_then(Value::as_str).unwrap_or("?");
        let size = row.get("size").and_then(Value::as_u64).unwrap_or(0);
        let members: Vec<&str> = row
            .get("members")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        out.push_str(&format!("  [{size}] ({level}) {}\n", members.join(" <-> ")));
    }
    out
}

fn render_coupling(value: &Value) -> String {
    let rows = value.as_array().map(Vec::as_slice).unwrap_or(&[]);
    if rows.is_empty() {
        return "No coupling rows match the thresholds.".to_string();
    }
    let mut out = format!("Coupling ({} row(s)):\n", rows.len());
    for row in rows {
        let kind = row.get("kind").and_then(Value::as_str).unwrap_or("?");
        let name = row.get("name").and_then(Value::as_str).unwrap_or("?");
        let id = row.get("id").and_then(Value::as_str).unwrap_or("?");
        let fan_in = row.get("fan_in").and_then(Value::as_u64).unwrap_or(0);
        let fan_out = row.get("fan_out").and_then(Value::as_u64).unwrap_or(0);
        if kind == "type" {
            let methods = row.get("method_count").and_then(Value::as_u64).unwrap_or(0);
            let wmc = row.get("wmc").and_then(Value::as_u64).unwrap_or(0);
            let files = row.get("file_count").and_then(Value::as_u64).unwrap_or(0);
            out.push_str(&format!(
                "  type {name} methods={methods} WMC={wmc} files={files} fan_in={fan_in} fan_out={fan_out}\n"
            ));
        } else {
            let complexity = row.get("complexity").and_then(Value::as_u64).unwrap_or(0);
            let loc = row.get("line_count").and_then(Value::as_u64).unwrap_or(0);
            let hub = if row.get("is_hub").and_then(Value::as_bool).unwrap_or(false) {
                " HUB"
            } else {
                ""
            };
            out.push_str(&format!(
                "  fn {name} fan_in={fan_in} fan_out={fan_out} CC={complexity} LOC={loc}{hub} ({id})\n"
            ));
        }
    }
    out
}

fn emit(value: &Value, format: &str, text: impl FnOnce(&Value) -> String) -> Result<(), String> {
    if format == "json" {
        println!("{}", pretty(value)?);
    } else {
        println!("{}", text(value));
    }
    Ok(())
}

/// `emit` for a renderer that can fail (the ported text renderers return
/// `Result` where the reference raises).
fn emit_result(
    value: &Value,
    format: &str,
    text: impl FnOnce(&Value) -> Result<String, String>,
) -> Result<(), String> {
    if format == "json" {
        println!("{}", pretty(value)?);
    } else {
        println!("{}", text(value)?);
    }
    Ok(())
}

/// Execute the CLI entry point and return the process exit code.
///
/// Shared by the standalone binary and the PyO3 shim (`_native.cli_run`) so
/// both front doors print the same messages and use the same exit codes.
pub fn execute(args: Vec<String>) -> u8 {
    match run(args) {
        Ok(()) => 0,
        Err(failure) if failure.code == 0 => {
            println!("{}", failure.message);
            0
        }
        Err(failure) => {
            if !failure.message.is_empty() {
                eprintln!("{}", failure.message);
            }
            failure.code
        }
    }
}

/// Parse and execute one CLI invocation, printing the result.
///
/// # Errors
/// Returns the operation's error message for a non-zero exit.
pub fn run(args: Vec<String>) -> Result<(), Failure> {
    let cli = match Cli::try_parse_from(std::iter::once("coderadar".to_string()).chain(args)) {
        Ok(cli) => cli,
        Err(error) => {
            use clap::error::ErrorKind;
            return Err(match error.kind() {
                ErrorKind::DisplayHelp | ErrorKind::DisplayVersion => {
                    Failure::display(error.to_string())
                }
                _ => Failure::usage(error.to_string()),
            });
        }
    };
    let project = root(&cli);
    let cli_project = cli.project.clone();
    let _activation = core_indexer::api::activate_config(&project.to_string_lossy());

    match cli.command {
        Command::Init { path, force } => {
            // `-C` and an explicit PATH name the project to initialize
            // directly; walking up to a marker here let a missing config in
            // the target initialize an unrelated ancestor (including $HOME)
            // instead of creating the requested project.
            let target = path
                .or(cli_project)
                .unwrap_or_else(|| std::path::PathBuf::from("."));
            let target = target.to_string_lossy().to_string();
            let root = Path::new(&target);
            let config_file = root.join(".coderadar.toml");
            if config_file.exists() && !force {
                println!(
                    "{} already exists in {}",
                    config_file
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or(".coderadar.toml"),
                    root.display()
                );
                println!("Use --force to re-initialize.");
            } else {
                let cache_dir = root.join(".coderadar").join("cache");
                let _ = std::fs::create_dir_all(&cache_dir);
                if force && config_file.exists() {
                    let backup = root.join(".coderadar.toml.bak");
                    if let Ok(text) = std::fs::read_to_string(&config_file) {
                        let _ = std::fs::write(&backup, text);
                    }
                    println!("  Backed up existing config to {}", backup.display());
                }
                if force {
                    for name in ["graph.bin", "vectors.bin"] {
                        let cached = cache_dir.join(name);
                        if cached.exists() {
                            let _ = std::fs::remove_file(&cached);
                        }
                    }
                }
                let stamp = core_indexer::storage::now_iso8601();
                let repo_id = core_indexer::okf::canonical::canonical_root_id(
                    &std::fs::canonicalize(root)
                        .unwrap_or_else(|_| std::env::current_dir().unwrap_or_default().join(root)),
                );
                let repo_id_toml = repo_id.replace('\\', "\\\\").replace('"', "\\\"");
                let config_content = format!(
                    "# CodeRadar project configuration\n# Generated by `coderadar init` on {stamp}\n#\n# `coderadar reindex` prints a line naming any key it could not use, so a\n# stale or misspelled setting here will say so rather than sit silent.\n\n[project]\n# Narrow the walk to these subdirectories; omitted, the whole root is walked.\n# roots = [\"src/\", \"tests/\"]\nexclude = [\"**/__pycache__/**\", \"**/.venv/**\", \"**/node_modules/**\"]\n\n[embedding]\n# Index-time and query-time must name the same model: a dimension mismatch\n# produces confident nonsense rather than an error.\n# CodeRadar's one model: Gemma-2 512d, int8 on CPU (fp16 on CUDA).\nmodel = \"google/embeddinggemma-2\"\ndimension = 512\nprecision = \"int8\"\ndevice = \"cpu\"\nstore = \"okfgraph\"\nbatch_size = 32\n\n[watch]\ndebounce_ms = 100\nmax_file_size_bytes = 1048576\n\n[mutation]\nenabled = true\ndefault_dry_run = true\nallow = [\"src/\", \"lib/\", \"tests/\", \"scripts/\"]\ndeny = [\".git/\", \".coderadar/\", \"/migrations/\", \"/*.lock\", \"/generated/\"]\n\n[resolution]\nmin_confidence = 0.3\n\n[resolution.import_graph]\nmax_import_depth = 3\ninclude_same_package = true\n\n[okfgraph]\n# OKFgraph 0.19.0 bridge. Start the single-writer owner with\n# `okf --db-path okfgraph.db serve`, then set enabled = true.\nenabled = false\nrepo_id = \"{repo_id_toml}\"\ndb_path = \"okfgraph.db\"\n# url = \"http://127.0.0.1:8765\"\n# token_file = \"okfgraph.db.serve.token\"\n\n[okfgraph.embedding]\n# CodeRadar-owned pins for its own OKFgraph database (not OKFgraph defaults).\nmodel = \"google/embeddinggemma-2\"\ndimension = 512\nprecision = \"int8\"\ndevice = \"cpu\"\npreprocess_version = 2\nstore = \"okfgraph\"\n"
                );
                std::fs::write(&config_file, config_content).map_err(|e| e.to_string())?;
                let gitignore = root.join(".gitignore");
                if gitignore.exists() {
                    let updated = std::fs::read_to_string(&gitignore)
                        .ok()
                        .filter(|content| !content.contains(".coderadar/"))
                        .and_then(|_| {
                            std::fs::OpenOptions::new()
                                .append(true)
                                .open(&gitignore)
                                .ok()
                        })
                        .map(|mut file| {
                            use std::io::Write;
                            let _ = writeln!(file, "\n# CodeRadar\n.coderadar/");
                        });
                    let _ = updated;
                } else {
                    let _ = std::fs::write(&gitignore, ".coderadar/\n");
                }
                println!("OK  Initialized CodeRadar in {}", root.display());
                println!("  Config:    {}", config_file.display());
                println!("  Cache:     {}", cache_dir.display());
                if gitignore.exists() {
                    println!("  Gitignore: .coderadar/ added to {}", gitignore.display());
                }
                let _activation = core_indexer::api::activate_config(&target);
                port::analyze_with_routes(&target, true, &[])?;
                state::clear();
                state::load(Path::new(&target))?;
                println!("\nRunning initial analysis...");
                let stats = state::projection()
                    .map(|snap| core_indexer::api::stats(&snap))
                    .unwrap_or(Value::Null);
                println!(
                    "  Modules:    {}",
                    stats.get("modules").and_then(Value::as_u64).unwrap_or(0)
                );
                println!(
                    "  Classes:    {}",
                    stats.get("classes").and_then(Value::as_u64).unwrap_or(0)
                );
                println!(
                    "  Functions:  {}",
                    stats.get("functions").and_then(Value::as_u64).unwrap_or(0)
                );
                println!(
                    "  Imports:    {}",
                    stats.get("imports").and_then(Value::as_u64).unwrap_or(0)
                );
                println!(
                    "  Call edges: {}",
                    stats.get("call_edges").and_then(Value::as_u64).unwrap_or(0)
                );
                if let Some(routes) = stats.get("routes").and_then(Value::as_u64)
                    && routes > 0
                {
                    println!("  Routes:     {routes}");
                    println!(
                        "  Handlers:   {}",
                        stats
                            .get("route_edges")
                            .and_then(Value::as_u64)
                            .unwrap_or(0)
                    );
                }
                println!("OK  Analysis complete");
            }
        }
        Command::Status { format } => {
            let _ = ensure_loaded(&project);
            let value: Value = api_project(&project)
                .status(crate::api::StatusParams {})?
                .into();
            emit_result(&value, &format, |value| port::status(value.clone()))?;
            if format == "text" {
                print_effective_excludes(&project);
            }
        }
        Command::Search {
            query,
            kind,
            top_k,
            format,
        } => {
            ensure_loaded(&project)?;
            let rows = api_rows(api_project(&project).search(crate::api::SearchParams {
                query: query.clone(),
                kind: kind.clone(),
                top_k,
            })?);
            emit_result(&Value::Array(rows.clone()), &format, |_| {
                crate::render_data::search(
                    &query,
                    kind.as_deref(),
                    &rows,
                    "`coderadar search-similar`",
                    "`coderadar explore`",
                )
            })?;
        }
        Command::Node { id, neighbors } => {
            ensure_loaded(&project)?;
            let entity: Value = api_project(&project)
                .node(crate::api::NodeParams {
                    entity_id: id,
                    include_neighbors: neighbors,
                })?
                .into();
            emit_result(&entity, &cli.format, crate::render_data::node)?;
        }
        Command::Callers { id } => {
            ensure_loaded(&project)?;
            let rows = api_rows(api_project(&project).callers(crate::api::CallersParams {
                entity_id: id.clone(),
            })?);
            if cli.format == "json" {
                println!("{}", pretty(&Value::Array(rows))?);
            } else if rows.is_empty() {
                if port::find_entity(id.clone())?.is_none() && !id.starts_with("external::") {
                    println!("Unknown entity: {id}");
                } else {
                    println!("No callers found for {id}");
                }
            } else {
                println!("{}", crate::render_data::callers(&id, &rows));
            }
        }
        Command::Callees { id } => {
            ensure_loaded(&project)?;
            let rows = api_rows(api_project(&project).callees(crate::api::CalleesParams {
                entity_id: id.clone(),
            })?);
            if cli.format == "json" {
                println!("{}", pretty(&Value::Array(rows))?);
            } else if rows.is_empty() {
                if port::find_entity(id.clone())?.is_none() && !id.starts_with("external::") {
                    println!("Unknown entity: {id}");
                } else {
                    println!("No callees from {id}");
                }
            } else {
                println!("{}", crate::render_data::callees(&id, &rows));
            }
        }
        Command::Affected { id, max_depth } => {
            ensure_loaded(&project)?;
            let result: Value = api_project(&project)
                .affected(crate::api::AffectedParams {
                    entity_id: id.clone(),
                    max_depth,
                })?
                .into();
            emit_result(&result, &cli.format, |value| {
                crate::render_data::affected(&id, value)
            })?;
        }
        Command::Explore {
            symbols,
            query,
            direction,
            max_files,
        } => {
            ensure_loaded(&project)?;
            let query_text = query.unwrap_or_default();
            let symbol_list = if symbols.is_empty() {
                None
            } else {
                Some(symbols.clone())
            };
            let result: Value = match api_project(&project)
                .explore(crate::api::ExploreParams {
                    query: query_text.clone(),
                    symbols: symbol_list.clone(),
                    direction,
                    max_files,
                })
                .map(Into::into)
            {
                Ok(result) => result,
                Err(error) if error.starts_with("InvalidRequest: ") => {
                    let text = crate::render_remaining::explore_usage(Some(
                        "coderadar explore \"User.save authenticate\"".to_string(),
                    ))?;
                    return Err(Failure {
                        message: text,
                        code: 2,
                    });
                }
                Err(error) if error.starts_with("NotFound: ") => {
                    let names = port::parse_names(query_text, symbol_list)?;
                    let text = crate::render_remaining::explore_miss(
                        names,
                        "`coderadar search`".to_string(),
                        "`coderadar search-similar`".to_string(),
                    )?;
                    return Err(Failure {
                        message: text,
                        code: 1,
                    });
                }
                Err(error) => return Err(error.into()),
            };
            emit_result(&result, &cli.format, crate::render_data::explore)?;
        }
        Command::Traverse {
            id,
            direction,
            edge_kinds,
            max_depth,
        } => {
            ensure_loaded(&project)?;
            let result: Value = api_project(&project)
                .traverse(crate::api::TraverseParams {
                    entity_id: id,
                    direction,
                    edge_kinds: if edge_kinds.is_empty() {
                        None
                    } else {
                        Some(edge_kinds)
                    },
                    max_depth,
                })?
                .into();
            emit_result(&result, &cli.format, crate::render_data::traverse)?;
        }
        Command::Query { text, format } => {
            ensure_loaded(&project)?;
            let rows = api_rows(api_project(&project).query(crate::api::QueryParams {
                query: text.clone(),
            })?);
            emit_result(&Value::Array(rows.clone()), &format, |_| {
                crate::render_data::query(&text, &rows, Some(30))
            })?;
        }
        Command::DeadCode {
            min_confidence,
            include_test_reachable,
            max_findings,
            format,
        } => {
            ensure_loaded(&project)?;
            let rows = api_rows(api_project(&project).dead_code(crate::api::DeadCodeParams {
                min_confidence,
                include_test_reachable,
                max_findings,
            })?);
            emit_result(&Value::Array(rows.clone()), &format, |_| {
                crate::render_data::dead_code(&rows, min_confidence)
            })?;
        }
        Command::Smells {
            entity_id,
            rule_id,
            strictness,
            format,
        } => {
            ensure_loaded(&project)?;
            let rows = api_rows(
                api_project(&project).get_smells(crate::api::GetSmellsParams {
                    entity_id: entity_id.clone(),
                    rule_id: rule_id.clone(),
                    strictness,
                })?,
            );
            emit_result(&Value::Array(rows.clone()), &format, |_| {
                crate::render_data::get_smells(&rows, entity_id.as_deref(), rule_id.as_deref())
            })?;
        }
        Command::Clones {
            min_lines,
            min_similarity,
            max_groups,
            format,
        } => {
            ensure_loaded(&project)?;
            let rows = api_rows(api_project(&project).find_clones(
                crate::api::FindClonesParams {
                    min_lines,
                    min_similarity,
                    max_groups,
                },
            )?);
            emit_result(&Value::Array(rows.clone()), &format, |_| {
                crate::render_data::find_clones(&rows, min_lines, min_similarity)
            })?;
        }
        Command::Cycles {
            level,
            min_size,
            format,
        } => {
            ensure_loaded(&project)?;
            let rows = api_rows(
                api_project(&project).cycles(crate::api::CyclesParams { level, min_size })?,
            );
            emit(&Value::Array(rows), &format, render_cycles)?;
        }
        Command::Coupling {
            min_fanout,
            min_complexity,
            types,
            format,
        } => {
            ensure_loaded(&project)?;
            let rows = api_rows(api_project(&project).coupling(crate::api::CouplingParams {
                min_fanout,
                min_complexity,
                types,
            })?);
            emit(&Value::Array(rows), &format, render_coupling)?;
        }
        Command::Scaffolding {
            include_secrets,
            max_findings,
            format,
        } => {
            ensure_loaded(&project)?;
            let rows = api_rows(api_project(&project).find_scaffolding(
                crate::api::FindScaffoldingParams {
                    include_secrets,
                    max_findings,
                },
            )?);
            emit_result(&Value::Array(rows.clone()), &format, |_| {
                crate::render_data::find_scaffolding(&rows, include_secrets)
            })?;
        }
        Command::BlobGet { digest } => {
            let value = port::blob_get(digest)?.unwrap_or(Value::Null);
            emit(&value, &cli.format, render::blob)?;
        }
        Command::StaleFiles { paths } => {
            let rows = port::stale_files(paths)?;
            emit(&Value::Array(rows.clone()), &cli.format, |_| {
                render::rows(&rows)
            })?;
        }
        Command::ReadSource { id } => {
            ensure_loaded(&project)?;
            let entity = port::find_entity(id)?
                .ok_or_else(|| "NotFound: entity does not exist".to_string())?;
            let source = port::read_source(entity)?
                .ok_or_else(|| "ContentUnavailable: no source for that entity".to_string())?;
            emit(&Value::String(source.clone()), &cli.format, |_| {
                source.clone()
            })?;
        }
        Command::AsOf {
            timestamp,
            symbols,
            query,
            branch,
            strict,
            at,
            valid,
        } => {
            ensure_loaded(&project)?;
            let timestamp_text = timestamp.unwrap_or_default();
            let result: Value = api_project(&project)
                .as_of(crate::api::AsOfParams {
                    timestamp: timestamp_text.clone(),
                    query: query.unwrap_or_default(),
                    symbols: if symbols.is_empty() {
                        None
                    } else {
                        Some(symbols)
                    },
                    branch,
                    strict,
                    at,
                    valid,
                })?
                .into();
            let example =
                format!("coderadar as-of --timestamp \"{timestamp_text}\" --symbols User");
            emit_result(&result, &cli.format, |value| {
                crate::render_data::as_of(
                    value,
                    Some(&example),
                    "`coderadar query`",
                    "`coderadar search`",
                )
            })?;
        }
        Command::History { file } => {
            ensure_loaded(&project)?;
            let result = port::history_of(file, None)?;
            emit_result(&result, &cli.format, crate::render_data::history_of)?;
        }
        Command::ChangesBetween {
            t1,
            t2,
            positional,
            scope,
            branch,
            valid,
        } => {
            ensure_loaded(&project)?;
            let t1 = t1
                .or_else(|| positional.first().cloned())
                .ok_or_else(|| "missing --t1".to_string())?;
            let t2 = t2
                .or_else(|| positional.get(1).cloned())
                .ok_or_else(|| "missing --t2".to_string())?;
            let result: Value = api_project(&project)
                .changes_between(crate::api::ChangesBetweenParams {
                    t1,
                    t2,
                    scope,
                    branch,
                    valid,
                })?
                .into();
            emit(&result, &cli.format, render::json_text)?;
        }
        Command::Branches => {
            ensure_loaded(&project)?;
            let rows = port::branches(None)?;
            emit(&Value::Array(rows.clone()), &cli.format, |_| {
                render::rows(&rows)
            })?;
        }
        Command::ComputeEmbeddings {
            model,
            batch_size,
            recompute,
        } => {
            ensure_loaded(&project)?;
            let result: Value = api_project(&project)
                .compute_embeddings(crate::api::ComputeEmbeddingsParams {
                    model_name: model,
                    recompute,
                    batch_size,
                })?
                .into();
            emit(&result, &cli.format, render::json_text)?;
        }
        Command::SearchSimilar { query, top_k } => {
            ensure_loaded(&project)?;
            let rows = api_project(&project).search_similar(crate::api::SearchSimilarParams {
                query: crate::api::EmbeddingQuery::Text(query),
                top_k,
            })?;
            let result = Value::Array(api_rows(rows));
            emit(&result, &cli.format, render::json_text)?;
        }
        Command::SearchHybrid {
            query,
            top_k,
            query_text,
        } => {
            ensure_loaded(&project)?;
            let text = if query_text.is_empty() {
                query.clone()
            } else {
                query_text
            };
            let rows = api_project(&project).search_hybrid(crate::api::SearchHybridParams {
                query: crate::api::EmbeddingQuery::Text(text),
                top_k,
                query_text: query,
            })?;
            let result = Value::Array(api_rows(rows));
            emit(&result, &cli.format, render::json_text)?;
        }
        Command::ReplaceBody {
            id,
            body,
            expected_hash,
            apply,
        } => {
            ensure_loaded(&project)?;
            let result: Value = api_project(&project)
                .replace_body(crate::api::ReplaceBodyParams {
                    entity_id: id,
                    new_body: body,
                    expected_hash,
                    dry_run: !apply,
                    session_id: None,
                })?
                .into();
            finish_edit(&result, &cli.format)?;
        }
        Command::UpdateSignature {
            id,
            signature,
            inject_defaults,
            apply,
        } => {
            ensure_loaded(&project)?;
            let result: Value = api_project(&project)
                .update_signature(crate::api::UpdateSignatureParams {
                    entity_id: id,
                    new_signature: signature,
                    inject_defaults,
                    dry_run: !apply,
                    session_id: None,
                })?
                .into();
            finish_edit(&result, &cli.format)?;
        }
        Command::Rename {
            id,
            new_name,
            apply,
        } => {
            ensure_loaded(&project)?;
            let result: Value = api_project(&project)
                .rename(crate::api::RenameParams {
                    entity_id: id,
                    new_name,
                    dry_run: !apply,
                    session_id: None,
                })?
                .into();
            finish_edit(&result, &cli.format)?;
        }
        Command::CreateEntity {
            file,
            language,
            kind,
            name,
            body,
            decorator,
            anchor,
            signature,
            apply,
        } => {
            ensure_loaded(&project)?;
            let result: Value = api_project(&project)
                .create_entity(crate::api::CreateEntityParams {
                    file_path: file.to_string_lossy().to_string(),
                    language,
                    kind,
                    name,
                    body,
                    decorators: if decorator.is_empty() {
                        None
                    } else {
                        Some(decorator)
                    },
                    anchor,
                    signature,
                    dry_run: !apply,
                    session_id: None,
                })?
                .into();
            finish_edit(&result, &cli.format)?;
        }
        Command::UpdateFile { file, content } => {
            ensure_loaded(&project)?;
            let content = match content {
                Some(text) if text == "-" => Some(read_stdin()?),
                other => other,
            };
            let from_content = content.is_some();
            let result: Value = api_project(&project)
                .update_file(crate::api::UpdateFileParams {
                    file_path: file.to_string_lossy().to_string(),
                    content,
                    session_id: None,
                })?
                .into();
            emit_result(&result, &cli.format, |value| {
                crate::render_data::update_file(&file.to_string_lossy(), value, from_content)
            })?;
            if !result
                .get("fully_applied")
                .and_then(Value::as_bool)
                .unwrap_or(false)
            {
                return Err(Failure {
                    message: String::new(),
                    code: 1,
                });
            }
        }
        Command::Annotate { about, body } => {
            ensure_loaded(&project)?;
            let body = if body == "-" { read_stdin()? } else { body };
            let result = notes::annotate(&about, &body)?;
            emit_result(&result, &cli.format, |value| {
                port::annotation_stored(value.clone())
            })?;
        }
        Command::Comment { about, body } => {
            ensure_loaded(&project)?;
            let body = if body == "-" { read_stdin()? } else { body };
            let result = notes::comment(&about, &body)?;
            emit_result(&result, &cli.format, |value| {
                port::annotation_stored(value.clone())
            })?;
        }
        Command::AnnotationsOn { target } => {
            ensure_loaded(&project)?;
            let result: Value = api_project(&project)
                .annotations_on(crate::api::AnnotationsOnParams { target })?
                .into();
            emit_result(&result, &cli.format, |value| {
                port::annotation_versions(value.clone())
            })?;
        }
        Command::CommentsOn { target } => {
            ensure_loaded(&project)?;
            let result: Value = api_project(&project)
                .comments_on(crate::api::CommentsOnParams { target })?
                .into();
            emit_result(&result, &cli.format, |value| {
                port::annotation_versions(value.clone())
            })?;
        }
        Command::OpenItems { scope, scope_pos } => {
            ensure_loaded(&project)?;
            let result: Value = api_project(&project)
                .open_items(crate::api::OpenItemsParams {
                    scope: scope.or(scope_pos),
                })?
                .into();
            emit_result(&result, &cli.format, |value| {
                port::open_items(value.clone())
            })?;
        }
        Command::ExportAnnotations { out, store } => {
            if let Some(store) = store {
                state::load_from(&store, &project)?;
            } else {
                ensure_loaded(&project)?;
            }
            let result = notes::export_annotations()?;
            match out {
                Some(path) => {
                    let text = pretty(&result)?;
                    std::fs::write(&path, text).map_err(|e| e.to_string())?;
                    println!("Exported to {}", path.display());
                }
                None => println!("{}", pretty(&result)?),
            }
        }
        Command::ImportAnnotations {
            path,
            store,
            on_conflict,
        } => {
            if let Some(store) = store {
                state::load_from(&store, &project)?;
            } else {
                ensure_loaded(&project)?;
            }
            let payload = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
            let result = notes::import_annotations(&payload, &on_conflict)?;
            emit(&result, &cli.format, render::json_text)?;
        }
        Command::External(args) => run_external(args, &project)?,
        #[cfg(feature = "mcp")]
        Command::Mcp { action } => match action {
            McpCommand::Serve { path } => {
                let path_text = path.as_ref().map(|p| p.to_string_lossy().into_owned());
                crate::mcp::serve(path_text.as_deref())?;
            }
        },
    }
    Ok(())
}

fn pretty(value: &Value) -> Result<String, String> {
    serde_json::to_string_pretty(value).map_err(|e| e.to_string())
}

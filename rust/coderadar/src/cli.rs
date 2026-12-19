//! Unit 4: the Rust CLI front door.

use std::fs;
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
use serde_json::{Value, json};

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
    /// Archive cold blobs and old ledger rows
    /// Archive cold blobs and old ledger rows (cutoff defaults to `[retention]`)
    Archive { cutoff: Option<String> },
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
    /// Byte coverage across recorded generations
    VerifyHistory {
        #[arg(long = "from", alias = "from-ts")]
        from_ts: Option<String>,
        #[arg(long = "to", alias = "to-ts")]
        to_ts: Option<String>,
        #[arg(long, default_value_t = 25, allow_hyphen_values = true)]
        generations: i64,
        #[arg(long)]
        all: bool,
        #[arg(long, default_value = "main")]
        branch: String,
        #[arg(long, default_value_t = 10, allow_hyphen_values = true)]
        offenders: i64,
        #[arg(long, allow_hyphen_values = true)]
        max_generations: Option<i64>,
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
    /// The store's own ingest state
    IngestStatus {
        #[arg(long = "store", alias = "store-path")]
        store_path: Option<PathBuf>,
    },
    /// Ingest git history (dry-run by default)
    IngestHistory {
        /// Git repository to ingest
        #[arg(long)]
        repo: Option<PathBuf>,
        /// Deprecated positional repository
        repo_pos: Option<PathBuf>,
        #[arg(long, default_value = "main")]
        branch: String,
        /// Exclusive window start (a sha)
        #[arg(long = "from", alias = "from-sha")]
        from_sha: Option<String>,
        /// Backfill window end (a sha)
        #[arg(long = "to", alias = "to-sha")]
        to_sha: Option<String>,
        #[arg(long)]
        dry_run: bool,
        #[arg(long)]
        lineage: Option<String>,
        #[arg(long, default_value = "main")]
        parent_ref: String,
        /// Store file to write
        #[arg(long, alias = "store-path")]
        store: Option<PathBuf>,
    },
    /// Heal merge commits skipped hollow by an older trunk walk
    ReingestMergedCommits {
        repo: PathBuf,
        #[arg(long, default_value = "main")]
        branch: String,
        #[arg(long)]
        dry_run: bool,
        #[arg(long, alias = "store-path")]
        store: Option<PathBuf>,
    },
    /// Rebuild a lineage's commit index
    BackfillCommitIndex {
        #[arg(long, default_value = "main")]
        branch: String,
        #[arg(long)]
        store_path: Option<PathBuf>,
    },
    /// Rebuild commit messages from git objects
    BackfillCommitMessages {
        repo: PathBuf,
        #[arg(long)]
        store_path: Option<PathBuf>,
    },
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
    Mcp {
        #[command(subcommand)]
        action: McpCommand,
    },
}

#[derive(Subcommand)]
enum McpCommand {
    /// Serve JSON-RPC on stdin/stdout
    Serve {
        #[arg(long)]
        path: Option<PathBuf>,
    },
}

fn run_external(args: Vec<String>, project: &Path) -> Result<(), String> {
    let Some(name) = args.first().cloned() else {
        return Err("missing parity command".to_string());
    };
    let tail = &args[1..];
    if tail.iter().any(|value| value == "-h" || value == "--help")
        && let Some(usage) = crate::usage::for_command(&name)
    {
        println!("{usage}");
        return Ok(());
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
        "migrate" => {
            if tail.iter().any(|value| value == "-h" || value == "--help") {
                println!(
                    "Usage: coderadar migrate annotations --store OLD_DB --okfgraph DB [OPTIONS]\n\n\
                     Export annotations from the old Macrame store, import them into the\n\
                     OKFgraph 0.19.0 owner (via `okf serve`), verify read-back counts and\n\
                     bodies, and retain the old store as OLD_DB.pre-okf-<UTC>.\n\n\
                     Options:\n  --store PATH          Old Macrame store (default: project store)\n  \
                     --okfgraph PATH       OKFgraph database path (default: [okfgraph] db_path)\n  \
                     --url URL             Explicit `okf serve` URL\n  \
                     --token-file PATH     Bearer token file for --url\n  \
                     --repo-id ID          Override [okfgraph] repo_id\n  \
                     --on-conflict MODE    skip | replace  [default: skip]\n  \
                     --format FORMAT       text | json  [default: text]"
                );
                return Ok(());
            }
            let sub = tail
                .first()
                .ok_or_else(|| "usage: coderadar migrate annotations ...".to_string())?;
            if sub != "annotations" {
                return Err(format!(
                    "usage: unknown migrate target {sub:?} (expected: annotations)"
                ));
            }
            let store = external_flag("--store")
                .map(std::path::PathBuf::from)
                .unwrap_or_else(|| project.join(".coderadar/store/coderadar.db"));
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
            let report =
                core_indexer::okf::annotations::migrate_annotations(&store, &bridge, &on_conflict)?;
            if format == "json" {
                println!("{}", pretty(&report.to_json())?);
            } else {
                println!(
                    "Migrated {} row(s) / {} version(s) from {} into {} (repo {})",
                    report.imported,
                    report.versions,
                    store.display(),
                    report.okfgraph_db.display(),
                    report.repo_id
                );
                if let Some(backup) = &report.backup {
                    println!("  Backup: {}", backup.display());
                }
                println!(
                    "  Verified: {} row(s), {} body check(s); skipped {}",
                    report.verified,
                    report.verified_bodies,
                    report.skipped.len()
                );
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
                        let rows = port::query(trimmed[6..].to_string())?;
                        if rows.is_empty() {
                            println!("No results");
                        }
                        for row in rows {
                            println!("{}", pretty(&row)?);
                        }
                    }
                    _ if trimmed.starts_with("traverse ") => {
                        let value = port::traverse(
                            trimmed[9..].trim().to_string(),
                            "both".to_string(),
                            None,
                            3,
                        )?;
                        println!("{}", pretty(&value)?);
                    }
                    _ if trimmed.starts_with("callers ") => {
                        let rows = port::callers(trimmed[8..].trim().to_string())?;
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
                    match port::update_file(rel.clone(), None, None) {
                        Ok(report) => {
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
            println!("{}", pretty(&value)?);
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
        "rebuild-store" => {
            let repo = external_flag("--repo").unwrap_or_else(|| ".".to_string());
            let store = external_flag("--store");
            let branches = external_flag("--branches").map(|value| {
                value
                    .split(',')
                    .map(|part| part.trim().to_string())
                    .collect::<Vec<String>>()
            });
            let parent_ref = external_flag("--parent-ref").unwrap_or_else(|| "main".to_string());
            let export = external_flag("--export");
            let on_conflict = external_flag("--on-conflict").unwrap_or_else(|| "error".to_string());
            let embed = tail.iter().any(|value| value == "--embed");
            let format = external_format(tail)?;
            let result = port::rebuild_op(
                repo,
                store,
                branches,
                parent_ref,
                export,
                on_conflict,
                embed,
            )?;
            if format == "json" {
                println!("{}", pretty(&result)?);
            } else {
                println!("{}", port::rebuild(result)?);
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
        "git" => match tail.first().map(String::as_str) {
            Some("blame") => {
                let file = tail.get(1).ok_or_else(|| "missing file".to_string())?;
                let repo = external_flag("--repo").unwrap_or_else(|| ".".to_string());
                let rows = core_indexer::api::git_blame(&repo, file)
                    .map_err(|e| format!("Could not check the worktree: {e}"))?;
                let array = rows.as_array().cloned().unwrap_or_default();
                if array.is_empty() {
                    println!("No blame data (git feature may be disabled)");
                } else {
                    println!("Blame: {file}");
                    println!("  Line  Author  Commit");
                    for row in array {
                        let line = row.get("line").and_then(Value::as_u64).unwrap_or(0);
                        let author = row.get("author").and_then(Value::as_str).unwrap_or("");
                        let commit = row.get("commit").and_then(Value::as_str).unwrap_or("");
                        println!("  {line:>4}  {author}  {}", &commit[..commit.len().min(8)]);
                    }
                }
            }
            Some("is-clean") => {
                let repo = tail.get(1).cloned().unwrap_or_else(|| ".".to_string());
                let clean = core_indexer::api::git_worktree_clean(&repo)
                    .map_err(|e| format!("Could not check the worktree: {e}"))?;
                if clean {
                    println!("Worktree clean");
                } else {
                    println!("Worktree has uncommitted changes");
                }
            }
            Some("diff") => {
                let repo = tail.get(1).cloned().unwrap_or_else(|| ".".to_string());
                let old = external_flag("--old");
                let new = external_flag("--new");
                let files =
                    core_indexer::api::git_changed_files(&repo, old.as_deref(), new.as_deref())
                        .map_err(|e| format!("Could not diff revisions: {e}"))?;
                if files.is_empty() {
                    println!("No changed files (or git feature disabled)");
                } else {
                    println!("{} changed files:", files.len());
                    for file in files {
                        println!("  {file}");
                    }
                }
            }
            _ => return Err("usage: git blame|is-clean|diff".to_string()),
        },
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
            let rows = port::get_smells(
                external_flag("--entity-id"),
                external_flag("--rule-id"),
                external_flag("--strictness").unwrap_or_else(|| "normal".to_string()),
            )?;
            let entity_id = external_flag("--entity-id");
            let rule_id = external_flag("--rule-id");
            let format = external_format(tail)?;
            emit_result(&Value::Array(rows.clone()), &format, |_| {
                crate::render_data::get_smells(&rows, entity_id.as_deref(), rule_id.as_deref())
            })?;
        }
        "find-clones" => {
            ensure_loaded(project)?;
            let rows = port::find_clones(
                external_flag("--min-lines")
                    .and_then(|value| value.parse::<i64>().ok())
                    .unwrap_or(10),
                external_flag("--min-similarity")
                    .and_then(|value| value.parse::<f64>().ok())
                    .unwrap_or(0.8),
                external_flag("--max-groups")
                    .and_then(|value| value.parse::<i64>().ok())
                    .unwrap_or(100),
            )?;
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
            let rows = port::find_scaffolding(
                tail.iter().any(|value| value == "--include-secrets"),
                external_flag("--max-findings")
                    .and_then(|value| value.parse::<i64>().ok())
                    .unwrap_or(100),
            )?;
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
        "store-repair" => {
            let db = external_flag("--db").map(PathBuf::from).unwrap_or_else(|| {
                find_root(project)
                    .join(".coderadar")
                    .join("store")
                    .join("coderadar.db")
            });
            let shown = db.to_string_lossy().into_owned();
            let result = if !db.exists() {
                json!({ "missing": shown.clone() })
            } else if tail.iter().any(|value| value == "--delete") {
                fs::remove_file(&db)
                    .map_err(|error| format!("failed to delete {shown}: {error}"))?;
                json!({ "deleted": shown.clone() })
            } else {
                core_indexer::api::store_repair(&shown)?
            };
            let text = port::store_repair(shown, result)?;
            let format = external_format(tail)?;
            if format == "json" {
                println!("{}", text);
            } else {
                println!("{text}");
            }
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
            let value = notes::comments_on(target)?;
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
            let value = notes::annotation_history(id)?;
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
            let value = notes::comment_history(id)?;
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
            let value = port::module_children(id.clone())?;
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
            let value = port::resolve(name.clone(), limit)?;
            let format = external_format(tail)?;
            emit_result(&value, &format, |value| {
                crate::render_data::resolve(value, "`coderadar_search`")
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
            let result = port::diagnose(unresolved, low_confidence)?;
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
            let result = port::reindex_op(&root)?;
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
            let repo = tail
                .first()
                .ok_or_else(|| "missing repository path".to_string())?
                .clone();
            let store = tail
                .get(1)
                .ok_or_else(|| "missing destination store path".to_string())?
                .clone();
            let flag = |name: &str| -> Option<String> {
                tail.iter()
                    .position(|v| v == name)
                    .and_then(|i| tail.get(i + 1))
                    .cloned()
            };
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
    let mut dir = start.to_path_buf();
    loop {
        if dir.join(".coderadar").is_dir() || dir.join(".coderadar.toml").is_file() {
            return dir;
        }
        if !dir.pop() {
            return start.to_path_buf();
        }
    }
}

fn root(cli: &Cli) -> PathBuf {
    let start = cli
        .project
        .clone()
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_default());
    find_root(&start)
}

fn ensure_loaded(root: &Path) -> Result<(), String> {
    if state::projection().is_none() {
        state::load(root)?;
    }
    Ok(())
}

/// Print one result as text or as pretty JSON.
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

pub(crate) fn status_value(root: &Path) -> Value {
    let config = root.join(".coderadar.toml");
    let store = state::default_store_path(root);
    let store_dir = root.join(".coderadar").join("store");
    let loaded = state::projection();
    let (stats, store_fresh) = match &loaded {
        Some(snap) => {
            let fresh = std::fs::metadata(&store).ok().map(|_| true);
            (Some(core_indexer::api::stats_full(snap)), fresh)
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
    serde_json::json!({
        "root": root.to_string_lossy(),
        "config": if config.is_file() { json!(config.to_string_lossy()) } else { Value::Null },
        "store": if store_dir.exists() { json!(store_dir.to_string_lossy()) } else { Value::Null },
        "loaded": loaded.is_some(),
        "store_fresh": store_fresh,
        "age_seconds": age_seconds,
        "stats": stats,
    })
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
                let _ = std::fs::create_dir_all(root.join(".coderadar").join("store"));
                if force && config_file.exists() {
                    let backup = root.join(".coderadar.toml.bak");
                    if let Ok(text) = std::fs::read_to_string(&config_file) {
                        let _ = std::fs::write(&backup, text);
                    }
                    println!("  Backed up existing config to {}", backup.display());
                }
                if force {
                    let store_db = root.join(".coderadar").join("store").join("coderadar.db");
                    if store_db.exists() {
                        let _ = std::fs::remove_file(&store_db);
                        println!(
                            "  Removed existing store {} (fresh ledger)",
                            store_db.display()
                        );
                    }
                }
                let stamp = core_indexer::storage::now_iso8601();
                let repo_id = core_indexer::okf::canonical::canonical_root_id(
                    &std::fs::canonicalize(root)
                        .unwrap_or_else(|_| std::env::current_dir().unwrap_or_default().join(root)),
                );
                let repo_id_toml = repo_id.replace('\\', "\\\\").replace('"', "\\\"");
                let config_content = format!(
                    "# CodeRadar project configuration\n# Generated by `coderadar init` on {stamp}\n#\n# `coderadar reindex` prints a line naming any key it could not use, so a\n# stale or misspelled setting here will say so rather than sit silent.\n\n[project]\n# Narrow the walk to these subdirectories; omitted, the whole root is walked.\n# roots = [\"src/\", \"tests/\"]\nexclude = [\"**/__pycache__/**\", \"**/.venv/**\", \"**/node_modules/**\"]\n\n[database]\npath = \".coderadar/store/coderadar.db\"\n\n[embedding]\n# Index-time and query-time must name the same model: a dimension mismatch\n# produces confident nonsense rather than an error.\nmodel = \"BAAI/bge-small-en-v1.5\"\ndimension = 384\nbatch_size = 32\n\n[watch]\ndebounce_ms = 100\nmax_file_size_bytes = 1048576\n\n[mutation]\nenabled = true\ndefault_dry_run = true\nallow = [\"src/\", \"lib/\", \"tests/\", \"scripts/\"]\ndeny = [\".git/\", \".coderadar/\", \"/migrations/\", \"/*.lock\", \"/generated/\"]\n\n[resolution]\nmin_confidence = 0.3\n\n[resolution.import_graph]\nmax_import_depth = 3\ninclude_same_package = true\n\n[okfgraph]\n# Phase 1 OKFgraph 0.19.0 bridge. Start the single-writer owner with\n# `okf --db-path okfgraph.db serve`, then set enabled = true.\nenabled = false\nrepo_id = \"{repo_id_toml}\"\ndb_path = \"okfgraph.db\"\n# url = \"http://127.0.0.1:8765\"\n# token_file = \"okfgraph.db.serve.token\"\n# allow_macrame_fallback = false\n\n[okfgraph.embedding]\n# CodeRadar-owned pins for its own OKFgraph database (not OKFgraph defaults).\nmodel = \"google/embeddinggemma-2\"\ndimension = 512\nprecision = \"int8\"\ndevice = \"cpu\"\npreprocess_version = 2\nstore = \"okfgraph\"\n"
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
                println!(
                    "  Store:     {}",
                    root.join(".coderadar").join("store").display()
                );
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
            let value = status_value(&project);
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
            let rows = port::search(query.clone(), kind.clone(), top_k)?;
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
            let entity = port::node(id, neighbors)?;
            emit_result(&entity, &cli.format, crate::render_data::node)?;
        }
        Command::Callers { id } => {
            ensure_loaded(&project)?;
            let rows = port::callers(id.clone())?;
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
            let rows = port::callees(id.clone())?;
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
            let result = port::affected(id.clone(), max_depth)?;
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
            let result = match port::explore(
                query_text.clone(),
                symbol_list.clone(),
                direction,
                max_files,
            ) {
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
            let result = port::traverse(
                id,
                direction,
                if edge_kinds.is_empty() {
                    None
                } else {
                    Some(edge_kinds)
                },
                max_depth,
            )?;
            emit_result(&result, &cli.format, crate::render_data::traverse)?;
        }
        Command::Query { text, format } => {
            ensure_loaded(&project)?;
            let rows = port::query(text.clone())?;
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
            let rows = port::dead_code(min_confidence, include_test_reachable, max_findings)?;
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
            let rows = port::get_smells(entity_id.clone(), rule_id.clone(), strictness)?;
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
            let rows = port::find_clones(min_lines, min_similarity, max_groups)?;
            emit_result(&Value::Array(rows.clone()), &format, |_| {
                crate::render_data::find_clones(&rows, min_lines, min_similarity)
            })?;
        }
        Command::Scaffolding {
            include_secrets,
            max_findings,
            format,
        } => {
            ensure_loaded(&project)?;
            let rows = port::find_scaffolding(include_secrets, max_findings)?;
            emit_result(&Value::Array(rows.clone()), &format, |_| {
                crate::render_data::find_scaffolding(&rows, include_secrets)
            })?;
        }
        Command::BlobGet { digest } => {
            let value = port::blob_get(digest)?.unwrap_or(Value::Null);
            emit(&value, &cli.format, render::blob)?;
        }
        Command::Archive { cutoff } => {
            let value = port::archive(cutoff)?;
            emit(&value, &cli.format, render::json_text)?;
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
            let result = port::as_of(
                timestamp_text.clone(),
                query.unwrap_or_default(),
                if symbols.is_empty() {
                    None
                } else {
                    Some(symbols)
                },
                branch,
                strict,
                at,
                valid,
                None,
            )?;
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
        Command::VerifyHistory {
            from_ts,
            to_ts,
            generations,
            all,
            branch,
            offenders,
            max_generations,
        } => {
            ensure_loaded(&project)?;
            let result = port::verify_history(
                from_ts,
                to_ts,
                generations,
                all,
                branch,
                offenders,
                max_generations,
                None,
            )?;
            emit_result(&result, &cli.format, |value| {
                crate::render_data::verify_history(value, offenders)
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
            let result = port::changes_between(t1, t2, scope, branch, valid, None)?;
            emit(&result, &cli.format, render::json_text)?;
        }
        Command::Branches => {
            ensure_loaded(&project)?;
            let rows = port::branches(None)?;
            emit(&Value::Array(rows.clone()), &cli.format, |_| {
                render::rows(&rows)
            })?;
        }
        Command::IngestStatus { store_path } => {
            ensure_loaded(&project)?;
            let result = port::ingest_status(store_path.map(|p| p.to_string_lossy().to_string()))?;
            emit(&result, &cli.format, render::json_text)?;
        }
        Command::IngestHistory {
            repo,
            repo_pos,
            branch,
            from_sha,
            to_sha,
            dry_run,
            lineage,
            parent_ref,
            store,
        } => {
            ensure_loaded(&project)?;
            let repo = repo
                .or(repo_pos)
                .ok_or_else(|| "missing --repo".to_string())?;
            let result = port::ingest_history(
                repo.to_string_lossy().to_string(),
                branch,
                from_sha,
                dry_run,
                lineage,
                parent_ref,
                to_sha,
                store.map(|p| p.to_string_lossy().to_string()),
            )?;
            emit(&result, &cli.format, render::json_text)?;
        }
        Command::ReingestMergedCommits {
            repo,
            branch,
            dry_run,
            store,
        } => {
            ensure_loaded(&project)?;
            let result = port::reingest_merged_commits(
                repo.to_string_lossy().to_string(),
                branch,
                dry_run,
                store.map(|p| p.to_string_lossy().to_string()),
            )?;
            emit(&result, &cli.format, render::json_text)?;
        }
        Command::BackfillCommitIndex { branch, store_path } => {
            ensure_loaded(&project)?;
            let result = port::backfill_commit_index(
                branch,
                store_path.map(|p| p.to_string_lossy().to_string()),
            )?;
            emit(&result, &cli.format, render::json_text)?;
        }
        Command::BackfillCommitMessages { repo, store_path } => {
            ensure_loaded(&project)?;
            let result = port::backfill_commit_messages(
                repo.to_string_lossy().to_string(),
                store_path.map(|p| p.to_string_lossy().to_string()),
            )?;
            emit(&result, &cli.format, render::json_text)?;
        }
        Command::ComputeEmbeddings {
            model,
            batch_size,
            recompute,
        } => {
            ensure_loaded(&project)?;
            let result = port::compute_embeddings_op(model, batch_size, recompute)?;
            emit(&result, &cli.format, render::json_text)?;
        }
        Command::SearchSimilar { query, top_k } => {
            ensure_loaded(&project)?;
            let result = port::search_similar_op(Value::String(query), top_k)?;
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
            let result = port::search_hybrid_op(Value::String(text), top_k, query)?;
            emit(&result, &cli.format, render::json_text)?;
        }
        Command::ReplaceBody {
            id,
            body,
            expected_hash,
            apply,
        } => {
            ensure_loaded(&project)?;
            let result = port::replace_body(id, body, expected_hash, !apply, None)?;
            finish_edit(&result, &cli.format)?;
        }
        Command::UpdateSignature {
            id,
            signature,
            inject_defaults,
            apply,
        } => {
            ensure_loaded(&project)?;
            let result = port::update_signature(id, signature, inject_defaults, !apply, None)?;
            finish_edit(&result, &cli.format)?;
        }
        Command::Rename {
            id,
            new_name,
            apply,
        } => {
            ensure_loaded(&project)?;
            let result = port::rename(id, new_name, !apply, None)?;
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
            let result = port::create_entity(
                file.to_string_lossy().to_string(),
                language,
                kind,
                name,
                body,
                if decorator.is_empty() {
                    None
                } else {
                    Some(decorator)
                },
                anchor,
                signature,
                !apply,
                None,
            )?;
            finish_edit(&result, &cli.format)?;
        }
        Command::UpdateFile { file, content } => {
            ensure_loaded(&project)?;
            let content = match content {
                Some(text) if text == "-" => Some(read_stdin()?),
                other => other,
            };
            let from_content = content.is_some();
            let result = port::update_file(file.to_string_lossy().to_string(), content, None)?;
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
            let result = notes::annotations_on(&target)?;
            emit_result(&result, &cli.format, |value| {
                port::annotation_versions(value.clone())
            })?;
        }
        Command::CommentsOn { target } => {
            ensure_loaded(&project)?;
            let result = notes::comments_on(&target)?;
            emit_result(&result, &cli.format, |value| {
                port::annotation_versions(value.clone())
            })?;
        }
        Command::OpenItems { scope, scope_pos } => {
            ensure_loaded(&project)?;
            let result = notes::open_items(scope.or(scope_pos).as_deref())?;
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
        Command::Mcp { action } => match action {
            McpCommand::Serve { path } => {
                let project = path.unwrap_or(project);
                ensure_loaded(&project)?;
                crate::mcp::serve()?;
            }
        },
    }
    Ok(())
}

fn pretty(value: &Value) -> Result<String, String> {
    serde_json::to_string_pretty(value).map_err(|e| e.to_string())
}

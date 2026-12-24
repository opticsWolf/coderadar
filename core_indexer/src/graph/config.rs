use serde::{Deserialize, Serialize};

// ── Graph Config (§15) ──────────────────────────────────────────────────────

#[derive(Clone, Debug, Default)]
pub struct GraphConfig {
    pub project: ProjectConfig,
    pub database: DatabaseConfig,
    pub resolution: ResolutionConfig,
    pub import_graph: ImportGraphConfig,
    pub signature: SignatureConfig,
    pub mutation: MutationConfig,
    pub query: QueryConfig,
    /// `[embedding]` is read by the Rust binary's embedding/search path.
    pub embedding: EmbeddingConfig,
    /// `[watch]` is read by the Rust CLI watcher.
    pub watch: WatchConfig,
    /// `[git]` write-safety policy. Read-only by default.
    pub git: GitConfig,
    /// `[retention]` supplies the default archive cutoff.
    pub retention: RetentionConfig,
    /// Stage 4 strangler flag: refine smell metrics with CFG math when the
    /// body parses. Default OFF until validated (Milestone C); the AST
    /// numbers remain the fallback.
    pub analysis: AnalysisConfig,
    /// `[okfgraph]` — the OKFgraph 0.19.0 single-writer bridge (Phase 1).
    /// Disabled by default so existing Macrame-backed projects keep their
    /// Phase 0 behaviour until the migration gate is switched on.
    pub okfgraph: OkfgraphConfig,
    /// `[pr]` — pre-PR policy gate configuration (`[pr.check]`).
    pub pr: PrConfig,
    /// `[github]` — filing issues and pull requests through `gh`.
    pub github: GithubConfig,
}

/// What `analyze` walks.
#[derive(Clone, Debug, Default)]
pub struct ProjectConfig {
    /// Subdirectories to index, relative to the project root. Empty (the
    /// default) walks the whole root, which is what every caller got before
    /// the config was wired and what a project without `[project] roots`
    /// keeps getting.
    pub roots: Vec<String>,
    /// Glob patterns to skip, on top of the `.gitignore` rules `ignore`
    /// already applies.
    pub exclude: Vec<String>,
}

/// Built-in secret patterns for `[database] blob_exclude` (§1.9, DR-30).
///
/// Belt over the trust-boundary argument: the store lives beside the
/// sources, but backups and copies travel — secret-bearing files get graph
/// coverage WITHOUT a blob. Gitignore syntax, matched against the
/// canonical root-relative id form. User patterns MERGE over these (union,
/// not replace: setting `blob_exclude` must never silently drop the secret
/// defaults); full off is `store_source_blobs = false`.
pub const SECRET_BLOB_EXCLUDE_DEFAULTS: &[&str] = &[
    ".env",
    ".env.*",
    "*.env",
    "*.pem",
    "*.key",
    "*.pfx",
    "*.p12",
    "*.jks",
    "*.kdbx",
    "*secret*",
    "*credential*",
    "*.token",
    "id_rsa*",
    "id_dsa*",
];

/// Legacy database settings (kept accepted; runtime state is the
/// disposable `.coderadar/cache/graph.bin`).
#[derive(Clone, Debug)]
pub struct DatabaseConfig {
    /// Relative to the project root, or absolute. The default is the path
    /// `analyze` hardcoded before this was configurable.
    pub path: String,
    /// §1.9 (DR-30: default-on-with-notice). File bytes are content-addressed
    /// into the blob store on every analyze/update_file write-through, with
    /// the digest at `extra.coderadar.source_blob` on the file's module
    /// concept. `false` is the kill-switch: graph coverage continues, no
    /// bytes are stored. True by default — also on paths that never push
    /// config (bare `analyze`), which is what default-on means.
    pub store_source_blobs: bool,
    /// Extra gitignore patterns (besides the secret defaults above) whose
    /// files get graph coverage WITHOUT a blob. Merged (union) with the
    /// defaults at `set_config`, never replacing them.
    pub blob_exclude: Vec<String>,
}
impl Default for DatabaseConfig {
    fn default() -> Self {
        Self {
            path: ".coderadar/cache/graph.bin".to_string(),
            store_source_blobs: true,
            blob_exclude: SECRET_BLOB_EXCLUDE_DEFAULTS
                .iter()
                .map(|s| s.to_string())
                .collect(),
        }
    }
}

#[derive(Clone, Debug)]
pub struct ResolutionConfig {
    pub min_confidence: f32,
    /// Carried so a Rust-side LSP pool can read it if that front door opens.
    pub lsp: LSPConfig,
}
impl Default for ResolutionConfig {
    fn default() -> Self {
        Self {
            min_confidence: 0.3,
            lsp: LSPConfig::default(),
        }
    }
}

/// `[resolution.lsp]`. Read by the pure-Rust LSP client and the low-confidence
/// edge-override seam.
#[derive(Clone, Debug, PartialEq)]
pub struct LSPConfig {
    pub enabled: bool,
    pub result_ttl_s: u64,
    pub idle_timeout_s: u64,
    pub timeout_ms: u64,
    pub override_threshold: f32,
    pub servers: std::collections::BTreeMap<String, String>,
    /// Declarative user plugins, already overlaid from `lsp.d/*.toml` and
    /// `[resolution.lsp.plugins.<id>]`.
    pub plugins: std::collections::BTreeMap<String, LspPluginConfig>,
}

/// One declarative LSP plugin definition / overlay.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LspPluginConfig {
    pub command: Option<String>,
    pub extensions: Option<Vec<String>>,
    pub language_id: Option<String>,
    pub language_ids: std::collections::BTreeMap<String, String>,
    pub aliases: Option<Vec<String>>,
    pub root_markers: Option<Vec<String>>,
    pub initialization_options: Option<serde_json::Value>,
    pub settings: Option<serde_json::Value>,
    /// Optional install guidance: one string or an OS-keyed table
    /// (`windows`, `macos`, `linux`, `default`).
    pub install_hint: Option<LspInstallHint>,
    /// Optional per-plugin request timeout; also scales the warming budget.
    pub timeout_ms: Option<u64>,
    pub enabled: Option<bool>,
    /// Internal origin marker (`lsp.d/foo.toml`); never serialized back.
    #[serde(rename = "__origin", skip_serializing)]
    pub origin: Option<String>,
}

/// `install_hint` accepts either a single command string or OS-keyed entries.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum LspInstallHint {
    Text(String),
    Os(LspInstallHintMap),
}

/// OS-keyed install hints. `default` applies when the current OS has no entry.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LspInstallHintMap {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub windows: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub macos: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub linux: Option<String>,
    #[serde(rename = "default", skip_serializing_if = "Option::is_none")]
    pub default_hint: Option<String>,
}
impl Default for LSPConfig {
    fn default() -> Self {
        let mut servers = std::collections::BTreeMap::new();
        servers.insert("python".into(), "pyright-langserver --stdio".into());
        servers.insert(
            "typescript".into(),
            "typescript-language-server --stdio".into(),
        );
        servers.insert("rust".into(), "rust-analyzer".into());
        servers.insert("go".into(), "gopls".into());
        servers.insert("c".into(), "clangd".into());
        servers.insert("cpp".into(), "clangd".into());
        Self {
            enabled: false,
            result_ttl_s: 300,
            idle_timeout_s: 600,
            timeout_ms: 5000,
            override_threshold: 0.90,
            servers,
            plugins: std::collections::BTreeMap::new(),
        }
    }
}

#[derive(Clone, Debug)]
pub struct ImportGraphConfig {
    pub max_import_depth: usize,
    pub include_same_package: bool,
    pub max_wildcard_hops: u8,
}
impl Default for ImportGraphConfig {
    fn default() -> Self {
        Self {
            max_import_depth: 3,
            include_same_package: true,
            max_wildcard_hops: 3,
        }
    }
}

#[derive(Clone, Debug)]
pub struct SignatureConfig {
    pub min_score: f32,
    pub name_weight: f32,
    pub arity_weight: f32,
    pub proximity_weight: f32,
    /// Pattern from CodeGraph's name-matcher.ts: when a name is defined more
    /// than this many times, fuzzy resolution strategies decline to prevent
    /// near-certain-wrong edges and O(K²) blowup (vendored themes, SDK copies).
    /// Precise strategies (qualified-name, import-based) still run unaffected.
    pub ambiguous_name_ceiling: usize,
}
impl Default for SignatureConfig {
    fn default() -> Self {
        Self {
            min_score: 0.5,
            name_weight: 0.4,
            arity_weight: 0.3,
            proximity_weight: 0.3,
            ambiguous_name_ceiling: 500,
        }
    }
}

#[derive(Clone, Debug)]
pub struct MutationConfig {
    pub enabled: bool,
    pub default_dry_run: bool,
    pub max_files_per_plan: usize,
    pub max_edits_per_plan: usize,
    pub max_body_tokens: usize,
    pub backup_retention_hours: u64,
    pub post_verify: bool,
    pub max_repair_attempts: u32,
    pub require_clean_git: bool,
    pub allow: Vec<String>,
    pub deny: Vec<String>,
}
impl Default for MutationConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            default_dry_run: true,
            max_files_per_plan: 100,
            max_edits_per_plan: 500,
            max_body_tokens: 4000,
            backup_retention_hours: 24,
            post_verify: true,
            max_repair_attempts: 3,
            require_clean_git: false,
            // An empty allow list means "anywhere inside the project root".
            // A populated one is a strict whitelist, so the default must not
            // be one: `.coderadar.toml` is now read, and a shipped whitelist
            // would become the effective policy for every project that does
            // not set its own, refusing writes to any layout unlike
            // src/lib/tests.
            allow: vec![],
            // `.harness/` and `.codegraph/` were earlier names for the store
            // directory and are gone; `.coderadar/` is the one in use.
            deny: vec![
                ".git/".into(),
                ".coderadar/".into(),
                "/migrations/".into(),
                "/*.lock".into(),
                "/generated/".into(),
            ],
        }
    }
}

#[derive(Clone, Debug)]
pub struct QueryConfig {
    pub max_depth: usize,
    pub default_top_k: usize,
    pub cache_ttl_seconds: u64,
    pub cache_max_size: usize,
    pub use_rust_graph_for_traversal: bool,
}
impl Default for QueryConfig {
    fn default() -> Self {
        Self {
            max_depth: 5,
            default_top_k: 10,
            cache_ttl_seconds: 300,
            cache_max_size: 256,
            use_rust_graph_for_traversal: true,
        }
    }
}

/// `[embedding]` — one model, dimension, explicit precision/device and store
/// backend per project. Defaults are CodeRadar's own OKFgraph embedding pins
/// (Gemma-2 INT8 512d); legacy BGE/384 configs are refused at embed time
/// unless the caller explicitly supplies vectors.
#[derive(Clone, Debug)]
pub struct EmbeddingConfig {
    pub model: String,
    pub dimension: usize,
    pub max_body_tokens: usize,
    pub batch_size: usize,
    pub precision: String,
    pub device: String,
    /// `"okfgraph"` (default) writes code vectors through OKFgraph;
    /// `"local"` uses the disposable `.coderadar/cache/vectors.bin`.
    pub store: String,
    /// Optional OpenAI-compatible HTTP embedding endpoint (`/v1/embeddings`).
    /// When set, vectors are requested from this host instead of loading the
    /// in-process ONNX model (so `embed` can be off).
    pub endpoint_url: Option<String>,
    /// Optional environment variable holding a bearer token for `endpoint_url`.
    pub api_key_env: Option<String>,
    /// Timeout in milliseconds for one HTTP embedding request.
    pub timeout_ms: u64,
}
impl Default for EmbeddingConfig {
    fn default() -> Self {
        Self {
            model: "google/embeddinggemma-2".into(),
            dimension: 512,
            max_body_tokens: 2000,
            batch_size: 32,
            precision: "int8".into(),
            device: "cpu".into(),
            store: "okfgraph".into(),
            endpoint_url: None,
            api_key_env: None,
            timeout_ms: 120_000,
        }
    }
}

/// `[watch]` — Rust CLI polling defaults.
#[derive(Clone, Debug)]
pub struct WatchConfig {
    pub debounce_ms: u64,
    pub max_file_size_bytes: u64,
}
impl Default for WatchConfig {
    fn default() -> Self {
        Self {
            debounce_ms: 100,
            max_file_size_bytes: 1_048_576,
        }
    }
}

/// `[git]` — pure-`gix` repository management policy.
///
/// `allow_write` is deliberately `false` by default so opening a project never
/// permits CodeRadar to mutate `.git`. Dry-run plans remain available while
/// writes are disabled; every actual write requires opting in here.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GitConfig {
    pub allow_write: bool,
}

/// `[github]` — filing issues and pull requests through the `gh` CLI.
///
/// `allow_create` is `false` by default, so nothing is posted until a project
/// opts in. Dry runs work either way.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GithubConfig {
    pub allow_create: bool,
    /// `owner/name` or `host/owner/name`. Empty means the Git remote.
    pub repo: String,
    /// Stop a `gh` call that takes longer than this. `0` never stops one.
    pub timeout_secs: u64,
}

impl Default for GithubConfig {
    fn default() -> Self {
        Self {
            allow_create: false,
            repo: String::new(),
            timeout_secs: 60,
        }
    }
}

/// `[pr]` — PR intelligence policy configuration.
#[derive(Clone, Debug, Default)]
pub struct PrConfig {
    pub check: PrCheckConfig,
}

/// `[pr.check]` — the pre-PR quality gate. Warn-only by default unless
/// `mode = "fail"` or the CLI runs with `--strict`.
#[derive(Clone, Debug)]
pub struct PrCheckConfig {
    /// Allow at most this many newly unresolved call edges before reporting.
    pub max_new_unresolved: usize,
    /// Permit public API removals / signature changes without findings.
    pub allow_public_breaks: bool,
    /// High blast-radius edits (score >= threshold) without any touched
    /// test-like path trigger a finding. `0` disables the rule.
    pub blast_radius_warn_threshold: f64,
    /// Report newly introduced cross-module dependency cycles.
    pub forbid_new_cycles: bool,
    /// `warn` (default) or `fail`: whether triggered findings are warnings
    /// or gate failures before `--strict`.
    pub mode: String,
}

impl Default for PrCheckConfig {
    fn default() -> Self {
        Self {
            max_new_unresolved: 0,
            allow_public_breaks: false,
            blast_radius_warn_threshold: 5.0,
            forbid_new_cycles: true,
            mode: "warn".to_string(),
        }
    }
}

impl PrConfig {
    pub fn validate(&self) -> Result<(), String> {
        match self.check.mode.as_str() {
            "warn" | "fail" => Ok(()),
            other => Err(format!(
                "config 'pr.check.mode': expected \"warn\" or \"fail\", got {other:?}"
            )),
        }
    }
}

/// `[retention]` — `None` means archive requires an explicit cutoff.
#[derive(Clone, Debug, Default)]
pub struct RetentionConfig {
    pub archive_after_days: Option<i64>,
}

/// Analysis-engine refinements (Stage 4).
#[derive(Clone, Debug, Default)]
pub struct AnalysisConfig {
    /// Refine cyclomatic complexity with CFG math and emit
    /// `intra-dead-statements` findings when bodies parse.
    pub use_cfg_metrics: bool,
}

/// `[okfgraph]` — bridge configuration for the OKFgraph 0.19.0 owner.
///
/// `enabled` gates annotation/comment access and provenance recording. A
/// `[okfgraph]` section supplied without an explicit `enabled` key activates
/// the bridge; an explicit `enabled = false` disables it. When the bridge is
/// disabled or the owner is unreachable, annotation operations return
/// `OKF_UNAVAILABLE` naming the remedy; the Phase 3 runtime has no local
/// annotation database to fall back to. `allow_macrame_fallback` and
/// `dual_read` are accepted as inert legacy fields for config compatibility.
#[derive(Clone, Debug)]
pub struct OkfgraphConfig {
    pub enabled: bool,
    /// Stable repository id scoped into every OKFgraph node key. Persisted by
    /// `coderadar init` as the canonical project root with forward slashes;
    /// when empty the runtime derives that same value.
    pub repo_id: String,
    /// Path to `okfgraph.db` (relative to the project root unless absolute).
    pub db_path: String,
    /// Optional explicit `okf serve` URL. When absent the OKFgraph blocking
    /// client discovers the live owner from the discovery file beside `db_path`.
    pub url: Option<String>,
    /// Optional bearer-token file for an explicit URL. When absent the client
    /// reads the discovery-adjacent token / `OKFGRAPH_TOKEN`.
    pub token_file: Option<String>,
    /// Inert legacy Phase 2 migration field (no local Macrame fallback exists).
    pub allow_macrame_fallback: bool,
    /// Inert legacy Phase 2 dual-read field (no local Macrame store exists).
    pub dual_read: bool,
    /// CodeRadar-owned embedding pins for its own OKFgraph database. These are
    /// explicit CodeRadar configuration values, never assumptions about
    /// OKFgraph's generic global defaults.
    pub embedding: OkfgraphEmbeddingConfig,
}

impl Default for OkfgraphConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            repo_id: String::new(),
            db_path: "okfgraph.db".to_string(),
            url: None,
            token_file: None,
            allow_macrame_fallback: false,
            dual_read: false,
            embedding: OkfgraphEmbeddingConfig::default(),
        }
    }
}

/// `[okfgraph.embedding]` — CodeRadar's explicit pins for its own database.
#[derive(Clone, Debug)]
pub struct OkfgraphEmbeddingConfig {
    pub model: String,
    pub dimension: usize,
    pub precision: String,
    pub device: String,
    pub preprocess_version: u32,
    pub store: String,
}

impl Default for OkfgraphEmbeddingConfig {
    fn default() -> Self {
        Self {
            model: "google/embeddinggemma-2".to_string(),
            dimension: 512,
            precision: "int8".to_string(),
            device: "cpu".to_string(),
            preprocess_version: 2,
            store: "okfgraph".to_string(),
        }
    }
}

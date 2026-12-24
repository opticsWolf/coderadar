//! Pure-Rust `.coderadar.toml` activation.
//!
//! Python's `config.activate_config` validates with pydantic and pushes the
//! resulting dict into `set_config`. The Rust binary has no Python layer, so
//! the engine owns the whole path: read the TOML, keep only schema-known keys,
//! validate types, build `GraphConfig`, and publish it as `ACTIVE_CONFIG`.
//!
//! `ffi_config::set_config` uses the same `apply_config` mapping, so the
//! Python and Rust front doors cannot drift (M-FFI-TRANSLATES).

use std::collections::{BTreeMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};

use serde::de::DeserializeOwned;
use serde_json::{json, Map, Value};

use crate::graph;
use crate::{active_config, ACTIVE_CONFIG};

/// Emit the legacy `[database] path` deprecation warning once per distinct
/// configured value in this process. Runtime state is always the disposable
/// `.coderadar/cache/graph.bin`; the configured path is never opened.
pub(crate) fn warn_deprecated_database_path(configured: &str) {
    if configured == ".coderadar/cache/graph.bin" {
        return;
    }
    static WARNED: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    let warned = WARNED.get_or_init(|| Mutex::new(HashSet::new()));
    if let Ok(mut seen) = warned.lock() {
        if !seen.insert(configured.to_string()) {
            return;
        }
    }
    eprintln!(
        "Warning: [database] path = {configured:?} is deprecated; \
         CodeRadar now maps runtime state to the disposable cache at \
         .coderadar/cache/graph.bin"
    );
}

/// The result of mapping one config object onto `GraphConfig`.
#[derive(Clone, Debug)]
pub struct ActivationReport {
    /// Dotted paths and the values that actually landed.
    pub applied: Vec<(String, Value)>,
    /// Dotted paths that map to nothing in the engine.
    pub ignored: Vec<String>,
    /// The configuration now in force.
    pub config: graph::GraphConfig,
}

fn section<'a>(
    parent: &'a Map<String, Value>,
    key: &str,
) -> Result<Option<&'a Map<String, Value>>, String> {
    match parent.get(key) {
        None => Ok(None),
        Some(Value::Object(map)) => Ok(Some(map)),
        Some(_) => Err(format!("config section '{key}' must be a table")),
    }
}

fn typed<T: DeserializeOwned>(
    section: &Map<String, Value>,
    key: &str,
    path: &str,
) -> Result<Option<T>, String> {
    match section.get(key) {
        None => Ok(None),
        Some(value) => serde_json::from_value(value.clone())
            .map(Some)
            .map_err(|error| format!("config '{path}': {error}")),
    }
}

/// Map a config object onto a `GraphConfig` without publishing it.
///
/// # Errors
/// Returns a dotted-path error when a section is not a table or a leaf has
/// the wrong type.
pub fn parse_config(value: &Value) -> Result<ActivationReport, String> {
    let root = match value {
        Value::Object(map) => map,
        _ => return Err("config must be a table".to_string()),
    };
    let mut config = graph::GraphConfig::default();
    let mut applied: Vec<(String, Value)> = Vec::new();
    let mut consumed: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();

    macro_rules! take {
        ($section:expr, $key:literal, $path:literal, $target:expr, $ty:ty) => {{
            if let Some(parsed) = typed::<$ty>($section, $key, $path)? {
                let out = serde_json::to_value(&parsed)
                    .map_err(|error| format!("config '{}': {}", $path, error))?;
                applied.push(($path.to_string(), out));
                $target = parsed;
            }
            consumed.insert($path.to_string());
        }};
    }

    if let Some(proj) = section(root, "project")? {
        take!(
            proj,
            "roots",
            "project.roots",
            config.project.roots,
            Vec<String>
        );
        take!(
            proj,
            "exclude",
            "project.exclude",
            config.project.exclude,
            Vec<String>
        );
    }

    if let Some(db) = section(root, "database")? {
        if let Some(configured) = typed::<String>(db, "path", "database.path")? {
            warn_deprecated_database_path(&configured);
            config.database.path = ".coderadar/cache/graph.bin".to_string();
            applied.push((
                "database.path".to_string(),
                Value::String(config.database.path.clone()),
            ));
        }
        consumed.insert("database.path".to_string());
        take!(
            db,
            "store_source_blobs",
            "database.store_source_blobs",
            config.database.store_source_blobs,
            bool
        );
        if let Some(extra) = typed::<Vec<String>>(db, "blob_exclude", "database.blob_exclude")? {
            let mut merged = config.database.blob_exclude.clone();
            for pattern in extra {
                if !merged.contains(&pattern) {
                    merged.push(pattern);
                }
            }
            merged.sort();
            applied.push((
                "database.blob_exclude".to_string(),
                serde_json::to_value(&merged)
                    .map_err(|error| format!("config 'database.blob_exclude': {error}"))?,
            ));
            config.database.blob_exclude = merged;
            consumed.insert("database.blob_exclude".to_string());
        }
    }

    if let Some(res) = section(root, "resolution")? {
        take!(
            res,
            "min_confidence",
            "resolution.min_confidence",
            config.resolution.min_confidence,
            f32
        );
        if let Some(ig) = section(res, "import_graph")? {
            take!(
                ig,
                "max_import_depth",
                "resolution.import_graph.max_import_depth",
                config.import_graph.max_import_depth,
                usize
            );
            take!(
                ig,
                "include_same_package",
                "resolution.import_graph.include_same_package",
                config.import_graph.include_same_package,
                bool
            );
            take!(
                ig,
                "max_wildcard_hops",
                "resolution.import_graph.max_wildcard_hops",
                config.import_graph.max_wildcard_hops,
                u8
            );
        }
        if let Some(sig) = section(res, "signature")? {
            take!(
                sig,
                "min_score",
                "resolution.signature.min_score",
                config.signature.min_score,
                f32
            );
            take!(
                sig,
                "name_weight",
                "resolution.signature.name_weight",
                config.signature.name_weight,
                f32
            );
            take!(
                sig,
                "arity_weight",
                "resolution.signature.arity_weight",
                config.signature.arity_weight,
                f32
            );
            take!(
                sig,
                "proximity_weight",
                "resolution.signature.proximity_weight",
                config.signature.proximity_weight,
                f32
            );
            take!(
                sig,
                "ambiguous_name_ceiling",
                "resolution.signature.ambiguous_name_ceiling",
                config.signature.ambiguous_name_ceiling,
                usize
            );
        }
        if let Some(lsp) = section(res, "lsp")? {
            take!(
                lsp,
                "enabled",
                "resolution.lsp.enabled",
                config.resolution.lsp.enabled,
                bool
            );
            take!(
                lsp,
                "result_ttl_s",
                "resolution.lsp.result_ttl_s",
                config.resolution.lsp.result_ttl_s,
                u64
            );
            take!(
                lsp,
                "idle_timeout_s",
                "resolution.lsp.idle_timeout_s",
                config.resolution.lsp.idle_timeout_s,
                u64
            );
            take!(
                lsp,
                "timeout_ms",
                "resolution.lsp.timeout_ms",
                config.resolution.lsp.timeout_ms,
                u64
            );
            take!(
                lsp,
                "override_threshold",
                "resolution.lsp.override_threshold",
                config.resolution.lsp.override_threshold,
                f32
            );
            take!(
                lsp,
                "servers",
                "resolution.lsp.servers",
                config.resolution.lsp.servers,
                BTreeMap<String, String>
            );
            take!(
                lsp,
                "plugins",
                "resolution.lsp.plugins",
                config.resolution.lsp.plugins,
                BTreeMap<String, graph::LspPluginConfig>
            );
            for plugin in config.resolution.lsp.plugins.values_mut() {
                if plugin.origin.is_none() {
                    plugin.origin = Some("inline".to_string());
                }
            }
        }
    }

    if let Some(embed) = section(root, "embedding")? {
        take!(
            embed,
            "model",
            "embedding.model",
            config.embedding.model,
            String
        );
        take!(
            embed,
            "dimension",
            "embedding.dimension",
            config.embedding.dimension,
            usize
        );
        take!(
            embed,
            "max_body_tokens",
            "embedding.max_body_tokens",
            config.embedding.max_body_tokens,
            usize
        );
        take!(
            embed,
            "batch_size",
            "embedding.batch_size",
            config.embedding.batch_size,
            usize
        );
        take!(
            embed,
            "precision",
            "embedding.precision",
            config.embedding.precision,
            String
        );
        take!(
            embed,
            "device",
            "embedding.device",
            config.embedding.device,
            String
        );
        take!(
            embed,
            "store",
            "embedding.store",
            config.embedding.store,
            String
        );
        take!(
            embed,
            "endpoint_url",
            "embedding.endpoint_url",
            config.embedding.endpoint_url,
            Option<String>
        );
        take!(
            embed,
            "api_key_env",
            "embedding.api_key_env",
            config.embedding.api_key_env,
            Option<String>
        );
        take!(
            embed,
            "timeout_ms",
            "embedding.timeout_ms",
            config.embedding.timeout_ms,
            u64
        );
    }

    if let Some(watch) = section(root, "watch")? {
        take!(
            watch,
            "debounce_ms",
            "watch.debounce_ms",
            config.watch.debounce_ms,
            u64
        );
        take!(
            watch,
            "max_file_size_bytes",
            "watch.max_file_size_bytes",
            config.watch.max_file_size_bytes,
            u64
        );
    }

    if let Some(git) = section(root, "git")? {
        take!(
            git,
            "allow_write",
            "git.allow_write",
            config.git.allow_write,
            bool
        );
    }

    // Like `[pr.check]`, absent from `config_json`: it does not change what is
    // indexed, so it must not change the cache fingerprint.
    if let Some(github) = section(root, "github")? {
        take!(
            github,
            "allow_create",
            "github.allow_create",
            config.github.allow_create,
            bool
        );
        take!(github, "repo", "github.repo", config.github.repo, String);
        take!(
            github,
            "timeout_secs",
            "github.timeout_secs",
            config.github.timeout_secs,
            u64
        );
    }

    if let Some(retention) = section(root, "retention")? {
        take!(
            retention,
            "archive_after_days",
            "retention.archive_after_days",
            config.retention.archive_after_days,
            Option<i64>
        );
    }

    if let Some(pr) = section(root, "pr")? {
        if let Some(check) = section(pr, "check")? {
            take!(
                check,
                "max_new_unresolved",
                "pr.check.max_new_unresolved",
                config.pr.check.max_new_unresolved,
                usize
            );
            take!(
                check,
                "allow_public_breaks",
                "pr.check.allow_public_breaks",
                config.pr.check.allow_public_breaks,
                bool
            );
            take!(
                check,
                "blast_radius_warn_threshold",
                "pr.check.blast_radius_warn_threshold",
                config.pr.check.blast_radius_warn_threshold,
                f64
            );
            take!(
                check,
                "forbid_new_cycles",
                "pr.check.forbid_new_cycles",
                config.pr.check.forbid_new_cycles,
                bool
            );
            take!(check, "mode", "pr.check.mode", config.pr.check.mode, String);
        }
        config.pr.validate()?;
    }

    if let Some(an) = section(root, "analysis")? {
        take!(
            an,
            "use_cfg_metrics",
            "analysis.use_cfg_metrics",
            config.analysis.use_cfg_metrics,
            bool
        );
    }

    if let Some(m) = section(root, "mutation")? {
        take!(
            m,
            "enabled",
            "mutation.enabled",
            config.mutation.enabled,
            bool
        );
        take!(
            m,
            "default_dry_run",
            "mutation.default_dry_run",
            config.mutation.default_dry_run,
            bool
        );
        take!(
            m,
            "max_files_per_plan",
            "mutation.max_files_per_plan",
            config.mutation.max_files_per_plan,
            usize
        );
        take!(
            m,
            "max_edits_per_plan",
            "mutation.max_edits_per_plan",
            config.mutation.max_edits_per_plan,
            usize
        );
        take!(
            m,
            "max_body_tokens",
            "mutation.max_body_tokens",
            config.mutation.max_body_tokens,
            usize
        );
        take!(
            m,
            "backup_retention_hours",
            "mutation.backup_retention_hours",
            config.mutation.backup_retention_hours,
            u64
        );
        take!(
            m,
            "post_verify",
            "mutation.post_verify",
            config.mutation.post_verify,
            bool
        );
        take!(
            m,
            "max_repair_attempts",
            "mutation.max_repair_attempts",
            config.mutation.max_repair_attempts,
            u32
        );
        take!(
            m,
            "require_clean_git",
            "mutation.require_clean_git",
            config.mutation.require_clean_git,
            bool
        );
        take!(
            m,
            "allow",
            "mutation.allow",
            config.mutation.allow,
            Vec<String>
        );
        take!(
            m,
            "deny",
            "mutation.deny",
            config.mutation.deny,
            Vec<String>
        );
    }

    if let Some(okf) = section(root, "okfgraph")? {
        // A supplied [okfgraph] section activates the bridge unless the
        // project explicitly opts out with `enabled = false`.
        if okf.get("enabled").is_none() {
            config.okfgraph.enabled = true;
            applied.push(("okfgraph.enabled".to_string(), json!(true)));
            consumed.insert("okfgraph.enabled".to_string());
        } else {
            take!(
                okf,
                "enabled",
                "okfgraph.enabled",
                config.okfgraph.enabled,
                bool
            );
        }
        take!(
            okf,
            "repo_id",
            "okfgraph.repo_id",
            config.okfgraph.repo_id,
            String
        );
        take!(
            okf,
            "db_path",
            "okfgraph.db_path",
            config.okfgraph.db_path,
            String
        );
        take!(
            okf,
            "url",
            "okfgraph.url",
            config.okfgraph.url,
            Option<String>
        );
        take!(
            okf,
            "token_file",
            "okfgraph.token_file",
            config.okfgraph.token_file,
            Option<String>
        );
        take!(
            okf,
            "allow_macrame_fallback",
            "okfgraph.allow_macrame_fallback",
            config.okfgraph.allow_macrame_fallback,
            bool
        );
        take!(
            okf,
            "dual_read",
            "okfgraph.dual_read",
            config.okfgraph.dual_read,
            bool
        );
        if let Some(emb) = section(okf, "embedding")? {
            take!(
                emb,
                "model",
                "okfgraph.embedding.model",
                config.okfgraph.embedding.model,
                String
            );
            take!(
                emb,
                "dimension",
                "okfgraph.embedding.dimension",
                config.okfgraph.embedding.dimension,
                usize
            );
            take!(
                emb,
                "precision",
                "okfgraph.embedding.precision",
                config.okfgraph.embedding.precision,
                String
            );
            take!(
                emb,
                "device",
                "okfgraph.embedding.device",
                config.okfgraph.embedding.device,
                String
            );
            take!(
                emb,
                "preprocess_version",
                "okfgraph.embedding.preprocess_version",
                config.okfgraph.embedding.preprocess_version,
                u32
            );
            take!(
                emb,
                "store",
                "okfgraph.embedding.store",
                config.okfgraph.embedding.store,
                String
            );
        }
    }

    if let Some(q) = section(root, "query")? {
        take!(
            q,
            "max_depth",
            "query.max_depth",
            config.query.max_depth,
            usize
        );
        take!(
            q,
            "default_top_k",
            "query.default_top_k",
            config.query.default_top_k,
            usize
        );
        take!(
            q,
            "cache_ttl_seconds",
            "query.cache_ttl_seconds",
            config.query.cache_ttl_seconds,
            u64
        );
        take!(
            q,
            "cache_max_size",
            "query.cache_max_size",
            config.query.cache_max_size,
            usize
        );
        take!(
            q,
            "use_rust_graph_for_traversal",
            "query.use_rust_graph_for_traversal",
            config.query.use_rust_graph_for_traversal,
            bool
        );
    }

    let mut leaves = Vec::new();
    leaf_paths(root, "", &mut leaves);
    let mut ignored: Vec<String> = leaves
        .into_iter()
        .filter(|path| !consumed.contains(path))
        .collect();
    ignored.sort();

    Ok(ActivationReport {
        applied,
        ignored,
        config,
    })
}

/// Apply a config object and publish it process-wide.
///
/// # Errors
/// Returns a dotted-path error when a section is not a table or a leaf has
/// the wrong type. A broken config never partially mutates `ACTIVE_CONFIG`.
pub fn apply_config(value: &Value) -> Result<ActivationReport, String> {
    let report = parse_config(value)?;
    *ACTIVE_CONFIG.write() = Arc::new(report.config.clone());
    Ok(report)
}

/// A fully loaded, normalized configuration plus its report and fingerprint.
///
/// Loading is pure: nothing is published to `ACTIVE_CONFIG`. Callers that own
/// an engine keep this value alongside the graph; legacy entry points publish
/// it through [`activate_file`] / [`apply_config`].
#[derive(Clone, Debug)]
pub struct LoadedConfig {
    /// The report mapped onto `GraphConfig`.
    pub report: ActivationReport,
    /// The JSON result the CLI/MCP/Python front ends expose.
    pub report_json: Value,
    /// The effective configuration in force for this load.
    pub config: Arc<graph::GraphConfig>,
    /// The normalized config JSON whose fingerprint identifies the cache.
    pub effective_json: Value,
    /// BLAKE3 fingerprint of [`effective_json`].
    pub fingerprint: [u8; 32],
    /// Whether the source file existed.
    pub present: bool,
    /// Config parse/type error reported in the result, when any.
    pub error: Option<String>,
    /// The file that was read, when the load came from one.
    pub source: Option<std::path::PathBuf>,
}

/// Normalized JSON for an explicitly supplied configuration.
pub fn json_for_config(config: &graph::GraphConfig) -> Value {
    config_json(config)
}

fn load_sidecar_plugins(root: &Path) -> (BTreeMap<String, Value>, Vec<String>) {
    let mut plugins = BTreeMap::new();
    let mut errors = Vec::new();
    let directory = root.join("lsp.d");
    let Ok(entries) = std::fs::read_dir(&directory) else {
        return (plugins, errors);
    };
    let mut files: Vec<std::path::PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.is_file()
                && path
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("toml"))
        })
        .collect();
    files.sort();
    for path in files {
        let Some(id) = path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .filter(|stem| !stem.is_empty())
            .map(str::to_string)
        else {
            errors.push(format!("{}: missing plugin id", path.display()));
            continue;
        };
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) => {
                errors.push(format!("{}: {error}", path.display()));
                continue;
            }
        };
        let document = match toml::from_str::<toml::Value>(&text) {
            Ok(document) => document,
            Err(error) => {
                errors.push(format!("{}: {error}", path.display()));
                continue;
            }
        };
        let value = match serde_json::to_value(document) {
            Ok(Value::Object(fields)) => {
                Value::Object(filter_by_schema(&fields, LSP_PLUGIN_SCHEMA))
            }
            Ok(_) => {
                errors.push(format!("{}: plugin must be a table", path.display()));
                continue;
            }
            Err(error) => {
                errors.push(format!("{}: {error}", path.display()));
                continue;
            }
        };
        let mut value = value;
        if let Some(fields) = value.as_object_mut() {
            fields.insert(
                "__origin".to_string(),
                Value::String(format!(
                    "lsp.d/{}",
                    path.file_name()
                        .and_then(|name| name.to_str())
                        .unwrap_or("plugin.toml")
                )),
            );
        }
        plugins.insert(id, value);
    }
    (plugins, errors)
}

fn merge_sidecar_plugins(raw: &mut Value, sidecars: BTreeMap<String, Value>) {
    if sidecars.is_empty() {
        return;
    }
    let Some(root) = raw.as_object_mut() else {
        return;
    };
    let resolution = root
        .entry("resolution".to_string())
        .or_insert_with(|| json!({}));
    let Some(resolution) = resolution.as_object_mut() else {
        return;
    };
    let lsp = resolution
        .entry("lsp".to_string())
        .or_insert_with(|| json!({}));
    let Some(lsp) = lsp.as_object_mut() else {
        return;
    };
    let plugins = lsp
        .entry("plugins".to_string())
        .or_insert_with(|| json!({}));
    let Some(plugins) = plugins.as_object_mut() else {
        return;
    };
    for (id, sidecar) in sidecars {
        let mut merged = sidecar.as_object().cloned().unwrap_or_default();
        if let Some(inline) = plugins.get(&id).and_then(Value::as_object) {
            for (key, value) in inline {
                merged.insert(key.clone(), value.clone());
            }
            merged.insert("__origin".to_string(), Value::String("inline".to_string()));
        }
        plugins.insert(id, Value::Object(merged));
    }
}

/// Read and normalize one explicit TOML config file without publishing it.
///
/// A missing file applies defaults. A broken file applies defaults and
/// records `error` instead of failing; a usable file with a type error keeps
/// its diagnostic in `error` and falls back to defaults, matching
/// [`activate_file`].
///
/// # Errors
/// Only I/O/serialization errors that prevent producing a report.
pub fn load_file_config(path: &Path) -> Result<LoadedConfig, String> {
    let mut config_present = false;
    let mut config_error: Option<String> = None;
    let mut raw = if !path.exists() {
        json!({})
    } else {
        config_present = true;
        match std::fs::read_to_string(path) {
            Ok(text) => match toml::from_str::<toml::Value>(&text) {
                Ok(doc) => serde_json::to_value(doc)
                    .map_err(|error| format!("config '{}': {error}", path.display()))?,
                Err(error) => {
                    config_error = Some(format!("{}: {error}", path.display()));
                    json!({})
                }
            },
            Err(error) => {
                config_error = Some(format!("{}: {error}", path.display()));
                json!({})
            }
        }
    };
    let sidecar_root = path.parent().unwrap_or_else(|| Path::new("."));
    let (sidecars, sidecar_errors) = load_sidecar_plugins(sidecar_root);
    if !sidecars.is_empty() {
        config_present = true;
        merge_sidecar_plugins(&mut raw, sidecars);
    }
    if !sidecar_errors.is_empty() {
        let message = sidecar_errors.join("; ");
        config_error = Some(match config_error {
            Some(existing) => format!("{existing}; {message}"),
            None => message,
        });
    }
    let filtered = match raw {
        Value::Object(map) => Value::Object(filter_by_schema(&map, ROOT_SCHEMA)),
        other => other,
    };
    let report = match parse_config(&filtered) {
        Ok(report) => report,
        Err(error) => {
            if config_error.is_none() {
                config_error = Some(error);
            }
            parse_config(&json!({}))?
        }
    };
    let report_json = report_json(&report, config_present, config_error.as_deref());
    let config = Arc::new(report.config.clone());
    let effective_json = config_json(&report.config);
    let fingerprint = crate::cache::config_fingerprint_for(&effective_json);
    Ok(LoadedConfig {
        report,
        report_json,
        config,
        effective_json,
        fingerprint,
        present: config_present,
        error: config_error,
        source: Some(path.to_path_buf()),
    })
}

/// Read and normalize `<root>/.coderadar.toml` without publishing it.
///
/// # Errors
/// Returns I/O/serialization errors from [`load_file_config`].
pub fn load_root_config(root: &Path) -> Result<LoadedConfig, String> {
    load_file_config(&root.join(".coderadar.toml"))
}

fn leaf_paths(map: &Map<String, Value>, prefix: &str, out: &mut Vec<String>) {
    for (key, value) in map {
        let path = if prefix.is_empty() {
            key.clone()
        } else {
            format!("{prefix}.{key}")
        };
        match value {
            Value::Object(sub) => leaf_paths(sub, &path, out),
            _ => out.push(path),
        }
    }
}

// Pydantic's default is to ignore unknown model keys. `activate_config` reads
// raw TOML, so it filters against the same schema before calling `apply_config`;
// `set_config` deliberately does not filter, because its contract is to name
// unmapped keys.
#[derive(Clone, Copy)]
enum Schema {
    Leaf,
    Table(&'static [(&'static str, Schema)]),
    Map(&'static [(&'static str, Schema)]),
}

const IMPORT_GRAPH_SCHEMA: &[(&str, Schema)] = &[
    ("max_import_depth", Schema::Leaf),
    ("include_same_package", Schema::Leaf),
    ("max_wildcard_hops", Schema::Leaf),
];
const SIGNATURE_SCHEMA: &[(&str, Schema)] = &[
    ("min_score", Schema::Leaf),
    ("name_weight", Schema::Leaf),
    ("arity_weight", Schema::Leaf),
    ("proximity_weight", Schema::Leaf),
    ("ambiguous_name_ceiling", Schema::Leaf),
];
const LSP_PLUGIN_SCHEMA: &[(&str, Schema)] = &[
    ("command", Schema::Leaf),
    ("extensions", Schema::Leaf),
    ("language_id", Schema::Leaf),
    ("language_ids", Schema::Leaf),
    ("aliases", Schema::Leaf),
    ("root_markers", Schema::Leaf),
    ("initialization_options", Schema::Leaf),
    ("settings", Schema::Leaf),
    ("install_hint", Schema::Leaf),
    ("timeout_ms", Schema::Leaf),
    ("enabled", Schema::Leaf),
    ("__origin", Schema::Leaf),
];
const LSP_SCHEMA: &[(&str, Schema)] = &[
    ("enabled", Schema::Leaf),
    ("result_ttl_s", Schema::Leaf),
    ("idle_timeout_s", Schema::Leaf),
    ("timeout_ms", Schema::Leaf),
    ("override_threshold", Schema::Leaf),
    ("servers", Schema::Leaf),
    ("plugins", Schema::Map(LSP_PLUGIN_SCHEMA)),
];
const RESOLUTION_SCHEMA: &[(&str, Schema)] = &[
    ("min_confidence", Schema::Leaf),
    ("import_graph", Schema::Table(IMPORT_GRAPH_SCHEMA)),
    ("signature", Schema::Table(SIGNATURE_SCHEMA)),
    ("lsp", Schema::Table(LSP_SCHEMA)),
];
const EMBEDDING_SCHEMA: &[(&str, Schema)] = &[
    ("model", Schema::Leaf),
    ("dimension", Schema::Leaf),
    ("max_body_tokens", Schema::Leaf),
    ("batch_size", Schema::Leaf),
    ("precision", Schema::Leaf),
    ("device", Schema::Leaf),
    ("store", Schema::Leaf),
    ("endpoint_url", Schema::Leaf),
    ("api_key_env", Schema::Leaf),
    ("timeout_ms", Schema::Leaf),
];
const DATABASE_SCHEMA: &[(&str, Schema)] = &[
    ("path", Schema::Leaf),
    ("store_source_blobs", Schema::Leaf),
    ("blob_exclude", Schema::Leaf),
];
const MUTATION_SCHEMA: &[(&str, Schema)] = &[
    ("enabled", Schema::Leaf),
    ("default_dry_run", Schema::Leaf),
    ("max_files_per_plan", Schema::Leaf),
    ("max_edits_per_plan", Schema::Leaf),
    ("max_body_tokens", Schema::Leaf),
    ("backup_retention_hours", Schema::Leaf),
    ("post_verify", Schema::Leaf),
    ("max_repair_attempts", Schema::Leaf),
    ("require_clean_git", Schema::Leaf),
    ("allow", Schema::Leaf),
    ("deny", Schema::Leaf),
];
const RETENTION_SCHEMA: &[(&str, Schema)] = &[("archive_after_days", Schema::Leaf)];
const QUERY_SCHEMA: &[(&str, Schema)] = &[
    ("max_depth", Schema::Leaf),
    ("default_top_k", Schema::Leaf),
    ("cache_ttl_seconds", Schema::Leaf),
    ("cache_max_size", Schema::Leaf),
    ("use_rust_graph_for_traversal", Schema::Leaf),
];
const WATCH_SCHEMA: &[(&str, Schema)] = &[
    ("debounce_ms", Schema::Leaf),
    ("max_file_size_bytes", Schema::Leaf),
];
const GIT_SCHEMA: &[(&str, Schema)] = &[("allow_write", Schema::Leaf)];
const GITHUB_SCHEMA: &[(&str, Schema)] = &[
    ("allow_create", Schema::Leaf),
    ("repo", Schema::Leaf),
    ("timeout_secs", Schema::Leaf),
];
const PR_CHECK_SCHEMA: &[(&str, Schema)] = &[
    ("max_new_unresolved", Schema::Leaf),
    ("allow_public_breaks", Schema::Leaf),
    ("blast_radius_warn_threshold", Schema::Leaf),
    ("forbid_new_cycles", Schema::Leaf),
    ("mode", Schema::Leaf),
];
const PR_SCHEMA: &[(&str, Schema)] = &[("check", Schema::Table(PR_CHECK_SCHEMA))];
const OKFGRAPH_EMBEDDING_SCHEMA: &[(&str, Schema)] = &[
    ("model", Schema::Leaf),
    ("dimension", Schema::Leaf),
    ("precision", Schema::Leaf),
    ("device", Schema::Leaf),
    ("preprocess_version", Schema::Leaf),
    ("store", Schema::Leaf),
];
const OKFGRAPH_SCHEMA: &[(&str, Schema)] = &[
    ("enabled", Schema::Leaf),
    ("repo_id", Schema::Leaf),
    ("db_path", Schema::Leaf),
    ("url", Schema::Leaf),
    ("token_file", Schema::Leaf),
    ("allow_macrame_fallback", Schema::Leaf),
    ("dual_read", Schema::Leaf),
    ("embedding", Schema::Table(OKFGRAPH_EMBEDDING_SCHEMA)),
];
const ROOT_SCHEMA: &[(&str, Schema)] = &[
    (
        "project",
        Schema::Table(&[("roots", Schema::Leaf), ("exclude", Schema::Leaf)]),
    ),
    ("resolution", Schema::Table(RESOLUTION_SCHEMA)),
    ("embedding", Schema::Table(EMBEDDING_SCHEMA)),
    ("database", Schema::Table(DATABASE_SCHEMA)),
    ("mutation", Schema::Table(MUTATION_SCHEMA)),
    ("retention", Schema::Table(RETENTION_SCHEMA)),
    ("query", Schema::Table(QUERY_SCHEMA)),
    ("watch", Schema::Table(WATCH_SCHEMA)),
    ("git", Schema::Table(GIT_SCHEMA)),
    ("github", Schema::Table(GITHUB_SCHEMA)),
    ("pr", Schema::Table(PR_SCHEMA)),
    ("okfgraph", Schema::Table(OKFGRAPH_SCHEMA)),
    (
        "analysis",
        Schema::Table(&[("use_cfg_metrics", Schema::Leaf)]),
    ),
];

fn filter_by_schema(src: &Map<String, Value>, schema: &[(&str, Schema)]) -> Map<String, Value> {
    let mut out = Map::new();
    for (key, kind) in schema {
        let Some(value) = src.get(*key) else {
            continue;
        };
        match (kind, value) {
            (Schema::Leaf, _) => {
                out.insert((*key).to_string(), value.clone());
            }
            (Schema::Table(sub), Value::Object(map)) => {
                out.insert(
                    (*key).to_string(),
                    Value::Object(filter_by_schema(map, sub)),
                );
            }
            (Schema::Map(sub), Value::Object(map)) => {
                let mut filtered = Map::new();
                for (id, value) in map {
                    match value {
                        Value::Object(fields) => {
                            filtered
                                .insert(id.clone(), Value::Object(filter_by_schema(fields, sub)));
                        }
                        _ => {
                            // Keep bad values so `apply_config` reports the id.
                            filtered.insert(id.clone(), value.clone());
                        }
                    }
                }
                out.insert((*key).to_string(), Value::Object(filtered));
            }
            (Schema::Table(_) | Schema::Map(_), _) => {
                // Keep the bad value so `apply_config` reports the named path.
                out.insert((*key).to_string(), value.clone());
            }
        }
    }
    out
}

/// Read and activate `<root>/.coderadar.toml`.
///
/// A missing file applies defaults. A broken file applies defaults and reports
/// `config_error` instead of failing startup, matching `activate_config`'s
/// best-effort callers.
///
/// # Errors
/// Only type errors from a usable file are returned; I/O failures are
/// reported in the JSON result as `config_error`.
pub fn activate_root(root: &Path) -> Result<Value, String> {
    activate_file(&root.join(".coderadar.toml"))
}

/// Activate one explicit TOML config file (same validation and fallback as
/// [`activate_root`]). Used by `coderadar::api::ProjectConfig::config_file`.
pub fn activate_file(path: &Path) -> Result<Value, String> {
    let loaded = load_file_config(path)?;
    *ACTIVE_CONFIG.write() = loaded.config;
    Ok(loaded.report_json)
}

fn report_json(report: &ActivationReport, present: bool, error: Option<&str>) -> Value {
    let mut applied = Map::new();
    for (path, value) in &report.applied {
        applied.insert(path.clone(), value.clone());
    }
    json!({
        "applied": Value::Object(applied),
        "ignored": report.ignored,
        "config_present": present,
        "config_error": error,
    })
}

/// The live `GraphConfig` as JSON, for pure-Rust callers.
pub fn active_json() -> Value {
    config_json(&active_config())
}

/// Normalized JSON for an explicitly supplied configuration.
fn config_json(config: &graph::GraphConfig) -> Value {
    let mut servers = Map::new();
    for (key, value) in &config.resolution.lsp.servers {
        servers.insert(key.clone(), Value::String(value.clone()));
    }
    json!({
        "project": {
            "roots": &config.project.roots,
            "exclude": &config.project.exclude,
        },
        "database": {
            "path": &config.database.path,
            "store_source_blobs": config.database.store_source_blobs,
            "blob_exclude": &config.database.blob_exclude,
        },
        "resolution": {
            "min_confidence": config.resolution.min_confidence,
            "import_graph": {
                "max_import_depth": config.import_graph.max_import_depth,
                "include_same_package": config.import_graph.include_same_package,
                "max_wildcard_hops": config.import_graph.max_wildcard_hops,
            },
            "signature": {
                "min_score": config.signature.min_score,
                "name_weight": config.signature.name_weight,
                "arity_weight": config.signature.arity_weight,
                "proximity_weight": config.signature.proximity_weight,
                "ambiguous_name_ceiling": config.signature.ambiguous_name_ceiling,
            },
            "lsp": {
                "enabled": config.resolution.lsp.enabled,
                "result_ttl_s": config.resolution.lsp.result_ttl_s,
                "idle_timeout_s": config.resolution.lsp.idle_timeout_s,
                "timeout_ms": config.resolution.lsp.timeout_ms,
                "override_threshold": config.resolution.lsp.override_threshold,
                "servers": Value::Object(servers),
                "plugins": serde_json::to_value(&config.resolution.lsp.plugins)
                    .unwrap_or_else(|_| Value::Object(Map::new())),
            },
        },
        "embedding": {
            "model": &config.embedding.model,
            "dimension": config.embedding.dimension,
            "max_body_tokens": config.embedding.max_body_tokens,
            "batch_size": config.embedding.batch_size,
            "precision": &config.embedding.precision,
            "device": &config.embedding.device,
            "store": &config.embedding.store,
            "endpoint_url": &config.embedding.endpoint_url,
            "api_key_env": &config.embedding.api_key_env,
            "timeout_ms": config.embedding.timeout_ms,
        },
        "database_policy": {
            "store_source_blobs": config.database.store_source_blobs,
        },
        "mutation": {
            "enabled": config.mutation.enabled,
            "default_dry_run": config.mutation.default_dry_run,
            "max_files_per_plan": config.mutation.max_files_per_plan,
            "max_edits_per_plan": config.mutation.max_edits_per_plan,
            "max_body_tokens": config.mutation.max_body_tokens,
            "backup_retention_hours": config.mutation.backup_retention_hours,
            "post_verify": config.mutation.post_verify,
            "max_repair_attempts": config.mutation.max_repair_attempts,
            "require_clean_git": config.mutation.require_clean_git,
            "allow": &config.mutation.allow,
            "deny": &config.mutation.deny,
        },
        "retention": {
            "archive_after_days": config.retention.archive_after_days,
        },
        "query": {
            "max_depth": config.query.max_depth,
            "default_top_k": config.query.default_top_k,
            "cache_ttl_seconds": config.query.cache_ttl_seconds,
            "cache_max_size": config.query.cache_max_size,
            "use_rust_graph_for_traversal": config.query.use_rust_graph_for_traversal,
        },
        "watch": {
            "debounce_ms": config.watch.debounce_ms,
            "max_file_size_bytes": config.watch.max_file_size_bytes,
        },
        "git": {
            "allow_write": config.git.allow_write,
        },
        "analysis": {
            "use_cfg_metrics": config.analysis.use_cfg_metrics,
        },
        "okfgraph": {
            "enabled": config.okfgraph.enabled,
            "repo_id": &config.okfgraph.repo_id,
            "db_path": &config.okfgraph.db_path,
            "url": &config.okfgraph.url,
            "token_file": &config.okfgraph.token_file,
            "allow_macrame_fallback": config.okfgraph.allow_macrame_fallback,
            "dual_read": config.okfgraph.dual_read,
            "embedding": {
                "model": &config.okfgraph.embedding.model,
                "dimension": config.okfgraph.embedding.dimension,
                "precision": &config.okfgraph.embedding.precision,
                "device": &config.okfgraph.embedding.device,
                "preprocess_version": config.okfgraph.embedding.preprocess_version,
                "store": &config.okfgraph.embedding.store,
            },
        },
    })
}

/// `[retention] archive_after_days` → canonical UTC cutoff stamp.
///
/// # Errors
/// Returns Python's `InvalidRequest` messages for a missing or negative
/// value.
pub fn retention_cutoff(days: Option<i64>) -> Result<String, String> {
    let Some(days) = days else {
        return Err(
            "InvalidRequest: no archive cutoff: pass cutoff=... or set [retention] archive_after_days in .coderadar.toml"
                .to_string(),
        );
    };
    if days < 0 {
        return Err(format!(
            "InvalidRequest: [retention] archive_after_days is negative: {days}"
        ));
    }
    Ok(canonical_stamp_days_ago(days))
}

fn canonical_stamp_days_ago(days: i64) -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
        - days.saturating_mul(86_400);
    let day = seconds.div_euclid(86_400);
    let within = seconds.rem_euclid(86_400);
    let (year, month, date) = civil_from_days(day);
    format!(
        "{year:04}-{month:02}-{date:02}T{:02}:{:02}:{:02}.000000Z",
        within / 3600,
        (within % 3600) / 60,
        within % 60
    )
}

/// Howard Hinnant's civil-from-days conversion, UTC only.
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let shifted = days + 719_468;
    let era = if shifted >= 0 {
        shifted
    } else {
        shifted - 146_096
    } / 146_097;
    let doe = shifted - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let mut year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let date = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    if month <= 2 {
        year += 1;
    }
    (year, month, date)
}

/// Active `[watch]` settings as `(debounce_ms, max_file_size_bytes)`.
pub fn watch_settings() -> (u64, u64) {
    let config = active_config();
    (config.watch.debounce_ms, config.watch.max_file_size_bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn load_file_config_is_pure_and_fingerprints_the_effective_config() {
        let dir = tempfile::tempdir().expect("temp dir");
        let first = dir.path().join("first.toml");
        let second = dir.path().join("second.toml");
        std::fs::write(
            &first,
            "[project]\nexclude = [\"vendor/\"]\n[watch]\ndebounce_ms = 111\n",
        )
        .expect("write first");
        std::fs::write(
            &second,
            "[project]\nexclude = [\"vendor/\", \"generated/\"]\n[watch]\ndebounce_ms = 222\n",
        )
        .expect("write second");

        let a = load_file_config(&first).expect("load first");
        let b = load_file_config(&second).expect("load second");
        assert_eq!(a.config.project.exclude, vec!["vendor/"]);
        assert_eq!(b.config.project.exclude, vec!["vendor/", "generated/"]);
        assert_eq!(a.config.watch.debounce_ms, 111);
        assert_eq!(b.config.watch.debounce_ms, 222);
        assert_ne!(a.fingerprint, b.fingerprint);
        assert_eq!(
            a.fingerprint,
            crate::cache::config_fingerprint_for(&a.effective_json)
        );
        assert_eq!(a.report_json["config_present"], json!(true));
        assert!(a.error.is_none());

        let missing = load_file_config(&dir.path().join("missing.toml")).expect("missing");
        assert_eq!(missing.config.project.exclude, Vec::<String>::new());
        assert_eq!(missing.report_json["config_present"], json!(false));

        let broken = dir.path().join("broken.toml");
        std::fs::write(&broken, "[project\n").expect("write broken");
        let fallback = load_file_config(&broken).expect("broken falls back");
        assert_eq!(fallback.report_json["config_present"], json!(true));
        assert!(fallback.report_json["config_error"].is_string());
        assert_eq!(
            fallback.config.watch.debounce_ms,
            graph::WatchConfig::default().debounce_ms
        );
    }

    #[test]
    fn applies_roots_mutation_and_watch_from_json() {
        let report = apply_config(&json!({
            "project": {"roots": ["src/", "lib/"]},
            "mutation": {"enabled": false, "deny": ["vendor/"]},
            "watch": {"debounce_ms": 250},
        }))
        .expect("valid config");
        assert_eq!(report.config.project.roots, vec!["src/", "lib/"]);
        assert!(!report.config.mutation.enabled);
        assert_eq!(report.config.mutation.deny, vec!["vendor/"]);
        assert_eq!(report.config.watch.debounce_ms, 250);
        assert!(report.ignored.is_empty());
    }

    #[test]
    fn github_filing_is_opt_in_and_keeps_the_cache() {
        assert!(!graph::GraphConfig::default().github.allow_create);
        let off = apply_config(&json!({})).expect("valid config");
        let on = apply_config(&json!({
            "github": {
                "allow_create": true, "repo": "acme/widgets", "timeout_secs": 5, "token": "x",
            },
        }))
        .expect("valid config");
        assert_eq!(off.config.github.timeout_secs, 60);
        assert_eq!(on.config.github.timeout_secs, 5);
        assert!(on.config.github.allow_create);
        assert_eq!(on.config.github.repo, "acme/widgets");
        assert_eq!(on.ignored, vec!["github.token"]);
        assert_eq!(config_json(&off.config), config_json(&on.config));
        let error = apply_config(&json!({"github": {"allow_create": "yes"}})).unwrap_err();
        assert!(error.contains("github.allow_create"), "{error}");
    }

    #[test]
    fn unknown_keys_are_reported_by_set_config() {
        let report = apply_config(&json!({"llm": {"provider": "openai"}})).expect("valid config");
        assert_eq!(report.ignored, vec!["llm.provider"]);
    }

    #[test]
    fn schema_filter_drops_unknown_keys() {
        let filtered = filter_by_schema(
            &serde_json::from_value(json!({
                "embedding": {"model": "BAAI/bge-small-en-v1.5", "truncated_dimension": 128},
                "project": {"roots": ["src/"]},
            }))
            .expect("object"),
            ROOT_SCHEMA,
        );
        assert_eq!(
            filtered
                .get("embedding")
                .and_then(|v| v.get("truncated_dimension")),
            None
        );
        assert_eq!(filtered["embedding"]["model"], "BAAI/bge-small-en-v1.5");
    }

    #[test]
    fn wrong_types_name_the_path() {
        let error = apply_config(&json!({"mutation": {"max_edits_per_plan": "lots"}}))
            .expect_err("wrong type");
        assert!(error.contains("mutation.max_edits_per_plan"), "{error}");
    }

    #[test]
    fn broken_toml_reports_error_and_keeps_defaults() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join(".coderadar.toml"), "project = [").expect("write");
        let value = activate_root(dir.path()).expect("activation");
        assert_eq!(value["config_present"], true);
        assert!(value["config_error"].as_str().is_some());
        assert_eq!(active_config().embedding.model, "google/embeddinggemma-2");
    }

    #[test]
    fn okfgraph_section_defaults_repo_db_and_code_radar_pins() {
        let cfg = graph::OkfgraphConfig::default();
        assert!(!cfg.enabled);
        assert_eq!(cfg.db_path, "okfgraph.db");
        assert!(cfg.url.is_none());
        assert!(cfg.token_file.is_none());
        assert!(!cfg.allow_macrame_fallback);
        assert!(!cfg.dual_read);
        assert_eq!(cfg.embedding.model, "google/embeddinggemma-2");
        assert_eq!(cfg.embedding.dimension, 512);
        assert_eq!(cfg.embedding.precision, "int8");
        assert_eq!(cfg.embedding.device, "cpu");
        assert_eq!(cfg.embedding.preprocess_version, 2);
        assert_eq!(cfg.embedding.store, "okfgraph");
    }

    #[test]
    fn okfgraph_section_activates_unless_explicitly_disabled() {
        let report = parse_config(&json!({
            "okfgraph": {
                "repo_id": "repo-1",
                "db_path": "state/okfgraph.db",
                "url": "http://127.0.0.1:8765",
                "token_file": "state/okf.token",
                "allow_macrame_fallback": true
            }
        }))
        .expect("valid okfgraph config");
        assert!(report.config.okfgraph.enabled);
        assert_eq!(report.config.okfgraph.repo_id, "repo-1");
        assert_eq!(report.config.okfgraph.db_path, "state/okfgraph.db");
        assert_eq!(
            report.config.okfgraph.url.as_deref(),
            Some("http://127.0.0.1:8765")
        );
        assert_eq!(
            report.config.okfgraph.token_file.as_deref(),
            Some("state/okf.token")
        );
        assert!(report.config.okfgraph.allow_macrame_fallback);
        assert!(report
            .applied
            .iter()
            .any(|(path, _)| path == "okfgraph.enabled"));

        let off = parse_config(&json!({
            "okfgraph": {"enabled": false, "repo_id": "repo-1"}
        }))
        .expect("disabled okfgraph config");
        assert!(!off.config.okfgraph.enabled);
    }

    #[test]
    fn okfgraph_embedding_pins_are_configurable_per_project() {
        let report = parse_config(&json!({
            "okfgraph": {
                "enabled": true,
                "embedding": {
                    "model": "custom/model",
                    "dimension": 768,
                    "precision": "fp16",
                    "device": "cuda",
                    "preprocess_version": 3,
                    "store": "local"
                }
            }
        }))
        .expect("valid pins");
        assert_eq!(report.config.okfgraph.embedding.model, "custom/model");
        assert_eq!(report.config.okfgraph.embedding.dimension, 768);
        assert_eq!(report.config.okfgraph.embedding.precision, "fp16");
        assert_eq!(report.config.okfgraph.embedding.device, "cuda");
        assert_eq!(report.config.okfgraph.embedding.preprocess_version, 3);
        assert_eq!(report.config.okfgraph.embedding.store, "local");
    }

    #[test]
    fn lsp_plugins_overlay_sidecars_and_inline_with_fingerprint_changes() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path();
        let sidecars = root.join("lsp.d");
        std::fs::create_dir_all(&sidecars).expect("lsp.d");
        std::fs::write(
            root.join(".coderadar.toml"),
            r#"
[resolution.lsp]
servers = { python = "legacy-python", zig = "legacy-zls" }

[resolution.lsp.plugins.zig]
command = "inline-zls"
aliases = ["zz"]

[resolution.lsp.plugins.python]
language_id = "py-inline"
"#,
        )
        .expect("main config");
        std::fs::write(
            sidecars.join("zig.toml"),
            r#"
command = "sidecar-zls"
extensions = ["zig"]
language_id = "zig"
root_markers = ["build.zig"]
initialization_options = { enableBuild = true }
settings = { zig = { a = 1 } }
install_hint = { windows = "winget install zig", default = "install zls" }
timeout_ms = 20000
"#,
        )
        .expect("zig sidecar");
        std::fs::write(
            sidecars.join("python.toml"),
            r#"
command = "sidecar-python"
aliases = ["py3"]
"#,
        )
        .expect("python sidecar");

        let loaded = load_root_config(root).expect("load root");
        assert!(loaded.error.is_none(), "{:?}", loaded.error);
        let lsp = &loaded.config.resolution.lsp;
        assert_eq!(
            lsp.servers.get("zig").map(String::as_str),
            Some("legacy-zls")
        );
        assert_eq!(
            lsp.servers.get("python").map(String::as_str),
            Some("legacy-python")
        );
        let zig = lsp.plugins.get("zig").expect("zig plugin");
        assert_eq!(zig.command.as_deref(), Some("inline-zls"));
        assert_eq!(zig.extensions, Some(vec!["zig".to_string()]));
        assert_eq!(zig.language_id.as_deref(), Some("zig"));
        assert_eq!(zig.aliases, Some(vec!["zz".to_string()]));
        assert_eq!(zig.root_markers, Some(vec!["build.zig".to_string()]));
        assert_eq!(
            zig.initialization_options,
            Some(json!({"enableBuild": true}))
        );
        assert_eq!(zig.settings, Some(json!({"zig": {"a": 1}})));
        assert_eq!(
            zig.install_hint,
            Some(graph::LspInstallHint::Os(graph::LspInstallHintMap {
                windows: Some("winget install zig".to_string()),
                macos: None,
                linux: None,
                default_hint: Some("install zls".to_string()),
            }))
        );
        assert_eq!(zig.timeout_ms, Some(20000));
        assert_eq!(zig.origin.as_deref(), Some("inline"));
        let python = lsp.plugins.get("python").expect("python plugin");
        assert_eq!(python.command.as_deref(), Some("sidecar-python"));
        assert_eq!(python.language_id.as_deref(), Some("py-inline"));
        assert_eq!(python.aliases, Some(vec!["py3".to_string()]));
        assert_eq!(python.origin.as_deref(), Some("inline"));

        let python_route =
            crate::lsp::resolve_route(lsp, "", Path::new("main.py")).expect("python route");
        assert_eq!(python_route.config_key, "python");
        assert_eq!(python_route.command, "sidecar-python");
        assert_eq!(python_route.language_id, "py-inline");
        let zig_route =
            crate::lsp::resolve_route(lsp, "", Path::new("src/main.zig")).expect("zig route");
        assert_eq!(zig_route.config_key, "zig");
        assert_eq!(zig_route.command, "inline-zls");
        assert_eq!(zig_route.language_id, "zig");

        assert_eq!(
            loaded.effective_json["resolution"]["lsp"]["plugins"]["zig"]["command"],
            json!("inline-zls")
        );
        assert_eq!(
            loaded.effective_json["resolution"]["lsp"]["plugins"]["zig"]["install_hint"]["windows"],
            json!("winget install zig")
        );
        assert_eq!(
            loaded.effective_json["resolution"]["lsp"]["plugins"]["zig"]["install_hint"]["default"],
            json!("install zls")
        );
        assert!(
            loaded.effective_json["resolution"]["lsp"]["plugins"]["zig"]["install_hint"]
                .get("macos")
                .is_none()
        );
        assert_eq!(
            loaded.effective_json["resolution"]["lsp"]["plugins"]["zig"]["timeout_ms"],
            json!(20000)
        );
        assert!(loaded.effective_json["resolution"]["lsp"]["plugins"]["zig"]
            .get("__origin")
            .is_none());
        let first_fingerprint = loaded.fingerprint;

        std::fs::write(
            sidecars.join("zig.toml"),
            "command = \"changed-sidecar-zls\"\nextensions = [\"zig\"]\nroot_markers = [\"other.zig\"]\n",
        )
        .expect("update sidecar");
        let changed = load_root_config(root).expect("reload root");
        assert_ne!(changed.fingerprint, first_fingerprint);
        assert_eq!(
            changed.effective_json["resolution"]["lsp"]["plugins"]["zig"]["root_markers"],
            json!(["other.zig"])
        );
        assert_eq!(
            changed.effective_json["resolution"]["lsp"]["plugins"]["zig"]["command"],
            json!("inline-zls")
        );
    }

    #[test]
    fn broken_lsp_sidecar_is_reported_as_config_error() {
        let dir = tempfile::tempdir().expect("tempdir");
        let sidecars = dir.path().join("lsp.d");
        std::fs::create_dir_all(&sidecars).expect("lsp.d");
        std::fs::write(
            dir.path().join(".coderadar.toml"),
            "[watch]\ndebounce_ms = 123\n",
        )
        .expect("main config");
        std::fs::write(sidecars.join("bad.toml"), "command = [\n").expect("bad sidecar");
        let loaded = load_root_config(dir.path()).expect("load root");
        let error = loaded.error.as_deref().unwrap_or_default();
        assert!(error.contains("bad.toml"), "{error}");
        assert_eq!(loaded.report_json["config_error"].as_str(), Some(error));
        assert_eq!(loaded.config.watch.debounce_ms, 123);
    }

    #[test]
    fn okfgraph_schema_filters_unknown_keys() {
        let filtered = filter_by_schema(
            &serde_json::from_value(json!({
                "okfgraph": {
                    "db_path": "custom.db",
                    "bogus": true,
                    "embedding": {"model": "m", "nope": 1}
                }
            }))
            .expect("object"),
            ROOT_SCHEMA,
        );
        assert_eq!(filtered["okfgraph"]["db_path"], "custom.db");
        assert!(filtered["okfgraph"].get("bogus").is_none());
        assert_eq!(filtered["okfgraph"]["embedding"]["model"], "m");
        assert!(filtered["okfgraph"]["embedding"].get("nope").is_none());
    }
}

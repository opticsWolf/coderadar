//! Runtime selection for the `[okfgraph]` bridge.
//!
//! Configuration is read from the process-wide active `GraphConfig` (the same
//! table `.coderadar.toml` and `set_config` populate). The project root is the
//! indexed root for the loaded graph, falling back to an explicit root or the
//! current directory. When `enabled` is false every caller keeps its existing
//! Phase 0 Macrame behaviour and no OKFgraph request is attempted.

use std::path::{Path, PathBuf};

use crate::graph::OkfgraphConfig;

use super::canonical::canonical_root_id;
use super::client::OkfBridge;
use super::error::BridgeError;

/// The active OKFgraph configuration.
pub fn active_okfgraph_config() -> OkfgraphConfig {
    crate::active_config().okfgraph.clone()
}

/// Whether the Phase 1 OKFgraph bridge is enabled in this process.
pub fn is_enabled() -> bool {
    active_okfgraph_config().enabled
}

/// Resolve the project root used for relative `db_path`, `repo_id` and
/// `based_on` HEAD discovery.
pub fn resolve_root(explicit: Option<&Path>) -> PathBuf {
    let root = match explicit {
        Some(root) => root.to_path_buf(),
        None => crate::indexed_root(),
    };
    std::fs::canonicalize(&root).unwrap_or(root)
}

/// The explicit `repo_id` from config, or the canonical project root with
/// forward slashes when it was not persisted.
pub fn resolved_repo_id(config: &OkfgraphConfig, root: &Path) -> String {
    let configured = config.repo_id.trim();
    if configured.is_empty() {
        canonical_root_id(root)
    } else {
        configured.to_string()
    }
}

/// Resolve `[okfgraph] db_path` against the project root.
pub fn resolved_db_path(config: &OkfgraphConfig, root: &Path) -> PathBuf {
    let configured = if config.db_path.trim().is_empty() {
        "okfgraph.db"
    } else {
        config.db_path.trim()
    };
    let path = Path::new(configured);
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        root.join(path)
    }
}

/// Resolve an optional token file path against the project root.
pub fn resolved_token_file(config: &OkfgraphConfig, root: &Path) -> Option<PathBuf> {
    let raw = config.token_file.as_deref()?.trim();
    if raw.is_empty() {
        return None;
    }
    let path = Path::new(raw);
    Some(if path.is_absolute() {
        path.to_path_buf()
    } else {
        root.join(path)
    })
}

/// Resolve a bridge when the bridge is enabled. `None` means "not configured,
/// keep the legacy path"; `Some(Err(..))` is an explicit unavailable/config
/// error.
pub fn active_bridge(root: Option<&Path>) -> Option<Result<OkfBridge, BridgeError>> {
    let config = active_okfgraph_config();
    if !config.enabled {
        return None;
    }
    let root = resolve_root(root);
    let resolved = resolve_config_paths(&config, &root);
    Some(OkfBridge::connect(&resolved, &root, None))
}

/// A copy of `config` with relative `db_path`/`token_file` already resolved
/// against `root`.
pub fn resolve_config_paths(config: &OkfgraphConfig, root: &Path) -> OkfgraphConfig {
    let mut resolved = config.clone();
    resolved.db_path = resolved_db_path(config, root)
        .to_string_lossy()
        .into_owned();
    resolved.token_file =
        resolved_token_file(config, root).map(|path| path.to_string_lossy().into_owned());
    resolved
}

/// Build a bridge from an explicit transport override (tests / adapters).
pub fn bridge_with_transport(
    root: &Path,
    transport: std::sync::Arc<dyn super::transport::OkfTransport>,
) -> OkfBridge {
    let config = active_okfgraph_config();
    let repo = resolved_repo_id(&config, root);
    OkfBridge::with_transport(repo, transport)
}

/// Derive a project root from a runtime path (`<root>/.coderadar/cache/graph.bin`
/// or the legacy `<root>/.coderadar/store/*.db`).
pub fn root_from_store_path(store_path: &Path) -> Option<PathBuf> {
    let store_dir = store_path.parent()?;
    if !matches!(store_dir.file_name()?.to_str()?, "store" | "cache") {
        return None;
    }
    let marker = store_dir.parent()?;
    if marker.file_name()? != ".coderadar" {
        return None;
    }
    marker.parent().map(Path::to_path_buf)
}

/// The root to associate with an explicit store path when no graph is loaded.
pub fn root_for_store(store_path: Option<&Path>) -> PathBuf {
    if let Some(root) = store_path.and_then(root_from_store_path) {
        // Prefer the marker-derived root when it exists; indexed_root may
        // still be the default current directory in a fresh CLI process.
        return std::fs::canonicalize(&root).unwrap_or(root);
    }
    resolve_root(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> OkfgraphConfig {
        OkfgraphConfig::default()
    }

    #[test]
    fn defaults_target_okfgraph_db_and_code_radar_embedding_pins() {
        let cfg = config();
        assert!(!cfg.enabled);
        assert_eq!(cfg.db_path, "okfgraph.db");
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
    fn repo_id_defaults_to_canonical_root_with_forward_slashes() {
        let dir = std::env::temp_dir().join(format!("coderadar-okf-id-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let repo = resolved_repo_id(&config(), &dir);
        assert!(!repo.contains('\\'), "{repo}");
        assert!(repo.ends_with(&format!("coderadar-okf-id-{}", std::process::id())));
        let mut explicit = config();
        explicit.repo_id = "my-repo".into();
        assert_eq!(resolved_repo_id(&explicit, &dir), "my-repo");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn db_path_is_relative_to_root_unless_absolute() {
        let root = Path::new("/tmp/project");
        assert_eq!(resolved_db_path(&config(), root), root.join("okfgraph.db"));
        let mut cfg = config();
        cfg.db_path = "custom/memory.db".into();
        assert_eq!(resolved_db_path(&cfg, root), root.join("custom/memory.db"));
        cfg.db_path = "/abs/memory.db".into();
        assert_eq!(
            resolved_db_path(&cfg, root),
            PathBuf::from("/abs/memory.db")
        );
    }

    #[test]
    fn disabled_by_default_has_no_bridge() {
        let root = std::env::temp_dir();
        assert!(active_bridge(Some(&root)).is_none());
    }

    #[test]
    fn derives_root_from_default_store_layout() {
        let root = Path::new("/work/app");
        let cache = root.join(".coderadar").join("cache").join("graph.bin");
        assert_eq!(root_from_store_path(&cache), Some(root.to_path_buf()));
        let legacy = root.join(".coderadar").join("store").join("coderadar.db");
        assert_eq!(root_from_store_path(&legacy), Some(root.to_path_buf()));
        assert_eq!(root_from_store_path(Path::new("/work/app/other.db")), None);
    }
}

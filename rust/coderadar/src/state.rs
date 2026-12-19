//! Process-wide graph handle for the Rust app (library, CLI and MCP).
//!
//! Phase 3 removed the Macrame store. `load` rebuilds the projection from
//! Git/worktree + the disposable `.coderadar/cache/graph.bin`; legacy
//! `[database] path` settings are accepted with a deprecation warning and
//! mapped to the cache/runtime (never opened as a database).

use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock, RwLock};

use core_indexer::types::ProjectedGraph;

static PROJECTION: OnceLock<RwLock<Option<Arc<ProjectedGraph>>>> = OnceLock::new();
static STORE_PATH: OnceLock<RwLock<Option<PathBuf>>> = OnceLock::new();
static ROOT: OnceLock<RwLock<Option<PathBuf>>> = OnceLock::new();

fn projection_slot() -> &'static RwLock<Option<Arc<ProjectedGraph>>> {
    PROJECTION.get_or_init(|| RwLock::new(None))
}

fn store_slot() -> &'static RwLock<Option<PathBuf>> {
    STORE_PATH.get_or_init(|| RwLock::new(None))
}

fn root_slot() -> &'static RwLock<Option<PathBuf>> {
    ROOT.get_or_init(|| RwLock::new(None))
}

/// The disposable cache path used as the project's runtime state file.
pub fn default_store_path(root: &Path) -> PathBuf {
    root.join(".coderadar").join("cache").join("graph.bin")
}

/// Legacy `[database] path` is mapped to the cache/runtime during config
/// activation (warning emitted there).
fn configured_store_path(root: &Path) -> PathBuf {
    default_store_path(root)
}

/// Load (or reload) the projection from `root`'s Git/worktree + cache.
///
/// # Errors
/// Returns the engine's message when the project cannot be loaded.
pub fn load(root: &Path) -> Result<(), String> {
    let _activation = core_indexer::api::activate_config(&root.to_string_lossy());
    let cache = configured_store_path(root);
    let projection = core_indexer::api::load_projection(
        &cache.to_string_lossy(),
        Some(&root.to_string_lossy()),
    )?;
    *root_slot().write().map_err(|e| e.to_string())? = Some(root.to_path_buf());
    *store_slot().write().map_err(|e| e.to_string())? = Some(cache);
    *projection_slot().write().map_err(|e| e.to_string())? = Some(projection);
    Ok(())
}

/// Load a projection with an explicit snapshot path and project root.
///
/// The snapshot path is retained for compatibility; Phase 3 rebuilds from
/// the project root + disposable cache rather than opening a legacy store.
pub fn load_from(snapshot: &Path, root: &Path) -> Result<(), String> {
    let _ = snapshot;
    load(root)
}

/// The loaded projection, if any.
pub fn projection() -> Option<Arc<ProjectedGraph>> {
    let loaded = projection_slot()
        .read()
        .ok()
        .and_then(|guard| guard.clone());
    loaded.as_ref()?;
    core_indexer::api::live_snapshot().or(loaded)
}

/// The project root the loaded projection came from.
pub fn root() -> Option<PathBuf> {
    root_slot().read().ok().and_then(|guard| guard.clone())
}

/// The disposable cache path the loaded projection came from.
pub fn store_path() -> Option<PathBuf> {
    store_slot().read().ok().and_then(|guard| guard.clone())
}

/// Forget the loaded graph (used by `init` before a fresh load).
pub fn clear() {
    if let Ok(mut p) = projection_slot().write() {
        *p = None;
    }
}

//! Hidden, deterministic hooks for integration race tests.
//!
//! Hooks are keyed by canonical project root and only called at well-defined
//! points: after a read captured its generation, and after a reindex built
//! its private graph but before it publishes. Production code leaves the
//! registry empty.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};

type Hook = Arc<dyn Fn() + Send + Sync>;

static READ_HOOKS: OnceLock<Mutex<HashMap<String, Vec<Hook>>>> = OnceLock::new();
static REINDEX_HOOKS: OnceLock<Mutex<HashMap<String, Vec<Hook>>>> = OnceLock::new();

fn read_registry() -> &'static Mutex<HashMap<String, Vec<Hook>>> {
    READ_HOOKS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn reindex_registry() -> &'static Mutex<HashMap<String, Vec<Hook>>> {
    REINDEX_HOOKS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Register a hook invoked after a read captured its generation.
pub fn on_read(root: &Path, hook: impl Fn() + Send + Sync + 'static) {
    let key = core_indexer::engine::root_key(root);
    read_registry()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .entry(key)
        .or_default()
        .push(Arc::new(hook));
}

/// Register a hook invoked after a reindex built its private graph and before
/// publishing it.
pub fn on_reindex_before_publish(root: &Path, hook: impl Fn() + Send + Sync + 'static) {
    let key = core_indexer::engine::root_key(root);
    reindex_registry()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .entry(key)
        .or_default()
        .push(Arc::new(hook));
}

/// Remove hooks registered for one root.
pub fn clear_root(root: &Path) {
    let key = core_indexer::engine::root_key(root);
    read_registry()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .remove(&key);
    reindex_registry()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .remove(&key);
}

/// Remove every registered hook.
pub fn clear() {
    read_registry()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clear();
    reindex_registry()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clear();
}

/// Stable identity of the engine behind a typed handle (same-root reuse
/// proof without exposing engine internals publicly).
pub fn engine_identity(project: &crate::api::Project) -> Option<usize> {
    project
        .engine_arc()
        .map(|engine| Arc::as_ptr(&engine) as usize)
}

/// Stable identity of the currently published generation: (generation
/// pointer, commit epoch). Unchanged across alternating reads proves no reload.
pub fn generation_identity(project: &crate::api::Project) -> Option<(usize, u64)> {
    let engine = project.engine_arc()?;
    let generation = engine.capture()?;
    Some((Arc::as_ptr(&generation) as usize, generation.epoch))
}

pub(crate) fn read_hook(root: &Path) {
    let key = core_indexer::engine::root_key(root);
    let hooks = read_registry()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(&key)
        .cloned()
        .unwrap_or_default();
    for hook in hooks {
        hook();
    }
}

pub(crate) fn reindex_hook(root: &Path) {
    let key = core_indexer::engine::root_key(root);
    let hooks = reindex_registry()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(&key)
        .cloned()
        .unwrap_or_default();
    for hook in hooks {
        hook();
    }
}

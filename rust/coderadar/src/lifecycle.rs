//! Narrow service-facing lifecycle seam outside `coderadar::api`.
//!
//! Reticule (milestone M4) owns per-project watchers, provenance drain,
//! leases and the registry close protocol. In 0.19 this adapter exposes the
//! stable shape those policies will bind to: probe the actual project writer,
//! quiesce it, and close the handle. Managed watcher and provenance teardown
//! joins this seam in M4; today `close` only drains the root writer permit.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use core_indexer::engine::Engine;

/// Result of a non-blocking writer probe.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WriterProbe {
    /// No write or build currently holds the root writer permit.
    Idle,
    /// A write, reindex or open currently holds the root writer permit.
    Busy,
    /// The lifecycle handle was already closed.
    Closed,
}

/// Service-facing lifecycle handle for one typed project engine.
pub struct ProjectLifecycle {
    engine: Option<Arc<Engine>>,
    closed: AtomicBool,
}

impl ProjectLifecycle {
    /// Attach a lifecycle handle to a typed project.
    pub fn attach(project: &crate::api::Project) -> Self {
        Self {
            engine: project.engine_arc(),
            closed: AtomicBool::new(false),
        }
    }

    /// Probe the actual project writer without blocking.
    ///
    /// # Errors
    /// Returns `EngineError` for an attached/default-adapter handle that does
    /// not own an engine.
    pub fn probe_writer(&self) -> Result<WriterProbe, String> {
        if self.closed.load(Ordering::Acquire) {
            return Ok(WriterProbe::Closed);
        }
        let engine = self.engine.as_ref().ok_or_else(|| {
            "EngineError: attached handles have no owned engine to probe".to_string()
        })?;
        if engine.writer_idle() {
            Ok(WriterProbe::Idle)
        } else {
            Ok(WriterProbe::Busy)
        }
    }

    /// Wait for the current project writer operation to drain.
    ///
    /// # Errors
    /// Returns `EngineError` when already closed or when no engine is owned.
    pub fn quiesce(&self) -> Result<(), String> {
        if self.closed.load(Ordering::Acquire) {
            return Err("EngineError: lifecycle handle is already closed".to_string());
        }
        let engine = self.engine.as_ref().ok_or_else(|| {
            "EngineError: attached handles have no owned engine to quiesce".to_string()
        })?;
        engine.quiesce_writer();
        Ok(())
    }

    /// Close this lifecycle handle after draining the project writer.
    ///
    /// # Errors
    /// Returns `EngineError` when already closed.
    pub fn close(self) -> Result<(), String> {
        if self.closed.swap(true, Ordering::AcqRel) {
            return Err("EngineError: lifecycle handle is already closed".to_string());
        }
        if let Some(engine) = &self.engine {
            engine.quiesce_writer();
        }
        drop(self.engine);
        Ok(())
    }
}

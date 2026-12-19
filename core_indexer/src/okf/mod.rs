//! CodeRadar's OKFgraph 0.19.0 bridge (migration plan Phase 1).
//!
//! This module is the only place CodeRadar talks to OKFgraph. It depends on
//! the published `okfgraph` crate with `default-features = false, features =
//! ["client-blocking"]` and never enables `store`/`lbug`/`embed`, never opens
//! `okfgraph.db` directly, and never links OKFgraph's graph database.
//!
//! - [`config`] — `[okfgraph]` settings live in [`crate::graph::OkfgraphConfig`].
//! - [`canonical`] — repo-relative path/entity-id canonicalization.
//! - [`hash`] — BLAKE3 domain-separated file/embedding/cache digests.
//! - [`error`] — typed bridge errors (`OKF_UNAVAILABLE`, preserved fields).
//! - [`transport`] — blocking HTTP client + deterministic test stub.
//! - [`client`] — typed methods for every §5.3 op.
//! - [`runtime`] — active config, discovery and project-root resolution.
//! - [`provenance`] — `EditEvent` construction, stale detection and one-call
//!   batching through `ProvenanceWriter`.
//! - [`annotations`] — annotation proxy/migration preserving CodeRadar's
//!   existing surface shapes.
//! - [`enrich`] — batched `annotations_enrich` attachment for search/explore.

// A bridge error carries the closed OKFgraph code plus fields/remedy/data so
// callers can act on it; return it by value rather than boxing every `Result`.
#![allow(clippy::result_large_err)]

pub mod annotations;
pub mod canonical;
pub mod client;
pub mod enrich;
pub mod error;
pub mod hash;
pub mod provenance;
pub mod runtime;
pub mod transport;

pub use error::BridgeError;
pub use runtime::active_okfgraph_config;

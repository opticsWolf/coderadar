//! Rust library, CLI, MCP server and Python bindings for CodeRadar.

#![allow(clippy::too_many_arguments)]

pub mod annotations_ops;
pub mod api;
pub mod assets;
#[cfg(feature = "cli")]
pub mod cli;
pub mod js;
pub mod lifecycle;
#[cfg(feature = "mcp")]
pub mod mcp;
pub mod port;
#[cfg(feature = "python")]
pub mod pyconv;
#[cfg(feature = "python")]
pub mod pynum;
pub mod render;
// The pure text renderers live in the engine: the CLI, MCP and the Python
// facade all read the same strings, so they are not a binding artifact.
#[allow(unused_imports)]
pub(crate) use core_indexer::{render_api, render_data, render_remaining};
pub mod state;
#[doc(hidden)]
pub mod test_hooks;
pub mod usage;
pub mod visualize;

#[cfg(feature = "python")]
mod python;
#[cfg(feature = "python")]
pub use python::*;

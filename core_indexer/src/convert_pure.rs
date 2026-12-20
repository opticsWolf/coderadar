//! Pure-Rust entity classification/rendering helpers shared by the engine
//! and the Python bindings (split from `ffi_convert.rs` so non-Python builds
//! never compile pyo3).

use crate::types::ProjectedGraph;

/// The keyword a reader of this language expects in front of a signature.
///
/// Every signature was rendered `def name(...)` regardless of language, so
/// a PHP method came back as `def hello()` — wrong for the eight of nine
/// Tier-1 languages that are not Python, and misleading to an agent about
/// to call `update_signature` with it.
pub(crate) fn declaration_keyword(entity_id: &str) -> &'static str {
    let path = entity_id.split("::").next().unwrap_or("");
    let ext = path.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    match ext.as_str() {
        "py" | "pyi" => "def",
        "rs" => "fn",
        "go" => "func",
        "php" => "function",
        "js" | "mjs" | "cjs" | "jsx" | "ts" | "tsx" => "function",
        "rb" => "def",
        "kt" | "kts" | "swift" => "fun",
        "lua" => "function",
        "ex" | "exs" => "def",
        // C, C++, Java, C# and friends write the return type instead of a
        // keyword; an empty prefix is trimmed off below.
        _ => "",
    }
}

/// Does the projection know this entity id, under any kind?
///
/// Cheaper than the `entity_ref_to_dict(...).is_none()` this replaced, which
/// built a full PyDict — parameters, spans, decorators — only to drop it.
pub(crate) fn entity_exists(snap: &ProjectedGraph, entity_id: &str) -> bool {
    snap.functions.contains_key(entity_id)
        || snap.classes.contains_key(entity_id)
        || snap.modules.contains_key(entity_id)
        || snap.imports.contains_key(entity_id)
        || snap.constants.contains_key(entity_id)
        || snap.type_aliases.contains_key(entity_id)
        || snap.routes.contains_key(entity_id)
}

/// Classify a call-graph id with no concept row (pure half of the R2-1
/// fallback; unit-tested below without needing a Python interpreter).
///
/// `external::{name}` covers builtins, third-party imports, and Issue-9
/// re-export-chain targets alike -- all "outside the indexed project".
/// Anything else without a concept row is a symbolic heuristic target
/// (`Date::now`-style) the resolver invented, reported as `unresolved`.
pub(crate) fn unresolved_ref_kind(entity_id: &str) -> &'static str {
    if let Some(name) = entity_id.strip_prefix("external::") {
        if crate::resolve::orchestrator::is_python_builtin(name) {
            "builtin"
        } else {
            "external"
        }
    } else {
        "unresolved"
    }
}

//! Small helpers shared by the moved text renderers.
//!
//! `friendly_entity_id` and `display_file` are the port helpers the renderers
//! print ids and paths with. They lived in the facade's `port.rs`; the
//! renderers moved to the engine, so the helpers did too, and `port.rs` now
//! delegates (one implementation, two callers).

use serde_json::Value;

use crate::render_remaining::{py_str, py_type, truthy};

/// `friendly_entity_id` (`ops.py:201`): slash-normalised, no leading `./`.
pub fn friendly_entity_id(entity_id: &str) -> String {
    let friendly = entity_id.replace('\\', "/");
    friendly.strip_prefix("./").unwrap_or(&friendly).to_string()
}

/// `display_file`: the first non-empty of `file_path`, `file`, `path`, else
/// the file head of the id, else `?`.
pub fn display_file(value: &Value) -> Result<String, String> {
    let Value::Object(map) = value else {
        return Err(format!(
            "AttributeError: '{}' object has no attribute 'get'",
            py_type(value)
        ));
    };
    for key in ["file_path", "file", "path"] {
        if let Some(found) = map.get(key) {
            if truthy(found) {
                return Ok(py_str(found));
            }
        }
    }
    let id = map
        .get("id")
        .or_else(|| map.get("entity_id"))
        .map(py_str)
        .unwrap_or_default();
    if let Some((file, _)) = id.split_once("::") {
        return Ok(file.to_string());
    }
    Ok("?".to_string())
}

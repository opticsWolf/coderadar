//! Compact text helpers shared by the Rust CLI and MCP tools.
//!
//! The full text surface lives in `core_indexer::render_data` and
//! `core_indexer::render_remaining`; these four helpers are the shared
//! CLI-side fallbacks.

use serde_json::Value;

/// Reindex report.
pub fn reindex(result: &Value) -> String {
    let mut lines = vec!["## Reindex".to_string(), String::new()];
    for key in ["files_indexed", "entities_extracted", "extraction_failures"] {
        if let Some(value) = result.get(key) {
            lines.push(format!("- {}: {value}", key.replace('_', " ")));
        }
    }
    lines.join("\n")
}

/// Compact text for the analysis tables added in unit 6.
pub fn rows(rows: &[Value]) -> String {
    if rows.is_empty() {
        return "No findings.".to_string();
    }
    let mut lines = vec![format!("{} result(s)", rows.len())];
    for row in rows {
        lines.push(serde_json::to_string(row).unwrap_or_else(|_| "unprintable result".to_string()));
    }
    lines.join("\n")
}

/// Generic JSON text for one structured result.
pub fn json_text(value: &Value) -> String {
    serde_json::to_string_pretty(value).unwrap_or_default()
}

/// Text form of a raw blob lookup.
pub fn blob(value: &Value) -> String {
    match value {
        Value::Null => "No blob at that digest.".to_string(),
        Value::Object(map) => match map.get("$bytes") {
            Some(Value::Array(bytes)) => format!("{} byte(s)", bytes.len()),
            _ => json_text(value),
        },
        _ => json_text(value),
    }
}

//! Typed errors crossing the OKFgraph bridge.
//!
//! The wire contract keeps OKFgraph's closed error set (`BAD_VALUE`,
//! `MISSING_PARAM`, `OKF_UNAVAILABLE`, ...). `OKF_UNAVAILABLE` is CodeRadar's
//! own code for "no live `okf serve` owner was discovered for the configured
//! database"; it always carries the remedy naming `okf serve` and the
//! configured DB path.

use std::collections::BTreeMap;
use std::path::Path;

use serde_json::Value;

/// An error returned by the OKFgraph bridge.
#[derive(Debug, Clone, PartialEq)]
pub struct BridgeError {
    pub code: String,
    pub message: String,
    pub op: Option<String>,
    pub fields: BTreeMap<String, Value>,
    pub remedy: Option<String>,
    pub data: Option<Value>,
}

impl BridgeError {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            op: None,
            fields: BTreeMap::new(),
            remedy: None,
            data: None,
        }
    }

    /// No live `okf serve` owner could be reached for `db_path`.
    pub fn unavailable(db_path: &Path, detail: impl Into<String>) -> Self {
        let detail = detail.into();
        let db = db_path.display();
        let mut err = Self::new(
            "OKF_UNAVAILABLE",
            format!("no live OKFgraph owner is serving {db}: {detail}"),
        );
        err.remedy = Some(format!(
            "start the single-writer owner with `okf --db-path {db} serve` (or set [okfgraph] url to a running `okf serve`)"
        ));
        err.fields
            .insert("db_path".to_string(), Value::String(db.to_string()));
        err
    }

    pub fn from_okf(error: &okfgraph::error::OkfError) -> Self {
        Self {
            code: error.code.clone(),
            message: error.message.clone(),
            op: error.op.clone(),
            fields: error.fields.clone(),
            remedy: error.remedy.clone(),
            data: error.data.clone(),
        }
    }

    pub fn with_op(mut self, op: impl Into<String>) -> Self {
        self.op = Some(op.into());
        self
    }

    pub fn with_field(mut self, key: impl Into<String>, value: Value) -> Self {
        self.fields.insert(key.into(), value);
        self
    }

    pub fn with_remedy(mut self, remedy: impl Into<String>) -> Self {
        self.remedy = Some(remedy.into());
        self
    }

    /// Whether the request itself is wrong (maps to `InvalidRequest` /
    /// `ValueError` on the existing CodeRadar surfaces).
    pub fn is_user_error(&self) -> bool {
        matches!(
            self.code.as_str(),
            "BAD_VALUE"
                | "MISSING_PARAM"
                | "CONFIG_INVALID"
                | "LINT_ERRORS"
                | "UNKNOWN_CONCEPT"
                | "UNKNOWN_ASSET"
                | "NOT_RECOVERABLE"
        )
    }

    /// Whether the bridge could not reach a usable owner. Only these errors
    /// may trigger the explicit Macrame migration fallback.
    pub fn is_unavailable(&self) -> bool {
        matches!(
            self.code.as_str(),
            "OKF_UNAVAILABLE"
                | "EXTERNAL_UNAVAILABLE"
                | "SEARCH_UNAVAILABLE"
                | "CONTRACT_MISMATCH"
                | "AUTH_REQUIRED"
                | "DB_LOCKED"
                | "WRITE_LOCK_TIMEOUT"
        )
    }

    /// The message the existing CodeRadar error surfaces expect, including the
    /// error code when it is not a plain bad-value refusal.
    pub fn message_text(&self) -> String {
        if self.code == "BAD_VALUE" || self.code == "LINT_ERRORS" {
            self.message.clone()
        } else {
            format!("{}: {}", self.code, self.message)
        }
    }

    /// `InvalidRequest:` / `EngineError:`-prefixed string used by the Rust
    /// port and CLI layers.
    pub fn to_error_string(&self) -> String {
        let prefix = if self.is_user_error() {
            "InvalidRequest"
        } else {
            "EngineError"
        };
        let mut text = format!("{prefix}: {}", self.message_text());
        if let Some(remedy) = &self.remedy {
            text.push_str("; remedy: ");
            text.push_str(remedy);
        }
        text
    }

    /// Compact JSON form for diagnostics/tests.
    pub fn to_json(&self) -> Value {
        let mut map = serde_json::Map::new();
        map.insert("code".to_string(), Value::String(self.code.clone()));
        map.insert("message".to_string(), Value::String(self.message.clone()));
        if let Some(op) = &self.op {
            map.insert("op".to_string(), Value::String(op.clone()));
        }
        if !self.fields.is_empty() {
            map.insert(
                "fields".to_string(),
                Value::Object(
                    self.fields
                        .iter()
                        .map(|(k, v)| (k.clone(), v.clone()))
                        .collect(),
                ),
            );
        }
        if let Some(remedy) = &self.remedy {
            map.insert("remedy".to_string(), Value::String(remedy.clone()));
        }
        if let Some(data) = &self.data {
            map.insert("data".to_string(), data.clone());
        }
        Value::Object(map)
    }
}

impl std::fmt::Display for BridgeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message_text())
    }
}

impl std::error::Error for BridgeError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unavailable_names_okf_serve_and_the_db_path() {
        let err = BridgeError::unavailable(Path::new("/tmp/project/okfgraph.db"), "no record");
        assert_eq!(err.code, "OKF_UNAVAILABLE");
        assert!(err.is_unavailable());
        assert!(!err.is_user_error());
        let text = err.to_error_string();
        assert!(text.starts_with("EngineError: OKF_UNAVAILABLE:"), "{text}");
        assert!(text.contains("okf serve"), "{text}");
        assert!(text.contains("okfgraph.db"), "{text}");
        assert!(err.remedy.as_deref().unwrap().contains("okf --db-path"));
    }

    #[test]
    fn bad_value_maps_to_invalid_request() {
        let err = BridgeError::new("BAD_VALUE", "body must be a string");
        assert!(err.is_user_error());
        assert_eq!(
            err.to_error_string(),
            "InvalidRequest: body must be a string"
        );
    }

    #[test]
    fn preserves_okf_fields_and_remedy() {
        let okf = okfgraph::error::OkfError::new("DIM_MISMATCH", "wrong width")
            .op("code_entities_search")
            .field("expected", serde_json::json!(512))
            .remedy("use 512 dimensions");
        let err = BridgeError::from_okf(&okf);
        assert_eq!(err.code, "DIM_MISMATCH");
        assert_eq!(err.op.as_deref(), Some("code_entities_search"));
        assert_eq!(err.fields.get("expected"), Some(&serde_json::json!(512)));
        assert_eq!(err.remedy.as_deref(), Some("use 512 dimensions"));
        assert!(!err.is_user_error());
        assert!(err.to_error_string().contains("use 512 dimensions"));
    }
}

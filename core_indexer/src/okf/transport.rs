//! HTTP transport for the OKFgraph `okf-ops/1` surface, plus a deterministic
//! in-process stub for tests.
//!
//! The production transport only uses `okfgraph`'s `client-blocking` feature:
//! it discovers a live `okf serve` owner or connects to an explicit URL and
//! sends `POST /ops/{op}`. It never opens or links OKFgraph's store.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Map, Value};

use super::error::BridgeError;

/// Default timeout for one bridge op call.
pub const DEFAULT_REQUEST_TIMEOUT: Duration = Duration::from_secs(60);
/// Timeout used when checking a discovery record's `/health`.
pub const DEFAULT_DISCOVER_TIMEOUT: Duration = Duration::from_millis(300);

/// The seam every OKFgraph op travels through.
pub trait OkfTransport: Send + Sync {
    fn call(&self, op: &str, params: &Map<String, Value>) -> Result<Value, BridgeError>;
    fn health(&self) -> Result<Value, BridgeError>;
}

/// Blocking HTTP transport backed by `okfgraph::client::blocking`.
pub struct HttpTransport {
    client: okfgraph::client::blocking::OpHttpClient,
}

impl HttpTransport {
    /// Discover the live owner of `db_path` via OKFgraph's discovery record
    /// and verify it with `/health` before accepting it.
    pub fn discover(
        db_path: &Path,
        discover_timeout: Duration,
        timeout: Duration,
    ) -> Result<Self, BridgeError> {
        let db = db_path.to_string_lossy();
        let client = okfgraph::client::blocking::connect(&db, discover_timeout, timeout)
            .ok_or_else(|| {
                BridgeError::unavailable(
                    db_path,
                    "no discovery record answered /health for this database",
                )
            })?;
        Ok(Self { client })
    }

    /// Connect to an explicit `okf serve` URL. `token_file`, when supplied,
    /// overrides the environment token; otherwise the client uses
    /// `OKFGRAPH_TOKEN` as OKFgraph's blocking client does.
    pub fn at_url(
        url: &str,
        token_file: Option<&Path>,
        timeout: Duration,
    ) -> Result<Self, BridgeError> {
        let mut client = okfgraph::client::blocking::OpHttpClient::with_timeout(url, timeout)
            .map_err(|error| BridgeError::from_okf(&error).with_op("connect"))?;
        if let Some(path) = token_file {
            let token = std::fs::read_to_string(path).map_err(|error| {
                BridgeError::new(
                    "CONFIG_INVALID",
                    format!(
                        "cannot read okfgraph token file {}: {error}",
                        path.display()
                    ),
                )
                .with_op("connect")
            })?;
            let token = token.trim().to_string();
            if token.is_empty() {
                return Err(BridgeError::new(
                    "CONFIG_INVALID",
                    format!("okfgraph token file {} is empty", path.display()),
                )
                .with_op("connect"));
            }
            client = client.with_token(Some(token));
        }
        Ok(Self { client })
    }
}

impl OkfTransport for HttpTransport {
    fn call(&self, op: &str, params: &Map<String, Value>) -> Result<Value, BridgeError> {
        use okfgraph::meta::ops::OpClient;
        <okfgraph::client::blocking::OpHttpClient as OpClient>::call(&self.client, op, params)
            .map_err(|error| BridgeError::from_okf(&error))
    }

    fn health(&self) -> Result<Value, BridgeError> {
        self.client
            .health()
            .map_err(|error| BridgeError::from_okf(&error))
    }
}

type StubHandler =
    Box<dyn Fn(&str, &Map<String, Value>) -> Result<Value, BridgeError> + Send + Sync>;

/// Deterministic in-process transport. Tests record every call (name and
/// parameters) and supply canned results or errors.
pub struct StubTransport {
    handler: StubHandler,
    calls: Mutex<Vec<(String, Map<String, Value>)>>,
    health: Mutex<Value>,
}

impl StubTransport {
    pub fn new<F>(handler: F) -> Arc<Self>
    where
        F: Fn(&str, &Map<String, Value>) -> Result<Value, BridgeError> + Send + Sync + 'static,
    {
        Arc::new(Self {
            handler: Box::new(handler),
            calls: Mutex::new(Vec::new()),
            health: Mutex::new(serde_json::json!({"ok": true, "contract": "okf-ops/1"})),
        })
    }

    pub fn with_health(self: &Arc<Self>, health: Value) -> Arc<Self> {
        *self.health.lock().expect("stub health lock") = health;
        Arc::clone(self)
    }

    /// Every recorded call as `(op, params)`.
    pub fn calls(&self) -> Vec<(String, Value)> {
        self.calls
            .lock()
            .expect("stub calls lock")
            .iter()
            .map(|(op, params)| (op.clone(), Value::Object(params.clone())))
            .collect()
    }

    /// Every recorded call as `(op, params)` maps.
    pub fn call_log(&self) -> Vec<(String, Map<String, Value>)> {
        self.calls.lock().expect("stub calls lock").clone()
    }

    pub fn op_names(&self) -> Vec<String> {
        self.calls
            .lock()
            .expect("stub calls lock")
            .iter()
            .map(|(op, _)| op.clone())
            .collect()
    }

    pub fn count(&self, op: &str) -> usize {
        self.calls
            .lock()
            .expect("stub calls lock")
            .iter()
            .filter(|(name, _)| name == op)
            .count()
    }

    pub fn last_params(&self, op: &str) -> Option<Map<String, Value>> {
        self.calls
            .lock()
            .expect("stub calls lock")
            .iter()
            .rev()
            .find(|(name, _)| name == op)
            .map(|(_, params)| params.clone())
    }

    pub fn params_for(&self, op: &str) -> Vec<Map<String, Value>> {
        self.calls
            .lock()
            .expect("stub calls lock")
            .iter()
            .filter(|(name, _)| name == op)
            .map(|(_, params)| params.clone())
            .collect()
    }
}

impl OkfTransport for StubTransport {
    fn call(&self, op: &str, params: &Map<String, Value>) -> Result<Value, BridgeError> {
        self.calls
            .lock()
            .expect("stub calls lock")
            .push((op.to_string(), params.clone()));
        (self.handler)(op, params)
    }

    fn health(&self) -> Result<Value, BridgeError> {
        Ok(self.health.lock().expect("stub health lock").clone())
    }
}

/// A simple stub that answers from a fixed op -> result table and returns
/// `OKF_UNAVAILABLE` for anything not listed. Useful for adapter parity tests.
pub fn table_stub(table: BTreeMap<String, Value>) -> Arc<StubTransport> {
    let table = Arc::new(Mutex::new(table));
    StubTransport::new(move |op, _params| {
        let guard = table.lock().expect("table lock");
        match guard.get(op) {
            Some(value) => Ok(value.clone()),
            None => Err(BridgeError::new(
                "OKF_UNAVAILABLE",
                format!("stub has no response for {op}"),
            )),
        }
    })
}

/// A transport that always fails as unavailable (for fallback tests).
pub fn unavailable_stub(db_path: &Path) -> Arc<StubTransport> {
    let db = PathBuf::from(db_path);
    StubTransport::new(move |_op, _params| {
        Err(BridgeError::unavailable(
            &db,
            "injected unavailable transport for test",
        ))
    })
}

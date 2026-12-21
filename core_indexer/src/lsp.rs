//! Pure-Rust persistent LSP client.
//!
//! This module owns the configuration surface shared by the CLI, MCP, Python
//! and typed Rust front ends plus a real `textDocument/definition` round-trip
//! when `[resolution.lsp] enabled = true`. Servers are keyed by
//! `(workspace, resolved command)`, kept warm, idled out, and cached by
//! `(path, line, col, content_hash, command, language_id)`.
//!
//! Phase 1 additions: shared extension/alias routing with per-document
//! `languageId`, explicit `LSPConfig`/root entry points, per-server locking,
//! monotonic document versions, LRU `didClose`, expired-cache pruning,
//! percent-encoded file URIs and normalized `Location`/`LocationLink` results.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
#[cfg(windows)]
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex, OnceLock, TryLockError};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

/// Cap on documents kept open in one language server. Reaching it evicts the
/// least recently used URI with `textDocument/didClose` before opening another.
const MAX_OPEN_DOCUMENTS: usize = 64;

#[derive(Debug)]
struct OpenDocument {
    language_id: String,
    version: i64,
    last_used: u64,
}

struct ManagedServer {
    child: Child,
    stdin: ChildStdin,
    inbox: Receiver<Result<Value, String>>,
    next_id: i64,
    documents: HashMap<String, OpenDocument>,
    next_document_tick: u64,
    max_open_documents: usize,
}
impl Drop for ManagedServer {
    fn drop(&mut self) {
        let id = self.next_id;
        let _ = self.write_message(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "shutdown",
            "params": null,
        }));
        let _ = self.notify("exit", Value::Null);
        let _ = self.stdin.flush();
        self.terminate();
    }
}
/// Build the process described by a configured command string.
///
/// Commands are shell-expanded so quotes, environment variables, and npm's
/// Windows `.cmd` shims behave the way the Python configuration intends.
fn shell_command(command: &str) -> Command {
    #[cfg(windows)]
    {
        let mut cmd = Command::new("cmd.exe");
        // `.arg(command)` would quote/escape the embedded quotes with MSVC
        // rules that cmd.exe does not parse, so script and log paths with
        // spaces arrive with literal quote characters. Append the command
        // line raw after `/C` instead.
        cmd.args(["/D", "/S"]);
        cmd.raw_arg(format!("/C {command}"));
        cmd
    }
    #[cfg(not(windows))]
    {
        let mut cmd = Command::new("/bin/sh");
        cmd.args(["-c", command]);
        cmd
    }
}

/// Read one framed JSON-RPC message from a language server's stdout.
fn read_message(reader: &mut BufReader<ChildStdout>) -> Result<Value, String> {
    let mut length = None;
    loop {
        let mut line = String::new();
        let read = reader
            .read_line(&mut line)
            .map_err(|e| format!("EngineError: LSP read: {e}"))?;
        if read == 0 {
            return Err("EngineError: LSP server closed stdout".to_string());
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            break;
        }
        if let Some(value) = trimmed.strip_prefix("Content-Length:") {
            length = value.trim().parse::<usize>().ok();
        }
    }
    let length = length.ok_or_else(|| "EngineError: LSP response has no length".to_string())?;
    let mut body = vec![0u8; length];
    reader
        .read_exact(&mut body)
        .map_err(|e| format!("EngineError: LSP read: {e}"))?;
    serde_json::from_slice(&body).map_err(|e| format!("EngineError: LSP JSON: {e}"))
}

impl ManagedServer {
    fn spawn(command: &str, root: &std::path::Path, timeout: Duration) -> Result<Self, String> {
        let mut cmd = shell_command(command);
        cmd.current_dir(root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut child = cmd
            .spawn()
            .map_err(|error| format!("EngineError: cannot start LSP {command:?}: {error}"))?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| "EngineError: LSP stdin unavailable".to_string())?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "EngineError: LSP stdout unavailable".to_string())?;
        let (tx, inbox) = mpsc::channel();
        std::thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            loop {
                match read_message(&mut reader) {
                    Ok(message) => {
                        if tx.send(Ok(message)).is_err() {
                            break;
                        }
                    }
                    Err(error) => {
                        let _ = tx.send(Err(error));
                        break;
                    }
                }
            }
        });
        let mut server = Self {
            child,
            stdin,
            inbox,
            next_id: 1,
            documents: HashMap::new(),
            next_document_tick: 0,
            max_open_documents: MAX_OPEN_DOCUMENTS,
        };
        if let Err(error) = server.request(
            "initialize",
            json!({
                "processId": std::process::id(),
                "rootUri": Some(file_uri(root)),
                "capabilities": {},
            }),
            timeout,
        ) {
            server.terminate();
            return Err(error);
        }
        if let Err(error) = server.notify("initialized", json!({})) {
            server.terminate();
            return Err(error);
        }
        Ok(server)
    }

    fn write_message(&mut self, value: &Value) -> Result<(), String> {
        let body = serde_json::to_vec(value).map_err(|e| format!("EngineError: {e}"))?;
        write!(self.stdin, "Content-Length: {}\r\n\r\n", body.len())
            .map_err(|e| format!("EngineError: LSP write: {e}"))?;
        self.stdin
            .write_all(&body)
            .map_err(|e| format!("EngineError: LSP write: {e}"))?;
        self.stdin
            .flush()
            .map_err(|e| format!("EngineError: LSP write: {e}"))
    }

    fn notify(&mut self, method: &str, params: Value) -> Result<(), String> {
        self.write_message(&json!({
            "jsonrpc": "2.0",
            "method": method,
            "params": params,
        }))
    }

    fn terminate(&mut self) {
        #[cfg(windows)]
        {
            // Shell-expanded commands spawn a `cmd.exe` parent; killing only
            // that parent can leave the language server holding the stdout
            // pipe. End the whole tree first.
            let pid = self.child.id().to_string();
            let _ = Command::new("taskkill")
                .args(["/T", "/F", "/PID", &pid])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }

    /// Keep one document synchronized with full-text `didChange` updates.
    ///
    /// Versions are monotonic per URI; the open-document map is an LRU capped
    /// at `max_open_documents`, and eviction sends `textDocument/didClose`.
    fn sync_document(&mut self, uri: &str, language_id: &str, text: &str) -> Result<(), String> {
        self.next_document_tick = self.next_document_tick.wrapping_add(1);
        let tick = self.next_document_tick;
        if let Some(document) = self.documents.get(uri) {
            if document.language_id == language_id {
                let version = document.version + 1;
                let last_version = document.version;
                self.notify(
                    "textDocument/didChange",
                    json!({
                        "textDocument": { "uri": uri, "version": version },
                        "contentChanges": [{ "text": text }],
                    }),
                )?;
                let document = self
                    .documents
                    .get_mut(uri)
                    .expect("document remained open during didChange");
                document.version = last_version + 1;
                document.last_used = tick;
                return Ok(());
            }
            // A URI reopened under a different languageId must be closed first
            // so the server accepts the new mode.
            self.notify(
                "textDocument/didClose",
                json!({ "textDocument": { "uri": uri } }),
            )?;
            self.documents.remove(uri);
        }
        let capacity = self.max_open_documents.max(1);
        while self.documents.len() >= capacity {
            let Some(oldest_uri) = self
                .documents
                .iter()
                .min_by_key(|(_, document)| document.last_used)
                .map(|(uri, _)| uri.clone())
            else {
                break;
            };
            self.notify(
                "textDocument/didClose",
                json!({ "textDocument": { "uri": oldest_uri } }),
            )?;
            self.documents.remove(&oldest_uri);
        }
        self.notify(
            "textDocument/didOpen",
            json!({
                "textDocument": {
                    "uri": uri,
                    "languageId": language_id,
                    "version": 1,
                    "text": text,
                }
            }),
        )?;
        self.documents.insert(
            uri.to_string(),
            OpenDocument {
                language_id: language_id.to_string(),
                version: 1,
                last_used: tick,
            },
        );
        Ok(())
    }

    /// Close one open document if present, sending `textDocument/didClose`.
    fn close_document(&mut self, uri: &str) -> Result<(), String> {
        if self.documents.remove(uri).is_some() {
            self.notify(
                "textDocument/didClose",
                json!({ "textDocument": { "uri": uri } }),
            )?;
        }
        Ok(())
    }

    fn request(&mut self, method: &str, params: Value, timeout: Duration) -> Result<Value, String> {
        let id = self.next_id;
        self.next_id += 1;
        self.write_message(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        }))?;
        loop {
            let message = match self.inbox.recv_timeout(timeout) {
                Ok(Ok(message)) => message,
                Ok(Err(error)) => return Err(error),
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    return Err("EngineError: LSP server disconnected".to_string());
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    // The caller decides whether a slow answer is transient;
                    // killing here would prevent the retry budget from ever
                    // recovering a busy language server.
                    return Err(format!(
                        "EngineError: LSP {method} timed out after {}ms",
                        timeout.as_millis()
                    ));
                }
            };
            // A server-to-client request carries both `method` and `id`.
            // Dropping it leaves the server waiting forever (rust-analyzer
            // registers capabilities and creates progress tokens before it
            // finishes loading), turning every later definition into a
            // timeout.
            if message.get("method").is_some() {
                if let Some(request_id) = message.get("id") {
                    let result = match message.get("method").and_then(Value::as_str) {
                        Some("workspace/configuration") => {
                            let items = message
                                .get("params")
                                .and_then(|params| params.get("items"))
                                .and_then(Value::as_array)
                                .map_or(0, Vec::len);
                            Value::Array(vec![Value::Null; items])
                        }
                        Some("workspace/applyEdit") => json!({
                            "applied": false,
                            "failureReason": "CodeRadar does not apply workspace edits",
                        }),
                        _ => Value::Null,
                    };
                    self.write_message(&json!({
                        "jsonrpc": "2.0",
                        "id": request_id.clone(),
                        "result": result,
                    }))?;
                }
                continue;
            }
            if message.get("id").and_then(Value::as_i64) == Some(id) {
                if let Some(error) = message.get("error") {
                    return Err(format!("EngineError: LSP {method}: {error}"));
                }
                return Ok(message.get("result").cloned().unwrap_or(Value::Null));
            }
        }
    }
}

/// One resolved language-server target for a document.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LspRoute {
    /// Key selected from `[resolution.lsp].servers`.
    pub config_key: String,
    /// Server command configured under `config_key`.
    pub command: String,
    /// Per-document `languageId` sent with `textDocument/didOpen`.
    pub language_id: String,
}

fn canonical_language(token: &str) -> Option<&'static str> {
    match token {
        "python" | "py" | "pyi" | "python3" => Some("python"),
        "rust" | "rs" => Some("rust"),
        "typescript" | "ts" => Some("typescript"),
        "tsx" => Some("tsx"),
        "javascript" | "js" | "mjs" | "cjs" => Some("javascript"),
        "jsx" | "javascriptreact" => Some("javascriptreact"),
        "c" => Some("c"),
        "cpp" | "c++" | "cxx" | "cc" => Some("cpp"),
        "h" | "hh" | "hpp" | "hxx" => Some("header"),
        "go" | "golang" => Some("go"),
        _ => None,
    }
}

fn hint_token(hint: &str) -> Option<String> {
    let trimmed = hint.trim().trim_matches('"');
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.contains('/') || lower.contains('\\') || lower.contains('.') {
        if let Some(extension) = Path::new(&lower).extension().and_then(|ext| ext.to_str()) {
            return Some(extension.to_string());
        }
        let stripped = lower.trim_start_matches('.');
        if !stripped.is_empty()
            && !stripped.contains('/')
            && !stripped.contains('\\')
            && !stripped.contains('.')
        {
            return Some(stripped.to_string());
        }
        return None;
    }
    Some(lower)
}

fn canonical_extension(canonical: &str) -> &'static str {
    match canonical {
        "python" => "py",
        "rust" => "rs",
        "typescript" => "ts",
        "tsx" => "tsx",
        "javascript" => "js",
        "javascriptreact" => "jsx",
        "c" => "c",
        "cpp" => "cpp",
        "header" => "h",
        "go" => "go",
        _ => "",
    }
}

fn is_known_extension(extension: &str) -> bool {
    matches!(
        extension,
        "py" | "pyi"
            | "rs"
            | "ts"
            | "tsx"
            | "js"
            | "jsx"
            | "mjs"
            | "cjs"
            | "c"
            | "cpp"
            | "cc"
            | "cxx"
            | "h"
            | "hh"
            | "hpp"
            | "hxx"
            | "go"
    )
}

fn route_known_extension(
    cfg: &crate::graph::LSPConfig,
    extension: &str,
    hint_canonical: Option<&str>,
) -> Option<LspRoute> {
    let (keys, fixed_language_id): (Vec<&'static str>, Option<&'static str>) = match extension {
        "py" | "pyi" => (vec!["python"], Some("python")),
        "rs" => (vec!["rust"], Some("rust")),
        "ts" => (vec!["typescript"], Some("typescript")),
        "tsx" => (vec!["typescript"], Some("typescriptreact")),
        "js" | "mjs" | "cjs" => {
            let keys = if hint_canonical == Some("typescript") {
                vec!["typescript", "javascript"]
            } else {
                vec!["javascript", "typescript"]
            };
            (keys, Some("javascript"))
        }
        "jsx" => {
            let keys = if hint_canonical == Some("typescript") {
                vec!["typescript", "javascript"]
            } else {
                vec!["javascript", "typescript"]
            };
            (keys, Some("javascriptreact"))
        }
        "c" => (vec!["c"], Some("c")),
        "cpp" | "cc" | "cxx" => (vec!["cpp"], Some("cpp")),
        "h" | "hh" | "hpp" | "hxx" => {
            let keys = if hint_canonical == Some("c") {
                vec!["c", "cpp"]
            } else {
                vec!["cpp", "c"]
            };
            (keys, None)
        }
        "go" => (vec!["go"], Some("go")),
        _ => return None,
    };
    let config_key = keys
        .into_iter()
        .find(|key| cfg.servers.contains_key(*key))?;
    let command = cfg.servers.get(config_key)?.clone();
    let language_id = fixed_language_id
        .map(str::to_string)
        .unwrap_or_else(|| config_key.to_string());
    Some(LspRoute {
        config_key: config_key.to_string(),
        command,
        language_id,
    })
}

fn route_direct_key(cfg: &crate::graph::LSPConfig, key: &str) -> Option<LspRoute> {
    let command = cfg.servers.get(key)?.clone();
    Some(LspRoute {
        config_key: key.to_string(),
        command,
        language_id: key.to_string(),
    })
}

/// Shared routing table for graph resolution and every LSP front door.
///
/// Path extension determines the per-document `languageId` and default config
/// key; the `language` hint accepts a config key, common aliases (`py`, `rs`,
/// `ts`, `tsx`, `js`, `jsx`, `c++`, `cxx`) or a file path/extension. JavaScript
/// and JSX fall back to `typescript` unless an explicit `javascript` key is
/// configured; C/C++ headers share `clangd` with `cpp` as the fallback key
/// and `c` only when explicitly hinted.
pub fn resolve_route(
    cfg: &crate::graph::LSPConfig,
    language: &str,
    path: &Path,
) -> Option<LspRoute> {
    let token = hint_token(language);
    let hint_canonical = token.as_deref().and_then(canonical_language);
    if let Some(extension) = path
        .extension()
        .and_then(|ext| ext.to_str())
        .map(str::to_ascii_lowercase)
    {
        if is_known_extension(&extension) {
            return route_known_extension(cfg, &extension, hint_canonical);
        }
        if let Some(route) = route_direct_key(cfg, &extension) {
            return Some(route);
        }
    }
    if let Some(canonical) = hint_canonical {
        let extension = canonical_extension(canonical);
        if is_known_extension(extension) {
            if let Some(route) = route_known_extension(cfg, extension, hint_canonical) {
                return Some(route);
            }
        }
    }
    token.as_deref().and_then(|key| route_direct_key(cfg, key))
}

/// Resolve a file path with no caller language hint.
pub fn resolve_route_for_path(cfg: &crate::graph::LSPConfig, path: &Path) -> Option<LspRoute> {
    resolve_route(cfg, "", path)
}

fn normalize_location(item: &Value) -> Value {
    if item.get("uri").is_some() && item.get("range").is_some() {
        return item.clone();
    }
    if let Some(uri) = item.get("targetUri") {
        let range = item
            .get("targetSelectionRange")
            .or_else(|| item.get("targetRange"))
            .cloned()
            .unwrap_or(Value::Null);
        return json!({
            "uri": uri,
            "range": range,
        });
    }
    item.clone()
}

/// First definition from an LSP result as a normalized `Location`, or null.
fn first_location(result: &Value) -> Value {
    match result {
        Value::Array(rows) => rows.first().map(normalize_location).unwrap_or(Value::Null),
        Value::Object(_) => normalize_location(result),
        _ => Value::Null,
    }
}

struct ServerSlot {
    server: Mutex<ManagedServer>,
    last_activity_ms: AtomicU64,
}

impl ServerSlot {
    fn new(server: ManagedServer) -> Self {
        Self {
            server: Mutex::new(server),
            last_activity_ms: AtomicU64::new(activity_ms()),
        }
    }

    fn touch(&self) {
        self.last_activity_ms
            .store(activity_ms(), Ordering::Relaxed);
    }
}

fn activity_ms() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START
        .get_or_init(Instant::now)
        .elapsed()
        .as_millis()
        .min(u64::MAX as u128) as u64
}

fn lock_unpoisoned<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[derive(Default)]
struct Pools {
    servers: Mutex<HashMap<String, Arc<ServerSlot>>>,
    cache: Mutex<HashMap<String, (Instant, Value)>>,
}

impl Pools {
    fn cache_get(&self, cache_key: &str, ttl_secs: u64, now: Instant) -> Option<Value> {
        let mut cache = lock_unpoisoned(&self.cache);
        let ttl = Duration::from_secs(ttl_secs);
        cache.retain(|_, (stamp, _)| now.duration_since(*stamp) < ttl);
        cache.get(cache_key).map(|(_, value)| value.clone())
    }

    fn cache_insert(&self, cache_key: String, now: Instant, value: Value) {
        lock_unpoisoned(&self.cache).insert(cache_key, (now, value));
    }

    fn evict_idle(&self, idle: Duration) {
        let idle_ms = idle.as_millis().min(u64::MAX as u128) as u64;
        let now = activity_ms();
        let removed: Vec<Arc<ServerSlot>> = {
            let mut servers = lock_unpoisoned(&self.servers);
            let mut removed = Vec::new();
            servers.retain(|_, slot| {
                let idle_for = now.saturating_sub(slot.last_activity_ms.load(Ordering::Relaxed));
                if idle_for < idle_ms {
                    return true;
                }
                match slot.server.try_lock() {
                    Ok(_) | Err(TryLockError::Poisoned(_)) => {
                        removed.push(Arc::clone(slot));
                        false
                    }
                    Err(TryLockError::WouldBlock) => true,
                }
            });
            removed
        };
        drop(removed);
    }

    fn evict_all(&self) {
        let removed: Vec<Arc<ServerSlot>> = {
            let mut servers = lock_unpoisoned(&self.servers);
            servers.drain().map(|(_, slot)| slot).collect()
        };
        drop(removed);
    }

    fn server_for(
        &self,
        command: &str,
        workspace: &Path,
        timeout: Duration,
    ) -> Result<Arc<ServerSlot>, String> {
        let workspace_key = crate::engine::root_key(workspace);
        let key = format!("{workspace_key}\n{command}");
        {
            let servers = lock_unpoisoned(&self.servers);
            if let Some(slot) = servers.get(&key) {
                slot.touch();
                return Ok(Arc::clone(slot));
            }
        }
        let server = ManagedServer::spawn(command, workspace, timeout)?;
        let slot = Arc::new(ServerSlot::new(server));
        let mut servers = lock_unpoisoned(&self.servers);
        if let Some(existing) = servers.get(&key) {
            let existing = Arc::clone(existing);
            existing.touch();
            drop(servers);
            drop(slot);
            return Ok(existing);
        }
        servers.insert(key, Arc::clone(&slot));
        Ok(slot)
    }

    fn definition(
        &self,
        cfg: &crate::graph::LSPConfig,
        language: &str,
        workspace: &Path,
        path: &Path,
        line: u32,
        column: u32,
    ) -> Result<Option<Value>, String> {
        if !cfg.enabled {
            return Ok(None);
        }
        let Some(route) = resolve_route(cfg, language, path) else {
            return Ok(None);
        };
        // A zero timeout would make every request fail immediately rather than
        // block forever, so keep it at one millisecond.
        let timeout = Duration::from_millis(cfg.timeout_ms.max(1));
        let joined = if path.is_absolute() {
            path.to_path_buf()
        } else {
            workspace.join(path)
        };
        // Language servers expect absolute URIs. Resolve a relative workspace
        // path before the URI is built so Windows drives are not rewritten as
        // filesystem-root paths.
        let absolute =
            crate::fs::strip_verbatim_prefix(std::fs::canonicalize(&joined).unwrap_or(joined));
        let text = std::fs::read_to_string(&absolute)
            .map_err(|e| format!("EngineError: LSP source {}: {e}", absolute.display()))?;
        let hash = content_hash(&text);
        let cache_key = format!(
            "{}:{}:{}:{}:{}:{}",
            absolute.display(),
            line,
            column,
            hash,
            route.command,
            route.language_id
        );
        let now = Instant::now();
        if let Some(value) = self.cache_get(&cache_key, cfg.result_ttl_s, now) {
            return Ok(Some(value));
        }
        self.evict_idle(Duration::from_secs(cfg.idle_timeout_s));
        let slot = self.server_for(&route.command, workspace, timeout)?;
        slot.touch();
        let mut server = lock_unpoisoned(&slot.server);
        // A freshly spawned server may answer null while it is still loading
        // its workspace. Only that first lookup gets the null retry budget;
        // every later "no definition" is an answer, not a 20-second wait.
        let warming = server.documents.is_empty();
        let uri = file_uri(&absolute);
        server.sync_document(&uri, &route.language_id, &text)?;
        let params = json!({
            "textDocument": { "uri": uri },
            "position": { "line": line, "character": column },
        });
        // rust-analyzer loads Cargo metadata after initialize; an immediate
        // definition can legitimately be null, an empty array, or a transient
        // `-32801 content modified` before that work finishes. A per-request
        // timeout can also fire while the server is busy. Retry all four
        // until a location appears or the overall budget expires; the budget
        // is what makes a server that never answers an error, not a hang.
        let budget = Duration::from_millis(cfg.timeout_ms.saturating_mul(4).max(10_000));
        let deadline = Instant::now() + budget;
        let mut attempt = server.request("textDocument/definition", params.clone(), timeout);
        let mut location = Value::Null;
        let mut transient_error = None;
        loop {
            match attempt {
                Ok(result) => {
                    let candidate = first_location(&result);
                    if !candidate.is_null() {
                        // typescript-language-server answers its first
                        // definition while tsserver is still loading the
                        // project: the result is then the import binding in
                        // the source file (a same-file non-null location).
                        // Treat that as warming and retry until the project
                        // resolves it or the retry budget expires.
                        if warming
                            && is_script_language_id(&route.language_id)
                            && is_provisional_script_definition(&candidate, &absolute, &text)
                        {
                            location = candidate;
                        } else {
                            location = candidate;
                            transient_error = None;
                            break;
                        }
                    } else if !warming {
                        transient_error = None;
                        break;
                    }
                }
                Err(error) if error.contains("content modified") || error.contains("timed out") => {
                    transient_error = Some(error);
                }
                Err(error) => return Err(error),
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            std::thread::sleep(Duration::from_millis(250).min(remaining));
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            attempt = server.request(
                "textDocument/definition",
                params.clone(),
                timeout.min(remaining),
            );
        }
        if location.is_null() {
            if let Some(error) = transient_error {
                server.terminate();
                return Err(error);
            }
        }
        drop(server);
        self.cache_insert(cache_key, now, location.clone());
        slot.touch();
        Ok(if location.is_null() {
            None
        } else {
            Some(location)
        })
    }

    fn close_file(&self, cfg: &crate::graph::LSPConfig, workspace: &Path, path: &Path) {
        let Some(route) = resolve_route(cfg, "", path) else {
            return;
        };
        let workspace_key = crate::engine::root_key(workspace);
        let key = format!("{workspace_key}\n{}", route.command);
        let slot = {
            let servers = lock_unpoisoned(&self.servers);
            servers.get(&key).cloned()
        };
        let Some(slot) = slot else {
            return;
        };
        let joined = if path.is_absolute() {
            path.to_path_buf()
        } else {
            workspace.join(path)
        };
        let absolute =
            crate::fs::strip_verbatim_prefix(std::fs::canonicalize(&joined).unwrap_or(joined));
        let uri = file_uri(&absolute);
        let mut server = lock_unpoisoned(&slot.server);
        let _ = server.close_document(&uri);
    }

    #[allow(clippy::too_many_arguments)]
    fn override_edge(
        &self,
        cfg: &crate::graph::LSPConfig,
        language: &str,
        workspace: &Path,
        path: &Path,
        line: u32,
        column: u32,
        confidence: f32,
    ) -> Result<Option<Value>, String> {
        if !should_override_with(cfg, confidence) {
            return Ok(None);
        }
        let Some(location) = self.definition(cfg, language, workspace, path, line, column)? else {
            return Ok(None);
        };
        if location.is_null() {
            return Ok(None);
        }
        Ok(Some(json!({
            "uri": location.get("uri").cloned().unwrap_or(Value::Null),
            "range": location.get("range").cloned().unwrap_or(Value::Null),
            "target_id": override_target_id(&location, path),
            "confidence": 1.0,
        })))
    }

    fn override_edges(
        &self,
        cfg: &crate::graph::LSPConfig,
        workspace: &Path,
        edges: &Value,
    ) -> Result<Value, String> {
        let rows = edges
            .as_array()
            .ok_or_else(|| "InvalidRequest: edges must be an array".to_string())?;
        let mut output = Vec::with_capacity(rows.len());
        let mut checked = 0usize;
        let mut applied = 0usize;
        for row in rows {
            let mut row = row.clone();
            let confidence = row.get("confidence").and_then(Value::as_f64).unwrap_or(0.0) as f32;
            if cfg.enabled && confidence < cfg.override_threshold {
                checked += 1;
                let language = row.get("language").and_then(Value::as_str).unwrap_or("");
                let file = row.get("file").and_then(Value::as_str).unwrap_or("");
                let line = row.get("line").and_then(Value::as_u64).unwrap_or(0) as u32;
                let column = row.get("column").and_then(Value::as_u64).unwrap_or(0) as u32;
                if let Some(overridden) = self.override_edge(
                    cfg,
                    language,
                    workspace,
                    Path::new(file),
                    line,
                    column,
                    confidence,
                )? {
                    if let Some(map) = row.as_object_mut() {
                        if let Some(target) = overridden.get("target_id").and_then(Value::as_str) {
                            map.insert("target_id".into(), json!(target));
                        }
                        map.insert("method".into(), json!("lsp"));
                        map.insert("provenance".into(), json!("lsp"));
                        map.insert("confidence".into(), json!(1.0));
                    }
                    applied += 1;
                }
            }
            output.push(row);
        }
        Ok(json!({
            "threshold": cfg.override_threshold,
            "checked": checked,
            "applied": applied,
            "edges": output,
        }))
    }
}

static POOLS: OnceLock<Pools> = OnceLock::new();

fn pools() -> &'static Pools {
    POOLS.get_or_init(Pools::default)
}

/// Per-project LSP context: owns its server pool, root and config snapshot.
///
/// The typed `coderadar::api::Project` keeps one context per active engine and
/// drops (or explicitly shuts down) it when switching projects or closing.
pub struct LspContext {
    root: PathBuf,
    config: crate::graph::LSPConfig,
    pools: Pools,
}

impl LspContext {
    /// Create a context whose pools are owned by this value.
    pub fn new(root: impl Into<PathBuf>, config: crate::graph::LSPConfig) -> Self {
        Self {
            root: crate::fs::strip_verbatim_prefix(root.into()),
            config,
            pools: Pools::default(),
        }
    }

    /// Canonical workspace root this context operates in.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Configuration snapshot bound to this context.
    pub fn config(&self) -> &crate::graph::LSPConfig {
        &self.config
    }

    /// Report the configured LSP surface without starting a server.
    pub fn status(&self) -> Value {
        status_for(&self.config)
    }

    /// Ask this context's own pool for a definition.
    pub fn definition(
        &self,
        language: &str,
        path: &Path,
        line: u32,
        column: u32,
    ) -> Result<Option<Value>, String> {
        self.pools
            .definition(&self.config, language, &self.root, path, line, column)
    }

    /// Apply the override threshold to graph-edge rows using this context.
    pub fn override_edges(&self, edges: &Value) -> Result<Value, String> {
        self.pools.override_edges(&self.config, &self.root, edges)
    }

    /// Close one document in this context's server (for deletions/eviction).
    pub fn close_file(&self, path: &Path) {
        self.pools.close_file(&self.config, &self.root, path);
    }

    /// Terminate every server owned by this context.
    pub fn shutdown(&self) {
        self.pools.evict_all();
    }
}

impl Drop for LspContext {
    fn drop(&mut self) {
        self.pools.evict_all();
    }
}

fn percent_encode_path(text: &str) -> String {
    let mut encoded = String::with_capacity(text.len());
    for byte in text.as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/' | b':' => {
                encoded.push(*byte as char);
            }
            _ => encoded.push_str(&format!("%{byte:02X}")),
        }
    }
    encoded
}

fn file_uri(path: &std::path::Path) -> String {
    let text = percent_encode_path(&path.to_string_lossy().replace('\\', "/"));
    if text.starts_with('/') {
        format!("file://{text}")
    } else {
        format!("file:///{text}")
    }
}

fn content_hash(text: &str) -> String {
    use std::hash::{Hash, Hasher};

    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut hasher);
    format!("{:016x}", hasher.finish())
}

fn is_script_language_id(language_id: &str) -> bool {
    matches!(
        language_id,
        "typescript" | "typescriptreact" | "javascript" | "javascriptreact"
    )
}

fn same_source_path(left: &Path, right: &Path) -> bool {
    #[cfg(windows)]
    {
        left.to_string_lossy()
            .eq_ignore_ascii_case(&right.to_string_lossy())
    }
    #[cfg(not(windows))]
    {
        left == right
    }
}

/// typescript-language-server can answer its first request with the imported
/// binding in the source file while tsserver is still loading the project.
/// Recognize that provisional result so `definition` retries instead of
/// returning the import declaration as the definition.
fn is_provisional_script_definition(
    location: &Value,
    source_path: &Path,
    source_text: &str,
) -> bool {
    let Some(uri) = location.get("uri").and_then(Value::as_str) else {
        return false;
    };
    let Some(target) = crate::mcp_runtime::uri_to_file_path(uri) else {
        return false;
    };
    if !same_source_path(&target, source_path) {
        return false;
    }
    let Some(line_index) = location
        .get("range")
        .and_then(|range| range.get("start"))
        .and_then(|start| start.get("line"))
        .and_then(Value::as_u64)
        .map(|line| line as usize)
    else {
        return false;
    };
    let lines: Vec<&str> = source_text.lines().collect();
    let Some(line) = lines.get(line_index) else {
        return false;
    };
    let trimmed = line.trim_start();
    if trimmed.starts_with("import ")
        || trimmed.starts_with("import{")
        || trimmed.starts_with("import\"")
        || trimmed.starts_with("import'")
    {
        return true;
    }
    if trimmed.contains("require(") {
        return true;
    }
    let specifier_line = !trimmed.is_empty()
        && (trimmed.ends_with(',')
            || trimmed
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '$' | ' ' | ',' | '*')));
    if specifier_line {
        let mut index = line_index;
        while index > 0 {
            index -= 1;
            let previous = lines[index].trim();
            if previous.starts_with("import ")
                || previous.starts_with("import{")
                || previous == "import"
            {
                return true;
            }
            if previous.ends_with(',') || previous.ends_with('{') {
                continue;
            }
            break;
        }
    }
    false
}

fn config() -> crate::graph::LSPConfig {
    crate::active_config().resolution.lsp.clone()
}

fn status_for(cfg: &crate::graph::LSPConfig) -> Value {
    let languages: Vec<Value> = cfg
        .servers
        .iter()
        .map(|(language, command)| {
            json!({
                "language": language,
                "command": command,
                "enabled": cfg.enabled,
            })
        })
        .collect();
    json!({
        "enabled": cfg.enabled,
        "result_ttl_s": cfg.result_ttl_s,
        "idle_timeout_s": cfg.idle_timeout_s,
        "timeout_ms": cfg.timeout_ms,
        "override_threshold": cfg.override_threshold,
        "languages": languages,
    })
}

/// The configured LSP surface, without starting any server.
pub fn status() -> Value {
    status_for(&config())
}

/// Whether a confidence is low enough to consult LSP for an explicit config.
pub fn should_override_with(cfg: &crate::graph::LSPConfig, confidence: f32) -> bool {
    cfg.enabled && confidence < cfg.override_threshold
}

/// Whether a graph edge's confidence is low enough to consult LSP.
///
/// The threshold comes from `[resolution.lsp].override_threshold`; disabled
/// configurations never override an edge.
pub fn should_override(confidence: f32) -> bool {
    should_override_with(&config(), confidence)
}

fn override_target_id(location: &Value, source: &std::path::Path) -> String {
    let target = location
        .get("uri")
        .and_then(Value::as_str)
        .and_then(crate::mcp_runtime::uri_to_file_path)
        .unwrap_or_else(|| source.to_path_buf());
    let start = location.get("range").and_then(|range| range.get("start"));
    let line = start
        .and_then(|pos| pos.get("line"))
        .and_then(Value::as_u64)
        .unwrap_or(0)
        .saturating_add(1);
    let column = start
        .and_then(|pos| pos.get("character"))
        .and_then(Value::as_u64)
        .unwrap_or(0)
        .saturating_add(1);
    format!("{}#{}:{}", target.display(), line, column)
}

/// Ask an explicit config/root for a definition.
///
/// # Errors
/// Returns an explicit message for spawn, protocol or server failures.
pub fn definition_with(
    cfg: &crate::graph::LSPConfig,
    language: &str,
    workspace: &Path,
    path: &Path,
    line: u32,
    column: u32,
) -> Result<Option<Value>, String> {
    if !cfg.enabled {
        return Ok(None);
    }
    pools().definition(cfg, language, workspace, path, line, column)
}

/// Apply an explicit config's threshold to one graph-edge position.
///
/// # Errors
/// Returns an explicit message for a spawn, protocol, or server failure. A
/// disabled config or a confidence at/above the threshold returns `None`
/// without starting a server.
#[allow(clippy::too_many_arguments)]
pub fn override_edge_with(
    cfg: &crate::graph::LSPConfig,
    language: &str,
    workspace: &Path,
    path: &Path,
    line: u32,
    column: u32,
    confidence: f32,
) -> Result<Option<Value>, String> {
    pools().override_edge(cfg, language, workspace, path, line, column, confidence)
}

/// Apply the configured threshold to one graph-edge position.
///
/// # Errors
/// Returns an explicit message for a spawn, protocol, or server failure. A
/// disabled config or a confidence at/above the threshold returns `None`
/// without starting a server.
pub fn override_edge(
    language: &str,
    workspace: &std::path::Path,
    path: &std::path::Path,
    line: u32,
    column: u32,
    confidence: f32,
) -> Result<Option<Value>, String> {
    override_edge_with(
        &config(),
        language,
        workspace,
        path,
        line,
        column,
        confidence,
    )
}

/// Apply an explicit config's threshold to a list of graph-edge rows.
///
/// # Errors
/// Returns `InvalidRequest` when `edges` is not an array, or the server error
/// when a checked lookup fails.
pub fn override_edges_with(
    cfg: &crate::graph::LSPConfig,
    workspace: &Path,
    edges: &Value,
) -> Result<Value, String> {
    pools().override_edges(cfg, workspace, edges)
}

/// Apply the configured threshold to a list of graph-edge rows.
///
/// Rows below the threshold are checked; a real definition rewrites
/// `target_id`, `method`, `provenance`, and `confidence` in place. Rows at or
/// above the threshold are returned untouched.
///
/// # Errors
/// Returns `InvalidRequest` when `edges` is not an array, or the server error
/// when a checked lookup fails.
pub fn override_edges(workspace: &std::path::Path, edges: &Value) -> Result<Value, String> {
    override_edges_with(&config(), workspace, edges)
}

/// Ask the configured server for a definition, or return `None` when disabled.
///
/// # Errors
/// Returns an explicit message for a spawn, protocol or server error. A
/// missing or stale server is never reported as "no definition".
pub fn definition(
    language: &str,
    workspace: &std::path::Path,
    path: &std::path::Path,
    line: u32,
    column: u32,
) -> Result<Option<Value>, String> {
    definition_with(&config(), language, workspace, path, line, column)
}

/// Parse the CLI `lsp` surface in the engine so the app stays thin.
pub fn cli(args: &[String], workspace: &std::path::Path) -> Result<Value, String> {
    match args.first().map(String::as_str) {
        Some("status") => Ok(status()),
        Some("definition") if args.len() >= 5 => {
            let line = args[3]
                .parse::<u32>()
                .map_err(|e| format!("InvalidRequest: {e}"))?;
            let column = args[4]
                .parse::<u32>()
                .map_err(|e| format!("InvalidRequest: {e}"))?;
            Ok(definition(
                &args[1],
                workspace,
                std::path::Path::new(&args[2]),
                line,
                column,
            )?
            .unwrap_or(Value::Null))
        }
        Some("override") if args.len() >= 6 => {
            let line = args[3]
                .parse::<u32>()
                .map_err(|e| format!("InvalidRequest: {e}"))?;
            let column = args[4]
                .parse::<u32>()
                .map_err(|e| format!("InvalidRequest: {e}"))?;
            let confidence = args[5]
                .parse::<f32>()
                .map_err(|e| format!("InvalidRequest: {e}"))?;
            Ok(override_edge(
                &args[1],
                workspace,
                std::path::Path::new(&args[2]),
                line,
                column,
                confidence,
            )?
            .unwrap_or(Value::Null))
        }
        _ => Err(
            "usage: lsp status | lsp definition LANGUAGE FILE LINE COL | lsp override LANGUAGE FILE LINE COL CONFIDENCE"
                .to_string(),
        ),
    }
}

/// Parse the MCP `coderadar_lsp_definition` arguments.
pub fn definition_args(workspace: &std::path::Path, args: &Value) -> Result<Value, String> {
    let language = args.get("language").and_then(Value::as_str).unwrap_or("");
    let path = args.get("path").and_then(Value::as_str).unwrap_or("");
    let line = args.get("line").and_then(Value::as_u64).unwrap_or(0) as u32;
    let column = args.get("column").and_then(Value::as_u64).unwrap_or(0) as u32;
    Ok(definition(
        language,
        workspace,
        std::path::Path::new(path),
        line,
        column,
    )?
    .unwrap_or(Value::Null))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};

    fn fake_server_script() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/fake_lsp.py")
    }

    fn python_executable() -> &'static str {
        static PYTHON: OnceLock<String> = OnceLock::new();
        PYTHON
            .get_or_init(|| {
                if let Ok(explicit) = std::env::var("CODERADAR_TEST_PYTHON") {
                    if !explicit.trim().is_empty() {
                        return explicit;
                    }
                }
                let candidates: &[&str] = if cfg!(windows) {
                    &["python", "python3"]
                } else {
                    &["python3", "python"]
                };
                for candidate in candidates {
                    let works = Command::new(candidate)
                        .arg("--version")
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .status()
                        .map(|status| status.success())
                        .unwrap_or(false);
                    if works {
                        return (*candidate).to_string();
                    }
                }
                panic!(
                    "python is required for the fake LSP server tests; set CODERADAR_TEST_PYTHON"
                );
            })
            .as_str()
    }

    fn shell_quote(arg: &str) -> String {
        #[cfg(windows)]
        {
            format!("\"{arg}\"")
        }
        #[cfg(not(windows))]
        {
            format!("'{}'", arg.replace('\'', "'\\''"))
        }
    }

    fn fake_command(mode: &str, log: &Path) -> String {
        format!(
            "{} {} --mode {} --log {}",
            python_executable(),
            shell_quote(&fake_server_script().to_string_lossy()),
            mode,
            shell_quote(&log.to_string_lossy())
        )
    }

    struct FakeFixture {
        _dir: tempfile::TempDir,
        workspace: PathBuf,
        source: PathBuf,
        log: PathBuf,
        mode: String,
    }

    impl FakeFixture {
        fn new(mode: &str) -> Self {
            let dir = tempfile::tempdir().expect("tempdir");
            let workspace = dir.path().join("workspace");
            std::fs::create_dir_all(&workspace).expect("workspace");
            let source = workspace.join("main.py");
            std::fs::write(&source, "# café 🚀\nprint('hi')\n").expect("source");
            let log = dir.path().join("fake lsp log.jsonl");
            Self {
                _dir: dir,
                workspace,
                source,
                log,
                mode: mode.to_string(),
            }
        }

        fn command(&self) -> String {
            fake_command(&self.mode, &self.log)
        }

        fn config(&self, ttl: u64, idle: u64, timeout_ms: u64) -> crate::graph::LSPConfig {
            let mut servers = std::collections::BTreeMap::new();
            servers.insert("python".to_string(), self.command());
            crate::graph::LSPConfig {
                enabled: true,
                result_ttl_s: ttl,
                idle_timeout_s: idle,
                timeout_ms,
                override_threshold: 0.90,
                servers,
            }
        }
    }

    fn read_log(path: &Path) -> Vec<Value> {
        std::fs::read_to_string(path)
            .unwrap_or_default()
            .lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect()
    }

    fn wait_for_log(path: &Path, label: &str, predicate: impl Fn(&[Value]) -> bool) -> Vec<Value> {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let entries = read_log(path);
            if predicate(&entries) {
                return entries;
            }
            if Instant::now() >= deadline {
                panic!("timed out waiting for {label}; log: {entries:#?}");
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    }

    fn methods<'a>(entries: &'a [Value], method: &str) -> Vec<&'a Value> {
        entries
            .iter()
            .filter(|entry| entry.get("method").and_then(Value::as_str) == Some(method))
            .collect()
    }

    fn started_pids(entries: &[Value]) -> Vec<u32> {
        entries
            .iter()
            .filter(|entry| entry.get("event").and_then(Value::as_str) == Some("started"))
            .filter_map(|entry| {
                entry
                    .get("pid")
                    .and_then(Value::as_u64)
                    .map(|pid| pid as u32)
            })
            .collect()
    }

    fn process_alive(pid: u32) -> bool {
        #[cfg(windows)]
        {
            let output = Command::new("tasklist")
                .args(["/FI", &format!("PID eq {pid}"), "/FO", "CSV", "/NH"])
                .output()
                .expect("tasklist");
            let pid = pid.to_string();
            String::from_utf8_lossy(&output.stdout).lines().any(|line| {
                line.split(',')
                    .nth(1)
                    .map(|cell| cell.trim().trim_matches('"') == pid)
                    .unwrap_or(false)
            })
        }
        #[cfg(not(windows))]
        {
            Command::new("kill")
                .args(["-0", &pid.to_string()])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .map(|status| status.success())
                .unwrap_or(false)
        }
    }

    fn assert_process_gone(pid: u32) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if !process_alive(pid) {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        panic!("fake LSP server process {pid} is still alive");
    }

    #[test]
    fn status_reports_defaults_without_spawning() {
        let value = status();
        assert_eq!(value["enabled"], false);
        let languages = value["languages"]
            .as_array()
            .expect("status languages array");
        let command = |key: &str| {
            languages
                .iter()
                .find(|row| row["language"] == key)
                .and_then(|row| row["command"].as_str())
        };
        assert_eq!(command("python"), Some("pyright-langserver --stdio"));
        assert_eq!(command("rust"), Some("rust-analyzer"));
        assert_eq!(
            command("typescript"),
            Some("typescript-language-server --stdio")
        );
        assert_eq!(command("go"), Some("gopls"));
    }

    #[test]
    fn disabled_config_does_not_override_low_confidence_edges() {
        assert!(!should_override(0.1));
        let result = override_edge(
            "python",
            std::path::Path::new("."),
            std::path::Path::new("missing.py"),
            0,
            0,
            0.1,
        );
        assert_eq!(result.expect("disabled override"), None);
    }

    #[test]
    fn override_edges_requires_an_array() {
        let error = override_edges(std::path::Path::new("."), &json!({}))
            .expect_err("object is not an edge list");
        assert!(error.contains("InvalidRequest"), "{error}");
    }

    #[test]
    fn definition_round_trip_records_requests_and_did_open() {
        let fixture = FakeFixture::new("location");
        let pools = Pools::default();
        let cfg = fixture.config(300, 60, 2000);
        let result = pools
            .definition(
                &cfg,
                "python",
                &fixture.workspace,
                Path::new("main.py"),
                1,
                2,
            )
            .expect("definition")
            .expect("location");
        assert_eq!(result["range"]["start"]["line"], 10);
        assert_eq!(result["range"]["start"]["character"], 4);

        let entries = wait_for_log(&fixture.log, "definition request", |entries| {
            methods(entries, "textDocument/definition").len() == 1
        });
        let initialize = methods(&entries, "initialize");
        assert_eq!(initialize.len(), 1);
        assert_eq!(initialize[0]["id"], 1);
        assert_eq!(
            initialize[0]["params"]["rootUri"],
            json!(file_uri(&fixture.workspace))
        );
        let initialized = methods(&entries, "initialized");
        assert_eq!(initialized.len(), 1);
        assert!(initialized[0].get("id").is_none());

        let did_open = methods(&entries, "textDocument/didOpen");
        assert_eq!(did_open.len(), 1);
        assert_eq!(
            did_open[0]["params"]["textDocument"]["languageId"],
            json!("python")
        );
        assert_eq!(did_open[0]["params"]["textDocument"]["version"], 1);
        assert_eq!(
            did_open[0]["params"]["textDocument"]["text"],
            json!("# café 🚀\nprint('hi')\n")
        );
        let definitions = methods(&entries, "textDocument/definition");
        assert_eq!(definitions[0]["id"], 2);
        assert_eq!(
            definitions[0]["params"]["position"],
            json!({"line": 1, "character": 2})
        );
        assert_eq!(
            result["uri"],
            definitions[0]["params"]["textDocument"]["uri"]
        );
    }

    #[test]
    fn definition_location_link_is_normalized_to_location() {
        let fixture = FakeFixture::new("locationlink");
        let pools = Pools::default();
        let cfg = fixture.config(300, 60, 2000);
        let result = pools
            .definition(
                &cfg,
                "python",
                &fixture.workspace,
                Path::new("main.py"),
                1,
                2,
            )
            .expect("definition")
            .expect("location link");
        assert!(result.get("targetUri").is_none());
        assert!(result
            .get("uri")
            .and_then(Value::as_str)
            .is_some_and(|uri| uri.ends_with("/main.py")));
        assert_eq!(result["range"]["start"]["line"], 12);
        assert_eq!(result["range"]["start"]["character"], 2);
    }

    #[test]
    fn server_requests_during_initialize_receive_responses() {
        let fixture = FakeFixture::new("handshake");
        let pools = Pools::default();
        let cfg = fixture.config(300, 60, 2000);
        let result = pools
            .definition(
                &cfg,
                "python",
                &fixture.workspace,
                Path::new("main.py"),
                0,
                0,
            )
            .expect("definition");
        assert!(result.is_some());

        let entries = wait_for_log(&fixture.log, "client responses", |entries| {
            let configuration = entries.iter().any(|entry| {
                entry.get("id") == Some(&json!(9001)) && entry.get("result").is_some()
            });
            let apply_edit = entries.iter().any(|entry| {
                entry.get("id") == Some(&json!(9002)) && entry.get("result").is_some()
            });
            configuration && apply_edit
        });
        let configuration = entries
            .iter()
            .find(|entry| entry.get("id") == Some(&json!(9001)))
            .expect("configuration response");
        assert_eq!(configuration["result"], json!([null, null]));
        let apply_edit = entries
            .iter()
            .find(|entry| entry.get("id") == Some(&json!(9002)))
            .expect("applyEdit response");
        assert_eq!(apply_edit["result"]["applied"], false);
        assert!(apply_edit["result"]["failureReason"]
            .as_str()
            .is_some_and(|reason| reason.contains("workspace edits")));
    }

    #[test]
    fn warming_null_retries_then_returns_location() {
        let fixture = FakeFixture::new("warming");
        let pools = Pools::default();
        let cfg = fixture.config(300, 60, 2000);
        let result = pools
            .definition(
                &cfg,
                "python",
                &fixture.workspace,
                Path::new("main.py"),
                0,
                0,
            )
            .expect("definition");
        assert!(result.is_some());
        let entries = wait_for_log(&fixture.log, "two definition attempts", |entries| {
            methods(entries, "textDocument/definition").len() == 2
        });
        assert_eq!(methods(&entries, "textDocument/definition").len(), 2);
    }

    #[test]
    fn transient_content_modified_retries_then_returns_location() {
        let fixture = FakeFixture::new("transient");
        let pools = Pools::default();
        let cfg = fixture.config(300, 60, 2000);
        let result = pools
            .definition(
                &cfg,
                "python",
                &fixture.workspace,
                Path::new("main.py"),
                0,
                0,
            )
            .expect("definition");
        assert!(result.is_some());
        let entries = wait_for_log(&fixture.log, "two definition attempts", |entries| {
            methods(entries, "textDocument/definition").len() == 2
        });
        assert_eq!(methods(&entries, "textDocument/definition").len(), 2);
    }

    #[test]
    fn request_timeout_is_reported_without_killing_server() {
        let fixture = FakeFixture::new("hang-definition");
        let command = fixture.command();
        let mut server =
            ManagedServer::spawn(&command, &fixture.workspace, Duration::from_millis(2000))
                .expect("spawn");
        let uri = file_uri(&fixture.source);
        let error = server
            .request(
                "textDocument/definition",
                json!({
                    "textDocument": {"uri": uri},
                    "position": {"line": 0, "character": 0},
                }),
                Duration::from_millis(120),
            )
            .expect_err("definition should time out");
        assert!(error.contains("timed out after 120ms"), "{error}");
        assert!(
            server.child.try_wait().expect("try_wait").is_none(),
            "a timed-out request must leave the server alive for retries"
        );
        server.terminate();
    }

    #[test]
    fn definition_surfaces_server_crash() {
        let fixture = FakeFixture::new("crash-on-definition");
        let pools = Pools::default();
        let cfg = fixture.config(300, 60, 2000);
        let error = pools
            .definition(
                &cfg,
                "python",
                &fixture.workspace,
                Path::new("main.py"),
                0,
                0,
            )
            .expect_err("crash must be an error, not a definition");
        assert!(
            error.contains("closed stdout") || error.contains("disconnected"),
            "{error}"
        );
        wait_for_log(&fixture.log, "definition before crash", |entries| {
            methods(entries, "textDocument/definition").len() == 1
        });
    }

    #[test]
    fn cache_hit_skips_request_and_ttl_zero_rechecks_with_did_change() {
        let fixture = FakeFixture::new("location");
        let pools = Pools::default();
        let cfg_hit = fixture.config(300, 60, 2000);
        let first = pools
            .definition(
                &cfg_hit,
                "python",
                &fixture.workspace,
                Path::new("main.py"),
                0,
                0,
            )
            .expect("first definition")
            .expect("location");
        wait_for_log(&fixture.log, "first definition", |entries| {
            methods(entries, "textDocument/definition").len() == 1
        });
        let second = pools
            .definition(
                &cfg_hit,
                "python",
                &fixture.workspace,
                Path::new("main.py"),
                0,
                0,
            )
            .expect("cached definition")
            .expect("location");
        assert_eq!(first, second);
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(
            methods(&read_log(&fixture.log), "textDocument/definition").len(),
            1,
            "a TTL cache hit must not send another request"
        );

        let cfg_expired = fixture.config(0, 60, 2000);
        assert_eq!(
            pools
                .definition(
                    &cfg_expired,
                    "python",
                    &fixture.workspace,
                    Path::new("main.py"),
                    0,
                    0,
                )
                .expect("rechecked definition"),
            Some(first)
        );
        let entries = wait_for_log(&fixture.log, "second definition", |entries| {
            methods(entries, "textDocument/definition").len() == 2
        });
        let did_change = methods(&entries, "textDocument/didChange");
        assert_eq!(did_change.len(), 1);
        assert_eq!(did_change[0]["params"]["textDocument"]["version"], 2);
        assert_eq!(
            did_change[0]["params"]["contentChanges"],
            json!([{"text": "# café 🚀\nprint('hi')\n"}])
        );
    }

    #[test]
    fn idle_eviction_terminates_child_and_respawns() {
        let fixture = FakeFixture::new("location");
        let pools = Pools::default();
        let cfg = fixture.config(300, 0, 2000);
        pools
            .definition(
                &cfg,
                "python",
                &fixture.workspace,
                Path::new("main.py"),
                0,
                0,
            )
            .expect("first definition");
        let entries = wait_for_log(&fixture.log, "first server start", |entries| {
            started_pids(entries).len() == 1
        });
        let first_pid = started_pids(&entries)[0];

        // A different position misses the result cache and lets the idle
        // retain pass drop the first server before the second is spawned.
        pools
            .definition(
                &cfg,
                "python",
                &fixture.workspace,
                Path::new("main.py"),
                1,
                0,
            )
            .expect("second definition");
        let entries = wait_for_log(&fixture.log, "second server start", |entries| {
            started_pids(entries).len() == 2
        });
        let pids = started_pids(&entries);
        assert_eq!(pids[0], first_pid);
        assert_ne!(pids[0], pids[1]);
        assert_process_gone(pids[0]);
        assert_eq!(methods(&entries, "initialize").len(), 2);

        drop(pools);
        assert_process_gone(pids[1]);
    }

    #[test]
    fn initialize_failure_cleans_up_child() {
        let fixture = FakeFixture::new("exit-on-start");
        let command = fixture.command();
        let error = ManagedServer::spawn(&command, &fixture.workspace, Duration::from_millis(2000))
            .err()
            .expect("server exits before initialize");
        assert!(!error.is_empty());
        let entries = wait_for_log(&fixture.log, "started event", |entries| {
            !started_pids(entries).is_empty()
        });
        assert_process_gone(started_pids(&entries)[0]);
    }

    fn route_config(keys: &[&str]) -> crate::graph::LSPConfig {
        let mut servers = std::collections::BTreeMap::new();
        for key in keys {
            servers.insert((*key).to_string(), format!("{key}-server"));
        }
        crate::graph::LSPConfig {
            enabled: true,
            result_ttl_s: 300,
            idle_timeout_s: 60,
            timeout_ms: 5000,
            override_threshold: 0.90,
            servers,
        }
    }

    fn assert_route(
        cfg: &crate::graph::LSPConfig,
        hint: &str,
        path: &str,
        config_key: &str,
        language_id: &str,
    ) {
        let route = resolve_route(cfg, hint, Path::new(path))
            .unwrap_or_else(|| panic!("no route for hint {hint:?} path {path:?}"));
        assert_eq!(route.config_key, config_key, "hint {hint:?} path {path:?}");
        assert_eq!(route.command, format!("{config_key}-server"));
        assert_eq!(
            route.language_id, language_id,
            "hint {hint:?} path {path:?}"
        );
    }

    #[test]
    fn routing_table_handles_aliases_js_fallback_and_headers() {
        let all = route_config(&[
            "python",
            "rust",
            "typescript",
            "javascript",
            "c",
            "cpp",
            "go",
        ]);
        assert_route(&all, "", "a.py", "python", "python");
        assert_route(&all, "py", "a.pyi", "python", "python");
        assert_route(&all, "rs", "a.rs", "rust", "rust");
        assert_route(&all, "", "a.ts", "typescript", "typescript");
        assert_route(&all, "tsx", "a.tsx", "typescript", "typescriptreact");
        // An explicit javascript key wins over the typescript fallback.
        assert_route(&all, "", "a.js", "javascript", "javascript");
        assert_route(&all, "", "a.mjs", "javascript", "javascript");
        assert_route(&all, "", "a.jsx", "javascript", "javascriptreact");
        assert_route(&all, "typescript", "a.js", "typescript", "javascript");
        assert_route(&all, "", "a.c", "c", "c");
        assert_route(&all, "", "a.cpp", "cpp", "cpp");
        assert_route(&all, "c++", "a.cc", "cpp", "cpp");
        assert_route(&all, "", "a.h", "cpp", "cpp");
        assert_route(&all, "c", "a.h", "c", "c");
        assert_route(&all, "", "a.hpp", "cpp", "cpp");
        assert_route(&all, "", "a.go", "go", "go");
        assert_route(
            &all,
            "src/app.tsx",
            "README",
            "typescript",
            "typescriptreact",
        );
        assert_route(&all, "cxx", "README", "cpp", "cpp");
        assert!(resolve_route(&all, "", Path::new("README")).is_none());

        // Without an explicit javascript key JS/JSX fall back to typescript.
        let fallback = route_config(&["python", "typescript"]);
        assert_route(&fallback, "", "a.js", "typescript", "javascript");
        assert_route(&fallback, "", "a.jsx", "typescript", "javascriptreact");
        assert_route(&fallback, "js", "a.js", "typescript", "javascript");

        // Header languageId follows the resolved fallback key.
        let only_c = route_config(&["c"]);
        assert_route(&only_c, "", "a.h", "c", "c");
        let only_cpp = route_config(&["cpp"]);
        assert_route(&only_cpp, "", "a.h", "cpp", "cpp");
    }

    #[test]
    fn uri_encoding_and_decode_round_trip() {
        assert_eq!(
            percent_encode_path("/tmp/a b/café #?.py"),
            "/tmp/a%20b/caf%C3%A9%20%23%3F.py"
        );
        let dir = tempfile::tempdir().expect("tempdir");
        let spaced = dir.path().join("dir with space");
        std::fs::create_dir_all(&spaced).expect("dir");
        let file = spaced.join("café #1.py");
        std::fs::write(&file, "print('ok')\n").expect("file");
        let uri = file_uri(&file);
        assert!(uri.contains("dir%20with%20space"), "{uri}");
        assert!(uri.contains("caf%C3%A9%20%231.py"), "{uri}");
        let decoded = crate::mcp_runtime::uri_to_file_path(&uri).expect("decode URI");
        let expected = crate::fs::strip_verbatim_prefix(
            std::fs::canonicalize(&file).expect("canonical source"),
        );
        assert_eq!(decoded, expected);
    }

    #[test]
    fn location_and_location_link_results_are_normalized() {
        let location = json!({
            "uri": "file:///tmp/a%20b.py",
            "range": {"start": {"line": 1, "character": 2}, "end": {"line": 1, "character": 5}},
        });
        assert_eq!(first_location(&json!([location])), location);
        let link = json!({
            "targetUri": "file:///tmp/a%20b.py",
            "targetRange": {"start": {"line": 3, "character": 0}, "end": {"line": 3, "character": 9}},
            "targetSelectionRange": {"start": {"line": 3, "character": 4}, "end": {"line": 3, "character": 7}},
        });
        assert_eq!(
            first_location(&json!([link.clone()])),
            json!({
                "uri": "file:///tmp/a%20b.py",
                "range": link["targetSelectionRange"],
            })
        );
        let without_selection = json!({
            "targetUri": "file:///tmp/a%20b.py",
            "targetRange": {"start": {"line": 5, "character": 0}, "end": {"line": 5, "character": 1}},
        });
        assert_eq!(
            first_location(&json!([without_selection])),
            json!({
                "uri": "file:///tmp/a%20b.py",
                "range": without_selection["targetRange"],
            })
        );
        assert_eq!(first_location(&Value::Null), Value::Null);
    }

    #[test]
    fn document_versions_are_monotonic_and_lru_eviction_sends_did_close() {
        let fixture = FakeFixture::new("location");
        std::fs::write(fixture.workspace.join("second.py"), "print('second')\n")
            .expect("second fixture");
        std::fs::write(fixture.workspace.join("third.py"), "print('third')\n")
            .expect("third fixture");
        let pools = Pools::default();
        let cfg = fixture.config(0, 60, 2000);
        for line in 0..3 {
            pools
                .definition(
                    &cfg,
                    "python",
                    &fixture.workspace,
                    Path::new("main.py"),
                    line,
                    0,
                )
                .expect("main definition");
        }
        let slot = {
            let servers = lock_unpoisoned(&pools.servers);
            servers
                .values()
                .next()
                .cloned()
                .expect("one shared server slot")
        };
        lock_unpoisoned(&slot.server).max_open_documents = 2;
        pools
            .definition(
                &cfg,
                "python",
                &fixture.workspace,
                Path::new("second.py"),
                0,
                0,
            )
            .expect("second definition");
        pools
            .definition(
                &cfg,
                "python",
                &fixture.workspace,
                Path::new("third.py"),
                0,
                0,
            )
            .expect("third definition");
        let entries = wait_for_log(&fixture.log, "five definitions", |entries| {
            methods(entries, "textDocument/definition").len() == 5
        });
        let versions: Vec<u64> = methods(&entries, "textDocument/didChange")
            .iter()
            .filter_map(|message| message["params"]["textDocument"]["version"].as_u64())
            .collect();
        assert_eq!(versions, vec![2, 3]);
        let opens: Vec<&str> = methods(&entries, "textDocument/didOpen")
            .iter()
            .filter_map(|message| message["params"]["textDocument"]["uri"].as_str())
            .collect();
        assert_eq!(opens.len(), 3);
        assert!(opens[0].ends_with("/main.py"));
        assert!(opens[1].ends_with("/second.py"));
        assert!(opens[2].ends_with("/third.py"));
        let closes = methods(&entries, "textDocument/didClose");
        assert_eq!(closes.len(), 1);
        let closed = closes[0]["params"]["textDocument"]["uri"]
            .as_str()
            .expect("closed uri");
        assert!(closed.ends_with("/main.py"), "{closed}");
    }

    #[test]
    fn expired_cache_entries_are_pruned() {
        let pools = Pools::default();
        let now = Instant::now();
        pools.cache_insert("old".to_string(), now, json!({"stale": true}));
        let later = now + Duration::from_secs(2);
        assert_eq!(pools.cache_get("old", 1, later), None);
        assert!(lock_unpoisoned(&pools.cache).is_empty());
        pools.cache_insert("fresh".to_string(), later, json!({"ok": true}));
        assert_eq!(
            pools.cache_get("fresh", 30, later + Duration::from_millis(50)),
            Some(json!({"ok": true}))
        );
    }

    #[test]
    fn explicit_context_alias_routes_override_and_shuts_down() {
        let fixture = FakeFixture::new("location");
        let cfg = fixture.config(300, 60, 2000);
        let context = LspContext::new(fixture.workspace.clone(), cfg);
        let location = context
            .definition("py", Path::new("main.py"), 0, 0)
            .expect("context definition")
            .expect("location");
        let uri = location["uri"].as_str().expect("location uri");
        assert!(uri.ends_with("/main.py"), "{uri}");

        let result = context
            .override_edges(&json!([{
                "file": "main.py",
                "confidence": 0.4,
                "target_id": "old",
                "method": "import",
            }]))
            .expect("override rows");
        assert_eq!(result["checked"], 1);
        assert_eq!(result["applied"], 1);
        assert_eq!(result["edges"][0]["method"], "lsp");
        assert_eq!(result["edges"][0]["provenance"], "lsp");
        assert_eq!(result["edges"][0]["confidence"], 1.0);
        assert!(result["edges"][0]["target_id"]
            .as_str()
            .is_some_and(|target| target.ends_with("main.py#11:5")));

        let entries = wait_for_log(&fixture.log, "started server", |entries| {
            started_pids(entries).len() == 1
        });
        let pid = started_pids(&entries)[0];
        context.close_file(Path::new("main.py"));
        let entries = wait_for_log(&fixture.log, "didClose on removal", |entries| {
            methods(entries, "textDocument/didClose").len() == 1
        });
        let closed = methods(&entries, "textDocument/didClose")[0]["params"]["textDocument"]["uri"]
            .as_str()
            .expect("closed uri");
        assert!(closed.ends_with("/main.py"), "{closed}");
        context.shutdown();
        assert_process_gone(pid);
    }

    #[test]
    fn shared_command_serves_ts_tsx_and_js_with_distinct_language_ids() {
        let fixture = FakeFixture::new("location");
        std::fs::write(fixture.workspace.join("app.ts"), "export const a = 1;\n")
            .expect("ts fixture");
        std::fs::write(fixture.workspace.join("app.tsx"), "export const b = 2;\n")
            .expect("tsx fixture");
        std::fs::write(fixture.workspace.join("app.js"), "export const c = 3;\n")
            .expect("js fixture");
        std::fs::write(fixture.workspace.join("app.jsx"), "export const d = 4;\n")
            .expect("jsx fixture");
        let mut servers = std::collections::BTreeMap::new();
        servers.insert("typescript".to_string(), fixture.command());
        let cfg = crate::graph::LSPConfig {
            enabled: true,
            result_ttl_s: 0,
            idle_timeout_s: 60,
            timeout_ms: 2000,
            override_threshold: 0.90,
            servers,
        };
        let pools = Pools::default();
        for file in ["app.ts", "app.tsx", "app.js", "app.jsx"] {
            pools
                .definition(&cfg, "", &fixture.workspace, Path::new(file), 0, 0)
                .unwrap_or_else(|error| panic!("{file}: {error}"))
                .unwrap_or_else(|| panic!("{file} returned no location"));
        }
        let entries = wait_for_log(&fixture.log, "four definitions", |entries| {
            methods(entries, "textDocument/definition").len() == 4
        });
        assert_eq!(
            started_pids(&entries).len(),
            1,
            "same command must share one server process"
        );
        let language_ids: Vec<&str> = methods(&entries, "textDocument/didOpen")
            .iter()
            .filter_map(|message| message["params"]["textDocument"]["languageId"].as_str())
            .collect();
        assert_eq!(
            language_ids,
            vec![
                "typescript",
                "typescriptreact",
                "javascript",
                "javascriptreact"
            ]
        );
        assert_eq!(methods(&entries, "textDocument/definition").len(), 4);
    }

    #[test]
    fn provisional_typescript_import_location_is_retried() {
        let fixture = FakeFixture::new("provisional");
        std::fs::write(
            fixture.workspace.join("main.ts"),
            "import { add } from \"./math\";\nexport const total = add(1, 2);\n",
        )
        .expect("typescript fixture");
        let mut servers = std::collections::BTreeMap::new();
        servers.insert("typescript".to_string(), fixture.command());
        let cfg = crate::graph::LSPConfig {
            enabled: true,
            result_ttl_s: 0,
            idle_timeout_s: 60,
            timeout_ms: 2000,
            override_threshold: 0.90,
            servers,
        };
        let source_path = fixture.workspace.join("main.ts");
        let source =
            "import { add } from \"./math\";\nexport function helper() {\n  return add(1, 2);\n}\n";
        let function_location = json!({
            "uri": file_uri(&source_path),
            "range": {
                "start": {"line": 1, "character": 16},
                "end": {"line": 1, "character": 22},
            },
        });
        assert!(!is_provisional_script_definition(
            &function_location,
            &source_path,
            source,
        ));
        let import_location = json!({
            "uri": file_uri(&source_path),
            "range": {
                "start": {"line": 0, "character": 9},
                "end": {"line": 0, "character": 12},
            },
        });
        assert!(is_provisional_script_definition(
            &import_location,
            &source_path,
            source,
        ));

        let pools = Pools::default();
        let result = pools
            .definition(&cfg, "", &fixture.workspace, Path::new("main.ts"), 1, 21)
            .expect("definition")
            .expect("location");
        assert_eq!(result["range"]["start"]["line"], 10);
        assert_eq!(result["range"]["start"]["character"], 4);
        let entries = wait_for_log(&fixture.log, "two definition attempts", |entries| {
            methods(entries, "textDocument/definition").len() == 2
        });
        assert_eq!(methods(&entries, "textDocument/definition").len(), 2);
    }
}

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
    content_hash: String,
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
    settings: Option<Value>,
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
    #[cfg(test)]
    fn spawn(command: &str, root: &std::path::Path, timeout: Duration) -> Result<Self, String> {
        Self::spawn_with_options(command, root, timeout, None, None)
    }

    fn spawn_with_options(
        command: &str,
        root: &std::path::Path,
        timeout: Duration,
        initialization_options: Option<Value>,
        settings: Option<Value>,
    ) -> Result<Self, String> {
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
            settings,
        };
        let mut initialize = json!({
            "processId": std::process::id(),
            "rootUri": Some(file_uri(root)),
            "capabilities": {},
        });
        if let Some(options) = initialization_options {
            initialize["initializationOptions"] = options;
        }
        if let Err(error) = server.request("initialize", initialize, timeout) {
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
    /// Versions are monotonic per URI; an unchanged document is not resent so
    /// repeated lookups do not force the server to reparse it. The
    /// open-document map is an LRU capped at `max_open_documents`, and eviction
    /// sends `textDocument/didClose`.
    fn sync_document(&mut self, uri: &str, language_id: &str, text: &str) -> Result<(), String> {
        self.next_document_tick = self.next_document_tick.wrapping_add(1);
        let tick = self.next_document_tick;
        let hash = content_hash(text);
        if let Some(document) = self.documents.get(uri) {
            if document.language_id == language_id {
                if document.content_hash == hash {
                    if let Some(document) = self.documents.get_mut(uri) {
                        document.last_used = tick;
                    }
                    return Ok(());
                }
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
                document.content_hash = hash;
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
                content_hash: hash,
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
                                .cloned()
                                .unwrap_or_default();
                            if let Some(settings) = &self.settings {
                                let values = items
                                    .iter()
                                    .map(|item| {
                                        let section = item
                                            .get("section")
                                            .and_then(Value::as_str)
                                            .unwrap_or_default();
                                        configuration_value(settings, section)
                                    })
                                    .collect();
                                Value::Array(values)
                            } else {
                                Value::Array(vec![Value::Null; items.len()])
                            }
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

/// Answer a `workspace/configuration` item from a plugin's `settings` map.
/// A flat key wins, otherwise dotted sections walk nested objects.
fn configuration_value(settings: &Value, section: &str) -> Value {
    if section.is_empty() {
        return settings.clone();
    }
    if let Some(value) = settings.get(section) {
        return value.clone();
    }
    let mut current = settings;
    for part in section.split('.') {
        match current.get(part) {
            Some(value) => current = value,
            None => return Value::Null,
        }
    }
    current.clone()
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

fn install_hint_text(text: &str) -> crate::graph::LspInstallHint {
    crate::graph::LspInstallHint::Text(text.to_string())
}

fn install_hint_os(
    windows: &str,
    macos: &str,
    linux: &str,
    default: &str,
) -> crate::graph::LspInstallHint {
    crate::graph::LspInstallHint::Os(crate::graph::LspInstallHintMap {
        windows: Some(windows.to_string()),
        macos: Some(macos.to_string()),
        linux: Some(linux.to_string()),
        default_hint: Some(default.to_string()),
    })
}

fn resolve_install_hint(hint: &crate::graph::LspInstallHint) -> Option<String> {
    use crate::graph::LspInstallHint;
    let selected = match hint {
        LspInstallHint::Text(text) => Some(text.clone()),
        LspInstallHint::Os(map) => {
            let platform = if cfg!(target_os = "windows") {
                map.windows.as_ref()
            } else if cfg!(target_os = "macos") {
                map.macos.as_ref()
            } else {
                map.linux.as_ref()
            };
            platform.or(map.default_hint.as_ref()).cloned()
        }
    }?;
    let trimmed = selected.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

fn builtin_plugin_specs() -> std::collections::BTreeMap<String, crate::graph::LspPluginConfig> {
    use crate::graph::LspPluginConfig;
    let mut specs = std::collections::BTreeMap::new();
    let mut add = |id: &str,
                   command: &str,
                   extensions: &[&str],
                   language_id: &str,
                   aliases: &[&str],
                   language_ids: &[(&str, &str)],
                   install_hint: crate::graph::LspInstallHint| {
        let mut map = std::collections::BTreeMap::new();
        for (token, lang) in language_ids {
            map.insert((*token).to_string(), (*lang).to_string());
        }
        specs.insert(
            id.to_string(),
            LspPluginConfig {
                command: Some(command.to_string()),
                extensions: Some(extensions.iter().map(|ext| (*ext).to_string()).collect()),
                language_id: Some(language_id.to_string()),
                language_ids: map,
                aliases: Some(aliases.iter().map(|alias| (*alias).to_string()).collect()),
                install_hint: Some(install_hint),
                ..Default::default()
            },
        );
    };
    add(
        "python",
        "pyright-langserver --stdio",
        &["py", "pyi"],
        "python",
        &["py", "pyi", "python3"],
        &[],
        install_hint_text("npm install -g pyright (or: python -m pip install pyright)"),
    );
    add(
        "rust",
        "rust-analyzer",
        &["rs"],
        "rust",
        &["rs"],
        &[],
        install_hint_text("rustup component add rust-analyzer"),
    );
    add(
        "typescript",
        "typescript-language-server --stdio",
        &["ts", "tsx"],
        "typescript",
        &["ts", "tsx"],
        &[
            ("ts", "typescript"),
            ("tsx", "typescriptreact"),
            ("typescript", "typescript"),
            ("typescriptreact", "typescriptreact"),
            ("js", "javascript"),
            ("mjs", "javascript"),
            ("cjs", "javascript"),
            ("javascript", "javascript"),
            ("jsx", "javascriptreact"),
            ("javascriptreact", "javascriptreact"),
        ],
        install_hint_text("npm install -g typescript typescript-language-server"),
    );
    add(
        "javascript",
        "typescript-language-server --stdio",
        &["js", "mjs", "cjs", "jsx"],
        "javascript",
        &["js", "mjs", "cjs", "jsx"],
        &[
            ("js", "javascript"),
            ("mjs", "javascript"),
            ("cjs", "javascript"),
            ("javascript", "javascript"),
            ("jsx", "javascriptreact"),
            ("javascriptreact", "javascriptreact"),
        ],
        install_hint_text("npm install -g typescript typescript-language-server"),
    );
    add(
        "go",
        "gopls",
        &["go"],
        "go",
        &["golang"],
        &[],
        install_hint_text("go install golang.org/x/tools/gopls@latest"),
    );
    let clangd_hint = install_hint_os(
        "winget install LLVM.LLVM",
        "brew install llvm",
        "sudo apt install clangd",
        "install clangd (LLVM)",
    );
    add("c", "clangd", &["c"], "c", &[], &[], clangd_hint.clone());
    add(
        "cpp",
        "clangd",
        &["cpp", "cc", "cxx"],
        "cpp",
        &["c++", "cxx", "cc"],
        &[],
        clangd_hint,
    );
    // Optional built-in families (headers and JS fallback) keep their
    // established routing rules in the resolver below.
    specs
}

fn merge_plugin_config(
    base: &mut crate::graph::LspPluginConfig,
    overlay: &crate::graph::LspPluginConfig,
) {
    if overlay.command.is_some() {
        base.command = overlay.command.clone();
    }
    if overlay.extensions.is_some() {
        base.extensions = overlay.extensions.clone();
    }
    if overlay.language_id.is_some() {
        base.language_id = overlay.language_id.clone();
    }
    for (key, value) in &overlay.language_ids {
        base.language_ids.insert(key.clone(), value.clone());
    }
    if overlay.aliases.is_some() {
        base.aliases = overlay.aliases.clone();
    }
    if overlay.root_markers.is_some() {
        base.root_markers = overlay.root_markers.clone();
    }
    if overlay.initialization_options.is_some() {
        base.initialization_options = overlay.initialization_options.clone();
    }
    if overlay.settings.is_some() {
        base.settings = overlay.settings.clone();
    }
    if overlay.install_hint.is_some() {
        base.install_hint = overlay.install_hint.clone();
    }
    if overlay.timeout_ms.is_some() {
        base.timeout_ms = overlay.timeout_ms;
    }
    if overlay.enabled.is_some() {
        base.enabled = overlay.enabled;
    }
    if overlay.origin.is_some() {
        base.origin = overlay.origin.clone();
    }
}

fn normalize_plugin_tokens(values: Option<&Vec<String>>) -> Vec<String> {
    let mut tokens = Vec::new();
    for value in values.into_iter().flatten() {
        let token = value.trim().trim_start_matches('.').to_ascii_lowercase();
        if !token.is_empty() && !tokens.contains(&token) {
            tokens.push(token);
        }
    }
    tokens
}

#[derive(Clone, Debug)]
struct RegisteredPlugin {
    id: String,
    command: String,
    extensions: Vec<String>,
    language_id: String,
    language_ids: std::collections::BTreeMap<String, String>,
    aliases: Vec<String>,
    root_markers: Vec<String>,
    initialization_options: Option<Value>,
    settings: Option<Value>,
    install_hint: Option<String>,
    timeout_ms: Option<u64>,
    origin: String,
}

#[derive(Clone, Debug, Default)]
struct LspRegistry {
    plugins: std::collections::BTreeMap<String, RegisteredPlugin>,
    extension_owners: std::collections::BTreeMap<String, String>,
    alias_owners: std::collections::BTreeMap<String, String>,
    diagnostics: Vec<String>,
}

fn is_header_extension(extension: &str) -> bool {
    matches!(extension, "h" | "hh" | "hpp" | "hxx")
}

fn is_js_family_extension(extension: &str) -> bool {
    matches!(extension, "js" | "mjs" | "cjs" | "jsx")
}

impl LspRegistry {
    fn from_config(cfg: &crate::graph::LSPConfig) -> Self {
        use crate::graph::LspPluginConfig;
        let builtins = builtin_plugin_specs();
        let mut raw: std::collections::BTreeMap<String, (LspPluginConfig, String, bool)> =
            std::collections::BTreeMap::new();
        let mut diagnostics = Vec::new();
        for (id, builtin) in &builtins {
            let server_command = cfg.servers.get(id);
            let overlay = cfg.plugins.get(id);
            let optional = id == "javascript";
            let active = server_command.is_some()
                || overlay.is_some_and(|plugin| {
                    plugin.enabled != Some(false) && (!optional || plugin.command.is_some())
                });
            if !active && !optional {
                continue;
            }
            if optional && server_command.is_none() && overlay.is_none() {
                continue;
            }
            let mut spec = builtin.clone();
            let mut origin = "built-in".to_string();
            if let Some(command) = server_command {
                if builtin.command.as_deref() != Some(command.as_str()) {
                    origin = "servers".to_string();
                }
                spec.command = Some(command.clone());
            }
            if let Some(overlay) = overlay {
                merge_plugin_config(&mut spec, overlay);
                origin = overlay
                    .origin
                    .clone()
                    .unwrap_or_else(|| "config".to_string());
            }
            let enabled = spec.enabled.unwrap_or(true);
            if !enabled {
                continue;
            }
            if spec
                .command
                .as_deref()
                .is_none_or(|cmd| cmd.trim().is_empty())
            {
                diagnostics.push(format!("LSP plugin `{id}` has no command"));
                continue;
            }
            raw.insert(id.clone(), (spec, origin, true));
        }
        for (id, command) in &cfg.servers {
            if builtins.contains_key(id) {
                continue;
            }
            let mut spec = LspPluginConfig {
                command: Some(command.clone()),
                extensions: Some(vec![id.clone()]),
                language_id: Some(id.clone()),
                ..Default::default()
            };
            let mut origin = "servers".to_string();
            if let Some(overlay) = cfg.plugins.get(id) {
                merge_plugin_config(&mut spec, overlay);
                origin = overlay
                    .origin
                    .clone()
                    .unwrap_or_else(|| "config".to_string());
            }
            if spec.enabled == Some(false) {
                continue;
            }
            raw.insert(id.clone(), (spec, origin, false));
        }
        for (id, overlay) in &cfg.plugins {
            if builtins.contains_key(id) || cfg.servers.contains_key(id) {
                continue;
            }
            if overlay.enabled == Some(false) {
                continue;
            }
            let spec = overlay.clone();
            if spec
                .command
                .as_deref()
                .is_none_or(|cmd| cmd.trim().is_empty())
            {
                diagnostics.push(format!("LSP plugin `{id}` has no command"));
                continue;
            }
            let origin = overlay
                .origin
                .clone()
                .unwrap_or_else(|| "config".to_string());
            raw.insert(id.clone(), (spec, origin, false));
        }

        let mut registry = LspRegistry {
            diagnostics,
            ..Default::default()
        };
        for (id, (spec, origin, _)) in raw {
            let extensions = normalize_plugin_tokens(spec.extensions.as_ref());
            let aliases = normalize_plugin_tokens(spec.aliases.as_ref());
            let language_id = spec
                .language_id
                .clone()
                .filter(|lang| !lang.trim().is_empty())
                .unwrap_or_else(|| id.clone());
            let language_ids: std::collections::BTreeMap<String, String> = spec
                .language_ids
                .into_iter()
                .map(|(key, value)| {
                    (
                        key.trim().trim_start_matches('.').to_ascii_lowercase(),
                        value,
                    )
                })
                .collect();
            let origin = if origin.starts_with("lsp.d/") {
                "lsp.d".to_string()
            } else {
                origin
            };
            let install_hint = spec.install_hint.as_ref().and_then(resolve_install_hint);
            let timeout_ms = spec.timeout_ms;
            let plugin = RegisteredPlugin {
                id: id.clone(),
                command: spec.command.unwrap_or_default(),
                extensions,
                language_id,
                language_ids,
                aliases,
                root_markers: spec.root_markers.unwrap_or_default(),
                initialization_options: spec.initialization_options,
                settings: spec.settings,
                install_hint,
                timeout_ms,
                origin,
            };
            let lower_id = id.to_ascii_lowercase();
            if let Some(existing) = registry.alias_owners.get(&lower_id) {
                if existing != &id {
                    registry.diagnostics.push(format!(
                        "LSP plugins `{existing}` and `{id}` both claim alias `{lower_id}`"
                    ));
                }
            } else {
                registry.alias_owners.insert(lower_id.clone(), id.clone());
            }
            for extension in &plugin.extensions {
                if let Some(existing) = registry.extension_owners.get(extension) {
                    if existing != &id {
                        registry.diagnostics.push(format!(
                            "LSP plugins `{existing}` and `{id}` both claim extension `{extension}`"
                        ));
                    }
                } else {
                    registry
                        .extension_owners
                        .insert(extension.clone(), id.clone());
                }
            }
            for alias in &plugin.aliases {
                if alias == &lower_id {
                    continue;
                }
                if let Some(existing) = registry.alias_owners.get(alias) {
                    if existing != &id {
                        registry.diagnostics.push(format!(
                            "LSP plugins `{existing}` and `{id}` both claim alias `{alias}`"
                        ));
                    }
                } else {
                    registry.alias_owners.insert(alias.clone(), id.clone());
                }
            }
            registry.plugins.insert(id, plugin);
        }
        registry
    }

    fn plugin_route(&self, id: &str, language_id: Option<String>) -> Option<LspRoute> {
        let plugin = self.plugins.get(id)?;
        Some(LspRoute {
            config_key: id.to_string(),
            command: plugin.command.clone(),
            language_id: language_id.unwrap_or_else(|| plugin.language_id.clone()),
        })
    }

    fn header_route(&self, hint_canonical: Option<&str>) -> Option<LspRoute> {
        let order: [&str; 2] = if hint_canonical == Some("c") {
            ["c", "cpp"]
        } else {
            ["cpp", "c"]
        };
        for id in order {
            if let Some(plugin) = self.plugins.get(id) {
                return self.plugin_route(id, Some(plugin.language_id.clone()));
            }
        }
        None
    }

    fn script_route(
        &self,
        token: &str,
        prefer_typescript: bool,
        script_language: &str,
    ) -> Option<LspRoute> {
        let typescript = self.plugins.get("typescript");
        let javascript = self.plugins.get("javascript");
        let plugin = if prefer_typescript {
            typescript.or(javascript)
        } else {
            javascript.or(typescript)
        }?;
        let language_id = plugin
            .language_ids
            .get(token)
            .cloned()
            .unwrap_or_else(|| script_language.to_string());
        self.plugin_route(&plugin.id, Some(language_id))
    }

    fn route_extension(&self, extension: &str, hint_canonical: Option<&str>) -> Option<LspRoute> {
        if is_header_extension(extension) {
            if let Some(owner) = self.extension_owners.get(extension) {
                if owner != "c" && owner != "cpp" {
                    let plugin = self.plugins.get(owner)?;
                    return self.plugin_route(
                        owner,
                        Some(
                            plugin
                                .language_ids
                                .get(extension)
                                .cloned()
                                .unwrap_or_else(|| plugin.language_id.clone()),
                        ),
                    );
                }
            }
            return self.header_route(hint_canonical);
        }
        if is_js_family_extension(extension) {
            if let Some(owner) = self.extension_owners.get(extension) {
                if owner != "javascript" && owner != "typescript" {
                    let plugin = self.plugins.get(owner)?;
                    return self.plugin_route(
                        owner,
                        Some(
                            plugin
                                .language_ids
                                .get(extension)
                                .cloned()
                                .unwrap_or_else(|| plugin.language_id.clone()),
                        ),
                    );
                }
            }
            let language = if extension == "jsx" {
                "javascriptreact"
            } else {
                "javascript"
            };
            return self.script_route(extension, hint_canonical == Some("typescript"), language);
        }
        let owner = self.extension_owners.get(extension)?;
        let plugin = self.plugins.get(owner)?;
        let language_id = plugin
            .language_ids
            .get(extension)
            .cloned()
            .unwrap_or_else(|| plugin.language_id.clone());
        self.plugin_route(owner, Some(language_id))
    }

    fn route_hint(&self, token: &str, hint_canonical: Option<&str>) -> Option<LspRoute> {
        let canonical = hint_canonical.or_else(|| canonical_language(token));
        match canonical {
            Some("header") => return self.header_route(Some("header")),
            Some("javascript") | Some("javascriptreact") => {
                let language = if canonical == Some("javascriptreact") {
                    "javascriptreact"
                } else {
                    "javascript"
                };
                if let Some(route) = self.script_route(token, false, language) {
                    return Some(route);
                }
            }
            Some("typescript") | Some("tsx") => {
                let language = if canonical == Some("tsx") {
                    "typescriptreact"
                } else {
                    "typescript"
                };
                if let Some(route) = self.script_route(token, true, language) {
                    return Some(route);
                }
            }
            Some("python") => return self.plugin_route("python", None),
            Some("rust") => return self.plugin_route("rust", None),
            Some("go") => return self.plugin_route("go", None),
            Some("c") => return self.plugin_route("c", None),
            Some("cpp") => return self.plugin_route("cpp", None),
            _ => {}
        }
        if let Some(route) = self.plugin_route(token, None) {
            return Some(route);
        }
        if let Some(owner) = self.alias_owners.get(token) {
            if let Some(plugin) = self.plugins.get(owner) {
                let language_id = plugin
                    .language_ids
                    .get(token)
                    .cloned()
                    .unwrap_or_else(|| plugin.language_id.clone());
                return self.plugin_route(owner, Some(language_id));
            }
        }
        if let Some(owner) = self.extension_owners.get(token) {
            let plugin = self.plugins.get(owner)?;
            let language_id = plugin
                .language_ids
                .get(token)
                .cloned()
                .unwrap_or_else(|| plugin.language_id.clone());
            return self.plugin_route(owner, Some(language_id));
        }
        None
    }

    fn resolve(&self, language: &str, path: &Path) -> Option<LspRoute> {
        let token = hint_token(language);
        let hint_canonical = token.as_deref().and_then(canonical_language);
        if let Some(extension) = path
            .extension()
            .and_then(|ext| ext.to_str())
            .map(str::to_ascii_lowercase)
        {
            if let Some(route) = self.route_extension(&extension, hint_canonical) {
                return Some(route);
            }
            if let Some(route) = self.plugin_route(&extension, None) {
                return Some(route);
            }
        }
        let token = token?;
        self.route_hint(&token, hint_canonical)
    }
}

/// Shared data-driven routing table for graph resolution and every LSP front
/// door. Built-in defaults are preloaded plugin specs; user plugins overlay
/// them via `[resolution.lsp.plugins.<id>]` / `lsp.d/<id>.toml`.
pub fn resolve_route(
    cfg: &crate::graph::LSPConfig,
    language: &str,
    path: &Path,
) -> Option<LspRoute> {
    LspRegistry::from_config(cfg).resolve(language, path)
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

/// Transport failures from a dead or broken server pipe; one respawn is safe.
fn is_crash_error(error: &str) -> bool {
    error.contains("closed stdout")
        || error.contains("disconnected")
        || error.contains("LSP read")
        || error.contains("LSP write")
}

#[derive(Default)]
struct Pools {
    servers: Mutex<HashMap<String, Arc<ServerSlot>>>,
    cache: Mutex<HashMap<String, (Instant, Value)>>,
    last_error: Mutex<Option<String>>,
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

    fn record_error(&self, error: &str) {
        *lock_unpoisoned(&self.last_error) = Some(error.to_string());
    }

    fn clear_error(&self) {
        *lock_unpoisoned(&self.last_error) = None;
    }

    fn last_error(&self) -> Option<String> {
        lock_unpoisoned(&self.last_error).clone()
    }

    fn active_servers(&self) -> usize {
        lock_unpoisoned(&self.servers).len()
    }

    fn remove_server(&self, workspace: &Path, command: &str, slot: &Arc<ServerSlot>) {
        let workspace_key = crate::engine::root_key(workspace);
        let key = format!("{workspace_key}\n{command}");
        let mut servers = lock_unpoisoned(&self.servers);
        if servers
            .get(&key)
            .is_some_and(|existing| Arc::ptr_eq(existing, slot))
        {
            servers.remove(&key);
        }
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
        root: &Path,
        timeout: Duration,
        initialization_options: Option<Value>,
        settings: Option<Value>,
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
        let server = ManagedServer::spawn_with_options(
            command,
            root,
            timeout,
            initialization_options,
            settings,
        )?;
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

    #[allow(clippy::too_many_arguments)]
    fn request_definition_on_server(
        server: &mut ManagedServer,
        route: &LspRoute,
        absolute: &Path,
        text: &str,
        line: u32,
        column: u32,
        timeout: Duration,
        budget: Duration,
    ) -> Result<Value, String> {
        // A freshly spawned server may answer null while it is still loading
        // its workspace. Only that first lookup gets the null retry budget;
        // every later "no definition" is an answer, not a 20-second wait.
        let warming = server.documents.is_empty();
        let uri = file_uri(absolute);
        server.sync_document(&uri, &route.language_id, text)?;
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
                            && is_provisional_script_definition(&candidate, absolute, text)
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
        Ok(location)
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
        // Keep the server root and source URIs on the same canonical spelling.
        // On Windows a short 8.3 workspace alias (e.g. RUNNER~1) must not be
        // paired with a long-path file URI: rust-analyzer then treats the open
        // document as outside the workspace and never resolves definitions.
        let workspace = canonical_workspace_path(workspace);
        let workspace = workspace.as_path();
        let registry = LspRegistry::from_config(cfg);
        let Some(route) = registry.resolve(language, path) else {
            return Ok(None);
        };
        let plugin = registry.plugins.get(&route.config_key);
        let command = resolved_server_command(&route, workspace, true);
        let timeout_ms = plugin
            .and_then(|plugin| plugin.timeout_ms)
            .unwrap_or(cfg.timeout_ms)
            .max(1);
        // A zero timeout would make every request fail immediately rather than
        // block forever, so keep it at one millisecond.
        let timeout = Duration::from_millis(timeout_ms);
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
            command,
            route.language_id
        );
        let now = Instant::now();
        if let Some(value) = self.cache_get(&cache_key, cfg.result_ttl_s, now) {
            return Ok(Some(value));
        }
        let budget = Duration::from_millis(timeout_ms.saturating_mul(4).max(10_000));
        let server_root = plugin
            .map(|plugin| resolve_plugin_root(workspace, &absolute, &plugin.root_markers))
            .unwrap_or_else(|| workspace.to_path_buf());
        let initialization_options =
            plugin.and_then(|plugin| plugin.initialization_options.clone());
        let settings = plugin.and_then(|plugin| plugin.settings.clone());
        for attempt_index in 0..2 {
            self.evict_idle(Duration::from_secs(cfg.idle_timeout_s));
            let slot = match self.server_for(
                &command,
                workspace,
                &server_root,
                timeout,
                initialization_options.clone(),
                settings.clone(),
            ) {
                Ok(slot) => slot,
                Err(error) => {
                    self.record_error(&error);
                    return Err(error);
                }
            };
            slot.touch();
            let result = {
                let mut server = lock_unpoisoned(&slot.server);
                Self::request_definition_on_server(
                    &mut server,
                    &route,
                    &absolute,
                    &text,
                    line,
                    column,
                    timeout,
                    budget,
                )
            };
            match result {
                Ok(location) => {
                    self.clear_error();
                    self.cache_insert(cache_key.clone(), now, location.clone());
                    slot.touch();
                    return Ok(if location.is_null() {
                        None
                    } else {
                        Some(location)
                    });
                }
                Err(error) => {
                    self.record_error(&error);
                    let crashed = is_crash_error(&error);
                    let dead = {
                        let mut server = lock_unpoisoned(&slot.server);
                        server.child.try_wait().ok().flatten().is_some()
                    };
                    if crashed || dead {
                        self.remove_server(workspace, &command, &slot);
                    }
                    if crashed && attempt_index == 0 {
                        continue;
                    }
                    return Err(error);
                }
            }
        }
        unreachable!("definition retry loop returns on both attempts")
    }

    fn close_file(&self, cfg: &crate::graph::LSPConfig, workspace: &Path, path: &Path) {
        let Some(route) = resolve_route(cfg, "", path) else {
            return;
        };
        let workspace = canonical_workspace_path(workspace);
        let workspace = workspace.as_path();
        let command = resolved_server_command(&route, workspace, false);
        let workspace_key = crate::engine::root_key(workspace);
        let key = format!("{workspace_key}\n{command}");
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
        let root = canonical_workspace_path(&root.into());
        Self {
            root,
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
        status_with_pools(&self.config, &self.root, &self.pools)
    }

    /// Probe configured binaries/versions plus this context's pool state.
    pub fn doctor(&self) -> Value {
        doctor_for(&self.config, &self.root, &self.pools)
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

/// Split a configured command line enough to inspect flags without invoking
/// a shell. Quotes group spaces and may appear inside a token.
fn command_tokens(command: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut has_token = false;
    for ch in command.chars() {
        match quote {
            Some(open) => {
                if ch == open {
                    quote = None;
                } else {
                    current.push(ch);
                }
                has_token = true;
            }
            None => {
                if ch == '"' || ch == '\'' {
                    quote = Some(ch);
                    has_token = true;
                } else if ch.is_whitespace() {
                    if has_token {
                        tokens.push(std::mem::take(&mut current));
                        has_token = false;
                    }
                } else {
                    current.push(ch);
                    has_token = true;
                }
            }
        }
    }
    if has_token {
        tokens.push(current);
    }
    tokens
}

fn is_clangd_command(command: &str) -> bool {
    let Some(program) = command_tokens(command).into_iter().next() else {
        return false;
    };
    let name = Path::new(&program)
        .file_name()
        .map(|name| name.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    name.strip_suffix(".exe").unwrap_or(&name) == "clangd"
}

fn clangd_compile_commands_dir(command: &str) -> Option<String> {
    let tokens = command_tokens(command);
    let mut tokens = tokens.iter().skip(1);
    while let Some(token) = tokens.next() {
        if let Some(value) = token.strip_prefix("--compile-commands-dir=") {
            let value = value.trim();
            if !value.is_empty() {
                return Some(value.to_string());
            }
        } else if token == "--compile-commands-dir" {
            let value = tokens.next()?.trim();
            if !value.is_empty() {
                return Some(value.to_string());
            }
        }
    }
    None
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct CompileDatabase {
    path: PathBuf,
    directory: PathBuf,
    source: &'static str,
}

fn absolute_from_workspace(workspace: &Path, path: &Path) -> PathBuf {
    let joined = if path.is_absolute() {
        path.to_path_buf()
    } else {
        workspace.join(path)
    };
    crate::fs::strip_verbatim_prefix(joined)
}

fn compile_database_in(directory: &Path, source: &'static str) -> Option<CompileDatabase> {
    let path = directory.join("compile_commands.json");
    path.is_file().then(|| CompileDatabase {
        path,
        directory: directory.to_path_buf(),
        source,
    })
}

/// Resolve `compile_commands.json` in the documented deterministic order:
/// explicit `--compile-commands-dir`, workspace root, `build/`, `out/`, then
/// the most recently modified file under `cmake-build-*` (path order breaks
/// equal mtimes).
fn find_compile_database(
    workspace: &Path,
    clangd_command: Option<&str>,
) -> Result<CompileDatabase, String> {
    if let Some(configured) = clangd_command.and_then(clangd_compile_commands_dir) {
        let directory = absolute_from_workspace(workspace, Path::new(&configured));
        let path = directory.join("compile_commands.json");
        if path.is_file() {
            return Ok(CompileDatabase {
                path,
                directory,
                source: "explicit",
            });
        }
        return Err(format!(
            "configured --compile-commands-dir has no compile_commands.json at {}",
            path.display()
        ));
    }
    for (relative, source) in [("", "workspace"), ("build", "build"), ("out", "out")] {
        let directory = if relative.is_empty() {
            workspace.to_path_buf()
        } else {
            workspace.join(relative)
        };
        let directory = crate::fs::strip_verbatim_prefix(directory);
        if let Some(database) = compile_database_in(&directory, source) {
            return Ok(database);
        }
    }
    let mut cmake_candidates: Vec<(std::time::SystemTime, PathBuf, PathBuf)> = Vec::new();
    if let Ok(entries) = std::fs::read_dir(workspace) {
        for entry in entries.flatten() {
            let is_dir = entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false);
            if !is_dir {
                continue;
            }
            let name = entry.file_name();
            if !name.to_string_lossy().starts_with("cmake-build-") {
                continue;
            }
            let directory = crate::fs::strip_verbatim_prefix(entry.path());
            let path = directory.join("compile_commands.json");
            let Ok(metadata) = std::fs::metadata(&path) else {
                continue;
            };
            if !metadata.is_file() {
                continue;
            }
            let modified = metadata
                .modified()
                .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
            cmake_candidates.push((modified, path, directory));
        }
    }
    cmake_candidates.sort_by(|left, right| {
        right
            .0
            .cmp(&left.0)
            .then_with(|| left.1.to_string_lossy().cmp(&right.1.to_string_lossy()))
    });
    if let Some((_, path, directory)) = cmake_candidates.into_iter().next() {
        return Ok(CompileDatabase {
            path,
            directory,
            source: "cmake-build",
        });
    }
    Err(
        "no compile_commands.json found in workspace root, build/, out/ or cmake-build-*"
            .to_string(),
    )
}

const COMPILE_DATABASE_HINT: &str =
    "cmake -DCMAKE_EXPORT_COMPILE_COMMANDS=ON -B build (or `meson setup build`)";

fn canonical_workspace_path(workspace: &Path) -> PathBuf {
    crate::fs::strip_verbatim_prefix(
        std::fs::canonicalize(workspace).unwrap_or_else(|_| workspace.to_path_buf()),
    )
}

/// Deterministic writable cache directory outside the repository, keyed by a
/// hash of the canonical workspace path.
fn workspace_cache_dir(workspace: &Path) -> PathBuf {
    let root = canonical_workspace_path(workspace);
    let hash = crate::git_graph::blake3_hex(root.to_string_lossy().as_bytes());
    let leaf = format!("lsp-{}", &hash[..16]);
    let base = if cfg!(windows) {
        std::env::var_os("LOCALAPPDATA")
            .or_else(|| std::env::var_os("APPDATA"))
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir)
    } else if cfg!(target_os = "macos") {
        std::env::var_os("HOME")
            .map(|home| PathBuf::from(home).join("Library").join("Caches"))
            .unwrap_or_else(std::env::temp_dir)
    } else {
        std::env::var_os("XDG_CACHE_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".cache")))
            .unwrap_or_else(std::env::temp_dir)
    };
    base.join("coderadar").join("lsp").join(leaf)
}

/// Expand `{workspace_root}` and `{workspace_cache_dir}` placeholders. Pure
/// unless `create_cache` is requested for a spawn.
fn expand_plugin_command(command: &str, workspace: &Path, create_cache: bool) -> String {
    let has_root = command.contains("{workspace_root}");
    let has_cache = command.contains("{workspace_cache_dir}");
    if !has_root && !has_cache {
        return command.to_string();
    }
    let mut expanded = command.to_string();
    if has_root {
        expanded = expanded.replace(
            "{workspace_root}",
            &canonical_workspace_path(workspace).to_string_lossy(),
        );
    }
    if has_cache {
        let cache = workspace_cache_dir(workspace);
        if create_cache {
            let _ = std::fs::create_dir_all(&cache);
        }
        expanded = expanded.replace("{workspace_cache_dir}", &cache.to_string_lossy());
    }
    expanded
}

fn resolved_server_command(route: &LspRoute, workspace: &Path, create_cache: bool) -> String {
    let command = expand_plugin_command(&route.command, workspace, create_cache);
    let expanded_route = LspRoute {
        command,
        ..route.clone()
    };
    effective_server_command(&expanded_route, workspace)
}

fn plugin_program(plugin: &RegisteredPlugin, workspace: &Path) -> Option<String> {
    let command = expand_plugin_command(&plugin.command, workspace, false);
    command_tokens(&command).into_iter().next()
}

fn plugin_availability(plugin: &RegisteredPlugin, workspace: &Path) -> (Option<String>, bool) {
    let program = plugin_program(plugin, workspace);
    let available = program.as_deref().is_some_and(executable_available);
    (program, available)
}

#[cfg(windows)]
fn quote_command_argument(value: &str) -> String {
    format!("\"{value}\"")
}

#[cfg(not(windows))]
fn quote_command_argument(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

/// Append the auto-discovered compile database for clangd unless the user
/// already passed `--compile-commands-dir`. Other servers stay untouched.
fn effective_server_command(route: &LspRoute, workspace: &Path) -> String {
    if !is_clangd_command(&route.command) || clangd_compile_commands_dir(&route.command).is_some() {
        return route.command.clone();
    }
    let Ok(database) = find_compile_database(workspace, None) else {
        return route.command.clone();
    };
    format!(
        "{} --compile-commands-dir={}",
        route.command,
        quote_command_argument(&database.directory.to_string_lossy())
    )
}

fn is_script_language_id(language_id: &str) -> bool {
    matches!(
        language_id,
        "typescript" | "typescriptreact" | "javascript" | "javascriptreact"
    )
}

fn same_source_path(left: &Path, right: &Path) -> bool {
    let canonical = |path: &Path| {
        let resolved = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        crate::fs::strip_verbatim_prefix(resolved)
    };
    let left = canonical(left);
    let right = canonical(right);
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

/// Nearest ancestor at/under `workspace` containing any plugin root marker;
/// falls back to the workspace root when none matched.
fn resolve_plugin_root(workspace: &Path, source: &Path, markers: &[String]) -> PathBuf {
    if markers.is_empty() {
        return workspace.to_path_buf();
    }
    let canonical = |path: &Path| {
        crate::fs::strip_verbatim_prefix(
            std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf()),
        )
    };
    let workspace_root = canonical(workspace);
    let source_dir = source
        .parent()
        .map(canonical)
        .unwrap_or_else(|| workspace_root.clone());
    for ancestor in source_dir.ancestors() {
        if !ancestor.starts_with(&workspace_root) {
            break;
        }
        if markers.iter().any(|marker| ancestor.join(marker).exists()) {
            return ancestor.to_path_buf();
        }
    }
    workspace.to_path_buf()
}

fn config() -> crate::graph::LSPConfig {
    crate::active_config().resolution.lsp.clone()
}

fn status_for(cfg: &crate::graph::LSPConfig, workspace: &Path) -> Value {
    let registry = LspRegistry::from_config(cfg);
    let languages: Vec<Value> = registry
        .plugins
        .iter()
        .map(|(id, plugin)| {
            let (_, available) = plugin_availability(plugin, workspace);
            let install_hint = if available {
                Value::Null
            } else {
                plugin
                    .install_hint
                    .clone()
                    .map(Value::String)
                    .unwrap_or(Value::Null)
            };
            json!({
                "language": id,
                "id": id,
                "command": plugin.command,
                "enabled": cfg.enabled,
                "origin": plugin.origin,
                "extensions": plugin.extensions,
                "aliases": plugin.aliases,
                "language_id": plugin.language_id,
                "language_ids": plugin.language_ids,
                "root_markers": plugin.root_markers,
                "timeout_ms": plugin.timeout_ms.unwrap_or(cfg.timeout_ms),
                "available": available,
                "install_hint": install_hint,
            })
        })
        .collect();
    let mut status = json!({
        "enabled": cfg.enabled,
        "result_ttl_s": cfg.result_ttl_s,
        "idle_timeout_s": cfg.idle_timeout_s,
        "timeout_ms": cfg.timeout_ms,
        "override_threshold": cfg.override_threshold,
        "languages": languages,
        "diagnostics": registry.diagnostics,
    });
    if let Some(command) = registry
        .plugins
        .values()
        .map(|plugin| plugin.command.as_str())
        .find(|command| is_clangd_command(command))
    {
        let compile_database = match find_compile_database(workspace, Some(command)) {
            Ok(database) => json!({
                "path": database.path.display().to_string(),
                "directory": database.directory.display().to_string(),
                "source": database.source,
            }),
            Err(warning) => json!({
                "path": Value::Null,
                "directory": Value::Null,
                "source": Value::Null,
                "warning": warning,
                "hint": COMPILE_DATABASE_HINT,
            }),
        };
        status["compile_database"] = compile_database;
    }
    status
}

fn status_with_pools(cfg: &crate::graph::LSPConfig, workspace: &Path, pools: &Pools) -> Value {
    let mut status = status_for(cfg, workspace);
    status["active_servers"] = json!(pools.active_servers());
    status["last_error"] = match pools.last_error() {
        Some(error) => Value::String(error),
        None => Value::Null,
    };
    status
}

fn executable_available(program: &str) -> bool {
    let quoted = quote_command_argument(program);
    let probe = if cfg!(windows) {
        format!("where {quoted}")
    } else {
        format!("command -v {quoted}")
    };
    let mut command = shell_command(&probe);
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

fn probe_server_version(program: &str) -> Option<String> {
    let name = Path::new(program)
        .file_name()
        .map(|name| name.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    let version_flag = if name.strip_suffix(".exe").unwrap_or(&name) == "gopls" {
        "version"
    } else {
        "--version"
    };
    let command_line = format!("{} {version_flag}", quote_command_argument(program));
    let output = shell_command(&command_line)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = if output.stdout.is_empty() {
        String::from_utf8_lossy(&output.stderr)
    } else {
        String::from_utf8_lossy(&output.stdout)
    };
    text.lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(str::to_string)
}

fn doctor_for(cfg: &crate::graph::LSPConfig, workspace: &Path, pools: &Pools) -> Value {
    let mut report = status_with_pools(cfg, workspace, pools);
    let registry = LspRegistry::from_config(cfg);
    let checks: Vec<Value> = registry
        .plugins
        .iter()
        .map(|(id, plugin)| {
            let (program, available) = plugin_availability(plugin, workspace);
            let version = if available {
                program.as_deref().and_then(probe_server_version)
            } else {
                None
            };
            let install_hint = if available {
                Value::Null
            } else {
                plugin
                    .install_hint
                    .clone()
                    .map(Value::String)
                    .unwrap_or(Value::Null)
            };
            json!({
                "language": id,
                "id": id,
                "command": plugin.command,
                "origin": plugin.origin,
                "extensions": plugin.extensions,
                "aliases": plugin.aliases,
                "root_markers": plugin.root_markers,
                "timeout_ms": plugin.timeout_ms.unwrap_or(cfg.timeout_ms),
                "available": available,
                "install_hint": install_hint,
                "version": version,
            })
        })
        .collect();
    report["servers"] = Value::Array(checks);
    report
}

/// The configured LSP surface, without starting any server.
pub fn status() -> Value {
    status_with_pools(&config(), &crate::indexed_root(), pools())
}

/// Probe configured binaries/versions plus live pool state.
pub fn doctor(workspace: &Path) -> Value {
    doctor_for(&config(), workspace, pools())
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
        Some("status") => Ok(status_with_pools(&config(), workspace, pools())),
        Some("doctor") => Ok(doctor(workspace)),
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
            "usage: lsp status | lsp doctor | lsp definition LANGUAGE FILE LINE COL | lsp override LANGUAGE FILE LINE COL CONFIDENCE"
                .to_string(),
        ),
    }
}

/// Human-readable text for `coderadar lsp status` / `coderadar lsp doctor`.
pub fn render_cli_text(_command: &str, value: &Value) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "LSP enabled: {}\n",
        value
            .get("enabled")
            .and_then(Value::as_bool)
            .unwrap_or(false)
    ));
    if let Some(active) = value.get("active_servers").and_then(Value::as_u64) {
        out.push_str(&format!("Active servers: {active}\n"));
    }
    if let Some(error) = value.get("last_error").and_then(Value::as_str) {
        out.push_str(&format!("Last error: {error}\n"));
    }
    let rows = value
        .get("languages")
        .and_then(Value::as_array)
        .or_else(|| value.get("servers").and_then(Value::as_array));
    if let Some(rows) = rows {
        out.push_str("Servers:\n");
        for row in rows {
            let id = row
                .get("id")
                .or_else(|| row.get("language"))
                .and_then(Value::as_str)
                .unwrap_or("?");
            let origin = row.get("origin").and_then(Value::as_str).unwrap_or("?");
            let available = row
                .get("available")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let state = if available { "available" } else { "missing" };
            let command_line = row.get("command").and_then(Value::as_str).unwrap_or("");
            out.push_str(&format!("  {id} [{state}] ({origin}) {command_line}\n"));
            if !available {
                if let Some(hint) = row.get("install_hint").and_then(Value::as_str) {
                    out.push_str(&format!("    install: {hint}\n"));
                }
            }
            if let Some(version) = row.get("version").and_then(Value::as_str) {
                out.push_str(&format!("    version: {version}\n"));
            }
            if let Some(timeout) = row.get("timeout_ms").and_then(Value::as_u64) {
                out.push_str(&format!("    timeout_ms: {timeout}\n"));
            }
        }
    }
    if let Some(database) = value.get("compile_database") {
        if let Some(path) = database.get("path").and_then(Value::as_str) {
            let source = database
                .get("source")
                .and_then(Value::as_str)
                .unwrap_or("unknown");
            out.push_str(&format!("Compile database: {path} (source: {source})\n"));
        }
        if let Some(warning) = database.get("warning").and_then(Value::as_str) {
            out.push_str(&format!("Compile database warning: {warning}\n"));
            if let Some(hint) = database.get("hint").and_then(Value::as_str) {
                out.push_str(&format!("  hint: {hint}\n"));
            }
        }
    }
    if let Some(diagnostics) = value
        .get("diagnostics")
        .and_then(Value::as_array)
        .filter(|rows| !rows.is_empty())
    {
        out.push_str("Diagnostics:\n");
        for row in diagnostics {
            if let Some(text) = row.as_str() {
                out.push_str(&format!("  - {text}\n"));
            }
        }
    }
    out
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

    #[cfg(windows)]
    fn short_path_alias(path: &Path) -> Option<PathBuf> {
        use std::os::windows::process::CommandExt as _;
        let mut command = Command::new("cmd");
        command.args(["/D", "/S", "/C"]);
        command.raw_arg(format!("for %I in (\"{}\") do @echo %~sI", path.display()));
        let output = command.output().ok()?;
        if !output.status.success() {
            return None;
        }
        let text = String::from_utf8_lossy(&output.stdout)
            .trim()
            .trim_matches('"')
            .to_string();
        (!text.is_empty()).then(|| PathBuf::from(text))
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
                plugins: Default::default(),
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
        let dir = tempfile::tempdir().expect("tempdir");
        let pools = Pools::default();
        let value = status_with_pools(&crate::graph::LSPConfig::default(), dir.path(), &pools);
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
        assert_eq!(command("c"), Some("clangd"));
        assert_eq!(command("cpp"), Some("clangd"));
        assert!(value.get("compile_database").is_some());
        assert_eq!(value["active_servers"], 0);
        assert_eq!(value["last_error"], Value::Null);
    }

    #[test]
    fn doctor_probes_server_versions_and_reports_pool_state() {
        let dir = tempfile::tempdir().expect("tempdir");
        let workspace = dir.path().join("workspace");
        std::fs::create_dir_all(&workspace).expect("workspace");
        let mut servers = std::collections::BTreeMap::new();
        servers.insert(
            "python".to_string(),
            format!("{} --stdio", python_executable()),
        );
        servers.insert(
            "missing".to_string(),
            "definitely-missing-coderadar-lsp --stdio".to_string(),
        );
        let cfg = crate::graph::LSPConfig {
            enabled: false,
            result_ttl_s: 300,
            idle_timeout_s: 600,
            timeout_ms: 5000,
            override_threshold: 0.90,
            servers,
            plugins: Default::default(),
        };
        let pools = Pools::default();
        let report = doctor_for(&cfg, &workspace, &pools);
        assert_eq!(report["active_servers"], 0, "{report}");
        assert_eq!(report["last_error"], Value::Null, "{report}");
        let checks = report["servers"].as_array().expect("doctor servers");
        let python = checks
            .iter()
            .find(|row| row["language"] == "python")
            .expect("python check");
        assert_eq!(python["available"], true, "{python}");
        assert!(python["version"]
            .as_str()
            .is_some_and(|version| version.to_ascii_lowercase().contains("python")));
        let missing = checks
            .iter()
            .find(|row| row["language"] == "missing")
            .expect("missing check");
        assert_eq!(missing["available"], false, "{missing}");
        assert_eq!(missing["version"], Value::Null, "{missing}");

        pools.record_error("boom");
        let status = status_with_pools(&cfg, &workspace, &pools);
        assert_eq!(status["last_error"], "boom");
        pools.clear_error();
        assert_eq!(
            status_with_pools(&cfg, &workspace, &pools)["last_error"],
            Value::Null
        );
    }

    #[test]
    fn command_helpers_recognize_clangd_and_explicit_compile_dir() {
        assert!(is_clangd_command("clangd"));
        assert!(is_clangd_command("\"/opt/LLVM/bin/clangd\" --stdio"));
        assert!(is_clangd_command("/opt/llvm/bin/clangd.exe --stdio"));
        assert!(!is_clangd_command("rust-analyzer"));
        assert!(!is_clangd_command("my-clangd"));
        assert_eq!(
            clangd_compile_commands_dir("clangd --compile-commands-dir \"build dir\""),
            Some("build dir".to_string())
        );
        assert_eq!(
            clangd_compile_commands_dir("clangd --compile-commands-dir=build"),
            Some("build".to_string())
        );
        assert_eq!(clangd_compile_commands_dir("clangd --stdio"), None);
    }

    #[test]
    fn compile_database_discovery_uses_deterministic_order() {
        let dir = tempfile::tempdir().expect("tempdir");
        let workspace = dir.path().join("workspace");
        std::fs::create_dir_all(&workspace).expect("workspace");
        let write_db = |relative: &str| {
            let path = workspace.join(relative).join("compile_commands.json");
            std::fs::create_dir_all(path.parent().expect("parent")).expect("db dir");
            std::fs::write(&path, "[]").expect("compile database");
            path
        };
        let set_modified = |path: &std::path::Path, seconds: u64| {
            let file = std::fs::OpenOptions::new()
                .write(true)
                .open(path)
                .expect("open db");
            file.set_modified(std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(seconds))
                .expect("set mtime");
        };

        let missing = find_compile_database(&workspace, None).expect_err("no database yet");
        assert!(missing.contains("no compile_commands.json"), "{missing}");

        let root = write_db("");
        let build = write_db("build");
        let out = write_db("out");
        assert_eq!(
            find_compile_database(&workspace, None).expect("root").path,
            root
        );
        std::fs::remove_file(&root).expect("remove root db");
        assert_eq!(
            find_compile_database(&workspace, None).expect("build").path,
            build
        );
        std::fs::remove_file(&build).expect("remove build db");
        assert_eq!(
            find_compile_database(&workspace, None).expect("out").path,
            out
        );
        std::fs::remove_file(&out).expect("remove out db");

        let alpha = write_db("cmake-build-alpha");
        let zeta = write_db("cmake-build-zeta");
        set_modified(&alpha, 100);
        set_modified(&zeta, 200);
        let recent = find_compile_database(&workspace, None).expect("cmake recent");
        assert_eq!(recent.source, "cmake-build");
        assert_eq!(recent.path, zeta);
        set_modified(&alpha, 300);
        assert_eq!(
            find_compile_database(&workspace, None)
                .expect("cmake newest")
                .path,
            alpha
        );
        set_modified(&alpha, 400);
        set_modified(&zeta, 400);
        assert_eq!(
            find_compile_database(&workspace, None)
                .expect("cmake tie")
                .path,
            alpha
        );

        let explicit = write_db("custom");
        let resolved =
            find_compile_database(&workspace, Some("clangd --compile-commands-dir=custom"))
                .expect("explicit database");
        assert_eq!(resolved.source, "explicit");
        assert_eq!(resolved.path, explicit);
        let separate =
            find_compile_database(&workspace, Some("clangd --compile-commands-dir \"custom\""))
                .expect("separate flag database");
        assert_eq!(separate.path, explicit);
        let missing_explicit =
            find_compile_database(&workspace, Some("clangd --compile-commands-dir=missing"))
                .expect_err("missing explicit database");
        assert!(
            missing_explicit.contains("configured --compile-commands-dir"),
            "{missing_explicit}"
        );
    }

    #[test]
    fn lsp_status_reports_compile_database_or_warning() {
        let dir = tempfile::tempdir().expect("tempdir");
        let workspace = dir.path().join("workspace");
        std::fs::create_dir_all(workspace.join("build")).expect("build dir");
        std::fs::write(workspace.join("build/compile_commands.json"), "[]")
            .expect("compile database");
        let mut servers = std::collections::BTreeMap::new();
        servers.insert("c".to_string(), "clangd".to_string());
        servers.insert("cpp".to_string(), "clangd".to_string());
        let mut cfg = crate::graph::LSPConfig {
            enabled: true,
            result_ttl_s: 300,
            idle_timeout_s: 600,
            timeout_ms: 5000,
            override_threshold: 0.90,
            servers,
            plugins: Default::default(),
        };

        let status = status_for(&cfg, &workspace);
        assert_eq!(status["compile_database"]["source"], "build");
        assert!(Path::new(
            status["compile_database"]["path"]
                .as_str()
                .expect("database path")
        )
        .ends_with(Path::new("build").join("compile_commands.json")));
        assert!(status["compile_database"].get("warning").is_none());

        std::fs::remove_file(workspace.join("build/compile_commands.json"))
            .expect("remove database");
        let warning = status_for(&cfg, &workspace);
        assert_eq!(warning["compile_database"]["path"], Value::Null);
        assert_eq!(warning["compile_database"]["source"], Value::Null);
        assert!(warning["compile_database"]["warning"]
            .as_str()
            .is_some_and(|text| text.contains("no compile_commands.json")));
        assert_eq!(
            warning["compile_database"]["hint"],
            json!(COMPILE_DATABASE_HINT)
        );
        assert!(
            warning["compile_database"]["hint"].as_str().is_some_and(
                |text| text.contains("cmake -DCMAKE_EXPORT_COMPILE_COMMANDS=ON -B build")
            )
        );

        std::fs::create_dir_all(workspace.join("out")).expect("out dir");
        std::fs::write(workspace.join("out/compile_commands.json"), "[]").expect("out database");
        cfg.servers.insert(
            "c".to_string(),
            "clangd --compile-commands-dir=out".to_string(),
        );
        cfg.servers.insert(
            "cpp".to_string(),
            "clangd --compile-commands-dir=out".to_string(),
        );
        let explicit = status_for(&cfg, &workspace);
        assert_eq!(explicit["compile_database"]["source"], "explicit");
        assert!(Path::new(
            explicit["compile_database"]["path"]
                .as_str()
                .expect("explicit database path")
        )
        .ends_with(Path::new("out").join("compile_commands.json")));

        cfg.servers.clear();
        cfg.servers.insert(
            "python".to_string(),
            "pyright-langserver --stdio".to_string(),
        );
        assert!(status_for(&cfg, &workspace)
            .get("compile_database")
            .is_none());
    }

    #[test]
    fn clangd_command_appends_discovered_compile_database_only_when_needed() {
        let dir = tempfile::tempdir().expect("tempdir");
        let workspace = dir.path().join("workspace");
        std::fs::create_dir_all(workspace.join("build")).expect("build dir");
        std::fs::write(workspace.join("build/compile_commands.json"), "[]")
            .expect("compile database");
        let route = LspRoute {
            config_key: "c".to_string(),
            command: "clangd --background-index".to_string(),
            language_id: "c".to_string(),
        };
        let command = effective_server_command(&route, &workspace);
        assert!(
            command.starts_with("clangd --background-index --compile-commands-dir="),
            "{command}"
        );
        assert!(
            command.contains(&workspace.join("build").to_string_lossy().to_string()),
            "{command}"
        );

        let explicit = LspRoute {
            config_key: "cpp".to_string(),
            command: "clangd --compile-commands-dir=custom".to_string(),
            language_id: "cpp".to_string(),
        };
        assert_eq!(
            effective_server_command(&explicit, &workspace),
            explicit.command
        );
        let python = LspRoute {
            config_key: "python".to_string(),
            command: "pyright-langserver --stdio".to_string(),
            language_id: "python".to_string(),
        };
        assert_eq!(
            effective_server_command(&python, &workspace),
            python.command
        );

        let empty = dir.path().join("empty");
        std::fs::create_dir_all(&empty).expect("empty workspace");
        let plain = LspRoute {
            config_key: "c".to_string(),
            command: "clangd".to_string(),
            language_id: "c".to_string(),
        };
        assert_eq!(effective_server_command(&plain, &empty), "clangd");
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
            json!(file_uri(&canonical_workspace_path(&fixture.workspace)))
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
    fn workspace_alias_uses_canonical_root_for_server_and_source() {
        let fixture = FakeFixture::new("location");
        let alias = {
            #[cfg(windows)]
            {
                short_path_alias(&fixture.workspace).unwrap_or_else(|| fixture.workspace.clone())
            }
            #[cfg(not(windows))]
            {
                let alias = fixture._dir.path().join("workspace-link");
                std::os::unix::fs::symlink(&fixture.workspace, &alias).expect("workspace symlink");
                alias
            }
        };
        let canonical_root = canonical_workspace_path(&fixture.workspace);
        assert_eq!(canonical_workspace_path(&alias), canonical_root);

        let cfg = fixture.config(300, 60, 2000);
        let context = LspContext::new(alias.clone(), cfg.clone());
        assert_eq!(context.root(), canonical_root.as_path());
        drop(context);

        let pools = Pools::default();
        let location = pools
            .definition(&cfg, "python", &alias, Path::new("main.py"), 0, 0)
            .expect("alias definition")
            .expect("alias location");
        let uri = location["uri"].as_str().expect("location URI");
        assert!(uri.ends_with("/main.py"), "{uri}");
        let returned = crate::mcp_runtime::uri_to_file_path(uri).expect("location path");
        assert_eq!(
            canonical_workspace_path(&returned),
            canonical_root.join("main.py")
        );

        let entries = wait_for_log(&fixture.log, "alias handshake and definition", |entries| {
            methods(entries, "textDocument/definition").len() == 1
        });
        let initialize = methods(&entries, "initialize")[0];
        assert_eq!(
            initialize["params"]["rootUri"],
            json!(file_uri(&canonical_root))
        );
        let opened_uri = methods(&entries, "textDocument/didOpen")[0]["params"]["textDocument"]
            ["uri"]
            .as_str()
            .expect("didOpen URI");
        let opened = crate::mcp_runtime::uri_to_file_path(opened_uri).expect("didOpen path");
        assert_eq!(
            canonical_workspace_path(&opened),
            canonical_root.join("main.py")
        );
        pools.evict_all();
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
        wait_for_log(&fixture.log, "two crashed attempts", |entries| {
            methods(entries, "textDocument/definition").len() == 2
        });
        assert_eq!(pools.active_servers(), 0);
        assert!(
            pools.last_error().is_some_and(
                |error| error.contains("closed stdout") || error.contains("disconnected")
            )
        );
    }

    #[test]
    fn crash_once_respawns_and_returns_definition() {
        let fixture = FakeFixture::new("crash-once");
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
            .expect("crash-once should respawn")
            .expect("respawned server location");
        assert_eq!(result["range"]["start"]["line"], 10);
        let entries = wait_for_log(&fixture.log, "respawn definition", |entries| {
            methods(entries, "textDocument/definition").len() == 2
        });
        assert_eq!(started_pids(&entries).len(), 2);
        assert_eq!(pools.active_servers(), 1);
        assert_eq!(pools.last_error(), None);
        pools.evict_all();
        assert_eq!(pools.active_servers(), 0);
    }

    #[test]
    fn cache_hit_skips_request_and_ttl_zero_rechecks_without_redundant_did_change() {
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
        assert!(
            methods(&entries, "textDocument/didChange").is_empty(),
            "an unchanged document must not be resent"
        );
    }

    #[test]
    fn changed_document_text_sends_did_change_with_new_version_and_content() {
        let fixture = FakeFixture::new("location");
        let pools = Pools::default();
        let cfg = fixture.config(0, 60, 2000);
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
        wait_for_log(&fixture.log, "first definition", |entries| {
            methods(entries, "textDocument/definition").len() == 1
        });
        std::fs::write(
            fixture.workspace.join("main.py"),
            "changed = 1\nprint(changed)\n",
        )
        .expect("change fixture");
        pools
            .definition(
                &cfg,
                "python",
                &fixture.workspace,
                Path::new("main.py"),
                0,
                0,
            )
            .expect("changed definition");
        let entries = wait_for_log(&fixture.log, "changed definition", |entries| {
            methods(entries, "textDocument/definition").len() == 2
        });
        let did_change = methods(&entries, "textDocument/didChange");
        assert_eq!(did_change.len(), 1);
        assert_eq!(did_change[0]["params"]["textDocument"]["version"], 2);
        assert_eq!(
            did_change[0]["params"]["contentChanges"],
            json!([{"text": "changed = 1\nprint(changed)\n"}])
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
            plugins: Default::default(),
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
            std::fs::write(
                fixture.workspace.join("main.py"),
                format!("print({line})\n"),
            )
            .expect("change main fixture");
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
        assert_eq!(context.status()["active_servers"], 1);
        context.close_file(Path::new("main.py"));
        let entries = wait_for_log(&fixture.log, "didClose on removal", |entries| {
            methods(entries, "textDocument/didClose").len() == 1
        });
        let closed = methods(&entries, "textDocument/didClose")[0]["params"]["textDocument"]["uri"]
            .as_str()
            .expect("closed uri");
        assert!(closed.ends_with("/main.py"), "{closed}");
        context.shutdown();
        assert_eq!(context.status()["active_servers"], 0);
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
            plugins: Default::default(),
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
    fn shared_command_serves_c_cpp_and_headers_with_distinct_language_ids() {
        let fixture = FakeFixture::new("location");
        for (file, text) in [
            ("main.c", "int main(void) { return 0; }\n"),
            ("main.cpp", "int main() { return 0; }\n"),
            ("shared.h", "int value;\n"),
        ] {
            std::fs::write(fixture.workspace.join(file), text).expect("c fixture");
        }
        let mut servers = std::collections::BTreeMap::new();
        servers.insert("c".to_string(), fixture.command());
        servers.insert("cpp".to_string(), fixture.command());
        let cfg = crate::graph::LSPConfig {
            enabled: true,
            result_ttl_s: 0,
            idle_timeout_s: 60,
            timeout_ms: 2000,
            override_threshold: 0.90,
            servers,
            plugins: Default::default(),
        };
        let pools = Pools::default();
        for (language, file) in [
            ("", "main.c"),
            ("", "main.cpp"),
            ("", "shared.h"),
            ("c", "shared.h"),
        ] {
            pools
                .definition(&cfg, language, &fixture.workspace, Path::new(file), 0, 0)
                .unwrap_or_else(|error| panic!("{language} {file}: {error}"))
                .unwrap_or_else(|| panic!("{language} {file} returned no location"));
        }
        let entries = wait_for_log(&fixture.log, "four c/c++ definitions", |entries| {
            methods(entries, "textDocument/definition").len() == 4
        });
        assert_eq!(
            started_pids(&entries).len(),
            1,
            "clangd command must share one server process for C and C++"
        );
        let language_ids: Vec<&str> = methods(&entries, "textDocument/didOpen")
            .iter()
            .filter_map(|message| message["params"]["textDocument"]["languageId"].as_str())
            .collect();
        assert_eq!(
            language_ids,
            vec!["c", "cpp", "cpp", "c"],
            "default header falls back to cpp; explicit c hint reopens it as c"
        );
        assert_eq!(methods(&entries, "textDocument/didClose").len(), 1);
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
            plugins: Default::default(),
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

    #[test]
    fn declarative_plugin_routes_alias_extension_initialization_settings_and_root_markers() {
        let fixture = FakeFixture::new("handshake");
        let project = fixture.workspace.join("project");
        std::fs::create_dir_all(project.join("src")).expect("project dirs");
        std::fs::write(project.join("build.zig"), "pub fn build() {}\n").expect("marker");
        std::fs::write(project.join("src/main.zig"), "pub fn main() void {}\n")
            .expect("zig source");
        let mut plugins = std::collections::BTreeMap::new();
        plugins.insert(
            "zig".to_string(),
            crate::graph::LspPluginConfig {
                command: Some(fixture.command()),
                extensions: Some(vec!["zig".to_string()]),
                language_id: Some("zig".to_string()),
                language_ids: std::collections::BTreeMap::new(),
                aliases: Some(vec!["z".to_string()]),
                root_markers: Some(vec!["build.zig".to_string()]),
                initialization_options: Some(json!({"enableBuild": true})),
                settings: Some(json!({"a": {"mode": "fast"}, "b": [1, 2]})),
                install_hint: None,
                timeout_ms: None,
                enabled: None,
                origin: Some("inline".to_string()),
            },
        );
        let cfg = crate::graph::LSPConfig {
            enabled: true,
            result_ttl_s: 0,
            idle_timeout_s: 60,
            timeout_ms: 2000,
            override_threshold: 0.90,
            servers: std::collections::BTreeMap::new(),
            plugins,
        };

        let status = status_for(&cfg, &fixture.workspace);
        let row = status["languages"]
            .as_array()
            .expect("languages")
            .iter()
            .find(|row| row["language"] == "zig")
            .expect("zig status row");
        assert_eq!(row["origin"], "inline");
        assert_eq!(row["extensions"], json!(["zig"]));
        assert_eq!(row["aliases"], json!(["z"]));
        assert_eq!(row["root_markers"], json!(["build.zig"]));

        let alias_route = resolve_route(&cfg, "z", Path::new("README")).expect("alias route");
        assert_eq!(alias_route.config_key, "zig");
        assert_eq!(alias_route.language_id, "zig");
        let extension_route =
            resolve_route(&cfg, "", Path::new("project/src/main.zig")).expect("extension route");
        assert_eq!(extension_route.config_key, "zig");

        let pools = Pools::default();
        let location = pools
            .definition(
                &cfg,
                "z",
                &fixture.workspace,
                Path::new("project/src/main.zig"),
                0,
                0,
            )
            .expect("plugin definition")
            .expect("plugin location");
        assert_eq!(location["range"]["start"]["line"], 10);
        pools.evict_all();

        let entries = wait_for_log(&fixture.log, "plugin handshake and definition", |entries| {
            methods(entries, "textDocument/definition").len() == 1
                && entries.iter().any(|entry| {
                    entry.get("id") == Some(&json!(9001)) && entry.get("result").is_some()
                })
        });
        let initialize = methods(&entries, "initialize")[0];
        assert!(
            initialize["params"]["rootUri"]
                .as_str()
                .is_some_and(|uri| uri.ends_with("/project")),
            "plugin root markers should pick the nested root: {initialize}"
        );
        assert_eq!(
            initialize["params"]["initializationOptions"],
            json!({"enableBuild": true})
        );
        let did_open = methods(&entries, "textDocument/didOpen")[0];
        assert_eq!(did_open["params"]["textDocument"]["languageId"], "zig");
        let configuration = entries
            .iter()
            .find(|entry| entry.get("id") == Some(&json!(9001)))
            .expect("configuration response");
        assert_eq!(configuration["result"], json!([{"mode": "fast"}, [1, 2]]));
    }

    #[test]
    fn plugin_registry_reports_duplicate_extension_and_alias_diagnostics() {
        let mut cfg = crate::graph::LSPConfig::default();
        let plugin =
            |command: &str, extensions: &[&str], aliases: &[&str]| crate::graph::LspPluginConfig {
                command: Some(command.to_string()),
                extensions: Some(extensions.iter().map(|ext| (*ext).to_string()).collect()),
                aliases: Some(aliases.iter().map(|alias| (*alias).to_string()).collect()),
                origin: Some("inline".to_string()),
                ..Default::default()
            };
        cfg.plugins.insert(
            "zig".to_string(),
            plugin("zls", &["zig", "rs"], &["z", "py"]),
        );
        cfg.plugins
            .insert("zed".to_string(), plugin("zed-lsp", &["zig"], &["z"]));
        let status = status_for(&cfg, Path::new("."));
        let diagnostics = status["diagnostics"]
            .as_array()
            .expect("diagnostics array")
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>();
        let joined = diagnostics.join("\n");
        assert!(
            joined.contains("`rust` and `zig` both claim extension `rs`"),
            "{joined}"
        );
        assert!(
            joined.contains("`python` and `zig` both claim alias `py`"),
            "{joined}"
        );
        assert!(
            joined.contains("`zed` and `zig` both claim extension `zig`"),
            "{joined}"
        );
        assert!(
            joined.contains("`zed` and `zig` both claim alias `z`"),
            "{joined}"
        );
        let rust_route = resolve_route(&cfg, "", Path::new("a.rs")).expect("rust route");
        assert_eq!(rust_route.config_key, "rust");
        assert_eq!(rust_route.command, "rust-analyzer");
    }

    #[test]
    fn disabled_plugins_are_not_listed_or_routed() {
        let mut cfg = crate::graph::LSPConfig::default();
        for id in ["python", "zig"] {
            cfg.plugins.insert(
                id.to_string(),
                crate::graph::LspPluginConfig {
                    command: Some("disabled-server".to_string()),
                    extensions: Some(vec![if id == "zig" { "zig" } else { "py" }.to_string()]),
                    enabled: Some(false),
                    origin: Some("inline".to_string()),
                    ..Default::default()
                },
            );
        }
        let status = status_for(&cfg, Path::new("."));
        let ids = status["languages"]
            .as_array()
            .expect("languages")
            .iter()
            .filter_map(|row| row["language"].as_str())
            .collect::<Vec<_>>();
        assert!(!ids.contains(&"python"), "{ids:?}");
        assert!(!ids.contains(&"zig"), "{ids:?}");
        assert!(resolve_route(&cfg, "python", Path::new("a.py")).is_none());
        assert!(resolve_route(&cfg, "", Path::new("a.zig")).is_none());
        assert!(resolve_route(&cfg, "", Path::new("a.rs")).is_some());
    }

    #[test]
    fn plugin_origin_tracks_builtin_servers_and_inline_overlays() {
        let mut cfg = crate::graph::LSPConfig::default();
        cfg.servers
            .insert("custom".to_string(), "custom-lsp".to_string());
        cfg.plugins.insert(
            "python".to_string(),
            crate::graph::LspPluginConfig {
                command: Some("basedpyright-langserver --stdio".to_string()),
                origin: Some("inline".to_string()),
                ..Default::default()
            },
        );
        let status = status_for(&cfg, Path::new("."));
        let languages = status["languages"].as_array().expect("languages");
        let origin = |id: &str| {
            languages
                .iter()
                .find(|row| row["language"] == id)
                .and_then(|row| row["origin"].as_str())
        };
        assert_eq!(origin("rust"), Some("built-in"));
        assert_eq!(origin("custom"), Some("servers"));
        assert_eq!(origin("python"), Some("inline"));
    }

    #[test]
    fn builtin_install_hints_are_os_specific_and_resolved() {
        let specs = builtin_plugin_specs();
        let go = specs
            .get("go")
            .and_then(|plugin| plugin.install_hint.as_ref())
            .expect("go install hint");
        assert_eq!(
            resolve_install_hint(go).as_deref(),
            Some("go install golang.org/x/tools/gopls@latest")
        );
        let c = specs
            .get("c")
            .and_then(|plugin| plugin.install_hint.as_ref())
            .expect("c install hint");
        let expected = if cfg!(target_os = "windows") {
            "winget install LLVM.LLVM"
        } else if cfg!(target_os = "macos") {
            "brew install llvm"
        } else {
            "sudo apt install clangd"
        };
        assert_eq!(resolve_install_hint(c).as_deref(), Some(expected));
        let default_only = crate::graph::LspInstallHint::Os(crate::graph::LspInstallHintMap {
            windows: None,
            macos: None,
            linux: None,
            default_hint: Some("install server".to_string()),
        });
        assert_eq!(
            resolve_install_hint(&default_only).as_deref(),
            Some("install server")
        );
    }

    #[test]
    fn plugin_install_hints_attach_only_to_missing_servers() {
        let mut plugins = std::collections::BTreeMap::new();
        plugins.insert(
            "missing_text".to_string(),
            crate::graph::LspPluginConfig {
                command: Some("definitely-missing-coderadar-zls".to_string()),
                extensions: Some(vec!["zig".to_string()]),
                language_id: Some("zig".to_string()),
                install_hint: Some(crate::graph::LspInstallHint::Text(
                    "install zls".to_string(),
                )),
                origin: Some("inline".to_string()),
                ..Default::default()
            },
        );
        plugins.insert(
            "missing_os".to_string(),
            crate::graph::LspPluginConfig {
                command: Some("definitely-missing-coderadar-zed".to_string()),
                extensions: Some(vec!["zed".to_string()]),
                language_id: Some("zed".to_string()),
                install_hint: Some(crate::graph::LspInstallHint::Os(
                    crate::graph::LspInstallHintMap {
                        windows: Some("win install".to_string()),
                        macos: Some("mac install".to_string()),
                        linux: Some("linux install".to_string()),
                        default_hint: Some("default install".to_string()),
                    },
                )),
                origin: Some("inline".to_string()),
                ..Default::default()
            },
        );
        plugins.insert(
            "available".to_string(),
            crate::graph::LspPluginConfig {
                command: Some(python_executable().to_string()),
                extensions: Some(vec!["avail".to_string()]),
                language_id: Some("avail".to_string()),
                install_hint: Some(crate::graph::LspInstallHint::Text(
                    "should not appear".to_string(),
                )),
                origin: Some("inline".to_string()),
                ..Default::default()
            },
        );
        let cfg = crate::graph::LSPConfig {
            enabled: true,
            result_ttl_s: 300,
            idle_timeout_s: 600,
            timeout_ms: 5000,
            override_threshold: 0.90,
            servers: std::collections::BTreeMap::new(),
            plugins,
        };
        let expected_os = if cfg!(target_os = "windows") {
            "win install"
        } else if cfg!(target_os = "macos") {
            "mac install"
        } else {
            "linux install"
        };
        let status = status_for(&cfg, Path::new("."));
        let row = |rows: &Value, id: &str| {
            rows.as_array()
                .expect("rows")
                .iter()
                .find(|row| row["language"] == id)
                .unwrap_or_else(|| panic!("missing row {id}"))
                .clone()
        };
        let missing_text = row(&status["languages"], "missing_text");
        assert_eq!(missing_text["available"], false, "{missing_text}");
        assert_eq!(
            missing_text["install_hint"], "install zls",
            "{missing_text}"
        );
        let missing_os = row(&status["languages"], "missing_os");
        assert_eq!(missing_os["available"], false, "{missing_os}");
        assert_eq!(missing_os["install_hint"], expected_os, "{missing_os}");
        let available = row(&status["languages"], "available");
        assert_eq!(available["available"], true, "{available}");
        assert_eq!(available["install_hint"], Value::Null, "{available}");

        let report = doctor_for(&cfg, Path::new("."), &Pools::default());
        let doctor_missing = row(&report["servers"], "missing_text");
        assert_eq!(doctor_missing["install_hint"], "install zls");
        let doctor_available = row(&report["servers"], "available");
        assert_eq!(doctor_available["install_hint"], Value::Null);
    }

    #[test]
    fn plugin_timeout_override_applies_to_initialization_and_warming_budget() {
        let fixture = FakeFixture::new("hang-initialize");
        let mut cfg = fixture.config(300, 60, 5000);
        cfg.plugins.insert(
            "python".to_string(),
            crate::graph::LspPluginConfig {
                timeout_ms: Some(80),
                origin: Some("inline".to_string()),
                ..Default::default()
            },
        );
        let status = status_for(&cfg, &fixture.workspace);
        let python = status["languages"]
            .as_array()
            .expect("languages")
            .iter()
            .find(|row| row["language"] == "python")
            .expect("python row");
        assert_eq!(python["timeout_ms"], 80, "{python}");

        let pools = Pools::default();
        let started = Instant::now();
        let error = pools
            .definition(
                &cfg,
                "python",
                &fixture.workspace,
                Path::new("main.py"),
                0,
                0,
            )
            .expect_err("hanging initialize must time out");
        assert!(error.contains("timed out after 80ms"), "{error}");
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "plugin timeout should fail fast, took {:?}",
            started.elapsed()
        );
        assert_eq!(pools.active_servers(), 0);
    }

    #[test]
    fn plugin_command_placeholders_expand_and_create_workspace_cache_dir() {
        let fixture = FakeFixture::new("location");
        let workspace = fixture.workspace.clone();
        let cache = workspace_cache_dir(&workspace);
        let expanded = expand_plugin_command(
            "server --root={workspace_root} --data={workspace_cache_dir}",
            &workspace,
            false,
        );
        assert!(expanded.contains(
            &canonical_workspace_path(&workspace)
                .to_string_lossy()
                .to_string()
        ));
        assert!(expanded.contains(&cache.to_string_lossy().to_string()));

        let template = format!(
            "{} {} --mode location --log \"{{workspace_cache_dir}}/plugin-log.jsonl\"",
            python_executable(),
            shell_quote(&fake_server_script().to_string_lossy())
        );
        let mut plugins = std::collections::BTreeMap::new();
        plugins.insert(
            "zig".to_string(),
            crate::graph::LspPluginConfig {
                command: Some(template),
                extensions: Some(vec!["zig".to_string()]),
                language_id: Some("zig".to_string()),
                origin: Some("inline".to_string()),
                ..Default::default()
            },
        );
        let cfg = crate::graph::LSPConfig {
            enabled: true,
            result_ttl_s: 0,
            idle_timeout_s: 60,
            timeout_ms: 2000,
            override_threshold: 0.90,
            servers: std::collections::BTreeMap::new(),
            plugins,
        };
        let pools = Pools::default();
        let location = pools
            .definition(&cfg, "zig", &workspace, Path::new("main.py"), 0, 0)
            .expect("placeholder plugin definition")
            .expect("location");
        assert_eq!(location["range"]["start"]["line"], 10);
        pools.evict_all();
        assert!(
            cache.is_dir(),
            "workspace_cache_dir should be created before spawn: {}",
            cache.display()
        );
        let log = cache.join("plugin-log.jsonl");
        let entries = wait_for_log(&log, "placeholder plugin definition", |entries| {
            methods(entries, "textDocument/definition").len() == 1
        });
        assert_eq!(methods(&entries, "textDocument/definition").len(), 1);
        let _ = std::fs::remove_dir_all(&cache);
    }

    #[test]
    fn cli_text_prints_install_hint_under_missing_server_and_compile_db_hint() {
        let value = json!({
            "enabled": true,
            "languages": [
                {
                    "id": "go",
                    "language": "go",
                    "origin": "built-in",
                    "command": "gopls",
                    "available": false,
                    "install_hint": "go install golang.org/x/tools/gopls@latest",
                    "timeout_ms": 5000,
                },
                {
                    "id": "python",
                    "language": "python",
                    "origin": "built-in",
                    "command": "pyright-langserver --stdio",
                    "available": true,
                    "install_hint": null,
                    "timeout_ms": 5000,
                }
            ],
            "compile_database": {
                "path": null,
                "directory": null,
                "source": null,
                "warning": "no compile_commands.json found",
                "hint": COMPILE_DATABASE_HINT,
            },
            "diagnostics": ["LSP plugins `a` and `b` both claim extension `x`"],
        });
        let text = render_cli_text("status", &value);
        let lines: Vec<&str> = text.lines().collect();
        let go_line = lines
            .iter()
            .position(|line| line.contains("go [missing]"))
            .expect("go line");
        assert!(
            lines[go_line + 1].contains("install: go install golang.org/x/tools/gopls@latest"),
            "{text}"
        );
        let python_line = lines
            .iter()
            .position(|line| line.contains("python [available]"))
            .expect("python line");
        assert!(!lines[python_line + 1].contains("install:"), "{text}");
        assert!(
            text.contains("cmake -DCMAKE_EXPORT_COMPILE_COMMANDS=ON -B build"),
            "{text}"
        );
        assert!(text.contains("both claim extension `x`"), "{text}");
    }
}

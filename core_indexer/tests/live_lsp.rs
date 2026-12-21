//! Opt-in live LSP fixture checks.
//!
//! Set `CODERADAR_LIVE_LSP_TESTS=1` to run against real language servers.
//! Missing binaries skip their own language with a clear message, so the same
//! test binary is usable locally and in the scheduled/pre-release CI job.
//! Per-language commands can be overridden with:
//!
//! - `CODERADAR_LIVE_LSP_PYTHON_COMMAND`
//! - `CODERADAR_LIVE_LSP_RUST_COMMAND`
//! - `CODERADAR_LIVE_LSP_TYPESCRIPT_COMMAND`
//! - `CODERADAR_LIVE_LSP_C_COMMAND`
//! - `CODERADAR_LIVE_LSP_CPP_COMMAND`
//!
//! PR CI runs only the deterministic fake-server tests in `core_indexer::lsp`.

#[cfg(windows)]
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::Mutex;

use serde_json::{json, Value};

static LIVE_LOCK: Mutex<()> = Mutex::new(());

fn live_enabled() -> bool {
    std::env::var("CODERADAR_LIVE_LSP_TESTS").ok().as_deref() == Some("1")
}

fn fixture_dir(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/lsp_live")
        .join(name)
}

fn copy_tree(source: &Path, target: &Path) {
    std::fs::create_dir_all(target).expect("create fixture dir");
    for entry in std::fs::read_dir(source).expect("read fixture dir") {
        let entry = entry.expect("fixture entry");
        let destination = target.join(entry.file_name());
        if entry.file_type().expect("fixture type").is_dir() {
            copy_tree(&entry.path(), &destination);
        } else {
            std::fs::copy(entry.path(), destination).expect("copy fixture file");
        }
    }
}

fn temp_fixture(name: &str) -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().expect("tempdir");
    let workspace = dir.path().join(name);
    copy_tree(&fixture_dir(name), &workspace);
    (dir, workspace)
}

fn executable_available(binary: &str) -> bool {
    #[cfg(windows)]
    {
        Command::new("where")
            .arg(binary)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|status| status.success())
            .unwrap_or(false)
    }
    #[cfg(not(windows))]
    {
        Command::new("sh")
            .args([
                "-c",
                &format!("command -v '{}'", binary.replace('\'', "'\\''")),
            ])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|status| status.success())
            .unwrap_or(false)
    }
}

fn server_command(env_key: &str, default_command: &str) -> Option<String> {
    if let Ok(configured) = std::env::var(env_key) {
        if !configured.trim().is_empty() {
            return Some(configured);
        }
    }
    let binary = default_command
        .split_whitespace()
        .next()
        .unwrap_or(default_command)
        .trim_matches('"');
    executable_available(binary).then(|| default_command.to_string())
}

fn shell_output(command_line: &str) -> Option<Output> {
    #[cfg(windows)]
    {
        let mut command = Command::new("cmd.exe");
        command.args(["/D", "/S"]);
        command.raw_arg(format!("/C {command_line}"));
        command.output().ok()
    }
    #[cfg(not(windows))]
    {
        Command::new("sh").args(["-c", command_line]).output().ok()
    }
}

fn tool_version(command_line: &str) -> Option<String> {
    let output = shell_output(command_line)?;
    if !output.status.success() {
        return None;
    }
    let text = if output.stdout.is_empty() {
        String::from_utf8_lossy(&output.stderr).into_owned()
    } else {
        String::from_utf8_lossy(&output.stdout).into_owned()
    };
    let first = text.lines().next().unwrap_or("").trim();
    (!first.is_empty()).then(|| first.to_string())
}

fn report_version(label: &str, binary: &str, args: &[&str]) {
    let command_line = if args.is_empty() {
        binary.to_string()
    } else {
        format!("{binary} {}", args.join(" "))
    };
    match tool_version(&command_line) {
        Some(version) => eprintln!("LIVE LSP {label}: {binary} {version}"),
        None => eprintln!("LIVE LSP {label}: {binary} version unavailable"),
    }
}

fn configure(servers: Value) {
    let config = json!({
        "resolution": {
            "lsp": {
                "enabled": true,
                "result_ttl_s": 0,
                "idle_timeout_s": 60,
                "timeout_ms": 15000,
                "override_threshold": 0.90,
                "servers": servers,
            }
        }
    });
    core_indexer::config_activation::apply_config(&config).expect("apply live LSP config");
}

fn position_in_file(workspace: &Path, file: &str, needle: &str, offset: u32) -> (u32, u32) {
    let text =
        std::fs::read_to_string(workspace.join(file)).unwrap_or_else(|_| panic!("read {file}"));
    let index = text
        .find(needle)
        .unwrap_or_else(|| panic!("{needle:?} not found in {file}"));
    let prefix = &text[..index];
    let line = prefix.bytes().filter(|byte| *byte == b'\n').count() as u32;
    let line_start = prefix.rfind('\n').map(|pos| pos + 1).unwrap_or(0);
    let column = text[line_start..index].chars().count() as u32 + offset;
    (line, column)
}

fn definition(language: &str, workspace: &Path, file: &str, needle: &str) -> Value {
    let (line, column) = position_in_file(workspace, file, needle, 1);
    let workspace = workspace.to_string_lossy();
    let value = core_indexer::api::lsp_definition(language, workspace.as_ref(), file, line, column)
        .unwrap_or_else(|error| panic!("live LSP {language} definition failed: {error}"));
    let Some(value) = value else {
        panic!("live LSP {language} returned no definition for {file}:{line}:{column}");
    };
    eprintln!("LIVE LSP {language} definition result: {value}");
    value
}

fn assert_targets(location: &Value, suffixes: &[&str], label: &str) {
    let uri = location
        .get("uri")
        .and_then(Value::as_str)
        .unwrap_or_default();
    assert!(
        suffixes.iter().any(|suffix| uri.ends_with(suffix)),
        "live LSP {label} returned {uri:?}, expected one of {suffixes:?}"
    );
}

fn live_guard() -> Option<std::sync::MutexGuard<'static, ()>> {
    if !live_enabled() {
        eprintln!("SKIP live LSP tests: set CODERADAR_LIVE_LSP_TESTS=1");
        return None;
    }
    Some(
        LIVE_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()),
    )
}

#[test]
fn live_python_definition() {
    let Some(_guard) = live_guard() else {
        return;
    };
    let Some(command) = server_command(
        "CODERADAR_LIVE_LSP_PYTHON_COMMAND",
        "pyright-langserver --stdio",
    ) else {
        eprintln!("SKIP live Python LSP: pyright-langserver is not on PATH");
        return;
    };
    if tool_version("pyright --version").is_some() {
        report_version("python", "pyright", &["--version"]);
    } else {
        report_version("python", "pyright-langserver", &["--version"]);
    }
    eprintln!("LIVE LSP python command: {command}");
    configure(json!({"python": command}));
    let (_dir, workspace) = temp_fixture("python");
    let location = definition("python", &workspace, "caller.py", "greet(");
    assert_targets(&location, &["defs.py"], "python");
}

#[test]
fn live_rust_definition() {
    let Some(_guard) = live_guard() else {
        return;
    };
    let Some(command) = server_command("CODERADAR_LIVE_LSP_RUST_COMMAND", "rust-analyzer") else {
        eprintln!("SKIP live Rust LSP: rust-analyzer is not on PATH");
        return;
    };
    report_version("rust", "rust-analyzer", &["--version"]);
    eprintln!("LIVE LSP rust command: {command}");
    configure(json!({"rust": command}));
    let (_dir, workspace) = temp_fixture("rust");
    let location = definition("rust", &workspace, "src/main.rs", "greet(");
    assert_targets(&location, &["lib.rs"], "rust");
}

#[test]
fn live_typescript_js_jsx_and_overrides_definition() {
    let Some(_guard) = live_guard() else {
        return;
    };
    let Some(command) = server_command(
        "CODERADAR_LIVE_LSP_TYPESCRIPT_COMMAND",
        "typescript-language-server --stdio",
    ) else {
        eprintln!("SKIP live TypeScript LSP: typescript-language-server is not on PATH");
        return;
    };
    report_version("typescript", "typescript-language-server", &["--version"]);
    if tool_version("tsc --version").is_some() {
        report_version("typescript", "tsc", &["--version"]);
    }
    eprintln!("LIVE LSP typescript command: {command}");
    configure(json!({"typescript": command.clone()}));
    let (_dir, workspace) = temp_fixture("typescript");

    let cases: &[(&str, &str, &str, &[&str], &str)] = &[
        ("typescript", "src/consumer.ts", "add(", &["math.ts"], "ts"),
        ("ts", "src/a.ts", "add(", &["math.ts"], "ts alias"),
        ("", "src/b.ts", "sumA(", &["a.ts"], "ts path"),
        ("tsx", "src/app.tsx", "add(", &["math.ts"], "tsx"),
        ("js", "src/legacy.js", "add(", &["math.ts"], "js fallback"),
        ("", "src/widget.jsx", "add(", &["math.ts"], "jsx fallback"),
    ];
    for (language, file, needle, targets, label) in cases {
        let location = definition(language, &workspace, file, needle);
        assert_targets(&location, targets, label);
    }

    let (line, column) = position_in_file(&workspace, "src/b.ts", "sumA(", 1);
    let overridden = core_indexer::api::lsp_override_edges(
        &workspace.to_string_lossy(),
        &json!([{
            "language": "ts",
            "file": "src/b.ts",
            "line": line,
            "column": column,
            "confidence": 0.5,
            "target_id": "old",
            "method": "name",
        }]),
    )
    .expect("live TypeScript edge override");
    assert_eq!(overridden["checked"], 1, "{overridden}");
    assert_eq!(overridden["applied"], 1, "{overridden}");
    assert_eq!(overridden["edges"][0]["method"], "lsp", "{overridden}");
    assert_eq!(overridden["edges"][0]["provenance"], "lsp", "{overridden}");
    assert_eq!(overridden["edges"][0]["confidence"], 1.0, "{overridden}");
    let target_id = overridden["edges"][0]["target_id"]
        .as_str()
        .expect("override target id")
        .replace('\\', "/");
    assert!(
        target_id.contains("/src/a.ts#"),
        "override target {target_id:?} should point into a.ts"
    );

    // An explicit javascript key overrides the default typescript fallback.
    configure(json!({"javascript": command}));
    let js_location = definition("javascript", &workspace, "src/legacy.js", "add(");
    assert_targets(&js_location, &["math.ts"], "explicit javascript.js");
    let jsx_location = definition("", &workspace, "src/widget.jsx", "add(");
    assert_targets(&jsx_location, &["math.ts"], "explicit javascript.jsx");
}

#[test]
fn live_c_definition() {
    let Some(_guard) = live_guard() else {
        return;
    };
    let Some(command) = server_command("CODERADAR_LIVE_LSP_C_COMMAND", "clangd") else {
        eprintln!("SKIP live C LSP: clangd is not on PATH");
        return;
    };
    report_version("c", "clangd", &["--version"]);
    eprintln!("LIVE LSP c command: {command}");
    configure(json!({"c": command}));
    let (_dir, workspace) = temp_fixture("c");
    let location = definition("c", &workspace, "main.c", "add(");
    assert_targets(&location, &["math.c", "math.h"], "c");
}

#[test]
fn live_cpp_definition() {
    let Some(_guard) = live_guard() else {
        return;
    };
    let Some(command) = server_command("CODERADAR_LIVE_LSP_CPP_COMMAND", "clangd") else {
        eprintln!("SKIP live C++ LSP: clangd is not on PATH");
        return;
    };
    report_version("cpp", "clangd", &["--version"]);
    eprintln!("LIVE LSP cpp command: {command}");
    configure(json!({"cpp": command}));
    let (_dir, workspace) = temp_fixture("cpp");
    let location = definition("cpp", &workspace, "main.cpp", "add(");
    assert_targets(&location, &["math.cpp", "math.hpp"], "cpp");
}
